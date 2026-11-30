//! MCP tools for the reusable food library (aliases, unit conversions,
//! per-pet favourites, versions, resolution) and weigh-in / weigh-out feeding
//! sessions with bowls. Deterministic writes only; no server-side model call.

use chrono::{Duration, Utc};
use serde_json::{Value, json};

use crate::{
    AppState, db,
    domain::UserAccount,
    feeding_sessions::{
        self as fs, AddMeasurement, BowlInput, CloseSession, CorrectSession, FoodChoice,
        OpenSession, Reading, TareChoice,
    },
    food_library,
    nutrition::UnitConversion,
};

type ToolResult = Result<Value, (i32, String)>;

fn bad(message: impl Into<String>) -> (i32, String) {
    (-32602, message.into())
}
fn internal(error: impl std::fmt::Display) -> (i32, String) {
    (-32603, error.to_string())
}
fn user_err(error: anyhow::Error) -> (i32, String) {
    (-32602, error.to_string())
}
fn int(args: &Value, key: &str) -> Result<i64, (i32, String)> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| bad(format!("{key} must be an integer.")))
}
fn opt_int(args: &Value, key: &str) -> Option<i64> {
    args.get(key).and_then(Value::as_i64)
}
fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned)
}
fn num(args: &Value, key: &str) -> Result<Option<f64>, (i32, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .map(Some)
            .ok_or_else(|| bad(format!("{key} must be a finite number."))),
    }
}
fn flag(args: &Value, key: &str) -> bool {
    args.get(key).and_then(Value::as_bool).unwrap_or(false)
}

pub fn string_list(args: &Value, key: &str) -> Result<Vec<String>, (i32, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(ToOwned::to_owned)
                    .ok_or_else(|| bad(format!("{key} must be an array of strings.")))
            })
            .collect(),
        Some(_) => Err(bad(format!("{key} must be an array of strings."))),
    }
}

pub fn conversion_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "unit": {"type": "string", "maxLength": 40, "description": "e.g. pouch, can, tray, scoop, piece, treat."},
            "amount": {"type": "number", "exclusiveMinimum": 0, "description": "Weight or volume of ONE unit, from the label or weighed."},
            "base_unit": {"type": "string", "enum": ["g", "ml"]},
            "source": {"type": "string", "maxLength": 300, "description": "e.g. 'pouch label', 'weighed on kitchen scale'."}
        },
        "required": ["unit", "amount", "base_unit"]
    })
}

fn conversion_from(v: &Value) -> Result<UnitConversion, (i32, String)> {
    Ok(UnitConversion {
        id: None,
        unit: text(v, "unit").ok_or_else(|| bad("Each conversion needs a unit."))?,
        amount: num(v, "amount")?.ok_or_else(|| bad("Each conversion needs an amount."))?,
        base_unit: text(v, "base_unit")
            .ok_or_else(|| bad("Each conversion needs base_unit g or ml."))?,
        source: text(v, "source"),
    })
}

pub fn conversions_arg(args: &Value) -> Result<Vec<UnitConversion>, (i32, String)> {
    match args.get("unit_conversions") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(conversion_from).collect(),
        Some(_) => Err(bad("unit_conversions must be an array.")),
    }
}

async fn owned_pet(state: &AppState, user: &UserAccount, pet_id: i64) -> Result<(), (i32, String)> {
    db::get_pet(&state.db, user.household_id, pet_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| bad("That pet is not in this household."))?;
    Ok(())
}

/// Resolves a food_ref to one food id or fails with the candidates.
pub async fn resolve_unique_food(
    state: &AppState,
    user: &UserAccount,
    food_ref: &str,
    pet_id: i64,
) -> Result<i64, (i32, String)> {
    let res = food_library::resolve_food(&state.db, user.household_id, food_ref, Some(pet_id))
        .await
        .map_err(user_err)?;
    match (&res.food, res.status.as_str()) {
        (Some(food), "unique") => Ok(food.id),
        _ => {
            let options = res
                .candidates
                .iter()
                .map(|c| format!("#{} {} ({})", c.food_id, c.display_name, c.matched_on))
                .collect::<Vec<_>>()
                .join("; ");
            Err(bad(format!(
                "food_ref '{food_ref}' is {}: {}{}",
                res.status.replace('_', " "),
                res.message,
                if options.is_empty() {
                    String::new()
                } else {
                    format!(" Candidates: {options}.")
                }
            )))
        }
    }
}

pub async fn list_pet_foods(
    state: &AppState,
    user: &UserAccount,
    pet_id: i64,
    args: &Value,
) -> ToolResult {
    owned_pet(state, user, pet_id).await?;
    let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50);
    let mut choices = food_library::list_pet_foods(&state.db, user.household_id, pet_id, 200)
        .await
        .map_err(internal)?;
    if let Some(q) = text(args, "query").map(|q| food_library::normalize_alias(&q)) {
        choices.retain(|c| {
            food_library::normalize_alias(&c.food.display_name()).contains(&q)
                || c.food
                    .aliases
                    .iter()
                    .any(|a| food_library::normalize_alias(&a.alias).contains(&q))
        });
    }
    if let Some(cat) = text(args, "category") {
        choices.retain(|c| c.food.category == cat);
    }
    if flag(args, "favorites_only") {
        choices.retain(|c| c.pet_favorite);
    }
    choices.truncate(limit.clamp(1, 200) as usize);
    let count = choices.len();
    Ok(json!({"pet_id": pet_id, "items": choices, "count": count}))
}

fn reading(args: &Value, gross: &str, net: &str) -> Result<Reading, (i32, String)> {
    Ok(Reading {
        gross_g: num(args, gross)?,
        net_g: num(args, net)?,
    })
}

/// Server-side observation time from `observed_minutes_ago` or an explicit
/// owner-stated `observed_at` (RFC3339).
fn observed(args: &Value) -> Result<Option<String>, (i32, String)> {
    if let Some(mins) = args.get("observed_minutes_ago").and_then(Value::as_i64) {
        if !(0..=2880).contains(&mins) {
            return Err(bad("observed_minutes_ago must be 0 to 2880."));
        }
        return Ok(Some((Utc::now() - Duration::minutes(mins)).to_rfc3339()));
    }
    Ok(text(args, "observed_at"))
}

fn food_choice(args: &Value) -> FoodChoice {
    FoodChoice {
        food_item_id: opt_int(args, "food_item_id"),
        food_ref: text(args, "food_ref"),
        food_name: text(args, "food_name"),
    }
}

async fn session_ref(
    state: &AppState,
    user: &UserAccount,
    args: &Value,
) -> Result<fs::FeedingSession, (i32, String)> {
    let pet_id = opt_int(args, "pet_id");
    if let Some(pid) = pet_id {
        owned_pet(state, user, pid).await?;
    }
    fs::resolve_open_session(
        &state.db,
        user.household_id,
        opt_int(args, "session_id"),
        pet_id,
        opt_int(args, "bowl_id"),
        text(args, "bowl").as_deref(),
    )
    .await
    .map_err(user_err)
}

fn view_json(view: &fs::SessionView) -> Value {
    json!({
        "session": view.session,
        "pet_name": view.pet_name,
        "foods": view.food_names(),
        "measurements": view.measurements,
        "totals": view.totals,
        "totals_error": view.totals_error,
        "diary_entry_ids": view.diary_entry_ids,
        "summary": view.session.summary_label(),
    })
}

pub fn tools() -> Vec<Value> {
    let weigh = |extra: Value| -> Value {
        let mut props = json!({
            "session_id": {"type":"integer","description":"Omit to use the single open session for pet_id and/or bowl."},
            "pet_id": {"type":"integer"},
            "bowl_id": {"type":"integer"},
            "bowl": {"type":"string","maxLength":80,"description":"Bowl name or alias."},
            "observed_minutes_ago": {"type":"integer","minimum":0,"maximum":2880,"description":"When the owner weighed it, if not just now."},
            "original_wording": {"type":"string","maxLength":2000},
            "idempotency_key": {"type":"string","maxLength":120}
        });
        if let (Some(p), Some(e)) = (props.as_object_mut(), extra.as_object()) {
            for (k, v) in e {
                p.insert(k.clone(), v.clone());
            }
        }
        props
    };
    vec![
        json!({"name":"get_food","description":"Get one library food with aliases, unit conversions, current version and recent version history.","inputSchema":{"type":"object","properties":{"food_id":{"type":"integer"},"versions":{"type":"integer","minimum":0,"maximum":50,"default":5}},"required":["food_id"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"resolve_food","description":"Resolve an owner's name for a food ('her usual renal food', 'pollo renal') to one library food. status unique = safe to log with its id; ambiguous or needs_confirmation = ask the owner which candidate; not_found = ask, then add_food. Pet-scoped aliases apply when pet_id is given.","inputSchema":{"type":"object","properties":{"query":{"type":"string","maxLength":120},"pet_id":{"type":"integer"}},"required":["query"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"add_food_alias","description":"Save another name for a library food (any language). Set pet_id for a name that only means this food for one pet, e.g. 'her usual'.","inputSchema":{"type":"object","properties":{"food_id":{"type":"integer"},"alias":{"type":"string","maxLength":120},"pet_id":{"type":"integer"},"language":{"type":"string","maxLength":12,"description":"e.g. en, es"}},"required":["food_id","alias"]}}),
        json!({"name":"remove_food_alias","description":"Remove a food alias by alias id (from get_food).","inputSchema":{"type":"object","properties":{"alias_id":{"type":"integer"}},"required":["alias_id"]},"annotations":{"destructiveHint":true}}),
        json!({"name":"set_food_unit_conversion","description":"Save or change an explicit conversion for one food, e.g. 1 pouch = 100 g (label) or 1 scoop = 12 g (weighed). Creates a new food version; past diary entries keep their old snapshot. Never guess a size.","inputSchema":{"type":"object","properties":{"food_id":{"type":"integer"},"unit":{"type":"string","maxLength":40},"amount":{"type":"number","exclusiveMinimum":0},"base_unit":{"type":"string","enum":["g","ml"]},"source":{"type":"string","maxLength":300}},"required":["food_id","unit","amount","base_unit"]}}),
        json!({"name":"remove_food_unit_conversion","description":"Remove a unit conversion by conversion id (from get_food). Creates a new food version.","inputSchema":{"type":"object","properties":{"conversion_id":{"type":"integer"}},"required":["conversion_id"]},"annotations":{"destructiveHint":true}}),
        json!({"name":"set_pet_food_favorite","description":"Mark or unmark a library food as one of this pet's usual foods (shown first for quick logging).","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"food_id":{"type":"integer"},"favorite":{"type":"boolean","default":true}},"required":["pet_id","food_id"]}}),
        json!({"name":"list_bowls","description":"List the household's feeding bowls with saved empty (tare) weights, when they were weighed, aliases and assigned pet.","inputSchema":{"type":"object","properties":{"include_archived":{"type":"boolean","default":false}}},"annotations":{"readOnlyHint":true}}),
        json!({"name":"upsert_bowl","description":"Create a bowl (omit bowl_id) or update one: name, aliases, empty weight in grams (the server records when it was weighed), assigned pet, archive. Names and aliases must be unique.","inputSchema":{"type":"object","properties":{"bowl_id":{"type":"integer"},"name":{"type":"string","maxLength":80},"aliases":{"type":"array","maxItems":20,"items":{"type":"string","maxLength":80}},"empty_weight_g":{"type":["number","null"],"minimum":0},"assigned_pet_id":{"type":["integer","null"]},"notes":{"type":"string","maxLength":500},"archived":{"type":"boolean"}}}}),
        json!({"name":"open_feeding_session","description":"Start a weigh-in feeding session: one pet, one identified food, a bowl, and the starting weight. Give gross_g (bowl + food) with tare_g (bowl weighed empty now) or use_saved_bowl_tare:true, or give net_g if the scale was zeroed with the bowl on it. Nothing counts as eaten until close_feeding_session.","inputSchema":{"type":"object","properties":{
            "pet_id":{"type":"integer"},"bowl_id":{"type":"integer"},"bowl":{"type":"string","maxLength":80},
            "food_item_id":{"type":"integer"},"food_ref":{"type":"string","maxLength":120,"description":"Library name/alias; must be unique."},"food_name":{"type":"string","maxLength":140,"description":"Ad-hoc food (calories unknown)."},
            "tare_g":{"type":"number","minimum":0},"use_saved_bowl_tare":{"type":"boolean","default":false},"save_tare_to_bowl":{"type":"boolean","default":false},
            "gross_g":{"type":"number","minimum":0},"net_g":{"type":"number","minimum":0},
            "fed_on":{"type":"string","description":"YYYY-MM-DD day the food was offered (defaults to today)."},
            "observed_minutes_ago":{"type":"integer","minimum":0,"maximum":2880},
            "device_id":{"type":"string","maxLength":120,"description":"Optional smart-scale/device id."},
            "original_wording":{"type":"string","maxLength":2000},"idempotency_key":{"type":"string","maxLength":120}
        },"required":["pet_id","original_wording"]}}),
        json!({"name":"list_feeding_sessions","description":"List feeding sessions (default: open) for the household or one pet, with measurements and replayed totals.","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"status":{"type":"string","enum":["open","closed","cancelled","any"],"default":"open"},"limit":{"type":"integer","minimum":1,"maximum":50,"default":10}}},"annotations":{"readOnlyHint":true}}),
        json!({"name":"get_feeding_session","description":"Get one feeding session with measurements, totals and resulting diary entry ids.","inputSchema":{"type":"object","properties":{"session_id":{"type":"integer"}},"required":["session_id"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"add_feeding_measurement","description":"Add a weighing to an open session. kind interim = a check (never adds to totals); top_up = food added (amount_g weighed separately, or before_/after readings; optional different food makes a mixed bowl); removed = food taken out or spilled (amount_g). A reading higher than possible is rejected: ask whether food was added.","inputSchema":{"type":"object","properties":weigh(json!({
            "kind":{"type":"string","enum":["interim","top_up","removed"]},
            "gross_g":{"type":"number","minimum":0},"net_g":{"type":"number","minimum":0},
            "amount_g":{"type":"number","minimum":0},
            "before_gross_g":{"type":"number","minimum":0},"before_net_g":{"type":"number","minimum":0},
            "food_item_id":{"type":"integer"},"food_ref":{"type":"string"},"food_name":{"type":"string"},
            "notes":{"type":"string","maxLength":1000},"device_id":{"type":"string","maxLength":120}
        })),"required":["kind"]}}),
        json!({"name":"close_feeding_session","description":"Close an open session with the leftover weight (gross_g bowl + leftovers, or net_g). The server computes offered, leftover and estimated disappearance, writes the diary entry dated on the day food was offered, and calories only where the food's energy density is known. attribution: single_pet (default), shared_unattributed or unknown (intake then stays unknown). leftover_disposition: discarded, retained or unknown.","inputSchema":{"type":"object","properties":weigh(json!({
            "gross_g":{"type":"number","minimum":0},"net_g":{"type":"number","minimum":0},
            "leftover_disposition":{"type":"string","enum":["discarded","retained","unknown"],"default":"discarded"},
            "attribution":{"type":"string","enum":["single_pet","shared_unattributed","unknown"],"default":"single_pet"},
            "notes":{"type":"string","maxLength":1000},"device_id":{"type":"string","maxLength":120}
        }))}}),
        json!({"name":"correct_feeding_session","description":"Correct a session on the owner's request: a measurement's reading/amount (measurement_id), remove a mistaken interim/top-up/removed weighing (delete_measurement), the tare, attribution, disposition or date. Everything is re-validated; a closed session's diary entry is recomputed.","inputSchema":{"type":"object","properties":{
            "session_id":{"type":"integer"},"measurement_id":{"type":"integer"},"gross_g":{"type":"number","minimum":0},"net_g":{"type":"number","minimum":0},"amount_g":{"type":"number","minimum":0},
            "delete_measurement":{"type":"boolean","default":false},"tare_g":{"type":"number","minimum":0},
            "attribution":{"type":"string","enum":["single_pet","shared_unattributed","unknown"]},
            "leftover_disposition":{"type":"string","enum":["discarded","retained","unknown"]},
            "fed_on":{"type":"string"},"reason":{"type":"string","maxLength":500}
        },"required":["session_id"]},"annotations":{"destructiveHint":true}}),
        json!({"name":"reopen_feeding_session","description":"Undo a close or cancel: removes the session's diary entries and leftover weighing so it is open again.","inputSchema":{"type":"object","properties":{"session_id":{"type":"integer"}},"required":["session_id"]},"annotations":{"destructiveHint":true}}),
        json!({"name":"cancel_feeding_session","description":"Abandon an open session started by mistake. Nothing is recorded as eaten.","inputSchema":{"type":"object","properties":{"session_id":{"type":"integer"},"reason":{"type":"string","maxLength":500}},"required":["session_id"]},"annotations":{"destructiveHint":true}}),
    ]
}

pub async fn call(
    state: &AppState,
    user: &UserAccount,
    name: &str,
    args: &Value,
) -> Option<ToolResult> {
    let result = match name {
        "get_food" => get_food(state, user, args).await,
        "resolve_food" => resolve_food(state, user, args).await,
        "add_food_alias" => add_alias(state, user, args).await,
        "remove_food_alias" => remove_alias(state, user, args).await,
        "set_food_unit_conversion" => set_conversion(state, user, args).await,
        "remove_food_unit_conversion" => remove_conversion(state, user, args).await,
        "set_pet_food_favorite" => set_favorite(state, user, args).await,
        "list_bowls" => list_bowls(state, user, args).await,
        "upsert_bowl" => upsert_bowl(state, user, args).await,
        "open_feeding_session" => open_session(state, user, args).await,
        "list_feeding_sessions" => list_sessions(state, user, args).await,
        "get_feeding_session" => get_session(state, user, args).await,
        "add_feeding_measurement" => add_measurement(state, user, args).await,
        "close_feeding_session" => close_session(state, user, args).await,
        "correct_feeding_session" => correct_session(state, user, args).await,
        "reopen_feeding_session" => {
            match fs::reopen_session(
                &state.db,
                user.household_id,
                &user.audit_actor(),
                match int(args, "session_id") {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                },
            )
            .await
            {
                Ok(v) => Ok(view_json(&v)),
                Err(e) => Err(user_err(e)),
            }
        }
        "cancel_feeding_session" => {
            let sid = match int(args, "session_id") {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            fs::cancel_session(
                &state.db,
                user.household_id,
                &user.audit_actor(),
                sid,
                text(args, "reason").as_deref(),
            )
            .await
            .map(|v| view_json(&v))
            .map_err(user_err)
        }
        _ => return None,
    };
    Some(result)
}

async fn get_food(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let food_id = int(args, "food_id")?;
    let food = crate::nutrition::get_food(&state.db, user.household_id, food_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| bad("Food item not found in this household."))?;
    let n = args.get("versions").and_then(Value::as_u64).unwrap_or(5);
    let versions = if n == 0 {
        Vec::new()
    } else {
        food_library::list_versions(&state.db, user.household_id, food_id, n)
            .await
            .map_err(internal)?
    };
    Ok(json!({"food": food, "versions": versions}))
}

async fn resolve_food(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let query = text(args, "query").ok_or_else(|| bad("query is required."))?;
    let res = food_library::resolve_food(
        &state.db,
        user.household_id,
        &query,
        opt_int(args, "pet_id"),
    )
    .await
    .map_err(user_err)?;
    serde_json::to_value(res).map_err(internal)
}

async fn add_alias(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let alias = food_library::add_alias(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        int(args, "food_id")?,
        &text(args, "alias").ok_or_else(|| bad("alias is required."))?,
        opt_int(args, "pet_id"),
        text(args, "language").as_deref(),
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"alias": alias}))
}

async fn remove_alias(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let removed = food_library::remove_alias(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        int(args, "alias_id")?,
    )
    .await
    .map_err(internal)?
    .ok_or_else(|| bad("Alias not found in this household."))?;
    Ok(json!({"removed": removed}))
}

async fn set_conversion(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let food = food_library::set_conversion(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        int(args, "food_id")?,
        conversion_from(args)?,
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"food": food, "historical_snapshots_preserved": true}))
}

async fn remove_conversion(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let food = food_library::remove_conversion(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        int(args, "conversion_id")?,
    )
    .await
    .map_err(user_err)?
    .ok_or_else(|| bad("Conversion not found in this household."))?;
    Ok(json!({"food": food, "historical_snapshots_preserved": true}))
}

async fn set_favorite(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let favorite = args
        .get("favorite")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let pet_id = int(args, "pet_id")?;
    let food_id = int(args, "food_id")?;
    food_library::set_pet_favorite(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        pet_id,
        food_id,
        favorite,
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"pet_id": pet_id, "food_id": food_id, "favorite": favorite}))
}

async fn list_bowls(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let bowls = fs::list_bowls(&state.db, user.household_id, flag(args, "include_archived"))
        .await
        .map_err(internal)?;
    let count = bowls.len();
    Ok(json!({"items": bowls, "count": count}))
}

async fn upsert_bowl(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let input = BowlInput {
        name: text(args, "name"),
        aliases: match args.get("aliases") {
            None => None,
            Some(_) => Some(string_list(args, "aliases")?),
        },
        empty_weight_g: match args.get("empty_weight_g") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(_) => Some(num(args, "empty_weight_g")?),
        },
        assigned_pet_id: match args.get("assigned_pet_id") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(v) => Some(Some(
                v.as_i64()
                    .ok_or_else(|| bad("assigned_pet_id must be an integer."))?,
            )),
        },
        notes: args.get("notes").map(|v| v.as_str().map(ToOwned::to_owned)),
        archived: args.get("archived").and_then(Value::as_bool),
    };
    let bowl = fs::upsert_bowl(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        opt_int(args, "bowl_id"),
        input,
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"bowl": bowl}))
}

async fn open_session(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = int(args, "pet_id")?;
    owned_pet(state, user, pet_id).await?;
    let tare = match (num(args, "tare_g")?, flag(args, "use_saved_bowl_tare")) {
        (Some(_), true) => return Err(bad("Give either tare_g or use_saved_bowl_tare, not both.")),
        (Some(t), false) => TareChoice::Fresh(t),
        (None, true) => TareChoice::SavedBowl,
        (None, false) => TareChoice::None,
    };
    let view = fs::open_session(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        OpenSession {
            pet_id,
            bowl_id: opt_int(args, "bowl_id"),
            bowl_ref: text(args, "bowl"),
            food: food_choice(args),
            tare,
            save_tare_to_bowl: flag(args, "save_tare_to_bowl"),
            initial: reading(args, "gross_g", "net_g")?,
            fed_on: text(args, "fed_on"),
            observed_at: observed(args)?,
            original_wording: text(args, "original_wording")
                .ok_or_else(|| bad("original_wording is required."))?,
            source: "mcp".into(),
            device_id: text(args, "device_id"),
            idempotency_key: text(args, "idempotency_key"),
        },
    )
    .await
    .map_err(user_err)?;
    Ok(view_json(&view))
}

async fn list_sessions(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = opt_int(args, "pet_id");
    if let Some(pid) = pet_id {
        owned_pet(state, user, pid).await?;
    }
    let status = text(args, "status").unwrap_or_else(|| "open".into());
    let views = fs::list_sessions(
        &state.db,
        user.household_id,
        pet_id,
        Some(&status),
        args.get("limit")
            .and_then(Value::as_u64)
            .unwrap_or(10)
            .min(50),
    )
    .await
    .map_err(user_err)?;
    let items: Vec<Value> = views.iter().map(view_json).collect();
    let count = items.len();
    Ok(json!({"items": items, "count": count}))
}

async fn get_session(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let view = fs::get_session(&state.db, user.household_id, int(args, "session_id")?)
        .await
        .map_err(internal)?
        .ok_or_else(|| bad("Feeding session not found in this household."))?;
    Ok(view_json(&view))
}

async fn add_measurement(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let session = session_ref(state, user, args).await?;
    let view = fs::add_measurement(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &session,
        AddMeasurement {
            kind: text(args, "kind").ok_or_else(|| bad("kind is required."))?,
            reading: reading(args, "gross_g", "net_g")?,
            amount_g: num(args, "amount_g")?,
            before: reading(args, "before_gross_g", "before_net_g")?,
            food: food_choice(args),
            observed_at: observed(args)?,
            original_wording: text(args, "original_wording"),
            notes: text(args, "notes"),
            device_id: text(args, "device_id"),
            idempotency_key: text(args, "idempotency_key"),
        },
    )
    .await
    .map_err(user_err)?;
    Ok(view_json(&view))
}

async fn close_session(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    // A retried close finds the (now closed) session by its key.
    if let Some(key) = text(args, "idempotency_key")
        && let Some(view) = fs::session_for_request(&state.db, user.household_id, &key, "close")
            .await
            .map_err(user_err)?
    {
        return Ok(view_json(&view));
    }
    let session = session_ref(state, user, args).await?;
    let view = fs::close_session(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        &session,
        close_input(args)?,
    )
    .await
    .map_err(user_err)?;
    let entries = crate::nutrition::list_food_entries(
        &state.db,
        user.household_id,
        view.session.pet_id,
        crate::nutrition::FoodEntryFilter {
            since: Some(view.session.fed_on.clone()),
            until: Some(view.session.fed_on.clone()),
            limit: 200,
            ..Default::default()
        },
    )
    .await
    .map_err(internal)?;
    let target =
        crate::nutrition::get_active_target(&state.db, user.household_id, view.session.pet_id)
            .await
            .map_err(internal)?;
    let mut out = view_json(&view);
    out["day_summary"] = serde_json::to_value(crate::nutrition::summarize_day(
        &view.session.fed_on,
        &entries.items,
        target.as_ref(),
    ))
    .map_err(internal)?;
    Ok(out)
}

fn close_input(args: &Value) -> Result<CloseSession, (i32, String)> {
    Ok(CloseSession {
        leftover: reading(args, "gross_g", "net_g")?,
        disposition: text(args, "leftover_disposition").unwrap_or_else(|| "discarded".into()),
        attribution: text(args, "attribution").unwrap_or_else(|| "single_pet".into()),
        observed_at: observed(args)?,
        original_wording: text(args, "original_wording"),
        notes: text(args, "notes"),
        device_id: text(args, "device_id"),
        idempotency_key: text(args, "idempotency_key"),
    })
}

async fn correct_session(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let r = reading(args, "gross_g", "net_g")?;
    let view = fs::correct_session(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        int(args, "session_id")?,
        CorrectSession {
            tare_g: num(args, "tare_g")?,
            attribution: text(args, "attribution"),
            leftover_disposition: text(args, "leftover_disposition"),
            fed_on: text(args, "fed_on"),
            measurement_id: opt_int(args, "measurement_id"),
            reading: (!r.is_empty()).then_some(r),
            amount_g: num(args, "amount_g")?,
            delete_measurement: flag(args, "delete_measurement"),
            reason: text(args, "reason"),
        },
    )
    .await
    .map_err(user_err)?;
    Ok(view_json(&view))
}
