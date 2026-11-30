//! End-to-end MCP test: drives the real router over HTTP-shaped requests
//! with personal API tokens, exercising every listed tool (except those that
//! need external providers) and asserting protocol invariants that ChatGPT
//! enforces, such as `structuredContent` always being a JSON object.

use crate::{AppState, agent, db, web};
use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode, header},
};
use sea_orm::ConnectionTrait;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use tower::ServiceExt;

/// Tools that call paid external providers (LLM, Mistral OCR) and are not
/// exercised here. Every other listed tool must be called by this test.
const NEEDS_EXTERNAL_PROVIDER: &[&str] = &[
    "record_health_event",
    "upload_blood_test",
    "import_blood_tests",
];

struct Harness {
    app: Router,
    state: AppState,
    called: BTreeSet<String>,
    next_id: i64,
}

impl Harness {
    async fn new(root: &std::path::Path) -> Self {
        let config = crate::ocr::tests::test_config(root);
        let database = db::connect("sqlite::memory:").await.unwrap();
        db::migrate(&database).await.unwrap();
        let state = AppState {
            db: database,
            agent: Arc::new(agent::CaptureAgent::new(&config)),
            chat: Arc::new(agent::ChatAgent::new(&config)),
            mailer: Arc::new(crate::email::Mailer::Disabled),
            files: Arc::new(crate::storage::FileStore::from_config(&config).unwrap()),
            config: Arc::new(config),
        };
        Self {
            app: web::router(state.clone()),
            state,
            called: BTreeSet::new(),
            next_id: 1,
        }
    }

    async fn token(&self, email: &str) -> String {
        let user = db::create_account(&self.state.db, email, "Tester", "unused-hash")
            .await
            .unwrap();
        db::create_api_token(&self.state.db, user.id, user.household_id, "e2e")
            .await
            .unwrap()
            .1
    }

    async fn get(&self, path: &str) -> (StatusCode, String) {
        let response = self
            .app
            .clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), 5_000_000).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    async fn rpc(&mut self, token: &str, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let body = json!({"jsonrpc":"2.0","id":self.next_id,"method":method,"params":params});
        let response = self
            .app
            .clone()
            .oneshot(
                Request::post("/mcp")
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json")
                    .header(header::HOST, "app.test")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        // Unauthenticated calls are 401 by design; everything else is 200.
        let expected = if token.starts_with("phj_not") {
            StatusCode::UNAUTHORIZED
        } else {
            StatusCode::OK
        };
        assert_eq!(response.status(), expected, "{method} HTTP status");
        let bytes = to_bytes(response.into_body(), 5_000_000).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Call a tool and require success; returns `structuredContent`.
    async fn ok(&mut self, token: &str, tool: &str, args: Value) -> Value {
        let response = self.call(token, tool, args).await;
        let result = response
            .get("result")
            .unwrap_or_else(|| panic!("{tool} failed: {response}"));
        let structured = &result["structuredContent"];
        assert!(
            structured.is_object(),
            "{tool}: structuredContent must be an object, got {structured}"
        );
        assert_eq!(result["isError"], false);
        let text = result["content"][0]["text"].as_str().unwrap();
        assert_eq!(&serde_json::from_str::<Value>(text).unwrap(), structured);
        structured.clone()
    }

    /// Call a tool and require a JSON-RPC error; returns its message.
    async fn err(&mut self, token: &str, tool: &str, args: Value) -> String {
        let response = self.call(token, tool, args).await;
        response["error"]["message"]
            .as_str()
            .unwrap_or_else(|| panic!("{tool} should have failed: {response}"))
            .to_owned()
    }

    async fn call(&mut self, token: &str, tool: &str, args: Value) -> Value {
        self.called.insert(tool.to_owned());
        self.rpc(
            token,
            "tools/call",
            json!({"name": tool, "arguments": args}),
        )
        .await
    }
}

#[tokio::test]
async fn every_mcp_tool_works_end_to_end_with_household_isolation() {
    let root = tempfile::tempdir().unwrap();
    let mut h = Harness::new(root.path()).await;
    let owner = h.token("owner@example.test").await;
    let stranger = h.token("stranger@example.test").await;

    // Protocol basics.
    let init = h
        .rpc(
            &owner,
            "initialize",
            json!({"protocolVersion":"2025-06-18"}),
        )
        .await;
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    let listed = h.rpc(&owner, "tools/list", json!({})).await;
    let tools: BTreeSet<String> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            assert!(tool["inputSchema"].is_object(), "{tool}");
            tool["name"].as_str().unwrap().to_owned()
        })
        .collect();
    let bad = h.rpc("phj_not_a_token", "tools/list", json!({})).await;
    assert_eq!(bad["error"]["code"], -32001);

    // Pets.
    let pet = h
        .ok(
            &owner,
            "add_pet",
            json!({"name":"Testy","species":"Cat","weight_kg":4.1}),
        )
        .await;
    let pet_id = pet["pet_id"].as_i64().unwrap();
    let pets = h.ok(&owner, "list_pets", json!({})).await;
    assert_eq!(pets["items"][0]["name"], "Testy");
    let updated = h
        .ok(
            &owner,
            "update_pet",
            json!({"pet_id":pet_id,"breed":"Tabby","date_of_birth":"2019-04-01","microchip_number":"009123456789012"}),
        )
        .await;
    assert_eq!(updated["pet"]["breed"], "Tabby");
    assert_eq!(updated["pet"]["microchip_number"], "009123456789012");
    let pets = h.ok(&owner, "list_pets", json!({})).await;
    assert_eq!(pets["items"][0]["microchip_number"], "009123456789012");
    let invalid = h
        .err(
            &owner,
            "update_pet",
            json!({"pet_id":pet_id,"microchip_number":123456789012345_i64}),
        )
        .await;
    assert!(invalid.contains("must be a string"));
    let invalid = h
        .err(
            &owner,
            "update_pet",
            json!({"pet_id":pet_id,"microchip_number":"123XYZ"}),
        )
        .await;
    assert!(invalid.contains("9 to 20 digits"));
    let second_id = h
        .ok(&owner, "add_pet", json!({"name":"Other","species":"Cat"}))
        .await["pet_id"]
        .as_i64()
        .unwrap();
    let duplicate = h
        .err(
            &owner,
            "update_pet",
            json!({"pet_id":second_id,"microchip_number":"009123456789012"}),
        )
        .await;
    assert!(duplicate.contains("microchip number"));
    h.ok(
        &owner,
        "update_pet",
        json!({"pet_id":pet_id,"microchip_number":""}),
    )
    .await;
    let updated = h
        .ok(
            &owner,
            "update_pet",
            json!({"pet_id":pet_id,"microchip_number":"009123456789012"}),
        )
        .await;
    assert_eq!(updated["pet"]["microchip_number"], "009123456789012");
    h.err(&owner, "update_pet", json!({"pet_id":pet_id})).await;

    // Private passport scans: storage and tenant isolation.
    use base64::Engine as _;
    let encoded = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.4\n%%EOF");
    let saved = h
        .ok(
            &owner,
            "add_pet_passport",
            json!({"pet_id":pet_id,"filename":"Identity.pdf","label":"Identity","content_base64":encoded}),
        )
        .await;
    let passport_id = saved["passport_id"].as_i64().unwrap();
    let docs = h
        .ok(&owner, "list_pet_passports", json!({"pet_id":pet_id}))
        .await;
    assert_eq!(docs["items"][0]["passport_id"], passport_id);
    assert_eq!(docs["items"][0]["label"], "Identity");
    assert_eq!(docs["items"][0]["authentication_required"], true);
    assert!(
        h.err(&stranger, "list_pet_passports", json!({"pet_id":pet_id}))
            .await
            .contains("not in this household")
    );
    assert!(
        h.err(
            &stranger,
            "add_pet_passport",
            json!({"pet_id":pet_id,"content_base64":encoded})
        )
        .await
        .contains("not in this household")
    );
    assert!(h.err(&owner, "add_pet_passport", json!({"pet_id":pet_id,"content_base64":base64::engine::general_purpose::STANDARD.encode(b"bad document")})).await.contains("PDF, JPEG, PNG or WebP"));
    assert!(
        h.err(
            &owner,
            "delete_pet_passport",
            json!({"passport_id":passport_id,"confirm":false})
        )
        .await
        .contains("confirm")
    );
    assert!(
        h.err(
            &stranger,
            "delete_pet_passport",
            json!({"passport_id":passport_id,"confirm":true})
        )
        .await
        .contains("not in this household")
    );
    let removed = h
        .ok(
            &owner,
            "delete_pet_passport",
            json!({"passport_id":passport_id,"confirm":true}),
        )
        .await;
    assert_eq!(removed["deleted"], true);
    assert_eq!(
        h.ok(&owner, "list_pet_passports", json!({"pet_id":pet_id}))
            .await["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    h.ok(
        &owner,
        "add_pet_passport",
        json!({"pet_id":pet_id,"filename":"Rabies.pdf","content_base64":encoded}),
    )
    .await;

    // Isolation: another household sees nothing and cannot act.
    let theirs = h.ok(&stranger, "list_pets", json!({})).await;
    assert_eq!(theirs["items"].as_array().unwrap().len(), 0);
    h.err(&stranger, "get_pet_timeline", json!({"pet_id":pet_id}))
        .await;
    h.err(
        &stranger,
        "record_weight",
        json!({"pet_id":pet_id,"weight_kg":1.0,"measured_at":"2026-01-01"}),
    )
    .await;

    // Weights.
    let weight = h
        .ok(
            &owner,
            "record_weight",
            json!({"pet_id":pet_id,"weight_kg":4.3,"measured_at":"2026-11-01"}),
        )
        .await;
    let weights = h
        .ok(&owner, "get_weight_history", json!({"pet_id":pet_id}))
        .await;
    assert!(weights["items"].as_array().unwrap().len() >= 2);
    h.err(
        &stranger,
        "delete_weight",
        json!({"weight_id":weight["weight_id"]}),
    )
    .await;
    h.ok(
        &owner,
        "delete_weight",
        json!({"weight_id":weight["weight_id"]}),
    )
    .await;

    // Timeline events.
    h.ok(
        &owner,
        "record_observation",
        json!({"pet_id":pet_id,"message":"Testy seems a bit quiet today"}),
    )
    .await;
    let symptom = h.ok(&owner, "record_symptom_event", json!({"pet_id":pet_id,"message":"Testy vomited once after breakfast","symptom":"vomiting","minutes_ago":30})).await;
    let timeline = h
        .ok(&owner, "get_pet_timeline", json!({"pet_id":pet_id}))
        .await;
    assert!(timeline["items"].as_array().unwrap().len() >= 2);
    h.ok(
        &owner,
        "undo_health_event",
        json!({"event_id":symptom["event_id"]}),
    )
    .await;
    h.ok(&owner, "get_health_context", json!({"concept":"vomiting"}))
        .await;

    // Medication lifecycle.
    let rx = h.ok(&owner, "record_prescription", json!({"pet_id":pet_id,"name":"Semintra","concentration_value":4.0,"concentration_unit":"mg/ml","dose_value":0.35,"dose_unit":"ml","frequency":"once daily","route":"oral","message":"Testy is on Semintra 0.35 ml daily"})).await;
    let rx_id = rx["prescription_id"].as_i64().unwrap();
    let dose = h.ok(&owner, "record_medication", json!({"pet_id":pet_id,"name":"Cerenia","dose_value":1.0,"dose_unit":"tablet","status":"given","message":"Gave Cerenia"})).await;
    let adherence = h.ok(&owner, "record_medication_adherence", json!({"pet_id":pet_id,"prescription_id":rx_id,"status":"given","message":"Gave Semintra"})).await;
    h.ok(
        &owner,
        "undo_medication_entry",
        json!({"entry_type":"dose","id":dose["medication_id"]}),
    )
    .await;
    h.ok(
        &owner,
        "undo_medication_entry",
        json!({"entry_type":"adherence","id":adherence["adherence_id"]}),
    )
    .await;
    let unconfirmed = h.err(&owner, "update_prescription", json!({"pet_id":pet_id,"prescription_id":rx_id,"action":"change_dose","dose_value":0.5,"message":"Vet upped it","confirm":false})).await;
    assert!(unconfirmed.contains("confirm"));
    let change = h.ok(&owner, "update_prescription", json!({"pet_id":pet_id,"prescription_id":rx_id,"action":"change_dose","dose_value":0.5,"message":"Vet upped it to 0.5 ml","confirm":true})).await;
    assert_eq!(change["new_status"], "active");
    let plan = h
        .ok(&owner, "get_medication_plan", json!({"pet_id":pet_id}))
        .await;
    assert!(plan.to_string().contains("0.5"));
    // Owner-reported current medicines are compared read-only; no regimen
    // changes unless the owner separately approves update_prescription.
    let review = h
        .ok(
            &owner,
            "review_medication_plan",
            json!({
                "pet_id":pet_id,
                "reported_current_medicines":["Doxybactin"],
            }),
        )
        .await;
    assert_eq!(review["needs_owner_review"], true);
    assert_eq!(
        review["possible_stale_active_prescriptions"][0]["name"],
        "Semintra"
    );
    assert_eq!(
        review["reported_medicines_missing_from_active_plan"][0],
        "Doxybactin"
    );
    let stop = h
        .ok(
            &owner,
            "update_prescription",
            json!({
                "pet_id":pet_id,
                "prescription_id":change["current_prescription_id"],
                "action":"stop",
                "message":"Owner says discontinued previously, actual date unknown",
                "confirm":true
            }),
        )
        .await;
    assert_eq!(stop["new_status"], "stopped");
    let stopped_plan = h
        .ok(&owner, "get_medication_plan", json!({"pet_id":pet_id}))
        .await;
    let id = change["current_prescription_id"].as_i64().unwrap();
    let stopped = stopped_plan["prescriptions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"].as_i64() == Some(id))
        .unwrap();
    assert_eq!(stopped["status"], "stopped");
    assert!(stopped["ended_on"].is_null());
    h.ok(&owner, "get_clinical_timeline", json!({"pet_id":pet_id}))
        .await;

    // Blood tests from two labs in different units; insights must line them up.
    let unconfirmed = h.err(&owner, "record_blood_test", json!({"pet_id":pet_id,"test_date":"2026-09-01","results":[{"test_name":"CREA","value":"2.0","unit":"mg/dL"}],"confirm":false})).await;
    assert!(unconfirmed.contains("confirm"));
    let first = h.ok(&owner, "record_blood_test", json!({"pet_id":pet_id,"test_date":"2026-09-01","lab_name":"US Lab","results":[{"test_name":"CREA","value":"2.0","unit":"mg/dL","reference_range":"0.8 - 2.4"}],"confirm":true})).await;
    assert_eq!(first["original_report"]["attached"], false);
    h.ok(&owner, "record_blood_test", json!({"pet_id":pet_id,"test_date":"2026-10-01","lab_name":"EU Lab","results":[{"test_name":"Creatinina","value":"194,5","unit":"µmol/L","flag":"high"}],"confirm":true})).await;
    // A disallowed file host never blocks saving the values.
    let foreign = h.ok(&owner, "record_blood_test", json!({"pet_id":pet_id,"test_date":"2026-10-15","results":[{"test_name":"ALT","value":"80","unit":"U/L"}],"confirm":true,"report_file":{"download_url":"https://example.com/report.png","file_id":"file_1"}})).await;
    assert_eq!(foreign["original_report"]["attached"], false);
    assert!(
        foreign["original_report"]["reason"]
            .as_str()
            .unwrap()
            .contains("not allowed")
    );
    let attach = h.err(&owner, "attach_blood_test_original", json!({"report_id":foreign["report_id"],"report_file":{"download_url":"https://evil.blob.core.windows.net/x.pdf"}})).await;
    assert!(attach.contains("not allowed"), "{attach}");
    h.err(&stranger, "attach_blood_test_original", json!({"report_id":foreign["report_id"],"report_file":{"download_url":"https://files.oaiusercontent.com/x.pdf"}})).await;
    let again = h.ok(&owner, "record_blood_test", json!({"pet_id":pet_id,"test_date":"2026-10-15","results":[{"test_name":"ALT/GPT","value":"81","unit":"UI/l"}],"confirm":true})).await;
    assert_eq!(
        again["other_reports_same_date"],
        json!([foreign["report_id"]])
    );
    let history = h
        .ok(&owner, "get_blood_test_history", json!({"pet_id":pet_id}))
        .await;
    assert!(history.to_string().contains("\"analyte\":\"creatinine\""));
    let insights = h
        .ok(&owner, "get_health_insights", json!({"pet_id":pet_id}))
        .await;
    assert!(
        insights
            .to_string()
            .contains("Creatinine changed from 176.8 to 194.5"),
        "{insights}"
    );
    h.err(
        &stranger,
        "delete_blood_test",
        json!({"report_id":first["report_id"]}),
    )
    .await;
    h.ok(
        &owner,
        "delete_blood_test",
        json!({"report_id":first["report_id"]}),
    )
    .await;

    // Vet sharing: link works, then stops working once revoked.
    h.err(
        &owner,
        "create_vet_share",
        json!({"pet_id":pet_id,"label":"Dr Who","confirm":false}),
    )
    .await;
    let share = h
        .ok(
            &owner,
            "create_vet_share",
            json!({"pet_id":pet_id,"label":"Dr Who, TARDIS Vets","days":7,"confirm":true}),
        )
        .await;
    let url = share["url"].as_str().unwrap();
    assert!(url.starts_with("http://app.test/share/"), "{url}");
    let path = url.trim_start_matches("http://app.test");
    let (share_status, share_body) = h.get(path).await;
    assert_eq!(share_status, StatusCode::OK);
    assert!(share_body.contains("id=\"record\""));
    assert!(share_body.contains("id=\"trends\""));
    assert!(share_body.contains("id=\"sync\""));
    assert!(share_body.contains("class=\"rec "));
    assert!(
        share_body.contains("<svg class=\"chart"),
        "blood markers should render an SVG chart"
    );
    assert!(
        share_body.contains("Creatinine"),
        "lab analyte aliases should be unified"
    );
    assert!(share_body.contains("Prescription history"));
    vet_share_preparation_scenario(
        &mut h,
        &owner,
        &stranger,
        pet_id,
        share["share_id"].as_i64().unwrap(),
        path,
    )
    .await;
    assert!(
        !share_body.contains("009123456789012"),
        "private microchip must not be exposed"
    );
    assert!(
        !share_body.contains("href=\"/passports/"),
        "passports must not be shared"
    );
    let listed_shares = h.ok(&owner, "list_vet_shares", json!({})).await;
    assert_eq!(listed_shares["shares"][0]["status"], "active");
    assert!(
        !listed_shares
            .to_string()
            .contains(path.trim_start_matches("/share/"))
    );
    h.err(
        &stranger,
        "revoke_vet_share",
        json!({"share_id":share["share_id"]}),
    )
    .await;
    h.ok(
        &owner,
        "revoke_vet_share",
        json!({"share_id":share["share_id"]}),
    )
    .await;
    assert_ne!(h.get(path).await.0, StatusCode::OK);

    // An owner can investigate unresolved symptoms without the assistant diagnosing.
    let case_opened = h
        .ok(
            &owner,
            "open_clinical_case",
            json!({
                "pet_id":pet_id,"title":"Persistent upper respiratory signs",
                "presenting_concern":"Intermittent noisy breathing reported by owner"
            }),
        )
        .await;
    let case_id = case_opened["case_id"].as_i64().unwrap();
    let cases = h
        .ok(&owner, "list_clinical_cases", json!({"pet_id":pet_id}))
        .await;
    assert_eq!(cases["investigations"][0]["id"], case_id);
    h.err(&stranger, "get_clinical_case", json!({"case_id":case_id}))
        .await;
    let observation = h
        .ok(
            &owner,
            "add_clinical_case_update",
            json!({
                "case_id":case_id,"kind":"observation","original_wording":"Occasional wheezing",
                "source":"owner_reported"
            }),
        )
        .await;
    assert!(observation["case_update_id"].as_i64().unwrap() > 0);
    for (date, wording) in [
        ("2020-06-01", "Later observation"),
        ("2019-01-01", "Earlier observation"),
    ] {
        h.ok(
            &owner,
            "add_clinical_case_update",
            json!({
                "case_id":case_id,"kind":"observation","original_wording":wording,
                "observed_on":date,"source":"owner_reported"
            }),
        )
        .await;
    }
    let hypothesis=h.ok(&owner,"add_clinical_hypothesis",json!({
        "case_id":case_id,"label":"Could a medication contribute?","reported_by":"owner_question"
    })).await;
    let hypothesis_id = hypothesis["hypothesis_id"].as_i64().unwrap();
    let refused = h
        .err(
            &owner,
            "review_clinical_hypothesis",
            json!({
                "case_id":case_id,"hypothesis_id":hypothesis_id,"status":"vet_supported",
                "rationale":"No vet assessment","reported_by":"owner_question","confirm":true
            }),
        )
        .await;
    assert!(refused.contains("veterinary assessment"));
    h.ok(
        &owner,
        "review_clinical_hypothesis",
        json!({
            "case_id":case_id,"hypothesis_id":hypothesis_id,"status":"under_review",
            "rationale":"Ask the vet","reported_by":"owner_question","confirm":true
        }),
    )
    .await;
    let detail = h
        .ok(&owner, "get_clinical_case", json!({"case_id":case_id}))
        .await;
    assert_eq!(
        detail["updates"][0]["original_wording"],
        "Earlier observation"
    );
    assert_eq!(
        detail["updates"][1]["original_wording"],
        "Later observation"
    );
    assert_eq!(
        detail["updates"][2]["original_wording"],
        "Occasional wheezing"
    );
    assert!(detail["updates"][2]["observed_on"].is_null());
    let brief = h
        .ok(&owner, "get_vet_case_brief", json!({"case_id":case_id}))
        .await;
    assert_eq!(brief["case"]["investigation"]["id"], case_id);
    h.ok(
        &owner,
        "set_clinical_case_status",
        json!({
            "case_id":case_id,"status":"monitoring","confirm":true
        }),
    )
    .await;
    // No case data should be accessible from an unrelated household.
    h.err(&stranger, "list_clinical_cases", json!({"pet_id":pet_id}))
        .await;
    h.err(&stranger, "get_vet_case_brief", json!({"case_id":case_id}))
        .await;

    // A new share shows investigation entries in the same chronological timeline.
    let case_share = h
        .ok(
            &owner,
            "create_vet_share",
            json!({"pet_id":pet_id,"label":"Clinical case review","days":1,"confirm":true}),
        )
        .await;
    let case_url = case_share["url"].as_str().unwrap();
    let case_path = case_url.trim_start_matches("http://app.test");
    let (case_status, case_body) = h.get(case_path).await;
    assert_eq!(case_status, StatusCode::OK);
    assert!(case_body.contains("Persistent upper respiratory signs"));
    assert!(case_body.contains("Occasional wheezing"));
    assert!(case_body.contains(&format!("case-{case_id}-update-")));
    h.ok(
        &owner,
        "revoke_vet_share",
        json!({"share_id":case_share["share_id"]}),
    )
    .await;
    assert_ne!(h.get(case_path).await.0, StatusCode::OK);

    // Deleting a pet requires the exact name, then removes everything.
    let refused = h
        .err(
            &owner,
            "delete_pet",
            json!({"pet_id":pet_id,"confirm_name":"testy","confirm":true}),
        )
        .await;
    assert!(refused.contains("Testy"));
    let deleted = h
        .ok(
            &owner,
            "delete_pet",
            json!({"pet_id":pet_id,"confirm_name":"Testy","confirm":true}),
        )
        .await;
    assert!(deleted["removed"]["lab_reports"].as_u64().unwrap() >= 2);
    assert_eq!(deleted["removed"]["pet_passports"], 1);
    h.ok(
        &owner,
        "delete_pet",
        json!({"pet_id":second_id,"confirm_name":"Other","confirm":true}),
    )
    .await;
    let pets = h.ok(&owner, "list_pets", json!({})).await;
    assert_eq!(pets["items"].as_array().unwrap().len(), 0);

    lab_integrity_scenario(&mut h, &owner, &stranger).await;
    food_diary_scenario(&mut h, &owner, &stranger).await;
    food_library_and_weigh_scenario(&mut h, &owner, &stranger).await;
    bowl_visit_scenario(&mut h, &owner, &stranger).await;

    // Every listed tool was exercised, except provider-backed ones.
    let missing: Vec<_> = tools
        .iter()
        .filter(|tool| {
            !h.called.contains(*tool) && !NEEDS_EXTERNAL_PROVIDER.contains(&tool.as_str())
        })
        .collect();
    assert!(
        missing.is_empty(),
        "tools not covered by the e2e test: {missing:?}"
    );

    // Observability: calls were logged without arguments.
    let logged = h
        .state
        .db
        .query_one(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Sqlite,
            "SELECT COUNT(*) AS n, SUM(ok=0) AS failed FROM mcp_tool_calls".to_owned(),
        ))
        .await
        .unwrap()
        .unwrap();
    let n: i64 = logged.try_get("", "n").unwrap();
    let failed: i64 = logged.try_get("", "failed").unwrap();
    assert!(n > 40 && failed > 5, "logged {n} calls, {failed} failed");

    // Build identity endpoint.
    let (status, body) = h.get("/version").await;
    assert_eq!(status, StatusCode::OK);
    assert!(serde_json::from_str::<Value>(&body).unwrap()["commit"].is_string());
}

/// De-identified reproduction of real failures: an OCR import whose
/// biochemistry pages were dropped, whose "1.096,20 /µL" was stored as
/// 1.096, and whose date was never found; then the fixes, through MCP only.
async fn lab_integrity_scenario(h: &mut Harness, owner: &str, stranger: &str) {
    let pet = h
        .ok(owner, "add_pet", json!({"name":"Tabby","species":"Cat"}))
        .await;
    let pet_id = pet["pet_id"].as_i64().unwrap();
    let household_id: i64 = h
        .state
        .db
        .query_one(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Sqlite,
            "SELECT household_id FROM users WHERE email='owner@example.test'".to_owned(),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "household_id")
        .unwrap();
    let ocr_text = "Datos personales\nTABBY\nFecha toma de muestra\n16/05/2023\n\nHEMOGRAMA\n\
|  HEMATOCRITO | 35,9 | % | (29,0-52,0)  |\n| --- | --- | --- | --- |\n\
|  EOSINÓFILOS | 6 | % |   |\n|  EOSINÓFILOS | 1.096,20 | /µL | (100,00-1.200,00)  |\n1 de 2\n\n\
UREA / SUERO\n\nQuímica seca - Espectrofotometría\n\nRESULTADO... 63 ↑ mg/dL (30-60)\n\n\
SDMA (Dimetilarginina simétrica)\n\nInmunoturbidimetría\n\nRESULTADO... 15,5 ↑ µg/dL (<14,0)\n2 de 2\n\n\
UREA / SUERO\n\nQuímica seca - Espectrofotometría\n\nRESULTADO... 63 ↑ mg/dL (30-60)\n2 de 2";
    // What the old parser stored: hematology only, eosinophils misread, no date.
    let legacy = |name: &str, value: &str, num: f64, unit: &str| crate::ocr::ParsedLabResult {
        test_name: name.into(),
        value_text: value.into(),
        value_numeric: Some(num),
        unit: Some(unit.into()),
        reference_range: None,
        flag: None,
        parse_status: String::new(),
    };
    let legacy_id = db::create_lab_report(
        &h.state.db,
        household_id,
        "user:test",
        pet_id,
        "16-05-23 Blood test.pdf",
        "hash-legacy",
        ocr_text,
        None,
        &[
            legacy("HEMATOCRITO", "35,9", 35.9, "%"),
            legacy("EOSINÓFILOS", "6", 6.0, "%"),
            legacy("EOSINÓFILOS", "1.096,20", 1.096, "/µL"),
        ],
    )
    .await
    .unwrap();

    let report = h
        .ok(owner, "get_blood_test", json!({"report_id":legacy_id}))
        .await;
    assert_eq!(report["result_count"], 3);
    assert_eq!(report["can_reprocess"], true);
    assert_eq!(report["test_date"], Value::Null);
    let hidden = h
        .err(stranger, "get_blood_test", json!({"report_id":legacy_id}))
        .await;
    assert!(hidden.contains("not in this household"), "{hidden}");

    // Preview: finds the dropped pages, the misread number and the date.
    let preview = h
        .ok(
            owner,
            "reprocess_blood_test",
            json!({"report_id":legacy_id}),
        )
        .await;
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["applied"], false);
    assert_eq!(preview["number_format"], "decimal_comma");
    let missing: Vec<&str> = preview["missing"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["test_name"].as_str().unwrap())
        .collect();
    assert!(
        missing.contains(&"UREA / SUERO") && missing.contains(&"SDMA (Dimetilarginina simétrica)"),
        "{missing:?}"
    );
    assert_eq!(
        missing.len(),
        2,
        "the repeated UREA page is not added twice: {missing:?}"
    );
    let eos_fix = preview["corrections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["before"]["value_text"] == "1.096,20")
        .expect("eosinophil correction");
    assert_eq!(eos_fix["after"]["value_numeric"], 1096.2);
    assert_eq!(preview["test_date"]["action"], "fill");
    assert_eq!(preview["test_date"]["found_in_source"], "2023-05-16");
    // Nothing changed yet.
    let still = h
        .ok(owner, "get_blood_test", json!({"report_id":legacy_id}))
        .await;
    assert_eq!(still["result_count"], 3);
    let refused = h
        .err(
            owner,
            "reprocess_blood_test",
            json!({"report_id":legacy_id,"dry_run":false}),
        )
        .await;
    assert!(refused.contains("confirm"), "{refused}");

    let applied = h
        .ok(
            owner,
            "reprocess_blood_test",
            json!({"report_id":legacy_id,"dry_run":false,"confirm":true}),
        )
        .await;
    assert_eq!(applied["applied"], true);
    let fixed = h
        .ok(owner, "get_blood_test", json!({"report_id":legacy_id}))
        .await;
    assert_eq!(fixed["result_count"], 5);
    assert_eq!(fixed["test_date"], "2023-05-16");
    let eos = fixed["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["value_text"] == "1.096,20")
        .unwrap();
    assert_eq!(eos["value_numeric"], 1096.2);
    assert_eq!(eos["parse_status"], "validated");
    assert_eq!(eos["standard"]["analyte"], "eosinophils");
    // Idempotent: a second run has nothing left to do and adds nothing.
    let again = h
        .ok(
            owner,
            "reprocess_blood_test",
            json!({"report_id":legacy_id,"dry_run":false,"confirm":true}),
        )
        .await;
    assert_eq!(again["applied"], false);
    assert_eq!(
        h.ok(owner, "get_blood_test", json!({"report_id":legacy_id}))
            .await["result_count"],
        5
    );

    // A later report from the same lab, transcribed by an assistant.
    let later = h.ok(owner, "record_blood_test", json!({"pet_id":pet_id,"test_date":"2024-01-16","results":[
        {"test_name":"EOSINÓFILOS","value":"775,00","unit":"/µL","reference_range":"100,00-1.200,00"},
        {"test_name":"HEMATOCRITO","value":"36,9","unit":"%"}],"confirm":true})).await;
    let later_id = later["report_id"].as_i64().unwrap();
    let insights = h
        .ok(owner, "get_health_insights", json!({"pet_id":pet_id}))
        .await;
    let eos_trend = insights["items"]
        .as_array()
        .or(insights.as_array())
        .unwrap()
        .iter()
        .find(|f| {
            f["summary"]
                .as_str()
                .unwrap_or_default()
                .contains("Eosinophils")
        })
        .unwrap_or_else(|| panic!("no eosinophil finding: {insights}"));
    let summary = eos_trend["summary"].as_str().unwrap();
    assert!(summary.contains("-29.3%"), "{summary}");
    let reprocess_assistant = h
        .err(owner, "reprocess_blood_test", json!({"report_id":later_id}))
        .await;
    assert!(
        reprocess_assistant.contains("upsert_blood_test_results"),
        "{reprocess_assistant}"
    );

    // Metadata: preview, then apply.
    let meta = h
        .ok(
            owner,
            "update_blood_test_metadata",
            json!({"report_id":later_id,"label":"Jan 2024 hematology"}),
        )
        .await;
    assert_eq!(meta["applied"], false);
    let meta = h
        .ok(
            owner,
            "update_blood_test_metadata",
            json!({"report_id":later_id,"label":"Jan 2024 hematology","confirm":true}),
        )
        .await;
    assert_eq!(meta["applied"], true);
    let bad_date = h
        .err(
            owner,
            "update_blood_test_metadata",
            json!({"report_id":later_id,"test_date":"16/01/2024","confirm":true}),
        )
        .await;
    assert!(bad_date.contains("YYYY-MM-DD"), "{bad_date}");

    // Add a missing analyte and correct a value, preview first.
    let edits = json!({"report_id":later_id,"results":[
        {"test_name":"SDMA","value":"10,3","unit":"µg/dL","reference_range":"<14,0"},
        {"test_name":"HEMATOCRITO","value":"37,1","unit":"%"}]});
    let plan = h
        .ok(owner, "upsert_blood_test_results", edits.clone())
        .await;
    assert_eq!(plan["applied"], false);
    assert_eq!(plan["to_add"].as_array().unwrap().len(), 1);
    assert_eq!(plan["to_correct"].as_array().unwrap().len(), 1);
    let mut confirmed = edits.clone();
    confirmed["confirm"] = json!(true);
    let done = h.ok(owner, "upsert_blood_test_results", confirmed).await;
    assert_eq!(done["applied"], true);
    let later_report = h
        .ok(owner, "get_blood_test", json!({"report_id":later_id}))
        .await;
    let hct = later_report["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["test_name"] == "HEMATOCRITO")
        .unwrap();
    assert_eq!(hct["value_numeric"], 37.1);

    // The same test entered twice: found, previewed, merged on approval.
    let dup = h
        .ok(
            owner,
            "record_blood_test",
            json!({"pet_id":pet_id,"test_date":"2024-01-16","results":[
        {"test_name":"EOSINÓFILOS","value":"775,00","unit":"/µL"},
        {"test_name":"HEMATOCRITO","value":"37,1","unit":"%"},
        {"test_name":"PLAQUETAS","value":"111.000","unit":"/µL"}],"confirm":true}),
        )
        .await;
    let dup_id = dup["report_id"].as_i64().unwrap();
    let found = h
        .ok(
            owner,
            "find_duplicate_blood_tests",
            json!({"pet_id":pet_id}),
        )
        .await;
    let pair = found["possible_duplicates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["report_ids"].as_array().unwrap().contains(&json!(dup_id)))
        .unwrap_or_else(|| panic!("duplicate not found: {found}"));
    assert!(
        pair["report_ids"]
            .as_array()
            .unwrap()
            .contains(&json!(later_id))
    );
    let merge_preview = h
        .ok(
            owner,
            "merge_blood_tests",
            json!({"keep_report_id":later_id,"remove_report_id":dup_id}),
        )
        .await;
    assert_eq!(merge_preview["applied"], false);
    assert_eq!(
        merge_preview["results_to_move"].as_array().unwrap().len(),
        1
    );
    assert!(
        h.ok(owner, "get_blood_test", json!({"report_id":dup_id}))
            .await["result_count"]
            == 3,
        "preview deleted nothing"
    );
    let merged = h
        .ok(
            owner,
            "merge_blood_tests",
            json!({"keep_report_id":later_id,"remove_report_id":dup_id,"confirm":true}),
        )
        .await;
    assert_eq!(merged["applied"], true);
    let gone = h
        .err(owner, "get_blood_test", json!({"report_id":dup_id}))
        .await;
    assert!(gone.contains("not in this household"));
    let kept = h
        .ok(owner, "get_blood_test", json!({"report_id":later_id}))
        .await;
    assert!(
        kept["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["test_name"] == "PLAQUETAS")
    );
    let cross = h
        .err(
            stranger,
            "merge_blood_tests",
            json!({"keep_report_id":later_id,"remove_report_id":legacy_id,"confirm":true}),
        )
        .await;
    assert!(cross.contains("household"), "{cross}");

    // Every correction left an audit entry with before/after values.
    let audits: i64 = h
        .state
        .db
        .query_one(sea_orm::Statement::from_string(
            sea_orm::DbBackend::Sqlite,
            "SELECT COUNT(*) AS n FROM audit_events WHERE action IN ('lab_report.reprocessed','lab_report.metadata_updated','lab_report.results_edited','lab_report.merged')".to_owned(),
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "n")
        .unwrap();
    assert_eq!(audits, 4);
}

async fn food_diary_scenario(h: &mut Harness, owner: &str, stranger: &str) {
    let pet = h
        .ok(
            owner,
            "add_pet",
            json!({"name":"Nori","species":"Cat","weight_kg":3.9}),
        )
        .await;
    let pet_id = pet["pet_id"].as_i64().unwrap();

    // 1. Add reusable foods to household catalogue.
    let renal = h
        .ok(
            owner,
            "add_food",
            json!({
                "name": "Renal Chicken Pouch",
                "brand": "VetRenal",
                "category": "prescription_diet",
                "completeness": "complete",
                "serving_size_value": 85,
                "serving_size_unit": "g",
                "serving_label": "pouch",
                "nutrition_basis": "per_100g",
                "kcal_per_basis": 100,
                "protein_g": 7.0,
                "fat_g": 6.0,
                "phosphorus_mg": 90,
                "sodium_mg": 110,
                "nutrition_confidence": "verified",
                "nutrition_source": "Manufacturer 85g pouch label",
                "is_favorite": true
            }),
        )
        .await;
    let renal_id = renal["food"]["id"].as_i64().unwrap();

    let churu = h
        .ok(
            owner,
            "add_food",
            json!({
                "name": "Churu Chicken",
                "category": "treat",
                "completeness": "complementary",
                "serving_label": "tube",
                "nutrition_basis": "per_serving",
                "kcal_per_basis": 6,
                "nutrition_confidence": "verified",
                "nutrition_source": "Package label"
            }),
        )
        .await;
    let churu_id = churu["food"]["id"].as_i64().unwrap();

    // list_foods is household-scoped.
    let listed = h.ok(owner, "list_foods", json!({"query":"Renal"})).await;
    assert_eq!(listed["count"], 1);
    let stranger_foods = h.ok(stranger, "list_foods", json!({})).await;
    assert_eq!(stranger_foods["count"], 0);

    // 2. Atomic multi-item meal + retry idempotency.
    let meal = h
        .ok(
            owner,
            "record_food_intake",
            json!({
                "pet_id": pet_id,
                "meal_label": "breakfast",
                "original_wording": "Nori ate half a pouch of renal food and a Churu this morning",
                "idempotency_key": "nori-breakfast-1",
                "items": [
                    {
                        "food_item_id": renal_id,
                        "intake_status": "consumed_partial",
                        "appetite": "normal",
                        "offered_amount": 1,
                        "offered_unit": "pouch",
                        "consumed_amount": 0.5,
                        "consumed_unit": "pouch"
                    },
                    {
                        "food_item_id": churu_id,
                        "intake_status": "consumed_all",
                        "appetite": "eager",
                        "consumed_amount": 1,
                        "consumed_unit": "tube"
                    }
                ]
            }),
        )
        .await;
    assert_eq!(meal["deduplicated"], false);
    assert_eq!(meal["meal_kcal_subtotal"], 48.5);
    let first_entry_id = meal["entries"][0]["id"].as_i64().unwrap();
    let second_entry_id = meal["entries"][1]["id"].as_i64().unwrap();

    let retry = h
        .ok(
            owner,
            "record_food_intake",
            json!({
                "pet_id": pet_id,
                "original_wording": "retry",
                "idempotency_key": "nori-breakfast-1",
                "items": [{"food_item_id": churu_id, "intake_status": "consumed_all"}]
            }),
        )
        .await;
    assert_eq!(retry["deduplicated"], true);
    assert_eq!(retry["entries"].as_array().unwrap().len(), 2);

    // 3. Update catalogue item; historical snapshot must stay unchanged.
    let updated_food = h
        .ok(
            owner,
            "update_food",
            json!({"food_id": renal_id, "kcal_per_basis": 140}),
        )
        .await;
    assert_eq!(updated_food["historical_snapshots_preserved"], true);
    let intake_list = h
        .ok(owner, "list_food_intake", json!({"pet_id": pet_id}))
        .await;
    assert_eq!(intake_list["total_matching"], 2);
    let old_renal = intake_list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == first_entry_id)
        .unwrap();
    assert_eq!(old_renal["computed_kcal"], 42.5);

    // 4. Correct an entry and soft-delete another.
    let edited = h
        .ok(
            owner,
            "update_food_intake",
            json!({
                "entry_id": first_entry_id,
                "consumed_amount": 0.75,
                "original_wording": "Actually ate three quarters of the renal pouch"
            }),
        )
        .await;
    assert_eq!(edited["entry"]["computed_kcal"], 63.75);

    let deleted = h
        .ok(
            owner,
            "delete_food_intake",
            json!({"entry_id": second_entry_id}),
        )
        .await;
    assert_eq!(deleted["deleted"], true);

    // 5. Set explicit vet target, check summary & trends with clinical context.
    h.ok(
        owner,
        "set_nutrition_target",
        json!({
            "pet_id": pet_id,
            "daily_kcal_min": 180,
            "daily_kcal_max": 210,
            "source": "owner_relayed_vet",
            "source_note": "Dr Jones renal follow-up"
        }),
    )
    .await;

    let summary = h
        .ok(owner, "get_food_diary_summary", json!({"pet_id": pet_id}))
        .await;
    assert_eq!(summary["days"][0]["recorded_kcal"], 63.75);
    assert_eq!(
        summary["days"][0]["target_comparison"]["status"],
        "below_range"
    );

    let trends = h
        .ok(
            owner,
            "get_nutrition_trends",
            json!({"pet_id": pet_id, "days": 30, "include_clinical_context": true}),
        )
        .await;
    assert_eq!(trends["window_7d"]["days_with_entries"], 1);
    assert!(
        trends["clinical_context"]["caution"]
            .as_str()
            .unwrap()
            .contains("causation")
    );

    // 6. Link food entry to clinical investigation & check brief includes nutrition.
    let case = h
        .ok(
            owner,
            "open_clinical_case",
            json!({
                "pet_id": pet_id,
                "title": "Weight loss and selective appetite",
                "presenting_concern": "Eating less of renal wet food"
            }),
        )
        .await;
    let case_id = case["case_id"].as_i64().unwrap();
    h.ok(
        owner,
        "add_clinical_case_update",
        json!({
            "case_id": case_id,
            "kind": "observation",
            "original_wording": "Ate three quarters of renal pouch after warming",
            "linked_food_entry_id": first_entry_id
        }),
    )
    .await;
    let brief = h
        .ok(owner, "get_vet_case_brief", json!({"case_id": case_id}))
        .await;
    assert_eq!(
        brief["nutrition_summary_30d"]["window_7d"]["days_with_entries"],
        1
    );

    // 7. Cross-household denial on food tools.
    h.err(stranger, "list_food_intake", json!({"pet_id": pet_id}))
        .await;
    h.err(
        stranger,
        "get_food_diary_summary",
        json!({"pet_id": pet_id}),
    )
    .await;
    h.err(stranger, "get_nutrition_trends", json!({"pet_id": pet_id}))
        .await;
    h.err(
        stranger,
        "update_food",
        json!({"food_id": renal_id, "name": "Stolen"}),
    )
    .await;
    h.err(
        stranger,
        "delete_food_intake",
        json!({"entry_id": first_entry_id}),
    )
    .await;

    // Clean up target + test pet.
    h.ok(
        owner,
        "set_nutrition_target",
        json!({"pet_id": pet_id, "clear": true}),
    )
    .await;
    h.ok(
        owner,
        "delete_pet",
        json!({"pet_id": pet_id, "confirm_name": "Nori", "confirm": true}),
    )
    .await;
}

/// Consultation preparation, MCP-supplied translations and vital signs on a
/// live share; checks they appear for the vet and stay household-scoped.
async fn vet_share_preparation_scenario(
    h: &mut Harness,
    owner: &str,
    stranger: &str,
    pet_id: i64,
    share_id: i64,
    path: &str,
) {
    h.err(
        owner,
        "update_vet_share",
        json!({"share_id":share_id,"consultation_reason":"x","confirm":false}),
    )
    .await;
    h.err(
        stranger,
        "update_vet_share",
        json!({"share_id":share_id,"consultation_reason":"x","confirm":true}),
    )
    .await;
    let updated = h
        .ok(
            owner,
            "update_vet_share",
            json!({"share_id":share_id,"default_language":"es","notes_language":"en","consultation_reason":"Recheck appetite after dose change","owner_questions":["Should we repeat the blood test?"],"confirm":true}),
        )
        .await;
    assert_eq!(updated["default_language"], "es");
    let future = h
        .err(
            owner,
            "update_vet_share",
            json!({"share_id":share_id,"previous_consultation_on":"2999-01-01","confirm":true}),
        )
        .await;
    assert!(future.contains("future"), "{future}");

    h.err(stranger, "record_vital_sign", json!({"pet_id":pet_id,"kind":"resting_respiratory_rate","value":24,"source":"owner_measured","message":"x"})).await;
    let bad = h.err(owner, "record_vital_sign", json!({"pet_id":pet_id,"kind":"resting_respiratory_rate","value":2400,"source":"owner_measured","message":"typo"})).await;
    assert!(bad.contains("between"), "{bad}");
    let vital = h
        .ok(owner, "record_vital_sign", json!({"pet_id":pet_id,"kind":"resting_respiratory_rate","value":24,"measured_days_ago":1,"context":"sleeping at home","source":"owner_measured","message":"Counted 24 breaths a minute while asleep"}))
        .await;
    h.ok(owner, "record_vital_sign", json!({"pet_id":pet_id,"kind":"blood_pressure","value":150,"diastolic":90,"source":"owner_relayed_vet","message":"Clinic said BP 150/90"})).await;
    let vitals = h
        .ok(owner, "list_vital_signs", json!({"pet_id":pet_id}))
        .await;
    assert_eq!(vitals["items"].as_array().unwrap().len(), 2);
    h.err(stranger, "list_vital_signs", json!({"pet_id":pet_id}))
        .await;

    let listed = h
        .ok(
            owner,
            "list_share_translations",
            json!({"pet_id":pet_id,"language":"es"}),
        )
        .await;
    let items = listed["items"].as_array().unwrap();
    let reason = items
        .iter()
        .find(|i| i["source_kind"] == "share" && i["field"] == "consultation_reason")
        .expect("consultation reason is translatable");
    assert_eq!(reason["status"], "missing");
    h.err(stranger, "save_share_translations", json!({"pet_id":pet_id,"language":"es","translations":[{"source_kind":"share","source_id":share_id,"field":"consultation_reason","source_hash":reason["source_hash"],"translated_text":"x"}]})).await;
    let saved = h
        .ok(owner, "save_share_translations", json!({"pet_id":pet_id,"language":"es","owner_approved":true,"translations":[
            {"source_kind":"share","source_id":share_id,"field":"consultation_reason","source_hash":reason["source_hash"],"translated_text":"Revisión del apetito tras el cambio de dosis"},
            {"source_kind":"share","source_id":share_id,"field":"consultation_reason","source_hash":"stale","translated_text":"no"}
        ]}))
        .await;
    assert_eq!(saved["saved"], 1);
    assert_eq!(saved["rejected"].as_array().unwrap().len(), 1);

    // The vet sees Spanish by default, the approved translation, the original
    // on demand, and the vital sign; English remains one tap away.
    let (status, body) = h.get(path).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        body.contains("<html lang=\"es\""),
        "owner default language applies"
    );
    assert!(body.contains("Revisión del apetito tras el cambio de dosis"));
    assert!(
        body.contains("Recheck appetite after dose change"),
        "original stays available"
    );
    assert!(body.contains("Should we repeat the blood test?"));
    assert!(body.contains("Frecuencia respiratoria en reposo"));
    let (_, en) = h.get(&format!("{path}?lang=en")).await;
    assert!(en.contains("<html lang=\"en\""));
    assert!(en.contains("Recheck appetite after dose change"));

    h.err(
        stranger,
        "delete_vital_sign",
        json!({"vital_id":vital["vital"]["id"]}),
    )
    .await;
    h.ok(
        owner,
        "delete_vital_sign",
        json!({"vital_id":vital["vital"]["id"]}),
    )
    .await;
}

/// Reusable food library (aliases, conversions, favourites, versions) and
/// weigh-in / weigh-out sessions over MCP, with cross-household denial.
async fn food_library_and_weigh_scenario(h: &mut Harness, owner: &str, stranger: &str) {
    let pet = h
        .ok(owner, "add_pet", json!({"name":"Tama","species":"Cat"}))
        .await;
    let pet_id = pet["pet_id"].as_i64().unwrap();

    let food = h
        .ok(
            owner,
            "add_food",
            json!({
                "name": "Kidney Care Pouch",
                "category": "prescription_diet",
                "nutrition_basis": "per_100g",
                "kcal_per_basis": 100,
                "nutrition_confidence": "verified",
                "nutrition_source": "pouch label",
                "nutrition_source_date": "2026-11-01",
                "aliases": ["kidney pouch"],
                "unit_conversions": [{"unit":"pouch","amount":100,"base_unit":"g","source":"label"}]
            }),
        )
        .await;
    let food_id = food["food"]["id"].as_i64().unwrap();
    assert_eq!(food["food"]["unit_conversions"][0]["amount"], 100.0);

    let alias = h
        .ok(
            owner,
            "add_food_alias",
            json!({"food_id": food_id, "alias": "her usual", "pet_id": pet_id}),
        )
        .await;
    let resolved = h
        .ok(
            owner,
            "resolve_food",
            json!({"query": "her usual", "pet_id": pet_id}),
        )
        .await;
    assert_eq!(resolved["status"], "unique");
    assert_eq!(resolved["food"]["id"], food_id);
    h.err(
        stranger,
        "add_food_alias",
        json!({"food_id": food_id, "alias": "x"}),
    )
    .await;
    let foreign = h
        .ok(stranger, "resolve_food", json!({"query": "kidney pouch"}))
        .await;
    assert_eq!(foreign["status"], "not_found");

    // "She ate half a pouch of her usual" — one call, 50 g, 50 kcal.
    let meal = h
        .ok(owner, "record_food_intake", json!({
            "pet_id": pet_id,
            "original_wording": "she ate half a pouch of her usual",
            "items": [{"food_ref": "her usual", "intake_status": "consumed_partial", "consumed_amount": 0.5, "consumed_unit": "pouch"}]
        }))
        .await;
    assert_eq!(meal["entries"][0]["resolved_amount"], 50.0);
    assert_eq!(meal["entries"][0]["computed_kcal"], 50.0);
    assert_eq!(meal["conversion_warnings"].as_array().unwrap().len(), 0);
    let tin = h
        .ok(owner, "record_food_intake", json!({
            "pet_id": pet_id, "original_wording": "a tin",
            "items": [{"food_item_id": food_id, "intake_status": "consumed_all", "consumed_amount": 1, "consumed_unit": "tin"}]
        }))
        .await;
    assert_eq!(tin["conversion_warnings"].as_array().unwrap().len(), 1);
    let unknown_ref = h
        .err(
            owner,
            "record_food_intake",
            json!({
                "pet_id": pet_id, "original_wording": "x",
                "items": [{"food_ref": "mystery stew", "intake_status": "consumed_all"}]
            }),
        )
        .await;
    assert!(unknown_ref.contains("not found"), "{unknown_ref}");

    let conv = h
        .ok(owner, "set_food_unit_conversion", json!({"food_id": food_id, "unit": "tin", "amount": 85, "base_unit": "g", "source": "weighed"}))
        .await;
    assert_eq!(conv["food"]["version"], 2);
    h.err(
        stranger,
        "set_food_unit_conversion",
        json!({"food_id": food_id, "unit": "tin", "amount": 1, "base_unit": "g"}),
    )
    .await;
    let got = h.ok(owner, "get_food", json!({"food_id": food_id})).await;
    assert_eq!(got["versions"].as_array().unwrap().len(), 2);
    let tin_conv = got["food"]["unit_conversions"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["unit"] == "tin")
        .unwrap()["id"]
        .as_i64()
        .unwrap();
    h.err(stranger, "get_food", json!({"food_id": food_id}))
        .await;
    h.err(
        stranger,
        "remove_food_unit_conversion",
        json!({"conversion_id": tin_conv}),
    )
    .await;
    h.ok(
        owner,
        "remove_food_unit_conversion",
        json!({"conversion_id": tin_conv}),
    )
    .await;
    h.err(
        stranger,
        "remove_food_alias",
        json!({"alias_id": alias["alias"]["id"]}),
    )
    .await;
    h.ok(
        owner,
        "remove_food_alias",
        json!({"alias_id": alias["alias"]["id"]}),
    )
    .await;

    h.ok(
        owner,
        "set_pet_food_favorite",
        json!({"pet_id": pet_id, "food_id": food_id}),
    )
    .await;
    h.err(
        stranger,
        "set_pet_food_favorite",
        json!({"pet_id": pet_id, "food_id": food_id}),
    )
    .await;
    let pet_foods = h.ok(owner, "list_foods", json!({"pet_id": pet_id})).await;
    assert_eq!(pet_foods["items"][0]["pet_favorite"], true);
    h.err(stranger, "list_foods", json!({"pet_id": pet_id}))
        .await;

    // Bowls and a weigh session: tare 125, start 210, leftover 155.
    let bowl = h
        .ok(owner, "upsert_bowl", json!({"name": "Steel bowl", "aliases": ["metal bowl"], "empty_weight_g": 125, "assigned_pet_id": pet_id}))
        .await;
    let bowl_id = bowl["bowl"]["id"].as_i64().unwrap();
    assert!(bowl["bowl"]["empty_weight_measured_at"].is_string());
    let bowls = h.ok(owner, "list_bowls", json!({})).await;
    assert_eq!(bowls["count"], 1);
    assert_eq!(h.ok(stranger, "list_bowls", json!({})).await["count"], 0);
    h.err(
        stranger,
        "upsert_bowl",
        json!({"bowl_id": bowl_id, "name": "mine"}),
    )
    .await;

    let opened = h
        .ok(owner, "open_feeding_session", json!({
            "pet_id": pet_id, "bowl": "metal bowl", "food_ref": "kidney pouch",
            "use_saved_bowl_tare": true, "gross_g": 210,
            "original_wording": "Put kidney food in the steel bowl", "idempotency_key": "e2e-open"
        }))
        .await;
    let session_id = opened["session"]["id"].as_i64().unwrap();
    assert_eq!(opened["totals"]["offered_g"], 85.0);
    let retry = h
        .ok(owner, "open_feeding_session", json!({
            "pet_id": pet_id, "bowl": "metal bowl", "food_ref": "kidney pouch",
            "use_saved_bowl_tare": true, "gross_g": 210,
            "original_wording": "Put kidney food in the steel bowl", "idempotency_key": "e2e-open"
        }))
        .await;
    assert_eq!(retry["session"]["id"], session_id);
    h.err(
        stranger,
        "open_feeding_session",
        json!({"pet_id": pet_id, "food_name": "x", "net_g": 10, "original_wording": "x"}),
    )
    .await;

    let open_list = h
        .ok(owner, "list_feeding_sessions", json!({"pet_id": pet_id}))
        .await;
    assert_eq!(open_list["count"], 1);
    assert_eq!(
        h.ok(stranger, "list_feeding_sessions", json!({})).await["count"],
        0
    );

    let too_heavy = h
        .err(
            owner,
            "add_feeding_measurement",
            json!({"pet_id": pet_id, "kind": "interim", "gross_g": 260}),
        )
        .await;
    assert!(too_heavy.contains("top_up"), "{too_heavy}");
    h.ok(
        owner,
        "add_feeding_measurement",
        json!({"pet_id": pet_id, "kind": "interim", "gross_g": 180, "observed_minutes_ago": 5}),
    )
    .await;
    h.err(
        stranger,
        "add_feeding_measurement",
        json!({"session_id": session_id, "kind": "interim", "gross_g": 170}),
    )
    .await;

    let closed = h
        .ok(owner, "close_feeding_session", json!({"pet_id": pet_id, "gross_g": 155, "leftover_disposition": "discarded", "idempotency_key": "e2e-close"}))
        .await;
    assert_eq!(closed["session"]["estimated_eaten_g"], 55.0);
    assert_eq!(closed["session"]["estimated_kcal"], 55.0);
    assert!(closed["day_summary"].is_object());
    let closed_again = h
        .ok(
            owner,
            "close_feeding_session",
            json!({"pet_id": pet_id, "gross_g": 155, "idempotency_key": "e2e-close"}),
        )
        .await;
    assert_eq!(closed_again["session"]["id"], session_id);
    h.err(
        stranger,
        "get_feeding_session",
        json!({"session_id": session_id}),
    )
    .await;
    let got = h
        .ok(
            owner,
            "get_feeding_session",
            json!({"session_id": session_id}),
        )
        .await;
    assert_eq!(got["diary_entry_ids"].as_array().unwrap().len(), 1);

    let final_id = got["measurements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["kind"] == "final")
        .unwrap()["id"]
        .clone();
    let corrected = h
        .ok(owner, "correct_feeding_session", json!({"session_id": session_id, "measurement_id": final_id, "gross_g": 165, "reason": "misread"}))
        .await;
    assert_eq!(corrected["session"]["disappearance_g"], 45.0);
    h.err(
        stranger,
        "correct_feeding_session",
        json!({"session_id": session_id, "tare_g": 1}),
    )
    .await;
    h.err(
        stranger,
        "reopen_feeding_session",
        json!({"session_id": session_id}),
    )
    .await;
    let reopened = h
        .ok(
            owner,
            "reopen_feeding_session",
            json!({"session_id": session_id}),
        )
        .await;
    assert_eq!(reopened["diary_entry_ids"].as_array().unwrap().len(), 0);
    h.err(
        stranger,
        "cancel_feeding_session",
        json!({"session_id": session_id}),
    )
    .await;
    let cancelled = h
        .ok(
            owner,
            "cancel_feeding_session",
            json!({"session_id": session_id, "reason": "test"}),
        )
        .await;
    assert_eq!(cancelled["session"]["status"], "cancelled");

    h.ok(
        owner,
        "delete_pet",
        json!({"pet_id": pet_id, "confirm_name": "Tama", "confirm": true}),
    )
    .await;
}

async fn bowl_visit_scenario(h: &mut Harness, owner: &str, stranger: &str) {
    let pet = h
        .ok(owner, "add_pet", json!({"name":"Kuro","species":"Cat"}))
        .await;
    let pet_id = pet["pet_id"].as_i64().unwrap();
    let start = chrono::Utc::now() - chrono::Duration::minutes(30);
    let args = json!({
        "pet_id": pet_id,
        "started_at": start.to_rfc3339(),
        "ended_at": (start + chrono::Duration::seconds(140)).to_rfc3339(),
        "visitor": "pet",
        "outcome": "ate",
        "difficulty": "some",
        "access_delay_s": 9.5,
        "eating_duration_s": 95,
        "access_attempts": 2,
        "observation_note": "Pawed at the lid once before it opened.",
        "source_kind": "automated",
        "source_label": "home camera + vision model",
        "confidence": 0.92,
        "device_id": "frigate:test_cam",
        "external_id": "test-cam:1"
    });
    let first = h.ok(owner, "record_bowl_visit", args.clone()).await;
    assert_eq!(first["created"], true);
    let visit_id = first["visit"]["id"].as_i64().unwrap();
    // Re-sending the same external_id updates rather than duplicates.
    let again = h.ok(owner, "record_bowl_visit", args.clone()).await;
    assert_eq!(again["updated"], true);
    assert_eq!(again["visit"]["id"], visit_id);
    // Other households can neither write for this pet nor see its visits.
    assert!(
        h.err(stranger, "record_bowl_visit", args.clone())
            .await
            .contains("not in this household")
    );
    assert!(
        h.err(stranger, "list_bowl_visits", json!({"pet_id": pet_id}))
            .await
            .contains("not in this household")
    );
    let manual = h
        .ok(
            owner,
            "record_bowl_visit",
            json!({
                "pet_id": pet_id,
                "started_at": (start + chrono::Duration::minutes(10)).to_rfc3339(),
                "visitor": "other_animal",
                "outcome": "could_not_access",
                "difficulty": "unknown",
                "observation_note": "The neighbour's cat tried her feeder."
            }),
        )
        .await;
    assert_eq!(manual["visit"]["source_kind"], "manual");

    let listed = h
        .ok(
            owner,
            "list_bowl_visits",
            json!({"pet_id": pet_id, "days": 2}),
        )
        .await;
    assert_eq!(listed["visits"].as_array().unwrap().len(), 2);
    let summary = h
        .ok(
            owner,
            "summarize_bowl_visits",
            json!({"pet_id": pet_id, "days": 2}),
        )
        .await;
    let day = &summary["days"][0];
    assert_eq!(day["pet_visits"], 1);
    assert_eq!(day["meals"], 1);
    assert_eq!(day["with_difficulty"], 1);
    assert_eq!(day["other_animal_visits"], 1);
    assert!(
        summary["caveat"]
            .as_str()
            .unwrap()
            .contains("not that the pet did not eat")
    );

    let disputed = h
        .ok(
            owner,
            "review_bowl_visit",
            json!({"visit_id": visit_id, "action": "dispute", "note": "That was Miso"}),
        )
        .await;
    assert_eq!(disputed["visit"]["review_status"], "disputed");
    let summary = h
        .ok(
            owner,
            "summarize_bowl_visits",
            json!({"pet_id": pet_id, "days": 2}),
        )
        .await;
    assert_eq!(summary["days"][0]["pet_visits"], 0);
    assert_eq!(summary["days"][0]["disputed_excluded"], 1);
    // An owner's review is never overwritten by a re-send.
    let resent = h.ok(owner, "record_bowl_visit", args).await;
    assert_eq!(resent["updated"], false);
    assert_eq!(resent["visit"]["review_status"], "disputed");
    assert!(
        h.err(
            stranger,
            "review_bowl_visit",
            json!({"visit_id": visit_id, "action": "delete"})
        )
        .await
        .contains("not in this household")
    );
    h.ok(
        owner,
        "delete_pet",
        json!({"pet_id": pet_id, "confirm_name": "Kuro", "confirm": true}),
    )
    .await;
}
