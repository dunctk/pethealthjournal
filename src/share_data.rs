//! Data owned by the veterinary share dashboard: per-share consultation
//! settings and document scope, cached free-text translations, and
//! structured vital signs (blood pressure, resting respiratory rate).
//!
//! Translations are never produced by this server. They are supplied by the
//! owner's MCP client or typed by the owner, tied to a hash of the exact
//! source wording, and treated as stale as soon as the source changes.
use std::collections::HashMap;

use anyhow::{Result, anyhow};
use chrono::{DateTime, NaiveDate, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, Statement, TransactionTrait,
};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::i18n::{Lang, Tr};

pub const MIGRATION_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS share_text_translations (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 household_id INTEGER NOT NULL REFERENCES households(id),
 pet_id INTEGER NOT NULL REFERENCES pets(id) ON DELETE CASCADE,
 source_kind TEXT NOT NULL,
 source_id INTEGER NOT NULL,
 field TEXT NOT NULL,
 lang TEXT NOT NULL CHECK(lang IN ('en','es')),
 source_hash TEXT NOT NULL,
 translated_text TEXT NOT NULL,
 provenance TEXT NOT NULL CHECK(provenance IN ('owner_approved','assistant','owner_typed')),
 created_by TEXT NOT NULL,
 created_at TEXT NOT NULL,
 updated_at TEXT NOT NULL,
 UNIQUE(household_id, source_kind, source_id, field, lang)
);
CREATE INDEX IF NOT EXISTS idx_share_translations_pet ON share_text_translations(household_id, pet_id, lang);
CREATE TABLE IF NOT EXISTS vital_signs (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 household_id INTEGER NOT NULL REFERENCES households(id),
 pet_id INTEGER NOT NULL REFERENCES pets(id) ON DELETE CASCADE,
 kind TEXT NOT NULL CHECK(kind IN ('blood_pressure','resting_respiratory_rate','heart_rate')),
 value REAL NOT NULL,
 diastolic REAL,
 unit TEXT NOT NULL,
 measured_on TEXT NOT NULL,
 context TEXT,
 source TEXT NOT NULL CHECK(source IN ('owner_measured','owner_relayed_vet','clinic_record')),
 original_wording TEXT NOT NULL,
 status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','deleted')),
 recorded_by TEXT NOT NULL,
 recorded_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_vital_signs_pet ON vital_signs(household_id, pet_id, kind, measured_on);
"#;

/// Additive columns on `share_grants`. Defaults never broaden the scope of
/// links created before this migration: documents and photos stay unshared.
pub const SHARE_COLUMNS: &[(&str, &str)] = &[
    ("default_lang", "TEXT NOT NULL DEFAULT 'en'"),
    ("notes_lang", "TEXT NOT NULL DEFAULT 'unknown'"),
    ("consultation_reason", "TEXT"),
    ("owner_questions", "TEXT"),
    ("consultation_on", "TEXT"),
    ("previous_consultation_on", "TEXT"),
    ("share_lab_originals", "INTEGER NOT NULL DEFAULT 0"),
    ("share_photos", "INTEGER NOT NULL DEFAULT 0"),
    ("settings_updated_at", "TEXT"),
];

#[derive(Clone, Debug, Serialize, Default)]
pub struct ShareSettings {
    pub default_lang: String,
    /// Language the owner's free-text notes are written in: en, es, mixed, unknown.
    pub notes_lang: String,
    pub consultation_reason: Option<String>,
    pub owner_questions: Vec<String>,
    pub consultation_on: Option<String>,
    pub previous_consultation_on: Option<String>,
    pub share_lab_originals: bool,
    pub share_photos: bool,
}

impl ShareSettings {
    pub fn default_lang(&self) -> Lang {
        Lang::parse(&self.default_lang).unwrap_or(Lang::En)
    }
    pub fn notes_lang(&self) -> Option<Lang> {
        Lang::parse(&self.notes_lang)
    }
    pub fn previous_consultation(&self) -> Option<NaiveDate> {
        self.previous_consultation_on
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
    }
    pub fn consultation(&self) -> Option<NaiveDate> {
        self.consultation_on
            .as_deref()
            .and_then(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").ok())
    }
}

/// Validated settings input from the web form or MCP.
#[derive(Clone, Debug, Default)]
pub struct ShareSettingsInput {
    pub default_lang: String,
    pub notes_lang: String,
    pub consultation_reason: Option<String>,
    pub owner_questions: Vec<String>,
    pub consultation_on: Option<String>,
    pub previous_consultation_on: Option<String>,
    pub share_lab_originals: bool,
    pub share_photos: bool,
}

impl ShareSettingsInput {
    pub fn validate(mut self, today: NaiveDate) -> Result<Self> {
        if Lang::parse(&self.default_lang).is_none() {
            return Err(anyhow!("default language must be en or es"));
        }
        self.default_lang = self.default_lang.to_ascii_lowercase();
        self.notes_lang = self.notes_lang.trim().to_ascii_lowercase();
        if self.notes_lang.is_empty() {
            self.notes_lang = "unknown".into();
        }
        if !["en", "es", "mixed", "unknown"].contains(&self.notes_lang.as_str()) {
            return Err(anyhow!("notes language must be en, es, mixed or unknown"));
        }
        self.consultation_reason = clean(self.consultation_reason, 1200, "consultation reason")?;
        let mut questions = Vec::new();
        for q in self.owner_questions {
            if let Some(q) = clean(Some(q), 400, "question")? {
                questions.push(q);
            }
        }
        if questions.len() > 12 {
            return Err(anyhow!("at most 12 questions"));
        }
        self.owner_questions = questions;
        self.consultation_on = parse_date_opt(self.consultation_on, None, "consultation date")?;
        self.previous_consultation_on = parse_date_opt(
            self.previous_consultation_on,
            Some(today),
            "previous consultation date",
        )?;
        Ok(self)
    }
}

fn clean(value: Option<String>, max: usize, name: &str) -> Result<Option<String>> {
    let Some(value) = value else { return Ok(None) };
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Ok(None);
    }
    if value.chars().count() > max {
        return Err(anyhow!("{name} must be at most {max} characters"));
    }
    Ok(Some(value))
}

fn parse_date_opt(
    value: Option<String>,
    not_after: Option<NaiveDate>,
    name: &str,
) -> Result<Option<String>> {
    let Some(value) = value.filter(|v| !v.trim().is_empty()) else {
        return Ok(None);
    };
    let date = NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
        .map_err(|_| anyhow!("{name} must be YYYY-MM-DD"))?;
    if let Some(limit) = not_after
        && date > limit
    {
        return Err(anyhow!("{name} cannot be in the future"));
    }
    Ok(Some(date.to_string()))
}

fn settings_from_row(row: &QueryResult) -> Result<ShareSettings> {
    let questions: Option<String> = row.try_get("", "owner_questions")?;
    Ok(ShareSettings {
        default_lang: row.try_get("", "default_lang")?,
        notes_lang: row.try_get("", "notes_lang")?,
        consultation_reason: row.try_get("", "consultation_reason")?,
        owner_questions: questions
            .map(|q| {
                q.lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        consultation_on: row.try_get("", "consultation_on")?,
        previous_consultation_on: row.try_get("", "previous_consultation_on")?,
        share_lab_originals: row.try_get::<i64>("", "share_lab_originals")? != 0,
        share_photos: row.try_get::<i64>("", "share_photos")? != 0,
    })
}

/// Settings for one share, household-scoped.
pub async fn share_settings(
    db: &DatabaseConnection,
    household_id: i64,
    share_id: i64,
) -> Result<Option<ShareSettings>> {
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT default_lang,notes_lang,consultation_reason,owner_questions,consultation_on,previous_consultation_on,share_lab_originals,share_photos FROM share_grants WHERE household_id=? AND id=?",
            [household_id.into(), share_id.into()],
        ))
        .await?;
    row.as_ref().map(settings_from_row).transpose()
}

/// Update settings for an active (not revoked) share. Audited. Returns false
/// when the share does not belong to the household or has been revoked.
pub async fn update_share_settings(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    share_id: i64,
    input: &ShareSettingsInput,
) -> Result<bool> {
    let now = Utc::now().to_rfc3339();
    let tx = db.begin().await?;
    let questions = (!input.owner_questions.is_empty()).then(|| input.owner_questions.join("\n"));
    let result = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"UPDATE share_grants SET default_lang=?,notes_lang=?,consultation_reason=?,owner_questions=?,
               consultation_on=?,previous_consultation_on=?,share_lab_originals=?,share_photos=?,settings_updated_at=?
               WHERE household_id=? AND id=? AND revoked_at IS NULL"#,
            [
                input.default_lang.clone().into(),
                input.notes_lang.clone().into(),
                input.consultation_reason.clone().into(),
                questions.into(),
                input.consultation_on.clone().into(),
                input.previous_consultation_on.clone().into(),
                (input.share_lab_originals as i64).into(),
                (input.share_photos as i64).into(),
                now.clone().into(),
                household_id.into(),
                share_id.into(),
            ],
        ))
        .await?;
    if result.rows_affected() == 1 {
        let scope = format!(
            "lang={} lab_originals={} photos={}",
            input.default_lang, input.share_lab_originals, input.share_photos
        );
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO audit_events(household_id,actor,action,record_type,record_id,detail,created_at) VALUES(?,?,?,?,?,?,?)",
            [
                household_id.into(),
                actor.into(),
                "share.settings_updated".into(),
                "share_grant".into(),
                share_id.into(),
                scope.into(),
                now.into(),
            ],
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

// ---------------------------------------------------------------------------
// Translations
// ---------------------------------------------------------------------------

/// Free-text fields that may carry a cached translation. Structured values,
/// drug names, lab values, units and reference intervals are never listed.
pub const TRANSLATABLE: &[(&str, &str)] = &[
    ("event", "raw_input"),
    ("event", "summary"),
    ("case", "title"),
    ("case", "presenting_concern"),
    ("case_update", "original_wording"),
    ("hypothesis", "label"),
    ("hypothesis", "rationale"),
    ("prescription", "instructions"),
    ("prescription", "raw_input"),
    ("food", "original_wording"),
    ("food", "notes"),
    ("share", "consultation_reason"),
    ("share", "owner_questions"),
    ("vital", "context"),
    ("weight", "note"),
];

pub fn source_hash(text: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(text.trim().as_bytes()));
    digest[..20].to_owned()
}

#[derive(Clone, Debug, Serialize)]
pub struct StoredTranslation {
    pub source_kind: String,
    pub source_id: i64,
    pub field: String,
    pub lang: String,
    pub source_hash: String,
    pub translated_text: String,
    pub provenance: String,
    pub updated_at: String,
}

/// Rendered free text for the share page.
#[derive(Clone, Debug, Default)]
pub struct LocalText {
    /// Text to display (translation when current, otherwise the original).
    pub text: String,
    /// Original wording, always available.
    pub original: String,
    /// "native" (owner says notes are in this language), "original"
    /// (untranslated), "translated", or "stale".
    pub state: &'static str,
    pub provenance: &'static str,
}

impl LocalText {
    pub fn plain(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            original: text.to_owned(),
            state: "native",
            provenance: "",
        }
    }
    pub fn is_translated(&self) -> bool {
        self.state == "translated"
    }
    pub fn is_untranslated(&self) -> bool {
        self.state == "original"
    }
    pub fn is_stale(&self) -> bool {
        self.state == "stale"
    }
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

#[derive(Clone, Debug, Default)]
pub struct TranslationSet {
    lang: Option<Lang>,
    notes_lang: Option<Lang>,
    map: HashMap<(String, i64, String), StoredTranslation>,
}

impl TranslationSet {
    pub fn empty(lang: Lang, notes_lang: Option<Lang>) -> Self {
        Self {
            lang: Some(lang),
            notes_lang,
            map: HashMap::new(),
        }
    }
    pub fn insert(&mut self, item: StoredTranslation) {
        self.map.insert(
            (item.source_kind.clone(), item.source_id, item.field.clone()),
            item,
        );
    }

    pub fn localize(&self, kind: &str, id: i64, field: &str, original: &str) -> LocalText {
        let lang = self.lang.unwrap_or(Lang::En);
        let mut out = LocalText {
            text: original.to_owned(),
            original: original.to_owned(),
            state: "original",
            provenance: "",
        };
        if original.trim().is_empty() {
            out.state = "native";
            return out;
        }
        if let Some(found) = self
            .map
            .get(&(kind.to_owned(), id, field.to_owned()))
            .filter(|t| t.lang == lang.code())
        {
            if found.source_hash == source_hash(original) {
                out.text = found.translated_text.clone();
                out.state = "translated";
                out.provenance = if found.provenance == "assistant" {
                    "translation_assistant"
                } else {
                    "translation_owner"
                };
                return out;
            }
            out.state = "stale";
            return out;
        }
        if self.notes_lang == Some(lang) {
            out.state = "native";
        }
        out
    }

    /// Localize a free-text field whose translation lives under a share key
    /// (reason/questions). Questions are translated as a newline-joined block.
    pub fn localize_lines(
        &self,
        kind: &str,
        id: i64,
        field: &str,
        lines: &[String],
    ) -> Vec<LocalText> {
        if lines.is_empty() {
            return Vec::new();
        }
        let joined = lines.join("\n");
        let block = self.localize(kind, id, field, &joined);
        if block.is_translated() {
            let translated: Vec<&str> = block
                .text
                .lines()
                .filter(|l| !l.trim().is_empty())
                .collect();
            if translated.len() == lines.len() {
                return translated
                    .into_iter()
                    .zip(lines)
                    .map(|(t, o)| LocalText {
                        text: t.trim().to_owned(),
                        original: o.clone(),
                        state: "translated",
                        provenance: block.provenance,
                    })
                    .collect();
            }
            return vec![block];
        }
        lines
            .iter()
            .map(|line| LocalText {
                text: line.clone(),
                original: line.clone(),
                state: block.state,
                provenance: "",
            })
            .collect()
    }
}

/// Every stored translation for one pet in one language.
pub async fn load_translations(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    lang: Lang,
    notes_lang: Option<Lang>,
) -> Result<TranslationSet> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT source_kind,source_id,field,lang,source_hash,translated_text,provenance,updated_at FROM share_text_translations WHERE household_id=? AND pet_id=? AND lang=?",
            [household_id.into(), pet_id.into(), lang.code().into()],
        ))
        .await?;
    let mut set = TranslationSet::empty(lang, notes_lang);
    for row in rows {
        set.insert(translation_from_row(&row)?);
    }
    Ok(set)
}

fn translation_from_row(row: &QueryResult) -> Result<StoredTranslation> {
    Ok(StoredTranslation {
        source_kind: row.try_get("", "source_kind")?,
        source_id: row.try_get("", "source_id")?,
        field: row.try_get("", "field")?,
        lang: row.try_get("", "lang")?,
        source_hash: row.try_get("", "source_hash")?,
        translated_text: row.try_get("", "translated_text")?,
        provenance: row.try_get("", "provenance")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

/// The current original wording for a translatable field, scoped to the
/// household and pet. `None` when the record is not visible to that pet.
pub async fn source_text(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    kind: &str,
    id: i64,
    field: &str,
) -> Result<Option<String>> {
    if !TRANSLATABLE.contains(&(kind, field)) {
        return Err(anyhow!(
            "{kind}.{field} is not a translatable free-text field"
        ));
    }
    // Table and column come from the fixed allow-list above, never from input.
    let (table, column) = match (kind, field) {
        ("event", f) => ("health_events", f),
        ("case", f) => ("clinical_cases", f),
        ("case_update", f) => ("clinical_case_updates", f),
        ("hypothesis", f) => ("clinical_case_hypotheses", f),
        ("prescription", f) => ("medication_prescriptions", f),
        ("food", f) => ("food_diary_entries", f),
        ("share", f) => ("share_grants", f),
        ("vital", f) => ("vital_signs", f),
        ("weight", f) => ("weight_entries", f),
        _ => unreachable!("checked by TRANSLATABLE"),
    };
    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            format!(
                "SELECT {column} AS text FROM {table} WHERE household_id=? AND pet_id=? AND id=?"
            ),
            [household_id.into(), pet_id.into(), id.into()],
        ))
        .await?;
    Ok(row
        .map(|r| r.try_get::<Option<String>>("", "text"))
        .transpose()?
        .flatten()
        .filter(|t| !t.trim().is_empty()))
}

pub struct TranslationInput {
    pub source_kind: String,
    pub source_id: i64,
    pub field: String,
    pub source_hash: String,
    pub translated_text: String,
}

#[derive(Debug, Serialize)]
pub struct TranslationSaveOutcome {
    pub saved: usize,
    pub rejected: Vec<serde_json::Value>,
}

/// Save translations after verifying each source belongs to the pet and its
/// wording still matches the hash the translator saw.
pub async fn save_translations(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    actor: &str,
    lang: Lang,
    provenance: &str,
    items: Vec<TranslationInput>,
) -> Result<TranslationSaveOutcome> {
    if !["owner_approved", "assistant", "owner_typed"].contains(&provenance) {
        return Err(anyhow!("invalid provenance"));
    }
    let now = Utc::now().to_rfc3339();
    let mut saved = 0;
    let mut rejected = Vec::new();
    for item in items {
        let reject = |why: &str| serde_json::json!({"source_kind": item.source_kind, "source_id": item.source_id, "field": item.field, "reason": why});
        let text = item.translated_text.trim();
        if text.is_empty() || text.chars().count() > 4000 {
            rejected.push(reject("translated_text must be 1-4000 characters"));
            continue;
        }
        let Some(original) = source_text(
            db,
            household_id,
            pet_id,
            &item.source_kind,
            item.source_id,
            &item.field,
        )
        .await
        .unwrap_or(None) else {
            rejected.push(reject("source not found for this pet"));
            continue;
        };
        if source_hash(&original) != item.source_hash {
            rejected.push(reject(
                "source wording changed since it was listed; list again and retranslate",
            ));
            continue;
        }
        let tx = db.begin().await?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"INSERT INTO share_text_translations(household_id,pet_id,source_kind,source_id,field,lang,source_hash,translated_text,provenance,created_by,created_at,updated_at)
               VALUES(?,?,?,?,?,?,?,?,?,?,?,?)
               ON CONFLICT(household_id,source_kind,source_id,field,lang) DO UPDATE SET
               source_hash=excluded.source_hash, translated_text=excluded.translated_text,
               provenance=excluded.provenance, created_by=excluded.created_by, updated_at=excluded.updated_at"#,
            [
                household_id.into(),
                pet_id.into(),
                item.source_kind.clone().into(),
                item.source_id.into(),
                item.field.clone().into(),
                lang.code().into(),
                item.source_hash.clone().into(),
                text.into(),
                provenance.into(),
                actor.into(),
                now.clone().into(),
                now.clone().into(),
            ],
        ))
        .await?;
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO audit_events(household_id,actor,action,record_type,record_id,detail,created_at) VALUES(?,?,?,?,?,?,?)",
            [
                household_id.into(),
                actor.into(),
                "share.translation_saved".into(),
                format!("{}.{}", item.source_kind, item.field).into(),
                item.source_id.into(),
                format!("lang={} provenance={provenance}", lang.code()).into(),
                now.clone().into(),
            ],
        ))
        .await?;
        tx.commit().await?;
        saved += 1;
    }
    Ok(TranslationSaveOutcome { saved, rejected })
}

#[derive(Clone, Debug, Serialize)]
pub struct TranslatableText {
    pub source_kind: String,
    pub source_id: i64,
    pub field: String,
    pub original_text: String,
    pub source_hash: String,
    /// missing, stale or current
    pub status: String,
    pub translated_text: Option<String>,
    pub context: String,
}

/// Free text that a veterinarian would see on a share for this pet, with the
/// translation status for `lang`. Bounded to recent and clinically central
/// records so an assistant can translate it in one pass.
pub async fn list_translatable(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    lang: Lang,
) -> Result<Vec<TranslatableText>> {
    let existing = load_translations(db, household_id, pet_id, lang, None).await?;
    let since = (Utc::now() - chrono::Duration::days(365)).to_rfc3339();
    let food_since = (Utc::now().date_naive() - chrono::Duration::days(90)).to_string();
    let queries: Vec<(&str, String, Vec<sea_orm::Value>)> = vec![
        ("case", "SELECT id, title, presenting_concern, 'Investigation' AS ctx FROM clinical_cases WHERE household_id=? AND pet_id=?".into(), vec![household_id.into(), pet_id.into()]),
        ("case_update", "SELECT id, original_wording, kind AS ctx FROM clinical_case_updates WHERE household_id=? AND pet_id=?".into(), vec![household_id.into(), pet_id.into()]),
        ("hypothesis", "SELECT id, label, rationale, 'Hypothesis' AS ctx FROM clinical_case_hypotheses WHERE household_id=? AND pet_id=?".into(), vec![household_id.into(), pet_id.into()]),
        ("prescription", "SELECT id, instructions, raw_input, name AS ctx FROM medication_prescriptions WHERE household_id=? AND pet_id=? ORDER BY created_at DESC LIMIT 60".into(), vec![household_id.into(), pet_id.into()]),
        ("event", "SELECT id, raw_input, summary, event_type AS ctx FROM health_events WHERE household_id=? AND pet_id=? AND status='active' AND occurred_at>=? ORDER BY occurred_at DESC LIMIT 200".into(), vec![household_id.into(), pet_id.into(), since.into()]),
        ("food", "SELECT id, original_wording, notes, fed_on AS ctx FROM food_diary_entries WHERE household_id=? AND pet_id=? AND status='active' AND fed_on>=? ORDER BY fed_on DESC LIMIT 150".into(), vec![household_id.into(), pet_id.into(), food_since.into()]),
        ("share", "SELECT id, consultation_reason, owner_questions, label AS ctx FROM share_grants WHERE household_id=? AND pet_id=? AND revoked_at IS NULL AND expires_at>?".into(), vec![household_id.into(), pet_id.into(), Utc::now().to_rfc3339().into()]),
        ("vital", "SELECT id, context, kind AS ctx FROM vital_signs WHERE household_id=? AND pet_id=? AND status='active'".into(), vec![household_id.into(), pet_id.into()]),
        ("weight", "SELECT id, note, measured_at AS ctx FROM weight_entries WHERE household_id=? AND pet_id=? AND note IS NOT NULL".into(), vec![household_id.into(), pet_id.into()]),
    ];
    let mut out = Vec::new();
    for (kind, sql, values) in queries {
        let rows = db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                sql,
                values,
            ))
            .await?;
        for row in rows {
            let id: i64 = row.try_get("", "id")?;
            let ctx: String = row
                .try_get::<Option<String>>("", "ctx")
                .ok()
                .flatten()
                .unwrap_or_default();
            for (k, field) in TRANSLATABLE.iter().filter(|(k, _)| *k == kind) {
                let Ok(Some(text)) = row.try_get::<Option<String>>("", field) else {
                    continue;
                };
                if text.trim().is_empty() {
                    continue;
                }
                let hash = source_hash(&text);
                let found = existing
                    .map
                    .get(&((*k).to_owned(), id, (*field).to_owned()));
                let status = match found {
                    None => "missing",
                    Some(t) if t.source_hash == hash => "current",
                    Some(_) => "stale",
                };
                out.push(TranslatableText {
                    source_kind: (*k).to_owned(),
                    source_id: id,
                    field: (*field).to_owned(),
                    original_text: text,
                    source_hash: hash,
                    status: status.into(),
                    translated_text: found.map(|t| t.translated_text.clone()),
                    context: ctx.clone(),
                });
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Vital signs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct VitalSign {
    pub id: i64,
    pub pet_id: i64,
    pub kind: String,
    pub value: f64,
    pub diastolic: Option<f64>,
    pub unit: String,
    pub measured_on: String,
    pub context: Option<String>,
    pub source: String,
    pub original_wording: String,
    pub recorded_at: String,
}

impl VitalSign {
    pub fn date(&self) -> Option<NaiveDate> {
        NaiveDate::parse_from_str(&self.measured_on, "%Y-%m-%d").ok()
    }
    pub fn at(&self) -> DateTime<Utc> {
        self.date()
            .and_then(|d| d.and_hms_opt(12, 0, 0))
            .map(|d| d.and_utc())
            .unwrap_or_else(Utc::now)
    }
    pub fn source_key(&self) -> &'static str {
        match self.source.as_str() {
            "owner_relayed_vet" => "relayed_from_clinic",
            "clinic_record" => "clinic_record",
            _ => "measured_by_owner",
        }
    }
    pub fn kind_key(&self) -> &'static str {
        match self.kind.as_str() {
            "blood_pressure" => "bp",
            "heart_rate" => "hr",
            _ => "rr",
        }
    }
    pub fn value_label(&self, tr: &Tr) -> String {
        let main = crate::i18n::num(tr.lang, self.value, 1);
        match (self.kind.as_str(), self.diastolic) {
            ("blood_pressure", Some(d)) => {
                format!("{main}/{} {}", crate::i18n::num(tr.lang, d, 1), self.unit)
            }
            _ => format!("{main} {}", self.unit),
        }
    }
}

pub struct NewVitalSign {
    pub kind: String,
    pub value: f64,
    pub diastolic: Option<f64>,
    pub measured_on: NaiveDate,
    pub context: Option<String>,
    pub source: String,
    pub original_wording: String,
}

pub fn vital_unit(kind: &str) -> Option<&'static str> {
    match kind {
        "blood_pressure" => Some("mmHg"),
        "resting_respiratory_rate" => Some("breaths/min"),
        "heart_rate" => Some("beats/min"),
        _ => None,
    }
}

/// Plausibility bounds only reject obvious unit or transcription errors; they
/// are not clinical reference intervals.
fn vital_bounds(kind: &str) -> (f64, f64) {
    match kind {
        "blood_pressure" => (30.0, 350.0),
        "resting_respiratory_rate" => (2.0, 200.0),
        _ => (20.0, 400.0),
    }
}

pub async fn record_vital_sign(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    actor: &str,
    input: NewVitalSign,
) -> Result<VitalSign> {
    let unit = vital_unit(&input.kind).ok_or_else(|| {
        anyhow!("kind must be blood_pressure, resting_respiratory_rate or heart_rate")
    })?;
    let (lo, hi) = vital_bounds(&input.kind);
    if !input.value.is_finite() || input.value < lo || input.value > hi {
        return Err(anyhow!("value must be between {lo} and {hi} {unit}"));
    }
    if let Some(d) = input.diastolic {
        if input.kind != "blood_pressure" {
            return Err(anyhow!("diastolic applies only to blood_pressure"));
        }
        if !d.is_finite() || d < 10.0 || d >= input.value {
            return Err(anyhow!("diastolic must be positive and below systolic"));
        }
    }
    if input.measured_on > Utc::now().date_naive() {
        return Err(anyhow!("measurement date cannot be in the future"));
    }
    if !["owner_measured", "owner_relayed_vet", "clinic_record"].contains(&input.source.as_str()) {
        return Err(anyhow!(
            "source must be owner_measured, owner_relayed_vet or clinic_record"
        ));
    }
    let wording = input.original_wording.trim();
    if wording.is_empty() || wording.chars().count() > 2000 {
        return Err(anyhow!("original_wording must be 1-2000 characters"));
    }
    let context = clean(input.context, 300, "context")?;
    let now = Utc::now().to_rfc3339();
    let tx = db.begin().await?;
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"INSERT INTO vital_signs(household_id,pet_id,kind,value,diastolic,unit,measured_on,context,source,original_wording,recorded_by,recorded_at)
               SELECT ?,id,?,?,?,?,?,?,?,?,?,? FROM pets WHERE household_id=? AND id=? RETURNING id"#,
            [
                household_id.into(),
                input.kind.clone().into(),
                input.value.into(),
                input.diastolic.into(),
                unit.into(),
                input.measured_on.to_string().into(),
                context.clone().into(),
                input.source.clone().into(),
                wording.into(),
                actor.into(),
                now.clone().into(),
                household_id.into(),
                pet_id.into(),
            ],
        ))
        .await?
        .ok_or_else(|| anyhow!("That pet is not in this household."))?;
    let id: i64 = row.try_get("", "id")?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO audit_events(household_id,actor,action,record_type,record_id,detail,created_at) VALUES(?,?,?,?,?,?,?)",
        [
            household_id.into(),
            actor.into(),
            "vital_sign.recorded".into(),
            "vital_sign".into(),
            id.into(),
            wording.into(),
            now.clone().into(),
        ],
    ))
    .await?;
    tx.commit().await?;
    Ok(VitalSign {
        id,
        pet_id,
        kind: input.kind,
        value: input.value,
        diastolic: input.diastolic,
        unit: unit.into(),
        measured_on: input.measured_on.to_string(),
        context,
        source: input.source,
        original_wording: wording.to_owned(),
        recorded_at: now,
    })
}

pub async fn list_vital_signs(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
) -> Result<Vec<VitalSign>> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT * FROM vital_signs WHERE household_id=? AND pet_id=? AND status='active' ORDER BY measured_on ASC, id ASC LIMIT 2000",
            [household_id.into(), pet_id.into()],
        ))
        .await?;
    rows.iter()
        .map(|row| {
            Ok(VitalSign {
                id: row.try_get("", "id")?,
                pet_id: row.try_get("", "pet_id")?,
                kind: row.try_get("", "kind")?,
                value: row.try_get("", "value")?,
                diastolic: row.try_get("", "diastolic")?,
                unit: row.try_get("", "unit")?,
                measured_on: row.try_get("", "measured_on")?,
                context: row.try_get("", "context")?,
                source: row.try_get("", "source")?,
                original_wording: row.try_get("", "original_wording")?,
                recorded_at: row.try_get("", "recorded_at")?,
            })
        })
        .collect()
}

/// Soft-delete a mistaken vital sign. Household scoped and audited.
pub async fn delete_vital_sign(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    id: i64,
) -> Result<bool> {
    let now = Utc::now().to_rfc3339();
    let tx = db.begin().await?;
    let result = tx
        .execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE vital_signs SET status='deleted' WHERE household_id=? AND id=? AND status='active'",
            [household_id.into(), id.into()],
        ))
        .await?;
    if result.rows_affected() == 1 {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO audit_events(household_id,actor,action,record_type,record_id,detail,created_at) VALUES(?,?,?,?,?,?,?)",
            [
                household_id.into(),
                actor.into(),
                "vital_sign.deleted".into(),
                "vital_sign".into(),
                id.into(),
                "Deleted".into(),
                now.into(),
            ],
        ))
        .await?;
    }
    tx.commit().await?;
    Ok(result.rows_affected() == 1)
}

// ---------------------------------------------------------------------------
// Photo metadata stripping for shared images
// ---------------------------------------------------------------------------

/// Remove embedded metadata (EXIF/XMP, which can include GPS location) from
/// a photo before it leaves the household through a share link. Returns
/// `None` when the bytes cannot be parsed safely; callers must then refuse to
/// serve the file rather than leak unstripped metadata.
pub fn strip_image_metadata(mime: &str, bytes: &[u8]) -> Option<Vec<u8>> {
    match mime {
        "image/jpeg" => strip_jpeg(bytes),
        "image/png" => strip_png(bytes),
        "image/webp" => strip_webp(bytes),
        _ => None,
    }
}

fn strip_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len());
    out.extend_from_slice(&bytes[..2]);
    let mut i = 2;
    while i + 4 <= bytes.len() {
        if bytes[i] != 0xff {
            return None;
        }
        let marker = bytes[i + 1];
        if marker == 0xff {
            i += 1;
            continue;
        }
        if marker == 0xda {
            // Start of scan: the remainder is image data.
            out.extend_from_slice(&bytes[i..]);
            return Some(out);
        }
        if (0xd0..=0xd7).contains(&marker) || marker == 0x01 {
            out.extend_from_slice(&bytes[i..i + 2]);
            i += 2;
            continue;
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 || i + 2 + len > bytes.len() {
            return None;
        }
        // APP1 (EXIF/XMP), APP13 (IPTC/Photoshop) and COM carry metadata.
        let drop = matches!(marker, 0xe1 | 0xed | 0xfe);
        if !drop {
            out.extend_from_slice(&bytes[i..i + 2 + len]);
        }
        i += 2 + len;
    }
    None
}

fn strip_png(bytes: &[u8]) -> Option<Vec<u8>> {
    const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    if !bytes.starts_with(SIG) {
        return None;
    }
    let mut out = SIG.to_vec();
    let mut i = SIG.len();
    while i + 12 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[i..i + 4].try_into().ok()?) as usize;
        let end = i.checked_add(12)?.checked_add(len)?;
        if end > bytes.len() {
            return None;
        }
        let kind = &bytes[i + 4..i + 8];
        if !matches!(kind, b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt" | b"tIME") {
            out.extend_from_slice(&bytes[i..end]);
        }
        i = end;
        if kind == b"IEND" {
            return Some(out);
        }
    }
    None
}

fn strip_webp(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut body = Vec::with_capacity(bytes.len());
    let mut i = 12;
    while i + 8 <= bytes.len() {
        let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
        let padded = len + (len & 1);
        let end = (i + 8).checked_add(padded)?;
        if end > bytes.len() {
            // Tolerate a missing final pad byte.
            if (i + 8 + len) == bytes.len() {
                let kind = &bytes[i..i + 4];
                if !matches!(kind, b"EXIF" | b"XMP ") {
                    body.extend_from_slice(&bytes[i..]);
                    body.push(0);
                }
                break;
            }
            return None;
        }
        let kind = &bytes[i..i + 4];
        let mut chunk = bytes[i..end].to_vec();
        if kind == b"VP8X" && chunk.len() >= 9 {
            // Clear the EXIF (0x08) and XMP (0x04) presence flags.
            chunk[8] &= !(0x08 | 0x04);
        }
        if !matches!(kind, b"EXIF" | b"XMP ") {
            body.extend_from_slice(&chunk);
        }
        i = end;
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&((body.len() + 4) as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    out.extend_from_slice(&body);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_is_stale_when_source_changes() {
        let mut set = TranslationSet::empty(Lang::Es, Some(Lang::En));
        set.insert(StoredTranslation {
            source_kind: "event".into(),
            source_id: 1,
            field: "raw_input".into(),
            lang: "es".into(),
            source_hash: source_hash("Vomited twice"),
            translated_text: "Vomitó dos veces".into(),
            provenance: "owner_approved".into(),
            updated_at: String::new(),
        });
        let current = set.localize("event", 1, "raw_input", "Vomited twice");
        assert!(current.is_translated());
        assert_eq!(current.text, "Vomitó dos veces");
        assert_eq!(current.original, "Vomited twice");
        let stale = set.localize("event", 1, "raw_input", "Vomited three times");
        assert!(stale.is_stale());
        assert_eq!(stale.text, "Vomited three times");
        let missing = set.localize("event", 2, "raw_input", "Coughing");
        assert!(missing.is_untranslated());
        // Same language as the owner's notes: no untranslated badge.
        let en = TranslationSet::empty(Lang::En, Some(Lang::En));
        assert_eq!(
            en.localize("event", 2, "raw_input", "Coughing").state,
            "native"
        );
        // Unknown notes language: never implied to be Spanish or English.
        let unknown = TranslationSet::empty(Lang::Es, None);
        assert!(
            unknown
                .localize("event", 2, "raw_input", "Tos")
                .is_untranslated()
        );
    }

    #[test]
    fn settings_validation_rejects_future_previous_consultation() {
        let today = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let ok = ShareSettingsInput {
            default_lang: "ES".into(),
            notes_lang: "".into(),
            consultation_reason: Some("  Recheck  ".into()),
            owner_questions: vec!["Q1".into(), "  ".into()],
            previous_consultation_on: Some("2026-05-01".into()),
            ..Default::default()
        }
        .validate(today)
        .unwrap();
        assert_eq!(ok.default_lang, "es");
        assert_eq!(ok.notes_lang, "unknown");
        assert_eq!(ok.owner_questions, vec!["Q1".to_owned()]);
        assert_eq!(ok.consultation_reason.as_deref(), Some("Recheck"));
        assert!(
            ShareSettingsInput {
                default_lang: "en".into(),
                previous_consultation_on: Some("2026-07-01".into()),
                ..Default::default()
            }
            .validate(today)
            .is_err()
        );
        assert!(
            ShareSettingsInput {
                default_lang: "fr".into(),
                ..Default::default()
            }
            .validate(today)
            .is_err()
        );
    }

    #[test]
    fn jpeg_exif_and_png_text_chunks_are_removed() {
        // SOI, APP1 "Exif" with GPS-like payload, APP0, SOS + data.
        let mut jpeg = vec![0xff, 0xd8];
        jpeg.extend_from_slice(&[0xff, 0xe1, 0x00, 0x0a]);
        jpeg.extend_from_slice(b"Exif\0GPS\0");
        jpeg.truncate(jpeg.len() - 1);
        jpeg.extend_from_slice(&[0xff, 0xe0, 0x00, 0x04, 0x4a, 0x46]);
        jpeg.extend_from_slice(&[0xff, 0xda, 0x00, 0x02, 0x11, 0x22, 0xff, 0xd9]);
        let out = strip_image_metadata("image/jpeg", &jpeg).unwrap();
        assert!(!out.windows(4).any(|w| w == b"Exif"));
        assert!(out.ends_with(&[0xff, 0xd9]));
        assert!(out.windows(2).any(|w| w == [0xff, 0xe0]));

        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let chunk = |kind: &[u8], data: &[u8]| {
            let mut c = (data.len() as u32).to_be_bytes().to_vec();
            c.extend_from_slice(kind);
            c.extend_from_slice(data);
            c.extend_from_slice(&[0, 0, 0, 0]);
            c
        };
        png.extend(chunk(b"IHDR", &[0; 13]));
        png.extend(chunk(b"eXIf", b"GPSDATA"));
        png.extend(chunk(b"IDAT", &[1, 2, 3]));
        png.extend(chunk(b"IEND", &[]));
        let out = strip_image_metadata("image/png", &png).unwrap();
        assert!(!out.windows(7).any(|w| w == b"GPSDATA"));
        assert!(out.windows(4).any(|w| w == b"IDAT"));
        assert!(strip_image_metadata("image/jpeg", b"garbage").is_none());
    }
}
