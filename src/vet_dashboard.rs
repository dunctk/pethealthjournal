//! Read-only veterinary dashboard view model.
//!
//! Pure functions over already-authorised, household- and pet-scoped records.
//! No database access, network access or model inference happens here. All
//! charts are server-rendered SVG built from recorded values only: no zero
//! filling, interpolation, smoothing or extrapolation, and a true date axis.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use chrono::{DateTime, Datelike, Duration, NaiveDate, Utc};

use crate::{
    analytes,
    clinical_cases::CaseDetail,
    domain::{
        HealthEvent, LabReport, MedicationAdherence, MedicationAdministration,
        MedicationPrescription, Pet, PetPhoto, TimelineEntry, WeightEntry,
    },
    i18n::{self, Lang, MarkerCategory, Tr, t},
    labvalue,
    nutrition::{DailyNutritionSummary, FoodDiaryEntry, NutritionTrendReport},
    share_data::{LocalText, ShareSettings, TranslationSet, VitalSign},
};

// ---------------------------------------------------------------------------
// View state (query string) and links that preserve it
// ---------------------------------------------------------------------------

pub const RANGES: &[(&str, &str)] = &[
    ("30d", "r_30d"),
    ("90d", "r_90d"),
    ("6m", "r_6m"),
    ("1y", "r_1y"),
    ("all", "r_all"),
];
pub const FILTERS: &[(&str, &str)] = &[
    ("all", "f_all"),
    ("symptoms", "f_symptoms"),
    ("meds", "f_meds"),
    ("labs", "f_labs"),
    ("weight", "f_weight"),
    ("food", "f_food"),
    ("cases", "f_cases"),
];
pub const PAGE_SIZE: usize = 60;
pub const MAX_PINS: usize = 4;

#[derive(Clone, Debug, Default)]
pub struct RawQuery {
    pub range: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub marker: Option<String>,
    pub pin: Option<String>,
    pub tl: Option<String>,
    pub tlp: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ViewState {
    pub range: String,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub marker: Option<String>,
    pub pins: Vec<String>,
    pub filter: String,
    pub page: usize,
    pub start: NaiveDate,
    pub end: NaiveDate,
}

fn bounded_param(value: &Option<String>, max: usize) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty() && v.chars().count() <= max)
        .map(ToOwned::to_owned)
}

impl ViewState {
    /// `earliest` is the earliest dated record, used for the "all" range.
    pub fn resolve(q: &RawQuery, today: NaiveDate, earliest: Option<NaiveDate>) -> Self {
        let parse = |v: &Option<String>| {
            v.as_deref()
                .and_then(|d| NaiveDate::parse_from_str(d.trim(), "%Y-%m-%d").ok())
        };
        let mut range = bounded_param(&q.range, 10).unwrap_or_else(|| "1y".into());
        let (mut from, mut to) = (parse(&q.from), parse(&q.to));
        if range == "custom" {
            match (from, to) {
                (Some(f), Some(t)) if f <= t => {
                    // A future end date is clamped; there is nothing to show after today.
                    to = Some(t.min(today));
                    from = Some(f.min(today));
                }
                _ => range = "1y".into(),
            }
        } else if !RANGES.iter().any(|(k, _)| *k == range) {
            range = "1y".into();
        }
        if range != "custom" {
            from = None;
            to = None;
        }
        let (start, end) = match range.as_str() {
            "30d" => (today - Duration::days(29), today),
            "90d" => (today - Duration::days(89), today),
            "6m" => (today - Duration::days(182), today),
            "all" => (
                earliest.unwrap_or(today - Duration::days(365)).min(today),
                today,
            ),
            "custom" => (from.unwrap_or(today), to.unwrap_or(today)),
            _ => (today - Duration::days(364), today),
        };
        let mut pins: Vec<String> = Vec::new();
        for key in bounded_param(&q.pin, 600)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|k| !k.is_empty() && k.len() <= 120)
        {
            if !pins.iter().any(|p| p == key) && pins.len() < MAX_PINS {
                pins.push(key.to_owned());
            }
        }
        let filter = bounded_param(&q.tl, 12)
            .filter(|f| FILTERS.iter().any(|(k, _)| k == f))
            .unwrap_or_else(|| "all".into());
        let page = q
            .tlp
            .as_deref()
            .and_then(|p| p.parse::<usize>().ok())
            .filter(|p| (1..=10_000).contains(p))
            .unwrap_or(1);
        Self {
            range,
            from,
            to,
            marker: bounded_param(&q.marker, 120),
            pins,
            filter,
            page,
            start,
            end,
        }
    }

    fn params(&self, lang: Lang) -> Vec<(&'static str, String)> {
        let mut out = vec![("lang", lang.code().to_owned())];
        out.push(("range", self.range.clone()));
        if self.range == "custom" {
            if let Some(f) = self.from {
                out.push(("from", f.to_string()));
            }
            if let Some(t) = self.to {
                out.push(("to", t.to_string()));
            }
        }
        if let Some(m) = &self.marker {
            out.push(("marker", m.clone()));
        }
        if !self.pins.is_empty() {
            out.push(("pin", self.pins.join(",")));
        }
        if self.filter != "all" {
            out.push(("tl", self.filter.clone()));
        }
        if self.page > 1 {
            out.push(("tlp", self.page.to_string()));
        }
        out
    }

    /// Build a link that keeps the current state, applying `changes`
    /// (`None` removes a parameter).
    pub fn href(
        &self,
        base: &str,
        lang: Lang,
        changes: &[(&'static str, Option<String>)],
        anchor: &str,
    ) -> String {
        let mut params = self.params(lang);
        for (key, value) in changes {
            params.retain(|(k, _)| k != key);
            if *key == "range" && value.as_deref() != Some("custom") {
                params.retain(|(k, _)| *k != "from" && *k != "to");
            }
            if let Some(v) = value {
                params.push((key, v.clone()));
            }
        }
        let order = ["lang", "range", "from", "to", "marker", "pin", "tl", "tlp"];
        params.sort_by_key(|(k, _)| order.iter().position(|o| o == k).unwrap_or(99));
        let query = params
            .iter()
            .map(|(k, v)| format!("{k}={}", urlencoding::encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let anchor = if anchor.is_empty() {
            String::new()
        } else {
            format!("#{anchor}")
        };
        format!("{base}?{query}{anchor}")
    }
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

pub fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        let cut: String = text.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

fn parse_day(text: &str) -> Option<NaiveDate> {
    let head = text.get(..10).unwrap_or(text);
    NaiveDate::parse_from_str(head, "%Y-%m-%d").ok()
}

fn parse_ts(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

pub fn symptom_label(lang: Lang, key: &str) -> String {
    let (en, es) = match key {
        "vomiting" => ("Vomiting", "Vómitos"),
        "diarrhea" => ("Diarrhoea", "Diarrea"),
        "reduced_appetite" => ("Reduced appetite", "Apetito reducido"),
        "wheezing" => ("Wheezing", "Sibilancias"),
        "nasal_discharge" => ("Nasal discharge", "Secreción nasal"),
        "nasal_congestion" => ("Nasal congestion", "Congestión nasal"),
        "eye_discharge" => ("Eye discharge", "Secreción ocular"),
        "coughing" => ("Coughing", "Tos"),
        "labored_breathing" => ("Laboured breathing", "Dificultad respiratoria"),
        "sneezing" => ("Sneezing", "Estornudos"),
        "lethargy" => ("Lethargy", "Letargo"),
        "seizure" => ("Seizure", "Convulsión"),
        "itching" => ("Itching", "Prurito"),
        "limping" => ("Limping", "Cojera"),
        _ => {
            let pretty = key.replace('_', " ");
            let mut chars = pretty.chars();
            return chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default();
        }
    };
    match lang {
        Lang::En => en.into(),
        Lang::Es => es.into(),
    }
}

pub fn appetite_label(lang: Lang, key: &str) -> String {
    let (en, es) = match key.trim().to_lowercase().as_str() {
        "good" | "normal" => ("Normal / good", "Normal / bueno"),
        "increased" | "ravenous" => ("Increased", "Aumentado"),
        "picky" => ("Picky", "Selectivo"),
        "reduced" | "poor" | "low" => ("Reduced", "Reducido"),
        "none" | "no_appetite" => ("None", "Ninguno"),
        _ => return key.to_owned(),
    };
    match lang {
        Lang::En => en.into(),
        Lang::Es => es.into(),
    }
}

fn rx_status_label(lang: Lang, status: &str) -> String {
    let key = match status {
        "active" => "status_active",
        "paused" => "status_paused",
        "stopped" => "status_stopped",
        "completed" => "status_completed",
        _ => return status.to_owned(),
    };
    t(lang, key).to_owned()
}

fn flag_label(lang: Lang, flag: &str) -> String {
    match flag.trim().to_lowercase().as_str() {
        "high" | "h" | "alto" => t(lang, "high").into(),
        "low" | "l" | "bajo" => t(lang, "low").into(),
        "normal" | "n" => t(lang, "normal").into(),
        "abnormal" | "*" | "anormal" => t(lang, "abnormal").into(),
        _ => flag.to_owned(),
    }
}

fn flag_class(flag: Option<&str>) -> &'static str {
    match flag.map(|f| f.trim().to_lowercase()) {
        Some(f) if matches!(f.as_str(), "high" | "h" | "alto") => "flag-high",
        Some(f) if matches!(f.as_str(), "low" | "l" | "bajo") => "flag-low",
        Some(f) if matches!(f.as_str(), "abnormal" | "*" | "anormal") => "flag-high",
        _ => "",
    }
}

fn dose_text(lang: Lang, value: Option<f64>, unit: Option<&str>) -> Option<String> {
    value.map(|v| {
        format!("{} {}", i18n::num(lang, v, 3), unit.unwrap_or("").trim())
            .trim()
            .to_owned()
    })
}

// ---------------------------------------------------------------------------
// Laboratory series
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct LabObs {
    pub report_id: i64,
    pub result_id: i64,
    pub date: Option<NaiveDate>,
    pub printed_name: String,
    pub printed_value: String,
    pub printed_unit: Option<String>,
    pub reference: Option<String>,
    pub flag: Option<String>,
    pub value: Option<f64>,
    pub range: Option<(Option<f64>, Option<f64>)>,
    pub has_original: bool,
}

#[derive(Clone, Debug)]
pub struct LabSeries {
    pub key: String,
    pub label: String,
    pub unit: String,
    pub category: MarkerCategory,
    pub recognized: bool,
    pub aliases: BTreeSet<String>,
    pub obs: Vec<LabObs>,
}

impl LabSeries {
    pub fn dated_numeric(&self) -> impl Iterator<Item = &LabObs> {
        self.obs
            .iter()
            .filter(|o| o.date.is_some() && o.value.is_some())
    }
    fn latest_pair(&self) -> (Option<&LabObs>, Option<&LabObs>) {
        // Change is measured against the most recent result on an earlier
        // date, never against a repeat result from the same day.
        let dated: Vec<&LabObs> = self.dated_numeric().collect();
        let latest = dated.last().copied();
        let prev = latest.and_then(|l| dated.iter().rev().find(|o| o.date < l.date).copied());
        (latest, prev)
    }
}

/// Parse a printed reference interval ("0.8 - 2.4", "0,8–2,4", "0,8 a 2,4",
/// "< 1.6", "> 5") into bounds in the printed unit.
pub fn parse_reference(text: &str, value_hint: &str) -> Option<(Option<f64>, Option<f64>)> {
    let locale = labvalue::detect_locale([text, value_hint]);
    let clean = text.trim().replace(['(', ')', '[', ']'], " ");
    let number = |s: &str| {
        let s = s.trim();
        (!s.is_empty())
            .then(|| labvalue::parse(s, locale).value)
            .flatten()
    };
    let lower = clean.to_lowercase();
    for prefix in ["<=", "≤", "<", "hasta", "up to"] {
        if let Some(rest) = lower.trim().strip_prefix(prefix) {
            return number(rest).map(|hi| (None, Some(hi)));
        }
    }
    for prefix in [">=", "≥", ">", "mayor de", "above"] {
        if let Some(rest) = lower.trim().strip_prefix(prefix) {
            return number(rest).map(|lo| (Some(lo), None));
        }
    }
    let re = regex::Regex::new(r"^\s*(-?\d[\d.,]*)\s*(?:-|–|—|a|to|/)\s*(-?\d[\d.,]*)\s*$").ok()?;
    let caps = re.captures(&lower)?;
    let lo = number(&caps[1])?;
    let hi = number(&caps[2])?;
    (lo <= hi).then_some((Some(lo), Some(hi)))
}

pub fn lab_series(lang: Lang, reports: &[LabReport]) -> Vec<LabSeries> {
    let mut groups: BTreeMap<String, LabSeries> = BTreeMap::new();
    for report in reports {
        let date = report.test_date.as_deref().and_then(parse_day);
        for result in &report.results {
            let standard = analytes::standardize(
                &result.test_name,
                result.unit.as_deref(),
                result.value_numeric.filter(|v| v.is_finite()),
            );
            let convert = |v: f64| {
                analytes::standardize(&result.test_name, result.unit.as_deref(), Some(v)).value
            };
            let range = result
                .reference_range
                .as_deref()
                .and_then(|r| parse_reference(r, &result.value_text))
                .map(|(lo, hi)| (lo.and_then(convert), hi.and_then(convert)))
                .filter(|(lo, hi)| lo.is_some() || hi.is_some());
            let label = i18n::analyte_label(lang, &standard.key, &standard.label);
            let category = i18n::marker_category(&standard.key, &result.test_name);
            let entry = groups
                .entry(standard.key.clone())
                .or_insert_with(|| LabSeries {
                    key: standard.key.clone(),
                    label,
                    unit: standard.unit.clone().unwrap_or_else(|| "—".into()),
                    category,
                    recognized: standard.recognized,
                    aliases: BTreeSet::new(),
                    obs: Vec::new(),
                });
            entry.aliases.insert(result.test_name.trim().to_lowercase());
            entry.obs.push(LabObs {
                report_id: report.id,
                result_id: result.id,
                date,
                printed_name: result.test_name.clone(),
                printed_value: result.value_text.clone(),
                printed_unit: result.unit.clone(),
                reference: result.reference_range.clone(),
                flag: result.flag.clone(),
                value: standard.value.filter(|v| v.is_finite()),
                range,
                has_original: report.has_original,
            });
        }
    }
    let mut out: Vec<LabSeries> = groups.into_values().collect();
    for series in &mut out {
        // Dated results chronologically (ties by report id); undated last.
        series.obs.sort_by(|a, b| match (a.date, b.date) {
            (Some(x), Some(y)) => x.cmp(&y).then(a.report_id.cmp(&b.report_id)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => a.report_id.cmp(&b.report_id),
        });
    }
    out.sort_by(|a, b| {
        a.category
            .cmp(&b.category)
            .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            .then_with(|| a.unit.cmp(&b.unit))
    });
    out
}

/// Absolute and percentage change between two values in the same unit.
/// Percentage is omitted when the baseline is zero or negative.
pub fn change(lang: Lang, previous: f64, latest: f64, decimals: usize) -> String {
    let delta = latest - previous;
    let abs = i18n::signed(lang, delta, decimals);
    if previous > 0.0 {
        let pct = delta / previous * 100.0;
        format!("{abs} ({}%)", i18n::signed(lang, pct, 0))
    } else {
        format!("{abs} ({})", t(lang, "pct_unavailable"))
    }
}

fn decimals_for(values: &[f64]) -> usize {
    let max = values.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    if max >= 100.0 {
        0
    } else if max >= 10.0 {
        1
    } else if max >= 1.0 {
        2
    } else {
        3
    }
}

// ---------------------------------------------------------------------------
// SVG rendering
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct XScale {
    start: NaiveDate,
    end: NaiveDate,
    x0: f64,
    x1: f64,
}

impl XScale {
    fn span(&self) -> i64 {
        (self.end - self.start).num_days().max(0)
    }
    fn x(&self, day: NaiveDate) -> f64 {
        let span = self.span();
        if span == 0 {
            return (self.x0 + self.x1) / 2.0;
        }
        let frac = (day - self.start).num_days() as f64 / span as f64;
        self.x0 + (self.x1 - self.x0) * frac.clamp(0.0, 1.0)
    }
    fn contains(&self, day: NaiveDate) -> bool {
        day >= self.start && day <= self.end
    }
    fn day_width(&self) -> f64 {
        (self.x1 - self.x0) / (self.span() + 1) as f64
    }
}

fn x_ticks(lang: Lang, start: NaiveDate, end: NaiveDate) -> Vec<(NaiveDate, String)> {
    let span = (end - start).num_days();
    let mut ticks = Vec::new();
    if span <= 45 {
        let step = if span <= 14 { 2 } else { 7 };
        let mut d = start;
        while d <= end {
            ticks.push((
                d,
                format!("{} {}", d.day(), i18n::month_abbr(lang, d.month0())),
            ));
            d += Duration::days(step);
        }
        return ticks;
    }
    let step_months = if span <= 220 {
        1
    } else if span <= 800 {
        3
    } else if span <= 2200 {
        6
    } else {
        12
    };
    let mut d = NaiveDate::from_ymd_opt(start.year(), start.month(), 1).unwrap_or(start);
    if d < start {
        d = add_months(d, 1);
    }
    while d <= end {
        if (d.month0() as i32) % step_months == 0 || step_months == 1 {
            let label = if step_months >= 12 {
                d.year().to_string()
            } else {
                i18n::month_label(lang, d)
            };
            ticks.push((d, label));
        }
        d = add_months(d, 1);
    }
    ticks
}

fn add_months(d: NaiveDate, months: u32) -> NaiveDate {
    let total = d.month0() + months;
    NaiveDate::from_ymd_opt(d.year() + (total / 12) as i32, total % 12 + 1, 1).unwrap_or(d)
}

fn nice_ticks(min: f64, max: f64, count: usize) -> Vec<f64> {
    let span = (max - min).abs().max(1e-9);
    let raw = span / count.max(1) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|m| m * mag)
        .find(|s| span / s <= count as f64)
        .unwrap_or(mag * 10.0);
    let mut v = (min / step).ceil() * step;
    let mut out = Vec::new();
    while v <= max + step * 1e-6 && out.len() < 12 {
        out.push(if v.abs() < step * 1e-9 { 0.0 } else { v });
        v += step;
    }
    out
}

#[derive(Clone, Debug)]
pub struct PlotPoint {
    pub date: NaiveDate,
    pub value: f64,
    pub anchor: String,
    pub title: String,
    pub flag: Option<String>,
    pub range: Option<(Option<f64>, Option<f64>)>,
}

#[derive(Clone, Debug)]
pub struct Guide {
    pub date: NaiveDate,
    pub label: String,
    pub short: String,
}

/// The connecting line passes through one value per date (the mean of that
/// date's measurements) so repeat readings on the same day do not draw
/// vertical zig-zags. Every individual measurement is still plotted as a
/// point. Input must be sorted by date.
pub fn daily_line(points: &[&PlotPoint]) -> Vec<(NaiveDate, f64)> {
    let mut out: Vec<(NaiveDate, f64, usize)> = Vec::new();
    for p in points {
        match out.last_mut() {
            Some(last) if last.0 == p.date => {
                last.1 += p.value;
                last.2 += 1;
            }
            _ => out.push((p.date, p.value, 1)),
        }
    }
    out.into_iter()
        .map(|(d, sum, n)| (d, sum / n as f64))
        .collect()
}

/// True when any date has more than one plotted measurement.
pub fn has_same_day_repeats(points: &[PlotPoint]) -> bool {
    let mut days: Vec<NaiveDate> = points.iter().map(|p| p.date).collect();
    days.sort();
    days.windows(2).any(|w| w[0] == w[1])
}

pub struct LineChart<'a> {
    pub lang: Lang,
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub points: &'a [PlotPoint],
    pub band: Option<(f64, f64)>,
    pub guides: &'a [Guide],
    pub aria: &'a str,
    pub height: f64,
    pub compact: bool,
}

const W: f64 = 640.0;

pub fn render_line_chart(chart: &LineChart) -> String {
    let lang = chart.lang;
    let (left, right, top, bottom) = if chart.compact {
        (54.0, 12.0, 12.0, 26.0)
    } else {
        (60.0, 16.0, 16.0, 30.0)
    };
    let h = chart.height;
    let xs = XScale {
        start: chart.start,
        end: chart.end,
        x0: left,
        x1: W - right,
    };
    let mut points: Vec<&PlotPoint> = chart
        .points
        .iter()
        .filter(|p| xs.contains(p.date) && p.value.is_finite())
        .collect();
    points.sort_by(|a, b| a.date.cmp(&b.date));
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for p in &points {
        lo = lo.min(p.value);
        hi = hi.max(p.value);
        if let Some((rl, rh)) = p.range {
            for v in [rl, rh].into_iter().flatten() {
                // Keep wildly wider intervals from flattening the data.
                if v.is_finite() && (v - p.value).abs() <= (p.value.abs() * 3.0).max(1.0) {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
        }
    }
    if let Some((bl, bh)) = chart.band {
        lo = lo.min(bl);
        hi = hi.max(bh);
    }
    if !lo.is_finite() || !hi.is_finite() {
        lo = 0.0;
        hi = 1.0;
    }
    let pad = ((hi - lo).abs() * 0.12)
        .max(hi.abs().max(lo.abs()) * 0.04)
        .max(1e-3);
    let (lo, hi) = (lo - pad, hi + pad);
    let y = |v: f64| top + (h - top - bottom) * (1.0 - (v - lo) / (hi - lo));
    let decimals = decimals_for(&[lo, hi]).min(2);
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<svg class="chart{}" viewBox="0 0 {W} {h}" role="img" aria-label="{}" xmlns="http://www.w3.org/2000/svg" preserveAspectRatio="xMidYMid meet">"#,
        if chart.compact { " chart-compact" } else { "" },
        esc(chart.aria)
    );
    // Grid and y labels.
    for v in nice_ticks(lo, hi, if chart.compact { 3 } else { 4 }) {
        let yy = y(v);
        let _ = write!(
            s,
            r#"<line class="grid" x1="{left}" y1="{yy:.1}" x2="{:.1}" y2="{yy:.1}"/><text class="ylab" x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
            W - right,
            left - 6.0,
            yy + 4.0,
            esc(&i18n::num(lang, v, decimals))
        );
    }
    // X ticks.
    for (d, label) in x_ticks(lang, chart.start, chart.end) {
        let xx = xs.x(d);
        let _ = write!(
            s,
            r#"<line class="tick" x1="{xx:.1}" y1="{:.1}" x2="{xx:.1}" y2="{:.1}"/><text class="xlab" x="{xx:.1}" y="{:.1}" text-anchor="middle">{}</text>"#,
            h - bottom,
            h - bottom + 4.0,
            h - bottom + 17.0,
            esc(&label)
        );
    }
    let _ = write!(
        s,
        r#"<line class="axis" x1="{left}" y1="{:.1}" x2="{:.1}" y2="{:.1}"/>"#,
        h - bottom,
        W - right,
        h - bottom
    );
    if let Some((bl, bh)) = chart.band {
        let (y1, y2) = (y(bh), y(bl));
        let _ = write!(
            s,
            r#"<rect class="ref-band" x="{left}" y="{y1:.1}" width="{:.1}" height="{:.1}"/>"#,
            W - right - left,
            (y2 - y1).max(1.0)
        );
    }
    for g in chart.guides.iter().filter(|g| xs.contains(g.date)) {
        let xx = xs.x(g.date);
        let _ = write!(
            s,
            r#"<line class="guide" x1="{xx:.1}" y1="{top}" x2="{xx:.1}" y2="{:.1}"><title>{}</title></line><text class="guide-lab" x="{:.1}" y="{:.1}" text-anchor="{}">{}</text>"#,
            h - bottom,
            esc(&g.label),
            if xx > W - 140.0 { xx - 3.0 } else { xx + 3.0 },
            top + 10.0,
            if xx > W - 140.0 { "end" } else { "start" },
            esc(&truncate(&g.short, 16))
        );
    }
    if chart.band.is_none() {
        for p in &points {
            if let Some((rl, rh)) = p.range {
                let xx = xs.x(p.date);
                let y1 = rh.map(y).unwrap_or(top).max(top);
                let y2 = rl.map(y).unwrap_or(h - bottom).min(h - bottom);
                let _ = write!(
                    s,
                    r#"<line class="ref-bar" x1="{xx:.1}" y1="{y1:.1}" x2="{xx:.1}" y2="{y2:.1}"/>"#
                );
            }
        }
    }
    let line = daily_line(&points);
    for pair in line.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let gap = (b.0 - a.0).num_days() > 90;
        let _ = write!(
            s,
            r#"<line class="series{}" x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}"/>"#,
            if gap { " gap" } else { "" },
            xs.x(a.0),
            y(a.1),
            xs.x(b.0),
            y(b.1)
        );
    }
    // Scale markers to data density so frequent measurements (e.g. daily
    // weigh-ins) stay a readable line instead of a blob of overlapping dots.
    let base_r = if chart.compact { 4.5 } else { 5.5 };
    let spacing = (xs.x1 - xs.x0) / points.len().max(1) as f64;
    let dot_r = (spacing * 0.4).clamp(1.8, base_r);
    let hit_r = (spacing * 0.6).clamp(6.0, 15.0);
    let dense = if dot_r < base_r { " dense" } else { "" };
    for p in &points {
        let (xx, yy) = (xs.x(p.date), y(p.value));
        let cls = flag_class(p.flag.as_deref());
        // Flagged results stay prominent even in dense series.
        let r = if cls.is_empty() {
            dot_r
        } else {
            dot_r.max(3.5)
        };
        let _ = write!(
            s,
            r##"<a class="pt" href="#{}" data-detail="{}"><circle class="hit" cx="{xx:.1}" cy="{yy:.1}" r="{hit_r:.1}"/><circle class="dot{dense} {cls}" cx="{xx:.1}" cy="{yy:.1}" r="{r:.1}"/><title>{}</title></a>"##,
            esc(&p.anchor),
            esc(&p.title),
            esc(&p.title)
        );
    }
    s.push_str("</svg>");
    s
}

pub struct BarDay {
    pub date: NaiveDate,
    pub kcal: Option<f64>,
    pub state: &'static str,
    pub anchor: String,
    pub title: String,
}

pub fn render_kcal_chart(
    lang: Lang,
    start: NaiveDate,
    end: NaiveDate,
    days: &[BarDay],
    target: Option<(Option<f64>, Option<f64>)>,
    aria: &str,
) -> String {
    let h = 200.0;
    let (left, right, top, bottom) = (60.0, 16.0, 14.0, 30.0);
    let xs = XScale {
        start,
        end,
        x0: left,
        x1: W - right,
    };
    let mut max = days.iter().filter_map(|d| d.kcal).fold(0.0_f64, f64::max);
    if let Some((a, b)) = target {
        max = max.max(a.unwrap_or(0.0)).max(b.unwrap_or(0.0));
    }
    let max = if max <= 0.0 { 100.0 } else { max * 1.12 };
    let y = |v: f64| top + (h - top - bottom) * (1.0 - v / max);
    let mut s = format!(
        r#"<svg class="chart" viewBox="0 0 {W} {h}" role="img" aria-label="{}" xmlns="http://www.w3.org/2000/svg">"#,
        esc(aria)
    );
    for v in nice_ticks(0.0, max, 4) {
        let yy = y(v);
        let _ = write!(
            s,
            r#"<line class="grid" x1="{left}" y1="{yy:.1}" x2="{:.1}" y2="{yy:.1}"/><text class="ylab" x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
            W - right,
            left - 6.0,
            yy + 4.0,
            esc(&i18n::num(lang, v, 0))
        );
    }
    for (d, label) in x_ticks(lang, start, end) {
        let xx = xs.x(d);
        let _ = write!(
            s,
            r#"<text class="xlab" x="{xx:.1}" y="{:.1}" text-anchor="middle">{}</text>"#,
            h - bottom + 17.0,
            esc(&label)
        );
    }
    let _ = write!(
        s,
        r#"<line class="axis" x1="{left}" y1="{:.1}" x2="{:.1}" y2="{:.1}"/>"#,
        h - bottom,
        W - right,
        h - bottom
    );
    if let Some((a, b)) = target {
        for v in [a, b].into_iter().flatten() {
            let yy = y(v);
            let _ = write!(
                s,
                r#"<line class="target" x1="{left}" y1="{yy:.1}" x2="{:.1}" y2="{yy:.1}"/>"#,
                W - right
            );
        }
    }
    let bw = (xs.day_width() * 0.8).clamp(1.2, 18.0);
    for d in days.iter().filter(|d| xs.contains(d.date)) {
        let cx = xs.x(d.date);
        let body = match (d.state, d.kcal) {
            ("refused_only", _) => format!(
                r#"<rect class="bar-refused" x="{:.1}" y="{:.1}" width="{bw:.1}" height="3"/>"#,
                cx - bw / 2.0,
                h - bottom - 3.0
            ),
            (_, Some(k)) if k > 0.0 => {
                let yy = y(k);
                format!(
                    r#"<rect class="{}" x="{:.1}" y="{yy:.1}" width="{bw:.1}" height="{:.1}"/>"#,
                    if d.state == "partial_subtotal" {
                        "bar-partial"
                    } else {
                        "bar"
                    },
                    cx - bw / 2.0,
                    (h - bottom - yy).max(1.0)
                )
            }
            _ => format!(
                r#"<text class="bar-unknown" x="{cx:.1}" y="{:.1}" text-anchor="middle">?</text>"#,
                h - bottom - 4.0
            ),
        };
        let _ = write!(
            s,
            r##"<a class="pt" href="#{}" data-detail="{}">{body}<title>{}</title></a>"##,
            esc(&d.anchor),
            esc(&d.title),
            esc(&d.title)
        );
    }
    s.push_str("</svg>");
    s
}

// ---------------------------------------------------------------------------
// Synchronized clinical timeline
// ---------------------------------------------------------------------------

pub struct Lane {
    pub label: String,
    pub kind: LaneKind,
}

pub enum LaneKind {
    Measure {
        points: Vec<PlotPoint>,
    },
    Kcal {
        days: Vec<(NaiveDate, Option<f64>, &'static str, String)>,
    },
    Medication {
        segments: Vec<Segment>,
        ticks: Vec<Tick>,
    },
    Dots {
        dots: Vec<(NaiveDate, usize, String, String)>,
    },
}

pub struct Segment {
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub ongoing: bool,
    pub label: String,
    pub anchor: String,
    pub title: String,
}

pub struct Tick {
    pub date: NaiveDate,
    pub missed: bool,
    pub anchor: String,
    pub title: String,
}

pub fn render_sync(
    lang: Lang,
    start: NaiveDate,
    end: NaiveDate,
    lanes: &[Lane],
    guides: &[Guide],
    aria: &str,
) -> String {
    let width = 1000.0;
    let (label_w, right) = (186.0, 14.0);
    let xs = XScale {
        start,
        end,
        x0: label_w,
        x1: width - right,
    };
    let lane_h = |k: &LaneKind| match k {
        LaneKind::Measure { .. } => 58.0,
        LaneKind::Kcal { .. } => 50.0,
        LaneKind::Medication { .. } => 26.0,
        LaneKind::Dots { .. } => 24.0,
    };
    let top = 26.0;
    let total: f64 = lanes.iter().map(|l| lane_h(&l.kind)).sum::<f64>() + top + 26.0;
    let mut s = format!(
        r#"<svg class="sync" viewBox="0 0 {width} {total:.0}" role="img" aria-label="{}" xmlns="http://www.w3.org/2000/svg">"#,
        esc(aria)
    );
    let ticks = x_ticks(lang, start, end);
    for (d, label) in &ticks {
        let xx = xs.x(*d);
        let _ = write!(
            s,
            r#"<line class="vgrid" x1="{xx:.1}" y1="{top}" x2="{xx:.1}" y2="{:.1}"/><text class="xlab" x="{xx:.1}" y="16" text-anchor="middle">{}</text><text class="xlab" x="{xx:.1}" y="{:.1}" text-anchor="middle">{}</text>"#,
            total - 22.0,
            esc(label),
            total - 6.0,
            esc(label)
        );
    }
    for (i, g) in guides
        .iter()
        .enumerate()
        .filter(|(_, g)| xs.contains(g.date))
    {
        let xx = xs.x(g.date);
        let _ = write!(
            s,
            r#"<line class="guide" x1="{xx:.1}" y1="{top}" x2="{xx:.1}" y2="{:.1}"><title>{}</title></line><text class="guide-num" x="{xx:.1}" y="{:.1}" text-anchor="middle">{}</text>"#,
            total - 22.0,
            esc(&g.label),
            top + 2.0,
            i + 1
        );
    }
    let mut y0 = top;
    for lane in lanes {
        let lh = lane_h(&lane.kind);
        let _ = write!(
            s,
            r#"<line class="lane-sep" x1="0" y1="{y0:.1}" x2="{width}" y2="{y0:.1}"/><text class="lane-lab" x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
            label_w - 8.0,
            y0 + lh / 2.0 + 4.0,
            esc(&truncate(&lane.label, 26))
        );
        match &lane.kind {
            LaneKind::Measure { points } => {
                let inside: Vec<&PlotPoint> =
                    points.iter().filter(|p| xs.contains(p.date)).collect();
                if !inside.is_empty() {
                    let lo = inside.iter().map(|p| p.value).fold(f64::INFINITY, f64::min);
                    let hi = inside
                        .iter()
                        .map(|p| p.value)
                        .fold(f64::NEG_INFINITY, f64::max);
                    let pad = ((hi - lo) * 0.15).max(hi.abs() * 0.03).max(1e-3);
                    let (lo, hi) = (lo - pad, hi + pad);
                    let yv = |v: f64| y0 + 6.0 + (lh - 12.0) * (1.0 - (v - lo) / (hi - lo));
                    let dec = decimals_for(&[lo, hi]).min(2);
                    let (top_lab, bottom_lab) = (
                        i18n::num(lang, hi - pad, dec),
                        i18n::num(lang, lo + pad, dec),
                    );
                    let _ = write!(
                        s,
                        r#"<text class="lane-scale" x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
                        label_w - 8.0,
                        y0 + 12.0,
                        esc(&top_lab)
                    );
                    if bottom_lab != top_lab {
                        let _ = write!(
                            s,
                            r#"<text class="lane-scale" x="{:.1}" y="{:.1}" text-anchor="end">{}</text>"#,
                            label_w - 8.0,
                            y0 + lh - 4.0,
                            esc(&bottom_lab)
                        );
                    }
                    let mut sorted = inside.clone();
                    sorted.sort_by_key(|p| p.date);
                    for pair in daily_line(&sorted).windows(2) {
                        let gap = (pair[1].0 - pair[0].0).num_days() > 90;
                        let _ = write!(
                            s,
                            r#"<line class="series{}" x1="{:.1}" y1="{:.1}" x2="{:.1}" y2="{:.1}"/>"#,
                            if gap { " gap" } else { "" },
                            xs.x(pair[0].0),
                            yv(pair[0].1),
                            xs.x(pair[1].0),
                            yv(pair[1].1)
                        );
                    }
                    for p in inside {
                        let (xx, yy) = (xs.x(p.date), yv(p.value));
                        let _ = write!(
                            s,
                            r##"<a class="pt" href="#{}" data-detail="{}"><circle class="hit" cx="{xx:.1}" cy="{yy:.1}" r="10"/><circle class="dot {}" cx="{xx:.1}" cy="{yy:.1}" r="3.6"/><title>{}</title></a>"##,
                            esc(&p.anchor),
                            esc(&p.title),
                            flag_class(p.flag.as_deref()),
                            esc(&p.title)
                        );
                    }
                }
            }
            LaneKind::Kcal { days } => {
                let max = days
                    .iter()
                    .filter_map(|d| d.1)
                    .fold(0.0_f64, f64::max)
                    .max(1.0);
                let bw = (xs.day_width() * 0.8).clamp(1.0, 14.0);
                let base = y0 + lh - 4.0;
                for (d, kcal, state, title) in days.iter().filter(|d| xs.contains(d.0)) {
                    let cx = xs.x(*d);
                    let rect = match (*state, kcal) {
                        ("refused_only", _) => format!(
                            r#"<rect class="bar-refused" x="{:.1}" y="{:.1}" width="{bw:.1}" height="2.5"/>"#,
                            cx - bw / 2.0,
                            base - 2.5
                        ),
                        (_, Some(k)) if *k > 0.0 => {
                            let hh = (lh - 10.0) * k / max;
                            format!(
                                r#"<rect class="{}" x="{:.1}" y="{:.1}" width="{bw:.1}" height="{hh:.1}"/>"#,
                                if *state == "partial_subtotal" {
                                    "bar-partial"
                                } else {
                                    "bar"
                                },
                                cx - bw / 2.0,
                                base - hh
                            )
                        }
                        _ => format!(
                            r#"<text class="bar-unknown" x="{cx:.1}" y="{base:.1}" text-anchor="middle">?</text>"#
                        ),
                    };
                    let _ = write!(s, r#"<g>{rect}<title>{}</title></g>"#, esc(title));
                }
            }
            LaneKind::Medication { segments, ticks } => {
                let mid = y0 + lh / 2.0;
                for seg in segments {
                    let (sx, start_known) = match seg.start {
                        Some(d) if d > end => continue,
                        Some(d) => (xs.x(d.max(start)), d >= start),
                        None => (xs.x0, false),
                    };
                    let (ex, end_known) = match (seg.end, seg.ongoing) {
                        (Some(d), _) if d < start => continue,
                        (Some(d), _) => (xs.x(d.min(end)), true),
                        (None, true) => (xs.x(end), true),
                        (None, false) => {
                            let from = seg.start.map(|d| xs.x(d.max(start))).unwrap_or(xs.x0);
                            ((from + 40.0).min(xs.x1), false)
                        }
                    };
                    let solid_from = if start_known || seg.start.is_some() {
                        sx
                    } else {
                        ex
                    };
                    let cls = if seg.start.is_some() && end_known {
                        "rx"
                    } else {
                        "rx rx-uncertain"
                    };
                    let _ = write!(
                        s,
                        r##"<a href="#{}" data-detail="{}"><rect class="{cls}" x="{:.1}" y="{:.1}" width="{:.1}" height="12" rx="3"/>{}<title>{}</title></a>"##,
                        esc(&seg.anchor),
                        esc(&seg.title),
                        sx.min(ex),
                        mid - 6.0,
                        (ex - sx).abs().max(3.0),
                        if !seg.label.is_empty() && (ex - solid_from).abs() > 60.0 {
                            format!(
                                r#"<text class="rx-lab" x="{:.1}" y="{:.1}">{}</text>"#,
                                sx.min(ex) + 4.0,
                                mid + 4.0,
                                esc(&truncate(&seg.label, ((ex - sx).abs() / 6.5) as usize))
                            )
                        } else {
                            String::new()
                        },
                        esc(&seg.title)
                    );
                }
                for tk in ticks.iter().filter(|t| xs.contains(t.date)) {
                    let xx = xs.x(tk.date);
                    let mark = if tk.missed {
                        format!(
                            r#"<text class="tick-missed" x="{xx:.1}" y="{:.1}" text-anchor="middle">✕</text>"#,
                            mid + 11.0
                        )
                    } else {
                        format!(
                            r#"<line class="tick-given" x1="{xx:.1}" y1="{:.1}" x2="{xx:.1}" y2="{:.1}"/>"#,
                            mid + 6.0,
                            mid + 11.0
                        )
                    };
                    let _ = write!(
                        s,
                        r##"<a href="#{}">{mark}<title>{}</title></a>"##,
                        esc(&tk.anchor),
                        esc(&tk.title)
                    );
                }
            }
            LaneKind::Dots { dots } => {
                let mid = y0 + lh / 2.0;
                for (d, n, anchor, title) in dots.iter().filter(|d| xs.contains(d.0)) {
                    let r = match n {
                        0 | 1 => 3.2,
                        2 => 4.5,
                        _ => 6.0,
                    };
                    let _ = write!(
                        s,
                        r##"<a class="pt" href="#{}" data-detail="{}"><circle class="hit" cx="{:.1}" cy="{mid:.1}" r="9"/><circle class="sym" cx="{:.1}" cy="{mid:.1}" r="{r}"/><title>{}</title></a>"##,
                        esc(anchor),
                        esc(title),
                        xs.x(*d),
                        xs.x(*d),
                        esc(title)
                    );
                }
            }
        }
        y0 += lh;
    }
    let _ = write!(
        s,
        r#"<line class="lane-sep" x1="0" y1="{y0:.1}" x2="{width}" y2="{y0:.1}"/></svg>"#
    );
    s
}

// ---------------------------------------------------------------------------
// Dashboard view model
// ---------------------------------------------------------------------------

pub struct Inputs<'a> {
    pub tr: Tr,
    pub today: NaiveDate,
    pub pet: &'a Pet,
    pub settings: &'a ShareSettings,
    pub share_id: i64,
    pub tx: &'a TranslationSet,
    pub entries: &'a [TimelineEntry],
    pub weights: &'a [WeightEntry],
    pub labs: &'a [LabReport],
    pub prescriptions: &'a [MedicationPrescription],
    pub adherence: &'a [MedicationAdherence],
    pub cases: &'a [CaseDetail],
    pub vitals: &'a [VitalSign],
    pub nutrition: &'a NutritionTrendReport,
    pub nutrition_capped: bool,
    pub photos: &'a [PetPhoto],
    pub view: &'a ViewState,
    pub base: &'a str,
}

#[derive(Clone, Debug, Default)]
pub struct Link {
    pub label: String,
    pub href: String,
    pub active: bool,
    pub extra: String,
}

#[derive(Debug, Default)]
pub struct Header {
    pub name: String,
    pub species: String,
    pub breed: Option<String>,
    pub age: Option<String>,
    pub latest_weight: Option<String>,
    pub latest_weight_date: Option<String>,
    pub last_updated: Option<String>,
}

#[derive(Debug, Default)]
pub struct MedLine {
    pub anchor: String,
    pub name: String,
    pub ingredient: Option<String>,
    pub dose: Option<String>,
    pub frequency: Option<String>,
    pub route: Option<String>,
    pub status: String,
    pub started: String,
    pub ended: Option<String>,
    pub last_given: String,
    pub adherence: Option<String>,
    pub stale: bool,
    pub instructions: Option<LocalText>,
    pub wording: Option<LocalText>,
    pub recorded: Option<String>,
}

#[derive(Debug, Default)]
pub struct ChangeLine {
    pub date: Option<NaiveDate>,
    pub date_label: String,
    pub text: String,
    pub anchor: String,
    pub zoom_href: Option<String>,
    /// Compact chart label, e.g. "▶ Benazepril".
    pub short: String,
}

#[derive(Debug, Default)]
pub struct KeyLab {
    pub label: String,
    pub value: String,
    pub reference: String,
    pub date: String,
    pub flag: String,
    pub flag_class: &'static str,
    pub change: Option<String>,
    pub href: String,
}

#[derive(Debug, Default)]
pub struct Concern {
    pub anchor: String,
    pub title: LocalText,
    pub concern: LocalText,
    pub status: String,
    pub last_update: Option<String>,
    pub open_questions: usize,
    pub hypotheses: usize,
}

#[derive(Debug, Default)]
pub struct CountLine {
    pub label: String,
    pub value: String,
    pub href: String,
}

#[derive(Debug, Default)]
pub struct Overview {
    pub reason: Option<LocalText>,
    pub appointment: Option<String>,
    pub questions: Vec<LocalText>,
    pub concerns: Vec<Concern>,
    pub current_meds: Vec<MedLine>,
    pub paused_meds: Vec<MedLine>,
    pub recent_changes: Vec<ChangeLine>,
    pub weight_latest: Option<String>,
    pub weight_date: Option<String>,
    pub weight_change: Option<String>,
    pub key_labs: Vec<KeyLab>,
    pub symptoms_30: Vec<CountLine>,
    pub since_date: Option<String>,
    pub since: Vec<CountLine>,
    pub missing: Vec<String>,
}

#[derive(Debug, Default)]
pub struct TableRow {
    pub anchor: String,
    pub cells: Vec<String>,
    pub flag_class: &'static str,
    pub link: Option<Link>,
    pub doc: Option<Link>,
}

#[derive(Debug, Default)]
pub struct ChartBlock {
    pub id: String,
    pub title: String,
    pub unit: String,
    pub svg: String,
    pub empty: Option<String>,
    pub latest: Option<String>,
    pub latest_date: Option<String>,
    pub change: Option<String>,
    pub count: String,
    pub headers: Vec<String>,
    pub rows: Vec<TableRow>,
    pub notes: Vec<String>,
    pub pin: Option<Link>,
}

#[derive(Debug, Default)]
pub struct MarkerGroup {
    pub label: String,
    pub markers: Vec<Link>,
}

#[derive(Debug, Default)]
pub struct Trends {
    pub ranges: Vec<Link>,
    pub custom_active: bool,
    pub from_value: String,
    pub to_value: String,
    pub window: String,
    pub weight: ChartBlock,
    pub groups: Vec<MarkerGroup>,
    pub quick: Vec<Link>,
    pub selected: Option<ChartBlock>,
    pub pinned: Vec<ChartBlock>,
    pub vitals: Vec<ChartBlock>,
    pub symptom_rows: Vec<Vec<String>>,
    pub has_labs: bool,
}

#[derive(Debug, Default)]
pub struct Sync {
    pub svg: String,
    pub changes: Vec<ChangeLine>,
    pub undated: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Meds {
    pub history: Vec<MedLine>,
    pub administrations: Vec<Vec<String>>,
    pub administrations_total: usize,
}

#[derive(Debug, Default)]
pub struct NutritionView {
    pub svg: String,
    pub has_entries: bool,
    pub coverage: String,
    pub avg_kcal: String,
    pub verified: String,
    pub estimated: String,
    pub target: Option<String>,
    pub acceptance: Vec<Vec<String>>,
    pub appetite: Vec<CountLine>,
    pub days: Vec<TableRow>,
    pub capped: bool,
}

#[derive(Debug, Default)]
pub struct UpdateItem {
    pub anchor: String,
    pub date: String,
    pub dated: bool,
    pub text: LocalText,
    pub source: String,
    pub links: Vec<Link>,
}

#[derive(Debug, Default)]
pub struct UpdateGroup {
    pub label: String,
    pub items: Vec<UpdateItem>,
}

#[derive(Debug, Default)]
pub struct HypothesisView {
    pub label: LocalText,
    pub rationale: Option<LocalText>,
    pub status: String,
    pub status_class: &'static str,
    pub by: String,
}

#[derive(Debug, Default)]
pub struct CaseView {
    pub anchor: String,
    pub title: LocalText,
    pub concern: LocalText,
    pub status: String,
    pub open: bool,
    pub groups: Vec<UpdateGroup>,
    pub hypotheses: Vec<HypothesisView>,
    pub sync_href: Option<String>,
    pub update_count: usize,
}

#[derive(Debug, Default)]
pub struct Documents {
    pub any_shared: bool,
    pub lab_originals: Vec<Link>,
    pub photos: Vec<Link>,
}

#[derive(Debug, Default)]
pub struct Dashboard {
    pub header: Header,
    pub overview: Overview,
    pub trends: Trends,
    pub sync: Sync,
    pub meds: Meds,
    pub nutrition: NutritionView,
    pub cases: Vec<CaseView>,
    pub docs: Documents,
}

fn guide_for_changes(changes: &[ChangeLine]) -> Vec<Guide> {
    changes
        .iter()
        .filter_map(|c| {
            c.date.map(|d| Guide {
                date: d,
                label: format!("{} · {}", c.date_label, c.text),
                short: c.short.clone(),
            })
        })
        .collect()
}

/// Dated prescription changes (start / stop) with their effective dates.
fn prescription_changes(i: &Inputs) -> Vec<ChangeLine> {
    let lang = i.tr.lang;
    let mut out = Vec::new();
    for rx in i.prescriptions {
        let dose = dose_text(lang, rx.dose_value, rx.dose_unit.as_deref());
        let detail = [dose, rx.frequency.clone()]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(d) = rx.started_on.as_deref().and_then(parse_day) {
            out.push(ChangeLine {
                date: Some(d),
                date_label: i18n::date(lang, d),
                text: format!("{} {} {}", t(lang, "rx_started"), rx.name, detail)
                    .trim()
                    .to_owned(),
                anchor: format!("rx-{}", rx.id),
                zoom_href: None,
                short: format!("▶ {}", rx.name),
            });
        }
        if let Some(d) = rx.ended_on.as_deref().and_then(parse_day) {
            out.push(ChangeLine {
                date: Some(d),
                date_label: i18n::date(lang, d),
                text: format!("{} {}", t(lang, "rx_stopped"), rx.name),
                anchor: format!("rx-{}", rx.id),
                zoom_href: None,
                short: format!("■ {}", rx.name),
            });
        }
    }
    out.sort_by(|a, b| b.date.cmp(&a.date).then(a.text.cmp(&b.text)));
    out
}

fn events_of(entries: &[TimelineEntry]) -> Vec<&HealthEvent> {
    entries
        .iter()
        .filter_map(|e| match e {
            TimelineEntry::Event(ev) => Some(ev),
            _ => None,
        })
        .collect()
}

fn doses_of(entries: &[TimelineEntry]) -> Vec<&MedicationAdministration> {
    entries
        .iter()
        .filter_map(|e| match e {
            TimelineEntry::Dose(d) => Some(d),
            _ => None,
        })
        .collect()
}

fn foods_of(entries: &[TimelineEntry]) -> Vec<&FoodDiaryEntry> {
    entries
        .iter()
        .filter_map(|e| match e {
            TimelineEntry::Food(f) => Some(f),
            _ => None,
        })
        .collect()
}

fn symptom_key(ev: &HealthEvent) -> Option<String> {
    if let Some(s) = &ev.symptom {
        return Some(s.symptom.clone());
    }
    (ev.event_type == "symptom").then(|| ev.concept.clone())
}

fn age_label(lang: Lang, dob: Option<&str>, today: NaiveDate) -> Option<String> {
    let dob = dob.and_then(parse_day)?;
    if dob > today {
        return None;
    }
    let months = (today.year() - dob.year()) * 12 + today.month() as i32
        - dob.month() as i32
        - i32::from(today.day() < dob.day());
    Some(if months >= 24 {
        format!("{} {}", months / 12, t(lang, "years"))
    } else {
        format!("{} {}", months.max(0), t(lang, "months"))
    })
}

/// Latest weight and the most recent weight from an earlier date, so a
/// second weigh-in on the same day is not reported as a change.
fn previous_day_weight<'a>(
    weights: &[&'a WeightEntry],
) -> Option<(&'a WeightEntry, &'a WeightEntry)> {
    let last = *weights.last()?;
    let day = last.measured_at.date_naive();
    let prev = weights
        .iter()
        .rev()
        .find(|w| w.measured_at.date_naive() < day)?;
    Some((last, *prev))
}

fn weight_label(lang: Lang, kg: f64) -> String {
    if kg < 1.0 {
        format!(
            "{} kg ({} g)",
            i18n::num(lang, kg, 3),
            i18n::num(lang, kg * 1000.0, 0)
        )
    } else {
        format!("{} kg", i18n::num(lang, kg, 2))
    }
}

pub fn build(i: &Inputs) -> Dashboard {
    let lang = i.tr.lang;
    let today = i.today;
    let view = i.view;
    let series = lab_series(lang, i.labs);
    let events = events_of(i.entries);
    let doses = doses_of(i.entries);
    let foods = foods_of(i.entries);
    let rx_changes = prescription_changes(i);

    // Weights sorted ascending by time.
    let mut weights: Vec<&WeightEntry> = i.weights.iter().collect();
    weights.sort_by_key(|w| (w.measured_at, w.id));

    // ----- header
    let mut last_updated: Option<DateTime<Utc>> = None;
    let mut bump = |d: DateTime<Utc>| {
        if d <= Utc::now() + Duration::days(1) {
            last_updated = Some(last_updated.map_or(d, |l| l.max(d)));
        }
    };
    for e in i.entries {
        bump(e.sort_key().0);
    }
    for w in &weights {
        bump(w.measured_at);
    }
    for c in i.cases {
        for u in &c.updates {
            if let Some(d) = parse_ts(&u.created_at) {
                bump(d);
            }
        }
    }
    let header = Header {
        name: i.pet.name.clone(),
        species: i.pet.species.clone(),
        breed: i.pet.breed.clone(),
        age: age_label(lang, i.pet.date_of_birth.as_deref(), today),
        latest_weight: weights.last().map(|w| weight_label(lang, w.weight_kg)),
        latest_weight_date: weights
            .last()
            .map(|w| i18n::date(lang, w.measured_at.date_naive())),
        last_updated: last_updated.map(|d| i18n::date(lang, d.date_naive())),
    };

    // ----- medications
    let mut last_dose: HashMap<String, DateTime<Utc>> = HashMap::new();
    for d in &doses {
        let key = d.name.trim().to_lowercase();
        let entry = last_dose.entry(key).or_insert(d.administered_at);
        if d.administered_at > *entry {
            *entry = d.administered_at;
        }
    }
    let mut adherence_by_rx: HashMap<i64, (usize, usize, usize, Option<NaiveDate>)> =
        HashMap::new();
    for a in i.adherence {
        let Some(day) = parse_day(&a.scheduled_for) else {
            continue;
        };
        let entry = adherence_by_rx.entry(a.prescription_id).or_default();
        if entry.3.is_none_or(|d| day > d) && a.status != "missed" {
            entry.3 = Some(day);
        }
        if (today - day).num_days() <= 30 {
            match a.status.as_str() {
                "given" | "taken" | "administered" | "completed" => entry.0 += 1,
                "missed" | "skipped" | "refused" => entry.1 += 1,
                _ => entry.2 += 1,
            }
        }
    }
    let med_line = |rx: &MedicationPrescription| -> MedLine {
        let key = rx.name.trim().to_lowercase();
        let last_admin = last_dose.get(&key).map(|d| d.date_naive());
        let adh = adherence_by_rx.get(&rx.id);
        let last_any = [last_admin, adh.and_then(|a| a.3)]
            .into_iter()
            .flatten()
            .max();
        let adherence = adh.filter(|a| a.0 + a.1 + a.2 > 0).map(|a| {
            format!(
                "{} {} · {} {} · {} {}",
                a.0,
                t(lang, "given"),
                a.1,
                t(lang, "missed"),
                a.2,
                t(lang, "other_status")
            )
        });
        let started = rx
            .started_on
            .as_deref()
            .and_then(parse_day)
            .map(|d| format!("{} {}", t(lang, "since"), i18n::date(lang, d)))
            .unwrap_or_else(|| t(lang, "start_unknown").into());
        let ended = rx
            .ended_on
            .as_deref()
            .and_then(parse_day)
            .map(|d| i18n::date(lang, d))
            .or_else(|| {
                (rx.status == "stopped" || rx.status == "completed")
                    .then(|| t(lang, "end_unknown").to_owned())
            });
        MedLine {
            anchor: format!("rx-{}", rx.id),
            name: rx.name.clone(),
            ingredient: rx.active_ingredient.clone(),
            dose: dose_text(lang, rx.dose_value, rx.dose_unit.as_deref()),
            frequency: rx.frequency.clone(),
            route: rx.route.clone(),
            status: rx_status_label(lang, &rx.status),
            started,
            ended,
            last_given: last_any
                .map(|d| i18n::date(lang, d))
                .unwrap_or_else(|| t(lang, "never_given").into()),
            adherence,
            stale: rx.status == "active" && last_any.is_none_or(|d| (today - d).num_days() > 30),
            instructions: rx
                .instructions
                .as_deref()
                .filter(|v| !v.trim().is_empty())
                .map(|v| i.tx.localize("prescription", rx.id, "instructions", v)),
            wording: rx
                .raw_input
                .as_deref()
                .filter(|v| !v.trim().is_empty())
                .map(|v| i.tx.localize("prescription", rx.id, "raw_input", v)),
            recorded: rx
                .created_at
                .as_deref()
                .and_then(parse_ts)
                .map(|d| i18n::date(lang, d.date_naive())),
        }
    };
    let current_meds: Vec<MedLine> = i
        .prescriptions
        .iter()
        .filter(|rx| rx.status == "active")
        .map(med_line)
        .collect();
    let paused_meds: Vec<MedLine> = i
        .prescriptions
        .iter()
        .filter(|rx| rx.status == "paused")
        .map(med_line)
        .collect();
    let mut history: Vec<MedLine> = i.prescriptions.iter().map(med_line).collect();
    history.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));

    // Recent changes: dated within 90 days, plus status changes recorded
    // within 90 days whose effective date is unknown (labelled as such).
    let mut recent_changes: Vec<ChangeLine> = rx_changes
        .iter()
        .filter(|c| {
            c.date
                .is_some_and(|d| (today - d).num_days() <= 90 && d <= today)
        })
        .map(|c| ChangeLine {
            date: c.date,
            date_label: c.date_label.clone(),
            text: c.text.clone(),
            anchor: c.anchor.clone(),
            zoom_href: c.date.map(|d| zoom_href(i, d)),
            short: c.short.clone(),
        })
        .collect();
    for rx in i.prescriptions {
        let undated_stop = (rx.status == "stopped" || rx.status == "completed")
            && rx.ended_on.as_deref().and_then(parse_day).is_none();
        let recorded = rx.updated_at.as_deref().and_then(parse_ts);
        // A row entered already stopped is history, not a recent change.
        let changed_after_entry = rx.updated_at.is_some() && rx.updated_at != rx.created_at;
        if undated_stop
            && changed_after_entry
            && recorded.is_some_and(|r| (today - r.date_naive()).num_days() <= 90)
        {
            recent_changes.push(ChangeLine {
                date: None,
                date_label: format!(
                    "{} ({})",
                    t(lang, "rx_recorded_change"),
                    recorded
                        .map(|r| i18n::date(lang, r.date_naive()))
                        .unwrap_or_default()
                ),
                text: format!("{} {}", t(lang, "rx_stopped"), rx.name),
                anchor: format!("rx-{}", rx.id),
                zoom_href: None,
                short: format!("■ {}", rx.name),
            });
        }
    }

    // ----- overview: concerns
    let mut concerns = Vec::new();
    for c in i
        .cases
        .iter()
        .filter(|c| c.investigation.status != "resolved")
    {
        let last = c
            .updates
            .iter()
            .filter_map(|u| u.observed_on.as_deref().and_then(parse_day))
            .max();
        concerns.push(Concern {
            anchor: format!("case-{}", c.investigation.id),
            title: i
                .tx
                .localize("case", c.investigation.id, "title", &c.investigation.title),
            concern: i.tx.localize(
                "case",
                c.investigation.id,
                "presenting_concern",
                &c.investigation.presenting_concern,
            ),
            status: t(lang, &format!("case_status_{}", c.investigation.status)).to_owned(),
            last_update: last.map(|d| i18n::date(lang, d)),
            open_questions: c.updates.iter().filter(|u| u.kind == "question").count(),
            hypotheses: c.hypotheses.len(),
        });
    }

    // ----- overview: key labs (latest report date's results + common markers)
    let latest_lab_date = series
        .iter()
        .flat_map(|s| s.dated_numeric().filter_map(|o| o.date))
        .max();
    let mut key_labs = Vec::new();
    if let Some(latest_date) = latest_lab_date {
        let mut candidates: Vec<(&LabSeries, &LabObs, Option<&LabObs>)> = series
            .iter()
            .filter_map(|s| {
                let (latest, prev) = s.latest_pair();
                latest
                    .filter(|o| o.date == Some(latest_date))
                    .map(|o| (s, o, prev))
            })
            .collect();
        candidates.sort_by_key(|(s, o, _)| {
            let flagged = flag_class(o.flag.as_deref()).is_empty();
            let quick = i18n::QUICK_MARKERS
                .iter()
                .position(|k| *k == s.key)
                .unwrap_or(99);
            (flagged, quick, s.label.clone())
        });
        for (s, o, prev) in candidates.into_iter().take(10) {
            let dec = decimals_for(&[o.value.unwrap_or(0.0)]);
            key_labs.push(KeyLab {
                label: s.label.clone(),
                value: format!(
                    "{} {}",
                    o.printed_value,
                    o.printed_unit.clone().unwrap_or_default()
                )
                .trim()
                .to_owned(),
                reference: o
                    .reference
                    .clone()
                    .unwrap_or_else(|| t(lang, "not_provided").into()),
                date: i18n::date(lang, latest_date),
                flag: o
                    .flag
                    .as_deref()
                    .map(|f| flag_label(lang, f))
                    .unwrap_or_default(),
                flag_class: flag_class(o.flag.as_deref()),
                change: prev.and_then(|p| {
                    Some(format!(
                        "{} {} {} ({})",
                        change(lang, p.value?, o.value?, dec),
                        s.unit,
                        t(lang, "since"),
                        i18n::date(lang, p.date?)
                    ))
                }),
                href: view.href(i.base, lang, &[("marker", Some(s.key.clone()))], "trends"),
            });
        }
    }

    // ----- overview: weight
    let weight_change = match previous_day_weight(&weights) {
        None => None,
        Some((last, prev)) => Some(format!(
            "{} kg {} {}",
            change(lang, prev.weight_kg, last.weight_kg, 2),
            t(lang, "since"),
            i18n::date(lang, prev.measured_at.date_naive())
        )),
    };

    // ----- overview: owner-recorded symptoms in 30 days
    let mut sym30: BTreeMap<String, (usize, NaiveDate)> = BTreeMap::new();
    for ev in &events {
        let day = ev.occurred_at.date_naive();
        if (today - day).num_days() > 29 || day > today {
            continue;
        }
        if let Some(key) = symptom_key(ev) {
            let entry = sym30.entry(key).or_insert((0, day));
            entry.0 += 1;
            entry.1 = entry.1.max(day);
        }
    }
    let mut symptoms_30: Vec<CountLine> = sym30
        .into_iter()
        .map(|(k, (n, last))| CountLine {
            label: symptom_label(lang, &k),
            value: format!(
                "{n} {} · {} {}",
                t(lang, "events"),
                t(lang, "last"),
                i18n::date(lang, last)
            ),
            href: view.href(
                i.base,
                lang,
                &[("tl", Some("symptoms".into())), ("tlp", None)],
                "record",
            ),
        })
        .collect();
    symptoms_30.sort_by(|a, b| b.value.cmp(&a.value));

    // ----- since previous consultation
    let mut since = Vec::new();
    let since_date = i.settings.previous_consultation();
    if let Some(since_day) = since_date {
        let before = weights
            .iter()
            .rev()
            .find(|w| w.measured_at.date_naive() <= since_day);
        let latest = weights.last();
        since.push(CountLine {
            label: t(lang, "weight_change").into(),
            value: match (before, latest) {
                (Some(b), Some(l)) if l.measured_at.date_naive() > since_day => format!(
                    "{} kg ({} → {})",
                    change(lang, b.weight_kg, l.weight_kg, 2),
                    i18n::date(lang, b.measured_at.date_naive()),
                    i18n::date(lang, l.measured_at.date_naive())
                ),
                _ => t(lang, "ev_missing").into(),
            },
            href: "#trends".into(),
        });
        let new_labs = i
            .labs
            .iter()
            .filter(|r| {
                r.test_date
                    .as_deref()
                    .and_then(parse_day)
                    .is_some_and(|d| d > since_day)
            })
            .count();
        since.push(CountLine {
            label: t(lang, "new_labs").into(),
            value: new_labs.to_string(),
            href: "#trends".into(),
        });
        let mut sym: BTreeMap<String, usize> = BTreeMap::new();
        for ev in events
            .iter()
            .filter(|e| e.occurred_at.date_naive() > since_day)
        {
            if let Some(k) = symptom_key(ev) {
                *sym.entry(symptom_label(lang, &k)).or_default() += 1;
            }
        }
        since.push(CountLine {
            label: t(lang, "new_symptoms").into(),
            value: if sym.is_empty() {
                t(lang, "none").into()
            } else {
                sym.iter()
                    .map(|(k, n)| format!("{k}: {n}"))
                    .collect::<Vec<_>>()
                    .join(" · ")
            },
            href: "#record".into(),
        });
        let rx_since: Vec<&ChangeLine> = rx_changes
            .iter()
            .filter(|c| c.date.is_some_and(|d| d > since_day))
            .collect();
        since.push(CountLine {
            label: t(lang, "med_changes").into(),
            value: if rx_since.is_empty() {
                t(lang, "none").into()
            } else {
                rx_since
                    .iter()
                    .map(|c| format!("{} ({})", c.text, c.date_label))
                    .collect::<Vec<_>>()
                    .join(" · ")
            },
            href: "#meds".into(),
        });
        let case_updates = i
            .cases
            .iter()
            .flat_map(|c| &c.updates)
            .filter(|u| {
                u.observed_on
                    .as_deref()
                    .and_then(parse_day)
                    .is_some_and(|d| d > since_day)
            })
            .count();
        since.push(CountLine {
            label: t(lang, "case_updates").into(),
            value: case_updates.to_string(),
            href: "#cases".into(),
        });
        let refusals = foods
            .iter()
            .filter(|f| {
                f.intake_status == "refused" && parse_day(&f.fed_on).is_some_and(|d| d > since_day)
            })
            .count();
        since.push(CountLine {
            label: t(lang, "food_refusals").into(),
            value: refusals.to_string(),
            href: "#nutrition".into(),
        });
    }

    // ----- missing information
    let mut missing = Vec::new();
    if weights
        .last()
        .is_none_or(|w| (today - w.measured_at.date_naive()).num_days() > 90)
    {
        missing.push(t(lang, "no_weight_90").to_owned());
    }
    if i.labs.is_empty() {
        missing.push(t(lang, "no_labs_recorded").to_owned());
    }
    let undated_labs = i
        .labs
        .iter()
        .filter(|r| r.test_date.as_deref().and_then(parse_day).is_none())
        .count();
    if undated_labs > 0 {
        missing.push(format!("{}: {undated_labs}", t(lang, "lab_date_missing")));
    }
    if current_meds.is_empty() {
        missing.push(t(lang, "no_current_meds").to_owned());
    }
    for rx in i
        .prescriptions
        .iter()
        .filter(|r| r.status == "active" && r.started_on.as_deref().and_then(parse_day).is_none())
    {
        missing.push(format!("{} {}", t(lang, "rx_start_missing"), rx.name));
    }
    if !foods
        .iter()
        .any(|f| parse_day(&f.fed_on).is_some_and(|d| (today - d).num_days() <= 29))
    {
        missing.push(t(lang, "no_food_30").to_owned());
    }

    let reason = i
        .settings
        .consultation_reason
        .as_deref()
        .map(|r| i.tx.localize("share", i.share_id, "consultation_reason", r));
    let questions = i.tx.localize_lines(
        "share",
        i.share_id,
        "owner_questions",
        &i.settings.owner_questions,
    );

    let overview = Overview {
        reason,
        appointment: i.settings.consultation().map(|d| i18n::date(lang, d)),
        questions,
        concerns,
        current_meds,
        paused_meds,
        recent_changes,
        weight_latest: header.latest_weight.clone(),
        weight_date: header.latest_weight_date.clone(),
        weight_change,
        key_labs,
        symptoms_30,
        since_date: since_date.map(|d| i18n::date(lang, d)),
        since,
        missing,
    };

    // ----- trends
    let guides = guide_for_changes(&rx_changes);
    let trends = build_trends(i, &series, &weights, &guides);

    // ----- synchronized timeline
    let sync = build_sync(i, &series, &weights, &events, &doses, &rx_changes);

    // ----- medications: administrations in range
    let mut admins: Vec<&MedicationAdministration> = doses
        .iter()
        .copied()
        .filter(|d| {
            let day = d.administered_at.date_naive();
            day >= view.start && day <= view.end
        })
        .collect();
    admins.sort_by(|a, b| b.administered_at.cmp(&a.administered_at));
    let administrations_total = admins.len();
    let administrations = admins
        .iter()
        .take(80)
        .map(|d| {
            vec![
                i18n::date(lang, d.administered_at.date_naive()),
                d.name.clone(),
                dose_text(lang, d.dose_value, d.dose_unit.as_deref()).unwrap_or_else(|| "—".into()),
                d.status.clone(),
                format!("#dose-{}", d.id),
            ]
        })
        .collect();

    let nutrition = build_nutrition(i, &foods, &events);
    let cases = build_cases(i);
    let docs = build_docs(i);

    Dashboard {
        header,
        overview,
        trends,
        sync,
        meds: Meds {
            history,
            administrations,
            administrations_total,
        },
        nutrition,
        cases,
        docs,
    }
}

fn zoom_href(i: &Inputs, day: NaiveDate) -> String {
    let from = day - Duration::days(30);
    let to = (day + Duration::days(30)).min(i.today);
    i.view.href(
        i.base,
        i.tr.lang,
        &[
            ("range", Some("custom".into())),
            ("from", Some(from.to_string())),
            ("to", Some(to.max(from).to_string())),
            ("tlp", None),
        ],
        "sync",
    )
}

fn obs_title(lang: Lang, s: &LabSeries, o: &LabObs) -> String {
    let mut title = format!(
        "{}: {} {} · {} {}",
        o.date
            .map(|d| i18n::date(lang, d))
            .unwrap_or_else(|| t(lang, "unknown_date").into()),
        o.printed_value,
        o.printed_unit.clone().unwrap_or_default(),
        t(lang, "reference"),
        o.reference
            .clone()
            .unwrap_or_else(|| t(lang, "not_provided").into())
    );
    if let Some(f) = &o.flag {
        let _ = write!(title, " · {} {}", t(lang, "flag"), flag_label(lang, f));
    }
    if s.recognized
        && o.printed_unit.as_deref().map(analytes::normalize_unit)
            != Some(analytes::normalize_unit(&s.unit))
        && let Some(v) = o.value
    {
        let _ = write!(title, " · ≈ {} {}", i18n::num(lang, v, 3), s.unit);
    }
    title
}

fn marker_block(i: &Inputs, s: &LabSeries, compact: bool, guides: &[Guide]) -> ChartBlock {
    let lang = i.tr.lang;
    let view = i.view;
    let in_window: Vec<&LabObs> = s
        .dated_numeric()
        .filter(|o| o.date.is_some_and(|d| d >= view.start && d <= view.end))
        .collect();
    let points: Vec<PlotPoint> = in_window
        .iter()
        .map(|o| PlotPoint {
            date: o.date.expect("dated"),
            value: o.value.expect("numeric"),
            anchor: format!("obs-{}", o.result_id),
            title: obs_title(lang, s, o),
            flag: o.flag.clone(),
            range: o.range,
        })
        .collect();
    // A shaded band only when every plotted result printed the same interval.
    let ranges: Vec<Option<(Option<f64>, Option<f64>)>> =
        in_window.iter().map(|o| o.range).collect();
    let band = match ranges.first() {
        Some(Some((Some(lo), Some(hi))))
            if ranges.iter().all(|r| {
                matches!(r, Some((Some(l), Some(h))) if (l - lo).abs() < 1e-9 && (h - hi).abs() < 1e-9)
            }) =>
        {
            Some((*lo, *hi))
        }
        _ => None,
    };
    let mut notes = Vec::new();
    if band.is_some() {
        notes.push(t(lang, "ref_band_consistent").into());
    } else if ranges.iter().any(Option::is_some) {
        notes.push(t(lang, "ref_band_varies").into());
    }
    if points
        .windows(2)
        .any(|p| (p[1].date - p[0].date).num_days() > 90)
    {
        notes.push(t(lang, "dashed_gap").into());
    }
    if has_same_day_repeats(&points) {
        notes.push(t(lang, "daily_mean_line").into());
    }
    let unplotted = s
        .obs
        .iter()
        .filter(|o| o.date.is_none() || o.value.is_none())
        .count();
    if unplotted > 0 {
        notes.push(format!(
            "{}: {unplotted}. {}",
            t(lang, "not_plotted"),
            t(lang, "not_plotted_help")
        ));
    }
    let empty = if points.is_empty() {
        Some(t(lang, "no_data_range").to_owned())
    } else if points.len() == 1 {
        Some(t(lang, "single_point").to_owned())
    } else {
        None
    };
    let svg = if points.is_empty() {
        String::new()
    } else {
        render_line_chart(&LineChart {
            lang,
            start: view.start,
            end: view.end,
            points: &points,
            band,
            guides,
            aria: &format!("{} ({}) — {}", s.label, s.unit, t(lang, "table_alt")),
            height: if compact { 170.0 } else { 250.0 },
            compact,
        })
    };
    let (latest, prev) = s.latest_pair();
    let dec = decimals_for(
        &s.dated_numeric()
            .filter_map(|o| o.value)
            .collect::<Vec<_>>(),
    );
    let rows = s
        .obs
        .iter()
        .rev()
        .map(|o| TableRow {
            anchor: format!("obs-{}", o.result_id),
            cells: vec![
                o.date
                    .map(|d| i18n::date(lang, d))
                    .unwrap_or_else(|| t(lang, "unknown_date").into()),
                o.printed_name.clone(),
                format!(
                    "{} {}",
                    o.printed_value,
                    o.printed_unit.clone().unwrap_or_default()
                )
                .trim()
                .to_owned(),
                o.value
                    .filter(|_| s.recognized && o.date.is_some())
                    .map(|v| format!("{} {}", i18n::num(lang, v, 3), s.unit))
                    .unwrap_or_else(|| "—".into()),
                o.reference
                    .clone()
                    .unwrap_or_else(|| t(lang, "not_provided").into()),
                o.flag
                    .as_deref()
                    .map(|f| flag_label(lang, f))
                    .unwrap_or_else(|| t(lang, "not_marked").into()),
            ],
            flag_class: flag_class(o.flag.as_deref()),
            link: Some(Link {
                label: t(lang, "report").into(),
                href: format!("#lab-{}", o.report_id),
                ..Default::default()
            }),
            doc: (i.settings.share_lab_originals && o.has_original).then(|| Link {
                label: t(lang, "original_file").into(),
                href: format!("{}/labs/{}/original", i.base, o.report_id),
                ..Default::default()
            }),
        })
        .collect();
    let pinned = i.view.pins.iter().any(|p| p == &s.key);
    let pin = if pinned {
        let rest: Vec<String> = i
            .view
            .pins
            .iter()
            .filter(|p| *p != &s.key)
            .cloned()
            .collect();
        Some(Link {
            label: t(lang, "unpin").into(),
            href: i.view.href(
                i.base,
                lang,
                &[("pin", (!rest.is_empty()).then(|| rest.join(",")))],
                "compare",
            ),
            active: true,
            ..Default::default()
        })
    } else if i.view.pins.len() < MAX_PINS {
        let mut more = i.view.pins.clone();
        more.push(s.key.clone());
        Some(Link {
            label: t(lang, "pin").into(),
            href: i
                .view
                .href(i.base, lang, &[("pin", Some(more.join(",")))], "compare"),
            ..Default::default()
        })
    } else {
        None
    };
    ChartBlock {
        id: format!("m-{}", slug(&s.key)),
        title: s.label.clone(),
        unit: s.unit.clone(),
        svg,
        empty,
        latest: latest.map(|o| {
            format!(
                "{} {}",
                o.printed_value,
                o.printed_unit.clone().unwrap_or_default()
            )
            .trim()
            .to_owned()
        }),
        latest_date: latest.and_then(|o| o.date).map(|d| i18n::date(lang, d)),
        change: match (prev, latest) {
            (Some(p), Some(l)) => Some(format!(
                "{} {}",
                change(lang, p.value.unwrap_or(0.0), l.value.unwrap_or(0.0), dec),
                s.unit
            )),
            _ => None,
        },
        count: format!(
            "{} {} · {} {}",
            s.obs.len(),
            t(lang, "samples"),
            points.len(),
            t(lang, "plotted")
        ),
        headers: [
            "test_date",
            "reported_name",
            "reported_result",
            "converted",
            "reference",
            "flag",
        ]
        .iter()
        .map(|k| t(lang, k).to_owned())
        .collect(),
        rows,
        notes,
        pin,
    }
}

pub fn slug(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect()
}

fn build_trends(
    i: &Inputs,
    series: &[LabSeries],
    weights: &[&WeightEntry],
    guides: &[Guide],
) -> Trends {
    let lang = i.tr.lang;
    let view = i.view;
    let ranges = RANGES
        .iter()
        .map(|(k, label)| Link {
            label: t(lang, label).into(),
            href: view.href(
                i.base,
                lang,
                &[("range", Some((*k).into())), ("tlp", None)],
                "trends",
            ),
            active: view.range == *k,
            ..Default::default()
        })
        .collect();
    // Weight chart.
    let points: Vec<PlotPoint> = weights
        .iter()
        .map(|w| PlotPoint {
            date: w.measured_at.date_naive(),
            value: w.weight_kg,
            anchor: format!("weight-{}", w.id),
            title: format!(
                "{}: {}",
                i18n::date(lang, w.measured_at.date_naive()),
                weight_label(lang, w.weight_kg)
            ),
            flag: None,
            range: None,
        })
        .collect();
    let in_window = points
        .iter()
        .filter(|p| p.date >= view.start && p.date <= view.end)
        .count();
    let wlast = weights.last();
    let wprev = previous_day_weight(weights).map(|(_, p)| p);
    let weight = ChartBlock {
        id: "weight-chart".into(),
        title: t(lang, "weight").into(),
        unit: "kg".into(),
        svg: if in_window == 0 {
            String::new()
        } else {
            render_line_chart(&LineChart {
                lang,
                start: view.start,
                end: view.end,
                points: &points,
                band: None,
                guides,
                aria: t(lang, "weight_kg"),
                height: 220.0,
                compact: false,
            })
        },
        empty: match in_window {
            0 => Some(t(lang, "no_data_range").into()),
            1 => Some(t(lang, "single_point").into()),
            _ => None,
        },
        latest: wlast.map(|w| weight_label(lang, w.weight_kg)),
        latest_date: wlast.map(|w| i18n::date(lang, w.measured_at.date_naive())),
        change: wprev
            .zip(wlast)
            .map(|(p, l)| format!("{} kg", change(lang, p.weight_kg, l.weight_kg, 2))),
        count: format!(
            "{} {} · {in_window} {}",
            weights.len(),
            t(lang, "samples"),
            t(lang, "plotted")
        ),
        headers: vec![
            t(lang, "date").into(),
            t(lang, "weight_kg").into(),
            t(lang, "note").into(),
        ],
        rows: weights
            .iter()
            .rev()
            .map(|w| TableRow {
                anchor: format!("weight-{}", w.id),
                cells: vec![
                    i18n::date(lang, w.measured_at.date_naive()),
                    i18n::num(lang, w.weight_kg, 3),
                    w.note
                        .as_deref()
                        .map(|n| i.tx.localize("weight", w.id, "note", n).text)
                        .unwrap_or_default(),
                ],
                ..Default::default()
            })
            .collect(),
        notes: {
            let mut notes: Vec<String> = Vec::new();
            if points
                .windows(2)
                .any(|p| (p[1].date - p[0].date).num_days() > 90)
            {
                notes.push(t(lang, "dashed_gap").into());
            }
            if has_same_day_repeats(&points) {
                notes.push(t(lang, "daily_mean_line").into());
            }
            notes
        },
        pin: None,
    };

    // Marker selector.
    let selected_key = view
        .marker
        .clone()
        .filter(|k| series.iter().any(|s| &s.key == k))
        .or_else(|| {
            i18n::QUICK_MARKERS
                .iter()
                .find(|k| {
                    series
                        .iter()
                        .any(|s| s.key == **k && s.dated_numeric().next().is_some())
                })
                .map(|k| (*k).to_owned())
        })
        .or_else(|| {
            series
                .iter()
                .find(|s| s.dated_numeric().next().is_some())
                .map(|s| s.key.clone())
        });
    let mut groups = Vec::new();
    for cat in MarkerCategory::ALL {
        let markers: Vec<Link> = series
            .iter()
            .filter(|s| s.category == cat)
            .map(|s| Link {
                label: s.label.clone(),
                href: view.href(i.base, lang, &[("marker", Some(s.key.clone()))], "trends"),
                active: selected_key.as_deref() == Some(s.key.as_str()),
                extra: format!(
                    "{} {} {} {}",
                    s.label.to_lowercase(),
                    s.aliases.iter().cloned().collect::<Vec<_>>().join(" "),
                    s.key.replace('_', " "),
                    s.unit.to_lowercase()
                ),
            })
            .collect();
        if !markers.is_empty() {
            groups.push(MarkerGroup {
                label: t(lang, cat.key()).into(),
                markers,
            });
        }
    }
    let quick = i18n::QUICK_MARKERS
        .iter()
        .filter_map(|k| series.iter().find(|s| s.key == *k))
        .map(|s| Link {
            label: s.label.clone(),
            href: view.href(i.base, lang, &[("marker", Some(s.key.clone()))], "trends"),
            active: selected_key.as_deref() == Some(s.key.as_str()),
            extra: s.obs.len().to_string(),
        })
        .collect();
    let selected = selected_key
        .as_deref()
        .and_then(|k| series.iter().find(|s| s.key == k))
        .map(|s| marker_block(i, s, false, guides));
    let pinned = view
        .pins
        .iter()
        .filter_map(|k| series.iter().find(|s| &s.key == k))
        .map(|s| marker_block(i, s, true, guides))
        .collect();

    // Vital signs.
    let mut vitals = Vec::new();
    for kind in ["blood_pressure", "resting_respiratory_rate", "heart_rate"] {
        let items: Vec<&VitalSign> = i.vitals.iter().filter(|v| v.kind == kind).collect();
        if items.is_empty() {
            continue;
        }
        let pts: Vec<PlotPoint> = items
            .iter()
            .filter_map(|v| {
                Some(PlotPoint {
                    date: v.date()?,
                    value: v.value,
                    anchor: format!("vital-{}", v.id),
                    title: format!(
                        "{}: {} · {}",
                        i18n::date(lang, v.date()?),
                        v.value_label(&i.tr),
                        t(lang, v.source_key())
                    ),
                    flag: None,
                    range: None,
                })
            })
            .collect();
        let n = pts
            .iter()
            .filter(|p| p.date >= view.start && p.date <= view.end)
            .count();
        let key = items[0].kind_key();
        vitals.push(ChartBlock {
            id: format!("vital-{kind}"),
            title: t(lang, key).into(),
            unit: items[0].unit.clone(),
            svg: if n == 0 {
                String::new()
            } else {
                render_line_chart(&LineChart {
                    lang,
                    start: view.start,
                    end: view.end,
                    points: &pts,
                    band: None,
                    guides,
                    aria: t(lang, key),
                    height: 190.0,
                    compact: true,
                })
            },
            empty: match n {
                0 => Some(t(lang, "no_data_range").into()),
                1 => Some(t(lang, "single_point").into()),
                _ => None,
            },
            latest: items.last().map(|v| v.value_label(&i.tr)),
            latest_date: items
                .last()
                .and_then(|v| v.date())
                .map(|d| i18n::date(lang, d)),
            change: None,
            count: format!("{} {}", items.len(), t(lang, "samples")),
            headers: vec![
                t(lang, "date").into(),
                t(lang, "measured").into(),
                t(lang, "context").into(),
                t(lang, "source").into(),
            ],
            rows: items
                .iter()
                .rev()
                .map(|v| TableRow {
                    anchor: format!("vital-{}", v.id),
                    cells: vec![
                        v.date()
                            .map(|d| i18n::date(lang, d))
                            .unwrap_or_else(|| v.measured_on.clone()),
                        v.value_label(&i.tr),
                        v.context
                            .as_deref()
                            .map(|c| i.tx.localize("vital", v.id, "context", c).text)
                            .unwrap_or_default(),
                        t(lang, v.source_key()).into(),
                    ],
                    ..Default::default()
                })
                .collect(),
            notes: Vec::new(),
            pin: None,
        });
    }

    // Symptom frequency in range (recorded events).
    let mut sym: BTreeMap<String, (usize, i64, NaiveDate, NaiveDate)> = BTreeMap::new();
    for ev in events_of(i.entries) {
        let day = ev.occurred_at.date_naive();
        if day < view.start || day > view.end {
            continue;
        }
        if let Some(k) = symptom_key(ev) {
            let e = sym.entry(k).or_insert((0, 0, day, day));
            e.0 += 1;
            e.1 += ev
                .symptom
                .as_ref()
                .and_then(|s| s.occurrence_count)
                .unwrap_or(1);
            e.2 = e.2.min(day);
            e.3 = e.3.max(day);
        }
    }
    let mut symptom_rows: Vec<(usize, Vec<String>)> = sym
        .into_iter()
        .map(|(k, (n, occ, first, last))| {
            (
                n,
                vec![
                    symptom_label(lang, &k),
                    n.to_string(),
                    occ.to_string(),
                    i18n::date(lang, first),
                    i18n::date(lang, last),
                ],
            )
        })
        .collect();
    symptom_rows.sort_by(|a, b| b.0.cmp(&a.0));

    Trends {
        ranges,
        custom_active: view.range == "custom",
        from_value: view.start.to_string(),
        to_value: view.end.to_string(),
        window: format!(
            "{} – {}",
            i18n::date(lang, view.start),
            i18n::date(lang, view.end)
        ),
        weight,
        has_labs: !series.is_empty(),
        groups,
        quick,
        selected,
        pinned,
        vitals,
        symptom_rows: symptom_rows.into_iter().map(|(_, r)| r).collect(),
    }
}

fn build_sync(
    i: &Inputs,
    series: &[LabSeries],
    weights: &[&WeightEntry],
    events: &[&HealthEvent],
    doses: &[&MedicationAdministration],
    rx_changes: &[ChangeLine],
) -> Sync {
    let lang = i.tr.lang;
    let view = i.view;
    let mut lanes = Vec::new();
    lanes.push(Lane {
        label: format!("{} (kg)", t(lang, "weight")),
        kind: LaneKind::Measure {
            points: weights
                .iter()
                .map(|w| PlotPoint {
                    date: w.measured_at.date_naive(),
                    value: w.weight_kg,
                    anchor: format!("weight-{}", w.id),
                    title: format!(
                        "{}: {}",
                        i18n::date(lang, w.measured_at.date_naive()),
                        weight_label(lang, w.weight_kg)
                    ),
                    flag: None,
                    range: None,
                })
                .collect(),
        },
    });
    // Lab lanes: selected + pinned, else the first two common markers present.
    let mut keys: Vec<String> = Vec::new();
    if let Some(m) = &view.marker {
        keys.push(m.clone());
    }
    for p in &view.pins {
        if !keys.contains(p) {
            keys.push(p.clone());
        }
    }
    if keys.is_empty() {
        keys = i18n::QUICK_MARKERS
            .iter()
            .filter(|k| {
                series
                    .iter()
                    .any(|s| s.key == **k && s.dated_numeric().next().is_some())
            })
            .take(2)
            .map(|k| (*k).to_owned())
            .collect();
    }
    for key in keys.iter().take(MAX_PINS) {
        if let Some(s) = series.iter().find(|s| &s.key == key) {
            lanes.push(Lane {
                label: format!("{} ({})", s.label, s.unit),
                kind: LaneKind::Measure {
                    points: s
                        .dated_numeric()
                        .map(|o| PlotPoint {
                            date: o.date.expect("dated"),
                            value: o.value.expect("numeric"),
                            anchor: format!("obs-{}", o.result_id),
                            title: obs_title(lang, s, o),
                            flag: o.flag.clone(),
                            range: None,
                        })
                        .collect(),
                },
            });
        }
    }
    for kind in ["blood_pressure", "resting_respiratory_rate"] {
        let pts: Vec<PlotPoint> = i
            .vitals
            .iter()
            .filter(|v| v.kind == kind)
            .filter_map(|v| {
                Some(PlotPoint {
                    date: v.date()?,
                    value: v.value,
                    anchor: format!("vital-{}", v.id),
                    title: format!("{}: {}", i18n::date(lang, v.date()?), v.value_label(&i.tr)),
                    flag: None,
                    range: None,
                })
            })
            .collect();
        if !pts.is_empty() {
            let key = if kind == "blood_pressure" { "bp" } else { "rr" };
            lanes.push(Lane {
                label: t(lang, key).into(),
                kind: LaneKind::Measure { points: pts },
            });
        }
    }
    lanes.push(Lane {
        label: t(lang, "lane_kcal").into(),
        kind: LaneKind::Kcal {
            days: kcal_days(i)
                .into_iter()
                .map(|d| (d.date, d.kcal, d.state, d.title))
                .collect(),
        },
    });
    // Medication lanes grouped by name.
    let mut by_name: BTreeMap<String, (String, Vec<Segment>, Vec<Tick>)> = BTreeMap::new();
    let mut undated = Vec::new();
    for rx in i.prescriptions {
        let start = rx.started_on.as_deref().and_then(parse_day);
        let end = rx.ended_on.as_deref().and_then(parse_day);
        let ongoing = rx.status == "active" || rx.status == "paused";
        let label = [
            dose_text(lang, rx.dose_value, rx.dose_unit.as_deref()),
            rx.frequency.clone(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
        if start.is_none() && end.is_none() && !ongoing {
            undated.push(format!(
                "{} — {} ({}, {})",
                rx.name,
                label,
                t(lang, "start_unknown"),
                t(lang, "end_unknown")
            ));
            continue;
        }
        let title = format!(
            "{} {} · {} · {} – {}",
            rx.name,
            label,
            rx_status_label(lang, &rx.status),
            start
                .map(|d| i18n::date(lang, d))
                .unwrap_or_else(|| t(lang, "start_unknown").into()),
            end.map(|d| i18n::date(lang, d)).unwrap_or_else(|| {
                if ongoing {
                    t(lang, "ongoing").into()
                } else {
                    t(lang, "end_unknown").into()
                }
            })
        );
        let entry = by_name
            .entry(rx.name.trim().to_lowercase())
            .or_insert_with(|| (rx.name.clone(), Vec::new(), Vec::new()));
        entry.1.push(Segment {
            start,
            end,
            ongoing: ongoing && end.is_none(),
            label,
            anchor: format!("rx-{}", rx.id),
            title,
        });
    }
    for d in doses {
        let entry = by_name
            .entry(d.name.trim().to_lowercase())
            .or_insert_with(|| (d.name.clone(), Vec::new(), Vec::new()));
        entry.2.push(Tick {
            date: d.administered_at.date_naive(),
            missed: d.status == "missed" || d.status == "skipped",
            anchor: format!("dose-{}", d.id),
            title: format!(
                "{}: {} {} ({})",
                i18n::date(lang, d.administered_at.date_naive()),
                d.name,
                dose_text(lang, d.dose_value, d.dose_unit.as_deref()).unwrap_or_default(),
                d.status
            ),
        });
    }
    for a in i.adherence {
        let Some(day) = parse_day(&a.scheduled_for) else {
            continue;
        };
        let entry = by_name
            .entry(a.prescription_name.trim().to_lowercase())
            .or_insert_with(|| (a.prescription_name.clone(), Vec::new(), Vec::new()));
        entry.2.push(Tick {
            date: day,
            missed: matches!(a.status.as_str(), "missed" | "skipped" | "refused"),
            anchor: format!("rx-{}", a.prescription_id),
            title: format!(
                "{}: {} — {}",
                i18n::date(lang, day),
                a.prescription_name,
                a.status
            ),
        });
    }
    for (_, (name, segments, ticks)) in by_name {
        lanes.push(Lane {
            label: name,
            kind: LaneKind::Medication { segments, ticks },
        });
    }
    // Symptom lanes: most frequent in range first.
    let mut sym: BTreeMap<String, BTreeMap<NaiveDate, (usize, String)>> = BTreeMap::new();
    for ev in events {
        if let Some(k) = symptom_key(ev) {
            let day = ev.occurred_at.date_naive();
            let e = sym
                .entry(k)
                .or_default()
                .entry(day)
                .or_insert((0, format!("event-{}", ev.id)));
            e.0 += 1;
        }
    }
    let mut sym: Vec<(String, BTreeMap<NaiveDate, (usize, String)>)> = sym.into_iter().collect();
    sym.sort_by_key(|(_, days)| {
        std::cmp::Reverse(
            days.iter()
                .filter(|(d, _)| **d >= view.start && **d <= view.end)
                .map(|(_, v)| v.0)
                .sum::<usize>(),
        )
    });
    for (key, days) in sym.into_iter().take(6) {
        let label = symptom_label(lang, &key);
        lanes.push(Lane {
            label: label.clone(),
            kind: LaneKind::Dots {
                dots: days
                    .into_iter()
                    .map(|(d, (n, anchor))| {
                        (
                            d,
                            n,
                            anchor,
                            format!("{}: {label} × {n}", i18n::date(lang, d)),
                        )
                    })
                    .collect(),
            },
        });
    }
    // Investigation notes with a stated observation date.
    let mut case_dots = Vec::new();
    for c in i.cases {
        for u in &c.updates {
            match u.observed_on.as_deref().and_then(parse_day) {
                Some(d) => case_dots.push((
                    d,
                    1,
                    format!("case-{}-update-{}", c.investigation.id, u.id),
                    format!(
                        "{}: {} — {}",
                        i18n::date(lang, d),
                        c.investigation.title,
                        t(lang, &format!("kind_{}", u.kind))
                    ),
                )),
                None => undated.push(format!(
                    "{} — {} ({})",
                    c.investigation.title,
                    t(lang, &format!("kind_{}", u.kind)),
                    t(lang, "unknown_date")
                )),
            }
        }
    }
    if !case_dots.is_empty() {
        lanes.push(Lane {
            label: t(lang, "lane_cases").into(),
            kind: LaneKind::Dots { dots: case_dots },
        });
    }
    let in_range: Vec<&ChangeLine> = rx_changes
        .iter()
        .filter(|c| c.date.is_some_and(|d| d >= view.start && d <= view.end))
        .collect();
    let mut guides: Vec<Guide> = in_range
        .iter()
        .map(|c| Guide {
            date: c.date.expect("dated"),
            label: format!("{} · {}", c.date_label, c.text),
            short: c.short.clone(),
        })
        .collect();
    guides.sort_by_key(|g| g.date);
    let changes = guides
        .iter()
        .map(|g| {
            let c = in_range
                .iter()
                .find(|c| c.date == Some(g.date) && g.label.ends_with(&c.text))
                .expect("guide from change");
            ChangeLine {
                date: c.date,
                date_label: c.date_label.clone(),
                text: c.text.clone(),
                anchor: c.anchor.clone(),
                zoom_href: Some(zoom_href(i, g.date)),
                short: c.short.clone(),
            }
        })
        .collect();
    Sync {
        svg: render_sync(lang, view.start, view.end, &lanes, &guides, t(lang, "sync")),
        changes,
        undated,
    }
}

fn kcal_days(i: &Inputs) -> Vec<BarDay> {
    let lang = i.tr.lang;
    i.nutrition
        .daily
        .iter()
        .filter_map(|d: &DailyNutritionSummary| {
            let date = parse_day(&d.date)?;
            (d.kcal_completeness != "no_entries").then(|| BarDay {
                date,
                kcal: d.recorded_kcal,
                state: match d.kcal_completeness.as_str() {
                    "complete_for_logged_entries" => "complete",
                    "partial_subtotal" => "partial_subtotal",
                    "refused_only" => "refused_only",
                    _ => "unknown",
                },
                anchor: format!("kcal-{}", d.date),
                title: format!(
                    "{}: {} · {}",
                    i18n::date(lang, date),
                    d.kcal_display(),
                    d.coverage_note
                ),
            })
        })
        .collect()
}

fn build_nutrition(
    i: &Inputs,
    foods: &[&FoodDiaryEntry],
    events: &[&HealthEvent],
) -> NutritionView {
    let lang = i.tr.lang;
    let view = i.view;
    let n = i.nutrition;
    let w = &n.selected_window;
    let days = kcal_days(i);
    let target = n.active_target.as_ref().map(|tg| {
        format!(
            "{}{} ({})",
            tg.kcal_range_label()
                .map(|l| format!("{l} · "))
                .unwrap_or_default(),
            tg.source_note,
            if tg.source == "owner_relayed_vet" {
                t(lang, "ev_relayed")
            } else {
                t(lang, "ev_owner")
            }
        )
    });
    let svg = if days.is_empty() {
        String::new()
    } else {
        let start = parse_day(&n.since).unwrap_or(view.start);
        let end = parse_day(&n.until).unwrap_or(view.end);
        render_kcal_chart(
            lang,
            start,
            end,
            &days,
            n.active_target
                .as_ref()
                .map(|tg| (tg.daily_kcal_min, tg.daily_kcal_max)),
            t(lang, "daily_kcal_table"),
        )
    };
    let (verified, estimated) = n.daily.iter().fold((0.0, 0.0), |acc, d| {
        (acc.0 + d.verified_kcal, acc.1 + d.estimated_kcal)
    });
    let mut appetite: BTreeMap<String, usize> = BTreeMap::new();
    for f in foods
        .iter()
        .filter(|f| parse_day(&f.fed_on).is_some_and(|d| d >= view.start && d <= view.end))
    {
        if let Some(a) = f.appetite.as_deref().filter(|a| !a.trim().is_empty()) {
            *appetite.entry(appetite_label(lang, a)).or_default() += 1;
        }
    }
    for ev in events.iter().filter(|e| {
        let d = e.occurred_at.date_naive();
        d >= view.start && d <= view.end
    }) {
        if let Some(a) = ev
            .symptom
            .as_ref()
            .and_then(|s| s.appetite_status.as_deref())
            .filter(|a| !a.trim().is_empty())
        {
            *appetite.entry(appetite_label(lang, a)).or_default() += 1;
        }
    }
    NutritionView {
        svg,
        has_entries: w.total_entries > 0,
        coverage: format!(
            "{} / {} {} · {} {} · {} {} · {} {}",
            w.days_with_entries,
            w.window_days,
            t(lang, "days"),
            w.days_with_complete_kcal,
            t(lang, "days_complete"),
            w.days_with_partial_kcal,
            t(lang, "days_partial"),
            w.days_with_no_entries,
            t(lang, "days_unlogged")
        ),
        avg_kcal: w
            .avg_kcal_per_computable_day
            .map(|v| format!("{} kcal", i18n::num(lang, v, 0)))
            .unwrap_or_else(|| "—".into()),
        verified: format!("{} kcal", i18n::num(lang, verified, 0)),
        estimated: format!("{} kcal", i18n::num(lang, estimated, 0)),
        target,
        acceptance: n
            .food_acceptance
            .iter()
            .map(|a| {
                vec![
                    a.food_name.clone(),
                    a.times_offered.to_string(),
                    a.consumed_all.to_string(),
                    a.consumed_partial.to_string(),
                    a.refused.to_string(),
                    a.consumed_unknown_amount.to_string(),
                    a.acceptance_rate_pct
                        .map(|p| format!("{}%", i18n::num(lang, p, 0)))
                        .unwrap_or_else(|| "—".into()),
                ]
            })
            .collect(),
        appetite: appetite
            .into_iter()
            .map(|(label, n)| CountLine {
                label,
                value: n.to_string(),
                href: String::new(),
            })
            .collect(),
        days: n
            .daily
            .iter()
            .rev()
            .filter(|d| d.kcal_completeness != "no_entries")
            .map(|d| TableRow {
                anchor: format!("kcal-{}", d.date),
                cells: vec![
                    parse_day(&d.date)
                        .map(|x| i18n::date(lang, x))
                        .unwrap_or_else(|| d.date.clone()),
                    d.kcal_display(),
                    d.kcal_split_label(),
                    d.coverage_note.clone(),
                ],
                ..Default::default()
            })
            .collect(),
        capped: i.nutrition_capped,
    }
}

fn build_cases(i: &Inputs) -> Vec<CaseView> {
    let lang = i.tr.lang;
    let mut out = Vec::new();
    for c in i.cases {
        let mut groups: Vec<UpdateGroup> = Vec::new();
        let mut dated_days = Vec::new();
        for kind in [
            "observation",
            "treatment",
            "response",
            "test",
            "vet_finding",
            "question",
        ] {
            let mut items: Vec<UpdateItem> = c
                .updates
                .iter()
                .filter(|u| u.kind == kind)
                .map(|u| {
                    let day = u.observed_on.as_deref().and_then(parse_day);
                    if let Some(d) = day {
                        dated_days.push(d);
                    }
                    let mut links = Vec::new();
                    if let Some(e) = u.linked_event_id {
                        links.push(Link {
                            label: t(lang, "linked_record").into(),
                            href: format!("#event-{e}"),
                            ..Default::default()
                        });
                    }
                    if let Some(f) = u.linked_food_entry_id {
                        links.push(Link {
                            label: t(lang, "food_entry").into(),
                            href: format!("#food-{f}"),
                            ..Default::default()
                        });
                    }
                    if let Some(d) = day {
                        links.push(Link {
                            label: t(lang, "zoom_around").into(),
                            href: zoom_href(i, d),
                            ..Default::default()
                        });
                    }
                    UpdateItem {
                        anchor: format!("case-{}-update-{}", c.investigation.id, u.id),
                        date: day
                            .map(|d| i18n::date(lang, d))
                            .unwrap_or_else(|| t(lang, "undated").into()),
                        dated: day.is_some(),
                        text: i.tx.localize(
                            "case_update",
                            u.id,
                            "original_wording",
                            &u.original_wording,
                        ),
                        source: if u.source == "owner_relayed_vet" {
                            t(lang, "prov_relayed").into()
                        } else {
                            t(lang, "prov_owner").into()
                        },
                        links,
                    }
                })
                .collect();
            // Dated first by observed date, undated after in recording order.
            items.sort_by(|a, b| b.dated.cmp(&a.dated));
            if !items.is_empty() {
                groups.push(UpdateGroup {
                    label: t(lang, &format!("kind_{kind}")).into(),
                    items,
                });
            }
        }
        let sync_href = match (dated_days.iter().min(), dated_days.iter().max()) {
            (Some(a), Some(b)) => Some(i.view.href(
                i.base,
                lang,
                &[
                    ("range", Some("custom".into())),
                    ("from", Some((*a - Duration::days(30)).to_string())),
                    (
                        "to",
                        Some((*b + Duration::days(30)).min(i.today).to_string()),
                    ),
                ],
                "sync",
            )),
            _ => None,
        };
        out.push(CaseView {
            anchor: format!("case-{}", c.investigation.id),
            title: i
                .tx
                .localize("case", c.investigation.id, "title", &c.investigation.title),
            concern: i.tx.localize(
                "case",
                c.investigation.id,
                "presenting_concern",
                &c.investigation.presenting_concern,
            ),
            status: t(lang, &format!("case_status_{}", c.investigation.status)).into(),
            open: c.investigation.status != "resolved",
            update_count: c.updates.len(),
            groups,
            hypotheses: c
                .hypotheses
                .iter()
                .map(|h| HypothesisView {
                    label: i.tx.localize("hypothesis", h.id, "label", &h.label),
                    rationale: h
                        .rationale
                        .as_deref()
                        .filter(|r| !r.trim().is_empty())
                        .map(|r| i.tx.localize("hypothesis", h.id, "rationale", r)),
                    status: t(lang, &format!("hyp_{}", h.status)).into(),
                    status_class: match h.status.as_str() {
                        "vet_supported" => "chip-ok",
                        "ruled_out" | "less_likely" => "chip-muted",
                        _ => "chip-warn",
                    },
                    by: if h.reported_by == "owner_relayed_vet" {
                        t(lang, "relayed_vet").into()
                    } else {
                        t(lang, "owner_question").into()
                    },
                })
                .collect(),
            sync_href,
        });
    }
    out
}

fn build_docs(i: &Inputs) -> Documents {
    let lang = i.tr.lang;
    let mut docs = Documents {
        any_shared: i.settings.share_lab_originals || i.settings.share_photos,
        ..Default::default()
    };
    if i.settings.share_lab_originals {
        let mut labs: Vec<&LabReport> = i.labs.iter().filter(|r| r.has_original).collect();
        labs.sort_by_key(|r| std::cmp::Reverse(r.test_date.clone()));
        docs.lab_originals = labs
            .into_iter()
            .map(|r| Link {
                label: format!(
                    "{} · {} {}",
                    r.test_date
                        .as_deref()
                        .and_then(parse_day)
                        .map(|d| i18n::date(lang, d))
                        .unwrap_or_else(|| t(lang, "unknown_date").into()),
                    r.results.len(),
                    t(lang, "markers_n")
                ),
                href: format!("{}/labs/{}/original", i.base, r.id),
                extra: format!("#lab-{}", r.id),
                ..Default::default()
            })
            .collect();
    }
    if i.settings.share_photos {
        docs.photos = i
            .photos
            .iter()
            .rev()
            .map(|p| Link {
                label: i18n::date(lang, p.captured_at.date_naive()),
                href: format!("{}/photos/{}", i.base, p.id),
                ..Default::default()
            })
            .collect();
    }
    docs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::LabResult;

    fn report(
        id: i64,
        date: Option<&str>,
        name: &str,
        value: Option<f64>,
        unit: &str,
        range: &str,
    ) -> LabReport {
        LabReport {
            id,
            pet_id: 1,
            pet_name: "Synthetic".into(),
            source_filename: "synthetic.pdf".into(),
            raw_text: String::new(),
            test_date: date.map(str::to_owned),
            imported_at: Utc::now(),
            parse_status: "confirmed".into(),
            has_original: false,
            results: vec![LabResult {
                id: id * 10,
                test_name: name.into(),
                value_text: value
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "<0.5".into()),
                value_numeric: value,
                unit: Some(unit.into()),
                reference_range: (!range.is_empty()).then(|| range.into()),
                flag: None,
                parse_status: None,
            }],
        }
    }

    #[test]
    fn known_units_convert_and_keep_printed_values() {
        let s = lab_series(
            Lang::En,
            &[
                report(1, Some("2026-01-02"), "CREA", Some(1.8), "mg/dL", "0.8-2.4"),
                report(
                    2,
                    Some("2026-02-02"),
                    "Creatinina",
                    Some(159.2),
                    "µmol/L",
                    "71–212",
                ),
            ],
        );
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].unit, "µmol/L");
        assert_eq!(s[0].obs[0].value, Some(159.2));
        assert_eq!(s[0].obs[0].printed_value, "1.8");
        assert_eq!(s[0].obs[0].printed_unit.as_deref(), Some("mg/dL"));
        // Reference interval converted into the comparable unit, per result.
        let (lo, hi) = s[0].obs[0].range.unwrap();
        assert!((lo.unwrap() - 70.74).abs() < 0.01 && (hi.unwrap() - 212.2).abs() < 0.1);
        assert_eq!(s[0].category, MarkerCategory::Kidney);
        let es = lab_series(
            Lang::Es,
            &[report(
                1,
                Some("2026-01-02"),
                "CREA",
                Some(1.8),
                "mg/dL",
                "",
            )],
        );
        assert_eq!(es[0].label, "Creatinina");
    }

    #[test]
    fn incompatible_units_and_unknown_analytes_stay_separate() {
        let s = lab_series(
            Lang::En,
            &[
                report(1, Some("2026-01-02"), "CREA", Some(2.0), "mg/dL", ""),
                report(2, Some("2026-01-03"), "CREA", Some(0.13), "mmol/L", ""),
                report(
                    3,
                    Some("2026-01-03"),
                    "Fructosamine",
                    Some(300.0),
                    "umol/L",
                    "",
                ),
            ],
        );
        assert_eq!(s.len(), 3);
    }

    #[test]
    fn undated_and_censored_results_are_listed_not_plotted() {
        let s = lab_series(
            Lang::En,
            &[
                report(1, None, "SDMA", Some(18.0), "µg/dL", ""),
                report(2, Some("2026-01-04"), "SDMA", None, "µg/dL", ""),
            ],
        );
        assert_eq!(s[0].obs.len(), 2);
        assert_eq!(s[0].dated_numeric().count(), 0);
        // Undated sorts last.
        assert!(s[0].obs[1].date.is_none());
    }

    #[test]
    fn reference_parsing_handles_locales_and_bounds() {
        assert_eq!(
            parse_reference("0.8 - 2.4", "1.2"),
            Some((Some(0.8), Some(2.4)))
        );
        assert_eq!(
            parse_reference("0,8 a 2,4", "1,2"),
            Some((Some(0.8), Some(2.4)))
        );
        assert_eq!(parse_reference("< 14", "9"), Some((None, Some(14.0))));
        assert_eq!(parse_reference("> 5", "9"), Some((Some(5.0), None)));
        assert_eq!(parse_reference("see report", "9"), None);
        assert_eq!(parse_reference("5 - 1", "3"), None);
    }

    #[test]
    fn percentage_change_requires_positive_baseline() {
        assert_eq!(change(Lang::En, 100.0, 120.0, 0), "+20 (+20%)");
        assert_eq!(change(Lang::Es, 2.0, 1.5, 2), "−0,5 (−25%)");
        assert!(change(Lang::En, 0.0, 3.0, 0).contains("percentage not meaningful"));
    }

    #[test]
    fn view_state_validates_and_preserves_parameters() {
        let today = NaiveDate::from_ymd_opt(2026, 6, 1).unwrap();
        let q = RawQuery {
            range: Some("custom".into()),
            from: Some("2026-05-01".into()),
            to: Some("2027-01-01".into()),
            marker: Some("total_t4".into()),
            pin: Some("creatinine,sdma,creatinine,a,b,c".into()),
            tl: Some("bogus".into()),
            tlp: Some("0".into()),
            ..Default::default()
        };
        let v = ViewState::resolve(&q, today, None);
        assert_eq!(v.end, today, "future end clamped to today");
        assert_eq!(v.pins, vec!["creatinine", "sdma", "a", "b"]);
        assert_eq!(v.filter, "all");
        assert_eq!(v.page, 1);
        let es = v.href("/share/x", Lang::Es, &[], "trends");
        assert_eq!(
            es,
            "/share/x?lang=es&range=custom&from=2026-05-01&to=2026-06-01&marker=total_t4&pin=creatinine%2Csdma%2Ca%2Cb#trends"
        );
        // Changing range drops custom dates.
        let r = v.href("/share/x", Lang::En, &[("range", Some("90d".into()))], "");
        assert!(!r.contains("from=") && r.contains("range=90d") && r.contains("marker=total_t4"));
        let bad = ViewState::resolve(
            &RawQuery {
                range: Some("custom".into()),
                from: Some("2026-05-10".into()),
                to: Some("2026-05-01".into()),
                ..Default::default()
            },
            today,
            None,
        );
        assert_eq!(bad.range, "1y");
        let all = ViewState::resolve(
            &RawQuery {
                range: Some("all".into()),
                ..Default::default()
            },
            today,
            Some(NaiveDate::from_ymd_opt(2019, 3, 1).unwrap()),
        );
        assert_eq!(all.start, NaiveDate::from_ymd_opt(2019, 3, 1).unwrap());
    }

    #[test]
    fn chart_uses_true_date_spacing_and_escapes_text() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 1, 31).unwrap();
        let pts = vec![
            PlotPoint {
                date: start,
                value: 1.0,
                anchor: "a".into(),
                title: "<b>&".into(),
                flag: None,
                range: None,
            },
            PlotPoint {
                date: start + Duration::days(3),
                value: 2.0,
                anchor: "b".into(),
                title: "b".into(),
                flag: Some("H".into()),
                range: None,
            },
            PlotPoint {
                date: end,
                value: 3.0,
                anchor: "c".into(),
                title: "c".into(),
                flag: None,
                range: None,
            },
        ];
        let svg = render_line_chart(&LineChart {
            lang: Lang::En,
            start,
            end,
            points: &pts,
            band: None,
            guides: &[],
            aria: "x",
            height: 200.0,
            compact: false,
        });
        assert!(svg.contains("&lt;b&gt;&amp;") && !svg.contains("<b>&"));
        let xs: Vec<f64> = regex::Regex::new(r#"class="dot[^"]*" cx="([0-9.]+)""#)
            .unwrap()
            .captures_iter(&svg)
            .map(|c| c[1].parse().unwrap())
            .collect();
        assert_eq!(xs.len(), 3);
        // Day 3 of a 30-day span sits ~10% across, not 50% (equal spacing).
        let frac = (xs[1] - xs[0]) / (xs[2] - xs[0]);
        assert!((frac - 0.1).abs() < 0.01, "{frac}");
        assert!(svg.contains("flag-high"));
    }

    #[test]
    fn same_day_repeats_plot_every_point_but_line_uses_daily_mean() {
        let d = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
        let p = |day: NaiveDate, v: f64| PlotPoint {
            date: day,
            value: v,
            anchor: "a".into(),
            title: String::new(),
            flag: None,
            range: None,
        };
        let pts = vec![p(d, 4.0), p(d, 4.4), p(d + Duration::days(5), 4.1)];
        let refs: Vec<&PlotPoint> = pts.iter().collect();
        let line = daily_line(&refs);
        assert_eq!(line.len(), 2);
        assert!((line[0].1 - 4.2).abs() < 1e-9);
        assert!(has_same_day_repeats(&pts));
        let svg = render_line_chart(&LineChart {
            lang: Lang::En,
            start: d,
            end: d + Duration::days(10),
            points: &pts,
            band: None,
            guides: &[],
            aria: "w",
            height: 200.0,
            compact: false,
        });
        assert_eq!(
            svg.matches("class=\"series").count(),
            1,
            "no vertical same-day segment"
        );
        assert_eq!(
            svg.matches("class=\"dot").count(),
            3,
            "every measurement plotted"
        );
    }

    #[test]
    fn same_day_results_all_plot_and_change_needs_an_earlier_date() {
        let mut a = report(1, Some("2026-03-01"), "ALT", Some(40.0), "U/L", "10-100");
        let b = report(2, Some("2026-03-01"), "ALT", Some(60.0), "U/L", "10-100");
        a.results.extend(b.results.clone());
        let s = lab_series(Lang::En, &[a, b]);
        assert_eq!(s[0].dated_numeric().count(), 3);
        let (latest, prev) = s[0].latest_pair();
        assert_eq!(latest.unwrap().report_id, 2);
        assert!(
            prev.is_none(),
            "same-day repeats are not a change over time"
        );
        let c = report(3, Some("2026-02-01"), "ALT", Some(30.0), "U/L", "10-100");
        let mut a = report(1, Some("2026-03-01"), "ALT", Some(40.0), "U/L", "");
        a.results
            .extend(report(2, Some("2026-03-01"), "ALT", Some(60.0), "U/L", "").results);
        let s = lab_series(Lang::En, &[c, a]);
        assert_eq!(s[0].latest_pair().1.unwrap().report_id, 3);
    }
}
