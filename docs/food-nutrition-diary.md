# Food & Nutrition Diary

The Food & Nutrition Diary is a longitudinal feeding, appetite, and nutritional record integrated directly into Pet Health Journal alongside weights, medications, symptoms, laboratory reports, clinical investigations, and expiring veterinary shares.

## Architecture & core principles

- **MCP-first, zero server-side LLM calls:** External assistants (ChatGPT, Claude, Codex, and other MCP clients) interpret natural-language owner updates and invoke typed MCP tools. Rust owns validation, deterministic arithmetic, household permissions, audit trails, and historical snapshots. Manual web entry remains first-class.
- **Reusable household food catalogue (`food_items`):** Store commercial wet/dry food, veterinary prescription diets, treats, supplements, plain human foods, and custom preparations once per household. Supports optional serving size/label, energy density, protein, fat, phosphorus, sodium, moisture, completeness (`complete`, `complementary`, `unknown`), confidence (`verified`, `estimated`, `unknown`), and `nutrition_source`.
- **Explicit nutritional bases — never silently mixed:** Supports `per_100g`, `per_100ml`, `per_serving`, and `dry_matter` (per 100 g dry matter). Mass and volume are never silently mixed, universal serving sizes (such as pouch weight) are never assumed, and `dry_matter` nutrition is never silently converted to as-fed grams when `moisture_pct` is absent.
- **Immutable historical snapshots (`food_diary_entries`):** Every feeding record stores a snapshot of the food's nutritional values and source metadata at the time of recording. Updating a catalogue food later never rewrites historical consumption records.
- **Missing data never blocks recording:** Foods with unknown nutrition or unknown consumed amounts can always be logged.
- **Six distinct intake states:** `consumed_all`, `consumed_partial`, `refused`, `consumed_unknown_amount`, `not_offered`, and unlogged days. Unknown intake is never 0 kcal; refused meals do not collapse a day's other meals to 0 kcal; unlogged days are never interpreted as fasting.
- **Coverage-aware deterministic calculations:** Daily summaries split `verified_kcal` vs. `estimated_kcal`, track per-nutrient item coverage, and distinguish `complete_for_logged_entries` from `partial_subtotal`, `refused_only`, `unknown`, and `no_entries`. Rolling 7-day and 30-day averages divide only over logged days with computable data.
- **Optional owner/vet targets with provenance (`pet_nutrition_targets`):** Pet Health Journal never prescribes calorie targets or nutrient limits automatically. Owners may record an explicit owner- or veterinarian-established target with required `source` and `source_note`.

## MCP tools

| Tool | Purpose |
| --- | --- |
| `list_foods` | Search/list reusable foods in the household catalogue. |
| `add_food` | Add a reusable food with optional sourced nutritional profile. |
| `update_food` | Update a catalogue item without altering historical diary snapshots. |
| `record_food_intake` | Atomically record one or multiple foods in a meal, with optional `idempotency_key` retry protection. Items can name a library food by `food_ref` (unique alias/name). |
| `list_food_intake` | List active feeding entries with date bounds, status/food filters, and pagination. |
| `update_food_intake` | Correct an active feeding entry and deterministically recompute its nutrition from its snapshot. |
| `delete_food_intake` | Soft-delete (undo) a mistaken feeding entry. |
| `get_food_diary_summary` | Concise daily or date-range totals, verified/estimated split, coverage flags, refusals, and target comparison. |
| `get_nutrition_trends` | 7-day, 30-day, and custom-window trends, food acceptance/refusal rates, and optional chronologically aligned weights, medications, symptoms, and labs. |
| `set_nutrition_target` | Save or clear an explicit owner- or vet-entered daily calorie/nutrient target with provenance. |
| `get_food` / `resolve_food` | One food with aliases, conversions and versions / resolve an owner's name for a food without guessing. |
| `add_food_alias` / `remove_food_alias` | Household-wide or pet-scoped aliases. |
| `set_food_unit_conversion` / `remove_food_unit_conversion` | Explicit pouch/can/scoop/piece conversions (new catalogue version). |
| `set_pet_food_favorite` | Mark a pet's usual foods. |
| `list_bowls` / `upsert_bowl` | Bowls and their saved empty weights. |
| `open_feeding_session` / `add_feeding_measurement` / `close_feeding_session` | Weigh-in, checks/top-ups/spills, weigh-out. |
| `list_feeding_sessions` / `get_feeding_session` | Open or recent sessions with replayed totals. |
| `correct_feeding_session` / `reopen_feeding_session` / `cancel_feeding_session` | Corrections and undo. |

`add_clinical_case_update` also accepts an optional `linked_food_entry_id` to attach an active same-pet feeding record as evidence, and `get_vet_case_brief` includes a 30-day nutrition summary.

## Reusable food library

Owners define commonly fed products once and then log them by name or alias without re-entering label facts.

- **Aliases (`food_aliases`):** any language, case- and accent-insensitive. An alias can be household-wide or scoped to one pet ("her usual" means one food for Nori and nothing for Miso).
- **Explicit unit conversions (`food_unit_conversions`):** `1 pouch = 100 g`, `1 scoop = 12 g`, `1 can = 400 g`, each with an optional source. A pouch, can, scoop or piece is converted **only** when the owner saved that conversion; otherwise calories stay unknown (`incompatible_basis`) and `record_food_intake` returns a `conversion_warnings` item so the assistant can ask.
- **Resolved quantities:** every diary entry stores `resolved_amount`/`resolved_unit` (grams or ml) when an explicit conversion exists, e.g. half a 100 g pouch is stored as 0.5 pouch = 50 g.
- **Versions (`food_item_versions`):** changing nutrition, serving or conversion facts creates a new catalogue version. Diary entries store the version and the conversions they were calculated with, so a new label never changes past calculations; correcting an old entry recomputes from its own snapshot.
- **Per-pet favourites and recent foods (`pet_food_favorites`):** the Food tab quick-log list shows this pet's usual foods first, then recently logged foods. `list_foods` with `pet_id` returns the same ordering with `last_logged_on`.
- **Resolution (`resolve_food`, `food_ref`):** `unique` only for one exact match on name, brand + name, full name or alias. Several exact matches are `ambiguous`; partial matches are `needs_confirmation`; nothing is picked by guesswork.
- `nutrition_source_date` records when a label or source was read. Saving a food before nutrition is known is always allowed.

## Kitchen-scale weigh-in / weigh-out sessions

For an ordinary bowl and kitchen scale: weigh the empty bowl (or reuse its saved empty weight), add one identified food and weigh again, then later weigh bowl + leftovers before discarding them. Sessions persist across devices and conversations.

- **Bowls (`feeding_bowls`):** name, aliases, empty weight in grams with the server time it was weighed, optional assigned pet. Names and aliases are unique per household.
- **Sessions (`feeding_sessions`, `feeding_measurements`):** each session holds the pet, the food snapshot and catalogue version at the time it went into the bowl, the bowl, the tare (`fresh`, `saved_bowl` or `none` for net-only readings), original wording, provenance and optional `device_id`.
- **Readings** are explicitly gross (bowl + food) or net (food only). Gross needs a tare; a gross reading lighter than the bowl, negative/non-finite values, and any reading higher than can be in the bowl are rejected with a request to record a top-up, never clamped.
- **Arithmetic (replayed on every write):** offered = initial net + explicit top-ups; disappearance = offered − separately removed/spilled − leftover. Interim weighings only lower the maximum possible remaining food, so they never double count.
- **Estimate vs. measured facts:** measured offered, top-up, removed and leftover grams are stored on the session; the estimated eaten grams and calories are derived. Calories use the food's snapshot energy density only when known (estimated status, since evaporation and spills bias disappearance).
- **Attribution:** `single_pet` writes one diary entry (ate all / part / refused). `shared_unattributed` or `unknown` writes `consumed_unknown_amount` with the offered grams. Mixed foods record the total disappearance but leave per-food calories unknown rather than allocating by ratio.
- **Dating:** entries are dated on the day the food was offered (`fed_on`), including overnight sessions; open and close times are both kept.
- **Unclosed sessions never count as eaten.** `reopen_feeding_session` removes a closed session's diary entry; `cancel_feeding_session` abandons a session; `correct_feeding_session` fixes a reading, tare, attribution or date and recomputes the entry.
- **Resolution:** closing or measuring without `session_id` uses the single open session for that pet and/or bowl; several candidates return an error listing them.
- Retried MCP calls with the same `idempotency_key` return the original session.

## Bowl visits

A bowl visit records one approach to a bowl or feeder: `started_at`/`ended_at` (RFC 3339 with offset, from the source), the household `local_date`, who it was (`visitor`: `pet`, `other_animal`, `unknown`), the `outcome` (`ate`, `accessed_no_eating`, `could_not_access`, `left_without_trying`, `unknown`), `difficulty` (`none`, `some`, `marked`, `unknown`), and optional `access_delay_s` (arrival to reaching the food, e.g. a microchip lid opening), `eating_duration_s`, `access_attempts` and a plain-words `observation_note`.

- **Source-neutral.** The owner can report a visit in chat (`source_kind: manual`), or an external process the owner runs (a smart feeder log, a home camera plus a vision model) can send `source_kind: automated` with a `source_label` and identity `confidence`. Pet Health never stores video or images for visits and never calls a model for them.
- **Idempotent.** Automated sources send a stable `external_id`; re-sending updates the unreviewed visit. An owner's confirm/dispute is never overwritten and a deleted visit is never recreated.
- **Owner review.** The Food tab lists the last 14 days with *Looks right*, *Wrong* and *Delete*; MCP has `review_bowl_visit` (confirm, dispute, delete, restore). Disputed visits stay visible but are excluded from totals.
- **Summaries are about recorded days only.** `summarize_bowl_visits` and the Food tab count only the pet's own, non-disputed visits. Other-animal and unidentified visits are counted separately. A day with no visits is unknown, not a missed meal, and difficulty is an observation, never a diagnosis.
- Bowl visits are separate from weigh sessions: they say whether and how the pet ate, not how much.

## Web interface & veterinary sharing

- **Per-pet Food tab (`/app?pet={id}&view=food`):** Mobile-friendly HTMX interface with selected-day intake summary, coverage banner, historical date navigation, one-tap frequent-food logging (`Ate 1`, `Ate ½`, `Refused`), manual meal/refusal capture, inline correction, undo with one-tap restore, 7/30-day trends, a server-rendered SVG Weight vs. Recorded Daily Calorie Intake chart, owner/vet target management, and household catalogue management.
- **Unified timeline & `+ Record` menu:** Active feeding entries appear chronologically on the pet timeline alongside events, weights, medication doses, and labs; `+ Record → Food / meal` provides dialog capture from any tab.
- **Read-only vet share (`/share/{token}#nutrition`):** Authorized, expiring, revocable vet links display the 30-day nutrition and appetite summary, Weight vs. Recorded Calories chart, food acceptance table, and chronological feeding entries without exposing the household food catalogue or private documents.

## Remaining limitations

- No automatic calorie target calculation or medical nutrient prescription.
- No barcode lookup or paid third-party nutrition API integration.
- Private label photos, barcode lookup and smart-scale/Home Assistant integrations are future work (sessions already accept `device_id` and idempotency keys).
- Dedicated water-intake tracking and automated nutrition-label photo OCR remain future additions (assistants can read packaging photos client-side and call `add_food` with `nutrition_source`).
- Chronological alignment with weights, medications, symptoms, and labs shows temporal proximity only and never establishes causation or diagnosis.
