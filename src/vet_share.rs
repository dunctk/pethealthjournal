//! Read-only veterinary shared-view adapters: the chronological record.
//! No network access, model inference, mutation or unauthenticated endpoints.
//! The caller verifies the expiring/revocable share token first.
use chrono::{DateTime, NaiveDate, Utc};

use crate::{
    clinical_cases::CaseDetail,
    domain::{TimelineEntry, lab_effective_at},
    i18n::{self, Lang, t},
    share_data::{LocalText, TranslationSet, VitalSign},
    vet_dashboard::{appetite_label, symptom_label},
};

#[derive(Clone, Debug)]
pub struct ShareFact {
    pub label: String,
    pub value: String,
}

#[derive(Clone, Debug)]
pub struct ShareTimelineItem {
    pub anchor: String,
    pub date: DateTime<Utc>,
    pub date_label: String,
    pub date_note: String,
    /// Filter group: symptoms, meds, labs, weight, food, cases.
    pub group: &'static str,
    pub kind: String,
    pub title: LocalText,
    pub original_words: LocalText,
    pub provenance: String,
    pub facts: Vec<ShareFact>,
}

fn fact(label: &str, value: impl ToString) -> ShareFact {
    ShareFact {
        label: label.to_owned(),
        value: value.to_string(),
    }
}

fn optional(facts: &mut Vec<ShareFact>, label: &str, value: Option<&str>) {
    if let Some(value) = value.filter(|v| !v.trim().is_empty()) {
        facts.push(fact(label, value));
    }
}

fn dated(lang: Lang, at: DateTime<Utc>) -> String {
    format!(
        "{}, {} UTC",
        i18n::date(lang, at.date_naive()),
        at.format("%H:%M")
    )
}

pub fn parse_test_date(date: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(date, "%Y-%m-%d").ok()
}

pub fn build_timeline(
    lang: Lang,
    tx: &TranslationSet,
    entries: &[TimelineEntry],
    cases: &[CaseDetail],
    vitals: &[VitalSign],
) -> Vec<ShareTimelineItem> {
    let mut items: Vec<ShareTimelineItem> = entries
        .iter()
        .map(|entry| match entry {
            TimelineEntry::Event(event) => {
                let mut facts = Vec::new();
                if let Some(symptom) = &event.symptom {
                    facts.push(fact(
                        t(lang, "symptom"),
                        symptom_label(lang, &symptom.symptom),
                    ));
                    if let Some(count) = symptom.occurrence_count {
                        facts.push(fact(t(lang, "count"), count));
                    }
                    for (label, value) in [
                        ("amount", symptom.amount.as_deref()),
                        ("contents", symptom.contents.as_deref()),
                        ("meal_relation", symptom.meal_relation.as_deref()),
                        ("drinking", symptom.water_status.as_deref()),
                        ("energy", symptom.energy_status.as_deref()),
                        ("pain", symptom.pain_status.as_deref()),
                        ("note", symptom.note.as_deref()),
                    ] {
                        optional(&mut facts, t(lang, label), value);
                    }
                    if let Some(a) = symptom
                        .appetite_status
                        .as_deref()
                        .filter(|a| !a.trim().is_empty())
                    {
                        facts.push(fact(t(lang, "appetite"), appetite_label(lang, a)));
                    }
                }
                optional(&mut facts, t(lang, "details"), event.details.as_deref());
                let is_med = event.event_type == "medication";
                ShareTimelineItem {
                    anchor: format!("event-{}", event.id),
                    date: event.occurred_at,
                    date_label: dated(lang, event.occurred_at),
                    date_note: t(lang, "observation_time").into(),
                    group: if is_med { "meds" } else { "symptoms" },
                    kind: event
                        .symptom
                        .as_ref()
                        .map(|s| symptom_label(lang, &s.symptom))
                        .unwrap_or_else(|| {
                            t(lang, if is_med { "medication" } else { "health_event" }).into()
                        }),
                    title: tx.localize("event", event.id, "summary", &event.summary),
                    original_words: tx.localize("event", event.id, "raw_input", &event.raw_input),
                    provenance: t(lang, "prov_owner").into(),
                    facts,
                }
            }
            TimelineEntry::Weight(weight) => {
                let mut facts = Vec::new();
                if let Some(note) = weight.note.as_deref().filter(|n| !n.trim().is_empty()) {
                    facts.push(fact(
                        t(lang, "note"),
                        tx.localize("weight", weight.id, "note", note).text,
                    ));
                }
                ShareTimelineItem {
                    anchor: format!("weight-{}", weight.id),
                    date: weight.measured_at,
                    date_label: i18n::date(lang, weight.measured_at.date_naive()),
                    date_note: t(lang, "measured").into(),
                    group: "weight",
                    kind: t(lang, "weight").into(),
                    title: LocalText::plain(&format!(
                        "{} kg",
                        i18n::num(lang, weight.weight_kg, 3)
                    )),
                    original_words: LocalText::default(),
                    provenance: t(lang, "prov_weight").into(),
                    facts,
                }
            }
            TimelineEntry::Dose(dose) => {
                let mut facts = Vec::new();
                optional(
                    &mut facts,
                    t(lang, "ingredient"),
                    dose.active_ingredient.as_deref(),
                );
                if let Some(value) = dose.dose_value {
                    facts.push(fact(
                        t(lang, "dose"),
                        format!(
                            "{} {}",
                            i18n::num(lang, value, 3),
                            dose.dose_unit.as_deref().unwrap_or("")
                        ),
                    ));
                }
                optional(&mut facts, t(lang, "route"), dose.route.as_deref());
                facts.push(fact(t(lang, "status"), &dose.status));
                if let Some(at) = dose.scheduled_at {
                    facts.push(fact(t(lang, "scheduled"), dated(lang, at)));
                }
                ShareTimelineItem {
                    anchor: format!("dose-{}", dose.id),
                    date: dose.administered_at,
                    date_label: dated(lang, dose.administered_at),
                    date_note: t(lang, "administration_time").into(),
                    group: "meds",
                    kind: t(lang, "medication").into(),
                    // Drug names are never translated.
                    title: LocalText::plain(&dose.name),
                    original_words: dose
                        .raw_input
                        .as_deref()
                        .map(LocalText::plain)
                        .unwrap_or_default(),
                    provenance: t(lang, "prov_admin").into(),
                    facts,
                }
            }
            TimelineEntry::Lab(lab) => {
                let known = lab.test_date.as_deref().and_then(parse_test_date);
                let mut facts = Vec::new();
                for result in &lab.results {
                    let mut value = result.value_text.clone();
                    if let Some(unit) = &result.unit {
                        value.push(' ');
                        value.push_str(unit);
                    }
                    if let Some(range) = &result.reference_range {
                        value.push_str(&format!(" · {}: {range}", t(lang, "reference")));
                    }
                    if let Some(flag) = &result.flag {
                        value.push_str(&format!(" · {}: {flag}", t(lang, "flag")));
                    }
                    facts.push(fact(&result.test_name, value));
                }
                ShareTimelineItem {
                    anchor: format!("lab-{}", lab.id),
                    date: lab_effective_at(lab),
                    date_label: known
                        .map(|d| i18n::date(lang, d))
                        .unwrap_or_else(|| dated(lang, lab.imported_at)),
                    date_note: t(
                        lang,
                        if known.is_some() {
                            "lab_date_known"
                        } else {
                            "lab_date_unknown"
                        },
                    )
                    .into(),
                    group: "labs",
                    kind: t(lang, "lab_report").into(),
                    title: LocalText::plain(&format!(
                        "{} {}",
                        lab.results.len(),
                        t(lang, "markers_n")
                    )),
                    original_words: LocalText::default(),
                    provenance: t(lang, "prov_lab").into(),
                    facts,
                }
            }
            TimelineEntry::Food(food) => {
                let mut facts = vec![
                    fact(t(lang, "food"), food.display_food_name()),
                    fact(
                        t(lang, "intake"),
                        t(lang, &format!("intake_{}", food.intake_status)),
                    ),
                    fact(t(lang, "amount"), food.amount_label()),
                    fact(t(lang, "calories"), food.kcal_label()),
                ];
                optional(&mut facts, t(lang, "meal"), food.meal_label.as_deref());
                if let Some(a) = food.appetite.as_deref().filter(|a| !a.trim().is_empty()) {
                    facts.push(fact(t(lang, "appetite"), appetite_label(lang, a)));
                }
                optional(
                    &mut facts,
                    t(lang, "preparation"),
                    food.preparation.as_deref(),
                );
                optional(
                    &mut facts,
                    t(lang, "nutrition_basis"),
                    food.snapshot.nutrition_basis.as_deref(),
                );
                optional(
                    &mut facts,
                    t(lang, "nutrition_source"),
                    food.snapshot.nutrition_source.as_deref(),
                );
                if let Some(notes) = food.notes.as_deref().filter(|n| !n.trim().is_empty()) {
                    facts.push(fact(
                        t(lang, "note"),
                        tx.localize("food", food.id, "notes", notes).text,
                    ));
                }
                let date = food.effective_at();
                let intake = t(lang, &format!("intake_{}", food.intake_status));
                ShareTimelineItem {
                    anchor: format!("food-{}", food.id),
                    date,
                    date_label: if food.fed_at.is_some() {
                        dated(lang, date)
                    } else {
                        parse_test_date(&food.fed_on)
                            .map(|d| i18n::date(lang, d))
                            .unwrap_or_else(|| food.fed_on.clone())
                    },
                    date_note: t(
                        lang,
                        match food.fed_time_precision.as_str() {
                            "exact" => "food_date_exact",
                            "approximate_time" => "food_date_approx",
                            _ => "food_date_only",
                        },
                    )
                    .into(),
                    group: "food",
                    kind: format!(
                        "{} · {}",
                        t(lang, "food_entry"),
                        if intake.is_empty() {
                            &food.intake_status
                        } else {
                            intake
                        }
                    ),
                    title: LocalText::plain(&format!(
                        "{} · {}",
                        food.display_food_name(),
                        food.amount_label()
                    )),
                    original_words: tx.localize(
                        "food",
                        food.id,
                        "original_wording",
                        &food.original_wording,
                    ),
                    provenance: format!(
                        "{} ({})",
                        t(lang, "prov_food"),
                        food.snapshot.nutrition_confidence
                    ),
                    facts,
                }
            }
        })
        .collect();

    for vital in vitals {
        let mut facts = vec![fact(t(lang, "source"), t(lang, vital.source_key()))];
        if let Some(c) = vital.context.as_deref() {
            facts.push(fact(
                t(lang, "context"),
                tx.localize("vital", vital.id, "context", c).text,
            ));
        }
        items.push(ShareTimelineItem {
            anchor: format!("vital-{}", vital.id),
            date: vital.at(),
            date_label: vital
                .date()
                .map(|d| i18n::date(lang, d))
                .unwrap_or_else(|| vital.measured_on.clone()),
            date_note: t(lang, "measured").into(),
            group: "weight",
            kind: t(lang, vital.kind_key()).into(),
            title: LocalText::plain(&vital.value_label(&i18n::Tr::new(lang))),
            original_words: LocalText::plain(&vital.original_wording),
            provenance: t(lang, vital.source_key()).into(),
            facts,
        });
    }

    for case in cases {
        for update in &case.updates {
            let observed = update.observed_on.as_deref().and_then(parse_test_date);
            let recorded = DateTime::parse_from_rfc3339(&update.created_at)
                .map(|date| date.with_timezone(&Utc))
                .unwrap_or_else(|_| Utc::now());
            let date = observed
                .and_then(|date| date.and_hms_opt(12, 0, 0).map(|v| v.and_utc()))
                .unwrap_or(recorded);
            let mut facts = vec![fact(
                t(lang, "investigation"),
                tx.localize(
                    "case",
                    case.investigation.id,
                    "title",
                    &case.investigation.title,
                )
                .text,
            )];
            if let Some(event_id) = update.linked_event_id {
                facts.push(fact(t(lang, "linked_record"), format!("#{event_id}")));
            }
            if let Some(food_id) = update.linked_food_entry_id {
                facts.push(fact(t(lang, "food_entry"), format!("#{food_id}")));
            }
            items.push(ShareTimelineItem {
                anchor: format!("case-{}-update-{}", case.investigation.id, update.id),
                date,
                date_label: observed
                    .map(|d| i18n::date(lang, d))
                    .unwrap_or_else(|| dated(lang, recorded)),
                date_note: t(
                    lang,
                    if observed.is_some() {
                        "case_date_observed"
                    } else {
                        "case_date_unknown"
                    },
                )
                .into(),
                group: "cases",
                kind: format!(
                    "{} · {}",
                    t(lang, "investigation"),
                    t(lang, &format!("kind_{}", update.kind))
                ),
                title: tx.localize(
                    "case",
                    case.investigation.id,
                    "title",
                    &case.investigation.title,
                ),
                original_words: tx.localize(
                    "case_update",
                    update.id,
                    "original_wording",
                    &update.original_wording,
                ),
                provenance: if update.source == "owner_relayed_vet" {
                    t(lang, "prov_relayed").into()
                } else {
                    t(lang, "prov_owner").into()
                },
                facts,
            });
        }
    }
    // Stable date ordering. A missing observation date never masquerades as
    // a known clinical onset: it is labelled with its recording time.
    items.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.anchor.cmp(&b.anchor)));
    items
}
