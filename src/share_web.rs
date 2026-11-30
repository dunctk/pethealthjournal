//! HTTP routes for the read-only veterinary share dashboard.
//!
//! Every request re-resolves access from scratch: the hashed share token
//! (expiry, revocation, household and pet) for recipients, or the signed-in
//! household for the owner's preview. Document routes additionally check the
//! per-share scope and that the record belongs to the shared pet. Nothing here
//! writes clinical data, calls a model or contacts a third party.
use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use chrono::{Duration, Utc};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Deserialize;

use crate::{
    AppState, db,
    domain::{Pet, ShareGrant, TimelineEntry, UserAccount},
    i18n::{Lang, Tr, t},
    share_data::{self, ShareSettings, ShareSettingsInput},
    vet_dashboard::{self, Dashboard, FILTERS, Link, PAGE_SIZE, RawQuery, ViewState},
    vet_share::{self, ShareTimelineItem},
};

pub const LANG_COOKIE: &str = "phj_share_lang";
const SHARE_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'none'; font-src 'none'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

pub struct ShareError(StatusCode);

impl IntoResponse for ShareError {
    fn into_response(self) -> Response {
        // Identical response for unknown, expired and revoked links.
        let mut response = (
            self.0,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            if self.0 == StatusCode::NOT_FOUND {
                "This link is not available. It may have expired or been revoked by the owner."
            } else {
                "Something went wrong."
            },
        )
            .into_response();
        response.headers_mut().insert(
            "x-robots-tag",
            HeaderValue::from_static("noindex, nofollow, noarchive"),
        );
        response
    }
}

impl<E: Into<anyhow::Error>> From<E> for ShareError {
    fn from(error: E) -> Self {
        // Never log health content or tokens: the error class only.
        let error = error.into();
        tracing::warn!(target: "pethealth::share", kind = %error.root_cause().to_string().chars().take(80).collect::<String>(), "share route error");
        Self(StatusCode::INTERNAL_SERVER_ERROR)
    }
}

fn not_found() -> ShareError {
    ShareError(StatusCode::NOT_FOUND)
}

/// How the dashboard was reached; determines link bases and access checks.
#[derive(Clone)]
enum Access {
    Token(String),
    Owner { household_id: i64, share_id: i64 },
}

impl Access {
    fn base(&self) -> String {
        match self {
            Access::Token(token) => format!("/share/{token}"),
            Access::Owner { share_id, .. } => format!("/shares/{share_id}/preview"),
        }
    }
    fn is_preview(&self) -> bool {
        matches!(self, Access::Owner { .. })
    }
}

struct Resolved {
    grant: ShareGrant,
    pet: Pet,
    settings: ShareSettings,
}

async fn resolve(state: &AppState, access: &Access) -> Result<Resolved, ShareError> {
    let found = match access {
        Access::Token(token) => {
            if token.len() > 128 || !token.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Err(not_found());
            }
            db::resolve_share(&state.db, token).await?
        }
        Access::Owner {
            household_id,
            share_id,
        } => db::resolve_share_by_id(&state.db, *household_id, *share_id).await?,
    };
    let (grant, pet) = found.ok_or_else(not_found)?;
    let settings = share_data::share_settings(&state.db, grant.household_id, grant.id)
        .await?
        .ok_or_else(not_found)?;
    Ok(Resolved {
        grant,
        pet,
        settings,
    })
}

#[derive(Deserialize, Default)]
pub struct ShareQuery {
    lang: Option<String>,
    range: Option<String>,
    from: Option<String>,
    to: Option<String>,
    marker: Option<String>,
    pin: Option<String>,
    tl: Option<String>,
    tlp: Option<String>,
}

impl ShareQuery {
    fn raw(&self) -> RawQuery {
        RawQuery {
            range: self.range.clone(),
            from: self.from.clone(),
            to: self.to.clone(),
            marker: self.marker.clone(),
            pin: self.pin.clone(),
            tl: self.tl.clone(),
            tlp: self.tlp.clone(),
        }
    }
}

fn cookie_lang(headers: &HeaderMap) -> Option<Lang> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|p| p.trim().split_once('='))
        .find_map(|(k, v)| (k == LANG_COOKIE).then(|| Lang::parse(v)).flatten())
}

/// Explicit `?lang=` wins, then the viewer's remembered choice, then the
/// owner's default for this link.
fn choose_lang(query: &ShareQuery, headers: &HeaderMap, settings: &ShareSettings) -> (Lang, bool) {
    if let Some(lang) = query.lang.as_deref().and_then(Lang::parse) {
        return (lang, true);
    }
    (
        cookie_lang(headers).unwrap_or_else(|| settings.default_lang()),
        false,
    )
}

fn page_headers(response: &mut Response, lang: Lang, set_cookie: Option<(Lang, bool)>) {
    let headers = response.headers_mut();
    headers.insert(
        "content-security-policy",
        HeaderValue::from_static(SHARE_CSP),
    );
    headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow, noarchive"),
    );
    headers.insert(
        header::CONTENT_LANGUAGE,
        HeaderValue::from_static(lang.code()),
    );
    if let Some((lang, secure)) = set_cookie {
        let value = format!(
            "{LANG_COOKIE}={}; Path=/share; Max-Age=31536000; SameSite=Lax{}",
            lang.code(),
            if secure { "; Secure" } else { "" }
        );
        if let Ok(v) = HeaderValue::from_str(&value) {
            headers.insert(header::SET_COOKIE, v);
        }
    }
}

struct Loaded {
    dashboard: Dashboard,
    records: Vec<ShareTimelineItem>,
    records_total: usize,
    view: ViewState,
}

async fn load(
    state: &AppState,
    r: &Resolved,
    lang: Lang,
    query: &ShareQuery,
    base: &str,
) -> Result<Loaded, ShareError> {
    let hh = r.grant.household_id;
    let pet_id = r.pet.id;
    let today = Utc::now().date_naive();
    let entries = db::list_timeline(&state.db, hh, pet_id, None, 3000).await?;
    let weights = db::list_weights_all(&state.db, hh, pet_id).await?;
    let labs = db::list_lab_reports_unbounded(&state.db, hh, pet_id).await?;
    let prescriptions = db::list_prescriptions(&state.db, hh, pet_id, 500).await?;
    let adherence = db::list_adherence(&state.db, hh, pet_id, 5000).await?;
    let vitals = share_data::list_vital_signs(&state.db, hh, pet_id).await?;
    let mut cases = Vec::new();
    for c in crate::clinical_cases::list(&state.db, hh, pet_id).await? {
        if let Some(detail) = crate::clinical_cases::get(&state.db, hh, c.id).await?
            && detail.investigation.pet_id == pet_id
        {
            cases.push(detail);
        }
    }
    let photos = if r.settings.share_photos {
        db::list_pet_photos(&state.db, hh, pet_id).await?
    } else {
        Vec::new()
    };

    let earliest = entries
        .iter()
        .map(|e| e.sort_key().0.date_naive())
        .chain(weights.iter().map(|w| w.measured_at.date_naive()))
        .chain(
            labs.iter()
                .filter_map(|l| l.test_date.as_deref().and_then(vet_share::parse_test_date)),
        )
        .chain(
            prescriptions
                .iter()
                .filter_map(|p| p.started_on.as_deref().and_then(vet_share::parse_test_date)),
        )
        .chain(vitals.iter().filter_map(|v| v.date()))
        .filter(|d| *d <= today)
        .min();
    let view = ViewState::resolve(&query.raw(), today, earliest);

    // Records needed for the overview (last 90 days) and the selected window.
    let floor = view.start.min(today - Duration::days(90));
    let entries: Vec<TimelineEntry> = entries
        .into_iter()
        .filter(|e| {
            let d = e.sort_key().0.date_naive();
            d >= floor && d <= today + Duration::days(1)
        })
        .collect();

    // Nutrition summaries are bounded to 365 days of the selected window.
    let n_since = view.start.max(view.end - Duration::days(364));
    let nutrition =
        crate::nutrition::load_trend_report(&state.db, hh, pet_id, n_since, view.end).await?;
    let tx =
        share_data::load_translations(&state.db, hh, pet_id, lang, r.settings.notes_lang()).await?;
    let tr = Tr::new(lang);

    let dashboard = vet_dashboard::build(&vet_dashboard::Inputs {
        tr,
        today,
        pet: &r.pet,
        settings: &r.settings,
        share_id: r.grant.id,
        tx: &tx,
        entries: &entries,
        weights: &weights,
        labs: &labs,
        prescriptions: &prescriptions,
        adherence: &adherence,
        cases: &cases,
        vitals: &vitals,
        nutrition: &nutrition,
        nutrition_capped: n_since > view.start,
        photos: &photos,
        view: &view,
        base,
    });

    let in_range: Vec<TimelineEntry> = entries
        .into_iter()
        .filter(|e| {
            let d = e.sort_key().0.date_naive();
            d >= view.start && d <= view.end
        })
        .collect();
    let range_vitals: Vec<_> = vitals
        .into_iter()
        .filter(|v| v.date().is_some_and(|d| d >= view.start && d <= view.end))
        .collect();
    let mut records: Vec<ShareTimelineItem> =
        vet_share::build_timeline(lang, &tx, &in_range, &cases, &range_vitals)
            .into_iter()
            .filter(|item| {
                let d = item.date.date_naive();
                d >= view.start
                    && d <= view.end
                    && (view.filter == "all" || item.group == view.filter)
            })
            .collect();
    let records_total = records.len();
    let skip = (view.page - 1) * PAGE_SIZE;
    records = records.into_iter().skip(skip).take(PAGE_SIZE).collect();
    Ok(Loaded {
        dashboard,
        records,
        records_total,
        view,
    })
}

#[derive(Template)]
#[template(path = "shared_pet.html")]
struct DashboardPage {
    t: Tr,
    d: Dashboard,
    grant_label: String,
    expires: String,
    viewed: String,
    base: String,
    preview: bool,
    lang_en: String,
    lang_es: String,
    brief_href: String,
    csv_href: String,
    view_marker: String,
    view_pins: String,
    records: Vec<ShareTimelineItem>,
    record_filters: Vec<Link>,
    records_summary: String,
    newer_href: Option<String>,
    older_href: Option<String>,
    has_vitals_or_symptoms: bool,
}

async fn render_dashboard(
    state: &AppState,
    access: Access,
    query: ShareQuery,
    headers: &HeaderMap,
) -> Result<Response, ShareError> {
    let r = resolve(state, &access).await?;
    let (lang, explicit) = choose_lang(&query, headers, &r.settings);
    let base = access.base();
    let loaded = load(state, &r, lang, &query, &base).await?;
    let view = &loaded.view;
    let tr = Tr::new(lang);
    let pages = loaded.records_total.div_ceil(PAGE_SIZE).max(1);
    let first = if loaded.records_total == 0 {
        0
    } else {
        (view.page - 1) * PAGE_SIZE + 1
    };
    let last = (view.page * PAGE_SIZE).min(loaded.records_total);
    let page = DashboardPage {
        t: tr,
        grant_label: r.grant.label.clone(),
        expires: crate::i18n::date(lang, r.grant.expires_at.date_naive()),
        viewed: crate::i18n::date(lang, Utc::now().date_naive()),
        preview: access.is_preview(),
        lang_en: view.href(&base, Lang::En, &[], ""),
        lang_es: view.href(&base, Lang::Es, &[], ""),
        brief_href: format!("{base}/brief?lang={}", lang.code()),
        csv_href: format!("{base}/measurements.csv"),
        view_marker: view.marker.clone().unwrap_or_default(),
        view_pins: view.pins.join(","),
        record_filters: FILTERS
            .iter()
            .map(|(k, label)| Link {
                label: t(lang, label).into(),
                href: view.href(
                    &base,
                    lang,
                    &[
                        ("tl", (*k != "all").then(|| (*k).to_owned())),
                        ("tlp", None),
                    ],
                    "record",
                ),
                active: view.filter == *k,
                ..Default::default()
            })
            .collect(),
        records_summary: format!(
            "{first}–{last} {} {} · {} {} {}",
            t(lang, "page_of"),
            loaded.records_total,
            view.page,
            t(lang, "page_of"),
            pages
        ),
        newer_href: (view.page > 1).then(|| {
            view.href(
                &base,
                lang,
                &[("tlp", (view.page > 2).then(|| (view.page - 1).to_string()))],
                "record",
            )
        }),
        older_href: (view.page < pages).then(|| {
            view.href(
                &base,
                lang,
                &[("tlp", Some((view.page + 1).to_string()))],
                "record",
            )
        }),
        has_vitals_or_symptoms: !loaded.dashboard.trends.vitals.is_empty()
            || !loaded.dashboard.trends.symptom_rows.is_empty(),
        records: loaded.records,
        d: loaded.dashboard,
        base,
    };
    let mut response = Html(page.render()?).into_response();
    let cookie = (explicit && !access.is_preview()).then_some((lang, state.config.production));
    page_headers(&mut response, lang, cookie);
    Ok(response)
}

pub async fn dashboard(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<ShareQuery>,
    headers: HeaderMap,
) -> Result<Response, ShareError> {
    render_dashboard(&state, Access::Token(token), query, &headers).await
}

pub async fn owner_preview(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(share_id): Path<i64>,
    Query(query): Query<ShareQuery>,
    headers: HeaderMap,
) -> Result<Response, ShareError> {
    render_dashboard(
        &state,
        Access::Owner {
            household_id: user.household_id,
            share_id,
        },
        query,
        &headers,
    )
    .await
}

// ---------------------------------------------------------------------------
// Consultation brief (print / save as PDF)
// ---------------------------------------------------------------------------

struct BriefPageData {
    t: Tr,
    d: Dashboard,
}

#[derive(Template)]
#[template(path = "shared_brief.html")]
struct BriefPage {
    pages: Vec<BriefPageData>,
    t: Tr,
    pet_name: String,
    back_href: String,
    generated: String,
    expires: String,
    grant_label: String,
}

async fn render_brief(
    state: &AppState,
    access: Access,
    query: ShareQuery,
    headers: &HeaderMap,
) -> Result<Response, ShareError> {
    let r = resolve(state, &access).await?;
    let base = access.base();
    // "both" (default) prints a Spanish page followed by an equivalent English page.
    let langs: Vec<Lang> = match query.lang.as_deref() {
        Some("en") => vec![Lang::En],
        Some("es") => vec![Lang::Es],
        _ => vec![Lang::Es, Lang::En],
    };
    let ui_lang = choose_lang(
        &ShareQuery {
            lang: None,
            ..Default::default()
        },
        headers,
        &r.settings,
    )
    .0;
    // The brief summarises the last 90 days regardless of dashboard filters.
    let brief_query = ShareQuery {
        range: Some("90d".into()),
        ..Default::default()
    };
    let mut pages = Vec::new();
    for lang in langs {
        let loaded = load(state, &r, lang, &brief_query, &base).await?;
        pages.push(BriefPageData {
            t: Tr::new(lang),
            d: loaded.dashboard,
        });
    }
    let page = BriefPage {
        t: Tr::new(ui_lang),
        pet_name: r.pet.name.clone(),
        back_href: format!("{base}?lang={}", ui_lang.code()),
        generated: Utc::now().format("%Y-%m-%d %H:%M UTC").to_string(),
        expires: r.grant.expires_at.format("%Y-%m-%d").to_string(),
        grant_label: r.grant.label.clone(),
        pages,
    };
    let mut response = Html(page.render()?).into_response();
    page_headers(&mut response, ui_lang, None);
    Ok(response)
}

pub async fn brief(
    State(state): State<AppState>,
    Path(token): Path<String>,
    Query(query): Query<ShareQuery>,
    headers: HeaderMap,
) -> Result<Response, ShareError> {
    render_brief(&state, Access::Token(token), query, &headers).await
}

pub async fn owner_brief(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(share_id): Path<i64>,
    Query(query): Query<ShareQuery>,
    headers: HeaderMap,
) -> Result<Response, ShareError> {
    render_brief(
        &state,
        Access::Owner {
            household_id: user.household_id,
            share_id,
        },
        query,
        &headers,
    )
    .await
}

// ---------------------------------------------------------------------------
// CSV export of shared measurements
// ---------------------------------------------------------------------------

/// Neutralise spreadsheet formula injection. Plain numbers (including
/// negative ones) are left as numbers.
pub fn csv_cell(value: &str) -> String {
    let trimmed = value.trim_start();
    let numeric = trimmed.parse::<f64>().is_ok();
    let risky = !numeric
        && trimmed
            .chars()
            .next()
            .is_some_and(|c| matches!(c, '=' | '+' | '-' | '@' | '\t' | '\r' | '|' | '%'));
    let value = if risky {
        format!("'{value}")
    } else {
        value.to_owned()
    };
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value
    }
}

async fn render_csv(state: &AppState, access: Access) -> Result<Response, ShareError> {
    let r = resolve(state, &access).await?;
    let hh = r.grant.household_id;
    let labs = db::list_lab_reports_unbounded(&state.db, hh, r.pet.id).await?;
    let weights = db::list_weights_all(&state.db, hh, r.pet.id).await?;
    let vitals = share_data::list_vital_signs(&state.db, hh, r.pet.id).await?;
    let mut out = String::from(
        "record_type,date,printed_name,printed_value,printed_unit,printed_reference_interval,lab_flag,comparable_analyte,comparable_value,comparable_unit,record_id\n",
    );
    let mut row = |cells: &[&str]| {
        out.push_str(
            &cells
                .iter()
                .map(|c| csv_cell(c))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');
    };
    for report in &labs {
        for result in &report.results {
            let s = crate::analytes::standardize(
                &result.test_name,
                result.unit.as_deref(),
                result.value_numeric,
            );
            let value = s
                .value
                .filter(|_| s.recognized)
                .map(|v| v.to_string())
                .unwrap_or_default();
            row(&[
                "lab",
                report.test_date.as_deref().unwrap_or("unknown"),
                &result.test_name,
                &result.value_text,
                result.unit.as_deref().unwrap_or(""),
                result.reference_range.as_deref().unwrap_or(""),
                result.flag.as_deref().unwrap_or(""),
                if s.recognized { &s.label } else { "" },
                &value,
                if s.recognized {
                    s.unit.as_deref().unwrap_or("")
                } else {
                    ""
                },
                &format!("lab-{}", report.id),
            ]);
        }
    }
    for w in weights.iter().rev() {
        row(&[
            "weight",
            &w.measured_at.date_naive().to_string(),
            "Body weight",
            &w.weight_kg.to_string(),
            "kg",
            "",
            "",
            "",
            "",
            "",
            &format!("weight-{}", w.id),
        ]);
    }
    for v in &vitals {
        let printed = match v.diastolic {
            Some(d) => format!("{}/{}", v.value, d),
            None => v.value.to_string(),
        };
        row(&[
            &v.kind,
            &v.measured_on,
            &v.kind,
            &printed,
            &v.unit,
            "",
            "",
            "",
            "",
            "",
            &format!("vital-{}", v.id),
        ]);
    }
    let mut response = out.into_response();
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/csv; charset=utf-8"),
    );
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment; filename=\"shared-measurements.csv\""),
    );
    h.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow, noarchive"),
    );
    Ok(response)
}

pub async fn csv(
    State(state): State<AppState>,
    Path(token): Path<String>,
) -> Result<Response, ShareError> {
    render_csv(&state, Access::Token(token)).await
}

pub async fn owner_csv(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(share_id): Path<i64>,
) -> Result<Response, ShareError> {
    render_csv(
        &state,
        Access::Owner {
            household_id: user.household_id,
            share_id,
        },
    )
    .await
}

// ---------------------------------------------------------------------------
// Scoped source documents
// ---------------------------------------------------------------------------

async fn serve_lab_original(
    state: &AppState,
    access: Access,
    report_id: i64,
) -> Result<Response, ShareError> {
    let r = resolve(state, &access).await?;
    if !r.settings.share_lab_originals {
        return Err(not_found());
    }
    // The report must belong to the shared pet in the shared household.
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT original_file FROM lab_reports WHERE household_id=? AND pet_id=? AND id=? AND original_file IS NOT NULL",
            [r.grant.household_id.into(), r.pet.id.into(), report_id.into()],
        ))
        .await?
        .ok_or_else(not_found)?;
    let relative: String = row.try_get("", "original_file")?;
    let bytes = state
        .files
        .get(&crate::storage::FileKey::Report {
            household_id: r.grant.household_id,
            relative: &relative,
        })
        .await
        .map_err(|_| not_found())?
        .ok_or_else(not_found)?;
    let mime =
        crate::ocr::mime_for_extension(std::path::Path::new(&relative)).ok_or_else(not_found)?;
    let ext = match mime {
        "application/pdf" => "pdf",
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/avif" => "avif",
        _ => return Err(not_found()),
    };
    let bytes = if mime.starts_with("image/") && mime != "image/avif" {
        share_data::strip_image_metadata(mime, &bytes).ok_or_else(not_found)?
    } else {
        bytes
    };
    file_response(bytes, mime, &format!("lab-report-{report_id}.{ext}"))
}

fn file_response(
    bytes: Vec<u8>,
    mime: &'static str,
    filename: &str,
) -> Result<Response, ShareError> {
    let mut response = bytes.into_response();
    let h = response.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    h.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_str(&format!("inline; filename=\"{filename}\""))
            .map_err(|_| not_found())?,
    );
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow, noarchive"),
    );
    // Range requests are deliberately not supported: every response is a
    // full, freshly authorised read.
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    Ok(response)
}

async fn serve_photo(
    state: &AppState,
    access: Access,
    photo_id: i64,
) -> Result<Response, ShareError> {
    let r = resolve(state, &access).await?;
    if !r.settings.share_photos {
        return Err(not_found());
    }
    let photo = db::get_pet_photo(&state.db, r.grant.household_id, photo_id)
        .await?
        .filter(|p| p.pet_id == r.pet.id)
        .ok_or_else(not_found)?;
    let bytes = crate::photos::load_photo(&state.files, &photo)
        .await
        .map_err(|_| not_found())?;
    let mime: &'static str = match photo.mime_type.as_str() {
        "image/jpeg" => "image/jpeg",
        "image/png" => "image/png",
        "image/webp" => "image/webp",
        _ => return Err(not_found()),
    };
    // Location and device metadata never leave the household.
    let stripped = share_data::strip_image_metadata(mime, &bytes).ok_or_else(not_found)?;
    let ext = mime.trim_start_matches("image/").replace("jpeg", "jpg");
    file_response(stripped, mime, &format!("photo-{photo_id}.{ext}"))
}

pub async fn lab_original(
    State(state): State<AppState>,
    Path((token, id)): Path<(String, i64)>,
) -> Result<Response, ShareError> {
    serve_lab_original(&state, Access::Token(token), id).await
}
pub async fn photo(
    State(state): State<AppState>,
    Path((token, id)): Path<(String, i64)>,
) -> Result<Response, ShareError> {
    serve_photo(&state, Access::Token(token), id).await
}
pub async fn owner_lab_original(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path((share_id, id)): Path<(i64, i64)>,
) -> Result<Response, ShareError> {
    serve_lab_original(
        &state,
        Access::Owner {
            household_id: user.household_id,
            share_id,
        },
        id,
    )
    .await
}
pub async fn owner_photo(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path((share_id, id)): Path<(i64, i64)>,
) -> Result<Response, ShareError> {
    serve_photo(
        &state,
        Access::Owner {
            household_id: user.household_id,
            share_id,
        },
        id,
    )
    .await
}

// ---------------------------------------------------------------------------
// Owner settings and manual translations
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "share_settings.html")]
struct SettingsPage {
    share_id: i64,
    label: String,
    pet_name: String,
    expires: String,
    s: ShareSettings,
    questions_text: String,
    saved: bool,
    error: Option<String>,
    lab_originals: usize,
    photos: usize,
}

#[derive(Deserialize)]
pub struct SettingsForm {
    default_lang: String,
    notes_lang: Option<String>,
    consultation_reason: Option<String>,
    owner_questions: Option<String>,
    consultation_on: Option<String>,
    previous_consultation_on: Option<String>,
    share_lab_originals: Option<String>,
    share_photos: Option<String>,
}

impl SettingsForm {
    pub fn into_input(self) -> ShareSettingsInput {
        ShareSettingsInput {
            default_lang: self.default_lang,
            notes_lang: self.notes_lang.unwrap_or_default(),
            consultation_reason: self.consultation_reason,
            owner_questions: self
                .owner_questions
                .unwrap_or_default()
                .lines()
                .map(ToOwned::to_owned)
                .collect(),
            consultation_on: self.consultation_on,
            previous_consultation_on: self.previous_consultation_on,
            share_lab_originals: self.share_lab_originals.is_some(),
            share_photos: self.share_photos.is_some(),
        }
    }
}

async fn settings_page(
    state: &AppState,
    user: &UserAccount,
    share_id: i64,
    saved: bool,
    error: Option<String>,
) -> Result<Response, ShareError> {
    let r = resolve(
        state,
        &Access::Owner {
            household_id: user.household_id,
            share_id,
        },
    )
    .await?;
    let lab_originals = db::list_lab_reports_unbounded(&state.db, user.household_id, r.pet.id)
        .await?
        .iter()
        .filter(|l| l.has_original)
        .count();
    let photos = db::list_pet_photos(&state.db, user.household_id, r.pet.id)
        .await?
        .len();
    let page = SettingsPage {
        share_id,
        label: r.grant.label,
        pet_name: r.pet.name,
        expires: r.grant.expires_at.format("%Y-%m-%d").to_string(),
        questions_text: r.settings.owner_questions.join("\n"),
        s: r.settings,
        saved,
        error,
        lab_originals,
        photos,
    };
    let status = if page.error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    Ok((status, Html(page.render()?)).into_response())
}

pub async fn settings_post(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Path(share_id): Path<i64>,
    Form(form): Form<SettingsForm>,
) -> Result<Response, ShareError> {
    if !crate::web::form_origin_ok(&state, &headers) {
        return Err(ShareError(StatusCode::FORBIDDEN));
    }
    match form.into_input().validate(Utc::now().date_naive()) {
        Ok(input) => {
            if !share_data::update_share_settings(
                &state.db,
                user.household_id,
                &user.audit_actor(),
                share_id,
                &input,
            )
            .await?
            {
                return Err(not_found());
            }
            Ok(Redirect::to(&format!("/shares/{share_id}/settings?saved=1")).into_response())
        }
        Err(error) => settings_page(&state, &user, share_id, false, Some(error.to_string())).await,
    }
}

#[derive(Deserialize)]
pub struct SavedQuery {
    saved: Option<String>,
    lang: Option<String>,
}

pub async fn settings_get_saved(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(share_id): Path<i64>,
    Query(q): Query<SavedQuery>,
) -> Result<Response, ShareError> {
    settings_page(&state, &user, share_id, q.saved.is_some(), None).await
}

#[derive(Template)]
#[template(path = "share_translations.html")]
struct TranslationsPage {
    share_id: i64,
    pet_name: String,
    lang: String,
    items: Vec<share_data::TranslatableText>,
    saved: bool,
}

pub async fn translations_get(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    Path(share_id): Path<i64>,
    Query(q): Query<SavedQuery>,
) -> Result<Response, ShareError> {
    let r = resolve(
        &state,
        &Access::Owner {
            household_id: user.household_id,
            share_id,
        },
    )
    .await?;
    let lang = q.lang.as_deref().and_then(Lang::parse).unwrap_or(Lang::Es);
    let items = share_data::list_translatable(&state.db, user.household_id, r.pet.id, lang).await?;
    let page = TranslationsPage {
        share_id,
        pet_name: r.pet.name,
        lang: lang.code().into(),
        items,
        saved: q.saved.is_some(),
    };
    Ok(Html(page.render()?).into_response())
}

pub async fn translations_post(
    State(state): State<AppState>,
    Extension(user): Extension<UserAccount>,
    headers: HeaderMap,
    Path(share_id): Path<i64>,
    Form(form): Form<Vec<(String, String)>>,
) -> Result<Response, ShareError> {
    if !crate::web::form_origin_ok(&state, &headers) {
        return Err(ShareError(StatusCode::FORBIDDEN));
    }
    let r = resolve(
        &state,
        &Access::Owner {
            household_id: user.household_id,
            share_id,
        },
    )
    .await?;
    let lang = form
        .iter()
        .find(|(k, _)| k == "lang")
        .and_then(|(_, v)| Lang::parse(v))
        .ok_or_else(|| ShareError(StatusCode::UNPROCESSABLE_ENTITY))?;
    // Fields are named tr|kind|id|field|hash; empty values are skipped.
    let mut items = Vec::new();
    for (key, value) in &form {
        let Some(rest) = key.strip_prefix("tr|") else {
            continue;
        };
        let parts: Vec<&str> = rest.split('|').collect();
        if parts.len() != 4 || value.trim().is_empty() {
            continue;
        }
        let Ok(id) = parts[1].parse::<i64>() else {
            continue;
        };
        items.push(share_data::TranslationInput {
            source_kind: parts[0].into(),
            source_id: id,
            field: parts[2].into(),
            source_hash: parts[3].into(),
            translated_text: value.clone(),
        });
    }
    if items.len() > 500 {
        return Err(ShareError(StatusCode::UNPROCESSABLE_ENTITY));
    }
    share_data::save_translations(
        &state.db,
        user.household_id,
        r.pet.id,
        &user.audit_actor(),
        lang,
        "owner_typed",
        items,
    )
    .await?;
    Ok(Redirect::to(&format!(
        "/shares/{share_id}/translations?lang={}&saved=1",
        lang.code()
    ))
    .into_response())
}

// ---------------------------------------------------------------------------
// Static assets for the share page (self-hosted; no third-party scripts)
// ---------------------------------------------------------------------------

pub async fn share_js() -> impl IntoResponse {
    (
        [(
            header::CONTENT_TYPE,
            "application/javascript; charset=utf-8",
        )],
        include_str!("../static/share.js"),
    )
}

pub async fn share_css() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("../static/share.css"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_cells_neutralise_formulas_but_keep_numbers() {
        assert_eq!(csv_cell("=HYPERLINK(\"x\")"), "\"'=HYPERLINK(\"\"x\"\")\"");
        assert_eq!(csv_cell("+cmd"), "'+cmd");
        assert_eq!(csv_cell("@SUM(A1)"), "'@SUM(A1)");
        assert_eq!(csv_cell("-1.5"), "-1.5");
        assert_eq!(csv_cell("<0.5"), "<0.5");
        assert_eq!(csv_cell("a,b"), "\"a,b\"");
    }
}
