# Pet Health Agent Guide

## Stack

- Rust + Axum
- Askama server-rendered HTML
- HTMX bounded fragment updates
- SeaORM over SQLite in WAL mode
- Rig for optional model-backed event extraction

## MCP-first AI and proactive cost policy

- ChatGPT, Claude and other MCP clients handle primary conversations; Rust owns authoritative records and validation. Keep manual web entry accessible.
- Prefer typed MCP writes (`record_food_intake`, `add_food`, `record_weight`, `record_symptom_event`, `record_medication`, `record_prescription`, etc.) and the neutral `record_observation` tool (no extra model call). The legacy `record_health_event` may invoke a second LLM, so don't recommend it for every assistant-generated write.
- Food & nutrition diary invariants: never fabricate nutrient values, never silently mix incompatible measurement bases (`per_100g`, `per_100ml`, `per_serving`, `dry_matter`), never rewrite historical diary snapshots when updating catalogue foods, never treat unknown intake as 0 kcal or unlogged days as fasting, and never automatically prescribe calorie or nutrient targets. Food library aliases resolve only on a unique exact match (never pick between candidates), unit conversions (pouch, can, scoop) are used only when explicitly saved, and catalogue changes create a new version without touching past entries. Weigh sessions: never count an open session as eaten, never clamp negative or unexplained readings, never split shared bowls or mixed foods by guessed ratios. Bowl visits: times come from the source (never invented), automated visits keep their source label and confidence, owner review always wins over re-sends, disputed visits never count in totals, no video/images or model calls in Pet Health for visits. See `docs/food-nutrition-diary.md`.
- OCR and photo-vision are separate optional provider integrations with their own costs and privacy considerations.
- Hosted Free must not run background LLM monitoring. Managed Plus will need consent, server-side **household-level** billing entitlement, spend caps, deduplication and a scheduler. The global managed mode does not grant permission.
- Self-hosted proactive AI, when actually implemented, will use the operator's own provider key. `PROACTIVE_AI_ENABLED` defaults off and currently provides **configuration validation only, no worker**.
- Persist source evidence for deterministic insights. Never diagnose, recommend medication changes or promise emergency monitoring.
- See `docs/ai-architecture.md` for the plan; don't advertise planned insights as shipped.

## Product invariants

- Current source releases use Elastic License 2.0 (source-available, not OSI open source); older AGPL revisions retain their original rights.
- `DEPLOYMENT_MODE` defaults to `self_hosted` and must never require Stripe, license servers, or hosted SaaS subscription entitlements for local core use.
- `managed` is a future hosted SaaS integration mode, not evidence of implemented checkout or paywall behavior; payment and entitlements must be server-enforced across both web and MCP when built.
- Commercial strategy belongs in a separate private repository. Never add business strategy, pricing experiments or real production secrets here.
- Every pet, event, share, and audit query must be household-scoped.
- Pet passports are sensitive documents. Never include them in public vet shares, telemetry, logs, OCR, or repository fixtures. Downloads must require household authentication and uploads must be validated from file bytes (15 MB maximum). A scan is not a replacement for the physical travel document.
- The LLM never receives database write access and never supplies authoritative timestamps.
- Preserve the user's original health-event wording alongside structured fields.
- Vet access must be revocable, expiring, least-privilege, and non-enumerable.
- The vet share dashboard (`src/share_web.rs`, `src/vet_dashboard.rs`) re-resolves the hashed token (expiry, revocation, household, pet) on every route, including brief, CSV and document routes. Document/photo routes also check per-share scope (`share_lab_originals`, `share_photos`, default off) and that the record belongs to the shared pet. Shared photos are served only after metadata stripping. Share pages load no third-party resources (strict share CSP).
- Never machine-translate on share open. Free-text translations come from the MCP client or the owner (`save_share_translations`, `/shares/{id}/translations`), are tied to a hash of the source wording, go stale when it changes, and the original is always viewable. Never translate drug names, printed lab values, units or reference intervals.
- Unknown dates stay unknown on the dashboard: never plot recording dates as treatment or observation dates; undated items are listed separately.
- `PRODUCTION=true` always stores SQLite data at `/persistent/pethealth.sqlite`.
- Never commit real pet health records, database files, credentials, or share tokens.
- AI output and linked knowledge are context, not diagnosis.

## Verification

Run `cargo fmt --check`, `cargo check --all-targets`, and `cargo test`. For UI changes, test the actual HTMX capture and undo flow at desktop and mobile widths.

