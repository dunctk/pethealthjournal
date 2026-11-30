use crate::{
    AppState,
    agent::ChatReply,
    auth, db,
    domain::{
        ApiTokenInfo, HealthEvent, KnowledgeArticle, LabReport, MedicationAdherence,
        MedicationAdministration, MedicationPlanChange, MedicationPlanStop, MedicationPrescription,
        Pet, PetPassport, PetPhoto, ShareGrant, TimelineEntry, UserAccount, WeightEntry,
    },
    ocr, passports, photos,
};
use askama::Template;
use axum::{
    Extension, Form, Router,
    extract::{DefaultBodyLimit, Multipart, Path, Query, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Deserializer, Serialize};

const CSS: &str = include_str!("../static/app.css");

pub fn router(state: AppState) -> Router {
    let protected = Router::new()
        .route("/app", get(index))
        .route("/app/tab/{view}", get(tab_fragment))
        .route("/app/timeline/older", get(timeline_older))
        .route("/app/forms/food", get(record_form_food))
        .route("/app/forms/weight", get(record_form_weight))
        .route("/app/forms/dose", get(record_form_dose))
        .route("/app/forms/symptom", get(record_form_symptom))
        .route("/app/forms/lab", get(record_form_lab))
        .route("/app/events/{id}/drawer", get(event_drawer))
        .route(
            "/clinical-cases",
            get(crate::clinical_cases::list_page).post(crate::clinical_cases::create_form),
        )
        .route(
            "/clinical-cases/{id}",
            get(crate::clinical_cases::detail_page),
        )
        .route(
            "/clinical-cases/{id}/updates",
            post(crate::clinical_cases::add_update_form),
        )
        .route(
            "/clinical-cases/{id}/hypotheses",
            post(crate::clinical_cases::add_hypothesis_form),
        )
        .route(
            "/clinical-cases/{id}/hypotheses/{hypothesis_id}/status",
            post(crate::clinical_cases::hypothesis_status_form),
        )
        .route(
            "/clinical-cases/{id}/status",
            post(crate::clinical_cases::case_status_form),
        )
        .route(
            "/clinical-cases/{id}/brief",
            get(crate::clinical_cases::brief_page),
        )
        .route("/pets", post(create_pet))
        .route("/pets/{id}/microchip", post(update_pet_microchip))
        .route("/weights", post(create_weight))
        .route("/food/entries", post(create_food_entry_route))
        .route("/food/entries/{id}/update", post(update_food_entry_route))
        .route("/food/entries/{id}/delete", post(delete_food_entry_route))
        .route("/food/entries/{id}/restore", post(restore_food_entry_route))
        .route("/food/catalogue", post(create_food_catalogue_route))
        .route(
            "/food/catalogue/{id}/favorite",
            post(toggle_food_favorite_route),
        )
        .route(
            "/food/catalogue/{id}/pet-favorite",
            post(toggle_pet_food_favorite_route),
        )
        .route("/food/catalogue/{id}/aliases", post(add_food_alias_route))
        .route("/food/aliases/{id}/delete", post(delete_food_alias_route))
        .route(
            "/food/catalogue/{id}/conversions",
            post(add_food_conversion_route),
        )
        .route(
            "/food/conversions/{id}/delete",
            post(delete_food_conversion_route),
        )
        .route("/food/bowls", post(save_bowl_route))
        .route("/food/sessions", post(open_feeding_session_route))
        .route(
            "/food/sessions/{id}/measure",
            post(measure_feeding_session_route),
        )
        .route(
            "/food/sessions/{id}/close",
            post(close_feeding_session_route),
        )
        .route(
            "/food/sessions/{id}/cancel",
            post(cancel_feeding_session_route),
        )
        .route(
            "/food/sessions/{id}/reopen",
            post(reopen_feeding_session_route),
        )
        .route(
            "/food/bowl-visits/{id}/review",
            post(review_bowl_visit_route),
        )
        .route("/food/targets", post(set_food_target_route))
        .route("/food/targets/clear", post(clear_food_target_route))
        .route("/symptoms", post(create_symptom))
        .route("/medications", post(create_medication))
        .route("/prescriptions", post(create_prescription))
        .route("/medication-adherence", post(create_adherence))
        .route("/blood-tests/upload", post(upload_blood_test))
        .route("/blood-tests/import", post(import_blood_tests))
        .route("/passports/upload", post(upload_pet_passport))
        .route("/passports/{id}/file", get(download_pet_passport))
        .route("/passports/{id}/delete", post(delete_pet_passport_route))
        .route("/photos/upload", post(upload_photo))
        .route("/photos/{id}/image", get(photo_image))
        .route("/blood-tests/{id}/original", get(blood_test_original))
        .route("/photos/compare", post(compare_photos))
        .route("/agent/capture", post(capture))
        .route("/agent/chat", post(agent_chat))
        .route(
            "/agent/medication-plan/confirm",
            post(confirm_agent_medication_plan),
        )
        .route(
            "/agent/medication-plan/stop/confirm",
            post(confirm_agent_medication_plan_stop),
        )
        .route("/events/{id}/undo", post(undo_event))
        .route("/events/{id}/summary", post(update_event_summary))
        .route("/shares", post(create_share))
        .route("/shares/{id}/revoke", post(revoke_share))
        .route("/shares/{id}/preview", get(crate::share_web::owner_preview))
        .route(
            "/shares/{id}/preview/brief",
            get(crate::share_web::owner_brief),
        )
        .route(
            "/shares/{id}/preview/measurements.csv",
            get(crate::share_web::owner_csv),
        )
        .route(
            "/shares/{id}/preview/labs/{report_id}/original",
            get(crate::share_web::owner_lab_original),
        )
        .route(
            "/shares/{id}/preview/photos/{photo_id}",
            get(crate::share_web::owner_photo),
        )
        .route(
            "/shares/{id}/settings",
            get(crate::share_web::settings_get_saved).post(crate::share_web::settings_post),
        )
        .route(
            "/shares/{id}/translations",
            get(crate::share_web::translations_get).post(crate::share_web::translations_post),
        )
        .route("/account", get(account_page))
        .route(
            "/account/household",
            get(crate::invitations::household_page),
        )
        .route(
            "/account/household/invite",
            post(crate::invitations::send_invite),
        )
        .route(
            "/account/household/invites/{id}/revoke",
            post(crate::invitations::cancel_invite),
        )
        .route(
            "/account/household/members/{id}/remove",
            post(crate::invitations::remove_household_member),
        )
        .route("/account/password", post(change_password))
        .route("/account/api-tokens", post(create_api_token_route))
        .route(
            "/account/api-tokens/{id}/revoke",
            post(revoke_api_token_route),
        )
        .route("/logout", post(logout))
        .layer(DefaultBodyLimit::max(ocr::MAX_UPLOAD_BYTES))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth));
    Router::new()
        .route("/", get(home_page))
        .route("/healthz", get(healthz))
        .route("/version", get(version))
        .route("/favicon.ico", get(favicon))
        .route("/static/app.css", get(css))
        .route("/static/app.js", get(js))
        .route("/static/brand.css", get(brand_css))
        .route("/static/logo.svg", get(logo))
        .route("/login", get(login_page).post(login))
        .route("/login/password", get(password_login_page))
        .route("/login/code", post(send_login_code))
        .route("/login/code/verify", post(verify_login_code))
        .route("/register", get(register_page).post(register))
        .route("/invite/{token}", get(crate::invitations::invitation_page))
        .route(
            "/invite/{token}/accept",
            post(crate::invitations::accept_invitation),
        )
        .route("/oauth/google/start", get(google_start))
        .route("/oauth/google/callback", get(google_callback))
        .route("/share/{token}", get(crate::share_web::dashboard))
        .route("/share/{token}/brief", get(crate::share_web::brief))
        .route(
            "/share/{token}/measurements.csv",
            get(crate::share_web::csv),
        )
        .route(
            "/share/{token}/labs/{report_id}/original",
            get(crate::share_web::lab_original),
        )
        .route(
            "/share/{token}/photos/{photo_id}",
            get(crate::share_web::photo),
        )
        .route("/static/share.js", get(crate::share_web::share_js))
        .route("/static/share.css", get(crate::share_web::share_css))
        .route(
            "/mcp",
            post(crate::mcp::endpoint)
                .options(mcp_preflight)
                .layer(DefaultBodyLimit::max(ocr::MAX_UPLOAD_BYTES + 1024 * 1024))
                .layer(middleware::from_fn(mcp_cors)),
        )
        .route(
            "/.well-known/oauth-protected-resource",
            get(crate::mcp::protected_resource_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(crate::mcp::authorization_server_metadata),
        )
        .route("/oauth/register", post(crate::mcp::register_client))
        .route(
            "/oauth/device",
            get(crate::mcp::device_page).post(crate::mcp::start_device_authorization),
        )
        .route("/oauth/device/verify", post(crate::mcp::verify_device_code))
        .route(
            "/oauth/device/approve",
            post(crate::mcp::approve_device_code),
        )
        .route("/oauth/authorize", get(crate::mcp::authorize))
        .route(
            "/oauth/authorize/approve",
            post(crate::mcp::approve_authorize),
        )
        .route("/oauth/token", post(crate::mcp::token))
        .merge(protected)
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

/// CORS for the MCP endpoint only: browser-based MCP clients (ChatGPT /
/// Claude web testing tools) need preflight + `Access-Control-Allow-Origin`.
/// Deliberately no `Allow-Credentials`: browsers never send cookies
/// cross-origin here, so the session-cookie auth fallback stays
/// same-origin-only and bearer tokens remain the cross-origin credential.
async fn mcp_cors(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_ORIGIN,
        HeaderValue::from_static("*"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("POST, OPTIONS"),
    );
    headers.insert(
        header::ACCESS_CONTROL_ALLOW_HEADERS,
        HeaderValue::from_static(
            "authorization, content-type, mcp-protocol-version, mcp-session-id",
        ),
    );
    headers.insert(
        header::ACCESS_CONTROL_MAX_AGE,
        HeaderValue::from_static("86400"),
    );
    response
}

async fn mcp_preflight() -> impl IntoResponse {
    (
        StatusCode::NO_CONTENT,
        [
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
            (header::ACCESS_CONTROL_ALLOW_METHODS, "POST, OPTIONS"),
            (
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "authorization, content-type, mcp-protocol-version, mcp-session-id",
            ),
            (header::ACCESS_CONTROL_MAX_AGE, "86400"),
        ],
    )
}

#[derive(Deserialize, Default)]
struct LoginPageQuery {
    changed: Option<bool>,
    next: Option<String>,
}

/// With email configured, sign-in starts with an emailed code; otherwise
/// (typical self-hosted setup) it is the password form.
async fn login_page(
    State(state): State<AppState>,
    Query(query): Query<LoginPageQuery>,
) -> Result<Html<String>, AppError> {
    let notice = query
        .changed
        .unwrap_or(false)
        .then(|| "Password updated. Sign in again on this device.".into());
    let next = safe_next_owned(query.next.as_deref());
    if state.mailer.enabled() {
        return render(&code_email_step(&state, String::new(), next, None, notice));
    }
    render(&password_login_template(
        &state,
        String::new(),
        next,
        None,
        notice,
    ))
}

async fn password_login_page(
    State(state): State<AppState>,
    Query(query): Query<LoginPageQuery>,
) -> Result<Html<String>, AppError> {
    render(&password_login_template(
        &state,
        String::new(),
        safe_next_owned(query.next.as_deref()),
        None,
        None,
    ))
}

fn password_login_template(
    state: &AppState,
    identifier: String,
    next: Option<String>,
    error: Option<String>,
    notice: Option<String>,
) -> LoginTemplate {
    LoginTemplate {
        identifier,
        error,
        notice,
        next_query: next_query(next.as_deref()),
        next,
        google_enabled: google_enabled(state),
        email_login: state.mailer.enabled(),
    }
}

fn code_email_step(
    state: &AppState,
    email: String,
    next: Option<String>,
    error: Option<String>,
    notice: Option<String>,
) -> LoginCodeTemplate {
    LoginCodeTemplate {
        email,
        challenge: None,
        error,
        notice,
        next_query: next_query(next.as_deref()),
        next,
        google_enabled: google_enabled(state),
    }
}

fn code_entry_step(
    state: &AppState,
    email: String,
    challenge: String,
    next: Option<String>,
    error: Option<String>,
    notice: Option<String>,
) -> LoginCodeTemplate {
    LoginCodeTemplate {
        email,
        challenge: Some(challenge),
        error,
        notice,
        next_query: next_query(next.as_deref()),
        next,
        google_enabled: google_enabled(state),
    }
}

const LOGIN_CODE_TTL_MINUTES: i64 = 10;
const LOGIN_CODES_PER_EMAIL_PER_HOUR: i64 = 5;
const LOGIN_CODES_PER_IP_PER_HOUR: i64 = 20;
const LOGIN_CODES_TOTAL_PER_HOUR: i64 = 300;
const LOGIN_CODE_RESEND_SECONDS: i64 = 30;

#[derive(Deserialize)]
struct SendCodeForm {
    email: String,
    next: Option<String>,
    /// Set when resending from the code page, so a refusal can keep the
    /// person on that page with their current code still usable.
    challenge: Option<String>,
}

async fn send_login_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<SendCodeForm>,
) -> Result<Response, AppError> {
    require_form_origin(&state, &headers)?;
    let next = safe_next_owned(form.next.as_deref());
    if !state.mailer.enabled() {
        return Ok(
            Redirect::to(&format!("/login/password{}", next_query(next.as_deref())))
                .into_response(),
        );
    }
    let Ok(email) = normalize_email(&form.email) else {
        return render_status(
            &code_email_step(
                &state,
                form.email.trim().chars().take(254).collect(),
                next,
                Some("Enter a valid email address.".into()),
                None,
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    };
    let client_ip = client_ip(&headers);
    let now = Utc::now();
    let volume = db::login_code_volume(
        &state.db,
        &email,
        client_ip.as_deref(),
        now - chrono::Duration::hours(1),
    )
    .await?;
    let refusal = if volume
        .latest_for_email
        .is_some_and(|at| now - at < chrono::Duration::seconds(LOGIN_CODE_RESEND_SECONDS))
    {
        Some("We just sent a code. Give it a moment to arrive before asking for another.")
    } else if volume.for_email >= LOGIN_CODES_PER_EMAIL_PER_HOUR
        || volume.for_ip >= LOGIN_CODES_PER_IP_PER_HOUR
        || volume.total >= LOGIN_CODES_TOTAL_PER_HOUR
    {
        Some("Too many codes requested. Please wait a few minutes and try again.")
    } else {
        None
    };
    let current_challenge = form
        .challenge
        .filter(|value| !value.is_empty() && value.len() <= 128);
    if let Some(message) = refusal {
        let page = match current_challenge {
            Some(challenge) => {
                code_entry_step(&state, email, challenge, next, Some(message.into()), None)
            }
            None => code_email_step(&state, email, next, Some(message.into()), None),
        };
        return render_status(&page, StatusCode::TOO_MANY_REQUESTS);
    }
    let challenge = auth::new_action_token();
    let code = format!(
        "{:06}",
        rand::Rng::random_range(&mut rand::rng(), 0..1_000_000)
    );
    db::create_login_code(
        &state.db,
        &email,
        &challenge,
        &code,
        next.as_deref(),
        client_ip.as_deref(),
        LOGIN_CODE_TTL_MINUTES,
    )
    .await?;
    if let Err(error) = state
        .mailer
        .send(crate::email::login_code_email(&email, &code))
        .await
    {
        tracing::error!(%error, "sign-in code email failed");
        return render_status(
            &code_email_step(
                &state,
                email,
                next,
                Some("We couldn't send the email just now. Please try again in a minute.".into()),
                None,
            ),
            StatusCode::BAD_GATEWAY,
        );
    }
    let notice =
        current_challenge.map(|_| "New code sent. Earlier codes no longer work.".to_owned());
    Ok(render(&code_entry_step(
        &state, email, challenge, next, None, notice,
    ))?
    .into_response())
}

#[derive(Deserialize)]
struct VerifyCodeForm {
    challenge: String,
    email: String,
    code: String,
}

async fn verify_login_code(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<VerifyCodeForm>,
) -> Result<Response, AppError> {
    require_form_origin(&state, &headers)?;
    // People paste "123 456" or "123-456"; only the digits matter.
    let code: String = form.code.chars().filter(char::is_ascii_digit).collect();
    let email = normalize_email(&form.email).unwrap_or_default();
    let check = if code.len() == 6 && form.challenge.len() <= 128 {
        db::check_login_code(&state.db, &form.challenge, &code).await?
    } else {
        db::LoginCodeCheck::Wrong {
            attempts_left: db::LOGIN_CODE_MAX_ATTEMPTS,
        }
    };
    match check {
        db::LoginCodeCheck::Valid { email, next } => {
            let (user, created) = db::find_or_create_email_user(&state.db, &email).await?;
            if created {
                tracing::info!(user_id = user.id, "account created by emailed code");
            }
            let token = db::create_session(&state.db, user.id).await?;
            let destination = safe_login_next(next.as_deref()).unwrap_or("/app");
            Ok(session_redirect(
                destination,
                session_cookie(&state, &token, false),
            ))
        }
        db::LoginCodeCheck::Wrong { attempts_left } => render_status(
            &code_entry_step(
                &state,
                email,
                form.challenge,
                None,
                Some(format!(
                    "That code didn't match. Check the latest email and try again ({attempts_left} {} left).",
                    if attempts_left == 1 { "try" } else { "tries" }
                )),
                None,
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
        db::LoginCodeCheck::Unusable => render_status(
            &code_email_step(
                &state,
                email,
                None,
                Some(
                    "That code has expired or was replaced by a newer one. Request a new code."
                        .into(),
                ),
                None,
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    }
}

/// Best-effort client address for rate limiting only (never for auth).
/// Behind Cloudflare and the Coolify proxy the socket address is the proxy.
fn client_ip(headers: &HeaderMap) -> Option<String> {
    let header_value = |name: &str| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned)
    };
    header_value("cf-connecting-ip")
        .or_else(|| {
            header_value("x-forwarded-for")
                .and_then(|value| value.split(',').next().map(|ip| ip.trim().to_owned()))
        })
        .or_else(|| header_value("x-real-ip"))
        .filter(|ip| !ip.is_empty() && ip.len() <= 64)
}

async fn home_page(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, AppError> {
    // The app is not a second landing page: signed-in households go
    // straight to their dashboard, everyone else gets the sign-in form.
    // (Marketing lives on the public website, not in this codebase.)
    if let Some(token) = session_token(&state, &headers)
        && db::resolve_session(&state.db, token).await?.is_some()
    {
        return Ok(Redirect::to("/app").into_response());
    }
    if state.mailer.enabled() {
        return Ok(
            render(&code_email_step(&state, String::new(), None, None, None))?.into_response(),
        );
    }
    Ok(render(&password_login_template(
        &state,
        String::new(),
        None,
        None,
        None,
    ))?
    .into_response())
}

/// Password sign-up only exists when email is not configured; with email,
/// the code sign-in page creates accounts too.
async fn register_page(
    State(state): State<AppState>,
    Query(query): Query<LoginPageQuery>,
) -> Result<Response, AppError> {
    let next = safe_next_owned(query.next.as_deref());
    if state.mailer.enabled() {
        return Ok(Redirect::to(&format!("/login{}", next_query(next.as_deref()))).into_response());
    }
    Ok(render(&RegisterTemplate {
        display_name: String::new(),
        email: String::new(),
        error: None,
        next_query: next_query(next.as_deref()),
        next,
        google_enabled: google_enabled(&state),
    })?
    .into_response())
}

#[derive(Deserialize)]
struct LoginForm {
    identifier: String,
    password: String,
    next: Option<String>,
}

async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Result<Response, AppError> {
    require_form_origin(&state, &headers)?;
    let identifier = clean_required(&form.identifier, 254, "Email or username")?.to_owned();
    let valid = if let Some((user, hash)) = db::user_for_login(&state.db, &identifier).await? {
        auth::verify_password(form.password, hash)
            .await
            .then_some(user)
    } else {
        None
    };
    let Some(user) = valid else {
        return render_status(
            &password_login_template(
                &state,
                identifier,
                safe_next_owned(form.next.as_deref()),
                Some("Email/username or password is incorrect.".into()),
                None,
            ),
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    };
    let token = db::create_session(&state.db, user.id).await?;
    let destination = safe_login_next(form.next.as_deref()).unwrap_or("/app");
    Ok(session_redirect(
        destination,
        session_cookie(&state, &token, false),
    ))
}

#[derive(Deserialize)]
struct RegisterForm {
    display_name: String,
    email: String,
    password: String,
    next: Option<String>,
}

async fn register(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<RegisterForm>,
) -> Result<Response, AppError> {
    require_form_origin(&state, &headers)?;
    let next = safe_next_owned(form.next.as_deref());
    if state.mailer.enabled() {
        return Ok(Redirect::to(&format!("/login{}", next_query(next.as_deref()))).into_response());
    }
    let display_name = clean_required(&form.display_name, 80, "Name")?.to_owned();
    let email = normalize_email(&form.email)?;
    if form.password.chars().count() < 12 || form.password.chars().count() > 128 {
        return render_status(
            &RegisterTemplate {
                display_name,
                email,
                error: Some("Use a password between 12 and 128 characters.".into()),
                next_query: next_query(next.as_deref()),
                next,
                google_enabled: google_enabled(&state),
            },
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    if db::user_for_login(&state.db, &email).await?.is_some() {
        return render_status(
            &RegisterTemplate {
                display_name,
                email,
                error: Some("An account with that email already exists.".into()),
                next_query: next_query(next.as_deref()),
                next,
                google_enabled: google_enabled(&state),
            },
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    let password_hash = auth::hash_password(form.password).await?;
    let user = db::create_account(&state.db, &email, &display_name, &password_hash).await?;
    let token = db::create_session(&state.db, user.id).await?;
    Ok(session_redirect(
        safe_login_next(next.as_deref()).unwrap_or("/app"),
        session_cookie(&state, &token, false),
    ))
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    if let Some(token) = session_token(&state, &headers) {
        db::revoke_session(&state.db, token).await?;
    }
    Ok(session_redirect("/login", session_cookie(&state, "", true)))
}

fn google_enabled(state: &AppState) -> bool {
    state
        .config
        .google_client_id
        .as_ref()
        .is_some_and(|value| !value.trim().is_empty())
        && state
            .config
            .google_client_secret
            .as_ref()
            .is_some_and(|value| !value.trim().is_empty())
}

/// Redirect URI registered in Google Cloud Console. Explicit APP_BASE_URL
/// wins (managed hosting); otherwise derived proxy-aware per request, which
/// is what self-hosters need without extra configuration.
fn google_redirect_uri(state: &AppState, headers: &HeaderMap) -> String {
    if let Some(base) = state.config.app_base_url.as_deref() {
        return format!("{}/oauth/google/callback", base.trim_end_matches('/'));
    }
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .unwrap_or(if state.config.production {
            "https"
        } else {
            "http"
        });
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("localhost:3000");
    format!("{scheme}://{host}/oauth/google/callback")
}

async fn google_start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<LoginPageQuery>,
) -> Result<Response, AppError> {
    let Some(client_id) = state.config.google_client_id.clone() else {
        return Ok(Redirect::to("/login").into_response());
    };
    let login_state = auth::new_action_token();
    // Keep the ChatGPT/assistant authorization in flight across the Google
    // round trip; the callback re-validates it before redirecting.
    let next = safe_login_next(query.next.as_deref()).unwrap_or("/app");
    db::create_oauth_state(&state.db, &login_state, Some(next), 10).await?;
    let url = format!(
        "https://accounts.google.com/o/oauth2/v2/auth?response_type=code&client_id={}&redirect_uri={}&scope={}&state={}",
        urlencoding::encode(&client_id),
        urlencoding::encode(&google_redirect_uri(&state, &headers)),
        urlencoding::encode("openid email profile"),
        urlencoding::encode(&login_state),
    );
    Ok(Redirect::to(&url).into_response())
}

#[derive(Deserialize)]
struct GoogleCallbackQuery {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

async fn google_callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(query): Query<GoogleCallbackQuery>,
) -> Result<Response, AppError> {
    // Fail closed: any provider error, missing field, or unknown/expired
    // state lands back on the login page, never in a session.
    let (Some(code), Some(login_state)) = (query.code, query.state) else {
        return Ok(Redirect::to("/login").into_response());
    };
    if query.error.is_some() {
        return Ok(Redirect::to("/login").into_response());
    }
    let next = db::consume_oauth_state(&state.db, &login_state)
        .await?
        .and_then(|value| safe_login_next(Some(value).as_deref()).map(str::to_owned))
        .unwrap_or_else(|| "/app".to_owned());
    let (Some(client_id), Some(client_secret)) = (
        state.config.google_client_id.clone(),
        state.config.google_client_secret.clone(),
    ) else {
        return Ok(Redirect::to("/login").into_response());
    };
    let client = reqwest::Client::new();
    let body = format!(
        "code={}&client_id={}&client_secret={}&redirect_uri={}&grant_type=authorization_code",
        urlencoding::encode(&code),
        urlencoding::encode(&client_id),
        urlencoding::encode(&client_secret),
        urlencoding::encode(&google_redirect_uri(&state, &headers)),
    );
    let token_value: serde_json::Value = client
        .post("https://oauth2.googleapis.com/token")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|error| anyhow::anyhow!("Google token exchange failed: {error}"))?
        .error_for_status()
        .map_err(|error| anyhow::anyhow!("Google token exchange rejected: {error}"))?
        .json()
        .await
        .map_err(|error| anyhow::anyhow!("Google token response unreadable: {error}"))?;
    let Some(access_token) = token_value
        .get("access_token")
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(Redirect::to("/login").into_response());
    };
    let profile: serde_json::Value = client
        .get("https://openidconnect.googleapis.com/v1/userinfo")
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|error| anyhow::anyhow!("Google profile fetch failed: {error}"))?
        .error_for_status()
        .map_err(|error| anyhow::anyhow!("Google profile rejected: {error}"))?
        .json()
        .await
        .map_err(|error| anyhow::anyhow!("Google profile unreadable: {error}"))?;
    let verified = profile
        .get("email_verified")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let (Some(google_sub), Some(email)) = (
        profile.get("sub").and_then(serde_json::Value::as_str),
        profile.get("email").and_then(serde_json::Value::as_str),
    ) else {
        return Ok(Redirect::to("/login").into_response());
    };
    if !verified {
        return Ok(Redirect::to("/login").into_response());
    }
    let display_name = profile
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or("Pet owner"));
    let user = db::find_or_create_google_user(&state.db, google_sub, email, display_name).await?;
    let token = db::create_session(&state.db, user.id).await?;
    Ok(session_redirect(
        &next,
        session_cookie(&state, &token, false),
    ))
}

async fn render_account_page(
    state: &AppState,
    user: UserAccount,
    error: Option<String>,
    new_token: Option<(String, String)>,
) -> Result<Html<String>, AppError> {
    render(&AccountTemplate {
        tokens: db::list_api_tokens(&state.db, user.id).await?,
        user,
        error,
        new_token,
    })
}

#[derive(Deserialize)]
struct ApiTokenForm {
    name: String,
}

async fn create_api_token_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<ApiTokenForm>,
) -> Result<Response, AppError> {
    let name = form.name.trim();
    if name.is_empty() || name.chars().count() > 80 {
        return Ok(render_account_page(
            &state,
            user,
            Some("Give the token a short name (1-80 characters).".into()),
            None,
        )
        .await?
        .into_response());
    }
    let (id, token) = db::create_api_token(&state.db, user.id, user.household_id, name).await?;
    let _ = id;
    Ok(
        render_account_page(&state, user, None, Some((name.to_owned(), token)))
            .await?
            .into_response(),
    )
}

async fn revoke_api_token_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    db::revoke_api_token(&state.db, user.household_id, user.id, id).await?;
    Ok(Redirect::to("/account").into_response())
}

async fn account_page(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
) -> Result<Html<String>, AppError> {
    render(&AccountTemplate {
        tokens: db::list_api_tokens(&state.db, user.id).await?,
        user,
        error: None,
        new_token: None,
    })
}

#[derive(Deserialize)]
struct PasswordForm {
    current_password: String,
    new_password: String,
}

async fn change_password(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<PasswordForm>,
) -> Result<Response, AppError> {
    let current_valid =
        if let Some((_, hash)) = db::user_for_login(&state.db, &user.username).await? {
            auth::verify_password(form.current_password, hash).await
        } else {
            false
        };
    if !current_valid {
        return render_status(
            &AccountTemplate {
                tokens: db::list_api_tokens(&state.db, user.id).await?,
                user,
                error: Some("Current password is incorrect.".into()),
                new_token: None,
            },
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    if form.new_password.chars().count() < 12 || form.new_password.chars().count() > 128 {
        return render_status(
            &AccountTemplate {
                tokens: db::list_api_tokens(&state.db, user.id).await?,
                user,
                error: Some("Use a new password between 12 and 128 characters.".into()),
                new_token: None,
            },
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    let password_hash = auth::hash_password(form.new_password).await?;
    db::update_password_and_revoke_sessions(&state.db, &user, &password_hash).await?;
    Ok(session_redirect(
        "/login?changed=true",
        session_cookie(&state, "", true),
    ))
}

#[derive(Deserialize, Default)]
struct IndexQuery {
    pet: Option<i64>,
    view: Option<String>,
    date: Option<String>,
}

/// Which tab of the console is showing. Phase 1 only: each tab is rendered from
/// its own template struct carrying only the data that tab needs, so `index`
/// stops running all nine queries on every load. See `UI_REDESIGN_PLAN.md` §4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConsoleView {
    Timeline,
    Food,
    Plan,
    Labs,
    Photos,
    Passports,
    Sharing,
}

impl ConsoleView {
    /// Unknown or missing values fall back to the timeline rather than erroring.
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("food") => Self::Food,
            Some("plan") => Self::Plan,
            Some("labs") => Self::Labs,
            Some("photos") => Self::Photos,
            Some("passports") => Self::Passports,
            Some("sharing") => Self::Sharing,
            _ => Self::Timeline,
        }
    }
    fn is_timeline(self) -> bool {
        self == Self::Timeline
    }
    fn is_food(self) -> bool {
        self == Self::Food
    }
    fn is_plan(self) -> bool {
        self == Self::Plan
    }
    fn is_labs(self) -> bool {
        self == Self::Labs
    }
    fn is_photos(self) -> bool {
        self == Self::Photos
    }
    fn is_sharing(self) -> bool {
        self == Self::Sharing
    }
    fn is_passports(self) -> bool {
        self == Self::Passports
    }
    fn label(self) -> &'static str {
        match self {
            Self::Timeline => "Timeline",
            Self::Food => "Food",
            Self::Plan => "Plan",
            Self::Labs => "Labs",
            Self::Photos => "Photos",
            Self::Passports => "Passport",
            Self::Sharing => "Sharing",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Timeline => "timeline",
            Self::Food => "food",
            Self::Plan => "plan",
            Self::Labs => "labs",
            Self::Photos => "photos",
            Self::Passports => "passports",
            Self::Sharing => "sharing",
        }
    }
}

/// How many timeline entries a page shows. `render_tab_from_data` and the
/// `/app/timeline/older` fragment both request `TIMELINE_PAGE_SIZE + 1` from
/// `db::list_timeline` and hand the result to `paginate_timeline`, which is the
/// cheapest way to know whether a further page exists without guessing from a
/// full page happening to come back exactly full.
const TIMELINE_PAGE_SIZE: u64 = 20;

/// One calendar-day group of the merged timeline (`UI_REDESIGN_PLAN.md` §3's
/// `── 25 Jul ──` headers). `label` is `None` for a group that continues a day
/// already headed on an earlier page — see `group_timeline_by_day` — so
/// "Load older" never prints a duplicate date header for the day it split on.
struct TimelineDay {
    label: Option<String>,
    entries: Vec<TimelineEntry>,
}

/// Keyset cursor for "Load older", pre-formatted as a ready-to-append,
/// already-percent-encoded query string fragment so the template never touches
/// a timestamp directly.
struct TimelineCursor {
    query: String,
}

impl TimelineCursor {
    fn new((at, id): (DateTime<Utc>, i64)) -> Self {
        Self {
            query: format!(
                "before_at={}&before_id={id}",
                urlencoding::encode(&at.to_rfc3339())
            ),
        }
    }
}

/// Splits a batch fetched as `TIMELINE_PAGE_SIZE + 1` rows into the page to
/// display plus, if that extra row came back, the cursor for the next page.
/// Fetching one row past the page size is enough to answer "is there more"
/// exactly (see `db::list_timeline`'s doc comment on the federated top-k bound
/// this relies on) instead of guessing from a full page happening to come back
/// exactly full, which would show a "Load older" button that dead-ends once.
fn paginate_timeline(
    mut entries: Vec<TimelineEntry>,
    page_size: u64,
) -> (Vec<TimelineEntry>, Option<TimelineCursor>) {
    let page_size = page_size as usize;
    if entries.len() > page_size {
        entries.truncate(page_size);
        let cursor = entries
            .last()
            .map(|entry| TimelineCursor::new(entry.sort_key()));
        (entries, cursor)
    } else {
        (entries, None)
    }
}

/// Groups an already time-descending page of entries into calendar-day blocks.
/// `continue_date`, when it matches the first entry's date, suppresses that
/// first group's header: the caller is `/app/timeline/older` continuing a page
/// whose last-shown day was already headed before this batch was appended.
fn group_timeline_by_day(
    entries: Vec<TimelineEntry>,
    continue_date: Option<NaiveDate>,
) -> Vec<TimelineDay> {
    let mut days: Vec<TimelineDay> = Vec::new();
    let mut current_date: Option<NaiveDate> = None;
    for entry in entries {
        let date = entry.sort_key().0.date_naive();
        if current_date != Some(date) {
            let label = if days.is_empty() && continue_date == Some(date) {
                None
            } else {
                Some(date.format("%d %b").to_string())
            };
            days.push(TimelineDay {
                label,
                entries: Vec::new(),
            });
            current_date = Some(date);
        }
        days.last_mut()
            .expect("a group was just pushed above")
            .entries
            .push(entry);
    }
    days
}

/// Data shared across the pet-header metrics strip and, when the matching tab is
/// selected, reused directly by that tab instead of being queried twice.
struct ConsoleData {
    events: Vec<HealthEvent>,
    weights: Vec<WeightEntry>,
    shares: Vec<ShareGrant>,
    prescriptions: Vec<MedicationPrescription>,
}

async fn load_console_data(
    state: &AppState,
    household_id: i64,
    pet_id: i64,
) -> Result<ConsoleData, AppError> {
    let events = db::list_events(&state.db, household_id, Some(pet_id), 50).await?;
    let weights = db::list_weights(&state.db, household_id, pet_id).await?;
    let shares = db::list_shares(&state.db, household_id).await?;
    let prescriptions = db::list_prescriptions(&state.db, household_id, pet_id, 20).await?;
    Ok(ConsoleData {
        events,
        weights,
        shares,
        prescriptions,
    })
}

/// Runs only the extra queries the selected tab needs on top of `ConsoleData`
/// (already loaded for the pet-header metrics strip) and renders that tab's
/// fragment to a string. Used both by the full `/app` page load and by the
/// `/app/tab/{view}` HTMX fragment route, so a full page load and an in-app tab
/// switch always agree on markup.
async fn render_tab_from_data(
    state: &AppState,
    household_id: i64,
    pet: &Pet,
    view: ConsoleView,
    data: ConsoleData,
    selected_date: Option<&str>,
) -> Result<String, AppError> {
    let html = match view {
        ConsoleView::Timeline => {
            // The old knowledge card (with `related_count`) that used to live
            // here, scoped to only the most recent event, is gone — Phase 4
            // replaced it with a per-entry drawer (`event_drawer`) opened from
            // whichever entry the visitor actually clicks.
            let raw_entries = db::list_timeline(
                &state.db,
                household_id,
                pet.id,
                None,
                TIMELINE_PAGE_SIZE + 1,
            )
            .await?;
            let (entries, next_cursor) = paginate_timeline(raw_entries, TIMELINE_PAGE_SIZE);
            let entries_count = entries.len();
            TabTimelineTemplate {
                pet_id: pet.id,
                days: group_timeline_by_day(entries, None),
                entries_count,
                next_cursor,
                load_more_oob: false,
            }
            .render()?
        }
        ConsoleView::Food => {
            render_food_tab(
                state,
                household_id,
                pet,
                selected_date,
                &data.weights,
                None,
                None,
                None,
            )
            .await?
        }
        ConsoleView::Plan => {
            let adherence = db::list_adherence(&state.db, household_id, pet.id, 30).await?;
            let medications = db::list_medications(&state.db, household_id, pet.id, 20).await?;
            let active_prescriptions = data
                .prescriptions
                .iter()
                .filter(|prescription| prescription.status == "active")
                .cloned()
                .collect();
            TabPlanTemplate {
                pet: pet.clone(),
                prescriptions: data.prescriptions,
                active_prescriptions,
                adherence,
                medications,
                weights: data.weights,
            }
            .render()?
        }
        ConsoleView::Labs => {
            let lab_reports = db::list_lab_reports(&state.db, household_id, pet.id).await?;
            TabLabsTemplate {
                pet: pet.clone(),
                lab_reports,
            }
            .render()?
        }
        ConsoleView::Photos => render_photos_tab(state, household_id, pet).await?,
        ConsoleView::Passports => {
            let passports = db::list_pet_passports(&state.db, household_id, pet.id).await?;
            TabPassportsTemplate {
                pet: pet.clone(),
                passports,
            }
            .render()?
        }
        ConsoleView::Sharing => TabSharingTemplate {
            pet: pet.clone(),
            shares: data.shares,
            new_share_path: None,
        }
        .render()?,
    };
    Ok(html)
}

async fn index(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<IndexQuery>,
) -> Result<Html<String>, AppError> {
    let pets = db::list_pets(&state.db, user.household_id).await?;
    let selected_pet = match query.pet.or_else(|| pets.first().map(|pet| pet.id)) {
        Some(id) => db::get_pet(&state.db, user.household_id, id).await?,
        None => None,
    };
    let view = ConsoleView::parse(query.view.as_deref());
    let mut tab_html = String::new();
    let mut assistant_html = String::new();
    let mut events_count = 0;
    let mut latest_weight = None;
    let mut header_weight_kg = None;
    let mut shares_count = 0;
    let mut active_prescription_count = 0;
    if let Some(pet) = &selected_pet {
        let data = load_console_data(&state, user.household_id, pet.id).await?;
        events_count = data.events.len();
        latest_weight = data.weights.first().cloned();
        header_weight_kg = latest_weight
            .as_ref()
            .map(|weight| weight.weight_kg)
            .or(pet.weight_kg);
        shares_count = data.shares.len();
        active_prescription_count = data
            .prescriptions
            .iter()
            .filter(|item| item.status == "active")
            .count();
        assistant_html =
            render_assistant_workbench(pet, view, "record", Vec::new(), None, None, None)?;
        tab_html = render_tab_from_data(
            &state,
            user.household_id,
            pet,
            view,
            data,
            query.date.as_deref(),
        )
        .await?;
    }
    render(&ConsoleTemplate {
        user,
        pets,
        selected_pet,
        view,
        tab_html,
        assistant_html,
        events_count,
        latest_weight,
        header_weight_kg,
        shares_count,
        active_prescription_count,
    })
}

/// `GET /app/tab/{view}` — the HTMX fragment counterpart of `index`. Returns just
/// the tab body so switching tabs is a bounded swap, not a full page reload.
/// Household-scoped via `db::get_pet(household_id, pet_id)`: the pet id from the
/// query string is never trusted without that check.
async fn tab_fragment(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(view): Path<String>,
    Query(query): Query<IndexQuery>,
) -> Result<Html<String>, AppError> {
    let pet_id = query.pet.ok_or_else(AppError::not_found)?;
    let pet = db::get_pet(&state.db, user.household_id, pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let view = ConsoleView::parse(Some(&view));
    let data = load_console_data(&state, user.household_id, pet.id).await?;
    let html = render_tab_from_data(
        &state,
        user.household_id,
        &pet,
        view,
        data,
        query.date.as_deref(),
    )
    .await?;
    Ok(Html(html))
}

/// `true` for an `hx-get`/`hx-post` request (htmx always sends this header),
/// `false` for a plain browser navigation or form submission. Every
/// `+ Record` fragment route and dialog-form POST branches on this: htmx
/// requests get the small fragment meant for a `<dialog>` or an
/// out-of-band swap, anything else gets a full, standalone response so the
/// same route works with the dialog system turned off (`UI_REDESIGN_PLAN.md`
/// §4A's progressive-enhancement constraint).
fn wants_fragment(headers: &HeaderMap) -> bool {
    headers
        .get("hx-request")
        .is_some_and(|value| value == "true")
}

#[derive(Deserialize)]
struct PetQuery {
    pet: i64,
}

/// Wraps a `+ Record` dialog form (or the drawer body) for direct, non-htmx
/// navigation: the fragment routes this feeds are built to render *just* the
/// form/detail partial for `hx-get`, but hitting the same URL directly in a
/// browser must still produce a usable page, not a bare, unstyled `<form>`
/// dropped in with no chrome (`UI_REDESIGN_PLAN.md` §4A).
fn standalone_or_fragment(
    headers: &HeaderMap,
    title: &str,
    pet: &Pet,
    body: String,
) -> Result<Html<String>, AppError> {
    if wants_fragment(headers) {
        Ok(Html(body))
    } else {
        render(&StandaloneTemplate {
            title: title.to_owned(),
            pet_id: pet.id,
            pet_name: pet.name.clone(),
            body,
        })
    }
}

async fn record_form_food(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<PetQuery>,
    headers: HeaderMap,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let foods =
        crate::nutrition::list_foods(&state.db, user.household_id, None, None, false, false, 100)
            .await?;
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    let body = FormFoodTemplate {
        pet: pet.clone(),
        foods,
        today,
    }
    .render()?;
    standalone_or_fragment(&headers, "Log food or meal", &pet, body)
}

#[allow(clippy::too_many_arguments)]
async fn render_food_tab(
    state: &AppState,
    household_id: i64,
    pet: &Pet,
    selected_date: Option<&str>,
    weights: &[WeightEntry],
    notice: Option<String>,
    error_msg: Option<String>,
    undo_entry_id: Option<i64>,
) -> Result<String, AppError> {
    let today = Utc::now().date_naive();
    let day = selected_date
        .and_then(|raw| NaiveDate::parse_from_str(raw.trim(), "%Y-%m-%d").ok())
        .filter(|d| *d <= today + chrono::Duration::days(1))
        .unwrap_or(today);
    let selected_str = day.format("%Y-%m-%d").to_string();
    let prev_date = (day - chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let next_date = (day + chrono::Duration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let is_today = day >= today;

    let day_page = crate::nutrition::list_food_entries(
        &state.db,
        household_id,
        pet.id,
        crate::nutrition::FoodEntryFilter {
            since: Some(selected_str.clone()),
            until: Some(selected_str.clone()),
            limit: 100,
            ..Default::default()
        },
    )
    .await?;
    let recent_page = crate::nutrition::list_food_entries(
        &state.db,
        household_id,
        pet.id,
        crate::nutrition::FoodEntryFilter {
            limit: 20,
            ..Default::default()
        },
    )
    .await?;
    let active_target =
        crate::nutrition::get_active_target(&state.db, household_id, pet.id).await?;
    let day_summary =
        crate::nutrition::summarize_day(&selected_str, &day_page.items, active_target.as_ref());
    let trends = crate::nutrition::load_trend_report(
        &state.db,
        household_id,
        pet.id,
        day - chrono::Duration::days(29),
        day,
    )
    .await?;
    let chart = crate::nutrition::build_weight_calorie_chart(
        &trends.daily,
        weights,
        active_target.as_ref(),
    );
    let foods =
        crate::nutrition::list_foods(&state.db, household_id, None, None, false, false, 150)
            .await?;
    let pet_foods = crate::food_library::list_pet_foods(&state.db, household_id, pet.id, 8).await?;
    let pet_favorite_ids: Vec<i64> = pet_foods
        .iter()
        .filter(|c| c.pet_favorite)
        .map(|c| c.food.id)
        .collect();
    let frequent_foods: Vec<crate::nutrition::FoodItem> = pet_foods
        .into_iter()
        .filter(|c| c.pet_favorite || c.last_logged_on.is_some() || c.food.is_favorite)
        .map(|c| c.food)
        .collect();
    let bowls = crate::feeding_sessions::list_bowls(&state.db, household_id, false).await?;
    let open_sessions = crate::feeding_sessions::list_sessions(
        &state.db,
        household_id,
        Some(pet.id),
        Some("open"),
        20,
    )
    .await?;
    let recent_sessions: Vec<crate::feeding_sessions::SessionView> =
        crate::feeding_sessions::list_sessions(
            &state.db,
            household_id,
            Some(pet.id),
            Some("any"),
            12,
        )
        .await?
        .into_iter()
        .filter(|v| v.session.status != "open")
        .take(6)
        .collect();
    let bowl_visits = crate::bowl_visits::list_visits(
        &state.db,
        household_id,
        pet.id,
        &crate::bowl_visits::since_date(14),
        false,
        200,
    )
    .await?;
    let bowl_visit_days = crate::bowl_visits::summarize(&bowl_visits);
    let bowl_visits: Vec<crate::bowl_visits::BowlVisit> =
        bowl_visits.into_iter().take(12).collect();

    Ok(TabFoodTemplate {
        pet: pet.clone(),
        selected_date: selected_str,
        prev_date,
        next_date,
        is_today,
        day_summary,
        day_entries: day_page.items,
        recent_entries: recent_page.items,
        trends,
        chart,
        foods,
        frequent_foods,
        pet_favorite_ids,
        bowls,
        open_sessions,
        recent_sessions,
        bowl_visits,
        bowl_visit_days,
        active_target,
        notice,
        error_msg,
        undo_entry_id,
    }
    .render()?)
}

fn food_tab_response(
    headers: &HeaderMap,
    pet_id: i64,
    selected_date: &str,
    redirect_to_tab: bool,
    html: String,
) -> Response {
    if wants_fragment(headers) && !redirect_to_tab {
        Html(html).into_response()
    } else {
        Redirect::to(&format!(
            "/app?pet={pet_id}&view=food&date={}",
            urlencoding::encode(selected_date)
        ))
        .into_response()
    }
}

#[derive(Deserialize)]
struct FoodEntryForm {
    pet_id: i64,
    #[serde(default)]
    selected_date: Option<String>,
    #[serde(default)]
    redirect_to_tab: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    food_item_id: Option<i64>,
    #[serde(default)]
    food_name: Option<String>,
    intake_status: String,
    #[serde(default)]
    appetite: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    offered_amount: Option<f64>,
    #[serde(default)]
    offered_unit: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    consumed_amount: Option<f64>,
    #[serde(default)]
    consumed_unit: Option<String>,
    #[serde(default)]
    is_approximate: Option<String>,
    #[serde(default)]
    fed_on: Option<String>,
    #[serde(default)]
    meal_label: Option<String>,
    #[serde(default)]
    preparation: Option<String>,
    #[serde(default)]
    original_wording: Option<String>,
}

async fn create_food_entry_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<FoodEntryForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let today = Utc::now().date_naive().format("%Y-%m-%d").to_string();
    let fed_on = form
        .fed_on
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&today)
        .to_owned();
    let selected_date = form
        .selected_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&fed_on)
        .to_owned();
    let food_name_clean = clean_optional(form.food_name.as_deref(), 140).map(ToOwned::to_owned);
    let fallback_wording = if let Some(ref name) = food_name_clean {
        format!("{}: {}", form.intake_status, name)
    } else {
        format!("Logged feeding ({})", form.intake_status)
    };
    let wording = clean_optional(form.original_wording.as_deref(), 2000)
        .map(ToOwned::to_owned)
        .unwrap_or(fallback_wording);
    let inline_snapshot = if form.food_item_id.is_none() {
        food_name_clean.map(|food_name| crate::nutrition::NutritionSnapshot {
            food_name,
            nutrition_confidence: "unknown".into(),
            ..Default::default()
        })
    } else {
        None
    };
    let item = crate::nutrition::NewFoodIntakeItem {
        food_item_id: form.food_item_id,
        inline_snapshot,
        intake_status: form.intake_status.clone(),
        appetite: clean_optional(form.appetite.as_deref(), 30).map(ToOwned::to_owned),
        offered_amount: form.offered_amount,
        offered_unit: clean_optional(form.offered_unit.as_deref(), 40).map(ToOwned::to_owned),
        consumed_amount: form.consumed_amount,
        consumed_unit: clean_optional(form.consumed_unit.as_deref(), 40).map(ToOwned::to_owned),
        is_approximate: form.is_approximate.is_some(),
        preparation: clean_optional(form.preparation.as_deref(), 200).map(ToOwned::to_owned),
        original_wording: wording,
        notes: None,
    };
    let now_rfc3339 = Utc::now().to_rfc3339();
    let (fed_at, precision) = if fed_on == today {
        (Some(now_rfc3339.as_str()), "recorded")
    } else {
        (None, "date_only")
    };
    let outcome = crate::nutrition::record_meal_entries(
        &state.db,
        user.household_id,
        pet.id,
        &user.audit_actor(),
        "manual_web",
        &fed_on,
        fed_at,
        precision,
        clean_optional(form.meal_label.as_deref(), 40),
        None,
        vec![item],
    )
    .await;
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let (notice, err) = match outcome {
        Ok(res) => (
            Some(format!(
                "Recorded {} for {}.",
                res.entries
                    .first()
                    .map(|e| e.display_food_name())
                    .unwrap_or_else(|| "feeding".into()),
                fed_on
            )),
            None,
        ),
        Err(e) => (None, Some(e.to_string())),
    };
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        notice,
        err,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        form.redirect_to_tab.is_some(),
        html,
    ))
}

#[derive(Deserialize)]
struct FoodEntryUpdateForm {
    pet_id: i64,
    #[serde(default)]
    selected_date: Option<String>,
    intake_status: String,
    #[serde(default)]
    appetite: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    consumed_amount: Option<f64>,
    #[serde(default)]
    consumed_unit: Option<String>,
    fed_on: String,
    #[serde(default)]
    meal_label: Option<String>,
    original_wording: String,
}

async fn update_food_entry_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodEntryUpdateForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&form.fed_on)
        .to_owned();
    let patch = crate::nutrition::FoodIntakePatch {
        intake_status: Some(form.intake_status),
        appetite: Some(clean_optional(form.appetite.as_deref(), 30).map(ToOwned::to_owned)),
        consumed_amount: Some(form.consumed_amount),
        consumed_unit: Some(
            clean_optional(form.consumed_unit.as_deref(), 40).map(ToOwned::to_owned),
        ),
        fed_on: Some(form.fed_on),
        meal_label: Some(clean_optional(form.meal_label.as_deref(), 40).map(ToOwned::to_owned)),
        original_wording: Some(form.original_wording),
        ..Default::default()
    };
    let outcome = crate::nutrition::update_food_entry(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        id,
        patch,
    )
    .await;
    let (notice, err) = match outcome {
        Ok(Some(_)) => (Some("Feeding entry updated.".into()), None),
        Ok(None) => (None, Some("Feeding entry not found.".into())),
        Err(e) => (None, Some(e.to_string())),
    };
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        notice,
        err,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

#[derive(Deserialize)]
struct FoodTabActionForm {
    pet_id: i64,
    #[serde(default)]
    selected_date: Option<String>,
}

async fn delete_food_entry_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodTabActionForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string());
    let deleted =
        crate::nutrition::delete_food_entry(&state.db, user.household_id, &user.audit_actor(), id)
            .await?;
    let (notice, undo_id) = match deleted {
        Some(entry) => (
            Some(format!("Removed '{}'.", entry.display_food_name())),
            Some(entry.id),
        ),
        None => (Some("Entry was already removed.".into()), None),
    };
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        notice,
        None,
        undo_id,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

async fn restore_food_entry_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodTabActionForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string());
    let restored =
        crate::nutrition::restore_food_entry(&state.db, user.household_id, &user.audit_actor(), id)
            .await?;
    let notice = match restored {
        Some(entry) => Some(format!("Restored '{}'.", entry.display_food_name())),
        None => Some("Entry could not be restored.".into()),
    };
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        notice,
        None,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

#[derive(Deserialize)]
struct FoodCatalogueForm {
    pet_id: i64,
    #[serde(default)]
    selected_date: Option<String>,
    name: String,
    #[serde(default)]
    brand: Option<String>,
    #[serde(default)]
    variant: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    completeness: Option<String>,
    #[serde(default)]
    serving_label: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    serving_size_value: Option<f64>,
    #[serde(default)]
    serving_size_unit: Option<String>,
    #[serde(default)]
    nutrition_basis: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    kcal_per_basis: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    protein_g: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    fat_g: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    phosphorus_mg: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    sodium_mg: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    moisture_pct: Option<f64>,
    #[serde(default)]
    nutrition_confidence: Option<String>,
    #[serde(default)]
    nutrition_source: Option<String>,
    #[serde(default)]
    is_favorite: Option<String>,
    #[serde(default)]
    nutrition_source_date: Option<String>,
    #[serde(default)]
    aliases: Option<String>,
    #[serde(default)]
    conversion_unit: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    conversion_amount: Option<f64>,
    #[serde(default)]
    conversion_base_unit: Option<String>,
}

async fn create_food_catalogue_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<FoodCatalogueForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string());
    let input = crate::nutrition::NewFoodItem {
        name: form.name,
        brand: clean_optional(form.brand.as_deref(), 100).map(ToOwned::to_owned),
        variant: clean_optional(form.variant.as_deref(), 120).map(ToOwned::to_owned),
        category: clean_optional(form.category.as_deref(), 40)
            .unwrap_or("commercial_wet")
            .to_owned(),
        food_form: None,
        completeness: clean_optional(form.completeness.as_deref(), 30)
            .unwrap_or("unknown")
            .to_owned(),
        serving_size_value: form.serving_size_value,
        serving_size_unit: clean_optional(form.serving_size_unit.as_deref(), 30)
            .map(ToOwned::to_owned),
        serving_label: clean_optional(form.serving_label.as_deref(), 40).map(ToOwned::to_owned),
        nutrition_basis: clean_optional(form.nutrition_basis.as_deref(), 30).map(ToOwned::to_owned),
        kcal_per_basis: form.kcal_per_basis,
        protein_g: form.protein_g,
        fat_g: form.fat_g,
        phosphorus_mg: form.phosphorus_mg,
        sodium_mg: form.sodium_mg,
        moisture_pct: form.moisture_pct,
        nutrition_confidence: clean_optional(form.nutrition_confidence.as_deref(), 30)
            .unwrap_or("")
            .to_owned(),
        nutrition_source: clean_optional(form.nutrition_source.as_deref(), 500)
            .map(ToOwned::to_owned),
        notes: None,
        is_favorite: form.is_favorite.is_some(),
        nutrition_source_date: clean_optional(form.nutrition_source_date.as_deref(), 10)
            .map(ToOwned::to_owned),
        aliases: form
            .aliases
            .as_deref()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(ToOwned::to_owned)
            .collect(),
        unit_conversions: match (
            clean_optional(form.conversion_unit.as_deref(), 40),
            form.conversion_amount,
        ) {
            (Some(unit), Some(amount)) => vec![crate::nutrition::UnitConversion {
                id: None,
                unit: unit.to_owned(),
                amount,
                base_unit: clean_optional(form.conversion_base_unit.as_deref(), 5)
                    .unwrap_or("g")
                    .to_owned(),
                source: clean_optional(form.nutrition_source.as_deref(), 300)
                    .map(ToOwned::to_owned),
            }],
            _ => Vec::new(),
        },
    };
    let (notice, err) = match crate::nutrition::create_food(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        input,
    )
    .await
    {
        Ok(food) => (
            Some(format!(
                "Added '{}' to household food catalogue.",
                food.display_name()
            )),
            None,
        ),
        Err(e) => (None, Some(e.to_string())),
    };
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        notice,
        err,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

async fn toggle_food_favorite_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodTabActionForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string());
    if let Some(existing) = crate::nutrition::get_food(&state.db, user.household_id, id).await? {
        let patch = crate::nutrition::FoodItemPatch {
            is_favorite: Some(!existing.is_favorite),
            ..Default::default()
        };
        crate::nutrition::update_food(&state.db, user.household_id, &user.audit_actor(), id, patch)
            .await?;
    }
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        None,
        None,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

#[derive(Deserialize)]
struct FoodTargetForm {
    pet_id: i64,
    #[serde(default)]
    selected_date: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    daily_kcal_min: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    daily_kcal_max: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    daily_phosphorus_mg_max: Option<f64>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    daily_sodium_mg_max: Option<f64>,
    source: String,
    source_note: String,
    #[serde(default)]
    effective_from: Option<String>,
}

async fn set_food_target_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<FoodTargetForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string());
    let input = crate::nutrition::NewNutritionTarget {
        daily_kcal_min: form.daily_kcal_min,
        daily_kcal_max: form.daily_kcal_max,
        daily_phosphorus_mg_max: form.daily_phosphorus_mg_max,
        daily_sodium_mg_max: form.daily_sodium_mg_max,
        source: form.source,
        source_note: form.source_note,
        effective_from: clean_optional(form.effective_from.as_deref(), 20).map(ToOwned::to_owned),
        ..Default::default()
    };
    let (notice, err) = match crate::nutrition::set_nutrition_target(
        &state.db,
        user.household_id,
        pet.id,
        &user.audit_actor(),
        input,
    )
    .await
    {
        Ok(_) => (Some("Saved owner/vet nutrition target.".into()), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        notice,
        err,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

async fn clear_food_target_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<FoodTabActionForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected_date = form
        .selected_date
        .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string());
    crate::nutrition::clear_nutrition_target(
        &state.db,
        user.household_id,
        pet.id,
        &user.audit_actor(),
    )
    .await?;
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        &state,
        user.household_id,
        &pet,
        Some(&selected_date),
        &weights,
        Some("Cleared active nutrition target.".into()),
        None,
        None,
    )
    .await?;
    Ok(food_tab_response(
        &headers,
        pet.id,
        &selected_date,
        false,
        html,
    ))
}

/// `GET /app/forms/weight` — `+ Record → Weight`. Household-scoped via
/// `db::get_pet`; the `pet` query-string value is never trusted otherwise.
async fn record_form_weight(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<PetQuery>,
    headers: HeaderMap,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let body = FormWeightTemplate { pet: pet.clone() }.render()?;
    standalone_or_fragment(&headers, "Add weight", &pet, body)
}

/// `GET /app/forms/dose` — `+ Record → Dose`. Household-scoped via `db::get_pet`.
async fn record_form_dose(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<PetQuery>,
    headers: HeaderMap,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let body = FormDoseTemplate { pet: pet.clone() }.render()?;
    standalone_or_fragment(&headers, "Log a dose", &pet, body)
}

/// `GET /app/forms/symptom` — `+ Record → Symptom`. This is the structured
/// symptom form migrated out of its old always-on `<details>` in
/// `_agent_timeline.html` (`UI_REDESIGN_PLAN.md` §4A migration table).
/// Household-scoped via `db::get_pet`.
async fn record_form_symptom(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<PetQuery>,
    headers: HeaderMap,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let body = FormSymptomTemplate { pet: pet.clone() }.render()?;
    standalone_or_fragment(&headers, "Structured symptom record", &pet, body)
}

/// `GET /app/forms/lab` — `+ Record → Lab`. The same upload form that lives
/// permanently in the Labs tab, also reachable as a dialog shortcut.
/// Household-scoped via `db::get_pet`.
async fn record_form_lab(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<PetQuery>,
    headers: HeaderMap,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let body = FormLabTemplate { pet: pet.clone() }.render()?;
    standalone_or_fragment(&headers, "Upload a blood test", &pet, body)
}

/// `GET /app/events/{id}/drawer` — the transient knowledge drawer opened from
/// a Timeline entry (`UI_REDESIGN_PLAN.md` §4B). Only `TimelineEntry::Event`
/// rows are clickable for this: they are the one timeline source with a
/// `concept` a knowledge article can be looked up by. Household- *and*
/// pet-scoped: `db::get_pet` first, then `db::get_event(household_id, pet.id,
/// event_id)` so an event id from the query string can never resolve another
/// household's (or another pet's) event.
async fn event_drawer(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(event_id): Path<i64>,
    Query(query): Query<PetQuery>,
    headers: HeaderMap,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let event = db::get_event(&state.db, user.household_id, pet.id, event_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let related_count =
        db::count_related(&state.db, user.household_id, pet.id, &event.concept).await?;
    let knowledge = db::get_knowledge(&state.db, &event.concept).await?;
    let body = DrawerTemplate {
        event,
        knowledge,
        related_count,
    }
    .render()?;
    standalone_or_fragment(&headers, "Entry detail", &pet, body)
}

#[derive(Deserialize)]
struct PetForm {
    name: String,
    species: String,
    breed: Option<String>,
    weight_kg: Option<f64>,
}

async fn create_pet(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<PetForm>,
) -> Result<Redirect, AppError> {
    let name = clean_required(&form.name, 80, "Pet name")?;
    let species = clean_required(&form.species, 40, "Species")?;
    let breed = clean_optional(form.breed.as_deref(), 80);
    if form
        .weight_kg
        .is_some_and(|weight| !(0.01..=500.0).contains(&weight))
    {
        return Err(AppError::validation(
            "Weight must be between 0.01 and 500 kg.",
        ));
    }
    let id = db::create_pet(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        name,
        species,
        breed,
        form.weight_kg,
    )
    .await?;
    Ok(Redirect::to(&format!("/app?pet={id}")))
}

#[derive(Deserialize)]
struct PetMicrochipForm {
    microchip_number: String,
}

async fn update_pet_microchip(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(pet_id): Path<i64>,
    Form(form): Form<PetMicrochipForm>,
) -> Result<Redirect, AppError> {
    let number = form.microchip_number.trim();
    if !number.is_empty() && !crate::domain::valid_microchip_number(number) {
        return Err(AppError::validation(
            "Microchip number must contain 9 to 20 digits.",
        ));
    }
    let updated = db::update_pet(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        pet_id,
        None,
        None,
        None,
        None,
        Some(number),
    )
    .await
    .map_err(|error| {
        if error.to_string().contains("UNIQUE") {
            AppError::validation(
                "Another pet in your household already uses that microchip number.",
            )
        } else {
            AppError::from(error)
        }
    })?;
    if !updated {
        return Err(AppError::not_found());
    }
    Ok(Redirect::to(&format!("/app?pet={pet_id}")))
}

#[derive(Deserialize)]
struct WeightForm {
    pet_id: i64,
    weight_kg: f64,
    measured_at: String,
    note: Option<String>,
}

async fn create_weight(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<WeightForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    if !(0.01..=500.0).contains(&form.weight_kg) {
        return Err(AppError::validation(
            "Weight must be between 0.01 and 500 kg.",
        ));
    }
    let date = clean_required(&form.measured_at, 30, "Date")?;
    let measured_at = if date.len() == 10 {
        format!("{date}T12:00:00Z")
    } else {
        date.to_owned()
    };
    db::create_weight(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        form.pet_id,
        form.weight_kg,
        &measured_at,
        clean_optional(form.note.as_deref(), 240),
    )
    .await?;
    timeline_write_response(&state, &headers, user.household_id, pet, true).await
}

#[derive(Deserialize)]
struct SymptomForm {
    pet_id: i64,
    symptom: String,
    raw_input: String,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    occurrence_count: Option<i64>,
    amount: Option<String>,
    contents: Option<String>,
    meal_relation: Option<String>,
    water_status: Option<String>,
    appetite_status: Option<String>,
    energy_status: Option<String>,
    pain_status: Option<String>,
    note: Option<String>,
}

async fn create_symptom(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<SymptomForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let symptom = clean_required(&form.symptom, 60, "Symptom")?;
    if !matches!(
        symptom,
        "vomiting"
            | "diarrhea"
            | "reduced_appetite"
            | "wheezing"
            | "nasal_discharge"
            | "nasal_congestion"
            | "eye_discharge"
            | "coughing"
            | "labored_breathing"
    ) {
        return Err(AppError::validation("Choose a supported symptom."));
    }
    let count = form
        .occurrence_count
        .filter(|value| (1..=100).contains(value));
    let raw_input = clean_required(&form.raw_input, 1000, "Original wording")?;
    db::create_symptom_event(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        raw_input,
        Utc::now(),
        symptom,
        count,
        clean_optional(form.amount.as_deref(), 60),
        clean_optional(form.contents.as_deref(), 120),
        clean_optional(form.meal_relation.as_deref(), 60),
        clean_optional(form.water_status.as_deref(), 60),
        clean_optional(form.appetite_status.as_deref(), 60),
        clean_optional(form.energy_status.as_deref(), 60),
        clean_optional(form.pain_status.as_deref(), 60),
        clean_optional(form.note.as_deref(), 500),
        "owner_form",
    )
    .await?;
    timeline_write_response(&state, &headers, user.household_id, pet, false).await
}

#[derive(Deserialize)]
struct MedicationForm {
    pet_id: i64,
    name: String,
    active_ingredient: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    dose_value: Option<f64>,
    dose_unit: Option<String>,
    route: Option<String>,
    status: Option<String>,
    note: Option<String>,
}

async fn create_medication(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<MedicationForm>,
) -> Result<Response, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let name = clean_required(&form.name, 120, "Medication")?;
    let status = clean_optional(form.status.as_deref(), 30).unwrap_or("given");
    if !matches!(status, "given" | "missed" | "extra" | "vomited_back") {
        return Err(AppError::validation(
            "Choose a supported medication status.",
        ));
    }
    db::create_medication_administration(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        name,
        clean_optional(form.active_ingredient.as_deref(), 120),
        form.dose_value,
        clean_optional(form.dose_unit.as_deref(), 30),
        clean_optional(form.route.as_deref(), 40),
        Utc::now(),
        None,
        status,
        clean_optional(form.note.as_deref(), 500),
    )
    .await?;
    timeline_write_response(&state, &headers, user.household_id, pet, false).await
}

#[derive(Deserialize)]
struct PrescriptionForm {
    pet_id: i64,
    name: String,
    active_ingredient: Option<String>,
    concentration_value: Option<f64>,
    concentration_unit: Option<String>,
    dose_value: Option<f64>,
    dose_unit: Option<String>,
    frequency: Option<String>,
    route: Option<String>,
    instructions: Option<String>,
    started_on: Option<String>,
    status: Option<String>,
    raw_input: Option<String>,
}

async fn create_prescription(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<PrescriptionForm>,
) -> Result<Redirect, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let name = clean_required(&form.name, 120, "Medication")?;
    let status = clean_optional(form.status.as_deref(), 30).unwrap_or("active");
    if !matches!(status, "active" | "paused" | "stopped") {
        return Err(AppError::validation(
            "Choose a supported prescription status.",
        ));
    }
    db::create_medication_prescription(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        name,
        clean_optional(form.active_ingredient.as_deref(), 120),
        form.concentration_value,
        clean_optional(form.concentration_unit.as_deref(), 40),
        form.dose_value,
        clean_optional(form.dose_unit.as_deref(), 30),
        clean_optional(form.frequency.as_deref(), 80),
        clean_optional(form.route.as_deref(), 40),
        clean_optional(form.instructions.as_deref(), 500),
        clean_optional(form.started_on.as_deref(), 20),
        status,
        clean_optional(form.raw_input.as_deref(), 1000),
    )
    .await?;
    Ok(Redirect::to(&format!("/app?pet={}", pet.id)))
}

#[derive(Deserialize)]
struct AdherenceForm {
    pet_id: i64,
    prescription_id: i64,
    scheduled_for: String,
    actual_dose_value: Option<f64>,
    actual_dose_unit: Option<String>,
    status: String,
    reason: Option<String>,
    raw_input: Option<String>,
}

async fn create_adherence(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<AdherenceForm>,
) -> Result<Redirect, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let prescription =
        db::get_prescription(&state.db, user.household_id, pet.id, form.prescription_id)
            .await?
            .ok_or_else(AppError::not_found)?;
    let scheduled_for = clean_required(&form.scheduled_for, 20, "Date")?;
    if chrono::NaiveDate::parse_from_str(scheduled_for, "%Y-%m-%d").is_err() {
        return Err(AppError::validation("Use a valid date."));
    }
    let status = clean_required(&form.status, 30, "Status")?;
    if !matches!(status, "given" | "partial" | "missed" | "unknown") {
        return Err(AppError::validation("Choose a supported adherence status."));
    }
    db::create_medication_adherence(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        &prescription,
        scheduled_for,
        form.actual_dose_value,
        clean_optional(form.actual_dose_unit.as_deref(), 30),
        status,
        clean_optional(form.reason.as_deref(), 500),
        clean_optional(form.raw_input.as_deref(), 1000),
    )
    .await?;
    Ok(Redirect::to(&format!("/app?pet={}", pet.id)))
}

async fn render_photos_tab(
    state: &AppState,
    household_id: i64,
    pet: &Pet,
) -> Result<String, AppError> {
    let photos = db::list_pet_photos(&state.db, household_id, pet.id).await?;
    let default_from_id = photos.first().map(|photo| photo.id).unwrap_or_default();
    let default_to_id = photos.last().map(|photo| photo.id).unwrap_or_default();
    Ok(TabPhotosTemplate {
        pet: pet.clone(),
        photos,
        ai_available: state.config.llm_api_key.is_some(),
        default_from_id,
        default_to_id,
    }
    .render()?)
}

/// Upload one scan or PDF page of a pet passport. No automatic extraction:
/// source documents remain authoritative and private.
async fn upload_pet_passport(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Redirect, AppError> {
    require_form_origin(&state, &headers)?;
    let mut pet_id = None;
    let mut label = None;
    let mut uploaded = None;
    while let Some(field) = multipart.next_field().await? {
        match field.name() {
            Some("pet_id") => {
                pet_id = field
                    .text()
                    .await
                    .ok()
                    .and_then(|text| text.parse::<i64>().ok());
            }
            Some("label") => {
                label = Some(field.text().await?);
            }
            Some("file") => {
                let filename = field.file_name().unwrap_or("pet-passport").to_owned();
                let bytes = field.bytes().await?.to_vec();
                uploaded = Some((filename, bytes));
            }
            _ => {}
        }
    }
    let pet_id = pet_id.ok_or_else(|| AppError::validation("Select a pet."))?;
    db::get_pet(&state.db, user.household_id, pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let label = label.as_deref().map(str::trim).filter(|v| !v.is_empty());
    if label.is_some_and(|v| v.chars().count() > 100) {
        return Err(AppError::validation(
            "The document label must be under 100 characters.",
        ));
    }
    let (filename, bytes) =
        uploaded.ok_or_else(|| AppError::validation("Choose a PDF or passport photo."))?;
    let (path, mime, extension) = passports::store(&state.files, user.household_id, pet_id, &bytes)
        .await
        .map_err(|error| AppError::validation(error.to_string()))?;
    let filename = passports::safe_filename(&filename, extension);
    if let Err(error) = db::create_pet_passport(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        pet_id,
        label,
        &filename,
        mime,
        &path,
    )
    .await
    {
        passports::remove(&state.files, user.household_id, &path).await;
        return Err(error.into());
    }
    Ok(Redirect::to(&format!("/app?pet={pet_id}&view=passports")))
}

async fn download_pet_passport(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(passport_id): Path<i64>,
) -> Result<Response, AppError> {
    let passport = db::get_pet_passport(&state.db, user.household_id, passport_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let bytes = state
        .files
        .get(&crate::storage::FileKey::Report {
            household_id: user.household_id,
            relative: &passport.storage_path,
        })
        .await?
        .ok_or_else(AppError::not_found)?;
    let extension = match passport.mime_type.as_str() {
        "application/pdf" => "pdf",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        _ => return Err(AppError::not_found()),
    };
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&passport.mime_type)
            .unwrap_or(HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!(
            "attachment; filename=\"pet-passport.{extension}\""
        ))
        .unwrap_or(HeaderValue::from_static("attachment")),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    Ok(response)
}

async fn delete_pet_passport_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Path(passport_id): Path<i64>,
) -> Result<Redirect, AppError> {
    require_form_origin(&state, &headers)?;
    let removed = db::delete_pet_passport(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        passport_id,
    )
    .await?
    .ok_or_else(AppError::not_found)?;
    passports::remove(&state.files, user.household_id, &removed.storage_path).await;
    Ok(Redirect::to(&format!(
        "/app?pet={}&view=passports",
        removed.pet_id
    )))
}

async fn upload_photo(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let mut pet_id = None;
    let mut uploaded_file: Option<(String, String, Vec<u8>)> = None;
    while let Some(field) = multipart.next_field().await? {
        match field.name() {
            Some("pet_id") => {
                pet_id = field
                    .text()
                    .await
                    .ok()
                    .and_then(|value| value.trim().parse::<i64>().ok());
            }
            Some("file") => {
                let filename = field
                    .file_name()
                    .ok_or_else(|| AppError::validation("Take or choose a photo."))?
                    .to_owned();
                let mime_type = field
                    .content_type()
                    .unwrap_or("application/octet-stream")
                    .to_owned();
                let bytes = field.bytes().await?.to_vec();
                uploaded_file = Some((filename, mime_type, bytes));
            }
            _ => {}
        }
    }
    let pet_id = pet_id.ok_or_else(|| AppError::validation("Choose a pet first."))?;
    let pet = db::get_pet(&state.db, user.household_id, pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let (filename, mime_type, bytes) =
        uploaded_file.ok_or_else(|| AppError::validation("Take or choose a photo."))?;
    let storage_name =
        photos::store_upload(&state.files, user.household_id, pet.id, &mime_type, &bytes)
            .await
            .map_err(|error| AppError::validation(error.to_string()))?;
    let captured_at = Utc::now().to_rfc3339();
    let actor = user.audit_actor();
    let photo_id = match db::create_pet_photo(
        &state.db,
        user.household_id,
        &actor,
        pet.id,
        &storage_name,
        &filename,
        &mime_type,
        &captured_at,
    )
    .await
    {
        Ok(id) => id,
        Err(error) => {
            photos::remove_upload(&state.files, user.household_id, pet.id, &storage_name).await;
            return Err(error.into());
        }
    };

    if state.config.llm_api_key.is_some() {
        let config = state.config.clone();
        let database = state.db.clone();
        let bytes = bytes.clone();
        let mime_type = mime_type.clone();
        let actor = actor.clone();
        let household_id = user.household_id;
        tokio::spawn(async move {
            match photos::detect_eyes(&config, &mime_type, &bytes).await {
                Ok(alignment) => {
                    if let Err(error) = db::update_photo_alignment(
                        &database,
                        household_id,
                        &actor,
                        photo_id,
                        Some(alignment.left_x),
                        Some(alignment.left_y),
                        Some(alignment.right_x),
                        Some(alignment.right_y),
                        "ready",
                    )
                    .await
                    {
                        tracing::warn!(photo_id, %error, "failed to save photo eye alignment");
                    }
                }
                Err(error) => {
                    tracing::info!(photo_id, %error, "automatic eye alignment unavailable");
                    if let Err(update_error) = db::update_photo_alignment(
                        &database,
                        household_id,
                        &actor,
                        photo_id,
                        None,
                        None,
                        None,
                        None,
                        "failed",
                    )
                    .await
                    {
                        tracing::warn!(photo_id, %update_error, "failed to mark photo alignment");
                    }
                }
            }
        });
    } else {
        db::update_photo_alignment(
            &state.db,
            user.household_id,
            &actor,
            photo_id,
            None,
            None,
            None,
            None,
            "unavailable",
        )
        .await?;
    }

    if wants_fragment(&headers) {
        return Ok(Html(render_photos_tab(&state, user.household_id, &pet).await?).into_response());
    }
    Ok(Redirect::to(&format!("/app?pet={}&view=photos", pet.id)).into_response())
}

async fn photo_image(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let photo = db::get_pet_photo(&state.db, user.household_id, id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let bytes = photos::load_photo(&state.files, &photo)
        .await
        .map_err(|_| AppError::not_found())?;
    let mut response = bytes.into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&photo.mime_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    Ok(response)
}

async fn blood_test_original(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let relative = db::lab_report_original(&state.db, user.household_id, id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let bytes = state
        .files
        .get(&crate::storage::FileKey::Report {
            household_id: user.household_id,
            relative: &relative,
        })
        .await
        .map_err(|_| AppError::not_found())?
        .ok_or_else(AppError::not_found)?;
    let mime = crate::ocr::mime_for_extension(std::path::Path::new(&relative))
        .unwrap_or("application/octet-stream");
    let mut response = bytes.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=86400"),
    );
    Ok(response)
}

#[derive(Deserialize)]
struct PhotoCompareForm {
    pet_id: i64,
    from_id: i64,
    to_id: i64,
}

async fn compare_photos(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<PhotoCompareForm>,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    if form.from_id == form.to_id {
        return Err(AppError::validation("Choose two different photos."));
    }
    let from_photo = db::get_pet_photo(&state.db, user.household_id, form.from_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let to_photo = db::get_pet_photo(&state.db, user.household_id, form.to_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    if from_photo.pet_id != pet.id || to_photo.pet_id != pet.id {
        return Err(AppError::not_found());
    }
    let from_bytes = photos::load_photo(&state.files, &from_photo).await?;
    let to_bytes = photos::load_photo(&state.files, &to_photo).await?;
    let analysis = match photos::compare_photos(
        &state.config,
        &pet.name,
        &from_photo,
        &from_bytes,
        &to_photo,
        &to_bytes,
    )
    .await
    {
        Ok(analysis) => analysis,
        Err(error) => {
            tracing::warn!(pet_id = pet.id, %error, "photo AI comparison failed");
            return Err(AppError::validation(
                "AI comparison failed. Check that the configured model supports image input and try again.",
            ));
        }
    };
    render(&PhotoAnalysisTemplate {
        from_photo,
        to_photo,
        analysis,
    })
}

async fn import_blood_tests(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
) -> Result<Redirect, AppError> {
    let pets = db::list_pets(&state.db, user.household_id).await?;
    let imported = ocr::import_directory(
        &state.config,
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pets,
    )
    .await?;
    let imported_count = imported
        .iter()
        .filter(|item| item.report_id.is_some())
        .count();
    tracing::info!(user = user.id, imported_count, "blood-test import finished");
    Ok(Redirect::to("/app"))
}

async fn upload_blood_test(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Result<Response, AppError> {
    let mut uploaded = false;
    // `pet_id` is only ever present when this form was rendered by
    // `record_form_lab` (the Labs tab's standalone upload form predates it and
    // has no such field) — it says which pet's Labs tab to refresh below. The
    // upload itself stays household-wide, matching `ocr::import_directory`'s
    // existing behaviour, so a missing or invalid `pet_id` here does not
    // affect whether the upload succeeds, only which OOB view (if any) comes
    // back with it.
    let mut pet_id: Option<i64> = None;
    while let Some(field) = multipart.next_field().await? {
        match field.name() {
            Some("file") => {
                let filename = field
                    .file_name()
                    .ok_or_else(|| AppError::validation("Choose a blood-test file."))?
                    .to_owned();
                let bytes = field.bytes().await?;
                ocr::store_upload(&state.config, user.household_id, &filename, &bytes).await?;
                uploaded = true;
            }
            Some("pet_id") => {
                pet_id = field
                    .text()
                    .await
                    .ok()
                    .and_then(|text| text.trim().parse().ok());
            }
            _ => {}
        }
    }
    if !uploaded {
        return Err(AppError::validation("Choose a blood-test file."));
    }
    let pets = db::list_pets(&state.db, user.household_id).await?;
    let imported = ocr::import_directory(
        &state.config,
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pets,
    )
    .await?;
    let imported_count = imported
        .iter()
        .filter(|item| item.report_id.is_some())
        .count();
    tracing::info!(user = user.id, imported_count, "blood-test upload finished");

    // Household-scoped exactly like every other fragment route (`AGENTS.md`):
    // `pet_id` (a hidden form field, not directly attacker-controlled, but
    // never trusted regardless) only selects which pet's Labs tab is shown
    // back after re-checking it via `db::get_pet`.
    let scoped_pet = match pet_id {
        Some(id) => db::get_pet(&state.db, user.household_id, id).await?,
        None => None,
    };
    if wants_fragment(&headers) {
        return match scoped_pet {
            Some(pet) => {
                let lab_reports =
                    db::list_lab_reports(&state.db, user.household_id, pet.id).await?;
                let rendered = TabLabsTemplate { pet, lab_reports }.render()?;
                // See `as_refresh_template`'s doc comment: this is a manual
                // client-side swap, not htmx's `hx-swap-oob`, so a "+ Record
                // → Lab" upload from a tab other than Labs doesn't log
                // `htmx:oobErrorNoTarget`.
                let html = as_refresh_template("labs-refresh", rendered);
                Ok((StatusCode::OK, Html(html)).into_response())
            }
            // No usable pet context: still a successful upload, just nothing
            // to refresh in place — the dialog still closes on success.
            None => Ok(Html(String::new()).into_response()),
        };
    }
    let redirect = match scoped_pet {
        Some(pet) => format!("/app?pet={}&view=labs", pet.id),
        None => "/app".to_owned(),
    };
    Ok(Redirect::to(&redirect).into_response())
}

#[derive(Deserialize)]
struct CaptureForm {
    message: String,
    selected_pet_id: Option<i64>,
}

#[derive(Deserialize)]
struct ChatForm {
    message: String,
    pet_id: i64,
    view: Option<String>,
    mode: Option<String>,
    history: Option<String>,
}

#[derive(Deserialize)]
struct ConfirmMedicationPlanForm {
    pet_id: i64,
    view: Option<String>,
    history: Option<String>,
    confirmation_token: String,
    medication_name: String,
    dose_value: f64,
    dose_unit: String,
    frequency: String,
    reason: Option<String>,
    raw_input: String,
}

#[derive(Deserialize)]
struct ConfirmMedicationStopForm {
    pet_id: i64,
    view: Option<String>,
    history: Option<String>,
    confirmation_token: String,
    medication_name: String,
    replacement: String,
    occurred_on: String,
    raw_input: String,
}

#[derive(Clone, Debug)]
struct PendingMedicationChange {
    change: MedicationPlanChange,
    raw_input: String,
    confirmation_token: String,
    replaces_existing: bool,
}

#[derive(Clone, Debug)]
struct PendingMedicationStop {
    stop: MedicationPlanStop,
    raw_input: String,
    confirmation_token: String,
    matches_existing: bool,
}

async fn capture(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<CaptureForm>,
) -> Result<Response, AppError> {
    record_agent_event(
        &state,
        &user,
        &headers,
        &form.message,
        form.selected_pet_id,
        ConsoleView::Timeline,
        None,
    )
    .await
}

async fn agent_chat(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<ChatForm>,
) -> Result<Response, AppError> {
    let view = ConsoleView::parse(form.view.as_deref());
    if form.mode.as_deref() == Some("record") {
        return record_agent_event(
            &state,
            &user,
            &headers,
            &form.message,
            Some(form.pet_id),
            view,
            form.history.as_deref(),
        )
        .await;
    }
    answer_agent_chat(&state, &user, &headers, form, view).await
}

async fn confirm_agent_medication_plan(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<ConfirmMedicationPlanForm>,
) -> Result<Response, AppError> {
    let view = ConsoleView::parse(form.view.as_deref());
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let medication_name = clean_required(&form.medication_name, 120, "Medication")?;
    if !form.dose_value.is_finite() || form.dose_value <= 0.0 || form.dose_value > 100_000.0 {
        return Err(AppError::validation(
            "Enter a valid dose greater than zero.",
        ));
    }
    let dose_unit = clean_required(&form.dose_unit, 30, "Dose unit")?;
    let frequency = clean_required(&form.frequency, 80, "Frequency")?;
    let reason = clean_optional(form.reason.as_deref(), 500);
    let raw_input = clean_required(&form.raw_input, 1000, "Original wording")?;
    let confirmation_token = clean_required(&form.confirmation_token, 128, "Confirmation")?;
    if confirmation_token.len() < 32
        || !confirmation_token
            .bytes()
            .all(|value| value.is_ascii_alphanumeric())
    {
        return Err(AppError::validation(
            "That confirmation has expired. Try the note again.",
        ));
    }

    let result = db::confirm_medication_plan_change(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        &auth::token_hash(confirmation_token),
        medication_name,
        form.dose_value,
        dose_unit,
        frequency,
        reason,
        raw_input,
    )
    .await?;

    let summary = format!(
        "{medication_name}: {} {dose_unit} {frequency}",
        form.dose_value
    );
    let answer = if result.already_applied {
        format!("Already confirmed: {summary}. No duplicate plan was created.")
    } else if result.replaced_prescriptions > 0 {
        format!(
            "Confirmed: {summary}. The previous active {medication_name} plan was marked stopped."
        )
    } else {
        format!(
            "Confirmed: {summary} is now active in {}’s medication plan.",
            pet.name
        )
    };
    let mut evidence = vec![
        AssistantEvidence {
            label: "Human approval".into(),
            detail: "confirmed before changing the plan".into(),
            href: Some(format!("/app?pet={}&view=plan", pet.id)),
        },
        AssistantEvidence {
            label: "Original wording".into(),
            detail: "saved with the plan and timeline event".into(),
            href: Some(format!("/app?pet={}&view=timeline", pet.id)),
        },
    ];
    if let Some(reason) = reason {
        evidence.push(AssistantEvidence {
            label: "Reason/context".into(),
            detail: reason.to_owned(),
            href: None,
        });
    }
    let reply = AssistantReply {
        kind: "answer".into(),
        title: "MEDICATION PLAN CONFIRMED".into(),
        answer: answer.clone(),
        evidence,
        suggested_prompts: vec![
            "Show the current medication plan".into(),
            "Prepare questions for our next vet visit".into(),
        ],
    };
    let display_turns = parse_assistant_history(form.history.as_deref());
    let mut stored_history = display_turns.clone();
    stored_history.push(AssistantTurn {
        role: "assistant".into(),
        content: answer,
    });
    let assistant_html = render_assistant_workbench_with_history(
        &pet,
        view,
        "record",
        display_turns,
        stored_history,
        Some(reply),
        None,
        None,
    )?;
    let timeline = render_agent_timeline(&state, user.household_id, Some(pet.clone())).await?;
    let events_count = db::list_events(&state.db, user.household_id, Some(pet.id), 50)
        .await?
        .len();
    let data = load_console_data(&state, user.household_id, pet.id).await?;
    let active_prescription_count = data
        .prescriptions
        .iter()
        .filter(|item| item.status == "active")
        .count();
    let tab_refresh = if view.is_plan() {
        let tab_html =
            render_tab_from_data(&state, user.household_id, &pet, view, data, None).await?;
        Some(as_refresh_template(
            "tab-refresh",
            format!(r#"<div id="tab-body" class="tab-body">{tab_html}</div>"#),
        ))
    } else {
        None
    };
    let mut extra_html = ActivePrescriptionsMetricTemplate {
        pet: pet.clone(),
        active_prescription_count,
    }
    .render()
    .map(|html| as_refresh_template("active-prescriptions-refresh", html))?;
    if let Some(tab_refresh) = tab_refresh {
        extra_html.push_str(&tab_refresh);
    }
    assistant_fragment_response(
        &headers,
        assistant_html,
        Some(timeline.render()?),
        Some(events_count),
        Some(extra_html),
    )
}

async fn confirm_agent_medication_plan_stop(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<ConfirmMedicationStopForm>,
) -> Result<Response, AppError> {
    let view = ConsoleView::parse(form.view.as_deref());
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let medication_name = clean_required(&form.medication_name, 120, "Medication")?;
    let replacement = clean_required(&form.replacement, 200, "Replacement/context")?;
    let raw_input = clean_required(&form.raw_input, 1000, "Original wording")?;
    let occurred_on = NaiveDate::parse_from_str(
        clean_required(&form.occurred_on, 10, "Change date")?,
        "%Y-%m-%d",
    )
    .map_err(|_| AppError::validation("Enter a valid change date."))?;
    if occurred_on > Utc::now().date_naive() {
        return Err(AppError::validation(
            "The change date cannot be in the future.",
        ));
    }
    let confirmation_token = clean_required(&form.confirmation_token, 128, "Confirmation")?;
    if confirmation_token.len() < 32
        || !confirmation_token
            .bytes()
            .all(|value| value.is_ascii_alphanumeric())
    {
        return Err(AppError::validation(
            "That confirmation has expired. Try the note again.",
        ));
    }

    let result = db::confirm_medication_plan_stop(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        &auth::token_hash(confirmation_token),
        medication_name,
        replacement,
        occurred_on,
        raw_input,
    )
    .await?;
    let answer = if result.already_applied {
        format!("Already confirmed: {medication_name} was stopped. No duplicate was created.")
    } else if result.stopped_prescriptions > 0 {
        format!(
            "Confirmed: {medication_name} was stopped on {occurred_on}; switched to {replacement}."
        )
    } else {
        format!(
            "Recorded: {medication_name} was stopped on {occurred_on}; switched to {replacement}. No matching active prescription was found to close."
        )
    };
    let reply = AssistantReply {
        kind: "answer".into(),
        title: "MEDICATION STOP CONFIRMED".into(),
        answer: answer.clone(),
        evidence: vec![
            AssistantEvidence {
                label: "Owner-stated date".into(),
                detail: occurred_on.to_string(),
                href: Some(format!("/app?pet={}&view=timeline", pet.id)),
            },
            AssistantEvidence {
                label: "Original wording".into(),
                detail: "saved with the timeline event".into(),
                href: Some(format!("/app?pet={}&view=timeline", pet.id)),
            },
        ],
        suggested_prompts: vec![
            "Show the current medication plan".into(),
            "Summarize the recent history".into(),
        ],
    };
    let display_turns = parse_assistant_history(form.history.as_deref());
    let mut stored_history = display_turns.clone();
    stored_history.push(AssistantTurn {
        role: "assistant".into(),
        content: answer,
    });
    let assistant_html = render_assistant_workbench_with_history(
        &pet,
        view,
        "record",
        display_turns,
        stored_history,
        Some(reply),
        None,
        None,
    )?;
    let timeline = render_agent_timeline(&state, user.household_id, Some(pet.clone())).await?;
    let events_count = db::list_events(&state.db, user.household_id, Some(pet.id), 50)
        .await?
        .len();
    let data = load_console_data(&state, user.household_id, pet.id).await?;
    let active_prescription_count = data
        .prescriptions
        .iter()
        .filter(|item| item.status == "active")
        .count();
    let tab_refresh = if view.is_plan() {
        let tab_html =
            render_tab_from_data(&state, user.household_id, &pet, view, data, None).await?;
        Some(as_refresh_template(
            "tab-refresh",
            format!(r#"<div id="tab-body" class="tab-body">{tab_html}</div>"#),
        ))
    } else {
        None
    };
    let mut extra_html = ActivePrescriptionsMetricTemplate {
        pet: pet.clone(),
        active_prescription_count,
    }
    .render()
    .map(|html| as_refresh_template("active-prescriptions-refresh", html))?;
    if let Some(tab_refresh) = tab_refresh {
        extra_html.push_str(&tab_refresh);
    }
    assistant_fragment_response(
        &headers,
        assistant_html,
        Some(timeline.render()?),
        Some(events_count),
        Some(extra_html),
    )
}

async fn record_agent_event(
    state: &AppState,
    user: &UserAccount,
    headers: &HeaderMap,
    raw_message: &str,
    selected_pet_id: Option<i64>,
    view: ConsoleView,
    raw_history: Option<&str>,
) -> Result<Response, AppError> {
    let message = clean_required(raw_message, 1000, "Observation")?.to_owned();
    let pets = db::list_pets(&state.db, user.household_id).await?;
    let names: Vec<_> = pets.iter().map(|pet| pet.name.clone()).collect();
    let selected_pet = selected_from(state, user.household_id, &pets, selected_pet_id).await?;
    let selected_pet_name = selected_pet.as_ref().map(|pet| pet.name.as_str());
    let active_medication_names = match selected_pet.as_ref() {
        Some(pet) => db::list_prescriptions(&state.db, user.household_id, pet.id, 100)
            .await?
            .into_iter()
            .filter(|prescription| prescription.status == "active")
            .map(|prescription| prescription.name)
            .collect(),
        None => Vec::new(),
    };
    let intent = match state
        .agent
        .propose_capture_with_medications(
            &message,
            &names,
            selected_pet_name,
            &active_medication_names,
        )
        .await
    {
        Ok(value) => value,
        Err(error) => {
            return assistant_error_response(
                headers,
                selected_pet.as_ref(),
                view,
                raw_history,
                "RECORD NEEDS CLARIFICATION",
                error.to_string(),
                StatusCode::UNPROCESSABLE_ENTITY,
            );
        }
    };
    let pet = db::find_pet_by_name(&state.db, user.household_id, &intent.event.pet_name)
        .await?
        .ok_or_else(|| AppError::validation("That pet no longer exists."))?;
    if let Some(mut stop) = intent.medication_plan_stop {
        let prescriptions =
            db::list_prescriptions(&state.db, user.household_id, pet.id, 100).await?;
        if let Some(matched_name) = closest_active_medication_name(
            &stop.medication_name,
            prescriptions
                .iter()
                .filter(|prescription| prescription.status == "active")
                .map(|prescription| prescription.name.as_str()),
        ) {
            stop.medication_name = matched_name;
        }
        let matches_existing = prescriptions.iter().any(|prescription| {
            prescription.status == "active"
                && prescription
                    .name
                    .eq_ignore_ascii_case(&stop.medication_name)
        });
        let mut history = parse_assistant_history(raw_history);
        history.push(AssistantTurn {
            role: "user".into(),
            content: message.clone(),
        });
        let pending = PendingMedicationStop {
            stop,
            raw_input: message,
            confirmation_token: auth::new_action_token(),
            matches_existing,
        };
        let assistant_html = render_assistant_workbench_with_history(
            &pet,
            view,
            "record",
            history.clone(),
            history,
            None,
            None,
            Some(pending),
        )?;
        return assistant_fragment_response(headers, assistant_html, None, None, None);
    }
    if let Some(change) = intent.medication_plan_change {
        let prescriptions =
            db::list_prescriptions(&state.db, user.household_id, pet.id, 100).await?;
        let replaces_existing = prescriptions.iter().any(|prescription| {
            prescription.status == "active"
                && prescription
                    .name
                    .eq_ignore_ascii_case(&change.medication_name)
        });
        let mut history = parse_assistant_history(raw_history);
        history.push(AssistantTurn {
            role: "user".into(),
            content: message.clone(),
        });
        let pending = PendingMedicationChange {
            change,
            raw_input: message,
            confirmation_token: auth::new_action_token(),
            replaces_existing,
        };
        let assistant_html = render_assistant_workbench_with_history(
            &pet,
            view,
            "record",
            history.clone(),
            history,
            None,
            Some(pending),
            None,
        )?;
        return assistant_fragment_response(headers, assistant_html, None, None, None);
    }
    let received_at = Utc::now();
    let occurred_at = state.agent.occurred_at(&intent.event, received_at);
    db::create_health_event(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &pet,
        &intent.event,
        &message,
        occurred_at,
        "owner_agent",
    )
    .await?;
    let mut missed_prescriptions = 0;
    if intent.missed_medication {
        let scheduled_for = occurred_at.date_naive().to_string();
        let prescriptions =
            db::list_prescriptions(&state.db, user.household_id, pet.id, 100).await?;
        for prescription in prescriptions.iter().filter(|item| item.status == "active") {
            db::create_medication_adherence(
                &state.db,
                user.household_id,
                &user.audit_actor(),
                &pet,
                prescription,
                &scheduled_for,
                None,
                None,
                "missed",
                Some("No medication was given."),
                Some(&message),
            )
            .await?;
            missed_prescriptions += 1;
        }
    }
    let capture_message = if missed_prescriptions > 0 {
        format!(
            "Saved: {} Recorded missed doses for {} active prescription(s).",
            intent.event.summary, missed_prescriptions
        )
    } else {
        format!("Saved: {}", intent.event.summary)
    };
    let capture_title = if intent.used_model {
        "AI STRUCTURED THE EVENT"
    } else {
        "RECORDED IN THE TIMELINE"
    };
    let mut history = parse_assistant_history(raw_history);
    let mut display_turns = history.clone();
    display_turns.push(AssistantTurn {
        role: "user".into(),
        content: message.clone(),
    });
    history.push(AssistantTurn {
        role: "user".into(),
        content: message,
    });
    history.push(AssistantTurn {
        role: "assistant".into(),
        content: capture_message.clone(),
    });
    let mut evidence = vec![AssistantEvidence {
        label: "Original wording".into(),
        detail: "saved with the event".into(),
        href: Some(format!("/app?pet={}&view=timeline", pet.id)),
    }];
    if intent.used_model {
        evidence.push(AssistantEvidence {
            label: "AI classification".into(),
            detail: format!("{} · {}", intent.event.event_type, intent.event.concept),
            href: None,
        });
    }
    let reply = AssistantReply {
        kind: "answer".into(),
        title: capture_title.into(),
        answer: capture_message,
        evidence,
        suggested_prompts: vec![
            "Summarize the recent history".into(),
            "Prepare questions for our next vet visit".into(),
        ],
    };
    let assistant_html = render_assistant_workbench_with_history(
        &pet,
        view,
        "record",
        display_turns,
        history,
        Some(reply),
        None,
        None,
    )?;
    let timeline = render_agent_timeline(state, user.household_id, Some(pet.clone())).await?;
    let events_count = db::list_events(&state.db, user.household_id, Some(pet.id), 50)
        .await?
        .len();
    assistant_fragment_response(
        headers,
        assistant_html,
        Some(timeline.render()?),
        Some(events_count),
        None,
    )
}

async fn answer_agent_chat(
    state: &AppState,
    user: &UserAccount,
    headers: &HeaderMap,
    form: ChatForm,
    view: ConsoleView,
) -> Result<Response, AppError> {
    let question = clean_required(&form.message, 1000, "Question")?.to_owned();
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let entries = db::list_timeline(&state.db, user.household_id, pet.id, None, 50).await?;
    let (context, evidence) = chat_context(&pet, &entries);
    let history = parse_assistant_history(form.history.as_deref());
    let history_text = history
        .iter()
        .map(|turn| format!("{}: {}", turn.role, turn.content))
        .collect::<Vec<_>>()
        .join("\n");
    let reply = match state
        .chat
        .answer(
            &question,
            &pet.name,
            &pet.species,
            view.label(),
            &context,
            &history_text,
        )
        .await
    {
        Ok(Some(reply)) => assistant_reply_from_chat(reply, evidence),
        Ok(None) => fallback_chat_reply(&question, &pet, &entries, evidence),
        Err(error) => AssistantReply {
            kind: "clarification".into(),
            title: "COPILOT UNAVAILABLE".into(),
            answer: format!(
                "{error} Your record is unchanged. You can still use Record mode or try again."
            ),
            evidence: Vec::new(),
            suggested_prompts: vec!["Record what happened".into()],
        },
    };
    let mut display_turns = history.clone();
    display_turns.push(AssistantTurn {
        role: "user".into(),
        content: question,
    });
    let mut stored_history = display_turns.clone();
    stored_history.push(AssistantTurn {
        role: "assistant".into(),
        content: reply.answer.clone(),
    });
    let assistant_html = render_assistant_workbench_with_history(
        &pet,
        view,
        "ask",
        display_turns,
        stored_history,
        Some(reply),
        None,
        None,
    )?;
    assistant_fragment_response(headers, assistant_html, None, None, None)
}

fn assistant_error_response(
    headers: &HeaderMap,
    pet: Option<&Pet>,
    view: ConsoleView,
    raw_history: Option<&str>,
    title: &str,
    answer: String,
    status: StatusCode,
) -> Result<Response, AppError> {
    let Some(pet) = pet else {
        return Ok((status, Html(escape(&answer))).into_response());
    };
    let history = parse_assistant_history(raw_history);
    let reply = AssistantReply {
        kind: "clarification".into(),
        title: title.into(),
        answer,
        evidence: Vec::new(),
        suggested_prompts: vec!["Summarize the recent history".into()],
    };
    let html = render_assistant_workbench_with_history(
        pet,
        view,
        "record",
        history.clone(),
        history,
        Some(reply),
        None,
        None,
    )?;
    let response = as_refresh_template("assistant-refresh", html);
    if !wants_fragment(headers) {
        return Ok((status, Html(response)).into_response());
    }
    Ok((status, Html(response)).into_response())
}

fn assistant_fragment_response(
    headers: &HeaderMap,
    assistant_html: String,
    timeline_html: Option<String>,
    events_count: Option<usize>,
    extra_html: Option<String>,
) -> Result<Response, AppError> {
    if !wants_fragment(headers) {
        return Ok(Redirect::to("/app").into_response());
    }
    let mut html = as_refresh_template("assistant-refresh", assistant_html);
    if let Some(timeline_html) = timeline_html {
        html.push_str(&as_refresh_template("timeline-refresh", timeline_html));
    }
    if let Some(events_count) = events_count {
        html.push_str(&as_refresh_template(
            "events-refresh",
            EventsMetricTemplate { events_count }.render()?,
        ));
    }
    if let Some(extra_html) = extra_html {
        html.push_str(&extra_html);
    }
    Ok((StatusCode::OK, Html(html)).into_response())
}

fn parse_assistant_history(raw: Option<&str>) -> Vec<AssistantTurn> {
    raw.and_then(|value| serde_json::from_str::<Vec<AssistantTurn>>(value).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|turn| matches!(turn.role.as_str(), "user" | "assistant"))
        .map(|mut turn| {
            turn.content = turn.content.chars().take(1000).collect();
            turn
        })
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

fn assistant_reply_from_chat(reply: ChatReply, evidence: Vec<AssistantEvidence>) -> AssistantReply {
    let (kind, title) = match reply.kind.as_str() {
        "clarification" => ("clarification", "A LITTLE MORE CONTEXT"),
        "safety" => ("safety", "SAFETY BOUNDARY"),
        _ => ("answer", "RECORD ANALYST"),
    };
    AssistantReply {
        kind: kind.into(),
        title: title.into(),
        answer: reply.answer,
        evidence,
        suggested_prompts: reply.suggested_prompts,
    }
}

fn chat_context(pet: &Pet, entries: &[TimelineEntry]) -> (String, Vec<AssistantEvidence>) {
    let href = format!("/app?pet={}&view=timeline", pet.id);
    let mut lines = vec![format!("Pet: {} ({})", pet.name, pet.species)];
    let mut evidence = Vec::new();
    for entry in entries.iter().take(12) {
        match entry {
            TimelineEntry::Event(event) => {
                lines.push(format!(
                    "{} | observation | {} | original wording: {}",
                    event.occurred_at.to_rfc3339(),
                    event.summary,
                    event.raw_input
                ));
                evidence.push(AssistantEvidence {
                    label: event.summary.clone(),
                    detail: event.occurred_at.format("%d %b").to_string(),
                    href: Some(href.clone()),
                });
            }
            TimelineEntry::Weight(weight) => {
                lines.push(format!(
                    "{} | weight | {:.2} kg{}",
                    weight.measured_at.to_rfc3339(),
                    weight.weight_kg,
                    weight
                        .note
                        .as_deref()
                        .map(|note| format!(" | note: {note}"))
                        .unwrap_or_default()
                ));
                evidence.push(AssistantEvidence {
                    label: format!("{:.2} kg", weight.weight_kg),
                    detail: weight.measured_at.format("%d %b").to_string(),
                    href: Some(href.clone()),
                });
            }
            TimelineEntry::Dose(dose) => {
                lines.push(format!(
                    "{} | medication | {} | status: {}",
                    dose.administered_at.to_rfc3339(),
                    dose.name,
                    dose.status
                ));
                evidence.push(AssistantEvidence {
                    label: dose.name.clone(),
                    detail: dose.administered_at.format("%d %b").to_string(),
                    href: Some(href.clone()),
                });
            }
            TimelineEntry::Lab(lab) => {
                let results = lab
                    .results
                    .iter()
                    .take(6)
                    .map(|result| format!("{}={}", result.test_name, result.value_text))
                    .collect::<Vec<_>>()
                    .join(", ");
                lines.push(format!(
                    "{} | lab report | {} | results: {}",
                    lab.test_date.as_deref().unwrap_or("date unavailable"),
                    lab.source_filename,
                    results
                ));
                evidence.push(AssistantEvidence {
                    label: "Lab report".into(),
                    detail: lab
                        .test_date
                        .clone()
                        .unwrap_or_else(|| "import date".into()),
                    href: Some(format!("/app?pet={}&view=labs", pet.id)),
                });
            }
            TimelineEntry::Food(food) => {
                lines.push(format!(
                    "{} | food | {} | {} | {} | {} | original wording: {}",
                    food.fed_on,
                    food.display_food_name(),
                    food.intake_status_label(),
                    food.amount_label(),
                    food.kcal_label(),
                    food.original_wording
                ));
                evidence.push(AssistantEvidence {
                    label: food.display_food_name(),
                    detail: food.fed_on.clone(),
                    href: Some(format!("/app?pet={}&view=food", pet.id)),
                });
            }
        }
    }
    (lines.join("\n"), evidence.into_iter().take(6).collect())
}

fn fallback_chat_reply(
    question: &str,
    pet: &Pet,
    entries: &[TimelineEntry],
    evidence: Vec<AssistantEvidence>,
) -> AssistantReply {
    let lower = question.to_lowercase();
    if lower.contains("diagnos") || lower.contains("what is wrong") {
        return AssistantReply {
            kind: "safety".into(),
            title: "SAFETY BOUNDARY".into(),
            answer: "I can summarize recorded facts and help prepare questions, but I cannot diagnose your pet. A veterinarian should interpret symptoms, especially if they are severe, worsening, or accompanied by urgent signs.".into(),
            evidence,
            suggested_prompts: vec![
                "Summarize the recent history".into(),
                "Prepare questions for our next vet visit".into(),
            ],
        };
    }
    if lower.contains("weight") || lower.contains("weigh") {
        let weights = entries
            .iter()
            .filter_map(|entry| match entry {
                TimelineEntry::Weight(weight) => Some(weight),
                _ => None,
            })
            .collect::<Vec<_>>();
        let answer = match weights.first() {
            Some(latest) => {
                let previous = weights
                    .get(1)
                    .map(|weight| latest.weight_kg - weight.weight_kg);
                match previous {
                    Some(delta) => format!(
                        "The latest recorded weight for {} is {:.2} kg on {}. That is {:+.2} kg compared with the previous recorded measurement.",
                        pet.name,
                        latest.weight_kg,
                        latest.measured_at.format("%d %b %Y"),
                        delta
                    ),
                    None => format!(
                        "The latest recorded weight for {} is {:.2} kg on {}. There is only one dated measurement in the record.",
                        pet.name,
                        latest.weight_kg,
                        latest.measured_at.format("%d %b %Y")
                    ),
                }
            }
            None => format!(
                "There are no dated weight measurements recorded for {} yet.",
                pet.name
            ),
        };
        return AssistantReply {
            kind: "answer".into(),
            title: "WEIGHT CHECK".into(),
            answer,
            evidence,
            suggested_prompts: vec!["Summarize the recent history".into()],
        };
    }
    let recent = entries
        .iter()
        .take(4)
        .map(|entry| match entry {
            TimelineEntry::Event(event) => {
                format!("{} ({})", event.summary, event.occurred_at.format("%d %b"))
            }
            TimelineEntry::Weight(weight) => format!(
                "Weight {:.2} kg ({})",
                weight.weight_kg,
                weight.measured_at.format("%d %b")
            ),
            TimelineEntry::Dose(dose) => format!(
                "{} recorded ({})",
                dose.name,
                dose.administered_at.format("%d %b")
            ),
            TimelineEntry::Lab(lab) => format!(
                "Lab report ({})",
                lab.test_date.as_deref().unwrap_or("date unavailable")
            ),
            TimelineEntry::Food(food) => format!(
                "Food: {} — {} ({})",
                food.display_food_name(),
                food.intake_status_label(),
                food.fed_on
            ),
        })
        .collect::<Vec<_>>();
    let answer = if recent.is_empty() {
        format!(
            "I do not have any dated timeline entries for {} yet. You can switch to Record mode and describe what happened.",
            pet.name
        )
    } else {
        format!(
            "The most recent recorded items for {} are: {}. These are record summaries, not a diagnosis.",
            pet.name,
            recent.join("; ")
        )
    };
    AssistantReply {
        kind: "answer".into(),
        title: "RECENT HISTORY".into(),
        answer,
        evidence,
        suggested_prompts: vec![
            "What has changed in the last 7 days?".into(),
            "Prepare questions for our next vet visit".into(),
        ],
    }
}

async fn undo_event(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    Query(query): Query<IndexQuery>,
) -> Result<Html<String>, AppError> {
    db::undo_event(&state.db, user.household_id, &user.audit_actor(), id).await?;
    let pets = db::list_pets(&state.db, user.household_id).await?;
    let selected_pet = selected_from(&state, user.household_id, &pets, query.pet).await?;
    let template = render_agent_timeline(&state, user.household_id, selected_pet.clone()).await?;
    let mut html = as_refresh_template("timeline-refresh", template.render()?);
    let events_count = match selected_pet {
        Some(pet) => db::list_events(&state.db, user.household_id, Some(pet.id), 50)
            .await?
            .len(),
        None => 0,
    };
    html.push_str(&as_refresh_template(
        "events-refresh",
        EventsMetricTemplate { events_count }.render()?,
    ));
    Ok(Html(html))
}

#[derive(Deserialize)]
struct EventSummaryForm {
    pet_id: i64,
    summary: String,
}

async fn update_event_summary(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    Form(form): Form<EventSummaryForm>,
) -> Result<Html<String>, AppError> {
    let summary = clean_required(&form.summary, 120, "Label")?;
    let updated = db::update_event_summary(
        &state.db,
        user.household_id,
        form.pet_id,
        &user.audit_actor(),
        id,
        summary,
    )
    .await?;
    if !updated {
        return Err(AppError::not_found());
    }

    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let timeline = render_agent_timeline(&state, user.household_id, Some(pet)).await?;
    Ok(Html(as_refresh_template(
        "timeline-refresh",
        timeline.render()?,
    )))
}

#[derive(Deserialize)]
struct TimelineOlderQuery {
    pet: i64,
    before_at: String,
    before_id: i64,
}

/// `GET /app/timeline/older` — the "Load older" affordance on the Timeline tab.
/// Household-scoped the same way every other fragment route is: the pet id from
/// the query string is resolved through `db::get_pet(household_id, pet_id)`
/// before it's trusted for anything. Returns the next page of timeline rows plus
/// an out-of-band replacement of the `#timeline-load-more` button (see
/// `_timeline_load_more.html`), so the client only needs `hx-swap="beforeend"`
/// on the visible rows and never has to manage the trigger itself.
async fn timeline_older(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Query(query): Query<TimelineOlderQuery>,
) -> Result<Html<String>, AppError> {
    let pet = db::get_pet(&state.db, user.household_id, query.pet)
        .await?
        .ok_or_else(AppError::not_found)?;
    let before_at = DateTime::parse_from_rfc3339(&query.before_at)
        .map(|at| at.with_timezone(&Utc))
        .map_err(|_| AppError::validation("Invalid pagination cursor."))?;
    let before = Some((before_at, query.before_id));
    let raw_entries = db::list_timeline(
        &state.db,
        user.household_id,
        pet.id,
        before,
        TIMELINE_PAGE_SIZE + 1,
    )
    .await?;
    let (entries, next_cursor) = paginate_timeline(raw_entries, TIMELINE_PAGE_SIZE);
    let days = group_timeline_by_day(entries, Some(before_at.date_naive()));
    render(&TimelineOlderTemplate {
        pet_id: pet.id,
        days,
        next_cursor,
        load_more_oob: true,
    })
}

#[derive(Deserialize)]
struct ShareForm {
    pet_id: i64,
    label: String,
    days: i64,
    default_lang: Option<String>,
    consultation_reason: Option<String>,
    share_lab_originals: Option<String>,
    share_photos: Option<String>,
}

async fn create_share(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Form(form): Form<ShareForm>,
) -> Result<Html<String>, AppError> {
    if db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .is_none()
    {
        return Err(AppError::not_found());
    }
    let label = clean_required(&form.label, 120, "Vet or clinic")?;
    let settings = crate::share_data::ShareSettingsInput {
        default_lang: form.default_lang.clone().unwrap_or_else(|| "en".into()),
        consultation_reason: form.consultation_reason.clone(),
        share_lab_originals: form.share_lab_originals.is_some(),
        share_photos: form.share_photos.is_some(),
        ..Default::default()
    }
    .validate(Utc::now().date_naive())
    .map_err(|e| AppError::validation(e.to_string()))?;
    let created = db::create_share(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        form.pet_id,
        label,
        form.days,
    )
    .await?;
    crate::share_data::update_share_settings(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        created.id,
        &settings,
    )
    .await?;
    let shares = db::list_shares(&state.db, user.household_id).await?;
    render(&SharesTemplate {
        shares,
        new_share_path: created.token.map(|token| format!("/share/{token}")),
    })
}

async fn revoke_share(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
) -> Result<Html<String>, AppError> {
    db::revoke_share(&state.db, user.household_id, &user.audit_actor(), id).await?;
    let shares = db::list_shares(&state.db, user.household_id).await?;
    render(&SharesTemplate {
        shares,
        new_share_path: None,
    })
}

async fn css() -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], CSS)
}

async fn js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../static/app.js"),
    )
}

/// Canonical brand tokens (static/brand.css, mirrored by the website).
/// Served so `@import "brand.css"` in app.css and any direct reference
/// resolve to the same single source instead of 404ing.
async fn brand_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../static/brand.css"),
    )
}

/// Shared brand mark as a file (templates reference it via <img>).
async fn logo() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../static/logo.svg"),
    )
}
async fn healthz() -> impl IntoResponse {
    (StatusCode::OK, "ok")
}

/// Build identity for deploy verification. `GIT_SHA` is baked in at compile
/// time by the Docker build; local builds report "dev".
async fn version() -> impl IntoResponse {
    axum::Json(serde_json::json!({
        "version": env!("CARGO_PKG_VERSION"),
        "commit": option_env!("GIT_SHA").filter(|s| !s.is_empty()).unwrap_or("dev"),
    }))
}
async fn favicon() -> impl IntoResponse {
    // Shared brand mark (static/logo.svg, mirrored from the favicon).
    (
        [(header::CONTENT_TYPE, "image/svg+xml")],
        include_str!("../static/logo.svg"),
    )
}

async fn require_auth(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let token = session_token(&state, request.headers()).map(str::to_owned);
    let user = match token {
        Some(token) => db::resolve_session(&state.db, &token).await.ok().flatten(),
        None => None,
    };
    if user.is_some() && !same_origin(request.method(), request.headers()) {
        tracing::warn!(
            host = ?request.headers().get(header::HOST),
            origin = ?request.headers().get(header::ORIGIN),
            "rejected cross-origin authenticated mutation"
        );
        (StatusCode::FORBIDDEN, "Cross-origin mutation rejected").into_response()
    } else if let Some(user) = user {
        let mut request = request;
        request.extensions_mut().insert(user);
        next.run(request).await
    } else if matches!(*request.method(), Method::GET | Method::HEAD) {
        Redirect::to("/login").into_response()
    } else {
        (StatusCode::UNAUTHORIZED, "Sign in required").into_response()
    }
}

async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    headers.insert("cache-control", HeaderValue::from_static("no-store"));
    // Handlers may set their own CSP (e.g. OAuth consent, whose form must be
    // allowed to redirect to the client's registered redirect_uri).
    if headers.contains_key("content-security-policy") {
        return response;
    }
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static("default-src 'self'; script-src 'self' https://cdn.jsdelivr.net; style-src 'self'; img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'"),
    );
    response
}

async fn selected_from(
    state: &AppState,
    household_id: i64,
    pets: &[Pet],
    requested: Option<i64>,
) -> Result<Option<Pet>, AppError> {
    match requested.or_else(|| pets.first().map(|pet| pet.id)) {
        Some(id) => Ok(db::get_pet(&state.db, household_id, id).await?),
        None => Ok(None),
    }
}

/// Builds the merged timeline fragment for the selected pet. Every caller has
/// already resolved the pet through a household-scoped lookup.
async fn render_agent_timeline(
    state: &AppState,
    household_id: i64,
    selected_pet: Option<Pet>,
) -> Result<AgentTimelineTemplate, AppError> {
    let (pet_id, days, entries_count, next_cursor) = match &selected_pet {
        Some(pet) => {
            let raw_entries = db::list_timeline(
                &state.db,
                household_id,
                pet.id,
                None,
                TIMELINE_PAGE_SIZE + 1,
            )
            .await?;
            let (entries, next_cursor) = paginate_timeline(raw_entries, TIMELINE_PAGE_SIZE);
            let entries_count = entries.len();
            (
                pet.id,
                group_timeline_by_day(entries, None),
                entries_count,
                next_cursor,
            )
        }
        // No pet in the household at all: nothing to show, and pet_id is never
        // read by the template in this branch (next_cursor is always None here).
        None => (0, Vec::new(), 0, None),
    };
    Ok(AgentTimelineTemplate {
        pet_id,
        days,
        entries_count,
        next_cursor,
        load_more_oob: false,
    })
}

/// Wraps an HTML fragment in an inert, unswapped `<template>` tagged with
/// `id`. `<template>` content lives in a separate document fragment — it is
/// never rendered and, critically, htmx's own out-of-band swap scan
/// (`querySelectorAll('[hx-swap-oob]')` over the *response* fragment) does
/// not descend into it, so nothing here is ever a candidate for htmx's own
/// oob handling. `static/app.js`'s `htmx:afterRequest` handler pulls this
/// back out of `event.detail.xhr.responseText` with a `DOMParser` and swaps
/// it in manually with plain `Element.replaceWith`, but *only* if the target
/// id is actually present in the current page — otherwise it's a no-op.
///
/// This exists because htmx's built-in `hx-swap-oob="true"` does the
/// opposite of what `UI_REDESIGN_PLAN.md` §4A needs here: when no element
/// with the given id exists in the requester's current DOM (e.g. the
/// "+ Record" dialog was opened from the Plan tab, so `#agent-and-timeline`
/// isn't on screen), htmx doesn't silently skip it — it logs
/// `htmx:oobErrorNoTarget` to the console, which is a real console error
/// hit on every non-Timeline-tab weight/dose/symptom save. Manual swapping
/// gets the "quietly do nothing if it isn't there" behaviour this route
/// actually wants.
fn as_refresh_template(id: &str, html: String) -> String {
    format!(r#"<template id="{id}">{html}</template>"#)
}

/// Shared response for the three `+ Record` dialog forms that affect the
/// Timeline — weight, dose, and the structured symptom record
/// (`UI_REDESIGN_PLAN.md` §4A). An htmx request gets `#agent-and-timeline`'s
/// refreshed content wrapped for the manual swap described on
/// `as_refresh_template`; a plain, non-htmx submission — the
/// progressive-enhancement path — gets a normal redirect back to the
/// Timeline tab, matching what these routes did before Phase 4 moved their
/// forms into dialogs.
async fn timeline_write_response(
    state: &AppState,
    headers: &HeaderMap,
    household_id: i64,
    pet: Pet,
    refresh_latest_weight: bool,
) -> Result<Response, AppError> {
    if wants_fragment(headers) {
        let pet_id = pet.id;
        let profile_weight_kg = pet.weight_kg;
        let template = render_agent_timeline(state, household_id, Some(pet)).await?;
        let mut html = as_refresh_template("timeline-refresh", template.render()?);
        let events_count = db::list_events(&state.db, household_id, Some(pet_id), 50)
            .await?
            .len();
        html.push_str(&as_refresh_template(
            "events-refresh",
            EventsMetricTemplate { events_count }.render()?,
        ));
        if refresh_latest_weight {
            let latest_weight = db::list_weights(&state.db, household_id, pet_id)
                .await?
                .into_iter()
                .next();
            html.push_str(&as_refresh_template(
                "latest-weight-header-refresh",
                LatestWeightHeaderTemplate {
                    header_weight_kg: latest_weight
                        .as_ref()
                        .map(|weight| weight.weight_kg)
                        .or(profile_weight_kg),
                }
                .render()?,
            ));
            html.push_str(&as_refresh_template(
                "latest-weight-metric-refresh",
                LatestWeightMetricTemplate { latest_weight }.render()?,
            ));
        }
        Ok((StatusCode::OK, Html(html)).into_response())
    } else {
        Ok(Redirect::to(&format!("/app?pet={}&view=timeline", pet.id)).into_response())
    }
}

/// Pre-existing bug, surfaced by Phase 4: axum's `Form` extractor (via
/// `serde_html_form`) does *not* treat an empty string as `None` for an
/// `Option<f64>`/`Option<i64>` field — it tries to parse `""` as the number
/// and the whole request 422s with a raw "Failed to deserialize form body"
/// error that never reaches `AppError` (so nothing renders in the dialog's
/// status area at all). `dose_value` and `occurrence_count` are the two such
/// fields the "+ Record" dialogs post — before Phase 4 they sat in a rarely
/// opened `<details>`, so leaving them blank was rare enough this went
/// unnoticed. Used via `#[serde(default, deserialize_with =
/// "empty_str_as_none")]`.
fn empty_str_as_none<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: std::str::FromStr,
    T::Err: std::fmt::Display,
{
    match Option::<String>::deserialize(deserializer)? {
        None => Ok(None),
        Some(value) if value.trim().is_empty() => Ok(None),
        Some(value) => value
            .trim()
            .parse()
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

fn closest_active_medication_name<'a>(
    supplied: &str,
    candidates: impl Iterator<Item = &'a str>,
) -> Option<String> {
    let supplied = supplied.trim().to_lowercase();
    let mut best: Option<(usize, String)> = None;
    let mut tied = false;
    for candidate in candidates {
        let normalized = candidate.to_lowercase();
        if normalized == supplied {
            return Some(candidate.to_owned());
        }
        if supplied.chars().count() < 5 {
            continue;
        }
        let distance = edit_distance(&supplied, &normalized);
        if distance > 2 {
            continue;
        }
        match &best {
            None => {
                best = Some((distance, candidate.to_owned()));
                tied = false;
            }
            Some((best_distance, _)) if distance < *best_distance => {
                best = Some((distance, candidate.to_owned()));
                tied = false;
            }
            Some((best_distance, _)) if distance == *best_distance => tied = true,
            Some(_) => {}
        }
    }
    (!tied).then(|| best.map(|(_, name)| name)).flatten()
}

fn edit_distance(left: &str, right: &str) -> usize {
    let right: Vec<char> = right.chars().collect();
    let mut previous: Vec<usize> = (0..=right.len()).collect();
    for (left_index, left_char) in left.chars().enumerate() {
        let mut current = vec![left_index + 1];
        for (right_index, right_char) in right.iter().enumerate() {
            current.push(
                (current[right_index] + 1)
                    .min(previous[right_index + 1] + 1)
                    .min(previous[right_index] + usize::from(left_char != *right_char)),
            );
        }
        previous = current;
    }
    previous[right.len()]
}

fn clean_required<'a>(value: &'a str, max: usize, label: &str) -> Result<&'a str, AppError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AppError::validation(format!("{label} is required.")));
    }
    if value.chars().count() > max {
        return Err(AppError::validation(format!("{label} is too long.")));
    }
    Ok(value)
}
fn clean_optional(value: Option<&str>, max: usize) -> Option<&str> {
    value
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.chars().count() <= max)
}

fn normalize_email(value: &str) -> Result<String, AppError> {
    let email = clean_required(value, 254, "Email")?.to_ascii_lowercase();
    let mut parts = email.split('@');
    let local = parts.next().unwrap_or_default();
    let domain = parts.next().unwrap_or_default();
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || parts.next().is_some()
        || email.chars().any(char::is_whitespace)
    {
        return Err(AppError::validation("Enter a valid email address."));
    }
    Ok(email)
}

fn cookie_name(state: &AppState) -> &'static str {
    if state.config.production {
        "__Host-pethealth_session"
    } else {
        "pethealth_session"
    }
}

fn session_token<'a>(state: &AppState, headers: &'a HeaderMap) -> Option<&'a str> {
    let name = cookie_name(state);
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|part| part.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn session_cookie(state: &AppState, token: &str, clear: bool) -> HeaderValue {
    let secure = if state.config.production {
        "; Secure"
    } else {
        ""
    };
    let max_age = if clear {
        "Max-Age=0"
    } else {
        "Max-Age=2592000"
    };
    HeaderValue::from_str(&format!(
        "{}={token}; Path=/; {max_age}; HttpOnly; SameSite=Lax{secure}",
        cookie_name(state)
    ))
    .expect("session cookie contains only safe characters")
}

pub(crate) fn invite_session_redirect(state: &AppState, session: &str) -> Response {
    session_redirect("/app", session_cookie(state, session, false))
}

fn session_redirect(location: &str, cookie: HeaderValue) -> Response {
    let mut response = Redirect::to(location).into_response();
    response.headers_mut().insert(header::SET_COOKIE, cookie);
    response
}

fn safe_next_owned(next: Option<&str>) -> Option<String> {
    safe_login_next(next).map(str::to_owned)
}

/// `?next=...` for links that must carry an in-flight authorization along.
fn next_query(next: Option<&str>) -> String {
    safe_login_next(next)
        .map(|value| format!("?next={}", urlencoding::encode(value)))
        .unwrap_or_default()
}

fn safe_login_next(next: Option<&str>) -> Option<&str> {
    next.filter(|value| {
        (value.starts_with("/oauth/authorize?") || value.starts_with("/oauth/device?"))
            && !value.contains('\n')
            && !value.contains('\r')
    })
}

fn same_origin(method: &Method, headers: &HeaderMap) -> bool {
    if matches!(*method, Method::GET | Method::HEAD) {
        return true;
    }
    let host = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let Some(origin) = headers.get(header::ORIGIN) else {
        // SameSite=Lax prevents cookies on cross-site form posts. Browsers may omit
        // Origin on ordinary same-origin forms, especially under no-referrer.
        return true;
    };
    if origin == "null" {
        return headers
            .get("sec-fetch-site")
            .is_some_and(|value| value == "same-origin");
    }
    let origin_authority = origin
        .to_str()
        .ok()
        .and_then(|value| value.parse::<http::Uri>().ok())
        .and_then(|uri| uri.authority().map(|value| value.as_str().to_owned()));
    host.zip(origin_authority.as_deref())
        .is_some_and(|(host, origin)| host == origin)
}

pub(crate) fn invite_form_same_origin(state: &AppState, headers: &HeaderMap) -> bool {
    !state.config.production || same_origin(&Method::POST, headers)
}

/// CSRF origin check for routes outside this module.
pub(crate) fn form_origin_ok(state: &AppState, headers: &HeaderMap) -> bool {
    require_form_origin(state, headers).is_ok()
}

fn require_form_origin(state: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    if !state.config.production || same_origin(&Method::POST, headers) {
        Ok(())
    } else {
        Err(AppError::forbidden(
            "Cross-origin form submission rejected.",
        ))
    }
}

fn render<T: Template>(template: &T) -> Result<Html<String>, AppError> {
    Ok(Html(template.render()?))
}
fn render_status<T: Template>(template: &T, status: StatusCode) -> Result<Response, AppError> {
    Ok((status, Html(template.render()?)).into_response())
}

#[derive(Template)]
#[template(path = "console.html")]
struct ConsoleTemplate {
    user: UserAccount,
    pets: Vec<Pet>,
    selected_pet: Option<Pet>,
    view: ConsoleView,
    /// The selected tab, pre-rendered from its own template struct (see
    /// `render_tab_from_data`) and injected here with `|safe`. Not an
    /// `{% include %}`: an include would inherit this struct's fields, forcing
    /// `ConsoleTemplate` to keep carrying every tab's data on every load.
    tab_html: String,
    assistant_html: String,
    events_count: usize,
    latest_weight: Option<WeightEntry>,
    header_weight_kg: Option<f64>,
    shares_count: usize,
    active_prescription_count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct AssistantTurn {
    role: String,
    content: String,
}

#[derive(Clone, Debug)]
struct AssistantEvidence {
    label: String,
    detail: String,
    href: Option<String>,
}

#[derive(Clone, Debug)]
struct AssistantReply {
    kind: String,
    title: String,
    answer: String,
    evidence: Vec<AssistantEvidence>,
    suggested_prompts: Vec<String>,
}

#[derive(Template)]
#[template(path = "_assistant_workbench.html")]
struct AssistantWorkbenchTemplate {
    pet: Pet,
    view_key: String,
    view_label: String,
    mode: String,
    history_json: String,
    turns: Vec<AssistantTurn>,
    reply: Option<AssistantReply>,
    pending_medication_change: Option<PendingMedicationChange>,
    pending_medication_stop: Option<PendingMedicationStop>,
}

#[derive(Template)]
#[template(path = "_events_metric.html")]
struct EventsMetricTemplate {
    events_count: usize,
}

#[derive(Template)]
#[template(path = "_active_prescriptions_metric.html")]
struct ActivePrescriptionsMetricTemplate {
    pet: Pet,
    active_prescription_count: usize,
}

fn render_assistant_workbench(
    pet: &Pet,
    view: ConsoleView,
    mode: &str,
    turns: Vec<AssistantTurn>,
    reply: Option<AssistantReply>,
    pending_medication_change: Option<PendingMedicationChange>,
    pending_medication_stop: Option<PendingMedicationStop>,
) -> Result<String, AppError> {
    let history_json = serde_json::to_string(&turns)?;
    Ok(AssistantWorkbenchTemplate {
        pet: pet.clone(),
        view_key: view.key().to_owned(),
        view_label: view.label().to_owned(),
        mode: mode.to_owned(),
        history_json,
        turns,
        reply,
        pending_medication_change,
        pending_medication_stop,
    }
    .render()?)
}

fn render_assistant_workbench_with_history(
    pet: &Pet,
    view: ConsoleView,
    mode: &str,
    display_turns: Vec<AssistantTurn>,
    history_turns: Vec<AssistantTurn>,
    reply: Option<AssistantReply>,
    pending_medication_change: Option<PendingMedicationChange>,
    pending_medication_stop: Option<PendingMedicationStop>,
) -> Result<String, AppError> {
    let history_json = serde_json::to_string(&history_turns)?;
    Ok(AssistantWorkbenchTemplate {
        pet: pet.clone(),
        view_key: view.key().to_owned(),
        view_label: view.label().to_owned(),
        mode: mode.to_owned(),
        history_json,
        turns: display_turns,
        reply,
        pending_medication_change,
        pending_medication_stop,
    }
    .render()?)
}

#[derive(Template)]
#[template(path = "_latest_weight_header.html")]
struct LatestWeightHeaderTemplate {
    header_weight_kg: Option<f64>,
}

#[derive(Template)]
#[template(path = "_latest_weight_metric.html")]
struct LatestWeightMetricTemplate {
    latest_weight: Option<WeightEntry>,
}

#[derive(Template)]
#[template(path = "_tab_timeline.html")]
struct TabTimelineTemplate {
    pet_id: i64,
    days: Vec<TimelineDay>,
    entries_count: usize,
    next_cursor: Option<TimelineCursor>,
    /// `_tab_timeline.html` is just `{% include "_agent_timeline.html") %}`, so
    /// this struct must carry every field that template reads. See
    /// `_timeline_load_more.html`'s doc comment. Always `false` here.
    load_more_oob: bool,
}

#[derive(Template)]
#[template(path = "_tab_plan.html")]
struct TabPlanTemplate {
    pet: Pet,
    prescriptions: Vec<MedicationPrescription>,
    active_prescriptions: Vec<MedicationPrescription>,
    adherence: Vec<MedicationAdherence>,
    medications: Vec<MedicationAdministration>,
    weights: Vec<WeightEntry>,
}

#[derive(Template)]
#[template(path = "_tab_labs.html")]
struct TabLabsTemplate {
    pet: Pet,
    lab_reports: Vec<LabReport>,
}

#[derive(Template)]
#[template(path = "_tab_photos.html")]
struct TabPhotosTemplate {
    pet: Pet,
    photos: Vec<PetPhoto>,
    ai_available: bool,
    default_from_id: i64,
    default_to_id: i64,
}

#[derive(Template)]
#[template(path = "_photo_analysis.html")]
struct PhotoAnalysisTemplate {
    from_photo: PetPhoto,
    to_photo: PetPhoto,
    analysis: String,
}

#[derive(Template)]
#[template(path = "_tab_passports.html")]
struct TabPassportsTemplate {
    pet: Pet,
    passports: Vec<PetPassport>,
}

#[derive(Template)]
#[template(path = "_tab_sharing.html")]
struct TabSharingTemplate {
    pet: Pet,
    shares: Vec<ShareGrant>,
    new_share_path: Option<String>,
}

/// Wraps a `+ Record` form partial (or the drawer body) for direct, non-htmx
/// navigation. See `standalone_or_fragment`.
#[derive(Template)]
#[template(path = "_standalone.html")]
struct StandaloneTemplate {
    title: String,
    pet_id: i64,
    pet_name: String,
    body: String,
}

#[derive(Template)]
#[template(path = "_tab_food.html")]
struct TabFoodTemplate {
    pet: Pet,
    selected_date: String,
    prev_date: String,
    next_date: String,
    is_today: bool,
    day_summary: crate::nutrition::DailyNutritionSummary,
    day_entries: Vec<crate::nutrition::FoodDiaryEntry>,
    recent_entries: Vec<crate::nutrition::FoodDiaryEntry>,
    trends: crate::nutrition::NutritionTrendReport,
    chart: crate::nutrition::WeightCalorieChart,
    foods: Vec<crate::nutrition::FoodItem>,
    frequent_foods: Vec<crate::nutrition::FoodItem>,
    pet_favorite_ids: Vec<i64>,
    bowls: Vec<crate::feeding_sessions::Bowl>,
    open_sessions: Vec<crate::feeding_sessions::SessionView>,
    recent_sessions: Vec<crate::feeding_sessions::SessionView>,
    bowl_visits: Vec<crate::bowl_visits::BowlVisit>,
    bowl_visit_days: Vec<crate::bowl_visits::DaySummary>,
    active_target: Option<crate::nutrition::NutritionTarget>,
    notice: Option<String>,
    error_msg: Option<String>,
    undo_entry_id: Option<i64>,
}

impl TabFoodTemplate {
    fn is_pet_favorite(&self, food_id: &i64) -> bool {
        self.pet_favorite_ids.contains(food_id)
    }

    fn bowl_option_label(&self, bowl: &crate::feeding_sessions::Bowl) -> String {
        format!("{} ({})", bowl.name, bowl.tare_label())
    }
}

#[derive(Template)]
#[template(path = "_form_food.html")]
struct FormFoodTemplate {
    pet: Pet,
    foods: Vec<crate::nutrition::FoodItem>,
    today: String,
}

#[derive(Template)]
#[template(path = "_form_weight.html")]
struct FormWeightTemplate {
    pet: Pet,
}

#[derive(Template)]
#[template(path = "_form_dose.html")]
struct FormDoseTemplate {
    pet: Pet,
}

#[derive(Template)]
#[template(path = "_form_symptom.html")]
struct FormSymptomTemplate {
    pet: Pet,
}

#[derive(Template)]
#[template(path = "_form_lab.html")]
struct FormLabTemplate {
    pet: Pet,
}

/// The transient knowledge drawer body (`UI_REDESIGN_PLAN.md` §4B): the
/// knowledge article for the clicked event's concept, plus how many other
/// active events share that concept.
#[derive(Template)]
#[template(path = "_drawer.html")]
struct DrawerTemplate {
    event: HealthEvent,
    knowledge: Option<KnowledgeArticle>,
    related_count: u64,
}

#[derive(Template)]
#[template(path = "login.html")]
struct LoginTemplate {
    identifier: String,
    error: Option<String>,
    notice: Option<String>,
    next: Option<String>,
    next_query: String,
    google_enabled: bool,
    email_login: bool,
}

#[derive(Template)]
#[template(path = "login_code.html")]
struct LoginCodeTemplate {
    email: String,
    /// Present once a code was sent: the page then asks for the code.
    challenge: Option<String>,
    error: Option<String>,
    notice: Option<String>,
    next: Option<String>,
    next_query: String,
    google_enabled: bool,
}

#[derive(Template)]
#[template(path = "register.html")]
struct RegisterTemplate {
    display_name: String,
    email: String,
    error: Option<String>,
    next: Option<String>,
    next_query: String,
    google_enabled: bool,
}

#[derive(Template)]
#[template(path = "account.html")]
struct AccountTemplate {
    user: UserAccount,
    error: Option<String>,
    tokens: Vec<ApiTokenInfo>,
    new_token: Option<(String, String)>,
}

#[derive(Template)]
#[template(path = "_agent_timeline.html")]
struct AgentTimelineTemplate {
    pet_id: i64,
    days: Vec<TimelineDay>,
    entries_count: usize,
    next_cursor: Option<TimelineCursor>,
    /// See `_timeline_load_more.html`'s doc comment. Always `false` here —
    /// `render_agent_timeline` is the only place that constructs this
    /// template, and every one of its callers either swaps
    /// `#agent-and-timeline` in directly or wraps this whole render for a
    /// manual swap (`as_refresh_template`), so this div should just ride
    /// along as ordinary content rather than be independently oob-swapped.
    load_more_oob: bool,
}

/// The `hx-get="/app/timeline/older"` response: the next page's rows plus an
/// out-of-band replacement of the "Load older" trigger. See `_timeline_older.html`.
#[derive(Template)]
#[template(path = "_timeline_older.html")]
struct TimelineOlderTemplate {
    pet_id: i64,
    days: Vec<TimelineDay>,
    next_cursor: Option<TimelineCursor>,
    /// See `_timeline_load_more.html`'s doc comment. Always `true` here: this
    /// is the one response where the "Load older" trigger lives outside the
    /// element (`#timeline-entries`) actually being swapped, so it needs its
    /// own independent out-of-band update.
    load_more_oob: bool,
}

#[derive(Template)]
#[template(path = "_shares.html")]
struct SharesTemplate {
    shares: Vec<ShareGrant>,
    new_share_path: Option<String>,
}

#[derive(Debug)]
struct AppError {
    status: StatusCode,
    message: String,
}
impl AppError {
    fn validation(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: message.into(),
        }
    }
    fn not_found() -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            message: "Not found".into(),
        }
    }
    fn forbidden(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::FORBIDDEN,
            message: message.into(),
        }
    }
}
impl<E: Into<anyhow::Error>> From<E> for AppError {
    fn from(error: E) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: error.into().to_string(),
        }
    }
}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (
            self.status,
            Html(format!(
                "<section class=\"inline-error\" role=\"alert\">{}</section>",
                escape(&self.message)
            )),
        )
            .into_response()
    }
}
fn escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csrf_origin_accepts_browser_null_only_for_same_origin_fetches() {
        let mut headers = HeaderMap::new();
        headers.insert(header::HOST, HeaderValue::from_static("pets.example:3000"));
        headers.insert(header::ORIGIN, HeaderValue::from_static("null"));
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        assert!(same_origin(&Method::POST, &headers));

        headers.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
        assert!(!same_origin(&Method::POST, &headers));
        headers.insert(
            header::ORIGIN,
            HeaderValue::from_static("https://attacker.example"),
        );
        assert!(!same_origin(&Method::POST, &headers));
    }

    #[test]
    fn uniquely_reconciles_a_close_medication_typo() {
        assert_eq!(
            closest_active_medication_name("alpeka", ["Apelka", "Felimazole"].into_iter()),
            Some("Apelka".into())
        );
        assert_eq!(
            closest_active_medication_name("abc", ["abd"].into_iter()),
            None
        );
    }
}

// ---------------------------------------------------------------------------
// Food library and weigh-in / weigh-out feeding session routes
// ---------------------------------------------------------------------------

#[derive(Deserialize, Default)]
struct FoodLibraryForm {
    pet_id: i64,
    #[serde(default)]
    selected_date: Option<String>,
    #[serde(default)]
    alias: Option<String>,
    #[serde(default)]
    pet_scoped: Option<String>,
    #[serde(default)]
    unit: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    amount: Option<f64>,
    #[serde(default)]
    base_unit: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    bowl_id: Option<i64>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    aliases: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    empty_weight_g: Option<f64>,
    #[serde(default)]
    assign_to_pet: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    food_item_id: Option<i64>,
    #[serde(default)]
    food_name: Option<String>,
    #[serde(default)]
    tare_mode: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    tare_g: Option<f64>,
    #[serde(default)]
    save_tare: Option<String>,
    #[serde(default)]
    reading_mode: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    weight_g: Option<f64>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default, deserialize_with = "empty_str_as_none")]
    amount_g: Option<f64>,
    #[serde(default)]
    disposition: Option<String>,
    #[serde(default)]
    attribution: Option<String>,
    #[serde(default)]
    original_wording: Option<String>,
    #[serde(default)]
    reason: Option<String>,
}

impl FoodLibraryForm {
    fn selected(&self) -> String {
        self.selected_date
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string())
    }

    fn reading(&self) -> crate::feeding_sessions::Reading {
        match (self.reading_mode.as_deref(), self.weight_g) {
            (Some("net"), Some(w)) => crate::feeding_sessions::Reading {
                gross_g: None,
                net_g: Some(w),
            },
            (_, Some(w)) => crate::feeding_sessions::Reading {
                gross_g: Some(w),
                net_g: None,
            },
            _ => crate::feeding_sessions::Reading::default(),
        }
    }

    fn wording(&self, fallback: &str) -> String {
        clean_optional(self.original_wording.as_deref(), 2000)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| fallback.to_owned())
    }
}

/// Runs a Food-tab action for a pet of this household and re-renders the tab
/// with the outcome as a notice or error.
async fn food_library_action<F, Fut>(
    state: &AppState,
    user: &UserAccount,
    headers: &HeaderMap,
    form: &FoodLibraryForm,
    action: F,
) -> Result<Response, AppError>
where
    F: FnOnce(Pet) -> Fut,
    Fut: std::future::Future<Output = anyhow::Result<String>>,
{
    let pet = db::get_pet(&state.db, user.household_id, form.pet_id)
        .await?
        .ok_or_else(AppError::not_found)?;
    let selected = form.selected();
    let (notice, err) = match action(pet.clone()).await {
        Ok(msg) => (Some(msg), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let weights = db::list_weights(&state.db, user.household_id, pet.id).await?;
    let html = render_food_tab(
        state,
        user.household_id,
        &pet,
        Some(&selected),
        &weights,
        notice,
        err,
        None,
    )
    .await?;
    Ok(food_tab_response(headers, pet.id, &selected, false, html))
}

async fn toggle_pet_food_favorite_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    food_library_action(&state, &user, &headers, &form, |pet| async move {
        let current = crate::food_library::list_pet_foods(&db_, hh, pet.id, 200)
            .await?
            .into_iter()
            .any(|c| c.food.id == id && c.pet_favorite);
        crate::food_library::set_pet_favorite(&db_, hh, &actor, pet.id, id, !current).await?;
        Ok(if current {
            format!("Removed from {}'s usual foods.", pet.name)
        } else {
            format!("Added to {}'s usual foods.", pet.name)
        })
    })
    .await
}

async fn add_food_alias_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let alias = form.alias.clone().unwrap_or_default();
    let scoped = form.pet_scoped.is_some();
    food_library_action(&state, &user, &headers, &form, |pet| async move {
        let saved = crate::food_library::add_alias(
            &db_,
            hh,
            &actor,
            id,
            &alias,
            scoped.then_some(pet.id),
            None,
        )
        .await?;
        Ok(format!("Saved alias '{}'.", saved.alias))
    })
    .await
}

async fn delete_food_alias_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    food_library_action(&state, &user, &headers, &form, |_| async move {
        match crate::food_library::remove_alias(&db_, hh, &actor, id).await? {
            Some(a) => Ok(format!("Removed alias '{}'.", a.alias)),
            None => Err(anyhow::anyhow!("Alias not found.")),
        }
    })
    .await
}

async fn add_food_conversion_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let conversion = crate::nutrition::UnitConversion {
        id: None,
        unit: form.unit.clone().unwrap_or_default(),
        amount: form.amount.unwrap_or(f64::NAN),
        base_unit: form.base_unit.clone().unwrap_or_else(|| "g".into()),
        source: clean_optional(form.source.as_deref(), 300).map(ToOwned::to_owned),
    };
    food_library_action(&state, &user, &headers, &form, |_| async move {
        let food = crate::food_library::set_conversion(&db_, hh, &actor, id, conversion).await?;
        Ok(format!(
            "Saved conversion for {} (now version {}; past entries unchanged).",
            food.display_name(),
            food.version
        ))
    })
    .await
}

async fn delete_food_conversion_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    food_library_action(&state, &user, &headers, &form, |_| async move {
        match crate::food_library::remove_conversion(&db_, hh, &actor, id).await? {
            Some(food) => Ok(format!("Removed conversion from {}.", food.display_name())),
            None => Err(anyhow::anyhow!("Conversion not found.")),
        }
    })
    .await
}

async fn save_bowl_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let bowl_id = form.bowl_id;
    let input = crate::feeding_sessions::BowlInput {
        name: clean_optional(form.name.as_deref(), 80).map(ToOwned::to_owned),
        aliases: form.aliases.as_deref().map(|a| {
            a.split(',')
                .map(str::trim)
                .filter(|a| !a.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        }),
        empty_weight_g: form.empty_weight_g.map(Some),
        assigned_pet_id: None,
        notes: None,
        archived: None,
    };
    let assign = form.assign_to_pet.is_some();
    food_library_action(&state, &user, &headers, &form, |pet| async move {
        let mut input = input;
        if assign {
            input.assigned_pet_id = Some(Some(pet.id));
        }
        let bowl = crate::feeding_sessions::upsert_bowl(&db_, hh, &actor, bowl_id, input).await?;
        Ok(format!(
            "Saved bowl '{}' · {}.",
            bowl.name,
            bowl.tare_label()
        ))
    })
    .await
}

async fn open_feeding_session_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let tare = match (form.tare_mode.as_deref(), form.tare_g) {
        (Some("saved"), _) => crate::feeding_sessions::TareChoice::SavedBowl,
        (Some("fresh") | None, Some(t)) => crate::feeding_sessions::TareChoice::Fresh(t),
        _ => crate::feeding_sessions::TareChoice::None,
    };
    let input = crate::feeding_sessions::OpenSession {
        pet_id: form.pet_id,
        bowl_id: form.bowl_id,
        bowl_ref: None,
        food: crate::feeding_sessions::FoodChoice {
            food_item_id: form.food_item_id,
            food_ref: None,
            food_name: clean_optional(form.food_name.as_deref(), 140).map(ToOwned::to_owned),
        },
        tare,
        save_tare_to_bowl: form.save_tare.is_some(),
        initial: form.reading(),
        fed_on: form
            .selected_date
            .clone()
            .filter(|d| d.as_str() != Utc::now().date_naive().format("%Y-%m-%d").to_string()),
        observed_at: None,
        original_wording: form.wording("Weighed food into bowl"),
        source: "manual_web".into(),
        device_id: None,
        idempotency_key: None,
    };
    food_library_action(&state, &user, &headers, &form, |_| async move {
        let view = crate::feeding_sessions::open_session(&db_, hh, &actor, input).await?;
        Ok(format!(
            "Started weigh session #{} with {} of {}. Nothing counts as eaten until you weigh the leftovers.",
            view.session.id,
            view.offered_label(),
            view.food_names()
        ))
    })
    .await
}

async fn measure_feeding_session_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let kind = form.kind.clone().unwrap_or_else(|| "interim".into());
    let (reading, amount) = if kind == "interim" {
        (form.reading(), None)
    } else {
        (crate::feeding_sessions::Reading::default(), form.amount_g)
    };
    let input = crate::feeding_sessions::AddMeasurement {
        kind,
        reading,
        amount_g: amount,
        before: crate::feeding_sessions::Reading::default(),
        food: crate::feeding_sessions::FoodChoice {
            food_item_id: form.food_item_id,
            ..Default::default()
        },
        observed_at: None,
        original_wording: clean_optional(form.original_wording.as_deref(), 2000)
            .map(ToOwned::to_owned),
        notes: None,
        device_id: None,
        idempotency_key: None,
    };
    food_library_action(&state, &user, &headers, &form, |_| async move {
        let session = crate::feeding_sessions::get_session(&db_, hh, id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Feeding session not found."))?
            .session;
        let view =
            crate::feeding_sessions::add_measurement(&db_, hh, &actor, &session, input).await?;
        Ok(format!(
            "Recorded. At most {} can still be in the bowl.",
            view.max_in_bowl_label()
        ))
    })
    .await
}

async fn close_feeding_session_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let input = crate::feeding_sessions::CloseSession {
        leftover: form.reading(),
        disposition: form
            .disposition
            .clone()
            .unwrap_or_else(|| "discarded".into()),
        attribution: form
            .attribution
            .clone()
            .unwrap_or_else(|| "single_pet".into()),
        observed_at: None,
        original_wording: clean_optional(form.original_wording.as_deref(), 2000)
            .map(ToOwned::to_owned),
        notes: None,
        device_id: None,
        idempotency_key: None,
    };
    food_library_action(&state, &user, &headers, &form, |_| async move {
        let session = crate::feeding_sessions::get_session(&db_, hh, id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("Feeding session not found."))?
            .session;
        let view =
            crate::feeding_sessions::close_session(&db_, hh, &actor, &session, input).await?;
        Ok(format!(
            "Closed session #{}: {}",
            view.session.id,
            view.session.summary_label()
        ))
    })
    .await
}

async fn cancel_feeding_session_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let reason = clean_optional(form.reason.as_deref(), 500).map(ToOwned::to_owned);
    food_library_action(&state, &user, &headers, &form, |_| async move {
        crate::feeding_sessions::cancel_session(&db_, hh, &actor, id, reason.as_deref()).await?;
        Ok(format!(
            "Cancelled session #{id}; nothing recorded as eaten."
        ))
    })
    .await
}

async fn review_bowl_visit_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    let action = form.kind.clone().unwrap_or_default();
    let note = form.reason.clone();
    food_library_action(&state, &user, &headers, &form, |pet| async move {
        let visit = crate::bowl_visits::get_visit(&db_, hh, id)
            .await?
            .filter(|v| v.pet_id == pet.id)
            .ok_or_else(|| anyhow::anyhow!("That visit is not one of this pet's."))?;
        crate::bowl_visits::review_visit(&db_, hh, &actor, visit.id, &action, note.as_deref())
            .await?;
        Ok(match action.as_str() {
            "confirm" => format!("Confirmed the {} visit.", visit.time_label()),
            "dispute" => format!(
                "Marked the {} visit as wrong; it no longer counts in totals.",
                visit.time_label()
            ),
            "delete" => format!("Deleted the {} visit.", visit.time_label()),
            _ => format!("Restored the {} visit.", visit.time_label()),
        })
    })
    .await
}

async fn reopen_feeding_session_route(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(form): Form<FoodLibraryForm>,
) -> Result<Response, AppError> {
    let (db_, hh, actor) = (state.db.clone(), user.household_id, user.audit_actor());
    food_library_action(&state, &user, &headers, &form, |_| async move {
        crate::feeding_sessions::reopen_session(&db_, hh, &actor, id).await?;
        Ok(format!(
            "Reopened session #{id}; its diary entry was removed until you close it again."
        ))
    })
    .await
}
