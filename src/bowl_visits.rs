//! Bowl visits: when a pet came to its bowl, whether it got in and ate, how
//! long that took, and any difficulty getting at the food.
//!
//! Source-neutral on purpose. A visit can come from the owner ("she pawed at
//! the feeder lid twice this morning"), a smart feeder's log, or an external
//! camera pipeline the owner runs themselves; Pet Health stores only the
//! structured result plus who/what produced it. No video, images, camera
//! configuration or model calls live here.
//!
//! Invariants:
//! - Visit times are supplied by the recording source (a sensor or the
//!   owner), validated, and never invented server-side. `recorded_at` is the
//!   server clock. A language model never sets authoritative timestamps.
//! - Automated observations stay labelled as automated, with their source and
//!   confidence, and can be confirmed, disputed or deleted by the owner.
//!   Disputed and deleted visits never count in summaries.
//! - `external_id` makes writes idempotent; re-sending updates an unreviewed
//!   visit but never overrides an owner's review or resurrects a deletion.
//! - Absence of visits is unknown, not "did not eat": summaries only cover
//!   days that have records and say so.
//! - Difficulty is an observation, never a diagnosis.

use anyhow::{Result, anyhow, bail};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use sea_orm::{ConnectionTrait, DatabaseConnection, DbBackend, QueryResult, Statement};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{AppState, db, domain::UserAccount};

pub const MIGRATION_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS bowl_visits (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    pet_id INTEGER NOT NULL REFERENCES pets(id) ON DELETE CASCADE,
    bowl_id INTEGER REFERENCES feeding_bowls(id) ON DELETE SET NULL,
    bowl_name TEXT,
    started_at TEXT NOT NULL,
    ended_at TEXT,
    local_date TEXT NOT NULL,
    visitor TEXT NOT NULL CHECK(visitor IN ('pet','other_animal','unknown')),
    outcome TEXT NOT NULL
        CHECK(outcome IN ('ate','accessed_no_eating','could_not_access','left_without_trying','unknown')),
    difficulty TEXT NOT NULL CHECK(difficulty IN ('none','some','marked','unknown')),
    access_delay_s REAL CHECK(access_delay_s IS NULL OR access_delay_s >= 0),
    eating_duration_s REAL CHECK(eating_duration_s IS NULL OR eating_duration_s >= 0),
    access_attempts INTEGER CHECK(access_attempts IS NULL OR access_attempts >= 0),
    observation_note TEXT,
    source_kind TEXT NOT NULL CHECK(source_kind IN ('manual','automated')),
    source_label TEXT,
    confidence REAL CHECK(confidence IS NULL OR (confidence >= 0 AND confidence <= 1)),
    device_id TEXT,
    external_id TEXT,
    review_status TEXT NOT NULL DEFAULT 'unreviewed'
        CHECK(review_status IN ('unreviewed','confirmed','disputed')),
    review_note TEXT,
    reviewed_by TEXT,
    reviewed_at TEXT,
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','deleted')),
    recorded_by TEXT NOT NULL,
    recorded_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_bowl_visits_pet_day
    ON bowl_visits(household_id, pet_id, status, local_date, started_at);
CREATE UNIQUE INDEX IF NOT EXISTS idx_bowl_visits_external
    ON bowl_visits(household_id, external_id) WHERE external_id IS NOT NULL;
"#;

pub const VISITORS: &[&str] = &["pet", "other_animal", "unknown"];
pub const OUTCOMES: &[&str] = &[
    "ate",
    "accessed_no_eating",
    "could_not_access",
    "left_without_trying",
    "unknown",
];
pub const DIFFICULTIES: &[&str] = &["none", "some", "marked", "unknown"];
pub const SOURCE_KINDS: &[&str] = &["manual", "automated"];

/// Longest plausible single visit (anything longer is a stuck sensor).
const MAX_VISIT_SECONDS: i64 = 6 * 3600;
const MAX_FUTURE_SKEW_MINUTES: i64 = 5;

#[derive(Clone, Debug, Serialize)]
pub struct BowlVisit {
    pub id: i64,
    pub pet_id: i64,
    pub bowl_id: Option<i64>,
    pub bowl_name: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub local_date: String,
    pub visitor: String,
    pub outcome: String,
    pub difficulty: String,
    pub access_delay_s: Option<f64>,
    pub eating_duration_s: Option<f64>,
    pub access_attempts: Option<i64>,
    pub observation_note: Option<String>,
    pub source_kind: String,
    pub source_label: Option<String>,
    pub confidence: Option<f64>,
    pub device_id: Option<String>,
    pub external_id: Option<String>,
    pub review_status: String,
    pub review_note: Option<String>,
    pub status: String,
    pub recorded_by: String,
    pub recorded_at: String,
}

impl BowlVisit {
    pub fn time_label(&self) -> String {
        // started_at is stored as RFC 3339 in the source's own offset.
        self.started_at
            .get(11..16)
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| self.started_at.clone())
    }
    pub fn visitor_label(&self) -> &'static str {
        match self.visitor.as_str() {
            "pet" => "this pet",
            "other_animal" => "another animal",
            _ => "unidentified",
        }
    }
    pub fn outcome_label(&self) -> &'static str {
        match self.outcome.as_str() {
            "ate" => "ate",
            "accessed_no_eating" => "got in, didn't eat",
            "could_not_access" => "couldn't get in",
            "left_without_trying" => "left without trying",
            _ => "unclear",
        }
    }
    pub fn difficulty_label(&self) -> &'static str {
        match self.difficulty.as_str() {
            "none" => "no difficulty seen",
            "some" => "some difficulty",
            "marked" => "marked difficulty",
            _ => "difficulty unknown",
        }
    }
    pub fn has_difficulty(&self) -> bool {
        matches!(self.difficulty.as_str(), "some" | "marked") || self.outcome == "could_not_access"
    }
    pub fn detail_label(&self) -> String {
        let mut parts = Vec::new();
        if let Some(d) = self.access_delay_s {
            parts.push(format!("in after {}", seconds_label(d)));
        }
        if let Some(e) = self.eating_duration_s {
            parts.push(format!("ate {}", seconds_label(e)));
        }
        if let Some(a) = self.access_attempts.filter(|a| *a > 1) {
            parts.push(format!("{a} attempts"));
        }
        parts.join(" · ")
    }
    pub fn source_short(&self) -> String {
        match (self.source_kind.as_str(), self.confidence) {
            ("automated", Some(c)) => format!("automated · {:.0}% sure of identity", c * 100.0),
            ("automated", None) => "automated".to_owned(),
            _ => "owner".to_owned(),
        }
    }
    pub fn is_unreviewed_automated(&self) -> bool {
        self.source_kind == "automated" && self.review_status == "unreviewed"
    }
    pub fn note_text(&self) -> &str {
        self.observation_note.as_deref().unwrap_or("")
    }
}

pub fn seconds_label(s: f64) -> String {
    if s < 90.0 {
        format!("{s:.0} s")
    } else {
        format!("{:.1} min", s / 60.0)
    }
}

/// One day of visits by the pet itself (other animals and unidentified
/// visitors are counted separately and never added to the pet's totals).
#[derive(Clone, Debug, Default, Serialize)]
pub struct DaySummary {
    pub local_date: String,
    pub pet_visits: i64,
    pub meals: i64,
    pub eating_seconds_known: f64,
    pub visits_with_unknown_eating_time: i64,
    pub could_not_access: i64,
    pub with_difficulty: i64,
    pub median_access_delay_s: Option<f64>,
    pub other_animal_visits: i64,
    pub unidentified_visits: i64,
    pub disputed_excluded: i64,
}

impl DaySummary {
    pub fn eating_label(&self) -> String {
        if self.pet_visits == 0 {
            return "–".to_owned();
        }
        let base = seconds_label(self.eating_seconds_known);
        if self.visits_with_unknown_eating_time > 0 {
            format!("{base} + {} unknown", self.visits_with_unknown_eating_time)
        } else {
            base
        }
    }
    pub fn delay_label(&self) -> String {
        self.median_access_delay_s
            .map(seconds_label)
            .unwrap_or_else(|| "–".to_owned())
    }
}

#[derive(Clone, Debug, Default)]
pub struct VisitInput {
    pub pet_id: i64,
    pub bowl_id: Option<i64>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub local_date: Option<String>,
    pub visitor: String,
    pub outcome: String,
    pub difficulty: String,
    pub access_delay_s: Option<f64>,
    pub eating_duration_s: Option<f64>,
    pub access_attempts: Option<i64>,
    pub observation_note: Option<String>,
    pub source_kind: String,
    pub source_label: Option<String>,
    pub confidence: Option<f64>,
    pub device_id: Option<String>,
    pub external_id: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct RecordResult {
    pub visit: BowlVisit,
    pub created: bool,
    pub updated: bool,
    pub message: String,
}

fn one_of(value: &str, allowed: &[&str], field: &str) -> Result<String> {
    let v = value.trim();
    if allowed.contains(&v) {
        Ok(v.to_owned())
    } else {
        bail!("{field} must be one of: {}.", allowed.join(", "))
    }
}

fn clean_text(raw: Option<&str>, max: usize, field: &str) -> Result<Option<String>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(s) if s.chars().count() > max => bail!("{field} is longer than {max} characters."),
        Some(s) => Ok(Some(s.to_owned())),
    }
}

fn seconds(value: Option<f64>, field: &str) -> Result<Option<f64>> {
    match value {
        None => Ok(None),
        Some(v) if !v.is_finite() || v < 0.0 => bail!("{field} must be zero or more seconds."),
        Some(v) if v > MAX_VISIT_SECONDS as f64 => bail!("{field} is longer than 6 hours."),
        Some(v) => Ok(Some((v * 10.0).round() / 10.0)),
    }
}

fn parse_time(raw: &str, field: &str) -> Result<DateTime<chrono::FixedOffset>> {
    DateTime::parse_from_rfc3339(raw.trim()).map_err(|_| {
        anyhow!(
            "{field} must be an RFC 3339 timestamp with an offset, e.g. 2026-11-30T08:15:00+01:00."
        )
    })
}

struct Validated {
    started_at: String,
    ended_at: Option<String>,
    local_date: String,
    visitor: String,
    outcome: String,
    difficulty: String,
    access_delay_s: Option<f64>,
    eating_duration_s: Option<f64>,
    access_attempts: Option<i64>,
    observation_note: Option<String>,
    source_kind: String,
    source_label: Option<String>,
    confidence: Option<f64>,
    device_id: Option<String>,
    external_id: Option<String>,
}

fn validate(input: &VisitInput, now: DateTime<Utc>) -> Result<Validated> {
    let start = parse_time(&input.started_at, "started_at")?;
    if start.with_timezone(&Utc) > now + Duration::minutes(MAX_FUTURE_SKEW_MINUTES) {
        bail!("started_at is in the future.");
    }
    let ended_at = match input
        .ended_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => {
            let end = parse_time(raw, "ended_at")?;
            if end < start {
                bail!("ended_at is before started_at.");
            }
            if (end - start).num_seconds() > MAX_VISIT_SECONDS {
                bail!("A single visit cannot last more than 6 hours.");
            }
            if end.with_timezone(&Utc) > now + Duration::minutes(MAX_FUTURE_SKEW_MINUTES) {
                bail!("ended_at is in the future.");
            }
            Some(end.to_rfc3339())
        }
    };
    // The calendar day belongs to the source (the household's local day). It
    // must be the start instant's date in some real-world offset (±14 h).
    let local_date = match input
        .local_date
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => start.date_naive().format("%Y-%m-%d").to_string(),
        Some(raw) => {
            let d = NaiveDate::parse_from_str(raw, "%Y-%m-%d")
                .map_err(|_| anyhow!("local_date must be YYYY-MM-DD."))?;
            let utc = start.with_timezone(&Utc);
            let earliest = (utc - Duration::hours(12)).date_naive();
            let latest = (utc + Duration::hours(14)).date_naive();
            if d < earliest || d > latest {
                bail!("local_date does not match started_at.");
            }
            d.format("%Y-%m-%d").to_string()
        }
    };
    let access_attempts = match input.access_attempts {
        Some(a) if !(0..=100).contains(&a) => bail!("access_attempts must be between 0 and 100."),
        other => other,
    };
    let confidence = match input.confidence {
        Some(c) if !c.is_finite() || !(0.0..=1.0).contains(&c) => {
            bail!("confidence must be between 0 and 1.")
        }
        other => other,
    };
    let external_id = clean_text(input.external_id.as_deref(), 160, "external_id")?;
    let source_kind = one_of(&input.source_kind, SOURCE_KINDS, "source_kind")?;
    let source_label = clean_text(input.source_label.as_deref(), 200, "source_label")?;
    if source_kind == "automated" && source_label.is_none() {
        bail!("Automated visits need a source_label saying what produced them.");
    }
    Ok(Validated {
        started_at: start.to_rfc3339(),
        ended_at,
        local_date,
        visitor: one_of(&input.visitor, VISITORS, "visitor")?,
        outcome: one_of(&input.outcome, OUTCOMES, "outcome")?,
        difficulty: one_of(&input.difficulty, DIFFICULTIES, "difficulty")?,
        access_delay_s: seconds(input.access_delay_s, "access_delay_s")?,
        eating_duration_s: seconds(input.eating_duration_s, "eating_duration_s")?,
        access_attempts,
        observation_note: clean_text(input.observation_note.as_deref(), 2000, "observation_note")?,
        source_kind,
        source_label,
        confidence,
        device_id: clean_text(input.device_id.as_deref(), 120, "device_id")?,
        external_id,
    })
}

fn visit_from_row(row: &QueryResult) -> Result<BowlVisit> {
    Ok(BowlVisit {
        id: row.try_get("", "id")?,
        pet_id: row.try_get("", "pet_id")?,
        bowl_id: row.try_get("", "bowl_id")?,
        bowl_name: row.try_get("", "bowl_name")?,
        started_at: row.try_get("", "started_at")?,
        ended_at: row.try_get("", "ended_at")?,
        local_date: row.try_get("", "local_date")?,
        visitor: row.try_get("", "visitor")?,
        outcome: row.try_get("", "outcome")?,
        difficulty: row.try_get("", "difficulty")?,
        access_delay_s: row.try_get("", "access_delay_s")?,
        eating_duration_s: row.try_get("", "eating_duration_s")?,
        access_attempts: row.try_get("", "access_attempts")?,
        observation_note: row.try_get("", "observation_note")?,
        source_kind: row.try_get("", "source_kind")?,
        source_label: row.try_get("", "source_label")?,
        confidence: row.try_get("", "confidence")?,
        device_id: row.try_get("", "device_id")?,
        external_id: row.try_get("", "external_id")?,
        review_status: row.try_get("", "review_status")?,
        review_note: row.try_get("", "review_note")?,
        status: row.try_get("", "status")?,
        recorded_by: row.try_get("", "recorded_by")?,
        recorded_at: row.try_get("", "recorded_at")?,
    })
}

async fn audit<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    actor: &str,
    action: &str,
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
            "bowl_visit".into(),
            record_id.into(),
            detail.into(),
            Utc::now().to_rfc3339().into(),
        ],
    ))
    .await?;
    Ok(())
}

pub async fn get_visit<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    visit_id: i64,
) -> Result<Option<BowlVisit>> {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT * FROM bowl_visits WHERE household_id=? AND id=?",
        [household_id.into(), visit_id.into()],
    ))
    .await?
    .map(|r| visit_from_row(&r))
    .transpose()
}

async fn by_external_id<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    external_id: &str,
) -> Result<Option<BowlVisit>> {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT * FROM bowl_visits WHERE household_id=? AND external_id=?",
        [household_id.into(), external_id.into()],
    ))
    .await?
    .map(|r| visit_from_row(&r))
    .transpose()
}

/// Records a visit, or updates the unreviewed visit with the same
/// `external_id`. An owner-reviewed or deleted visit is returned unchanged.
pub async fn record_visit(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    input: VisitInput,
) -> Result<RecordResult> {
    let now = Utc::now();
    let v = validate(&input, now)?;
    db::get_pet(db, household_id, input.pet_id)
        .await?
        .ok_or_else(|| anyhow!("That pet is not in this household."))?;
    let bowl_name = match input.bowl_id {
        None => None,
        Some(bowl_id) => Some(
            crate::feeding_sessions::get_bowl(db, household_id, bowl_id)
                .await?
                .ok_or_else(|| anyhow!("That bowl is not in this household."))?
                .name,
        ),
    };

    if let Some(ext) = v.external_id.as_deref()
        && let Some(existing) = by_external_id(db, household_id, ext).await?
    {
        if existing.pet_id != input.pet_id {
            bail!("external_id {ext} already belongs to a visit for another pet.");
        }
        if existing.status == "deleted" || existing.review_status != "unreviewed" {
            let message = if existing.status == "deleted" {
                "The owner deleted this visit; it was not recreated."
            } else {
                "The owner already reviewed this visit; it was left unchanged."
            };
            return Ok(RecordResult {
                visit: existing,
                created: false,
                updated: false,
                message: message.to_owned(),
            });
        }
        db.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE bowl_visits SET bowl_id=?, bowl_name=?, started_at=?, ended_at=?, local_date=?, visitor=?, outcome=?, difficulty=?, access_delay_s=?, eating_duration_s=?, access_attempts=?, observation_note=?, source_kind=?, source_label=?, confidence=?, device_id=?, updated_at=? WHERE household_id=? AND id=?",
            [
                input.bowl_id.into(),
                bowl_name.into(),
                v.started_at.into(),
                v.ended_at.into(),
                v.local_date.into(),
                v.visitor.into(),
                v.outcome.into(),
                v.difficulty.into(),
                v.access_delay_s.into(),
                v.eating_duration_s.into(),
                v.access_attempts.into(),
                v.observation_note.into(),
                v.source_kind.into(),
                v.source_label.into(),
                v.confidence.into(),
                v.device_id.into(),
                now.to_rfc3339().into(),
                household_id.into(),
                existing.id.into(),
            ],
        ))
        .await?;
        audit(
            db,
            household_id,
            actor,
            "bowl_visit.updated",
            existing.id,
            ext,
        )
        .await?;
        let visit = get_visit(db, household_id, existing.id)
            .await?
            .ok_or_else(|| anyhow!("visit vanished"))?;
        return Ok(RecordResult {
            visit,
            created: false,
            updated: true,
            message: "Visit updated.".to_owned(),
        });
    }

    let row = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO bowl_visits(household_id,pet_id,bowl_id,bowl_name,started_at,ended_at,local_date,visitor,outcome,difficulty,access_delay_s,eating_duration_s,access_attempts,observation_note,source_kind,source_label,confidence,device_id,external_id,recorded_by,recorded_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?) RETURNING id",
            [
                household_id.into(),
                input.pet_id.into(),
                input.bowl_id.into(),
                bowl_name.into(),
                v.started_at.into(),
                v.ended_at.into(),
                v.local_date.into(),
                v.visitor.into(),
                v.outcome.into(),
                v.difficulty.into(),
                v.access_delay_s.into(),
                v.eating_duration_s.into(),
                v.access_attempts.into(),
                v.observation_note.into(),
                v.source_kind.into(),
                v.source_label.into(),
                v.confidence.into(),
                v.device_id.into(),
                v.external_id.into(),
                actor.into(),
                now.to_rfc3339().into(),
                now.to_rfc3339().into(),
            ],
        ))
        .await?
        .ok_or_else(|| anyhow!("insert returned no id"))?;
    let id: i64 = row.try_get("", "id")?;
    audit(db, household_id, actor, "bowl_visit.recorded", id, "").await?;
    let visit = get_visit(db, household_id, id)
        .await?
        .ok_or_else(|| anyhow!("visit vanished"))?;
    Ok(RecordResult {
        visit,
        created: true,
        updated: false,
        message: "Visit recorded.".to_owned(),
    })
}

/// Visits for one pet whose local day is within the last `days` days (by the
/// newest local_date on record, so a stale source still shows its data).
pub async fn list_visits(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    since_date: &str,
    include_deleted: bool,
    limit: u64,
) -> Result<Vec<BowlVisit>> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT * FROM bowl_visits WHERE household_id=? AND pet_id=? AND local_date>=? AND (status='active' OR ?) ORDER BY started_at DESC, id DESC LIMIT ?",
            [
                household_id.into(),
                pet_id.into(),
                since_date.into(),
                include_deleted.into(),
                (limit.min(500) as i64).into(),
            ],
        ))
        .await?;
    rows.iter().map(visit_from_row).collect()
}

pub fn since_date(days: i64) -> String {
    (Utc::now() - Duration::days(days.clamp(1, 366) - 1))
        .date_naive()
        .format("%Y-%m-%d")
        .to_string()
}

/// Per-day totals for the pet's own visits, newest day first. Only days with
/// at least one record appear.
pub fn summarize(visits: &[BowlVisit]) -> Vec<DaySummary> {
    let mut days: std::collections::BTreeMap<String, (DaySummary, Vec<f64>)> =
        std::collections::BTreeMap::new();
    for v in visits.iter().filter(|v| v.status == "active") {
        let (day, delays) = days.entry(v.local_date.clone()).or_insert_with(|| {
            (
                DaySummary {
                    local_date: v.local_date.clone(),
                    ..DaySummary::default()
                },
                Vec::new(),
            )
        });
        if v.review_status == "disputed" {
            day.disputed_excluded += 1;
            continue;
        }
        match v.visitor.as_str() {
            "pet" => {
                day.pet_visits += 1;
                if v.outcome == "ate" {
                    day.meals += 1;
                }
                if v.outcome == "could_not_access" {
                    day.could_not_access += 1;
                }
                if v.has_difficulty() {
                    day.with_difficulty += 1;
                }
                match v.eating_duration_s {
                    Some(s) => day.eating_seconds_known += s,
                    None if v.outcome == "ate" => day.visits_with_unknown_eating_time += 1,
                    None => {}
                }
                if let Some(d) = v.access_delay_s {
                    delays.push(d);
                }
            }
            "other_animal" => day.other_animal_visits += 1,
            _ => day.unidentified_visits += 1,
        }
    }
    days.into_values()
        .rev()
        .map(|(mut day, mut delays)| {
            if !delays.is_empty() {
                delays.sort_by(|a, b| a.total_cmp(b));
                let mid = delays.len() / 2;
                day.median_access_delay_s = Some(if delays.len() % 2 == 1 {
                    delays[mid]
                } else {
                    (delays[mid - 1] + delays[mid]) / 2.0
                });
            }
            day
        })
        .collect()
}

pub const SUMMARY_CAVEAT: &str = "Only days with recorded visits are listed. A day without records means nothing was recorded (for example the source was offline), not that the pet did not eat. Difficulty is an observation from the recording source, not a diagnosis.";

/// Owner review: confirm, dispute, delete or restore a visit.
pub async fn review_visit(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    visit_id: i64,
    action: &str,
    note: Option<&str>,
) -> Result<BowlVisit> {
    let existing = get_visit(db, household_id, visit_id)
        .await?
        .ok_or_else(|| anyhow!("That visit is not in this household."))?;
    let note = clean_text(note, 1000, "note")?;
    let now = Utc::now().to_rfc3339();
    let sql = match action {
        "confirm" | "dispute" => {
            if existing.status == "deleted" {
                bail!("Restore the visit before reviewing it.");
            }
            "UPDATE bowl_visits SET review_status=?, review_note=?, reviewed_by=?, reviewed_at=?, updated_at=? WHERE household_id=? AND id=?"
        }
        "delete" => {
            "UPDATE bowl_visits SET status='deleted', review_note=COALESCE(?, review_note), reviewed_by=?, reviewed_at=?, updated_at=? WHERE household_id=? AND id=?"
        }
        "restore" => {
            "UPDATE bowl_visits SET status='active', review_note=COALESCE(?, review_note), reviewed_by=?, reviewed_at=?, updated_at=? WHERE household_id=? AND id=?"
        }
        _ => bail!("action must be confirm, dispute, delete or restore."),
    };
    let mut values: Vec<sea_orm::Value> = Vec::new();
    if matches!(action, "confirm" | "dispute") {
        values.push(
            if action == "confirm" {
                "confirmed"
            } else {
                "disputed"
            }
            .into(),
        );
    }
    values.extend([
        note.clone().into(),
        actor.into(),
        now.clone().into(),
        now.into(),
        household_id.into(),
        visit_id.into(),
    ]);
    db.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        values,
    ))
    .await?;
    audit(
        db,
        household_id,
        actor,
        &format!("bowl_visit.{action}"),
        visit_id,
        note.as_deref().unwrap_or(""),
    )
    .await?;
    get_visit(db, household_id, visit_id)
        .await?
        .ok_or_else(|| anyhow!("visit vanished"))
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

type ToolResult = Result<Value, (i32, String)>;

fn bad(message: impl Into<String>) -> (i32, String) {
    (-32602, message.into())
}
fn user_err(error: anyhow::Error) -> (i32, String) {
    (-32602, error.to_string())
}
fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(ToOwned::to_owned)
}
fn int(args: &Value, key: &str) -> Result<i64, (i32, String)> {
    args.get(key)
        .and_then(Value::as_i64)
        .ok_or_else(|| bad(format!("{key} must be an integer.")))
}
fn opt_num(args: &Value, key: &str) -> Result<Option<f64>, (i32, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .map(Some)
            .ok_or_else(|| bad(format!("{key} must be a number."))),
    }
}
fn opt_int(args: &Value, key: &str) -> Result<Option<i64>, (i32, String)> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| bad(format!("{key} must be an integer."))),
    }
}

pub fn tools() -> Vec<Value> {
    vec![
        json!({"name":"record_bowl_visit","description":"Record one visit by a pet (or another animal) to its bowl or feeder: when it happened, whether it got in and ate, how long it took to get at the food, how long it ate, and any difficulty seen. Use for owner observations ('she pawed at the feeder lid and gave up') or for structured results from a smart feeder or the owner's own camera pipeline. Times come from the source with an offset; never estimate them. Send a stable external_id from automated sources so re-sends update instead of duplicating. Record difficulty as what was seen, not a diagnosis.","inputSchema":{"type":"object","properties":{
            "pet_id":{"type":"integer","description":"The pet whose bowl this is / who the record is about."},
            "bowl_id":{"type":"integer","description":"Optional saved bowl (list_bowls)."},
            "started_at":{"type":"string","description":"RFC 3339 with offset, when the animal arrived at the bowl."},
            "ended_at":{"type":"string","description":"RFC 3339 with offset, when it left."},
            "local_date":{"type":"string","description":"YYYY-MM-DD household calendar day; defaults to started_at's date in its own offset."},
            "visitor":{"type":"string","enum":VISITORS,"description":"pet = this pet; other_animal = a different animal used the bowl; unknown = could not tell."},
            "outcome":{"type":"string","enum":OUTCOMES},
            "difficulty":{"type":"string","enum":DIFFICULTIES,"description":"none = straight in; some = hesitation, retries, pawing, slow lid; marked = repeated failed tries, struggling or giving up."},
            "access_delay_s":{"type":"number","minimum":0,"description":"Seconds from arriving to getting at the food (e.g. a feeder lid opening)."},
            "eating_duration_s":{"type":"number","minimum":0,"description":"Seconds actually spent eating."},
            "access_attempts":{"type":"integer","minimum":0,"maximum":100,"description":"Separate tries before getting in (1 = straight in)."},
            "observation_note":{"type":"string","maxLength":2000,"description":"What was seen, in plain words. Keep the owner's own wording for manual records."},
            "source_kind":{"type":"string","enum":SOURCE_KINDS,"default":"manual"},
            "source_label":{"type":"string","maxLength":200,"description":"Required for automated records, e.g. 'microchip feeder log' or 'home camera + vision model'."},
            "confidence":{"type":"number","minimum":0,"maximum":1,"description":"Automated sources: confidence that the visitor identity is right."},
            "device_id":{"type":"string","maxLength":120},
            "external_id":{"type":"string","maxLength":160,"description":"Stable id from the source; makes the call idempotent."}
        },"required":["pet_id","started_at","visitor","outcome","difficulty"]}}),
        json!({"name":"list_bowl_visits","description":"List a pet's bowl visits for the last N days, newest first, including other-animal and unidentified visits and their review status.","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"days":{"type":"integer","minimum":1,"maximum":90,"default":7},"include_deleted":{"type":"boolean","default":false},"limit":{"type":"integer","minimum":1,"maximum":500,"default":100}},"required":["pet_id"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"summarize_bowl_visits","description":"Daily totals of a pet's own bowl visits: visits, meals, known eating time, times it could not get in, visits with difficulty, median time to get in, plus other-animal and unidentified visits. Disputed visits are excluded. Days without records are unknown, not fasting.","inputSchema":{"type":"object","properties":{"pet_id":{"type":"integer"},"days":{"type":"integer","minimum":1,"maximum":90,"default":14}},"required":["pet_id"]},"annotations":{"readOnlyHint":true}}),
        json!({"name":"review_bowl_visit","description":"Owner review of a recorded visit: confirm it, dispute it (excluded from summaries, kept for reference), delete it, or restore a deleted one. Only on the owner's instruction.","inputSchema":{"type":"object","properties":{"visit_id":{"type":"integer"},"action":{"type":"string","enum":["confirm","dispute","delete","restore"]},"note":{"type":"string","maxLength":1000}},"required":["visit_id","action"]}}),
    ]
}

pub async fn call(
    state: &AppState,
    user: &UserAccount,
    name: &str,
    args: &Value,
) -> Option<ToolResult> {
    let result = match name {
        "record_bowl_visit" => record_tool(state, user, args).await,
        "list_bowl_visits" => list_tool(state, user, args).await,
        "summarize_bowl_visits" => summary_tool(state, user, args).await,
        "review_bowl_visit" => review_tool(state, user, args).await,
        _ => return None,
    };
    Some(result)
}

async fn record_tool(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let input = VisitInput {
        pet_id: int(args, "pet_id")?,
        bowl_id: opt_int(args, "bowl_id")?,
        started_at: text(args, "started_at").ok_or_else(|| bad("started_at is required."))?,
        ended_at: text(args, "ended_at"),
        local_date: text(args, "local_date"),
        visitor: text(args, "visitor").ok_or_else(|| bad("visitor is required."))?,
        outcome: text(args, "outcome").ok_or_else(|| bad("outcome is required."))?,
        difficulty: text(args, "difficulty").ok_or_else(|| bad("difficulty is required."))?,
        access_delay_s: opt_num(args, "access_delay_s")?,
        eating_duration_s: opt_num(args, "eating_duration_s")?,
        access_attempts: opt_int(args, "access_attempts")?,
        observation_note: text(args, "observation_note"),
        source_kind: text(args, "source_kind").unwrap_or_else(|| "manual".to_owned()),
        source_label: text(args, "source_label"),
        confidence: opt_num(args, "confidence")?,
        device_id: text(args, "device_id"),
        external_id: text(args, "external_id"),
    };
    let r = record_visit(&state.db, user.household_id, &user.audit_actor(), input)
        .await
        .map_err(user_err)?;
    Ok(json!({"visit": r.visit, "created": r.created, "updated": r.updated, "message": r.message}))
}

async fn owned_pet(state: &AppState, user: &UserAccount, pet_id: i64) -> Result<(), (i32, String)> {
    db::get_pet(&state.db, user.household_id, pet_id)
        .await
        .map_err(|e| (-32603, e.to_string()))?
        .ok_or_else(|| bad("That pet is not in this household."))?;
    Ok(())
}

async fn list_tool(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = int(args, "pet_id")?;
    owned_pet(state, user, pet_id).await?;
    let days = opt_int(args, "days")?.unwrap_or(7).clamp(1, 90);
    let limit = opt_int(args, "limit")?.unwrap_or(100).clamp(1, 500) as u64;
    let include_deleted = args
        .get("include_deleted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let visits = list_visits(
        &state.db,
        user.household_id,
        pet_id,
        &since_date(days),
        include_deleted,
        limit,
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"visits": visits, "days": days}))
}

async fn summary_tool(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let pet_id = int(args, "pet_id")?;
    owned_pet(state, user, pet_id).await?;
    let days = opt_int(args, "days")?.unwrap_or(14).clamp(1, 90);
    let visits = list_visits(
        &state.db,
        user.household_id,
        pet_id,
        &since_date(days),
        false,
        500,
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"days": summarize(&visits), "period_days": days, "caveat": SUMMARY_CAVEAT}))
}

async fn review_tool(state: &AppState, user: &UserAccount, args: &Value) -> ToolResult {
    let visit = review_visit(
        &state.db,
        user.household_id,
        &user.audit_actor(),
        int(args, "visit_id")?,
        &text(args, "action").ok_or_else(|| bad("action is required."))?,
        text(args, "note").as_deref(),
    )
    .await
    .map_err(user_err)?;
    Ok(json!({"visit": visit}))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fx {
        db: DatabaseConnection,
        hh: i64,
        actor: String,
        pet: i64,
        stranger_hh: i64,
    }

    async fn fx() -> Fx {
        let database = db::connect("sqlite::memory:").await.unwrap();
        db::migrate(&database).await.unwrap();
        db::migrate(&database).await.unwrap();
        let owner = db::create_account(&database, "bowl@test.local", "Owner", "hash")
            .await
            .unwrap();
        let stranger = db::create_account(&database, "x@test.local", "X", "hash")
            .await
            .unwrap();
        let pet = db::create_pet(
            &database,
            owner.household_id,
            &owner.audit_actor(),
            "Nori",
            "Cat",
            None,
            None,
        )
        .await
        .unwrap();
        Fx {
            db: database,
            hh: owner.household_id,
            actor: owner.audit_actor(),
            pet,
            stranger_hh: stranger.household_id,
        }
    }

    fn input(pet: i64, minutes_ago: i64) -> VisitInput {
        let start = Utc::now() - Duration::minutes(minutes_ago);
        VisitInput {
            pet_id: pet,
            started_at: start.to_rfc3339(),
            ended_at: Some((start + Duration::seconds(90)).to_rfc3339()),
            visitor: "pet".into(),
            outcome: "ate".into(),
            difficulty: "none".into(),
            access_delay_s: Some(3.0),
            eating_duration_s: Some(60.0),
            access_attempts: Some(1),
            source_kind: "automated".into(),
            source_label: Some("test camera".into()),
            confidence: Some(0.9),
            external_id: Some(format!("cam:{minutes_ago}")),
            ..VisitInput::default()
        }
    }

    #[tokio::test]
    async fn records_and_is_idempotent_by_external_id() {
        let f = fx().await;
        let a = record_visit(&f.db, f.hh, &f.actor, input(f.pet, 30))
            .await
            .unwrap();
        assert!(a.created);
        let mut again = input(f.pet, 30);
        again.difficulty = "some".into();
        let b = record_visit(&f.db, f.hh, &f.actor, again).await.unwrap();
        assert!(b.updated && !b.created);
        assert_eq!(a.visit.id, b.visit.id);
        assert_eq!(b.visit.difficulty, "some");
        let all = list_visits(&f.db, f.hh, f.pet, &since_date(7), false, 100)
            .await
            .unwrap();
        assert_eq!(all.len(), 1);
    }

    #[tokio::test]
    async fn owner_review_and_deletion_win_over_resends() {
        let f = fx().await;
        let a = record_visit(&f.db, f.hh, &f.actor, input(f.pet, 20))
            .await
            .unwrap();
        review_visit(
            &f.db,
            f.hh,
            &f.actor,
            a.visit.id,
            "dispute",
            Some("that was Miso"),
        )
        .await
        .unwrap();
        let mut resend = input(f.pet, 20);
        resend.outcome = "could_not_access".into();
        let r = record_visit(&f.db, f.hh, &f.actor, resend).await.unwrap();
        assert!(!r.updated);
        assert_eq!(r.visit.outcome, "ate");
        assert_eq!(r.visit.review_status, "disputed");

        let b = record_visit(&f.db, f.hh, &f.actor, input(f.pet, 10))
            .await
            .unwrap();
        review_visit(&f.db, f.hh, &f.actor, b.visit.id, "delete", None)
            .await
            .unwrap();
        let r = record_visit(&f.db, f.hh, &f.actor, input(f.pet, 10))
            .await
            .unwrap();
        assert!(!r.created && !r.updated);
        assert_eq!(r.visit.status, "deleted");
        assert!(
            list_visits(&f.db, f.hh, f.pet, &since_date(7), false, 100)
                .await
                .unwrap()
                .iter()
                .all(|v| v.id != b.visit.id)
        );
        review_visit(&f.db, f.hh, &f.actor, b.visit.id, "restore", None)
            .await
            .unwrap();
        assert_eq!(
            get_visit(&f.db, f.hh, b.visit.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            "active"
        );
    }

    #[tokio::test]
    async fn rejects_bad_times_and_values() {
        let f = fx().await;
        let mut future = input(f.pet, -60);
        future.external_id = None;
        assert!(record_visit(&f.db, f.hh, &f.actor, future).await.is_err());

        let mut backwards = input(f.pet, 30);
        backwards.ended_at = Some((Utc::now() - Duration::hours(2)).to_rfc3339());
        assert!(
            record_visit(&f.db, f.hh, &f.actor, backwards)
                .await
                .is_err()
        );

        let mut no_offset = input(f.pet, 30);
        no_offset.started_at = "2026-11-30 08:00".into();
        assert!(
            record_visit(&f.db, f.hh, &f.actor, no_offset)
                .await
                .is_err()
        );

        let mut neg = input(f.pet, 30);
        neg.eating_duration_s = Some(-1.0);
        assert!(record_visit(&f.db, f.hh, &f.actor, neg).await.is_err());

        let mut conf = input(f.pet, 30);
        conf.confidence = Some(1.5);
        assert!(record_visit(&f.db, f.hh, &f.actor, conf).await.is_err());

        let mut unlabeled = input(f.pet, 30);
        unlabeled.source_label = None;
        assert!(
            record_visit(&f.db, f.hh, &f.actor, unlabeled)
                .await
                .is_err()
        );

        let mut bad_enum = input(f.pet, 30);
        bad_enum.outcome = "starving".into();
        assert!(record_visit(&f.db, f.hh, &f.actor, bad_enum).await.is_err());

        let mut wrong_day = input(f.pet, 30);
        wrong_day.local_date = Some("2020-01-01".into());
        assert!(
            record_visit(&f.db, f.hh, &f.actor, wrong_day)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn household_scoped() {
        let f = fx().await;
        assert!(
            record_visit(&f.db, f.stranger_hh, "user:999", input(f.pet, 30))
                .await
                .is_err()
        );
        let a = record_visit(&f.db, f.hh, &f.actor, input(f.pet, 30))
            .await
            .unwrap();
        assert!(
            get_visit(&f.db, f.stranger_hh, a.visit.id)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            review_visit(&f.db, f.stranger_hh, "user:999", a.visit.id, "delete", None)
                .await
                .is_err()
        );
        // The same external_id in another household is independent.
        let other_pet = db::create_pet(&f.db, f.stranger_hh, "user:999", "Pip", "Cat", None, None)
            .await
            .unwrap();
        assert!(
            record_visit(&f.db, f.stranger_hh, "user:999", input(other_pet, 30))
                .await
                .unwrap()
                .created
        );
    }

    #[test]
    fn summary_counts_only_the_pet_and_skips_disputed() {
        let base = |id: i64,
                    visitor: &str,
                    outcome: &str,
                    difficulty: &str,
                    eat: Option<f64>,
                    delay: Option<f64>,
                    review: &str| BowlVisit {
            id,
            pet_id: 1,
            bowl_id: None,
            bowl_name: None,
            started_at: "2026-11-30T08:00:00+01:00".into(),
            ended_at: None,
            local_date: "2026-11-30".into(),
            visitor: visitor.into(),
            outcome: outcome.into(),
            difficulty: difficulty.into(),
            access_delay_s: delay,
            eating_duration_s: eat,
            access_attempts: None,
            observation_note: None,
            source_kind: "automated".into(),
            source_label: Some("t".into()),
            confidence: None,
            device_id: None,
            external_id: None,
            review_status: review.into(),
            review_note: None,
            status: "active".into(),
            recorded_by: "t".into(),
            recorded_at: "t".into(),
        };
        let visits = vec![
            base(
                1,
                "pet",
                "ate",
                "none",
                Some(120.0),
                Some(2.0),
                "unreviewed",
            ),
            base(2, "pet", "ate", "some", None, Some(8.0), "confirmed"),
            base(
                3,
                "pet",
                "could_not_access",
                "marked",
                None,
                None,
                "unreviewed",
            ),
            base(
                4,
                "other_animal",
                "left_without_trying",
                "none",
                None,
                None,
                "unreviewed",
            ),
            base(5, "unknown", "unknown", "unknown", None, None, "unreviewed"),
            base(6, "pet", "ate", "none", Some(999.0), Some(1.0), "disputed"),
        ];
        let days = summarize(&visits);
        assert_eq!(days.len(), 1);
        let d = &days[0];
        assert_eq!(d.pet_visits, 3);
        assert_eq!(d.meals, 2);
        assert_eq!(d.eating_seconds_known, 120.0);
        assert_eq!(d.visits_with_unknown_eating_time, 1);
        assert_eq!(d.could_not_access, 1);
        assert_eq!(d.with_difficulty, 2);
        assert_eq!(d.median_access_delay_s, Some(5.0));
        assert_eq!(d.other_animal_visits, 1);
        assert_eq!(d.unidentified_visits, 1);
        assert_eq!(d.disputed_excluded, 1);
    }
}
