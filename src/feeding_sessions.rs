//! Weigh-in / weigh-out feeding sessions with ordinary bowls and a kitchen
//! scale.
//!
//! Workflow: weigh the empty bowl (tare) or reuse its saved empty weight,
//! add one identified food and weigh bowl + food, then later weigh bowl +
//! leftovers before discarding them. Open sessions persist across devices and
//! conversations; closing one computes quantities deterministically.
//!
//! Invariants:
//! - Measured facts (offered, top-ups, removed/spilled, leftovers) are stored
//!   separately from the estimated consumption derived from them.
//! - Every active measurement is replayed in order by [`evaluate`]; interim
//!   weighings never add to totals, so they cannot double count.
//! - Readings are explicitly `gross` (bowl + food) or `net` (food only). Gross
//!   readings need a known tare; gross and net are never mixed silently.
//! - Negative, non-finite, impossible or unexplained increasing readings are
//!   rejected (ask about a top-up) rather than clamped.
//! - An open session never counts as eaten food. Closing writes diary entries;
//!   reopening or cancelling never leaves confirmed consumption behind.
//! - Shared bowls, unknown attribution and mixed foods never produce guessed
//!   per-pet or per-food quantities.
//! - Diary entries are dated on the day the food was offered (`fed_on` of the
//!   session), including overnight sessions; both server times are kept.

use anyhow::{Result, anyhow};
use chrono::{DateTime, Duration, Utc};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbBackend, QueryResult, Statement,
    TransactionTrait,
};
use serde::Serialize;

use crate::food_library::normalize_alias;
use crate::nutrition::{self, NutritionSnapshot};

pub const MIGRATION_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS feeding_bowls (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    name TEXT NOT NULL,
    aliases_json TEXT NOT NULL DEFAULT '[]',
    empty_weight_g REAL CHECK(empty_weight_g IS NULL OR empty_weight_g >= 0),
    empty_weight_measured_at TEXT,
    assigned_pet_id INTEGER REFERENCES pets(id) ON DELETE SET NULL,
    notes TEXT,
    archived INTEGER NOT NULL DEFAULT 0,
    created_by TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_feeding_bowls_household
    ON feeding_bowls(household_id, archived, name);

CREATE TABLE IF NOT EXISTS feeding_sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    pet_id INTEGER NOT NULL REFERENCES pets(id) ON DELETE CASCADE,
    bowl_id INTEGER REFERENCES feeding_bowls(id) ON DELETE SET NULL,
    bowl_name TEXT,
    status TEXT NOT NULL DEFAULT 'open' CHECK(status IN ('open','closed','cancelled')),
    tare_g REAL CHECK(tare_g IS NULL OR tare_g >= 0),
    tare_source TEXT NOT NULL DEFAULT 'none' CHECK(tare_source IN ('fresh','saved_bowl','none')),
    tare_measured_at TEXT,
    fed_on TEXT NOT NULL,
    observed_start_at TEXT,
    opened_at TEXT NOT NULL,
    opened_by TEXT NOT NULL,
    original_wording TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT 'manual_web',
    device_id TEXT,
    closed_at TEXT,
    closed_by TEXT,
    observed_end_at TEXT,
    close_wording TEXT,
    leftover_disposition TEXT
        CHECK(leftover_disposition IS NULL OR leftover_disposition IN ('discarded','retained','unknown')),
    attribution TEXT
        CHECK(attribution IS NULL OR attribution IN ('single_pet','shared_unattributed','unknown')),
    offered_g REAL,
    topped_up_g REAL,
    removed_g REAL,
    leftover_g REAL,
    disappearance_g REAL,
    estimated_eaten_g REAL,
    estimated_kcal REAL,
    estimate_status TEXT,
    estimate_note TEXT,
    updated_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_feeding_sessions_open
    ON feeding_sessions(household_id, status, pet_id, bowl_id);

CREATE TABLE IF NOT EXISTS feeding_measurements (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    session_id INTEGER NOT NULL REFERENCES feeding_sessions(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('initial','interim','top_up','removed','final')),
    gross_g REAL,
    net_g REAL,
    amount_g REAL,
    before_gross_g REAL,
    before_net_g REAL,
    food_item_id INTEGER REFERENCES food_items(id) ON DELETE SET NULL,
    food_item_version INTEGER,
    food_snapshot_json TEXT,
    status TEXT NOT NULL DEFAULT 'active' CHECK(status IN ('active','deleted')),
    observed_at TEXT,
    recorded_at TEXT NOT NULL,
    recorded_by TEXT NOT NULL,
    original_wording TEXT,
    notes TEXT,
    device_id TEXT
);
CREATE INDEX IF NOT EXISTS idx_feeding_measurements_session
    ON feeding_measurements(household_id, session_id, status, id);

CREATE TABLE IF NOT EXISTS feeding_requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    household_id INTEGER NOT NULL REFERENCES households(id),
    idempotency_key TEXT NOT NULL,
    operation TEXT NOT NULL,
    session_id INTEGER NOT NULL,
    measurement_id INTEGER,
    created_at TEXT NOT NULL,
    UNIQUE(household_id, idempotency_key)
);
"#;

/// Largest plausible single scale reading (bowl + food), in grams.
pub const MAX_WEIGHT_G: f64 = 20_000.0;
pub const ALLOWED_ATTRIBUTION: &[&str] = &["single_pet", "shared_unattributed", "unknown"];
pub const ALLOWED_DISPOSITION: &[&str] = &["discarded", "retained", "unknown"];

// ---------------------------------------------------------------------------
// Pure, deterministic session arithmetic
// ---------------------------------------------------------------------------

/// One scale reading: exactly one of gross (bowl + food) or net (food only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Reading {
    pub gross_g: Option<f64>,
    pub net_g: Option<f64>,
}

impl Reading {
    #[cfg(test)]
    pub fn gross(g: f64) -> Self {
        Self {
            gross_g: Some(g),
            net_g: None,
        }
    }
    #[cfg(test)]
    pub fn net(g: f64) -> Self {
        Self {
            gross_g: None,
            net_g: Some(g),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.gross_g.is_none() && self.net_g.is_none()
    }
}

fn check_weight(value: f64, field: &str) -> Result<f64, String> {
    if !value.is_finite() || value < 0.0 || value > MAX_WEIGHT_G {
        return Err(format!(
            "{field} must be a finite weight between 0 and {MAX_WEIGHT_G} g."
        ));
    }
    Ok(value)
}

/// Converts a reading to net grams of food. Gross readings require a tare and
/// may not be lighter than the empty bowl.
pub fn net_of(reading: Reading, tare_g: Option<f64>, field: &str) -> Result<f64, String> {
    match (reading.gross_g, reading.net_g) {
        (Some(_), Some(_)) => Err(format!(
            "{field}: give either a gross (bowl + food) or a net (food only) reading, not both."
        )),
        (None, None) => Err(format!(
            "{field}: a gross or net reading in grams is required."
        )),
        (None, Some(net)) => check_weight(net, field),
        (Some(gross), None) => {
            let gross = check_weight(gross, field)?;
            let Some(tare) = tare_g else {
                return Err(format!(
                    "{field}: a gross reading needs the empty bowl weight. Weigh the empty bowl (tare_g), explicitly use the bowl's saved tare, or give a net reading."
                ));
            };
            if gross < tare {
                return Err(format!(
                    "{field}: gross reading {} g is lighter than the empty bowl ({} g). Check the reading or the tare.",
                    nutrition::fmt_num(gross),
                    nutrition::fmt_num(tare)
                ));
            }
            Ok(round2(gross - tare))
        }
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

#[derive(Clone, Debug, PartialEq)]
pub enum MeasurementKind {
    Initial,
    Interim,
    TopUp,
    Removed,
    Final,
}

impl MeasurementKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "initial" => Some(Self::Initial),
            "interim" => Some(Self::Interim),
            "top_up" => Some(Self::TopUp),
            "removed" => Some(Self::Removed),
            "final" => Some(Self::Final),
            _ => None,
        }
    }
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Initial => "initial",
            Self::Interim => "interim",
            Self::TopUp => "top_up",
            Self::Removed => "removed",
            Self::Final => "final",
        }
    }
}

/// Input to [`evaluate`]: one active measurement, in recording order.
#[derive(Clone, Debug)]
pub struct MeasurementCalc {
    pub kind: MeasurementKind,
    pub reading: Reading,
    /// Net grams added (top-up) or taken out (removed/spilled), measured
    /// separately.
    pub amount_g: Option<f64>,
    /// For a top-up weighed in the bowl: the reading just before adding food.
    pub before: Reading,
    /// Stable identity of the food added (initial/top-up).
    pub food_key: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct FoodOffered {
    pub food_key: String,
    pub offered_g: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct SessionTotals {
    pub initial_g: f64,
    pub topped_up_g: f64,
    /// Initial food plus explicit top-ups.
    pub offered_g: f64,
    /// Separately known removed or spilled food (never counted as eaten).
    pub removed_g: f64,
    /// Most food that can still be in the bowl given the measurements.
    pub max_in_bowl_g: f64,
    pub last_reading_g: f64,
    pub interim_readings: usize,
    pub leftover_g: Option<f64>,
    /// offered − removed − leftover; only once a final weight exists.
    pub disappearance_g: Option<f64>,
    pub foods: Vec<FoodOffered>,
}

/// Replays a session's active measurements, validating each step.
pub fn evaluate(
    tare_g: Option<f64>,
    measurements: &[MeasurementCalc],
) -> Result<SessionTotals, String> {
    let mut totals = SessionTotals::default();
    let mut started = false;
    let mut finished = false;
    let mut level = 0.0_f64;
    let add_food = |totals: &mut SessionTotals, key: &Option<String>, grams: f64| {
        let key = key.clone().unwrap_or_else(|| "unknown".into());
        if let Some(f) = totals.foods.iter_mut().find(|f| f.food_key == key) {
            f.offered_g = round2(f.offered_g + grams);
        } else {
            totals.foods.push(FoodOffered {
                food_key: key,
                offered_g: round2(grams),
            });
        }
    };
    for (i, m) in measurements.iter().enumerate() {
        let step = i + 1;
        if finished {
            return Err("The final (leftover) weight must be the last measurement.".into());
        }
        match m.kind {
            MeasurementKind::Initial => {
                if started {
                    return Err("A session has exactly one initial weighing.".into());
                }
                let net = net_of(m.reading, tare_g, "initial reading")?;
                if net <= 0.0 {
                    return Err(
                        "The initial reading shows no food in the bowl; weigh the bowl after adding food."
                            .into(),
                    );
                }
                started = true;
                level = net;
                totals.initial_g = net;
                totals.last_reading_g = net;
                add_food(&mut totals, &m.food_key, net);
            }
            _ if !started => {
                return Err("The first measurement must be the initial weighing.".into());
            }
            MeasurementKind::Interim => {
                let net = net_of(m.reading, tare_g, "interim reading")?;
                if net > level + 1e-9 {
                    return Err(format!(
                        "Interim reading (step {step}) shows {} g of food but at most {} g can be in the bowl. If food was added, record a top_up; otherwise check the reading.",
                        nutrition::fmt_num(net),
                        nutrition::fmt_num(level)
                    ));
                }
                level = net;
                totals.last_reading_g = net;
                totals.interim_readings += 1;
            }
            MeasurementKind::TopUp => {
                let added = match (m.amount_g, m.before.is_empty(), m.reading.is_empty()) {
                    (Some(amount), true, true) => {
                        let amount = check_weight(amount, "top-up amount")?;
                        level += amount;
                        amount
                    }
                    (None, false, false) => {
                        let before = net_of(m.before, tare_g, "reading before top-up")?;
                        let after = net_of(m.reading, tare_g, "reading after top-up")?;
                        if before > level + 1e-9 {
                            return Err(format!(
                                "Reading before the top-up ({} g) is more than can be in the bowl ({} g).",
                                nutrition::fmt_num(before),
                                nutrition::fmt_num(level)
                            ));
                        }
                        level = after;
                        totals.last_reading_g = after;
                        round2(after - before)
                    }
                    _ => {
                        return Err(
                            "A top-up needs either amount_g (food added, weighed separately) or readings before and after adding food."
                                .into(),
                        );
                    }
                };
                if added <= 0.0 {
                    return Err("A top-up must add more than 0 g of food.".into());
                }
                totals.topped_up_g = round2(totals.topped_up_g + added);
                add_food(&mut totals, &m.food_key, added);
            }
            MeasurementKind::Removed => {
                let amount = check_weight(
                    m.amount_g
                        .ok_or("Removed or spilled food needs amount_g (weighed separately).")?,
                    "removed amount",
                )?;
                if amount <= 0.0 {
                    return Err("Removed amount must be more than 0 g.".into());
                }
                if amount > level + 1e-9 {
                    return Err(format!(
                        "Removed {} g but at most {} g can be in the bowl.",
                        nutrition::fmt_num(amount),
                        nutrition::fmt_num(level)
                    ));
                }
                level = round2(level - amount);
                totals.removed_g = round2(totals.removed_g + amount);
            }
            MeasurementKind::Final => {
                let net = net_of(m.reading, tare_g, "leftover reading")?;
                if net > level + 1e-9 {
                    return Err(format!(
                        "Leftover reading shows {} g but at most {} g can be in the bowl. Was food added (top_up), or is the tare/reading wrong?",
                        nutrition::fmt_num(net),
                        nutrition::fmt_num(level)
                    ));
                }
                finished = true;
                totals.leftover_g = Some(net);
                totals.last_reading_g = net;
                level = net;
            }
        }
    }
    if !started {
        return Err("The session has no initial weighing.".into());
    }
    totals.offered_g = round2(totals.initial_g + totals.topped_up_g);
    totals.max_in_bowl_g = round2(level);
    if let Some(left) = totals.leftover_g {
        let gone = round2(totals.offered_g - totals.removed_g - left);
        if gone < 0.0 {
            return Err("Measurements give a negative disappearance; check the readings.".into());
        }
        totals.disappearance_g = Some(gone);
    }
    Ok(totals)
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SessionEstimate {
    /// `estimated` (single pet, single food), `mixed_foods_unallocated`,
    /// or `unattributed` (shared bowl / unknown eater).
    pub status: String,
    pub estimated_eaten_g: Option<f64>,
    pub note: String,
}

/// Turns closed-session totals into an eating estimate without guessing who
/// ate it or how a mixed bowl splits.
pub fn estimate(totals: &SessionTotals, attribution: &str) -> SessionEstimate {
    let gone = totals.disappearance_g.unwrap_or(0.0);
    let measured = format!(
        "Offered {} g{}{}; leftover {} g; {} g disappeared.",
        nutrition::fmt_num(totals.offered_g),
        if totals.topped_up_g > 0.0 {
            format!(
                " (incl. {} g top-up)",
                nutrition::fmt_num(totals.topped_up_g)
            )
        } else {
            String::new()
        },
        if totals.removed_g > 0.0 {
            format!(
                "; {} g removed/spilled",
                nutrition::fmt_num(totals.removed_g)
            )
        } else {
            String::new()
        },
        nutrition::fmt_num(totals.leftover_g.unwrap_or(0.0)),
        nutrition::fmt_num(gone)
    );
    if attribution != "single_pet" {
        return SessionEstimate {
            status: "unattributed".into(),
            estimated_eaten_g: None,
            note: format!(
                "{measured} Bowl was shared or the eater is unknown, so this pet's intake is unknown (not assumed)."
            ),
        };
    }
    if totals.foods.len() > 1 {
        return SessionEstimate {
            status: "mixed_foods_unallocated".into(),
            estimated_eaten_g: Some(gone),
            note: format!(
                "{measured} Several foods were mixed in the bowl; the split between them is not guessed, so calories stay unknown."
            ),
        };
    }
    SessionEstimate {
        status: "estimated".into(),
        estimated_eaten_g: Some(gone),
        note: format!(
            "{measured} Disappearance is an estimate of intake (evaporation or spills can bias it)."
        ),
    }
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct Bowl {
    pub id: i64,
    pub name: String,
    pub aliases: Vec<String>,
    pub empty_weight_g: Option<f64>,
    pub empty_weight_measured_at: Option<String>,
    pub assigned_pet_id: Option<i64>,
    pub notes: Option<String>,
    pub archived: bool,
    pub updated_at: String,
}

impl Bowl {
    pub fn tare_label(&self) -> String {
        match (
            self.empty_weight_g,
            self.empty_weight_measured_at.as_deref(),
        ) {
            (Some(w), Some(at)) => format!(
                "Empty {} g (weighed {})",
                nutrition::fmt_num(w),
                at.get(..10).unwrap_or(at)
            ),
            (Some(w), None) => format!("Empty {} g", nutrition::fmt_num(w)),
            _ => "Empty weight not saved".into(),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedingMeasurement {
    pub id: i64,
    pub kind: String,
    pub gross_g: Option<f64>,
    pub net_g: Option<f64>,
    pub amount_g: Option<f64>,
    pub before_gross_g: Option<f64>,
    pub before_net_g: Option<f64>,
    pub food_item_id: Option<i64>,
    pub food_item_version: Option<i64>,
    pub food_name: Option<String>,
    #[serde(skip)]
    pub food_snapshot: Option<NutritionSnapshot>,
    pub status: String,
    pub observed_at: Option<String>,
    pub recorded_at: String,
    pub recorded_by: String,
    pub original_wording: Option<String>,
    pub notes: Option<String>,
    pub device_id: Option<String>,
}

impl FeedingMeasurement {
    fn food_key(&self) -> Option<String> {
        match (self.food_item_id, self.food_snapshot.as_ref()) {
            (Some(id), _) => Some(format!("food:{id}")),
            (None, Some(s)) => Some(format!("adhoc:{}", normalize_alias(&s.food_name))),
            _ => None,
        }
    }

    fn to_calc(&self) -> Option<MeasurementCalc> {
        Some(MeasurementCalc {
            kind: MeasurementKind::parse(&self.kind)?,
            reading: Reading {
                gross_g: self.gross_g,
                net_g: self.net_g,
            },
            amount_g: self.amount_g,
            before: Reading {
                gross_g: self.before_gross_g,
                net_g: self.before_net_g,
            },
            food_key: self.food_key(),
        })
    }

    pub fn label(&self) -> String {
        let reading = match (self.gross_g, self.net_g) {
            (Some(g), _) => format!("{} g gross", nutrition::fmt_num(g)),
            (None, Some(n)) => format!("{} g net", nutrition::fmt_num(n)),
            _ => String::new(),
        };
        let kind = match self.kind.as_str() {
            "initial" => "Start",
            "interim" => "Check",
            "top_up" => "Top-up",
            "removed" => "Removed/spilled",
            "final" => "Leftover",
            other => other,
        };
        let detail = match (self.kind.as_str(), self.amount_g) {
            ("top_up" | "removed", Some(a)) => format!("{} g", nutrition::fmt_num(a)),
            _ => reading,
        };
        match self.food_name.as_deref() {
            Some(food) if matches!(self.kind.as_str(), "initial" | "top_up") => {
                format!("{kind}: {detail} · {food}")
            }
            _ => format!("{kind}: {detail}"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedingSession {
    pub id: i64,
    pub pet_id: i64,
    pub bowl_id: Option<i64>,
    pub bowl_name: Option<String>,
    pub status: String,
    pub tare_g: Option<f64>,
    pub tare_source: String,
    pub tare_measured_at: Option<String>,
    pub fed_on: String,
    pub observed_start_at: Option<String>,
    pub opened_at: String,
    pub opened_by: String,
    pub original_wording: String,
    pub source: String,
    pub device_id: Option<String>,
    pub closed_at: Option<String>,
    pub closed_by: Option<String>,
    pub observed_end_at: Option<String>,
    pub close_wording: Option<String>,
    pub leftover_disposition: Option<String>,
    pub attribution: Option<String>,
    pub offered_g: Option<f64>,
    pub topped_up_g: Option<f64>,
    pub removed_g: Option<f64>,
    pub leftover_g: Option<f64>,
    pub disappearance_g: Option<f64>,
    pub estimated_eaten_g: Option<f64>,
    pub estimated_kcal: Option<f64>,
    pub estimate_status: Option<String>,
    pub estimate_note: Option<String>,
    pub updated_at: String,
}

impl FeedingSession {
    pub fn summary_label(&self) -> String {
        let g = |v: Option<f64>| v.map(nutrition::fmt_num).unwrap_or_else(|| "?".into());
        match self.status.as_str() {
            "closed" => {
                let eaten = match self.estimated_eaten_g {
                    Some(e) => format!("~{} g eaten (est.)", nutrition::fmt_num(e)),
                    None => "intake unknown (unattributed)".into(),
                };
                let kcal = match self.estimated_kcal {
                    Some(k) => format!(" · ~{} kcal", nutrition::fmt_num(k.round())),
                    None => " · kcal unknown".into(),
                };
                format!(
                    "Offered {} g · leftover {} g ({}) · {eaten}{kcal}",
                    g(self.offered_g),
                    g(self.leftover_g),
                    self.leftover_disposition.as_deref().unwrap_or("unknown")
                )
            }
            "cancelled" => "Cancelled — no intake recorded".into(),
            _ => "Open — nothing counted as eaten until closed".into(),
        }
    }
}

/// A session with its measurements, replayed totals and resulting entries.
#[derive(Clone, Debug, Serialize)]
pub struct SessionView {
    pub session: FeedingSession,
    pub measurements: Vec<FeedingMeasurement>,
    pub totals: Option<SessionTotals>,
    pub totals_error: Option<String>,
    pub diary_entry_ids: Vec<i64>,
    pub pet_name: Option<String>,
}

impl SessionView {
    pub fn food_names(&self) -> String {
        let mut names: Vec<String> = Vec::new();
        for m in &self.measurements {
            if let Some(n) = &m.food_name
                && !names.contains(n)
            {
                names.push(n.clone());
            }
        }
        names.join(" + ")
    }
    pub fn offered_label(&self) -> String {
        self.totals
            .as_ref()
            .map(|t| format!("{} g", nutrition::fmt_num(t.offered_g)))
            .unwrap_or_else(|| "?".into())
    }
    pub fn max_in_bowl_label(&self) -> String {
        self.totals
            .as_ref()
            .map(|t| format!("{} g", nutrition::fmt_num(t.max_in_bowl_g)))
            .unwrap_or_else(|| "?".into())
    }
}

fn bowl_from_row(row: &QueryResult) -> Result<Bowl> {
    let aliases_raw: String = row.try_get("", "aliases_json")?;
    let archived: i64 = row.try_get("", "archived")?;
    Ok(Bowl {
        id: row.try_get("", "id")?,
        name: row.try_get("", "name")?,
        aliases: serde_json::from_str(&aliases_raw).unwrap_or_default(),
        empty_weight_g: row.try_get("", "empty_weight_g")?,
        empty_weight_measured_at: row.try_get("", "empty_weight_measured_at")?,
        assigned_pet_id: row.try_get("", "assigned_pet_id")?,
        notes: row.try_get("", "notes")?,
        archived: archived != 0,
        updated_at: row.try_get("", "updated_at")?,
    })
}

fn session_from_row(row: &QueryResult) -> Result<FeedingSession> {
    Ok(FeedingSession {
        id: row.try_get("", "id")?,
        pet_id: row.try_get("", "pet_id")?,
        bowl_id: row.try_get("", "bowl_id")?,
        bowl_name: row.try_get("", "bowl_name")?,
        status: row.try_get("", "status")?,
        tare_g: row.try_get("", "tare_g")?,
        tare_source: row.try_get("", "tare_source")?,
        tare_measured_at: row.try_get("", "tare_measured_at")?,
        fed_on: row.try_get("", "fed_on")?,
        observed_start_at: row.try_get("", "observed_start_at")?,
        opened_at: row.try_get("", "opened_at")?,
        opened_by: row.try_get("", "opened_by")?,
        original_wording: row.try_get("", "original_wording")?,
        source: row.try_get("", "source")?,
        device_id: row.try_get("", "device_id")?,
        closed_at: row.try_get("", "closed_at")?,
        closed_by: row.try_get("", "closed_by")?,
        observed_end_at: row.try_get("", "observed_end_at")?,
        close_wording: row.try_get("", "close_wording")?,
        leftover_disposition: row.try_get("", "leftover_disposition")?,
        attribution: row.try_get("", "attribution")?,
        offered_g: row.try_get("", "offered_g")?,
        topped_up_g: row.try_get("", "topped_up_g")?,
        removed_g: row.try_get("", "removed_g")?,
        leftover_g: row.try_get("", "leftover_g")?,
        disappearance_g: row.try_get("", "disappearance_g")?,
        estimated_eaten_g: row.try_get("", "estimated_eaten_g")?,
        estimated_kcal: row.try_get("", "estimated_kcal")?,
        estimate_status: row.try_get("", "estimate_status")?,
        estimate_note: row.try_get("", "estimate_note")?,
        updated_at: row.try_get("", "updated_at")?,
    })
}

fn measurement_from_row(row: &QueryResult) -> Result<FeedingMeasurement> {
    let snapshot: Option<NutritionSnapshot> = row
        .try_get::<Option<String>>("", "food_snapshot_json")?
        .and_then(|raw| serde_json::from_str(&raw).ok());
    Ok(FeedingMeasurement {
        id: row.try_get("", "id")?,
        kind: row.try_get("", "kind")?,
        gross_g: row.try_get("", "gross_g")?,
        net_g: row.try_get("", "net_g")?,
        amount_g: row.try_get("", "amount_g")?,
        before_gross_g: row.try_get("", "before_gross_g")?,
        before_net_g: row.try_get("", "before_net_g")?,
        food_item_id: row.try_get("", "food_item_id")?,
        food_item_version: row.try_get("", "food_item_version")?,
        food_name: snapshot.as_ref().map(display_snapshot_name),
        food_snapshot: snapshot,
        status: row.try_get("", "status")?,
        observed_at: row.try_get("", "observed_at")?,
        recorded_at: row.try_get("", "recorded_at")?,
        recorded_by: row.try_get("", "recorded_by")?,
        original_wording: row.try_get("", "original_wording")?,
        notes: row.try_get("", "notes")?,
        device_id: row.try_get("", "device_id")?,
    })
}

fn display_snapshot_name(s: &NutritionSnapshot) -> String {
    let mut parts = Vec::new();
    if let Some(b) = s.brand.as_deref().filter(|b| !b.trim().is_empty()) {
        parts.push(b.trim());
    }
    parts.push(s.food_name.trim());
    if let Some(v) = s.variant.as_deref().filter(|v| !v.trim().is_empty()) {
        parts.push(v.trim());
    }
    parts.join(" · ")
}

// ---------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------

fn text_opt(raw: Option<&str>, max: usize, field: &str) -> Result<Option<String>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(v) if v.chars().count() <= max => Ok(Some(v.to_owned())),
        Some(_) => Err(anyhow!("{field} must be at most {max} characters.")),
    }
}

fn one_of(value: &str, allowed: &[&str], field: &str) -> Result<String> {
    if allowed.contains(&value) {
        Ok(value.to_owned())
    } else {
        Err(anyhow!(
            "Invalid {field} '{value}'; expected one of: {}.",
            allowed.join(", ")
        ))
    }
}

/// Owner-confirmed observation time (RFC3339). Must not be in the future
/// (small clock skew allowed) and not older than a year.
pub fn validate_observed_at(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let at = DateTime::parse_from_rfc3339(raw)
        .map_err(|_| anyhow!("observed_at must be an RFC3339 timestamp."))?
        .with_timezone(&Utc);
    let now = Utc::now();
    if at > now + Duration::minutes(5) {
        return Err(anyhow!("observed_at cannot be in the future."));
    }
    if at < now - Duration::days(366) {
        return Err(anyhow!("observed_at is more than a year ago."));
    }
    Ok(Some(at.to_rfc3339()))
}

fn bad_weight(value: Option<f64>, field: &str) -> Result<Option<f64>> {
    match value {
        None => Ok(None),
        Some(v) => check_weight(v, field).map(Some).map_err(|e| anyhow!(e)),
    }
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
            "feeding_session".into(),
            record_id.into(),
            detail.into(),
            Utc::now().to_rfc3339().into(),
        ],
    ))
    .await?;
    Ok(())
}

async fn pet_exists<C: ConnectionTrait>(conn: &C, household_id: i64, pet_id: i64) -> Result<bool> {
    Ok(conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT id FROM pets WHERE household_id=? AND id=?",
            [household_id.into(), pet_id.into()],
        ))
        .await?
        .is_some())
}

// ---------------------------------------------------------------------------
// Bowls
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct BowlInput {
    pub name: Option<String>,
    pub aliases: Option<Vec<String>>,
    pub empty_weight_g: Option<Option<f64>>,
    pub assigned_pet_id: Option<Option<i64>>,
    pub notes: Option<Option<String>>,
    pub archived: Option<bool>,
}

pub async fn list_bowls(
    db: &DatabaseConnection,
    household_id: i64,
    include_archived: bool,
) -> Result<Vec<Bowl>> {
    let sql = if include_archived {
        "SELECT * FROM feeding_bowls WHERE household_id=? ORDER BY archived, name"
    } else {
        "SELECT * FROM feeding_bowls WHERE household_id=? AND archived=0 ORDER BY name"
    };
    db.query_all(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        [household_id.into()],
    ))
    .await?
    .iter()
    .map(bowl_from_row)
    .collect()
}

pub async fn get_bowl<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    bowl_id: i64,
) -> Result<Option<Bowl>> {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT * FROM feeding_bowls WHERE household_id=? AND id=?",
        [household_id.into(), bowl_id.into()],
    ))
    .await?
    .as_ref()
    .map(bowl_from_row)
    .transpose()
}

/// Creates (no `bowl_id`) or updates a bowl. Saving an empty weight stamps
/// the server time it was measured.
pub async fn upsert_bowl(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    bowl_id: Option<i64>,
    input: BowlInput,
) -> Result<Bowl> {
    let existing = match bowl_id {
        Some(id) => Some(
            get_bowl(db, household_id, id)
                .await?
                .ok_or_else(|| anyhow!("Bowl not found in this household."))?,
        ),
        None => None,
    };
    let name = match (&input.name, &existing) {
        (Some(n), _) => {
            text_opt(Some(n), 80, "name")?.ok_or_else(|| anyhow!("name is required."))?
        }
        (None, Some(b)) => b.name.clone(),
        (None, None) => return Err(anyhow!("name is required for a new bowl.")),
    };
    let aliases = match (input.aliases, &existing) {
        (Some(list), _) => {
            let mut clean: Vec<String> = Vec::new();
            for a in list {
                if let Some(a) = text_opt(Some(&a), 80, "alias")?
                    && !clean
                        .iter()
                        .any(|c| normalize_alias(c) == normalize_alias(&a))
                {
                    clean.push(a);
                }
            }
            if clean.len() > 20 {
                return Err(anyhow!("A bowl can have at most 20 aliases."));
            }
            clean
        }
        (None, Some(b)) => b.aliases.clone(),
        (None, None) => Vec::new(),
    };
    let now = Utc::now().to_rfc3339();
    let (empty_weight, measured_at) = match (input.empty_weight_g, &existing) {
        (Some(w), _) => (bad_weight(w, "empty_weight_g")?, w.map(|_| now.clone())),
        (None, Some(b)) => (b.empty_weight_g, b.empty_weight_measured_at.clone()),
        (None, None) => (None, None),
    };
    let assigned = match (input.assigned_pet_id, &existing) {
        (Some(p), _) => p,
        (None, Some(b)) => b.assigned_pet_id,
        (None, None) => None,
    };
    if let Some(pid) = assigned
        && !pet_exists(db, household_id, pid).await?
    {
        return Err(anyhow!("Pet not found in this household."));
    }
    let notes = match (input.notes, &existing) {
        (Some(n), _) => text_opt(n.as_deref(), 500, "notes")?,
        (None, Some(b)) => b.notes.clone(),
        (None, None) => None,
    };
    let archived = input
        .archived
        .unwrap_or(existing.as_ref().is_some_and(|b| b.archived));
    // A bowl name or alias must identify one bowl in the household.
    let mut keys: Vec<String> = vec![normalize_alias(&name)];
    keys.extend(aliases.iter().map(|a| normalize_alias(a)));
    for other in list_bowls(db, household_id, false).await? {
        if Some(other.id) == bowl_id {
            continue;
        }
        let mut other_keys = vec![normalize_alias(&other.name)];
        other_keys.extend(other.aliases.iter().map(|a| normalize_alias(a)));
        if let Some(clash) = keys.iter().find(|k| other_keys.contains(k)) {
            return Err(anyhow!(
                "'{clash}' already names bowl #{} ({}); bowl names and aliases must be unique.",
                other.id,
                other.name
            ));
        }
    }
    let aliases_json = serde_json::to_string(&aliases)?;
    let tx = db.begin().await?;
    let row = match bowl_id {
        None => tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "INSERT INTO feeding_bowls(household_id,name,aliases_json,empty_weight_g,empty_weight_measured_at,assigned_pet_id,notes,archived,created_by,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?) RETURNING *",
                [
                    household_id.into(),
                    name.clone().into(),
                    aliases_json.into(),
                    empty_weight.into(),
                    measured_at.into(),
                    assigned.into(),
                    notes.into(),
                    i64::from(archived).into(),
                    actor.into(),
                    now.clone().into(),
                    now.into(),
                ],
            ))
            .await?,
        Some(id) => tx
            .query_one(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE feeding_bowls SET name=?,aliases_json=?,empty_weight_g=?,empty_weight_measured_at=?,assigned_pet_id=?,notes=?,archived=?,updated_at=? WHERE household_id=? AND id=? RETURNING *",
                [
                    name.clone().into(),
                    aliases_json.into(),
                    empty_weight.into(),
                    measured_at.into(),
                    assigned.into(),
                    notes.into(),
                    i64::from(archived).into(),
                    now.into(),
                    household_id.into(),
                    id.into(),
                ],
            ))
            .await?,
    }
    .ok_or_else(|| anyhow!("failed to save bowl"))?;
    let bowl = bowl_from_row(&row)?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "INSERT INTO audit_events(household_id,actor,action,record_type,record_id,detail,created_at) VALUES(?,?,?,?,?,?,?)",
        [
            household_id.into(),
            actor.into(),
            (if bowl_id.is_some() { "bowl.updated" } else { "bowl.created" }).into(),
            "feeding_bowl".into(),
            bowl.id.into(),
            format!("{} · {}", bowl.name, bowl.tare_label()).into(),
            Utc::now().to_rfc3339().into(),
        ],
    ))
    .await?;
    tx.commit().await?;
    Ok(bowl)
}

/// Resolves a bowl by id or by exact name/alias; never guesses.
pub async fn resolve_bowl(
    db: &DatabaseConnection,
    household_id: i64,
    bowl_id: Option<i64>,
    bowl_ref: Option<&str>,
) -> Result<Option<Bowl>> {
    if let Some(id) = bowl_id {
        return get_bowl(db, household_id, id)
            .await?
            .map(Some)
            .ok_or_else(|| anyhow!("Bowl not found in this household."));
    }
    let Some(r) = bowl_ref.map(normalize_alias).filter(|r| !r.is_empty()) else {
        return Ok(None);
    };
    let matches: Vec<Bowl> = list_bowls(db, household_id, false)
        .await?
        .into_iter()
        .filter(|b| {
            normalize_alias(&b.name) == r || b.aliases.iter().any(|a| normalize_alias(a) == r)
        })
        .collect();
    match matches.len() {
        0 => Err(anyhow!(
            "No bowl named '{}'. Use list_bowls or create one with upsert_bowl.",
            bowl_ref.unwrap_or_default()
        )),
        1 => Ok(matches.into_iter().next()),
        _ => Err(anyhow!(
            "Several bowls match '{}'; pass bowl_id.",
            bowl_ref.unwrap_or_default()
        )),
    }
}

// ---------------------------------------------------------------------------
// Food selection for a session
// ---------------------------------------------------------------------------

/// Which food goes into the bowl: a library food (id or unique alias) or an
/// ad-hoc name with unknown nutrition.
#[derive(Clone, Debug, Default)]
pub struct FoodChoice {
    pub food_item_id: Option<i64>,
    pub food_ref: Option<String>,
    pub food_name: Option<String>,
}

impl FoodChoice {
    pub fn is_empty(&self) -> bool {
        self.food_item_id.is_none()
            && self.food_ref.as_deref().is_none_or(|s| s.trim().is_empty())
            && self
                .food_name
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }
}

struct ResolvedFood {
    food_item_id: Option<i64>,
    version: Option<i64>,
    snapshot: NutritionSnapshot,
}

async fn resolve_food_choice(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: i64,
    choice: &FoodChoice,
) -> Result<ResolvedFood> {
    let food_id = match (choice.food_item_id, choice.food_ref.as_deref()) {
        (Some(id), _) => Some(id),
        (None, Some(r)) if !r.trim().is_empty() => {
            let res = crate::food_library::resolve_food(db, household_id, r, Some(pet_id)).await?;
            match res.food {
                Some(f) if res.status == "unique" => Some(f.id),
                _ => {
                    let options = res
                        .candidates
                        .iter()
                        .map(|c| format!("#{} {}", c.food_id, c.display_name))
                        .collect::<Vec<_>>()
                        .join("; ");
                    return Err(anyhow!(
                        "Food '{}' is {}. {}{}",
                        r.trim(),
                        res.status.replace('_', " "),
                        res.message,
                        if options.is_empty() {
                            String::new()
                        } else {
                            format!(" Candidates: {options}.")
                        }
                    ));
                }
            }
        }
        _ => None,
    };
    if let Some(id) = food_id {
        let food = nutrition::get_food(db, household_id, id)
            .await?
            .ok_or_else(|| anyhow!("Food item #{id} not found in this household."))?;
        return Ok(ResolvedFood {
            food_item_id: Some(food.id),
            version: Some(food.version),
            snapshot: food.to_snapshot(),
        });
    }
    let name = text_opt(choice.food_name.as_deref(), 140, "food_name")?.ok_or_else(|| {
        anyhow!(
            "Say which food is in the bowl: food_item_id, a library food_ref/alias, or food_name."
        )
    })?;
    Ok(ResolvedFood {
        food_item_id: None,
        version: None,
        snapshot: NutritionSnapshot {
            food_name: name,
            nutrition_confidence: "unknown".into(),
            ..Default::default()
        },
    })
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

async fn load_measurements<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    session_id: i64,
    include_deleted: bool,
) -> Result<Vec<FeedingMeasurement>> {
    let sql = if include_deleted {
        "SELECT * FROM feeding_measurements WHERE household_id=? AND session_id=? ORDER BY id"
    } else {
        "SELECT * FROM feeding_measurements WHERE household_id=? AND session_id=? AND status='active' ORDER BY id"
    };
    conn.query_all(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        sql,
        [household_id.into(), session_id.into()],
    ))
    .await?
    .iter()
    .map(measurement_from_row)
    .collect()
}

async fn load_session<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    session_id: i64,
) -> Result<Option<FeedingSession>> {
    conn.query_one(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "SELECT * FROM feeding_sessions WHERE household_id=? AND id=?",
        [household_id.into(), session_id.into()],
    ))
    .await?
    .as_ref()
    .map(session_from_row)
    .transpose()
}

fn replay(
    session: &FeedingSession,
    measurements: &[FeedingMeasurement],
) -> Result<SessionTotals, String> {
    let calcs: Vec<MeasurementCalc> = measurements
        .iter()
        .filter(|m| m.status == "active")
        .filter_map(FeedingMeasurement::to_calc)
        .collect();
    evaluate(session.tare_g, &calcs)
}

pub async fn get_session(
    db: &DatabaseConnection,
    household_id: i64,
    session_id: i64,
) -> Result<Option<SessionView>> {
    let Some(session) = load_session(db, household_id, session_id).await? else {
        return Ok(None);
    };
    Ok(Some(build_view(db, household_id, session).await?))
}

async fn build_view<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    session: FeedingSession,
) -> Result<SessionView> {
    let measurements = load_measurements(conn, household_id, session.id, false).await?;
    let (totals, totals_error) = match replay(&session, &measurements) {
        Ok(t) => (Some(t), None),
        Err(e) => (None, Some(e)),
    };
    let diary_entry_ids = conn
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT id FROM food_diary_entries WHERE household_id=? AND feeding_session_id=? AND status='active' ORDER BY id",
            [household_id.into(), session.id.into()],
        ))
        .await?
        .into_iter()
        .filter_map(|r| r.try_get::<i64>("", "id").ok())
        .collect();
    let pet_name = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT name FROM pets WHERE household_id=? AND id=?",
            [household_id.into(), session.pet_id.into()],
        ))
        .await?
        .and_then(|r| r.try_get::<String>("", "name").ok());
    Ok(SessionView {
        session,
        measurements,
        totals,
        totals_error,
        diary_entry_ids,
        pet_name,
    })
}

pub async fn list_sessions(
    db: &DatabaseConnection,
    household_id: i64,
    pet_id: Option<i64>,
    status: Option<&str>,
    limit: u64,
) -> Result<Vec<SessionView>> {
    let mut sql = String::from("SELECT * FROM feeding_sessions WHERE household_id=?");
    let mut values: Vec<sea_orm::Value> = vec![household_id.into()];
    if let Some(pid) = pet_id {
        sql.push_str(" AND pet_id=?");
        values.push(pid.into());
    }
    if let Some(st) = status.filter(|s| *s != "any") {
        one_of(st, &["open", "closed", "cancelled"], "status")?;
        sql.push_str(" AND status=?");
        values.push(st.into());
    }
    sql.push_str(" ORDER BY opened_at DESC, id DESC LIMIT ?");
    values.push(limit.clamp(1, 100).into());
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            values,
        ))
        .await?;
    let mut views = Vec::with_capacity(rows.len());
    for row in rows {
        views.push(build_view(db, household_id, session_from_row(&row)?).await?);
    }
    Ok(views)
}

/// Finds the one open session meant by an id, or by pet and/or bowl. Several
/// candidates are an error listing them, never a guess.
pub async fn resolve_open_session(
    db: &DatabaseConnection,
    household_id: i64,
    session_id: Option<i64>,
    pet_id: Option<i64>,
    bowl_id: Option<i64>,
    bowl_ref: Option<&str>,
) -> Result<FeedingSession> {
    if let Some(id) = session_id {
        return load_session(db, household_id, id)
            .await?
            .ok_or_else(|| anyhow!("Feeding session not found in this household."));
    }
    let bowl = resolve_bowl(db, household_id, bowl_id, bowl_ref).await?;
    if pet_id.is_none() && bowl.is_none() {
        return Err(anyhow!(
            "Say which session: session_id, or the pet and/or bowl of the open session."
        ));
    }
    let mut sql =
        String::from("SELECT * FROM feeding_sessions WHERE household_id=? AND status='open'");
    let mut values: Vec<sea_orm::Value> = vec![household_id.into()];
    if let Some(pid) = pet_id {
        sql.push_str(" AND pet_id=?");
        values.push(pid.into());
    }
    if let Some(b) = &bowl {
        sql.push_str(" AND bowl_id=?");
        values.push(b.id.into());
    }
    sql.push_str(" ORDER BY opened_at");
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            sql,
            values,
        ))
        .await?;
    let sessions = rows
        .iter()
        .map(session_from_row)
        .collect::<Result<Vec<_>>>()?;
    match sessions.len() {
        0 => Err(anyhow!("No open feeding session matches that pet/bowl.")),
        1 => Ok(sessions
            .into_iter()
            .next()
            .unwrap_or_else(|| unreachable!())),
        _ => Err(anyhow!(
            "Several open sessions match; ask the owner which one and pass session_id: {}.",
            sessions
                .iter()
                .map(|s| format!(
                    "#{} ({}, opened {})",
                    s.id,
                    s.bowl_name.as_deref().unwrap_or("no bowl"),
                    s.opened_at.get(..16).unwrap_or(&s.opened_at)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

async fn find_request<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    key: Option<&str>,
    operation: &str,
) -> Result<Option<(i64, Option<i64>)>> {
    let Some(key) = key else { return Ok(None) };
    let Some(row) = conn
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "SELECT operation, session_id, measurement_id FROM feeding_requests WHERE household_id=? AND idempotency_key=?",
            [household_id.into(), key.into()],
        ))
        .await?
    else {
        return Ok(None);
    };
    let op: String = row.try_get("", "operation")?;
    if op != operation {
        return Err(anyhow!(
            "That idempotency_key was already used for a different operation ({op})."
        ));
    }
    Ok(Some((
        row.try_get("", "session_id")?,
        row.try_get("", "measurement_id")?,
    )))
}

/// The session a previous request with this idempotency key produced.
pub async fn session_for_request(
    db: &DatabaseConnection,
    household_id: i64,
    key: &str,
    operation: &str,
) -> Result<Option<SessionView>> {
    match find_request(db, household_id, Some(key.trim()), operation).await? {
        Some((sid, _)) => get_session(db, household_id, sid).await,
        None => Ok(None),
    }
}

async fn save_request<C: ConnectionTrait>(
    conn: &C,
    household_id: i64,
    key: Option<&str>,
    operation: &str,
    session_id: i64,
    measurement_id: Option<i64>,
) -> Result<()> {
    if let Some(key) = key {
        conn.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "INSERT INTO feeding_requests(household_id,idempotency_key,operation,session_id,measurement_id,created_at) VALUES(?,?,?,?,?,?)",
            [
                household_id.into(),
                key.into(),
                operation.into(),
                session_id.into(),
                measurement_id.into(),
                Utc::now().to_rfc3339().into(),
            ],
        ))
        .await?;
    }
    Ok(())
}

fn clean_key(key: Option<&str>) -> Result<Option<String>> {
    text_opt(key, 120, "idempotency_key")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TareChoice {
    /// Bowl weighed empty for this session.
    Fresh(f64),
    /// Explicitly reuse the bowl's saved empty weight.
    SavedBowl,
    /// No tare: readings must be net (scale zeroed with the bowl on it).
    None,
}

#[derive(Clone, Debug)]
pub struct OpenSession {
    pub pet_id: i64,
    pub bowl_id: Option<i64>,
    pub bowl_ref: Option<String>,
    pub food: FoodChoice,
    pub tare: TareChoice,
    /// Also store a fresh tare as the bowl's saved empty weight.
    pub save_tare_to_bowl: bool,
    pub initial: Reading,
    pub fed_on: Option<String>,
    pub observed_at: Option<String>,
    pub original_wording: String,
    pub source: String,
    pub device_id: Option<String>,
    pub idempotency_key: Option<String>,
}

pub async fn open_session(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    input: OpenSession,
) -> Result<SessionView> {
    let key = clean_key(input.idempotency_key.as_deref())?;
    if let Some((sid, _)) = find_request(db, household_id, key.as_deref(), "open").await? {
        return get_session(db, household_id, sid)
            .await?
            .ok_or_else(|| anyhow!("Feeding session not found."));
    }
    if !pet_exists(db, household_id, input.pet_id).await? {
        return Err(anyhow!("Pet not found in this household."));
    }
    let wording = text_opt(Some(&input.original_wording), 2000, "original_wording")?
        .ok_or_else(|| anyhow!("original_wording is required."))?;
    let source =
        text_opt(Some(&input.source), 40, "source")?.unwrap_or_else(|| "manual_web".into());
    let device_id = text_opt(input.device_id.as_deref(), 120, "device_id")?;
    let observed_at = validate_observed_at(input.observed_at.as_deref())?;
    let fed_on = match input
        .fed_on
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(day) => nutrition::validate_fed_on(day)?,
        None => observed_at
            .as_deref()
            .and_then(|a| a.get(..10))
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| Utc::now().date_naive().format("%Y-%m-%d").to_string()),
    };
    let bowl = resolve_bowl(db, household_id, input.bowl_id, input.bowl_ref.as_deref()).await?;
    let now = Utc::now().to_rfc3339();
    let (tare_g, tare_source, tare_measured_at) = match input.tare {
        TareChoice::Fresh(t) => (
            Some(check_weight(t, "tare_g").map_err(|e| anyhow!(e))?),
            "fresh",
            Some(now.clone()),
        ),
        TareChoice::SavedBowl => {
            let b = bowl.as_ref().ok_or_else(|| {
                anyhow!("Using a saved tare needs a bowl (bowl_id or bowl name).")
            })?;
            let w = b.empty_weight_g.ok_or_else(|| {
                anyhow!(
                    "Bowl '{}' has no saved empty weight; weigh it empty (tare_g).",
                    b.name
                )
            })?;
            (Some(w), "saved_bowl", b.empty_weight_measured_at.clone())
        }
        TareChoice::None => (None, "none", None),
    };
    if input.save_tare_to_bowl && !matches!(input.tare, TareChoice::Fresh(_)) {
        return Err(anyhow!(
            "save_tare_to_bowl needs a fresh tare_g measurement."
        ));
    }
    if input.save_tare_to_bowl && bowl.is_none() {
        return Err(anyhow!("save_tare_to_bowl needs a bowl."));
    }
    let food = resolve_food_choice(db, household_id, input.pet_id, &input.food).await?;
    let food_key = match food.food_item_id {
        Some(id) => format!("food:{id}"),
        None => format!("adhoc:{}", normalize_alias(&food.snapshot.food_name)),
    };
    // Validate the opening state before writing anything.
    evaluate(
        tare_g,
        &[MeasurementCalc {
            kind: MeasurementKind::Initial,
            reading: input.initial,
            amount_g: None,
            before: Reading::default(),
            food_key: Some(food_key),
        }],
    )
    .map_err(|e| anyhow!(e))?;

    let tx = db.begin().await?;
    if input.save_tare_to_bowl
        && let (Some(b), Some(t)) = (&bowl, tare_g)
    {
        tx.execute(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            "UPDATE feeding_bowls SET empty_weight_g=?, empty_weight_measured_at=?, updated_at=? WHERE household_id=? AND id=?",
            [t.into(), now.clone().into(), now.clone().into(), household_id.into(), b.id.into()],
        ))
        .await?;
    }
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"INSERT INTO feeding_sessions(household_id,pet_id,bowl_id,bowl_name,status,tare_g,tare_source,tare_measured_at,
                fed_on,observed_start_at,opened_at,opened_by,original_wording,source,device_id,updated_at)
               VALUES(?,?,?,?,'open',?,?,?,?,?,?,?,?,?,?,?) RETURNING *"#,
            [
                household_id.into(),
                input.pet_id.into(),
                bowl.as_ref().map(|b| b.id).into(),
                bowl.as_ref().map(|b| b.name.clone()).into(),
                tare_g.into(),
                tare_source.into(),
                tare_measured_at.into(),
                fed_on.into(),
                observed_at.clone().into(),
                now.clone().into(),
                actor.into(),
                wording.clone().into(),
                source.into(),
                device_id.clone().into(),
                now.clone().into(),
            ],
        ))
        .await?
        .ok_or_else(|| anyhow!("failed to open feeding session"))?;
    let session = session_from_row(&row)?;
    let mid = insert_measurement(
        &tx,
        household_id,
        actor,
        session.id,
        MeasurementKind::Initial,
        input.initial,
        None,
        Reading::default(),
        Some(&food),
        observed_at.as_deref(),
        Some(&wording),
        None,
        device_id.as_deref(),
    )
    .await?;
    save_request(
        &tx,
        household_id,
        key.as_deref(),
        "open",
        session.id,
        Some(mid),
    )
    .await?;
    audit(
        &tx,
        household_id,
        actor,
        "feeding_session.opened",
        session.id,
        &wording,
    )
    .await?;
    let view = build_view(&tx, household_id, session).await?;
    tx.commit().await?;
    Ok(view)
}

#[allow(clippy::too_many_arguments)]
async fn insert_measurement(
    tx: &DatabaseTransaction,
    household_id: i64,
    actor: &str,
    session_id: i64,
    kind: MeasurementKind,
    reading: Reading,
    amount_g: Option<f64>,
    before: Reading,
    food: Option<&ResolvedFood>,
    observed_at: Option<&str>,
    wording: Option<&str>,
    notes: Option<&str>,
    device_id: Option<&str>,
) -> Result<i64> {
    let snapshot_json = food
        .map(|f| serde_json::to_string(&f.snapshot))
        .transpose()?;
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"INSERT INTO feeding_measurements(household_id,session_id,kind,gross_g,net_g,amount_g,before_gross_g,before_net_g,
                food_item_id,food_item_version,food_snapshot_json,status,observed_at,recorded_at,recorded_by,original_wording,notes,device_id)
               VALUES(?,?,?,?,?,?,?,?,?,?,?,'active',?,?,?,?,?,?) RETURNING id"#,
            [
                household_id.into(),
                session_id.into(),
                kind.as_str().into(),
                reading.gross_g.into(),
                reading.net_g.into(),
                amount_g.into(),
                before.gross_g.into(),
                before.net_g.into(),
                food.and_then(|f| f.food_item_id).into(),
                food.and_then(|f| f.version).into(),
                snapshot_json.into(),
                observed_at.map(ToOwned::to_owned).into(),
                Utc::now().to_rfc3339().into(),
                actor.into(),
                wording.map(ToOwned::to_owned).into(),
                notes.map(ToOwned::to_owned).into(),
                device_id.map(ToOwned::to_owned).into(),
            ],
        ))
        .await?
        .ok_or_else(|| anyhow!("failed to save measurement"))?;
    Ok(row.try_get("", "id")?)
}

#[derive(Clone, Debug)]
pub struct AddMeasurement {
    /// `interim`, `top_up` or `removed`.
    pub kind: String,
    pub reading: Reading,
    pub amount_g: Option<f64>,
    pub before: Reading,
    /// Top-up food; defaults to the session's first food.
    pub food: FoodChoice,
    pub observed_at: Option<String>,
    pub original_wording: Option<String>,
    pub notes: Option<String>,
    pub device_id: Option<String>,
    pub idempotency_key: Option<String>,
}

pub async fn add_measurement(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    session: &FeedingSession,
    input: AddMeasurement,
) -> Result<SessionView> {
    let key = clean_key(input.idempotency_key.as_deref())?;
    if let Some((sid, _)) = find_request(db, household_id, key.as_deref(), "measure").await? {
        return get_session(db, household_id, sid)
            .await?
            .ok_or_else(|| anyhow!("Feeding session not found."));
    }
    if session.status != "open" {
        return Err(anyhow!(
            "Session #{} is {}; reopen it (or correct it) instead.",
            session.id,
            session.status
        ));
    }
    let kind = match MeasurementKind::parse(input.kind.trim()) {
        Some(
            k @ (MeasurementKind::Interim | MeasurementKind::TopUp | MeasurementKind::Removed),
        ) => k,
        _ => {
            return Err(anyhow!(
                "kind must be interim, top_up or removed (use close_feeding_session for the leftover weight)."
            ));
        }
    };
    let observed_at = validate_observed_at(input.observed_at.as_deref())?;
    let wording = text_opt(input.original_wording.as_deref(), 2000, "original_wording")?;
    let notes = text_opt(input.notes.as_deref(), 1000, "notes")?;
    let device_id = text_opt(input.device_id.as_deref(), 120, "device_id")?;
    let existing = load_measurements(db, household_id, session.id, false).await?;
    let food = if kind == MeasurementKind::TopUp {
        if input.food.is_empty() {
            let first = existing
                .iter()
                .find(|m| m.kind == "initial")
                .ok_or_else(|| anyhow!("Session has no initial weighing."))?;
            Some(ResolvedFood {
                food_item_id: first.food_item_id,
                version: first.food_item_version,
                snapshot: first.food_snapshot.clone().unwrap_or_default(),
            })
        } else {
            Some(resolve_food_choice(db, household_id, session.pet_id, &input.food).await?)
        }
    } else {
        None
    };
    let mut calcs: Vec<MeasurementCalc> = existing
        .iter()
        .filter_map(FeedingMeasurement::to_calc)
        .collect();
    calcs.push(MeasurementCalc {
        kind: kind.clone(),
        reading: input.reading,
        amount_g: input.amount_g,
        before: input.before,
        food_key: food.as_ref().map(|f| match f.food_item_id {
            Some(id) => format!("food:{id}"),
            None => format!("adhoc:{}", normalize_alias(&f.snapshot.food_name)),
        }),
    });
    evaluate(session.tare_g, &calcs).map_err(|e| anyhow!(e))?;
    let tx = db.begin().await?;
    let mid = insert_measurement(
        &tx,
        household_id,
        actor,
        session.id,
        kind.clone(),
        input.reading,
        input.amount_g,
        input.before,
        food.as_ref(),
        observed_at.as_deref(),
        wording.as_deref(),
        notes.as_deref(),
        device_id.as_deref(),
    )
    .await?;
    touch(&tx, household_id, session.id).await?;
    save_request(
        &tx,
        household_id,
        key.as_deref(),
        "measure",
        session.id,
        Some(mid),
    )
    .await?;
    audit(
        &tx,
        household_id,
        actor,
        "feeding_session.measured",
        session.id,
        kind.as_str(),
    )
    .await?;
    let fresh = load_session(&tx, household_id, session.id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;
    let view = build_view(&tx, household_id, fresh).await?;
    tx.commit().await?;
    Ok(view)
}

async fn touch<C: ConnectionTrait>(conn: &C, household_id: i64, session_id: i64) -> Result<()> {
    conn.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE feeding_sessions SET updated_at=? WHERE household_id=? AND id=?",
        [
            Utc::now().to_rfc3339().into(),
            household_id.into(),
            session_id.into(),
        ],
    ))
    .await?;
    Ok(())
}

#[derive(Clone, Debug)]
pub struct CloseSession {
    pub leftover: Reading,
    pub disposition: String,
    pub attribution: String,
    pub observed_at: Option<String>,
    pub original_wording: Option<String>,
    pub notes: Option<String>,
    pub device_id: Option<String>,
    pub idempotency_key: Option<String>,
}

pub async fn close_session(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    session: &FeedingSession,
    input: CloseSession,
) -> Result<SessionView> {
    let key = clean_key(input.idempotency_key.as_deref())?;
    if let Some((sid, _)) = find_request(db, household_id, key.as_deref(), "close").await? {
        return get_session(db, household_id, sid)
            .await?
            .ok_or_else(|| anyhow!("Feeding session not found."));
    }
    if session.status != "open" {
        return Err(anyhow!(
            "Session #{} is already {}. Use correct_feeding_session or reopen_feeding_session.",
            session.id,
            session.status
        ));
    }
    let disposition = one_of(
        input.disposition.trim(),
        ALLOWED_DISPOSITION,
        "leftover_disposition",
    )?;
    let attribution = one_of(input.attribution.trim(), ALLOWED_ATTRIBUTION, "attribution")?;
    let observed_at = validate_observed_at(input.observed_at.as_deref())?;
    let wording = text_opt(input.original_wording.as_deref(), 2000, "original_wording")?;
    let notes = text_opt(input.notes.as_deref(), 1000, "notes")?;
    let device_id = text_opt(input.device_id.as_deref(), 120, "device_id")?;
    let existing = load_measurements(db, household_id, session.id, false).await?;
    let mut calcs: Vec<MeasurementCalc> = existing
        .iter()
        .filter_map(FeedingMeasurement::to_calc)
        .collect();
    calcs.push(MeasurementCalc {
        kind: MeasurementKind::Final,
        reading: input.leftover,
        amount_g: None,
        before: Reading::default(),
        food_key: None,
    });
    evaluate(session.tare_g, &calcs).map_err(|e| anyhow!(e))?;

    let tx = db.begin().await?;
    insert_measurement(
        &tx,
        household_id,
        actor,
        session.id,
        MeasurementKind::Final,
        input.leftover,
        None,
        Reading::default(),
        None,
        observed_at.as_deref(),
        wording.as_deref(),
        notes.as_deref(),
        device_id.as_deref(),
    )
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE feeding_sessions SET status='closed', closed_at=?, closed_by=?, observed_end_at=?, close_wording=?, leftover_disposition=?, attribution=? WHERE household_id=? AND id=?",
        [
            Utc::now().to_rfc3339().into(),
            actor.into(),
            observed_at.into(),
            wording.into(),
            disposition.into(),
            attribution.into(),
            household_id.into(),
            session.id.into(),
        ],
    ))
    .await?;
    finalize_in(&tx, household_id, actor, session.id).await?;
    save_request(&tx, household_id, key.as_deref(), "close", session.id, None).await?;
    audit(
        &tx,
        household_id,
        actor,
        "feeding_session.closed",
        session.id,
        "",
    )
    .await?;
    let fresh = load_session(&tx, household_id, session.id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;
    let view = build_view(&tx, household_id, fresh).await?;
    tx.commit().await?;
    Ok(view)
}

/// (Re)computes a closed session's figures and replaces its diary entries.
async fn finalize_in(
    tx: &DatabaseTransaction,
    household_id: i64,
    actor: &str,
    session_id: i64,
) -> Result<()> {
    let session = load_session(tx, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("Feeding session not found."))?;
    let measurements = load_measurements(tx, household_id, session_id, false).await?;
    let totals = replay(&session, &measurements).map_err(|e| anyhow!(e))?;
    if totals.leftover_g.is_none() {
        return Err(anyhow!("A closed session needs a leftover weight."));
    }
    let attribution = session
        .attribution
        .clone()
        .unwrap_or_else(|| "single_pet".into());
    let est = estimate(&totals, &attribution);

    // Replace any earlier entries from this session (corrections).
    let now = Utc::now().to_rfc3339();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE food_diary_entries SET status='deleted', updated_at=? WHERE household_id=? AND feeding_session_id=? AND status='active'",
        [now.clone().into(), household_id.into(), session_id.into()],
    ))
    .await?;

    // One food per key, with the snapshot from when it went into the bowl.
    let mut foods: Vec<(String, ResolvedFood)> = Vec::new();
    for m in measurements
        .iter()
        .filter(|m| matches!(m.kind.as_str(), "initial" | "top_up"))
    {
        if let Some(k) = m.food_key()
            && !foods.iter().any(|(fk, _)| *fk == k)
        {
            foods.push((
                k,
                ResolvedFood {
                    food_item_id: m.food_item_id,
                    version: m.food_item_version,
                    snapshot: m.food_snapshot.clone().unwrap_or_default(),
                },
            ));
        }
    }
    let wording = match session.close_wording.as_deref() {
        Some(c) => format!("{} / {c}", session.original_wording),
        None => session.original_wording.clone(),
    };
    let (fed_at, precision) = match session.observed_start_at.clone() {
        Some(at) => (Some(at), "exact"),
        None => (Some(session.opened_at.clone()), "recorded"),
    };
    let ctx = nutrition::EntryContext {
        household_id,
        pet_id: session.pet_id,
        actor,
        source: "feeding_session",
        fed_on: session.fed_on.clone(),
        fed_at,
        fed_time_precision: precision,
        meal_label: None,
        meal_group_id: format!("session_{session_id}"),
        now: now.clone(),
    };
    let gone = totals.disappearance_g.unwrap_or(0.0);
    let mut kcal_total: Option<f64> = None;
    for (key, food) in foods {
        let offered = totals
            .foods
            .iter()
            .find(|f| f.food_key == key)
            .map(|f| f.offered_g)
            .unwrap_or(0.0);
        let mut item = nutrition::NewFoodIntakeItem {
            food_item_id: food.food_item_id,
            inline_snapshot: food.food_item_id.is_none().then(|| food.snapshot.clone()),
            offered_amount: Some(offered),
            offered_unit: Some("g".into()),
            is_approximate: true,
            original_wording: wording.clone(),
            notes: Some(est.note.chars().take(1000).collect()),
            ..Default::default()
        };
        if est.status == "estimated" {
            if gone <= 0.0 {
                item.intake_status = "refused".into();
            } else if (gone - offered).abs() < 1e-9 {
                item.intake_status = "consumed_all".into();
                item.consumed_amount = Some(gone);
                item.consumed_unit = Some("g".into());
            } else {
                item.intake_status = "consumed_partial".into();
                item.consumed_amount = Some(gone);
                item.consumed_unit = Some("g".into());
            }
        } else {
            item.intake_status = "consumed_unknown_amount".into();
        }
        let mut entry = nutrition::insert_entry_in(tx, &ctx, item, Some(session_id)).await?;
        // Keep the snapshot from when the food went into the bowl, even if
        // the catalogue changed while the session was open.
        if food.food_item_id.is_some() {
            entry = restore_session_snapshot(tx, household_id, entry, &food).await?;
        }
        if est.status == "estimated" {
            kcal_total = entry.computed_kcal;
        }
    }
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        r#"UPDATE feeding_sessions SET offered_g=?, topped_up_g=?, removed_g=?, leftover_g=?, disappearance_g=?,
            estimated_eaten_g=?, estimated_kcal=?, estimate_status=?, estimate_note=?, updated_at=?
           WHERE household_id=? AND id=?"#,
        [
            totals.offered_g.into(),
            totals.topped_up_g.into(),
            totals.removed_g.into(),
            totals.leftover_g.into(),
            totals.disappearance_g.into(),
            est.estimated_eaten_g.into(),
            kcal_total.into(),
            est.status.clone().into(),
            est.note.clone().into(),
            now.into(),
            household_id.into(),
            session_id.into(),
        ],
    ))
    .await?;
    Ok(())
}

/// When a catalogue food changed after it went into the bowl, recompute the
/// entry from the snapshot taken at session open.
async fn restore_session_snapshot(
    tx: &DatabaseTransaction,
    household_id: i64,
    entry: nutrition::FoodDiaryEntry,
    food: &ResolvedFood,
) -> Result<nutrition::FoodDiaryEntry> {
    if entry.food_item_version == food.version && entry.snapshot == food.snapshot {
        return Ok(entry);
    }
    let s = &food.snapshot;
    let computed = nutrition::compute_entry_nutrition(
        &entry.intake_status,
        entry.consumed_amount,
        entry.consumed_unit.as_deref(),
        entry.is_approximate,
        s,
    );
    let conversions_json = if s.unit_conversions.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&s.unit_conversions)?)
    };
    let row = tx
        .query_one(Statement::from_sql_and_values(
            DbBackend::Sqlite,
            r#"UPDATE food_diary_entries SET food_item_version=?,
                snapshot_food_name=?,snapshot_brand=?,snapshot_variant=?,snapshot_category=?,snapshot_completeness=?,
                snapshot_serving_size_value=?,snapshot_serving_size_unit=?,snapshot_serving_label=?,
                snapshot_nutrition_basis=?,snapshot_kcal_per_basis=?,snapshot_protein_g=?,snapshot_fat_g=?,
                snapshot_phosphorus_mg=?,snapshot_sodium_mg=?,snapshot_moisture_pct=?,
                snapshot_nutrition_confidence=?,snapshot_nutrition_source=?,snapshot_unit_conversions_json=?,
                computed_kcal=?,computed_protein_g=?,computed_fat_g=?,computed_phosphorus_mg=?,computed_sodium_mg=?,
                calculation_status=?,calculation_note=?
               WHERE household_id=? AND id=? RETURNING *"#,
            [
                food.version.into(),
                s.food_name.clone().into(),
                s.brand.clone().into(),
                s.variant.clone().into(),
                s.category.clone().into(),
                s.completeness.clone().into(),
                s.serving_size_value.into(),
                s.serving_size_unit.clone().into(),
                s.serving_label.clone().into(),
                s.nutrition_basis.clone().into(),
                s.kcal_per_basis.into(),
                s.protein_g.into(),
                s.fat_g.into(),
                s.phosphorus_mg.into(),
                s.sodium_mg.into(),
                s.moisture_pct.into(),
                s.nutrition_confidence.clone().into(),
                s.nutrition_source.clone().into(),
                conversions_json.into(),
                computed.kcal.into(),
                computed.protein_g.into(),
                computed.fat_g.into(),
                computed.phosphorus_mg.into(),
                computed.sodium_mg.into(),
                computed.calculation_status.into(),
                computed.calculation_note.into(),
                household_id.into(),
                entry.id.into(),
            ],
        ))
        .await?
        .ok_or_else(|| anyhow!("failed to update session entry"))?;
    nutrition::diary_entry_from_row(row)
}

/// Undo a close or a cancel: diary entries from the session are removed and
/// the leftover weighing is discarded so the session is open again.
pub async fn reopen_session(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    session_id: i64,
) -> Result<SessionView> {
    let session = load_session(db, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("Feeding session not found in this household."))?;
    if session.status == "open" {
        return Err(anyhow!("Session #{session_id} is already open."));
    }
    let tx = db.begin().await?;
    let now = Utc::now().to_rfc3339();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE food_diary_entries SET status='deleted', updated_at=? WHERE household_id=? AND feeding_session_id=? AND status='active'",
        [now.clone().into(), household_id.into(), session_id.into()],
    ))
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE feeding_measurements SET status='deleted' WHERE household_id=? AND session_id=? AND kind='final' AND status='active'",
        [household_id.into(), session_id.into()],
    ))
    .await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        r#"UPDATE feeding_sessions SET status='open', closed_at=NULL, closed_by=NULL, observed_end_at=NULL, close_wording=NULL,
            leftover_disposition=NULL, attribution=NULL, offered_g=NULL, topped_up_g=NULL, removed_g=NULL, leftover_g=NULL,
            disappearance_g=NULL, estimated_eaten_g=NULL, estimated_kcal=NULL, estimate_status=NULL, estimate_note=NULL, updated_at=?
           WHERE household_id=? AND id=?"#,
        [now.into(), household_id.into(), session_id.into()],
    ))
    .await?;
    audit(
        &tx,
        household_id,
        actor,
        "feeding_session.reopened",
        session_id,
        &session.status,
    )
    .await?;
    let fresh = load_session(&tx, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;
    let view = build_view(&tx, household_id, fresh).await?;
    tx.commit().await?;
    Ok(view)
}

/// Abandon an open session (e.g. opened by mistake). Nothing is recorded as
/// eaten. Reversible with [`reopen_session`].
pub async fn cancel_session(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    session_id: i64,
    reason: Option<&str>,
) -> Result<SessionView> {
    let session = load_session(db, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("Feeding session not found in this household."))?;
    if session.status != "open" {
        return Err(anyhow!(
            "Only open sessions can be cancelled; session #{session_id} is {}.",
            session.status
        ));
    }
    let reason = text_opt(reason, 500, "reason")?;
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE feeding_sessions SET status='cancelled', closed_at=?, closed_by=?, close_wording=?, updated_at=? WHERE household_id=? AND id=?",
        [
            Utc::now().to_rfc3339().into(),
            actor.into(),
            reason.clone().into(),
            Utc::now().to_rfc3339().into(),
            household_id.into(),
            session_id.into(),
        ],
    ))
    .await?;
    audit(
        &tx,
        household_id,
        actor,
        "feeding_session.cancelled",
        session_id,
        reason.as_deref().unwrap_or(""),
    )
    .await?;
    let fresh = load_session(&tx, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;
    let view = build_view(&tx, household_id, fresh).await?;
    tx.commit().await?;
    Ok(view)
}

#[derive(Clone, Debug, Default)]
pub struct CorrectSession {
    /// New fresh tare for the session (re-derives every gross reading).
    pub tare_g: Option<f64>,
    pub attribution: Option<String>,
    pub leftover_disposition: Option<String>,
    pub fed_on: Option<String>,
    /// Correct or remove one measurement.
    pub measurement_id: Option<i64>,
    pub reading: Option<Reading>,
    pub amount_g: Option<f64>,
    pub delete_measurement: bool,
    pub reason: Option<String>,
}

/// Applies an owner correction, re-validates the whole session and, for a
/// closed session, recomputes its figures and replaces its diary entries.
pub async fn correct_session(
    db: &DatabaseConnection,
    household_id: i64,
    actor: &str,
    session_id: i64,
    input: CorrectSession,
) -> Result<SessionView> {
    let session = load_session(db, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("Feeding session not found in this household."))?;
    if session.status == "cancelled" {
        return Err(anyhow!(
            "Session #{session_id} is cancelled; reopen it first."
        ));
    }
    let mut measurements = load_measurements(db, household_id, session_id, false).await?;
    let mut new_session = session.clone();
    if let Some(t) = input.tare_g {
        new_session.tare_g = Some(check_weight(t, "tare_g").map_err(|e| anyhow!(e))?);
        new_session.tare_source = "fresh".into();
    }
    if let Some(a) = input.attribution.as_deref() {
        if session.status != "closed" {
            return Err(anyhow!("Attribution is set when the session is closed."));
        }
        new_session.attribution = Some(one_of(a.trim(), ALLOWED_ATTRIBUTION, "attribution")?);
    }
    if let Some(d) = input.leftover_disposition.as_deref() {
        if session.status != "closed" {
            return Err(anyhow!(
                "Leftover disposition is set when the session is closed."
            ));
        }
        new_session.leftover_disposition = Some(one_of(
            d.trim(),
            ALLOWED_DISPOSITION,
            "leftover_disposition",
        )?);
    }
    if let Some(day) = input.fed_on.as_deref() {
        new_session.fed_on = nutrition::validate_fed_on(day)?;
    }
    let mut changed_measurement: Option<FeedingMeasurement> = None;
    if let Some(mid) = input.measurement_id {
        let idx = measurements
            .iter()
            .position(|m| m.id == mid)
            .ok_or_else(|| {
                anyhow!("Measurement #{mid} is not an active part of session #{session_id}.")
            })?;
        if input.delete_measurement {
            let m = &measurements[idx];
            if m.kind == "initial" {
                return Err(anyhow!(
                    "The initial weighing cannot be removed; cancel the session instead."
                ));
            }
            if m.kind == "final" && session.status == "closed" {
                return Err(anyhow!(
                    "To remove the leftover weight, reopen the session."
                ));
            }
            changed_measurement = Some(measurements.remove(idx));
        } else {
            let m = &mut measurements[idx];
            if let Some(r) = input.reading {
                if r.is_empty() {
                    return Err(anyhow!("Give the corrected gross_g or net_g."));
                }
                m.gross_g = r.gross_g;
                m.net_g = r.net_g;
            }
            if let Some(a) = input.amount_g {
                m.amount_g = Some(a);
            }
            if input.reading.is_none() && input.amount_g.is_none() {
                return Err(anyhow!(
                    "Give the corrected reading or amount_g, or delete_measurement."
                ));
            }
            changed_measurement = Some(m.clone());
        }
    } else if input.reading.is_some() || input.amount_g.is_some() || input.delete_measurement {
        return Err(anyhow!(
            "measurement_id is required to correct a measurement."
        ));
    }
    // Re-validate everything with the correction applied.
    replay(&new_session, &measurements).map_err(|e| anyhow!(e))?;

    let reason = text_opt(input.reason.as_deref(), 500, "reason")?;
    let tx = db.begin().await?;
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Sqlite,
        "UPDATE feeding_sessions SET tare_g=?, tare_source=?, attribution=?, leftover_disposition=?, fed_on=?, updated_at=? WHERE household_id=? AND id=?",
        [
            new_session.tare_g.into(),
            new_session.tare_source.clone().into(),
            new_session.attribution.clone().into(),
            new_session.leftover_disposition.clone().into(),
            new_session.fed_on.clone().into(),
            Utc::now().to_rfc3339().into(),
            household_id.into(),
            session_id.into(),
        ],
    ))
    .await?;
    if let Some(m) = &changed_measurement {
        if input.delete_measurement {
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE feeding_measurements SET status='deleted' WHERE household_id=? AND id=?",
                [household_id.into(), m.id.into()],
            ))
            .await?;
        } else {
            tx.execute(Statement::from_sql_and_values(
                DbBackend::Sqlite,
                "UPDATE feeding_measurements SET gross_g=?, net_g=?, amount_g=? WHERE household_id=? AND id=?",
                [m.gross_g.into(), m.net_g.into(), m.amount_g.into(), household_id.into(), m.id.into()],
            ))
            .await?;
        }
    }
    if session.status == "closed" {
        finalize_in(&tx, household_id, actor, session_id).await?;
    }
    audit(
        &tx,
        household_id,
        actor,
        "feeding_session.corrected",
        session_id,
        &serde_json::json!({
            "before_tare_g": session.tare_g,
            "after_tare_g": new_session.tare_g,
            "measurement_id": input.measurement_id,
            "deleted": input.delete_measurement,
            "reason": reason,
        })
        .to_string(),
    )
    .await?;
    let fresh = load_session(&tx, household_id, session_id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;
    let view = build_view(&tx, household_id, fresh).await?;
    tx.commit().await?;
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(kind: MeasurementKind, reading: Reading) -> MeasurementCalc {
        MeasurementCalc {
            kind,
            reading,
            amount_g: None,
            before: Reading::default(),
            food_key: Some("food:1".into()),
        }
    }

    #[test]
    fn issue_acceptance_tare_125_gross_210_final_155() {
        let t = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                m(MeasurementKind::Final, Reading::gross(155.0)),
            ],
        )
        .unwrap();
        assert_eq!(t.offered_g, 85.0);
        assert_eq!(t.leftover_g, Some(30.0));
        assert_eq!(t.disappearance_g, Some(55.0));
        let e = estimate(&t, "single_pet");
        assert_eq!(e.status, "estimated");
        assert_eq!(e.estimated_eaten_g, Some(55.0));
    }

    #[test]
    fn interim_readings_never_double_count() {
        let t = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                m(MeasurementKind::Interim, Reading::gross(190.0)),
                m(MeasurementKind::Interim, Reading::gross(170.0)),
                m(MeasurementKind::Final, Reading::gross(155.0)),
            ],
        )
        .unwrap();
        assert_eq!(t.interim_readings, 2);
        assert_eq!(t.disappearance_g, Some(55.0));
    }

    #[test]
    fn unexplained_increase_is_rejected_and_top_up_explains_it() {
        let err = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                m(MeasurementKind::Interim, Reading::gross(180.0)),
                m(MeasurementKind::Interim, Reading::gross(200.0)),
            ],
        )
        .unwrap_err();
        assert!(err.contains("top_up"), "{err}");

        let mut top = m(MeasurementKind::TopUp, Reading::gross(230.0));
        top.before = Reading::gross(180.0);
        let t = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                top,
                m(MeasurementKind::Final, Reading::gross(140.0)),
            ],
        )
        .unwrap();
        // 85 g + 50 g top-up = 135 g offered; 15 g left; 120 g gone.
        assert_eq!(t.topped_up_g, 50.0);
        assert_eq!(t.offered_g, 135.0);
        assert_eq!(t.disappearance_g, Some(120.0));

        let mut amount_top = m(MeasurementKind::TopUp, Reading::default());
        amount_top.amount_g = Some(20.0);
        let t = evaluate(
            None,
            &[
                m(MeasurementKind::Initial, Reading::net(85.0)),
                amount_top,
                m(MeasurementKind::Final, Reading::net(5.0)),
            ],
        )
        .unwrap();
        assert_eq!(t.offered_g, 105.0);
        assert_eq!(t.disappearance_g, Some(100.0));
    }

    #[test]
    fn net_readings_and_gross_without_tare() {
        let t = evaluate(
            None,
            &[
                m(MeasurementKind::Initial, Reading::net(85.0)),
                m(MeasurementKind::Final, Reading::net(30.0)),
            ],
        )
        .unwrap();
        assert_eq!(t.disappearance_g, Some(55.0));
        let err =
            evaluate(None, &[m(MeasurementKind::Initial, Reading::gross(210.0))]).unwrap_err();
        assert!(err.contains("empty bowl weight"), "{err}");
        // Net start with a known tare, gross close.
        let t = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::net(85.0)),
                m(MeasurementKind::Final, Reading::gross(155.0)),
            ],
        )
        .unwrap();
        assert_eq!(t.leftover_g, Some(30.0));
    }

    #[test]
    fn invalid_weights_are_rejected_not_clamped() {
        for bad in [
            vec![m(MeasurementKind::Initial, Reading::gross(100.0))], // lighter than tare
            vec![m(MeasurementKind::Initial, Reading::net(-5.0))],
            vec![m(MeasurementKind::Initial, Reading::net(f64::NAN))],
            vec![m(MeasurementKind::Initial, Reading::net(0.0))],
            vec![m(MeasurementKind::Initial, Reading::net(99_999.0))],
            vec![m(
                MeasurementKind::Initial,
                Reading {
                    gross_g: Some(210.0),
                    net_g: Some(85.0),
                },
            )],
            vec![
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                m(MeasurementKind::Final, Reading::gross(124.0)),
            ],
            vec![
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                m(MeasurementKind::Final, Reading::gross(215.0)),
            ],
            vec![m(MeasurementKind::Final, Reading::gross(150.0))],
        ] {
            assert!(evaluate(Some(125.0), &bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn removed_and_spilled_food_is_not_eaten() {
        let mut removed = m(MeasurementKind::Removed, Reading::default());
        removed.amount_g = Some(10.0);
        let t = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                removed,
                m(MeasurementKind::Final, Reading::gross(155.0)),
            ],
        )
        .unwrap();
        assert_eq!(t.removed_g, 10.0);
        assert_eq!(t.disappearance_g, Some(45.0));
    }

    #[test]
    fn shared_bowls_and_mixed_foods_do_not_guess() {
        let t = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                m(MeasurementKind::Final, Reading::gross(155.0)),
            ],
        )
        .unwrap();
        let shared = estimate(&t, "shared_unattributed");
        assert_eq!(shared.status, "unattributed");
        assert_eq!(shared.estimated_eaten_g, None);

        let mut other = m(MeasurementKind::TopUp, Reading::default());
        other.amount_g = Some(20.0);
        other.food_key = Some("food:2".into());
        let mixed = evaluate(
            Some(125.0),
            &[
                m(MeasurementKind::Initial, Reading::gross(210.0)),
                other,
                m(MeasurementKind::Final, Reading::gross(155.0)),
            ],
        )
        .unwrap();
        assert_eq!(mixed.foods.len(), 2);
        let est = estimate(&mixed, "single_pet");
        assert_eq!(est.status, "mixed_foods_unallocated");
        assert_eq!(est.estimated_eaten_g, Some(75.0));
    }
}
