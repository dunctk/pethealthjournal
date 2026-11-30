//! Reusable household food library: aliases (household-wide or pet-scoped,
//! any language), explicit unit conversions (pouch, can, scoop, piece),
//! per-pet favourites and recent foods, catalogue versioning, and
//! deterministic alias resolution that never guesses between candidates.
//!
//! Invariants:
//! - Every read and write is household-scoped; pet-scoped data also checks
//!   that the pet belongs to the household.
//! - A conversion is only used when the owner saved it explicitly; there is no
//!   default pouch, can or scoop size.
//! - Changing nutrition, serving or conversion facts creates a new catalogue
//!   version; existing diary entries keep the snapshot they were recorded with.
//! - Resolution returns `unique` only for one exact match. Partial matches are
//!   suggestions that need confirmation; several exact matches are ambiguous.

use anyhow::{Result, anyhow};
use chrono::Utc;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, Statement, TransactionTrait,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::nutrition::{FoodItem, UnitConversion};

pub const MIGRATION_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS food_aliases (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    food_item_id INTEGER NOT NULL REFERENCES food_items(id) ON DELETE CASCADE,
    pet_id INTEGER REFERENCES pets(id) ON DELETE CASCADE,
    alias TEXT NOT NULL,
    alias_norm TEXT NOT NULL,
    language TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_food_aliases_unique
    ON food_aliases(household_id, food_item_id, alias_norm, COALESCE(pet_id, 0));
CREATE INDEX IF NOT EXISTS idx_food_aliases_lookup
    ON food_aliases(household_id, alias_norm);

CREATE TABLE IF NOT EXISTS food_unit_conversions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    food_item_id INTEGER NOT NULL REFERENCES food_items(id) ON DELETE CASCADE,
    unit TEXT NOT NULL,
    amount REAL NOT NULL CHECK(amount > 0),
    base_unit TEXT NOT NULL CHECK(base_unit IN ('g','ml')),
    source TEXT,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE(household_id, food_item_id, unit)
);

CREATE TABLE IF NOT EXISTS pet_food_favorites (
    household_id INTEGER NOT NULL REFERENCES households(id),
    pet_id INTEGER NOT NULL REFERENCES pets(id) ON DELETE CASCADE,
    food_item_id INTEGER NOT NULL REFERENCES food_items(id) ON DELETE CASCADE,
    created_at TEXT NOT NULL,
    PRIMARY KEY(household_id, pet_id, food_item_id)
);

CREATE TABLE IF NOT EXISTS food_item_versions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    food_item_id INTEGER NOT NULL REFERENCES food_items(id) ON DELETE CASCADE,
    version INTEGER NOT NULL,
    snapshot_json TEXT NOT NULL,
    change_note TEXT,
    changed_by TEXT NOT NULL,
    changed_at TEXT NOT NULL,
    UNIQUE(food_item_id, version)
);
"#;

/// Columns added to existing tables (applied with `ensure_column`).
pub const COLUMNS: &[(&str, &str, &str)] = &[
    ("food_items", "version", "INTEGER NOT NULL DEFAULT 1"),
    ("food_items", "nutrition_source_date", "TEXT"),
    ("food_diary_entries", "food_item_version", "INTEGER"),
    (
        "food_diary_entries",
        "snapshot_unit_conversions_json",
        "TEXT",
    ),
    ("food_diary_entries", "resolved_amount", "REAL"),
    ("food_diary_entries", "resolved_unit", "TEXT"),
    ("food_diary_entries", "feeding_session_id", "INTEGER"),
];

pub const MAX_ALIASES_PER_FOOD: usize = 30;
pub const MAX_CONVERSIONS_PER_FOOD: usize = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FoodAlias {
    pub id: i64,
    pub food_item_id: i64,
    pub alias: String,
    /// Only for this pet (e.g. "her usual"); None means household-wide.
    pub pet_id: Option<i64>,
    pub language: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FoodVersion {
    pub version: i64,
    pub change_note: Option<String>,
    pub changed_by: String,
    pub changed_at: String,
    pub snapshot: serde_json::Value,
}

/// Lowercases, folds common accents, drops punctuation and collapses spaces,
/// so "Pollo Renal" and "pollo  renal!" match. Deterministic and local.
pub fn normalize_alias(raw: &str) -> String {
    let folded: String = raw
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c if c.is_alphanumeric() => c,
            _ => ' ',
        })
        .collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clean_alias(raw: &str) -> Result<(String, String)> {
    let alias = raw.trim();
    if alias.is_empty() || alias.chars().count() > 120 {
        return Err(anyhow!("alias must be 1–120 characters."));
    }
    let norm = normalize_alias(alias);
    if norm.is_empty() {
        return Err(anyhow!("alias must contain letters or numbers."));
    }
    Ok((alias.to_owned(), norm))
}

fn clean_language(raw: Option<&str>) -> Result<Option<String>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(l) if l.len() <= 12 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') => {
            Ok(Some(l.to_ascii_lowercase()))
        }
        Some(_) => Err(anyhow!("language must be a short code such as en or es.")),
    }
}

fn alias_from_row(row: &QueryResult) -> Result<FoodAlias> {
    Ok(FoodAlias {
        id: row.try_get("", "id")?,
        food_item_id: row.try_get("", "food_item_id")?,
        alias: row.try_get("", "alias")?,
        pet_id: row.try_get("", "pet_id")?,
        language: row.try_get("", "language")?,
    })
}

fn conversion_from_row(row: &QueryResult) -> Result<UnitConversion> {
    Ok(UnitConversion {
        id: Some(row.try_get("", "id")?),
        unit: row.try_get("", "unit")?,
        amount: row.try_get("", "amount")?,
        base_unit: row.try_get("", "base_unit")?,
        source: row.try_get("", "source")?,
    })
}

pub(crate) async fn load_conversions<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    food_id: i64,
) -> Result<Vec<UnitConversion>> {
    conn.query_all(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT * FROM food_unit_conversions WHERE household_id=? AND food_item_id=? ORDER BY unit ASC",
        [household_id.into(), food_id.into()],
    ))
    .await?
    .iter()
    .map(conversion_from_row)
    .collect()
}

/// Fills aliases and unit conversions for a batch of catalogue foods.
pub(crate) async fn hydrate<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    foods: &mut [FoodItem],
) -> Result<()> {
    if foods.is_empty() {
        return Ok(());
    }
    let ids: BTreeSet<i64> = foods.iter().map(|f| f.id).collect();
    let mut aliases: BTreeMap<i64, Vec<FoodAlias>> = BTreeMap::new();
    for row in conn
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT * FROM food_aliases WHERE household_id=? ORDER BY alias ASC",
            [household_id.into()],
        ))
        .await?
    {
        let alias = alias_from_row(&row)?;
        if ids.contains(&alias.food_item_id) {
            aliases.entry(alias.food_item_id).or_default().push(alias);
        }
    }
    let mut conversions: BTreeMap<i64, Vec<UnitConversion>> = BTreeMap::new();
    for row in conn
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT * FROM food_unit_conversions WHERE household_id=? ORDER BY unit ASC",
            [household_id.into()],
        ))
        .await?
    {
        let food_id: i64 = row.try_get("", "food_item_id")?;
        if ids.contains(&food_id) {
            conversions
                .entry(food_id)
                .or_default()
                .push(conversion_from_row(&row)?);
        }
    }
    for food in foods.iter_mut() {
        food.aliases = aliases.remove(&food.id).unwrap_or_default();
        food.unit_conversions = conversions.remove(&food.id).unwrap_or_default();
    }
    Ok(())
}

async fn pet_in_household<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    pet_id: i64,
) -> Result<bool> {
    Ok(conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT id FROM pets WHERE household_id=? AND id=?",
            [household_id.into(), pet_id.into()],
        ))
        .await?
        .is_some())
}

async fn food_in_household<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    food_id: i64,
) -> Result<bool> {
    Ok(conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT id FROM food_items WHERE household_id=? AND id=?",
            [household_id.into(), food_id.into()],
        ))
        .await?
        .is_some())
}

async fn audit<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    actor: &str,
    action: &str,
    record_type: &str,
    record_id: i64,
    detail: &str,
) -> Result<()> {
    conn.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO audit_events(household_id,actor,action,record_type,record_id,detail,created_at) VALUES(?,?,?,?,?,?,?)",
        [
            household_id.into(),
            actor.into(),
            action.into(),
            record_type.into(),
            record_id.into(),
            detail.into(),
            Utc::now().to_rfc3339().into(),
        ],
    ))
    .await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Aliases
// ---------------------------------------------------------------------------

/// Adds an alias inside an existing transaction. Returns the existing alias
/// when the same alias already exists for that food and scope.
pub(crate) async fn add_alias_in<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    actor: &str,
    food_id: i64,
    alias: &str,
    pet_id: Option<i64>,
    language: Option<&str>,
) -> Result<FoodAlias> {
    let (alias, norm) = clean_alias(alias)?;
    let language = clean_language(language)?;
    if !food_in_household(conn, household_id, food_id).await? {
        return Err(anyhow!("Food #{food_id} not found in this household."));
    }
    if let Some(pid) = pet_id
        && !pet_in_household(conn, household_id, pid).await?
    {
        return Err(anyhow!("Pet not found in this household."));
    }
    if let Some(row) = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT * FROM food_aliases WHERE household_id=? AND food_item_id=? AND alias_norm=? AND COALESCE(pet_id,0)=?",
            [
                household_id.into(),
                food_id.into(),
                norm.clone().into(),
                pet_id.unwrap_or(0).into(),
            ],
        ))
        .await?
    {
        return alias_from_row(&row);
    }
    let count = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT COUNT(*) AS n FROM food_aliases WHERE household_id=? AND food_item_id=?",
            [household_id.into(), food_id.into()],
        ))
        .await?
        .map(|r| r.try_get::<i64>("", "n"))
        .transpose()?
        .unwrap_or(0);
    if count as usize >= MAX_ALIASES_PER_FOOD {
        return Err(anyhow!(
            "A food can have at most {MAX_ALIASES_PER_FOOD} aliases."
        ));
    }
    let row = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO food_aliases(household_id,food_item_id,pet_id,alias,alias_norm,language,created_by,created_at) VALUES(?,?,?,?,?,?,?,?) RETURNING *",
            [
                household_id.into(),
                food_id.into(),
                pet_id.into(),
                alias.clone().into(),
                norm.into(),
                language.into(),
                actor.into(),
                Utc::now().to_rfc3339().into(),
            ],
        ))
        .await?
        .ok_or_else(|| anyhow!("failed to insert alias"))?;
    let saved = alias_from_row(&row)?;
    audit(
        conn,
        household_id,
        actor,
        "food_alias.created",
        "food_item",
        food_id,
        &alias,
    )
    .await?;
    Ok(saved)
}

pub async fn add_alias(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    food_id: i64,
    alias: &str,
    pet_id: Option<i64>,
    language: Option<&str>,
) -> Result<FoodAlias> {
    let tx = db.begin().await?;
    let saved = add_alias_in(&tx, household_id, actor, food_id, alias, pet_id, language).await?;
    tx.commit().await?;
    Ok(saved)
}

pub async fn remove_alias(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    alias_id: i64,
) -> Result<Option<FoodAlias>> {
    let tx = db.begin().await?;
    let Some(row) = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM food_aliases WHERE household_id=? AND id=? RETURNING *",
            [household_id.into(), alias_id.into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let removed = alias_from_row(&row)?;
    audit(
        &tx,
        household_id,
        actor,
        "food_alias.deleted",
        "food_item",
        removed.food_item_id,
        &removed.alias,
    )
    .await?;
    tx.commit().await?;
    Ok(Some(removed))
}

// ---------------------------------------------------------------------------
// Unit conversions (bump the catalogue version: they change calculations)
// ---------------------------------------------------------------------------

pub fn validate_conversion(unit: &str, amount: f64, base_unit: &str) -> Result<(String, String)> {
    let unit = crate::nutrition::normalize_conversion_unit(unit)?;
    if !amount.is_finite() || amount <= 0.0 || amount > crate::nutrition::MAX_QUANTITY {
        return Err(anyhow!(
            "Conversion amount must be a positive finite number up to {}.",
            crate::nutrition::MAX_QUANTITY
        ));
    }
    let base = match crate::nutrition::normalize_unit_public(base_unit).as_str() {
        "g" => "g",
        "ml" => "ml",
        _ => {
            return Err(anyhow!(
                "Conversion base_unit must be g or ml (weigh or read the label; never assume)."
            ));
        }
    };
    Ok((unit, base.to_owned()))
}

pub(crate) async fn upsert_conversion_in<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    actor: &str,
    food_id: i64,
    conversion: &UnitConversion,
) -> Result<()> {
    let (unit, base) =
        validate_conversion(&conversion.unit, conversion.amount, &conversion.base_unit)?;
    let source = conversion
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(300).collect::<String>());
    if !food_in_household(conn, household_id, food_id).await? {
        return Err(anyhow!("Food #{food_id} not found in this household."));
    }
    let existing = load_conversions(conn, household_id, food_id).await?;
    if existing.len() >= MAX_CONVERSIONS_PER_FOOD && !existing.iter().any(|c| c.unit == unit) {
        return Err(anyhow!(
            "A food can have at most {MAX_CONVERSIONS_PER_FOOD} unit conversions."
        ));
    }
    let now = Utc::now().to_rfc3339();
    conn.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        r#"INSERT INTO food_unit_conversions(household_id,food_item_id,unit,amount,base_unit,source,created_by,created_at,updated_at)
           VALUES(?,?,?,?,?,?,?,?,?)
           ON CONFLICT(household_id, food_item_id, unit)
           DO UPDATE SET amount=excluded.amount, base_unit=excluded.base_unit, source=excluded.source, updated_at=excluded.updated_at"#,
        [
            household_id.into(),
            food_id.into(),
            unit.clone().into(),
            conversion.amount.into(),
            base.clone().into(),
            source.into(),
            actor.into(),
            now.clone().into(),
            now.into(),
        ],
    ))
    .await?;
    audit(
        conn,
        household_id,
        actor,
        "food_conversion.saved",
        "food_item",
        food_id,
        &format!(
            "1 {unit} = {} {base}",
            crate::nutrition::fmt_num(conversion.amount)
        ),
    )
    .await?;
    Ok(())
}

pub async fn set_conversion(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    food_id: i64,
    conversion: UnitConversion,
) -> Result<FoodItem> {
    let tx = db.begin().await?;
    upsert_conversion_in(&tx, household_id, actor, food_id, &conversion).await?;
    let food = bump_version_in(&tx, household_id, actor, food_id, "unit conversion saved").await?;
    tx.commit().await?;
    Ok(food)
}

pub async fn remove_conversion(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    conversion_id: i64,
) -> Result<Option<FoodItem>> {
    let tx = db.begin().await?;
    let Some(row) = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM food_unit_conversions WHERE household_id=? AND id=? RETURNING food_item_id, unit",
            [household_id.into(), conversion_id.into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let food_id: i64 = row.try_get("", "food_item_id")?;
    let unit: String = row.try_get("", "unit")?;
    audit(
        &tx,
        household_id,
        actor,
        "food_conversion.deleted",
        "food_item",
        food_id,
        &unit,
    )
    .await?;
    let food =
        bump_version_in(&tx, household_id, actor, food_id, "unit conversion removed").await?;
    tx.commit().await?;
    Ok(Some(food))
}

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

/// Records the current state of a food as version `food.version`.
pub(crate) async fn record_version_in<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    actor: &str,
    food: &FoodItem,
    note: &str,
) -> Result<()> {
    let snapshot = serde_json::json!({
        "nutrition": food.to_snapshot(),
        "nutrition_source_date": food.nutrition_source_date,
    });
    conn.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT OR REPLACE INTO food_item_versions(household_id,food_item_id,version,snapshot_json,change_note,changed_by,changed_at) VALUES(?,?,?,?,?,?,?)",
        [
            household_id.into(),
            food.id.into(),
            food.version.into(),
            snapshot.to_string().into(),
            note.into(),
            actor.into(),
            Utc::now().to_rfc3339().into(),
        ],
    ))
    .await?;
    Ok(())
}

/// Increments a food's version and records the new state.
pub(crate) async fn bump_version_in<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    actor: &str,
    food_id: i64,
    note: &str,
) -> Result<FoodItem> {
    conn.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE food_items SET version=version+1, updated_at=? WHERE household_id=? AND id=?",
        [
            Utc::now().to_rfc3339().into(),
            household_id.into(),
            food_id.into(),
        ],
    ))
    .await?;
    let food = crate::nutrition::get_food_in(conn, household_id, food_id)
        .await?
        .ok_or_else(|| anyhow!("Food #{food_id} not found in this household."))?;
    record_version_in(conn, household_id, actor, &food, note).await?;
    Ok(food)
}

pub async fn list_versions(
    db: &DatabaseConnection,
    household_id: i64,
    food_id: i64,
    limit: u64,
) -> Result<Vec<FoodVersion>> {
    db.query_all(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT * FROM food_item_versions WHERE household_id=? AND food_item_id=? ORDER BY version DESC LIMIT ?",
        [household_id.into(), food_id.into(), limit.clamp(1, 100).into()],
    ))
    .await?
    .into_iter()
    .map(|row| {
        let raw: String = row.try_get("", "snapshot_json")?;
        Ok(FoodVersion {
            version: row.try_get("", "version")?,
            change_note: row.try_get("", "change_note")?,
            changed_by: row.try_get("", "changed_by")?,
            changed_at: row.try_get("", "changed_at")?,
            snapshot: serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null),
        })
    })
    .collect()
}

// ---------------------------------------------------------------------------
// Per-pet favourites and recent foods
// ---------------------------------------------------------------------------

pub async fn set_pet_favorite(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    pet_id: i64,
    food_id: i64,
    favorite: bool,
) -> Result<bool> {
    if !pet_in_household(db, household_id, pet_id).await? {
        return Err(anyhow!("Pet not found in this household."));
    }
    if !food_in_household(db, household_id, food_id).await? {
        return Err(anyhow!("Food #{food_id} not found in this household."));
    }
    let tx = db.begin().await?;
    if favorite {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT OR IGNORE INTO pet_food_favorites(household_id,pet_id,food_item_id,created_at) VALUES(?,?,?,?)",
            [
                household_id.into(),
                pet_id.into(),
                food_id.into(),
                Utc::now().to_rfc3339().into(),
            ],
        ))
        .await?;
    } else {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "DELETE FROM pet_food_favorites WHERE household_id=? AND pet_id=? AND food_item_id=?",
            [household_id.into(), pet_id.into(), food_id.into()],
        ))
        .await?;
    }
    audit(
        &tx,
        household_id,
        actor,
        if favorite {
            "food_favorite.added"
        } else {
            "food_favorite.removed"
        },
        "pet",
        pet_id,
        &format!("food #{food_id}"),
    )
    .await?;
    tx.commit().await?;
    Ok(favorite)
}

#[derive(Clone, Debug, Serialize)]
pub struct PetFoodChoice {
    pub food: FoodItem,
    pub pet_favorite: bool,
    pub last_logged_on: Option<String>,
    pub logs_last_30_days: i64,
}

/// Library foods ordered for one pet: this pet's favourites, then recently
/// logged foods, then household-pinned foods, then the rest by name.
pub async fn list_pet_foods(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    limit: u64,
) -> Result<Vec<PetFoodChoice>> {
    let since = (Utc::now().date_naive() - chrono::Duration::days(29))
        .format("%Y-%m-%d")
        .to_string();
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"SELECT f.*,
                  (SELECT 1 FROM pet_food_favorites p WHERE p.household_id=f.household_id AND p.pet_id=? AND p.food_item_id=f.id) AS pet_fav,
                  (SELECT MAX(e.fed_on) FROM food_diary_entries e WHERE e.household_id=f.household_id AND e.pet_id=? AND e.food_item_id=f.id AND e.status='active') AS last_logged_on,
                  (SELECT COUNT(*) FROM food_diary_entries e WHERE e.household_id=f.household_id AND e.pet_id=? AND e.food_item_id=f.id AND e.status='active' AND e.fed_on>=?) AS logs_30d
               FROM food_items f
               WHERE f.household_id=? AND f.archived=0
               ORDER BY pet_fav IS NULL, last_logged_on IS NULL, last_logged_on DESC, f.is_favorite DESC, f.name ASC
               LIMIT ?"#,
            [
                pet_id.into(),
                pet_id.into(),
                pet_id.into(),
                since.into(),
                household_id.into(),
                limit.clamp(1, 200).into(),
            ],
        ))
        .await?;
    let mut choices = Vec::with_capacity(rows.len());
    let mut foods = Vec::with_capacity(rows.len());
    for row in rows {
        let pet_fav: Option<i64> = row.try_get("", "pet_fav")?;
        let last: Option<String> = row.try_get("", "last_logged_on")?;
        let logs: i64 = row.try_get("", "logs_30d")?;
        choices.push((pet_fav.is_some(), last, logs));
        foods.push(crate::nutrition::food_item_from_row(row)?);
    }
    hydrate(db, household_id, &mut foods).await?;
    Ok(foods
        .into_iter()
        .zip(choices)
        .map(
            |(food, (pet_favorite, last_logged_on, logs_last_30_days))| PetFoodChoice {
                food,
                pet_favorite,
                last_logged_on,
                logs_last_30_days,
            },
        )
        .collect())
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct FoodCandidate {
    pub food_id: i64,
    pub display_name: String,
    pub matched_on: String,
    pub pet_favorite: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct FoodResolution {
    /// `unique`, `ambiguous`, `needs_confirmation` (partial matches only) or
    /// `not_found`.
    pub status: String,
    pub query: String,
    pub food: Option<FoodItem>,
    pub candidates: Vec<FoodCandidate>,
    pub message: String,
}

/// Resolves a name or alias to one library food. Exact matches on name,
/// brand+name, full display name or alias (household-wide, or scoped to
/// `pet_id`) count; a unique exact match is returned. Otherwise candidates are
/// listed for the owner to choose; nothing is picked by guesswork.
pub async fn resolve_food(
    db: &DatabaseConnection,
    household_id: i64,
    query: &str,
    pet_id: Option<i64>,
) -> Result<FoodResolution> {
    let q = normalize_alias(query);
    if q.is_empty() {
        return Err(anyhow!("query must contain letters or numbers."));
    }
    if let Some(pid) = pet_id
        && !pet_in_household(db, household_id, pid).await?
    {
        return Err(anyhow!("Pet not found in this household."));
    }
    let mut foods =
        crate::nutrition::list_foods(db, household_id, None, None, false, false, 200).await?;
    // list_foods hydrates already; keep only fields we need.
    let favorites: BTreeSet<i64> = match pet_id {
        Some(pid) => db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "SELECT food_item_id FROM pet_food_favorites WHERE household_id=? AND pet_id=?",
                [household_id.into(), pid.into()],
            ))
            .await?
            .into_iter()
            .filter_map(|r| r.try_get::<i64>("", "food_item_id").ok())
            .collect(),
        None => BTreeSet::new(),
    };
    let mut exact: BTreeMap<i64, String> = BTreeMap::new();
    let mut partial: BTreeMap<i64, String> = BTreeMap::new();
    for food in &foods {
        let mut names: Vec<(String, String)> = vec![
            (normalize_alias(&food.name), "name".into()),
            (normalize_alias(&food.display_name()), "full name".into()),
        ];
        if let Some(brand) = food.brand.as_deref() {
            names.push((
                normalize_alias(&format!("{brand} {}", food.name)),
                "brand and name".into(),
            ));
        }
        for alias in &food.aliases {
            if alias.pet_id.is_none() || alias.pet_id == pet_id {
                names.push((
                    normalize_alias(&alias.alias),
                    format!("alias '{}'", alias.alias),
                ));
            }
        }
        if let Some((_, how)) = names.iter().find(|(n, _)| *n == q) {
            exact.insert(food.id, how.clone());
        } else if let Some((_, how)) = names.iter().find(|(n, _)| {
            n.contains(&q) || (q.len() >= 4 && q.contains(n.as_str()) && n.len() >= 4)
        }) {
            partial.insert(food.id, how.clone());
        }
    }
    let candidate = |id: i64, how: &str, foods: &[FoodItem]| -> Option<FoodCandidate> {
        foods.iter().find(|f| f.id == id).map(|f| FoodCandidate {
            food_id: f.id,
            display_name: f.display_name(),
            matched_on: how.to_owned(),
            pet_favorite: favorites.contains(&f.id),
        })
    };
    let query = query.trim().to_owned();
    if exact.len() == 1 {
        let (id, how) = exact.into_iter().next().unwrap_or_default();
        let idx = foods.iter().position(|f| f.id == id);
        let food = idx.map(|i| foods.swap_remove(i));
        let name = food
            .as_ref()
            .map(FoodItem::display_name)
            .unwrap_or_default();
        return Ok(FoodResolution {
            status: "unique".into(),
            query,
            food,
            candidates: Vec::new(),
            message: format!("Matched {name} by {how}."),
        });
    }
    if exact.len() > 1 {
        let candidates = exact
            .iter()
            .filter_map(|(id, how)| candidate(*id, how, &foods))
            .collect();
        return Ok(FoodResolution {
            status: "ambiguous".into(),
            query,
            food: None,
            candidates,
            message: "Several library foods match exactly. Ask the owner which one, then use its food_item_id.".into(),
        });
    }
    if !partial.is_empty() {
        let candidates = partial
            .iter()
            .filter_map(|(id, how)| candidate(*id, how, &foods))
            .collect();
        return Ok(FoodResolution {
            status: "needs_confirmation".into(),
            query,
            food: None,
            candidates,
            message: "Only partial matches. Confirm the food with the owner (and consider add_food_alias) before logging.".into(),
        });
    }
    Ok(FoodResolution {
        status: "not_found".into(),
        query,
        food: None,
        candidates: Vec::new(),
        message: "No library food matches. Ask the owner, then add_food (nutrition may stay unknown) or log an ad-hoc food_name.".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alias_normalisation_folds_case_accents_and_punctuation() {
        assert_eq!(normalize_alias("  Pollo  Renal! "), "pollo renal");
        assert_eq!(normalize_alias("Paté de Atún"), "pate de atun");
        assert_eq!(normalize_alias("her usual"), "her usual");
        assert_eq!(normalize_alias("!!!"), "");
    }

    #[test]
    fn conversions_require_explicit_mass_or_volume() {
        assert!(validate_conversion("pouch", 100.0, "g").is_ok());
        assert!(validate_conversion("pouches", 85.0, "grams").is_ok());
        assert_eq!(
            validate_conversion("Pouches", 85.0, "g").unwrap().0,
            "pouch"
        );
        assert!(
            validate_conversion("g", 1.0, "g").is_err(),
            "physical units already convert"
        );
        assert!(validate_conversion("scoop", 0.0, "g").is_err());
        assert!(validate_conversion("scoop", f64::NAN, "g").is_err());
        assert!(validate_conversion("scoop", 10.0, "kcal").is_err());
    }
}
