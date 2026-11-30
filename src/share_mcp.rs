//! MCP tools for preparing veterinary shares: consultation details, owner-
//! approved translations supplied by the MCP client (no server-side model
//! call), and structured vital signs.
use chrono::{Duration, Utc};
use serde_json::{Value, json};

use crate::{
    AppState, db,
    domain::UserAccount,
    i18n::Lang,
    share_data::{self, NewVitalSign, ShareSettingsInput, TranslationInput},
};

type ToolResult = Result<Value, (i32, String)>;

fn bad(message: impl Into<String>) -> (i32, String) {
    (-32602, message.into())
}
fn internal(error: impl std::fmt::Display) -> (i32, String) {
    (-32603, error.to_string())
}
fn int(args: &Value, key: &str) -> Result<i64, (i32, String)> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| bad(format!("{key} must be an integer.")))
}
fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}

pub fn settings_schema() -> Value {
    json!({
        "default_language": {"type":"string","enum":["en","es"],"description":"Language the vet sees first. The vet can switch EN/ES at any time."},
        "notes_language": {"type":"string","enum":["en","es","mixed","unknown"],"description":"Language the owner's free-text notes are written in."},
        "consultation_reason": {"type":"string","maxLength":1200,"description":"Owner's reason for this consultation, in the owner's words."},
        "owner_questions": {"type":"array","maxItems":12,"items":{"type":"string","maxLength":400},"description":"Questions the owner wants to discuss."},
        "consultation_on": {"type":"string","description":"Appointment date YYYY-MM-DD, if known."},
        "previous_consultation_on": {"type":"string","description":"ACTUAL date of the previous consultation YYYY-MM-DD, only if the owner knows it. Enables 'changes since previous consultation'. Never guess."},
        "share_lab_originals": {"type":"boolean","description":"Also share original lab report files. Off unless the owner explicitly agrees."},
        "share_photos": {"type":"boolean","description":"Also share this pet's appearance photos (location metadata removed). Off unless the owner explicitly agrees."}
    })
}

/// Settings from MCP arguments, starting from `base` so omitted fields keep
/// their current value.
pub fn settings_from_args(
    args: &Value,
    base: Option<&share_data::ShareSettings>,
) -> Result<ShareSettingsInput, (i32, String)> {
    let current = base.cloned().unwrap_or_default();
    let questions = match args.get("owner_questions") {
        None => current.owner_questions.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|q| {
                q.as_str()
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| bad("owner_questions must be strings"))
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(Value::Null) => Vec::new(),
        Some(_) => return Err(bad("owner_questions must be an array of strings")),
    };
    let opt = |key: &str, cur: Option<String>| -> Option<String> {
        match args.get(key) {
            None => cur,
            Some(Value::Null) => None,
            Some(v) => v.as_str().map(ToOwned::to_owned),
        }
    };
    let flag = |key: &str, cur: bool| args.get(key).and_then(Value::as_bool).unwrap_or(cur);
    ShareSettingsInput {
        default_lang: text(args, "default_language").unwrap_or_else(|| {
            if current.default_lang.is_empty() {
                "en".into()
            } else {
                current.default_lang.clone()
            }
        }),
        notes_lang: text(args, "notes_language").unwrap_or_else(|| current.notes_lang.clone()),
        consultation_reason: opt("consultation_reason", current.consultation_reason.clone()),
        owner_questions: questions,
        consultation_on: opt("consultation_on", current.consultation_on.clone()),
        previous_consultation_on: opt(
            "previous_consultation_on",
            current.previous_consultation_on.clone(),
        ),
        share_lab_originals: flag("share_lab_originals", current.share_lab_originals),
        share_photos: flag("share_photos", current.share_photos),
    }
    .validate(Utc::now().date_naive())
    .map_err(|e| bad(e.to_string()))
}

pub fn tools() -> Vec<Value> {
    let mut update_props = settings_schema();
    update_props["share_id"] = json!({"type":"integer"});
    update_props["confirm"] = json!({"type":"boolean","description":"Required true after the owner approved these details (especially sharing documents or photos)."});
    vec![
        json!({"name":"update_vet_share","description":"Prepare an active vet share link for a consultation: reason, owner questions, appointment and previous-consultation dates, default language (en/es), and whether original lab files or photos are included. Omitted fields keep their value. Read-only for the vet; the link URL does not change. Confirm the details with the owner first.","inputSchema":{"type":"object","properties":update_props,"required":["share_id","confirm"]}}),
        json!({"name":"list_share_translations","description":"List free-text notes a vet would see on a share for this pet (case notes, hypotheses, prescription instructions, recent symptom wording, food notes, consultation reason/questions) with translation status for a language: missing, stale (original changed) or current. Translate them yourself, show the owner, then call save_share_translations. Never translate drug names, lab values, units or reference ranges.","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"language":{"type":"string","enum":["en","es"]},"only_missing":{"type":"boolean","default":true,"description":"Only missing or stale items."},"limit":{"type":"integer","minimum":1,"maximum":400,"default":150}},"required":["pet_id","language"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"save_share_translations","description":"Store translations you produced for items from list_share_translations, so vets see them without any server-side AI call. Pass the source_hash you were given; if the original changed meanwhile the item is rejected as stale. Keep medicine names, numbers, units and reference ranges exactly as written. The vet can always view the original. Set owner_approved:true only if the owner reviewed the translations.","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"language":{"type":"string","enum":["en","es"]},"owner_approved":{"type":"boolean"},"translations":{"type":"array","minItems":1,"maxItems":200,"items":{"type":"object","properties":{"source_kind":{"type":"string"},"source_id":{"type":"integer"},"field":{"type":"string"},"source_hash":{"type":"string"},"translated_text":{"type":"string","maxLength":4000}},"required":["source_kind","source_id","field","source_hash","translated_text"]}}},"required":["pet_id","language","translations"]}}),
        json!({"name":"record_vital_sign","description":"Record a blood pressure (systolic, optional diastolic, mmHg), resting/sleeping respiratory rate (breaths/min) or heart rate (beats/min) measurement. Use the owner's stated value; do not estimate. measured_days_ago defaults to 0 (today); the server sets the date. source: owner_measured (e.g. counting sleeping breaths at home), owner_relayed_vet (a clinic value the owner reports), or clinic_record (read from a clinic document).","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"kind":{"type":"string","enum":["blood_pressure","resting_respiratory_rate","heart_rate"]},"value":{"type":"number","description":"Systolic mmHg, breaths/min or beats/min."},"diastolic":{"type":"number"},"measured_days_ago":{"type":"integer","minimum":0,"maximum":3650,"default":0},"context":{"type":"string","maxLength":300,"description":"e.g. 'sleeping, at home' or 'Doppler, right forelimb, clinic'."},"source":{"type":"string","enum":["owner_measured","owner_relayed_vet","clinic_record"]},"message":{"type":"string","description":"The owner's original wording."}},"required":["pet_id","kind","value","source","message"]}}),
        json!({"name":"list_vital_signs","description":"List recorded blood pressure, resting respiratory rate and heart rate measurements for a pet, oldest first.","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"}},"required":["pet_id"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"delete_vital_sign","description":"Remove a mistaken vital-sign entry by vital_id from list_vital_signs. Only when the owner asks.","inputSchema":{"type":"object","properties":{"vital_id":{"type":"integer"}},"required":["vital_id"]},"annotations":{"destructiveHint":true}}),
    ]
}

pub async fn call(
    state: &AppState,
    user: &UserAccount,
    name: &str,
    args: &Value,
) -> Option<ToolResult> {
    let result = match name {
        "update_vet_share" => update_vet_share(state, user, args).await,
        "list_share_translations" => list_translations(state, user, args).await,
        "save_share_translations" => save_translations(state, user, args).await,
        "record_vital_sign" => record_vital(state, user, args).await,
        "list_vital_signs" => list_vitals(state, user, args).await,
        "delete_vital_sign" => delete_vital(state, user, args).await,
        _ => return None,
    };
    Some(result)
}

async fn update_vet_share(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let share_id = int(args, "share_id")?;
    if args.get("confirm").and_then(Value::as_bool) != Some(true) {
        return Err(bad(
            "Confirm these consultation details (and any documents or photos to include) with the owner, then call again with confirm:true.",
        ));
    }
    let current = share_data::share_settings(&state.db, user.household_id, share_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| bad("No share with that id in this household."))?;
    let input = settings_from_args(args, Some(&current))?;
    if !share_data::update_share_settings(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        share_id,
        &input,
    )
    .await
    .map_err(internal)?
    {
        return Err(bad(
            "That share has been revoked; create a new one with create_vet_share.",
        ));
    }
    Ok(json!({
        "share_id": share_id,
        "default_language": input.default_lang,
        "consultation_reason": input.consultation_reason,
        "owner_questions": input.owner_questions,
        "consultation_on": input.consultation_on,
        "previous_consultation_on": input.previous_consultation_on,
        "share_lab_originals": input.share_lab_originals,
        "share_photos": input.share_photos,
        "note": "Applied to the live read-only link. Free-text notes stay in the owner's wording unless translations are saved with save_share_translations."
    }))
}

fn lang_arg(args: &Value) -> Result<Lang, (i32, String)> {
    text(args, "language")
        .as_deref()
        .and_then(Lang::parse)
        .ok_or_else(|| bad("language must be en or es."))
}

async fn owned_pet(
    state: &AppState,
    user: &UserAccount,
    args: &Value,
) -> Result<i64, (i32, String)> {
    let pet_id = int(args, "pet_id")?;
    db::get_pet(&state.db, user.household_id, pet_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| bad("That pet is not in this household."))?;
    Ok(pet_id)
}

async fn list_translations(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = owned_pet(state, user, args).await?;
    let lang = lang_arg(args)?;
    let only_missing = args
        .get("only_missing")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(150)
        .clamp(1, 400) as usize;
    let all = share_data::list_translatable(&state.db, user.household_id, pet_id, lang)
        .await
        .map_err(internal)?;
    let total = all.len();
    let items: Vec<_> = all
        .into_iter()
        .filter(|i| !only_missing || i.status != "current")
        .take(limit)
        .collect();
    Ok(json!({
        "language": lang.code(),
        "total_texts": total,
        "items": items,
        "instructions": "Translate each original_text faithfully into the target language. Keep medicine names, numbers, units, lab values and reference ranges unchanged. Do not add interpretation. Show the owner, then call save_share_translations with source_kind, source_id, field and source_hash for each item."
    }))
}

async fn save_translations(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = owned_pet(state, user, args).await?;
    let lang = lang_arg(args)?;
    let items = args
        .get("translations")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && a.len() <= 200)
        .ok_or_else(|| bad("translations must be an array of 1-200 items."))?;
    let mut inputs = Vec::new();
    for item in items {
        inputs.push(TranslationInput {
            source_kind: text(item, "source_kind").ok_or_else(|| bad("source_kind is required"))?,
            source_id: int(item, "source_id")?,
            field: text(item, "field").ok_or_else(|| bad("field is required"))?,
            source_hash: text(item, "source_hash").ok_or_else(|| bad("source_hash is required"))?,
            translated_text: text(item, "translated_text")
                .ok_or_else(|| bad("translated_text is required"))?,
        });
    }
    let provenance = if args.get("owner_approved").and_then(Value::as_bool) == Some(true) {
        "owner_approved"
    } else {
        "assistant"
    };
    let outcome = share_data::save_translations(
        &state.db,
        user.household_id,
        pet_id,
        &user.audit_actor(),
        lang,
        provenance,
        inputs,
    )
    .await
    .map_err(|e| bad(e.to_string()))?;
    Ok(json!({"saved": outcome.saved, "rejected": outcome.rejected, "provenance": provenance}))
}

async fn record_vital(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = owned_pet(state, user, args).await?;
    let days_ago = args
        .get("measured_days_ago")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if !(0..=3650).contains(&days_ago) {
        return Err(bad("measured_days_ago must be 0-3650."));
    }
    let value = args
        .get("value")
        .and_then(Value::as_f64)
        .ok_or_else(|| bad("value must be a number."))?;
    let vital = share_data::record_vital_sign(
        &state.db,
        user.household_id,
        pet_id,
        &user.audit_actor(),
        NewVitalSign {
            kind: text(args, "kind").unwrap_or_default(),
            value,
            diastolic: args.get("diastolic").and_then(Value::as_f64),
            measured_on: Utc::now().date_naive() - Duration::days(days_ago),
            context: text(args, "context"),
            source: text(args, "source").unwrap_or_default(),
            original_wording: text(args, "message").unwrap_or_default(),
        },
    )
    .await
    .map_err(|e| bad(e.to_string()))?;
    Ok(
        json!({"vital": vital, "note": "Stored as recorded. No interpretation or reference interval is applied."}),
    )
}

async fn list_vitals(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = owned_pet(state, user, args).await?;
    let items = share_data::list_vital_signs(&state.db, user.household_id, pet_id)
        .await
        .map_err(internal)?;
    Ok(json!({"items": items}))
}

async fn delete_vital(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let id = int(args, "vital_id")?;
    if !share_data::delete_vital_sign(&state.db, user.household_id, &user.audit_actor(), id)
        .await
        .map_err(internal)?
    {
        return Err(bad(
            "No active vital-sign entry with that id in this household.",
        ));
    }
    Ok(json!({"deleted": true, "vital_id": id}))
}
