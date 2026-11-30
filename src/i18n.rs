//! English/Spanish interface strings for the read-only veterinary share.
//!
//! Only interface labels, structured status values and known analyte names are
//! translated here. Free text written by the owner is never machine-translated
//! by the server: see `share_translations` for owner-approved or MCP-client
//! supplied translations. Drug names, printed lab values, units and reference
//! intervals are never passed through this module.
use chrono::{Datelike, NaiveDate};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Es,
}

impl Lang {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "en" => Some(Self::En),
            "es" => Some(Self::Es),
            _ => None,
        }
    }
    pub fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Es => "es",
        }
    }
}

/// Template helper: `{{ t.t("key") }}`.
#[derive(Clone, Copy, Debug)]
pub struct Tr {
    pub lang: Lang,
}

impl Tr {
    pub fn new(lang: Lang) -> Self {
        Self { lang }
    }
    pub fn t(&self, key: &str) -> &'static str {
        t(self.lang, key)
    }
    pub fn code(&self) -> &'static str {
        self.lang.code()
    }
    pub fn is_es(&self) -> bool {
        self.lang == Lang::Es
    }
}

/// (key, English, Spanish)
const STRINGS: &[(&str, &str, &str)] = &[
    (
        "readonly_badge",
        "Read-only veterinary record",
        "Historial veterinario de solo lectura",
    ),
    ("shared_with", "Shared with", "Compartido con"),
    ("expires", "Link expires", "El enlace caduca"),
    (
        "owner_controlled",
        "Owner-controlled access; the owner can revoke it at any time.",
        "Acceso controlado por el propietario, que puede revocarlo en cualquier momento.",
    ),
    (
        "verify_note",
        "Verify dates, observations and relayed veterinary statements against clinical records.",
        "Verifique fechas, observaciones y comentarios veterinarios transmitidos con la historia clínica.",
    ),
    ("last_updated", "Latest record", "Último registro"),
    ("generated", "Viewed", "Consultado"),
    ("language", "Language", "Idioma"),
    ("nav_overview", "Overview", "Resumen"),
    ("nav_trends", "Trends", "Tendencias"),
    (
        "nav_sync",
        "Treatment timeline",
        "Cronología de tratamiento",
    ),
    ("nav_meds", "Medications", "Medicación"),
    ("nav_nutrition", "Nutrition", "Nutrición"),
    ("nav_cases", "Investigations", "Problemas clínicos"),
    ("nav_timeline", "Record", "Registro"),
    ("nav_documents", "Documents", "Documentos"),
    ("nav_brief", "Print brief", "Imprimir resumen"),
    ("sections", "Record sections", "Secciones del historial"),
    ("species", "Species", "Especie"),
    ("breed", "Breed", "Raza"),
    ("age", "Age", "Edad"),
    ("years", "years", "años"),
    ("months", "months", "meses"),
    (
        "dob_unknown",
        "Date of birth not recorded",
        "Fecha de nacimiento no registrada",
    ),
    ("latest_weight", "Latest weight", "Último peso"),
    ("no_weight", "No weight recorded", "Sin peso registrado"),
    (
        "consult_reason",
        "Reason for consultation",
        "Motivo de consulta",
    ),
    (
        "consult_reason_missing",
        "The owner has not written a reason for this consultation.",
        "El propietario no ha indicado un motivo de consulta.",
    ),
    ("appointment", "Appointment", "Cita"),
    (
        "owner_questions",
        "Owner's questions",
        "Preguntas del propietario",
    ),
    (
        "active_concerns",
        "Active clinical concerns",
        "Problemas clínicos activos",
    ),
    (
        "no_active_concerns",
        "No open investigations recorded.",
        "No hay problemas clínicos abiertos registrados.",
    ),
    (
        "current_meds",
        "Current medications (owner-recorded plan)",
        "Medicación actual (plan registrado por el propietario)",
    ),
    (
        "no_current_meds",
        "No active prescriptions recorded.",
        "No hay prescripciones activas registradas.",
    ),
    (
        "recent_changes",
        "Recent treatment changes (90 days)",
        "Cambios de tratamiento recientes (90 días)",
    ),
    (
        "no_recent_changes",
        "No dated treatment changes in the last 90 days.",
        "Sin cambios de tratamiento fechados en los últimos 90 días.",
    ),
    (
        "key_labs",
        "Latest laboratory results",
        "Últimos resultados de laboratorio",
    ),
    (
        "no_labs",
        "No laboratory results recorded.",
        "No hay resultados de laboratorio registrados.",
    ),
    (
        "recent_owner_obs",
        "Owner-recorded symptoms (30 days)",
        "Síntomas registrados por el propietario (30 días)",
    ),
    (
        "no_recent_symptoms",
        "No symptom events recorded in the last 30 days.",
        "Sin síntomas registrados en los últimos 30 días.",
    ),
    (
        "since_last",
        "Changes since previous consultation",
        "Cambios desde la consulta anterior",
    ),
    (
        "since_last_unset",
        "The owner has not recorded the date of the previous consultation.",
        "El propietario no ha indicado la fecha de la consulta anterior.",
    ),
    (
        "missing_info",
        "Missing or incomplete information",
        "Información ausente o incompleta",
    ),
    ("evidence_key", "Evidence key", "Tipo de evidencia"),
    (
        "ev_lab",
        "Laboratory value (as transcribed)",
        "Valor de laboratorio (transcrito)",
    ),
    (
        "ev_owner",
        "Owner-recorded",
        "Registrado por el propietario",
    ),
    (
        "ev_relayed",
        "Owner relaying vet (not verified)",
        "Transmitido por el propietario desde el veterinario (no verificado)",
    ),
    (
        "ev_hypothesis",
        "Hypothesis — not a diagnosis",
        "Hipótesis — no es un diagnóstico",
    ),
    ("ev_missing", "Not recorded", "No registrado"),
    ("ev_plan", "Prescription plan", "Plan de prescripción"),
    ("evidence", "Evidence", "Evidencia"),
    ("open_evidence", "Open evidence", "Ver evidencia"),
    ("since", "since", "desde"),
    ("started", "Started", "Inicio"),
    ("ended", "Ended", "Fin"),
    (
        "start_unknown",
        "start date not recorded",
        "fecha de inicio no registrada",
    ),
    (
        "end_unknown",
        "end date not recorded",
        "fecha de fin no registrada",
    ),
    ("ongoing", "ongoing", "en curso"),
    ("dose", "Dose", "Dosis"),
    ("frequency", "Frequency", "Frecuencia"),
    ("route", "Route", "Vía"),
    ("instructions", "Instructions", "Instrucciones"),
    ("ingredient", "Active ingredient", "Principio activo"),
    (
        "owner_wording",
        "Owner's wording",
        "Palabras del propietario",
    ),
    (
        "last_given",
        "Last recorded administration",
        "Última administración registrada",
    ),
    (
        "never_given",
        "No administration recorded",
        "Sin administraciones registradas",
    ),
    (
        "adherence_30",
        "Adherence records (30 days)",
        "Registros de cumplimiento (30 días)",
    ),
    ("given", "given", "dada"),
    ("missed", "missed", "omitida"),
    ("other_status", "other", "otro"),
    (
        "stale_hint",
        "No administration or adherence recorded in 30 days — confirm this medication is still current.",
        "Sin administraciones ni registros de cumplimiento en 30 días — confirme que sigue vigente.",
    ),
    ("status_active", "active", "activa"),
    ("status_paused", "paused", "en pausa"),
    ("status_stopped", "stopped", "suspendida"),
    ("status_completed", "completed", "finalizada"),
    ("rx_started", "Started", "Iniciada"),
    ("rx_stopped", "Stopped", "Suspendida"),
    (
        "rx_recorded",
        "recorded in the journal on",
        "registrado en el diario el",
    ),
    (
        "rx_recorded_change",
        "Change recorded; effective date not recorded",
        "Cambio registrado; fecha efectiva no registrada",
    ),
    (
        "med_history",
        "Prescription history",
        "Historial de prescripciones",
    ),
    (
        "med_history_help",
        "Prescription plans are shown separately from recorded administrations. Unknown start and stop dates stay unknown; recording dates are not presented as treatment dates.",
        "Los planes de prescripción se muestran aparte de las administraciones registradas. Las fechas desconocidas siguen siendo desconocidas; la fecha de registro no se presenta como fecha de tratamiento.",
    ),
    (
        "no_med_history",
        "No prescriptions recorded.",
        "No hay prescripciones registradas.",
    ),
    (
        "administrations",
        "Recorded administrations",
        "Administraciones registradas",
    ),
    (
        "no_admin",
        "No administrations recorded in this range.",
        "Sin administraciones registradas en este periodo.",
    ),
    ("trends", "Longitudinal trends", "Tendencias longitudinales"),
    (
        "trends_help",
        "Each marker is plotted on a true date axis. Values from different laboratories are converted to one unit only where a fixed conversion is known; otherwise series stay separate. Printed values, units and reference intervals are shown unchanged.",
        "Cada marcador se representa sobre un eje de fechas real. Los valores de distintos laboratorios solo se convierten a una unidad común cuando existe una conversión fija conocida; si no, las series se mantienen separadas. Los valores, unidades e intervalos de referencia impresos se muestran sin cambios.",
    ),
    ("range", "Date range", "Periodo"),
    ("r_30d", "30 days", "30 días"),
    ("r_90d", "90 days", "90 días"),
    ("r_6m", "6 months", "6 meses"),
    ("r_1y", "1 year", "1 año"),
    ("r_all", "All", "Todo"),
    ("r_custom", "Custom", "Personalizado"),
    ("from", "From", "Desde"),
    ("to", "To", "Hasta"),
    ("apply", "Apply", "Aplicar"),
    ("showing_range", "Showing", "Mostrando"),
    ("weight", "Body weight", "Peso corporal"),
    ("weight_kg", "Weight (kg)", "Peso (kg)"),
    ("marker", "Laboratory marker", "Marcador de laboratorio"),
    (
        "search_markers",
        "Search markers (e.g. creatinine, T4, ALT)",
        "Buscar marcadores (p. ej., creatinina, T4, ALT)",
    ),
    ("quick_markers", "Common markers", "Marcadores frecuentes"),
    ("cat_kidney", "Kidney function", "Función renal"),
    ("cat_thyroid", "Thyroid", "Tiroides"),
    ("cat_liver", "Liver", "Hígado"),
    ("cat_haematology", "Haematology", "Hematología"),
    ("cat_electrolytes", "Electrolytes", "Electrolitos"),
    ("cat_other", "Other markers", "Otros marcadores"),
    ("latest", "Latest", "Último"),
    ("previous", "Previous", "Anterior"),
    ("change", "Change", "Cambio"),
    ("samples", "Results", "Resultados"),
    ("plotted", "plotted", "representados"),
    ("not_plotted", "Not plotted", "No representado"),
    (
        "not_plotted_help",
        "Results without a known test date or numeric value are listed but not plotted.",
        "Los resultados sin fecha conocida o sin valor numérico se listan pero no se representan.",
    ),
    (
        "single_point",
        "Only one dated measurement — no trend can be drawn.",
        "Solo hay una medición fechada — no se puede trazar una tendencia.",
    ),
    (
        "no_data_range",
        "No measurements in this date range.",
        "No hay mediciones en este periodo.",
    ),
    (
        "pct_unavailable",
        "percentage not meaningful",
        "porcentaje no aplicable",
    ),
    (
        "ref_band_consistent",
        "Shaded band: reference interval printed identically on every plotted result.",
        "Banda sombreada: intervalo de referencia idéntico en todos los resultados representados.",
    ),
    (
        "ref_band_varies",
        "Reference intervals differ between results; each point shows its own printed interval (vertical bar).",
        "Los intervalos de referencia difieren entre resultados; cada punto muestra su propio intervalo impreso (barra vertical).",
    ),
    (
        "daily_mean_line",
        "Some dates have several measurements: every measurement is a point; the line joins each date's average.",
        "Algunas fechas tienen varias mediciones: cada medición es un punto; la línea une la media de cada fecha.",
    ),
    (
        "dashed_gap",
        "Dashed line: more than 90 days between consecutive measurements.",
        "Línea discontinua: más de 90 días entre mediciones consecutivas.",
    ),
    (
        "tap_points",
        "Tap or select a point for its original report value.",
        "Toque o seleccione un punto para ver el valor original del informe.",
    ),
    ("pin", "Compare", "Comparar"),
    ("unpin", "Remove", "Quitar"),
    (
        "compare_markers",
        "Compared markers (same date axis)",
        "Marcadores comparados (mismo eje de fechas)",
    ),
    (
        "compare_help",
        "Add up to four markers to compare their trends on aligned date axes. Each keeps its own scale and unit.",
        "Añada hasta cuatro marcadores para comparar sus tendencias en ejes de fecha alineados. Cada uno conserva su escala y unidad.",
    ),
    ("test_date", "Test date", "Fecha del análisis"),
    ("reported_name", "Printed name", "Nombre impreso"),
    ("reported_result", "Printed result", "Resultado impreso"),
    ("converted", "Comparable value", "Valor comparable"),
    ("reference", "Reference interval", "Intervalo de referencia"),
    ("flag", "Lab flag", "Indicador del laboratorio"),
    ("source", "Source", "Fuente"),
    ("report", "Report", "Informe"),
    ("original_file", "Original file", "Archivo original"),
    ("not_provided", "not provided", "no indicado"),
    ("not_marked", "not marked", "no marcado"),
    ("unknown_date", "date unknown", "fecha desconocida"),
    ("table_alt", "Data table", "Tabla de datos"),
    ("vitals", "Vital signs", "Constantes vitales"),
    (
        "bp",
        "Systolic blood pressure",
        "Presión arterial sistólica",
    ),
    (
        "rr",
        "Resting respiratory rate",
        "Frecuencia respiratoria en reposo",
    ),
    ("hr", "Heart rate", "Frecuencia cardiaca"),
    (
        "no_vitals",
        "No blood pressure or resting respiratory rate recorded.",
        "No hay presión arterial ni frecuencia respiratoria en reposo registradas.",
    ),
    (
        "measured_by_owner",
        "owner-measured",
        "medida por el propietario",
    ),
    (
        "relayed_from_clinic",
        "owner relaying clinic measurement",
        "medida de la clínica transmitida por el propietario",
    ),
    ("clinic_record", "clinic record", "registro clínico"),
    ("symptoms", "Symptom events", "Eventos de síntomas"),
    (
        "symptom_help",
        "Counts are recorded events, not incidence: days without records are unknown, not symptom-free.",
        "Los recuentos son eventos registrados, no incidencia: los días sin registros son desconocidos, no días sin síntomas.",
    ),
    ("events", "events", "eventos"),
    ("first", "First", "Primero"),
    ("last", "Last", "Último"),
    ("occurrences", "Occurrences stated", "Episodios indicados"),
    (
        "sync",
        "Synchronized clinical timeline",
        "Cronología clínica sincronizada",
    ),
    (
        "sync_help",
        "Measurements, nutrition, treatment and symptoms share one date axis. Vertical guides mark dated prescription changes. Temporal proximity does not establish causation.",
        "Mediciones, nutrición, tratamiento y síntomas comparten un mismo eje de fechas. Las guías verticales marcan cambios de prescripción fechados. La proximidad temporal no establece causalidad.",
    ),
    ("lane_kcal", "Recorded kcal/day", "kcal/día registradas"),
    ("lane_cases", "Investigation notes", "Notas de problemas"),
    (
        "sync_legend",
        "Solid bar: dated prescription period. Dashed: start or end date not recorded. Ticks: recorded administrations (✕ missed). Amber bars: partial calorie subtotal. Blank days: no food recorded (not fasting).",
        "Barra sólida: periodo de prescripción fechado. Discontinua: fecha de inicio o fin no registrada. Marcas: administraciones registradas (✕ omitida). Barras ámbar: subtotal parcial de calorías. Días en blanco: sin registro de comida (no ayuno).",
    ),
    (
        "treatment_changes",
        "Dated treatment changes in this range",
        "Cambios de tratamiento fechados en este periodo",
    ),
    ("zoom_around", "Examine ±30 days", "Examinar ±30 días"),
    (
        "undated_items",
        "Items without a usable date (not placed on the axis)",
        "Elementos sin fecha utilizable (no situados en el eje)",
    ),
    ("nutrition", "Nutrition", "Nutrición"),
    (
        "nutrition_help",
        "Calories are calculated only from recorded foods with known nutrition and quantity. Unknown intake is not zero and unlogged days are not fasting. No target is inferred automatically.",
        "Las calorías solo se calculan a partir de alimentos registrados con nutrición y cantidad conocidas. Una ingesta desconocida no es cero y los días sin registro no son ayuno. No se infiere ningún objetivo automáticamente.",
    ),
    (
        "days_logged",
        "Days with food records",
        "Días con registro de comida",
    ),
    ("days_complete", "complete", "completos"),
    ("days_partial", "partial subtotal", "subtotal parcial"),
    ("days_unlogged", "unlogged", "sin registro"),
    (
        "avg_kcal",
        "Average kcal per day with computable intake",
        "Media de kcal por día con ingesta calculable",
    ),
    ("verified_kcal", "Verified kcal", "kcal verificadas"),
    ("estimated_kcal", "Estimated kcal", "kcal estimadas"),
    (
        "target",
        "Recorded nutrition target",
        "Objetivo nutricional registrado",
    ),
    (
        "no_target",
        "No nutrition target recorded; none is inferred.",
        "No hay objetivo nutricional registrado; no se infiere ninguno.",
    ),
    ("acceptance", "Food acceptance", "Aceptación de alimentos"),
    ("food", "Food", "Alimento"),
    ("offered", "Offered", "Ofrecido"),
    ("ate_all", "Ate all", "Comió todo"),
    ("ate_part", "Partial", "Parcial"),
    ("refused", "Refused", "Rechazado"),
    ("unknown_qty", "Unknown qty", "Cantidad desconocida"),
    ("accept_rate", "Acceptance", "Aceptación"),
    (
        "appetite_obs",
        "Appetite observations",
        "Observaciones de apetito",
    ),
    (
        "no_food",
        "No food diary entries in this range.",
        "Sin registros de alimentación en este periodo.",
    ),
    (
        "nutrition_capped",
        "Nutrition summaries cover at most the last 365 days of the selected range.",
        "Los resúmenes nutricionales cubren como máximo los últimos 365 días del periodo.",
    ),
    (
        "daily_kcal_table",
        "Daily recorded calories",
        "Calorías diarias registradas",
    ),
    ("date", "Date", "Fecha"),
    ("kcal", "kcal", "kcal"),
    ("coverage", "Coverage", "Cobertura"),
    (
        "cases",
        "Clinical investigations (problem list)",
        "Problemas clínicos (lista de problemas)",
    ),
    (
        "cases_help",
        "Owner-led problem files. Hypotheses are questions, not diagnoses. Veterinary assessments are relayed by the owner and not independently verified.",
        "Expedientes de problemas creados por el propietario. Las hipótesis son preguntas, no diagnósticos. Las valoraciones veterinarias las transmite el propietario y no están verificadas de forma independiente.",
    ),
    ("presenting", "Presenting concern", "Motivo de presentación"),
    ("case_status_open", "open", "abierto"),
    ("case_status_monitoring", "monitoring", "en seguimiento"),
    ("case_status_resolved", "resolved", "resuelto"),
    ("kind_observation", "Observation", "Observación"),
    ("kind_treatment", "Treatment attempt", "Tratamiento probado"),
    ("kind_response", "Observed response", "Respuesta observada"),
    (
        "kind_vet_finding",
        "Relayed vet finding",
        "Hallazgo veterinario transmitido",
    ),
    ("kind_test", "Test", "Prueba"),
    ("kind_question", "Open question", "Pregunta abierta"),
    (
        "hypotheses",
        "Hypotheses and review status",
        "Hipótesis y estado de revisión",
    ),
    (
        "no_hypotheses",
        "No hypotheses recorded.",
        "No hay hipótesis registradas.",
    ),
    ("hyp_unreviewed", "unreviewed", "sin revisar"),
    ("hyp_under_review", "under review", "en revisión"),
    (
        "hyp_less_likely",
        "less likely (relayed)",
        "menos probable (transmitido)",
    ),
    (
        "hyp_ruled_out",
        "ruled out (relayed)",
        "descartada (transmitido)",
    ),
    (
        "hyp_vet_supported",
        "vet-supported (relayed)",
        "respaldada por el veterinario (transmitido)",
    ),
    (
        "owner_question",
        "Owner question — unverified",
        "Pregunta del propietario — no verificada",
    ),
    (
        "relayed_vet",
        "Owner relaying a veterinary assessment",
        "El propietario transmite una valoración veterinaria",
    ),
    ("linked_record", "Linked record", "Registro vinculado"),
    (
        "no_updates",
        "No updates recorded.",
        "No hay actualizaciones registradas.",
    ),
    (
        "undated",
        "Undated (recording order)",
        "Sin fecha (orden de registro)",
    ),
    ("open_questions", "Open questions", "Preguntas abiertas"),
    ("updates", "updates", "actualizaciones"),
    (
        "view_in_sync",
        "View this period in the treatment timeline",
        "Ver este periodo en la cronología de tratamiento",
    ),
    ("record", "Chronological record", "Registro cronológico"),
    (
        "record_help",
        "Symptoms, administrations, weights, laboratory reports, food entries and investigation notes in the selected range, newest first.",
        "Síntomas, administraciones, pesos, informes de laboratorio, registros de comida y notas de problemas en el periodo seleccionado, del más reciente al más antiguo.",
    ),
    ("filter", "Show", "Mostrar"),
    ("f_all", "All", "Todo"),
    ("f_symptoms", "Symptoms & notes", "Síntomas y notas"),
    ("f_meds", "Medication", "Medicación"),
    ("f_labs", "Laboratory", "Laboratorio"),
    ("f_weight", "Weight", "Peso"),
    ("f_food", "Food", "Comida"),
    ("f_cases", "Investigations", "Problemas"),
    ("page_of", "of", "de"),
    ("newer", "Newer", "Más recientes"),
    ("older", "Older", "Más antiguos"),
    (
        "no_records",
        "No records in this range.",
        "No hay registros en este periodo.",
    ),
    (
        "documents",
        "Shared source documents",
        "Documentos de origen compartidos",
    ),
    (
        "documents_help",
        "Only files the owner explicitly chose to share are listed. Passports and household documents are never shared.",
        "Solo se listan los archivos que el propietario decidió compartir. Los pasaportes y documentos del hogar nunca se comparten.",
    ),
    (
        "lab_originals",
        "Original laboratory reports",
        "Informes de laboratorio originales",
    ),
    ("photos", "Appearance photographs", "Fotografías de aspecto"),
    (
        "no_documents",
        "No original files are attached to the shared records.",
        "No hay archivos originales adjuntos a los registros compartidos.",
    ),
    (
        "documents_not_shared",
        "The owner has not shared original documents or photographs with this link.",
        "El propietario no ha compartido documentos originales ni fotografías con este enlace.",
    ),
    ("photo_taken", "Photo date", "Fecha de la foto"),
    ("open_file", "Open", "Abrir"),
    (
        "csv_export",
        "Download measurements (CSV)",
        "Descargar mediciones (CSV)",
    ),
    ("print", "Print", "Imprimir"),
    (
        "brief_title",
        "Consultation brief",
        "Resumen para la consulta",
    ),
    (
        "brief_help",
        "Prepared from the same records as the interactive dashboard. Detail beyond this summary is available in the online record.",
        "Preparado a partir de los mismos registros que el panel interactivo. Hay más detalle en el historial en línea.",
    ),
    (
        "brief_more",
        "more items in the online record",
        "elementos más en el historial en línea",
    ),
    (
        "relevant_history",
        "Relevant history",
        "Antecedentes relevantes",
    ),
    (
        "relevant_measurements",
        "Relevant measurements",
        "Mediciones relevantes",
    ),
    ("original_text", "Original wording", "Texto original"),
    (
        "untranslated",
        "original wording, not translated",
        "texto original, sin traducir",
    ),
    (
        "translation_owner",
        "Owner-approved translation",
        "Traducción aprobada por el propietario",
    ),
    (
        "translation_assistant",
        "Translation supplied by the owner's assistant",
        "Traducción aportada por el asistente del propietario",
    ),
    (
        "translation_stale",
        "Translation out of date — showing original",
        "Traducción desactualizada — se muestra el original",
    ),
    ("show_original", "Show original", "Ver original"),
    (
        "notes_language_note",
        "Free-text notes appear in the owner's original wording unless a translation was approved.",
        "Las notas libres aparecen con las palabras originales del propietario salvo que se haya aprobado una traducción.",
    ),
    (
        "disclaimer",
        "Shared by the pet owner to support veterinary review. It is not a substitute for examination, diagnosis or emergency assessment. AI output and linked knowledge are context, not diagnosis. Passports, microchip numbers and household account details are not included.",
        "Compartido por el propietario para facilitar la revisión veterinaria. No sustituye la exploración, el diagnóstico ni la valoración de urgencias. Los resultados de IA y el conocimiento enlazado son contexto, no diagnóstico. No se incluyen pasaportes, números de microchip ni datos de la cuenta del hogar.",
    ),
    ("weight_change", "Weight change", "Cambio de peso"),
    (
        "new_labs",
        "New laboratory reports",
        "Nuevos informes de laboratorio",
    ),
    (
        "new_symptoms",
        "Symptom events recorded",
        "Eventos de síntomas registrados",
    ),
    (
        "med_changes",
        "Prescription changes",
        "Cambios de prescripción",
    ),
    (
        "case_updates",
        "Investigation updates",
        "Actualizaciones de problemas",
    ),
    (
        "food_refusals",
        "Food refusals recorded",
        "Rechazos de comida registrados",
    ),
    ("none", "none", "ninguno"),
    (
        "no_weight_90",
        "No weight recorded in the last 90 days.",
        "Sin peso registrado en los últimos 90 días.",
    ),
    (
        "no_food_30",
        "No food diary entries in the last 30 days.",
        "Sin registros de alimentación en los últimos 30 días.",
    ),
    (
        "rx_start_missing",
        "Start date not recorded for",
        "Fecha de inicio no registrada para",
    ),
    (
        "lab_date_missing",
        "Laboratory reports without a test date",
        "Informes de laboratorio sin fecha de análisis",
    ),
    (
        "no_labs_recorded",
        "No laboratory results recorded.",
        "No hay resultados de laboratorio registrados.",
    ),
    ("health_event", "Health event", "Evento de salud"),
    ("medication", "Medication", "Medicación"),
    ("lab_report", "Laboratory report", "Informe de laboratorio"),
    ("food_entry", "Food", "Comida"),
    ("investigation", "Investigation", "Problema clínico"),
    ("vital_sign", "Vital sign", "Constante vital"),
    (
        "observation_time",
        "Observation time as recorded",
        "Hora de observación registrada",
    ),
    ("measured", "Measured", "Medido"),
    (
        "administration_time",
        "Administration time",
        "Hora de administración",
    ),
    (
        "lab_date_known",
        "Test date provided by laboratory",
        "Fecha de análisis indicada por el laboratorio",
    ),
    (
        "lab_date_unknown",
        "Test date unknown; ordered by import time",
        "Fecha de análisis desconocida; ordenado por fecha de importación",
    ),
    (
        "food_date_exact",
        "Stated feeding time",
        "Hora de comida indicada",
    ),
    (
        "food_date_approx",
        "Approximate feeding time",
        "Hora de comida aproximada",
    ),
    (
        "food_date_only",
        "Feeding date (time not stated)",
        "Fecha de comida (sin hora)",
    ),
    (
        "case_date_observed",
        "Owner-reported observation date",
        "Fecha de observación indicada por el propietario",
    ),
    (
        "case_date_unknown",
        "Occurrence date unknown; placed by recording time",
        "Fecha desconocida; situado según la fecha de registro",
    ),
    ("markers_n", "markers", "marcadores"),
    (
        "prov_owner",
        "Owner-reported",
        "Indicado por el propietario",
    ),
    (
        "prov_relayed",
        "Owner relaying veterinarian; not independently verified",
        "El propietario transmite al veterinario; no verificado",
    ),
    (
        "prov_lab",
        "Reported laboratory values; verify against the original report",
        "Valores de laboratorio transcritos; verifique con el informe original",
    ),
    ("prov_weight", "Weight record", "Registro de peso"),
    (
        "prov_admin",
        "Administration record",
        "Registro de administración",
    ),
    (
        "prov_food",
        "Owner-recorded food diary",
        "Diario de alimentación del propietario",
    ),
    ("symptom", "Symptom", "Síntoma"),
    ("count", "Count", "Recuento"),
    ("amount", "Amount", "Cantidad"),
    ("appetite", "Appetite", "Apetito"),
    ("energy", "Energy", "Energía"),
    ("drinking", "Drinking", "Bebida"),
    ("pain", "Pain", "Dolor"),
    ("contents", "Contents", "Contenido"),
    (
        "meal_relation",
        "Relation to meals",
        "Relación con las comidas",
    ),
    ("note", "Note", "Nota"),
    ("details", "Details", "Detalles"),
    ("status", "Status", "Estado"),
    ("scheduled", "Scheduled", "Programada"),
    ("intake", "Intake", "Ingesta"),
    ("calories", "Calories", "Calorías"),
    ("meal", "Meal", "Comida"),
    ("preparation", "Preparation", "Preparación"),
    ("nutrition_basis", "Nutrition basis", "Base nutricional"),
    ("nutrition_source", "Nutrition source", "Fuente nutricional"),
    ("context", "Context", "Contexto"),
    (
        "vet_view_title",
        "Shared veterinary record",
        "Historial veterinario compartido",
    ),
    (
        "bilingual_print",
        "Bilingual brief (ES + EN)",
        "Resumen bilingüe (ES + EN)",
    ),
    (
        "back_to_record",
        "Back to the online record",
        "Volver al historial en línea",
    ),
    ("page_es", "Spanish page", "Página en español"),
    ("page_en", "English page", "Página en inglés"),
    (
        "preview_banner",
        "Owner preview — this is exactly what the recipient of this link sees.",
        "Vista previa del propietario — esto es exactamente lo que ve el destinatario del enlace.",
    ),
    ("high", "high", "alto"),
    ("low", "low", "bajo"),
    ("normal", "normal", "normal"),
    ("abnormal", "abnormal", "anormal"),
    ("intake_consumed_all", "Ate all", "Comió todo"),
    ("intake_consumed_partial", "Ate part", "Comió parte"),
    ("intake_refused", "Refused", "Rechazó"),
    (
        "intake_consumed_unknown_amount",
        "Ate (unknown quantity)",
        "Comió (cantidad desconocida)",
    ),
    ("intake_not_offered", "Not offered", "No ofrecido"),
    ("ago_days", "days ago", "días atrás"),
    ("today", "today", "hoy"),
    ("per_day", "/day", "/día"),
    ("per_min", "breaths/min", "resp./min"),
    (
        "pinned_note",
        "Each chart keeps its own vertical scale.",
        "Cada gráfico conserva su propia escala vertical.",
    ),
    ("skip_to_content", "Skip to content", "Saltar al contenido"),
    ("days", "days", "días"),
];

pub fn t(lang: Lang, key: &str) -> &'static str {
    STRINGS
        .iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, en, es)| match lang {
            Lang::En => *en,
            Lang::Es => *es,
        })
        .unwrap_or("")
}

const MONTHS_EN: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const MONTHS_ES: [&str; 12] = [
    "ene", "feb", "mar", "abr", "may", "jun", "jul", "ago", "sept", "oct", "nov", "dic",
];

pub fn month_abbr(lang: Lang, month0: u32) -> &'static str {
    let index = (month0 as usize).min(11);
    match lang {
        Lang::En => MONTHS_EN[index],
        Lang::Es => MONTHS_ES[index],
    }
}

/// "12 Jan 2026" / "12 ene 2026".
pub fn date(lang: Lang, day: NaiveDate) -> String {
    format!(
        "{} {} {}",
        day.day(),
        month_abbr(lang, day.month0()),
        day.year()
    )
}

/// Short axis label: "Jan 26" / "ene 26".
pub fn month_label(lang: Lang, day: NaiveDate) -> String {
    format!(
        "{} {:02}",
        month_abbr(lang, day.month0()),
        day.year().rem_euclid(100)
    )
}

/// Format a computed number for display. Spanish uses a decimal comma. Never
/// use this for printed laboratory values, which are always shown verbatim.
pub fn num(lang: Lang, value: f64, decimals: usize) -> String {
    let text = format!("{value:.decimals$}");
    let text = if decimals > 0 && text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    };
    let text = if text == "-0" { "0".to_owned() } else { text };
    match lang {
        Lang::En => text,
        Lang::Es => text.replace('.', ","),
    }
}

/// Signed change, e.g. "+0.3" / "−12".
pub fn signed(lang: Lang, value: f64, decimals: usize) -> String {
    let body = num(lang, value.abs(), decimals);
    if body.trim_start_matches(['0', ',', '.']).is_empty() {
        return num(lang, 0.0, 0);
    }
    if value > 0.0 {
        format!("+{body}")
    } else {
        format!("−{body}")
    }
}

/// Spanish names for analytes recognised by `analytes::standardize`. Unknown
/// analytes keep the printed name in both languages.
pub fn analyte_label(lang: Lang, key: &str, fallback: &str) -> String {
    if lang == Lang::En {
        return fallback.to_owned();
    }
    let base = key.split('|').next().unwrap_or(key);
    let es = match base {
        "creatinine" => "Creatinina",
        "sdma" => "SDMA",
        "bun" => "Nitrógeno ureico (BUN)",
        "urea" => "Urea",
        "glucose" => "Glucosa",
        "phosphorus" => "Fósforo",
        "calcium" => "Calcio",
        "potassium" => "Potasio",
        "sodium" => "Sodio",
        "chloride" => "Cloro",
        "alt" => "ALT",
        "ast" => "AST",
        "alp" => "Fosfatasa alcalina (ALP)",
        "ggt" => "GGT",
        "total_protein" => "Proteínas totales",
        "albumin" => "Albúmina",
        "globulin" => "Globulinas",
        "total_bilirubin" => "Bilirrubina total",
        "cholesterol" => "Colesterol",
        "total_t4" => "T4 total",
        "hematocrit" => "Hematocrito",
        "hemoglobin" => "Hemoglobina",
        "wbc" => "Leucocitos",
        "rbc" => "Eritrocitos",
        "platelets" => "Plaquetas",
        "neutrophils" => "Neutrófilos",
        "band_neutrophils" => "Neutrófilos en banda",
        "lymphocytes" => "Linfocitos",
        "monocytes" => "Monocitos",
        "eosinophils" => "Eosinófilos",
        "basophils" => "Basófilos",
        "mcv" => "VCM",
        "mch" => "HCM",
        "mchc" => "CHCM",
        "usg" => "Densidad urinaria",
        _ => return fallback.to_owned(),
    };
    // A recognised analyte reported in an unrecognised unit keeps its key
    // suffix; the label is still the analyte name.
    es.to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MarkerCategory {
    Kidney,
    Thyroid,
    Liver,
    Haematology,
    Electrolytes,
    Other,
}

impl MarkerCategory {
    pub const ALL: [MarkerCategory; 6] = [
        Self::Kidney,
        Self::Thyroid,
        Self::Liver,
        Self::Haematology,
        Self::Electrolytes,
        Self::Other,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Kidney => "cat_kidney",
            Self::Thyroid => "cat_thyroid",
            Self::Liver => "cat_liver",
            Self::Haematology => "cat_haematology",
            Self::Electrolytes => "cat_electrolytes",
            Self::Other => "cat_other",
        }
    }
}

/// Category for a standardized analyte key (or the printed name for
/// unrecognised analytes). Grouping only; never merges series.
pub fn marker_category(key: &str, printed_name: &str) -> MarkerCategory {
    let base = key.split('|').next().unwrap_or(key);
    match base {
        "creatinine" | "sdma" | "bun" | "urea" | "phosphorus" | "usg" => {
            return MarkerCategory::Kidney;
        }
        "total_t4" => return MarkerCategory::Thyroid,
        "alt" | "ast" | "alp" | "ggt" | "total_bilirubin" => return MarkerCategory::Liver,
        "hematocrit" | "hemoglobin" | "wbc" | "rbc" | "platelets" | "neutrophils"
        | "band_neutrophils" | "lymphocytes" | "monocytes" | "eosinophils" | "basophils"
        | "mcv" | "mch" | "mchc" => return MarkerCategory::Haematology,
        "sodium" | "potassium" | "chloride" | "calcium" => return MarkerCategory::Electrolytes,
        _ => {}
    }
    let name = printed_name.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| name.contains(n));
    if has(&["t4", "tsh", "tirox", "thyrox", "t3"]) {
        MarkerCategory::Thyroid
    } else if has(&[
        "neutr", "linfo", "lymph", "mono", "eosin", "basof", "basop", "hemat", "hemog", "haem",
        "plaq", "platelet", "leuco", "leuko", "wbc", "rbc", "reticul", "rdw", "mpv", "vcm", "hcm",
        "chcm",
    ]) {
        MarkerCategory::Haematology
    } else if has(&[
        "bilirr",
        "bilir",
        "fosfatasa",
        "transamin",
        "bile",
        "ácidos biliares",
    ]) {
        MarkerCategory::Liver
    } else if has(&["magnes", "bicarb", "tco2", "anion"]) {
        MarkerCategory::Electrolytes
    } else if has(&["upc", "proteinuria", "microalb", "cistatin"]) {
        MarkerCategory::Kidney
    } else {
        MarkerCategory::Other
    }
}

/// Analytes offered as one-tap quick selections when the pet has results.
pub const QUICK_MARKERS: &[&str] = &[
    "creatinine",
    "sdma",
    "urea",
    "bun",
    "phosphorus",
    "total_t4",
    "alt",
    "alp",
    "hematocrit",
    "potassium",
    "glucose",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_key_is_unique_and_translated() {
        let mut seen = HashSet::new();
        for (key, en, es) in STRINGS {
            assert!(seen.insert(*key), "duplicate key {key}");
            assert!(!en.is_empty() && !es.is_empty(), "empty translation {key}");
        }
    }

    #[test]
    fn every_template_key_exists() {
        let keys: HashSet<&str> = STRINGS.iter().map(|(k, _, _)| *k).collect();
        let pattern = regex::Regex::new(r#"t\.t\("([a-z0-9_]+)"\)"#).unwrap();
        for file in ["templates/shared_pet.html", "templates/shared_brief.html"] {
            let body = std::fs::read_to_string(file).unwrap();
            for cap in pattern.captures_iter(&body) {
                assert!(
                    keys.contains(&cap[1]),
                    "{file}: missing i18n key {}",
                    &cap[1]
                );
            }
        }
        let rust =
            regex::Regex::new(r#"\b(?:tr|t)\(\s*(?:self\.)?lang,\s*"([a-z0-9_]+)"\)"#).unwrap();
        for file in ["src/vet_dashboard.rs", "src/vet_share.rs"] {
            let body = std::fs::read_to_string(file).unwrap();
            for cap in rust.captures_iter(&body) {
                assert!(
                    keys.contains(&cap[1]),
                    "{file}: missing i18n key {}",
                    &cap[1]
                );
            }
        }
    }

    #[test]
    fn dates_and_numbers_are_localised_without_touching_meaning() {
        let day = NaiveDate::from_ymd_opt(2026, 1, 12).unwrap();
        assert_eq!(date(Lang::En, day), "12 Jan 2026");
        assert_eq!(date(Lang::Es, day), "12 ene 2026");
        assert_eq!(num(Lang::En, 4.25, 2), "4.25");
        assert_eq!(num(Lang::Es, 4.25, 2), "4,25");
        assert_eq!(num(Lang::Es, 4.0, 2), "4");
        assert_eq!(signed(Lang::Es, -0.35, 2), "−0,35");
        assert_eq!(signed(Lang::En, 0.0001, 2), "0");
        assert_eq!(Lang::parse("ES"), Some(Lang::Es));
        assert_eq!(Lang::parse("fr"), None);
    }

    #[test]
    fn analyte_labels_and_categories() {
        assert_eq!(
            analyte_label(Lang::Es, "creatinine", "Creatinine"),
            "Creatinina"
        );
        assert_eq!(
            analyte_label(Lang::En, "creatinine", "Creatinine"),
            "Creatinine"
        );
        assert_eq!(
            analyte_label(Lang::Es, "fructosamine|umol/l", "Fructosamine"),
            "Fructosamine"
        );
        assert_eq!(marker_category("sdma", "SDMA"), MarkerCategory::Kidney);
        assert_eq!(marker_category("total_t4", "T4"), MarkerCategory::Thyroid);
        assert_eq!(
            marker_category("free t4|pmol/l", "Free T4"),
            MarkerCategory::Thyroid
        );
        assert_eq!(
            marker_category("reticulocitos|%", "Reticulocitos"),
            MarkerCategory::Haematology
        );
        assert_eq!(
            marker_category("fructosamine|umol/l", "Fructosamine"),
            MarkerCategory::Other
        );
    }
}
