//! Web tests for the veterinary share dashboard using a synthetic chronic,
//! multi-condition patient. No real records, tokens or documents.
use std::sync::Arc;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use chrono::{Duration, Utc};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use tower::ServiceExt;

use crate::{
    AppState, agent, db,
    domain::{Pet, UserAccount},
    ocr::ParsedLabResult,
    share_data,
    storage::FileKey,
    web,
};

struct Fixture {
    app: Router,
    state: AppState,
    owner: UserAccount,
    cookie: String,
    pet: Pet,
    other_pet: i64,
    stranger: UserAccount,
    stranger_cookie: String,
    token: String,
    share_id: i64,
    lab_with_original: i64,
    other_pet_lab: i64,
    photo_id: i64,
    other_pet_photo: i64,
    _tmp: tempfile::TempDir,
}

fn lab(
    name: &str,
    value: &str,
    numeric: Option<f64>,
    unit: &str,
    range: &str,
    flag: Option<&str>,
) -> ParsedLabResult {
    ParsedLabResult {
        test_name: name.into(),
        value_text: value.into(),
        value_numeric: numeric,
        unit: Some(unit.into()),
        reference_range: (!range.is_empty()).then(|| range.into()),
        flag: flag.map(str::to_owned),
        parse_status: if numeric.is_some() {
            "validated".into()
        } else {
            "censored".into()
        },
    }
}

fn day(days_ago: i64) -> String {
    (Utc::now().date_naive() - Duration::days(days_ago)).to_string()
}

/// A JPEG with an EXIF APP1 segment carrying a fake GPS marker.
fn jpeg_with_exif() -> Vec<u8> {
    let mut jpeg = vec![0xff, 0xd8, 0xff, 0xe1, 0x00, 0x11];
    jpeg.extend_from_slice(b"Exif\0\0GPS-SYNTH");
    jpeg.extend_from_slice(&[0xff, 0xe0, 0x00, 0x04, 0x4a, 0x46]);
    jpeg.extend_from_slice(&[0xff, 0xda, 0x00, 0x02, 0x11, 0x22, 0xff, 0xd9]);
    jpeg
}

async fn fixture() -> Fixture {
    build_fixture("sqlite::memory:", None).await
}

async fn build_fixture(db_url: &str, root: Option<&std::path::Path>) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let config = crate::ocr::tests::test_config(root.unwrap_or(tmp.path()));
    let database = db::connect(db_url).await.unwrap();
    db::migrate(&database).await.unwrap();
    let owner = db::create_account(&database, "owner@synthetic.test", "Owner", "hash")
        .await
        .unwrap();
    let stranger = db::create_account(&database, "stranger@synthetic.test", "Stranger", "hash")
        .await
        .unwrap();
    let session = db::create_session(&database, owner.id).await.unwrap();
    let stranger_session = db::create_session(&database, stranger.id).await.unwrap();
    let actor = owner.audit_actor();
    let hh = owner.household_id;
    let pet_id = db::create_pet(
        &database,
        hh,
        &actor,
        "Synth",
        "Cat",
        Some("Domestic shorthair"),
        Some(4.2),
    )
    .await
    .unwrap();
    db::update_pet(
        &database,
        hh,
        &actor,
        pet_id,
        None,
        None,
        None,
        Some("2012-03-01"),
        Some("900000000000001"),
    )
    .await
    .unwrap();
    let pet = db::get_pet(&database, hh, pet_id).await.unwrap().unwrap();
    let other_pet = db::create_pet(&database, hh, &actor, "Other", "Dog", None, Some(20.0))
        .await
        .unwrap();

    // Irregular weights, including a long gap.
    for (ago, kg) in [(400, 4.6), (210, 4.45), (60, 4.3), (12, 4.12)] {
        db::create_weight(
            &database,
            hh,
            &actor,
            pet_id,
            kg,
            &format!("{}T09:00:00Z", day(ago)),
            None,
        )
        .await
        .unwrap();
    }
    // Two labs, different creatinine units and intervals; same-day results;
    // an undated report; a censored value; a thyroid marker.
    db::create_lab_report(
        &database,
        hh,
        &actor,
        pet_id,
        "synthetic-a.pdf",
        "h1",
        "",
        Some(&day(200)),
        &[
            lab("CREA", "1.9", Some(1.9), "mg/dL", "0.8 - 2.4", None),
            lab("T4", "4.9", Some(4.9), "µg/dL", "0.8 - 4.7", Some("high")),
        ],
    )
    .await
    .unwrap();
    let lab_with_original = db::create_lab_report(
        &database,
        hh,
        &actor,
        pet_id,
        "synthetic-b.pdf",
        "h2",
        "",
        Some(&day(20)),
        &[
            lab(
                "Creatinina",
                "194,5",
                Some(194.5),
                "µmol/L",
                "71 - 212",
                None,
            ),
            lab("SDMA", "<14", None, "µg/dL", "0 - 14", None),
            lab("T4 total", "2,1", Some(2.1), "µg/dL", "0,8 - 4,7", None),
            lab("=HYPERLINK(\"http://x\")", "1", Some(1.0), "U/L", "", None),
        ],
    )
    .await
    .unwrap();
    db::create_lab_report(
        &database,
        hh,
        &actor,
        pet_id,
        "synthetic-c.pdf",
        "h3",
        "",
        None,
        &[lab("ALT", "61", Some(61.0), "U/L", "10 - 100", None)],
    )
    .await
    .unwrap();
    let other_pet_lab = db::create_lab_report(
        &database,
        hh,
        &actor,
        other_pet,
        "other.pdf",
        "h4",
        "",
        Some(&day(5)),
        &[lab("ALT", "40", Some(40.0), "U/L", "", None)],
    )
    .await
    .unwrap();
    let files = crate::storage::FileStore::from_config(&config).unwrap();
    for (id, name) in [
        (lab_with_original, "originals/synthetic-b.pdf"),
        (other_pet_lab, "originals/other.pdf"),
    ] {
        files
            .put(
                &FileKey::Report {
                    household_id: hh,
                    relative: name,
                },
                b"%PDF-1.4 synthetic".to_vec(),
            )
            .await
            .unwrap();
        db::set_lab_report_original(&database, hh, id, name)
            .await
            .unwrap();
    }
    // Photos with EXIF for this pet and another pet.
    let mut photo_ids = Vec::new();
    for pid in [pet_id, other_pet] {
        let name = format!("synthetic-{pid}.jpg");
        files
            .put(
                &FileKey::Photo {
                    household_id: hh,
                    pet_id: pid,
                    storage_name: &name,
                },
                jpeg_with_exif(),
            )
            .await
            .unwrap();
        photo_ids.push(
            db::create_pet_photo(
                &database,
                hh,
                &actor,
                pid,
                &name,
                "private-name.jpg",
                "image/jpeg",
                &Utc::now().to_rfc3339(),
            )
            .await
            .unwrap(),
        );
    }

    // Prescriptions: one dated and active, one with unknown start, one
    // stopped with unknown dates.
    db::create_medication_prescription(
        &database,
        hh,
        &actor,
        &pet,
        "Benazepril",
        None,
        None,
        None,
        Some(2.5),
        Some("mg"),
        Some("once daily"),
        Some("oral"),
        Some("Give with food"),
        Some(&day(45)),
        "active",
        Some("Started benazepril 2.5 mg daily"),
    )
    .await
    .unwrap();
    db::create_medication_prescription(
        &database,
        hh,
        &actor,
        &pet,
        "Methimazole",
        None,
        None,
        None,
        Some(1.25),
        Some("mg"),
        Some("twice daily"),
        Some("transdermal"),
        None,
        None,
        "active",
        Some("On methimazole, not sure since when"),
    )
    .await
    .unwrap();
    db::create_medication_prescription(
        &database,
        hh,
        &actor,
        &pet,
        "Gabapentin",
        None,
        None,
        None,
        Some(50.0),
        Some("mg"),
        None,
        None,
        None,
        None,
        "stopped",
        None,
    )
    .await
    .unwrap();

    // Symptoms and a case with an unreviewed hypothesis and an undated update.
    for ago in [3, 9, 9] {
        db::create_symptom_event(
            &database,
            hh,
            &actor,
            &pet,
            "Vomited a small amount",
            Utc::now() - Duration::days(ago),
            "vomiting",
            Some(1),
            Some("small"),
            None,
            None,
            None,
            Some("reduced"),
            None,
            None,
            None,
            "owner",
        )
        .await
        .unwrap();
    }
    let case_id = crate::clinical_cases::create(
        &database,
        hh,
        pet_id,
        &actor,
        "Reduced appetite",
        "Eating less since dose change",
    )
    .await
    .unwrap();
    crate::clinical_cases::add_update(
        &database,
        hh,
        case_id,
        &actor,
        "observation",
        "Left half of breakfast",
        Some(&day(8)),
        "owner_reported",
        None,
        None,
    )
    .await
    .unwrap();
    crate::clinical_cases::add_update(
        &database,
        hh,
        case_id,
        &actor,
        "treatment",
        "Tried warming food",
        None,
        "owner_reported",
        None,
        None,
    )
    .await
    .unwrap();
    crate::clinical_cases::add_hypothesis(
        &database,
        hh,
        case_id,
        &actor,
        "Medication-related nausea?",
        Some("Timing overlap only"),
        "owner_question",
    )
    .await
    .unwrap();

    share_data::record_vital_sign(
        &database,
        hh,
        pet_id,
        &actor,
        share_data::NewVitalSign {
            kind: "resting_respiratory_rate".into(),
            value: 26.0,
            diastolic: None,
            measured_on: Utc::now().date_naive() - Duration::days(2),
            context: Some("sleeping".into()),
            source: "owner_measured".into(),
            original_wording: "26 breaths per minute asleep".into(),
        },
    )
    .await
    .unwrap();

    let share = db::create_share(&database, hh, &actor, pet_id, "Synthetic Vet Clinic", 7)
        .await
        .unwrap();
    let state = AppState {
        db: database.clone(),
        agent: Arc::new(agent::CaptureAgent::new(&config)),
        chat: Arc::new(agent::ChatAgent::new(&config)),
        mailer: Arc::new(crate::email::Mailer::Disabled),
        files: Arc::new(files),
        config: Arc::new(config),
    };
    Fixture {
        app: web::router(state.clone()),
        state,
        cookie: format!("pethealth_session={session}"),
        stranger_cookie: format!("pethealth_session={stranger_session}"),
        owner,
        pet,
        other_pet,
        stranger,
        token: share.token.unwrap(),
        share_id: share.id,
        lab_with_original,
        other_pet_lab,
        photo_id: photo_ids[0],
        other_pet_photo: photo_ids[1],
        _tmp: tmp,
    }
}

async fn get(
    app: &Router,
    path: &str,
    cookie: Option<&str>,
) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
    let mut req = Request::get(path);
    if let Some(c) = cookie {
        req = req.header(header::COOKIE, c);
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let body = to_bytes(res.into_body(), 10_000_000)
        .await
        .unwrap()
        .to_vec();
    (status, headers, body)
}

async fn html(app: &Router, path: &str, cookie: Option<&str>) -> (StatusCode, String) {
    let (s, _, b) = get(app, path, cookie).await;
    (s, String::from_utf8(b).unwrap())
}

async fn enable_documents(f: &Fixture) {
    share_data::update_share_settings(
        &f.state.db,
        f.owner.household_id,
        "test",
        f.share_id,
        &share_data::ShareSettingsInput {
            default_lang: "en".into(),
            notes_lang: "en".into(),
            share_lab_originals: true,
            share_photos: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn dashboard_is_private_self_contained_and_appointment_first() {
    let f = fixture().await;
    let (status, headers, body) = get(&f.app, &format!("/share/{}", f.token), None).await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(body).unwrap();
    let csp = headers["content-security-policy"].to_str().unwrap();
    assert!(
        csp.contains("script-src 'self'") && !csp.contains("http"),
        "{csp}"
    );
    assert!(csp.contains("connect-src 'none'"));
    assert_eq!(headers["x-robots-tag"], "noindex, nofollow, noarchive");
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(headers["referrer-policy"], "no-referrer");
    // No third-party resources or tracking.
    assert!(
        !body.contains("src=\"http") && !body.contains("href=\"http") && !body.contains("jsdelivr")
    );
    // Private identifiers and passports are never present.
    assert!(!body.contains("900000000000001"));
    assert!(!body.contains("/passports/"));
    assert!(!body.contains("private-name.jpg"));
    // Overview essentials.
    for needle in [
        "id=\"overview\"",
        "Benazepril",
        "2.5 mg",
        "once daily",
        "Reduced appetite",
        "Creatinine",
        "Vomiting",
    ] {
        assert!(body.contains(needle), "missing {needle}");
    }
    // Unknown medication dates remain unknown; nothing invents a start date.
    assert!(body.contains("start date not recorded"));
    assert!(body.contains("Start date not recorded for Methimazole"));
    // The stopped prescription with no dates is listed as undated in the
    // treatment timeline, not drawn as if its period were known.
    assert!(body.contains("Gabapentin — 50 mg (start date not recorded, end date not recorded)"));
    // Undated lab report: listed, flagged as missing date, not plotted.
    assert!(body.contains("Laboratory reports without a test date: 1"));
    // Hypotheses are labelled, not presented as diagnoses.
    assert!(body.contains("Hypothesis — not a diagnosis"));
    assert!(body.contains("unreviewed"));
    // Undated case update is explicitly marked.
    assert!(body.contains("Undated (recording order)"));
    // Vital sign and symptom frequency note.
    assert!(body.contains("Resting respiratory rate"));
    assert!(body.contains("not incidence"));
}

#[tokio::test]
async fn language_switch_defaults_cookie_and_state_preservation() {
    let f = fixture().await;
    let base = format!("/share/{}", f.token);
    let (status, headers, body) = get(
        &f.app,
        &format!("{base}?lang=es&range=6m&marker=total_t4&pin=creatinine"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let body = String::from_utf8(body).unwrap();
    assert!(body.contains("<html lang=\"es\""));
    assert!(body.contains("Medicación actual"));
    assert!(body.contains("Creatinina"));
    assert_eq!(headers["content-language"], "es");
    let cookie = headers[header::SET_COOKIE].to_str().unwrap();
    assert!(cookie.starts_with("phj_share_lang=es") && cookie.contains("Path=/share"));
    // Both language links keep range, marker and comparison state.
    assert!(body.contains(&format!(
        "{base}?lang=en&#38;range=6m&#38;marker=total_t4&#38;pin=creatinine"
    )));
    // Drug names, printed values and units are untouched in Spanish.
    assert!(
        body.contains("Benazepril") && body.contains("194,5 µmol/L") && body.contains("1.9 mg/dL")
    );
    // The remembered choice applies without ?lang.
    let (_, remembered) = html(&f.app, &base, Some("phj_share_lang=es")).await;
    assert!(remembered.contains("<html lang=\"es\""));
    // Invalid language falls back to the owner default (English).
    let (_, fallback) = html(&f.app, &format!("{base}?lang=fr"), None).await;
    assert!(fallback.contains("<html lang=\"en\""));
    // Untranslated free text is marked as original wording, not as Spanish.
    assert!(remembered.contains("Texto original"));
}

#[tokio::test]
async fn charts_respect_ranges_sparse_data_and_incompatible_units() {
    let f = fixture().await;
    let base = format!("/share/{}", f.token);
    // 30 days: only one weight point -> single-point note, no fabricated line.
    let (_, body) = html(&f.app, &format!("{base}?range=30d&marker=creatinine"), None).await;
    assert!(body.contains("Only one dated measurement"));
    // All: creatinine from two labs converted to one unit with printed values kept.
    let (_, all) = html(&f.app, &format!("{base}?range=all&marker=creatinine"), None).await;
    assert!(
        all.contains("168 µmol/L") || all.contains("168"),
        "converted comparable value shown"
    );
    assert!(all.contains("1.9 mg/dL") && all.contains("194,5 µmol/L"));
    assert!(all.contains("Reference intervals differ between results"));
    // Censored SDMA ("<14") is listed but never plotted as a number.
    let (_, sdma) = html(&f.app, &format!("{base}?range=all&marker=sdma"), None).await;
    assert!(sdma.contains("Not plotted: 1"));
    assert!(sdma.contains("No measurements in this date range."));
    assert!(sdma.contains("&#60;14 µg/dL"));
    // Custom range with an inverted window falls back safely.
    let (s, _) = html(
        &f.app,
        &format!("{base}?range=custom&from=2026-05-10&to=2026-01-01"),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    // Absurd parameters are bounded, never echoed unescaped.
    let (s, junk) = html(&f.app, &format!("{base}?marker=%3Cscript%3Ealert(9)%3C/script%3E&pin=%22%3E%3Cimg%20src=x%20onerror=alert(8)%3E"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(!junk.contains("<script>alert(9)") && !junk.contains("<img src=x"));
}

#[tokio::test]
async fn expired_and_revoked_links_deny_every_route() {
    let f = fixture().await;
    enable_documents(&f).await;
    let routes = [
        String::new(),
        "/brief".into(),
        "/measurements.csv".into(),
        format!("/labs/{}/original", f.lab_with_original),
        format!("/photos/{}", f.photo_id),
    ];
    for r in &routes {
        let (s, _, _) = get(&f.app, &format!("/share/{}{r}", f.token), None).await;
        assert_eq!(s, StatusCode::OK, "active link should serve {r}");
    }
    f.state
        .db
        .execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE share_grants SET expires_at=? WHERE id=?",
            [
                (Utc::now() - Duration::minutes(1)).to_rfc3339().into(),
                f.share_id.into(),
            ],
        ))
        .await
        .unwrap();
    for r in &routes {
        let (s, _, _) = get(&f.app, &format!("/share/{}{r}", f.token), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "expired link must deny {r}");
    }
    let (s, _, _) = get(
        &f.app,
        &format!("/shares/{}/preview", f.share_id),
        Some(&f.cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND, "preview of expired link denied");

    let second = db::create_share(
        &f.state.db,
        f.owner.household_id,
        "t",
        f.pet.id,
        "Second",
        7,
    )
    .await
    .unwrap();
    let token = second.token.unwrap();
    let (s, _, _) = get(&f.app, &format!("/share/{token}"), None).await;
    assert_eq!(s, StatusCode::OK);
    db::revoke_share(&f.state.db, f.owner.household_id, "t", second.id)
        .await
        .unwrap();
    for r in &routes {
        let (s, _, _) = get(&f.app, &format!("/share/{token}{r}"), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "revoked link must deny {r}");
    }
    // Unknown and malformed tokens look the same.
    for t in ["doesnotexist", "../../etc", "a%20b"] {
        let (s, _, _) = get(&f.app, &format!("/share/{t}"), None).await;
        assert_eq!(s, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn documents_are_opt_in_pet_scoped_and_metadata_stripped() {
    let f = fixture().await;
    let base = format!("/share/{}", f.token);
    // Off by default, even though originals exist.
    let (s, _, _) = get(
        &f.app,
        &format!("{base}/labs/{}/original", f.lab_with_original),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = get(&f.app, &format!("{base}/photos/{}", f.photo_id), None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (_, page) = html(&f.app, &base, None).await;
    assert!(!page.contains("/original\"") && !page.contains("/photos/"));
    // Lab originals are only served when the share allows it, regardless of
    // whether the page linked to them.

    enable_documents(&f).await;
    let (s, headers, bytes) = get(
        &f.app,
        &format!("{base}/labs/{}/original", f.lab_with_original),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert_eq!(headers[header::CONTENT_TYPE], "application/pdf");
    assert_eq!(headers["x-content-type-options"], "nosniff");
    assert!(bytes.starts_with(b"%PDF"));
    // Another pet's report or photo in the same household is not reachable.
    let (s, _, _) = get(
        &f.app,
        &format!("{base}/labs/{}/original", f.other_pet_lab),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = get(
        &f.app,
        &format!("{base}/photos/{}", f.other_pet_photo),
        None,
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    // Range requests still get a full, freshly authorised response.
    let res = f
        .app
        .clone()
        .oneshot(
            Request::get(format!("{base}/photos/{}", f.photo_id))
                .header(header::RANGE, "bytes=0-3")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::ACCEPT_RANGES], "none");
    let photo = to_bytes(res.into_body(), 1_000_000).await.unwrap();
    assert!(photo.starts_with(&[0xff, 0xd8]));
    assert!(
        !photo.windows(9).any(|w| w == b"GPS-SYNTH"),
        "EXIF must be stripped"
    );
    let (_, page) = html(&f.app, &base, None).await;
    assert!(page.contains(&format!("{base}/labs/{}/original", f.lab_with_original)));
    assert!(page.contains(&format!("{base}/photos/{}", f.photo_id)));
    assert!(!page.contains(&format!("/photos/{}", f.other_pet_photo)));
}

#[tokio::test]
async fn owner_preview_settings_and_translations_are_household_scoped() {
    let f = fixture().await;
    // Unauthenticated preview redirects to sign-in; another household gets 404.
    let (s, _, _) = get(&f.app, &format!("/shares/{}/preview", f.share_id), None).await;
    assert!(s.is_redirection());
    let (s, _, _) = get(
        &f.app,
        &format!("/shares/{}/preview", f.share_id),
        Some(&f.stranger_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _, _) = get(
        &f.app,
        &format!("/shares/{}/settings", f.share_id),
        Some(&f.stranger_cookie),
    )
    .await;
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, body) = html(
        &f.app,
        &format!("/shares/{}/preview", f.share_id),
        Some(&f.cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK);
    assert!(body.contains("exactly what the recipient of this link sees"));

    // Save settings through the form.
    let res = f.app.clone().oneshot(
        Request::post(format!("/shares/{}/settings", f.share_id))
            .header(header::COOKIE, &f.cookie)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(format!(
                "default_lang=es&notes_lang=en&consultation_reason=Recheck+kidney+values&owner_questions=Repeat+bloods%3F%0ADiet+change%3F&previous_consultation_on={}",
                day(30)
            )))
            .unwrap(),
    ).await.unwrap();
    assert!(res.status().is_redirection());
    let stranger_post = f
        .app
        .clone()
        .oneshot(
            Request::post(format!("/shares/{}/settings", f.share_id))
                .header(header::COOKIE, &f.stranger_cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from("default_lang=en&share_lab_originals=1"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(stranger_post.status(), StatusCode::NOT_FOUND);
    let settings = share_data::share_settings(&f.state.db, f.owner.household_id, f.share_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(settings.owner_questions.len(), 2);
    assert!(
        !settings.share_lab_originals,
        "stranger could not broaden scope"
    );

    let (_, body) = html(&f.app, &format!("/share/{}", f.token), None).await;
    assert!(body.contains("<html lang=\"es\""));
    assert!(body.contains("Recheck kidney values") && body.contains("Repeat bloods?"));
    assert!(body.contains("Cambios desde la consulta anterior"));
    assert!(body.contains("Eventos de síntomas registrados"));

    // Manual translation by the owner; stale when the source changes.
    let items = share_data::list_translatable(
        &f.state.db,
        f.owner.household_id,
        f.pet.id,
        crate::i18n::Lang::Es,
    )
    .await
    .unwrap();
    let reason = items
        .iter()
        .find(|i| i.field == "consultation_reason")
        .unwrap();
    let form = format!(
        "lang=es&{}={}",
        urlencoding::encode(&format!(
            "tr|share|{}|consultation_reason|{}",
            f.share_id, reason.source_hash
        )),
        urlencoding::encode("Revisar valores renales")
    );
    let res = f
        .app
        .clone()
        .oneshot(
            Request::post(format!("/shares/{}/translations", f.share_id))
                .header(header::COOKIE, &f.cookie)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form))
                .unwrap(),
        )
        .await
        .unwrap();
    assert!(res.status().is_redirection());
    let (_, body) = html(&f.app, &format!("/share/{}", f.token), None).await;
    assert!(body.contains("Revisar valores renales") && body.contains("Ver original"));
    share_data::update_share_settings(
        &f.state.db,
        f.owner.household_id,
        "t",
        f.share_id,
        &share_data::ShareSettingsInput {
            default_lang: "es".into(),
            notes_lang: "en".into(),
            consultation_reason: Some("Recheck kidney values and appetite".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let (_, body) = html(&f.app, &format!("/share/{}", f.token), None).await;
    assert!(!body.contains("Revisar valores renales"));
    assert!(body.contains("Traducción desactualizada"));
}

#[tokio::test]
async fn bilingual_brief_and_csv_export() {
    let f = fixture().await;
    let base = format!("/share/{}", f.token);
    let (s, brief) = html(&f.app, &format!("{base}/brief"), None).await;
    assert_eq!(s, StatusCode::OK);
    let es = brief
        .find("class=\"brief-page\" lang=\"es\"")
        .expect("Spanish page");
    let en = brief
        .find("class=\"brief-page\" lang=\"en\"")
        .expect("English page");
    assert!(es < en, "Spanish page first");
    assert!(brief.contains("Medicación actual") && brief.contains("Current medications"));
    assert!(brief.contains("Benazepril"));
    let (_, en_only) = html(&f.app, &format!("{base}/brief?lang=en"), None).await;
    assert!(!en_only.contains("lang=\"es\" aria-label"));

    let (s, headers, csv) = get(&f.app, &format!("{base}/measurements.csv"), None).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        headers[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/csv")
    );
    let csv = String::from_utf8(csv).unwrap();
    assert!(
        csv.contains("lab,")
            && csv.contains("weight,")
            && csv.contains("resting_respiratory_rate,")
    );
    assert!(
        csv.contains("\"'=HYPERLINK(\"\"http://x\"\")\""),
        "formula neutralised"
    );
    assert!(csv.contains("194,5") || csv.contains("\"194,5\""));
    assert!(!csv.contains("Other"), "other pet's data not exported");
    let _ = f.other_pet;
    let _ = &f.stranger;
}

/// Seed a synthetic demo database for manual browser testing:
/// `SEED_DIR=/tmp/x cargo test seed_synthetic_demo -- --ignored --nocapture`
/// then run the server with DATABASE_URL, BLOOD_TESTS_DIR and PET_PHOTOS_DIR
/// pointing at the paths it prints.
#[tokio::test]
#[ignore]
async fn seed_synthetic_demo() {
    let dir = std::path::PathBuf::from(std::env::var("SEED_DIR").expect("SEED_DIR"));
    std::fs::create_dir_all(&dir).unwrap();
    let url = format!("sqlite://{}/demo.sqlite?mode=rwc", dir.display());
    let f = build_fixture(&url, Some(&dir)).await;
    enable_documents(&f).await;
    share_data::update_share_settings(
        &f.state.db,
        f.owner.household_id,
        "seed",
        f.share_id,
        &share_data::ShareSettingsInput {
            default_lang: "es".into(),
            notes_lang: "en".into(),
            consultation_reason: Some(
                "Recheck kidney and thyroid values; eating less since the methimazole dose change"
                    .into(),
            ),
            owner_questions: vec![
                "Should we repeat bloods before changing the dose?".into(),
                "Is the weight loss expected?".into(),
            ],
            previous_consultation_on: Some(day(60)),
            consultation_on: Some(day(0)),
            share_lab_originals: true,
            share_photos: true,
        },
    )
    .await
    .unwrap();
    let config = crate::ocr::tests::test_config(&dir);
    println!("DATABASE_URL={url}");
    println!("BLOOD_TESTS_DIR={}", config.blood_tests_dir);
    println!("PET_PHOTOS_DIR={}", config.pet_photos_dir);
    println!("SHARE_PATH=/share/{}", f.token);
    let session = db::create_session(&f.state.db, f.owner.id).await.unwrap();
    println!("OWNER_COOKIE=pethealth_session={session}");
    println!("SHARE_ID={}", f.share_id);
}
