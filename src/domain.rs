use chrono::{DateTime, NaiveDate, Utc};
use serde::{Deserialize, Serialize};

pub const DEFAULT_HOUSEHOLD_ID: i64 = 1;

#[derive(Clone, Debug, Serialize)]
pub struct UserAccount {
    pub id: i64,
    pub household_id: i64,
    pub username: String,
    pub email: Option<String>,
    pub display_name: String,
    pub initials: String,
}

impl UserAccount {
    pub fn audit_actor(&self) -> String {
        format!("user:{}", self.id)
    }
}

/// A personal MCP token as shown in account settings. The plaintext secret
/// is never stored and never returned by listings — only at creation.
#[derive(Clone, Debug, Serialize)]
pub struct ApiTokenInfo {
    pub id: i64,
    pub name: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Pet {
    pub id: i64,
    pub name: String,
    pub species: String,
    pub breed: Option<String>,
    pub date_of_birth: Option<String>,
    pub microchip_number: Option<String>,
    pub weight_kg: Option<f64>,
    pub initials: String,
}

/// Microchip identifiers are strings to preserve leading zeros.
pub fn valid_microchip_number(value: &str) -> bool {
    (9..=20).contains(&value.len()) && value.bytes().all(|ch| ch.is_ascii_digit())
}

/// Private identity document associated with one pet. Only available within its household.
#[derive(Clone, Debug, Serialize)]
pub struct PetPassport {
    pub id: i64,
    pub household_id: i64,
    pub pet_id: i64,
    pub label: Option<String>,
    pub filename: String,
    pub mime_type: String,
    pub storage_path: String,
    pub uploaded_at: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct HealthEvent {
    pub id: i64,
    pub pet_id: i64,
    pub pet_name: String,
    pub event_type: String,
    pub concept: String,
    pub summary: String,
    pub raw_input: String,
    pub details: Option<String>,
    pub occurred_at: DateTime<Utc>,
    pub recorded_at: DateTime<Utc>,
    pub source: String,
    pub status: String,
    pub occurred_label: String,
    pub icon: &'static str,
    pub tone: &'static str,
    pub symptom: Option<SymptomObservation>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SymptomObservation {
    pub event_id: i64,
    pub episode_id: String,
    pub symptom: String,
    pub occurrence_count: Option<i64>,
    pub amount: Option<String>,
    pub contents: Option<String>,
    pub meal_relation: Option<String>,
    pub water_status: Option<String>,
    pub appetite_status: Option<String>,
    pub energy_status: Option<String>,
    pub pain_status: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MedicationAdministration {
    pub id: i64,
    pub pet_id: i64,
    pub pet_name: String,
    pub name: String,
    pub active_ingredient: Option<String>,
    pub dose_value: Option<f64>,
    pub dose_unit: Option<String>,
    pub route: Option<String>,
    pub administered_at: DateTime<Utc>,
    pub scheduled_at: Option<DateTime<Utc>>,
    pub status: String,
    pub raw_input: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MedicationPrescription {
    pub id: i64,
    pub pet_id: i64,
    pub pet_name: String,
    pub name: String,
    pub active_ingredient: Option<String>,
    pub concentration_value: Option<f64>,
    pub concentration_unit: Option<String>,
    pub dose_value: Option<f64>,
    pub dose_unit: Option<String>,
    pub frequency: Option<String>,
    pub route: Option<String>,
    pub instructions: Option<String>,
    pub started_on: Option<String>,
    pub ended_on: Option<String>,
    pub status: String,
    pub raw_input: Option<String>,
    /// When the plan row was recorded/last changed (not the treatment date).
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

/// A structured medication-regimen change inferred from the owner's wording.
/// This is a proposal only: the web layer must obtain explicit confirmation
/// before it can become an active prescription or a timeline event.
#[derive(Clone, Debug, Serialize)]
pub struct MedicationPlanChange {
    pub pet_name: String,
    pub medication_name: String,
    pub dose_value: f64,
    pub dose_unit: String,
    pub frequency: String,
    pub reason: Option<String>,
}

/// A proposal to stop an active medication in favour of non-medication care.
/// The owner's stated day is parsed deterministically by the server and still
/// requires confirmation before the prescription or timeline is changed.
#[derive(Clone, Debug, Serialize)]
pub struct MedicationPlanStop {
    pub pet_name: String,
    pub medication_name: String,
    pub replacement: String,
    pub occurred_on: NaiveDate,
}

impl MedicationPlanStop {
    pub fn summary(&self) -> String {
        format!(
            "Stopped {}; switched to {}",
            self.medication_name, self.replacement
        )
    }

    pub fn as_event(&self) -> ProposedEvent {
        ProposedEvent {
            pet_name: self.pet_name.clone(),
            event_type: "medication".into(),
            concept: "medication_plan_stop".into(),
            summary: self.summary(),
            details: Some(format!(
                "Medication stopped; replacement/context: {}.",
                self.replacement
            )),
            minutes_ago: None,
        }
    }
}

impl MedicationPlanChange {
    pub fn summary(&self) -> String {
        format!(
            "{}: {} {} {}",
            self.medication_name, self.dose_value, self.dose_unit, self.frequency
        )
    }

    pub fn as_event(&self) -> ProposedEvent {
        let details = self
            .reason
            .as_deref()
            .map(|reason| format!("Medication plan change. Reason/context: {reason}"))
            .or_else(|| Some("Medication plan change.".to_owned()));
        ProposedEvent {
            pet_name: self.pet_name.clone(),
            event_type: "medication".into(),
            concept: "medication_plan_change".into(),
            summary: self.summary(),
            details,
            minutes_ago: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MedicationAdherence {
    pub id: i64,
    pub prescription_id: i64,
    pub pet_id: i64,
    pub pet_name: String,
    pub prescription_name: String,
    pub scheduled_for: String,
    pub expected_dose_value: Option<f64>,
    pub expected_dose_unit: Option<String>,
    pub actual_dose_value: Option<f64>,
    pub actual_dose_unit: Option<String>,
    pub status: String,
    pub reason: Option<String>,
    pub raw_input: Option<String>,
    pub recorded_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MedicationPlan {
    pub prescriptions: Vec<MedicationPrescription>,
    pub adherence: Vec<MedicationAdherence>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TemporalLink {
    pub event_id: i64,
    pub medication_id: i64,
    pub minutes_after_medication: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ClinicalTimeline {
    pub events: Vec<HealthEvent>,
    pub medications: Vec<MedicationAdministration>,
    pub prescriptions: Vec<MedicationPrescription>,
    pub adherence: Vec<MedicationAdherence>,
    pub temporal_links: Vec<TemporalLink>,
}

#[derive(Clone, Debug, Serialize)]
pub struct KnowledgeArticle {
    pub concept: String,
    pub title: String,
    pub summary: String,
    pub monitoring: String,
    pub urgent_signs: String,
    pub source_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ShareGrant {
    pub id: i64,
    pub household_id: i64,
    pub pet_id: i64,
    pub pet_name: String,
    pub label: String,
    pub token: Option<String>,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct WeightEntry {
    pub id: i64,
    pub pet_id: i64,
    pub weight_kg: f64,
    pub measured_at: DateTime<Utc>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PetPhoto {
    pub id: i64,
    pub household_id: i64,
    pub pet_id: i64,
    pub storage_name: String,
    pub original_filename: String,
    pub mime_type: String,
    pub captured_at: DateTime<Utc>,
    pub uploaded_at: DateTime<Utc>,
    pub left_eye_x: Option<f64>,
    pub left_eye_y: Option<f64>,
    pub right_eye_x: Option<f64>,
    pub right_eye_y: Option<f64>,
    pub alignment_status: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct LabReport {
    pub id: i64,
    pub pet_id: i64,
    pub pet_name: String,
    pub source_filename: String,
    pub raw_text: String,
    pub test_date: Option<String>,
    pub imported_at: DateTime<Utc>,
    pub parse_status: String,
    pub has_original: bool,
    pub results: Vec<LabResult>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LabResult {
    pub id: i64,
    pub test_name: String,
    pub value_text: String,
    pub value_numeric: Option<f64>,
    pub unit: Option<String>,
    pub reference_range: Option<String>,
    pub flag: Option<String>,
    /// How `value_numeric` was read (validated, ambiguous, failed, text,
    /// censored). None for results saved before this was recorded.
    pub parse_status: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, schemars::JsonSchema)]
pub struct ProposedEvent {
    pub pet_name: String,
    pub event_type: String,
    pub concept: String,
    pub summary: String,
    pub details: Option<String>,
    pub minutes_ago: Option<i64>,
}

/// One entry on the unified per-pet timeline (`db::list_timeline`). Phase 2 of
/// `UI_REDESIGN_PLAN.md` merges four previously-separate logs — health events,
/// weight entries, medication administrations ("doses"), and lab reports — into
/// one chronological record, rendered differently by type. This is a read-time
/// `UNION`, not backfilled `health_events` rows: nothing is written to
/// `health_events` on behalf of the other three sources.
#[derive(Clone, Debug, Serialize)]
pub enum TimelineEntry {
    Event(HealthEvent),
    Weight(WeightEntry),
    Dose(MedicationAdministration),
    Lab(LabReport),
    Food(crate::nutrition::FoodDiaryEntry),
}

impl TimelineEntry {
    /// The `(timestamp, id)` pair the merged timeline sorts and paginates on.
    /// Descending on this tuple is the timeline order; the keyset cursor for
    /// "Load older" is exactly this pair taken from the last entry on a page.
    pub fn sort_key(&self) -> (DateTime<Utc>, i64) {
        match self {
            TimelineEntry::Event(event) => (event.occurred_at, event.id),
            TimelineEntry::Weight(weight) => (weight.measured_at, weight.id),
            TimelineEntry::Dose(dose) => (dose.administered_at, dose.id),
            TimelineEntry::Lab(lab) => (lab_effective_at(lab), lab.id),
            TimelineEntry::Food(food) => (food.effective_at(), food.id),
        }
    }
}

/// A lab report's effective timeline timestamp. OCR'd reports carry a bare date
/// in `test_date` (e.g. `"2026-1-5"` — not necessarily zero-padded, see
/// `ocr::find_date`) rather than a timestamp, and may have no date at all if OCR
/// could not find one. Parse `test_date` as a calendar date at midday UTC (matching
/// the convention `web::create_weight` already uses for date-only input); if it is
/// absent or fails to parse, fall back to `imported_at`, which the app always
/// writes itself as a valid RFC3339 timestamp and so can never be missing or
/// malformed. This never panics and never drops a row: a report with an
/// unparseable `test_date` still lands on the timeline, just ordered by import
/// time instead of test time.
pub fn lab_effective_at(report: &LabReport) -> DateTime<Utc> {
    report
        .test_date
        .as_deref()
        .and_then(|raw| NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok())
        .and_then(|date| date.and_hms_opt(12, 0, 0))
        .map(|naive| DateTime::<Utc>::from_naive_utc_and_offset(naive, Utc))
        .unwrap_or(report.imported_at)
}

pub fn event_presentation(event_type: &str, concept: &str) -> (&'static str, &'static str) {
    match (event_type, concept) {
        ("symptom", "vomiting") => ("↗", "warning"),
        ("symptom", _) => ("!", "warning"),
        ("observation", "behavioral_observation") => ("✓", "active"),
        ("medication", _) => ("+", "info"),
        ("measurement", _) => ("≈", "active"),
        ("vet_visit", _) => ("✚", "info"),
        _ => ("·", "neutral"),
    }
}
