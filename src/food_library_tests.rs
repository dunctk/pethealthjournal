//! Acceptance tests (synthetic data only) for the reusable food library and
//! weigh-in / weigh-out feeding sessions.

use crate::{
    db,
    feeding_sessions::{
        self as fs, AddMeasurement, BowlInput, CloseSession, CorrectSession, FoodChoice,
        OpenSession, Reading, TareChoice,
    },
    food_library,
    nutrition::{self, FoodItemPatch, NewFoodIntakeItem, NewFoodItem, UnitConversion},
};
use chrono::Utc;
use sea_orm::DatabaseConnection;

struct Fixture {
    db: DatabaseConnection,
    hh: i64,
    actor: String,
    pet: i64,
    other_pet: i64,
    stranger_hh: i64,
    stranger_pet: i64,
}

async fn fixture() -> Fixture {
    let database = db::connect("sqlite::memory:").await.unwrap();
    db::migrate(&database).await.unwrap();
    // Migrations are idempotent on an existing database.
    db::migrate(&database).await.unwrap();
    let owner = db::create_account(&database, "lib@test.local", "Owner", "hash")
        .await
        .unwrap();
    let stranger = db::create_account(&database, "other@test.local", "Other", "hash")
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
    let other_pet = db::create_pet(
        &database,
        owner.household_id,
        &owner.audit_actor(),
        "Miso",
        "Cat",
        None,
        None,
    )
    .await
    .unwrap();
    let stranger_pet = db::create_pet(
        &database,
        stranger.household_id,
        &stranger.audit_actor(),
        "Rex",
        "Dog",
        None,
        None,
    )
    .await
    .unwrap();
    Fixture {
        db: database,
        hh: owner.household_id,
        actor: owner.audit_actor(),
        pet,
        other_pet,
        stranger_hh: stranger.household_id,
        stranger_pet,
    }
}

fn today() -> String {
    Utc::now().date_naive().format("%Y-%m-%d").to_string()
}

async fn renal_pouch(f: &Fixture) -> nutrition::FoodItem {
    nutrition::create_food(
        &f.db,
        f.hh,
        &f.actor,
        NewFoodItem {
            name: "Renal Pouch Chicken".into(),
            brand: Some("Synthetic Vet".into()),
            category: "prescription_diet".into(),
            nutrition_basis: Some("per_100g".into()),
            kcal_per_basis: Some(100.0),
            nutrition_confidence: "verified".into(),
            nutrition_source: Some("Pouch label".into()),
            nutrition_source_date: Some(today()),
            aliases: vec!["renal pouch".into(), "pollo renal".into()],
            unit_conversions: vec![UnitConversion {
                id: None,
                unit: "pouch".into(),
                amount: 100.0,
                base_unit: "g".into(),
                source: Some("label".into()),
            }],
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn log(f: &Fixture, pet: i64, item: NewFoodIntakeItem) -> nutrition::FoodDiaryEntry {
    nutrition::record_meal_entries(
        &f.db,
        f.hh,
        pet,
        &f.actor,
        "mcp",
        &today(),
        None,
        "date_only",
        None,
        None,
        vec![item],
    )
    .await
    .unwrap()
    .entries
    .remove(0)
}

#[tokio::test]
async fn half_pouch_by_alias_resolves_to_grams_and_calories() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    assert_eq!(food.version, 1);
    assert_eq!(food.aliases.len(), 2);
    assert_eq!(food.unit_conversions.len(), 1);

    // "She ate half a pouch of the renal pouch" — alias resolves uniquely.
    let res = food_library::resolve_food(&f.db, f.hh, "Pollo Renal", Some(f.pet))
        .await
        .unwrap();
    assert_eq!(res.status, "unique");
    let id = res.food.unwrap().id;
    let entry = log(
        &f,
        f.pet,
        NewFoodIntakeItem {
            food_item_id: Some(id),
            intake_status: "consumed_partial".into(),
            consumed_amount: Some(0.5),
            consumed_unit: Some("pouch".into()),
            original_wording: "she ate half a pouch of her renal food".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(entry.resolved_amount, Some(50.0));
    assert_eq!(entry.resolved_unit.as_deref(), Some("g"));
    assert_eq!(entry.computed_kcal, Some(50.0));
    assert_eq!(entry.calculation_status, "computed");
    assert_eq!(entry.food_item_version, Some(1));
    assert!(
        entry.amount_label().contains("= 50 g"),
        "{}",
        entry.amount_label()
    );

    // Repeat by alias without re-entering any product facts.
    let again = food_library::resolve_food(&f.db, f.hh, "renal pouch", None)
        .await
        .unwrap();
    assert_eq!(again.food.unwrap().id, id);

    // Unknown portion stays unknown.
    let unknown = log(
        &f,
        f.pet,
        NewFoodIntakeItem {
            food_item_id: Some(id),
            intake_status: "consumed_unknown_amount".into(),
            original_wording: "ate some".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(unknown.computed_kcal, None);
    assert_eq!(unknown.resolved_amount, None);

    // A unit without an explicit conversion is never assumed.
    let can = log(
        &f,
        f.pet,
        NewFoodIntakeItem {
            food_item_id: Some(id),
            intake_status: "consumed_all".into(),
            consumed_amount: Some(1.0),
            consumed_unit: Some("can".into()),
            original_wording: "a can".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(can.computed_kcal, None);
    assert_eq!(can.calculation_status, "incompatible_basis");
    assert_eq!(can.resolved_amount, None);
}

#[tokio::test]
async fn known_amount_with_unknown_energy_keeps_calories_unknown() {
    let f = fixture().await;
    let food = nutrition::create_food(
        &f.db,
        f.hh,
        &f.actor,
        NewFoodItem {
            name: "New Kibble".into(),
            category: "commercial_dry".into(),
            unit_conversions: vec![UnitConversion {
                id: None,
                unit: "scoop".into(),
                amount: 12.0,
                base_unit: "g".into(),
                source: Some("weighed".into()),
            }],
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let entry = log(
        &f,
        f.pet,
        NewFoodIntakeItem {
            food_item_id: Some(food.id),
            intake_status: "consumed_all".into(),
            consumed_amount: Some(2.0),
            consumed_unit: Some("scoops".into()),
            original_wording: "two scoops".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(entry.resolved_amount, Some(24.0));
    assert_eq!(entry.computed_kcal, None);
    assert_eq!(entry.calculation_status, "unknown_nutrition");
}

#[tokio::test]
async fn ambiguous_and_pet_scoped_aliases_require_selection() {
    let f = fixture().await;
    let a = renal_pouch(&f).await;
    let b = nutrition::create_food(
        &f.db,
        f.hh,
        &f.actor,
        NewFoodItem {
            name: "Senior Pate".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    food_library::add_alias(&f.db, f.hh, &f.actor, a.id, "wet food", None, None)
        .await
        .unwrap();
    food_library::add_alias(&f.db, f.hh, &f.actor, b.id, "Wet Food", None, Some("en"))
        .await
        .unwrap();
    let res = food_library::resolve_food(&f.db, f.hh, "wet food", Some(f.pet))
        .await
        .unwrap();
    assert_eq!(res.status, "ambiguous");
    assert!(res.food.is_none());
    assert_eq!(res.candidates.len(), 2);

    // Partial matches are suggestions only.
    let partial = food_library::resolve_food(&f.db, f.hh, "senior", None)
        .await
        .unwrap();
    assert_eq!(partial.status, "needs_confirmation");
    assert!(partial.food.is_none());

    // "her usual" means the renal pouch for Nori only.
    food_library::add_alias(&f.db, f.hh, &f.actor, a.id, "her usual", Some(f.pet), None)
        .await
        .unwrap();
    let nori = food_library::resolve_food(&f.db, f.hh, "her usual", Some(f.pet))
        .await
        .unwrap();
    assert_eq!(nori.status, "unique");
    let miso = food_library::resolve_food(&f.db, f.hh, "her usual", Some(f.other_pet))
        .await
        .unwrap();
    assert_eq!(miso.status, "not_found");

    // Adding the same alias twice is idempotent.
    let again = food_library::add_alias(
        &f.db,
        f.hh,
        &f.actor,
        a.id,
        "Her  Usual!",
        Some(f.pet),
        None,
    )
    .await
    .unwrap();
    assert_eq!(again.pet_id, Some(f.pet));
    assert_eq!(
        nutrition::get_food(&f.db, f.hh, a.id)
            .await
            .unwrap()
            .unwrap()
            .aliases
            .len(),
        4
    );

    // Per-pet favourites sort first for that pet only.
    food_library::set_pet_favorite(&f.db, f.hh, &f.actor, f.pet, b.id, true)
        .await
        .unwrap();
    let nori_foods = food_library::list_pet_foods(&f.db, f.hh, f.pet, 10)
        .await
        .unwrap();
    assert_eq!(nori_foods[0].food.id, b.id);
    assert!(nori_foods[0].pet_favorite);
    let miso_foods = food_library::list_pet_foods(&f.db, f.hh, f.other_pet, 10)
        .await
        .unwrap();
    assert!(miso_foods.iter().all(|c| !c.pet_favorite));
}

#[tokio::test]
async fn changed_labels_create_versions_without_rewriting_history() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    let before = log(
        &f,
        f.pet,
        NewFoodIntakeItem {
            food_item_id: Some(food.id),
            intake_status: "consumed_all".into(),
            consumed_amount: Some(1.0),
            consumed_unit: Some("pouch".into()),
            original_wording: "one pouch".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(before.computed_kcal, Some(100.0));

    // New label: smaller pouch, new recipe.
    food_library::set_conversion(
        &f.db,
        f.hh,
        &f.actor,
        food.id,
        UnitConversion {
            id: None,
            unit: "pouch".into(),
            amount: 85.0,
            base_unit: "g".into(),
            source: Some("new label".into()),
        },
    )
    .await
    .unwrap();
    let updated = nutrition::update_food(
        &f.db,
        f.hh,
        &f.actor,
        food.id,
        FoodItemPatch {
            kcal_per_basis: Some(Some(120.0)),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(updated.version, 3);
    // Favourite toggles are not new versions.
    let fav = nutrition::update_food(
        &f.db,
        f.hh,
        &f.actor,
        food.id,
        FoodItemPatch {
            is_favorite: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(fav.version, 3);
    let versions = food_library::list_versions(&f.db, f.hh, food.id, 10)
        .await
        .unwrap();
    assert_eq!(
        versions.iter().map(|v| v.version).collect::<Vec<_>>(),
        vec![3, 2, 1]
    );

    let old = nutrition::get_food_entry(&f.db, f.hh, before.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old.computed_kcal, Some(100.0));
    assert_eq!(old.resolved_amount, Some(100.0));
    assert_eq!(old.food_item_version, Some(1));
    // Correcting the old entry recomputes from its own snapshot (100 g pouch).
    let corrected = nutrition::update_food_entry(
        &f.db,
        f.hh,
        &f.actor,
        before.id,
        nutrition::FoodIntakePatch {
            intake_status: Some("consumed_partial".into()),
            consumed_amount: Some(Some(0.5)),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(corrected.computed_kcal, Some(50.0));
    assert_eq!(corrected.resolved_amount, Some(50.0));

    let after = log(
        &f,
        f.pet,
        NewFoodIntakeItem {
            food_item_id: Some(food.id),
            intake_status: "consumed_all".into(),
            consumed_amount: Some(1.0),
            consumed_unit: Some("pouch".into()),
            original_wording: "one pouch".into(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(after.resolved_amount, Some(85.0));
    assert_eq!(after.computed_kcal, Some(102.0));
    assert_eq!(after.food_item_version, Some(3));
}

#[tokio::test]
async fn library_is_household_private() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    let res = food_library::resolve_food(&f.db, f.stranger_hh, "renal pouch", None)
        .await
        .unwrap();
    assert_eq!(res.status, "not_found");
    assert!(
        food_library::add_alias(&f.db, f.stranger_hh, "x", food.id, "stolen", None, None)
            .await
            .is_err()
    );
    assert!(
        food_library::set_pet_favorite(&f.db, f.stranger_hh, "x", f.stranger_pet, food.id, true)
            .await
            .is_err()
    );
    assert!(
        food_library::set_pet_favorite(&f.db, f.hh, &f.actor, f.stranger_pet, food.id, true)
            .await
            .is_err()
    );
    assert!(
        food_library::set_conversion(
            &f.db,
            f.stranger_hh,
            "x",
            food.id,
            UnitConversion {
                id: None,
                unit: "can".into(),
                amount: 1.0,
                base_unit: "g".into(),
                source: None
            },
        )
        .await
        .is_err()
    );
    let alias_id = food.aliases[0].id;
    assert!(
        food_library::remove_alias(&f.db, f.stranger_hh, "x", alias_id)
            .await
            .unwrap()
            .is_none()
    );
    let conv_id = food.unit_conversions[0].id.unwrap();
    assert!(
        food_library::remove_conversion(&f.db, f.stranger_hh, "x", conv_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        food_library::list_versions(&f.db, f.stranger_hh, food.id, 5)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        food_library::resolve_food(&f.db, f.stranger_hh, "x", Some(f.pet))
            .await
            .is_err()
    );
}

// ---------------------------------------------------------------------------
// Weigh sessions
// ---------------------------------------------------------------------------

fn open_input(f: &Fixture, food_id: i64, tare: TareChoice, initial: Reading) -> OpenSession {
    OpenSession {
        pet_id: f.pet,
        bowl_id: None,
        bowl_ref: Some("blue bowl".into()),
        food: FoodChoice {
            food_item_id: Some(food_id),
            ..Default::default()
        },
        tare,
        save_tare_to_bowl: false,
        initial,
        fed_on: None,
        observed_at: None,
        original_wording: "Put the renal food in the blue bowl".into(),
        source: "mcp".into(),
        device_id: None,
        idempotency_key: None,
    }
}

fn close_input(leftover: Reading) -> CloseSession {
    CloseSession {
        leftover,
        disposition: "discarded".into(),
        attribution: "single_pet".into(),
        observed_at: None,
        original_wording: Some("Weighed the leftovers and threw them out".into()),
        notes: None,
        device_id: None,
        idempotency_key: None,
    }
}

async fn blue_bowl(f: &Fixture) -> fs::Bowl {
    fs::upsert_bowl(
        &f.db,
        f.hh,
        &f.actor,
        None,
        BowlInput {
            name: Some("Blue bowl".into()),
            aliases: Some(vec!["cuenco azul".into()]),
            ..Default::default()
        },
    )
    .await
    .unwrap()
}

async fn active_entries(f: &Fixture, pet: i64) -> Vec<nutrition::FoodDiaryEntry> {
    nutrition::list_food_entries(
        &f.db,
        f.hh,
        pet,
        nutrition::FoodEntryFilter {
            limit: 100,
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .items
}

#[tokio::test]
async fn weigh_session_acceptance_85_offered_55_eaten_55_kcal() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    let bowl = blue_bowl(&f).await;

    let mut input = open_input(
        &f,
        food.id,
        TareChoice::Fresh(125.0),
        Reading {
            gross_g: Some(210.0),
            net_g: None,
        },
    );
    input.save_tare_to_bowl = true;
    input.idempotency_key = Some("open-1".into());
    let view = fs::open_session(&f.db, f.hh, &f.actor, input.clone())
        .await
        .unwrap();
    assert_eq!(view.session.status, "open");
    assert_eq!(view.totals.as_ref().unwrap().offered_g, 85.0);
    // Retried open does not create a second session.
    let retry = fs::open_session(&f.db, f.hh, &f.actor, input)
        .await
        .unwrap();
    assert_eq!(retry.session.id, view.session.id);
    assert_eq!(
        fs::list_sessions(&f.db, f.hh, Some(f.pet), Some("open"), 10)
            .await
            .unwrap()
            .len(),
        1
    );
    // The saved tare is stored on the bowl.
    let saved = fs::get_bowl(&f.db, f.hh, bowl.id).await.unwrap().unwrap();
    assert_eq!(saved.empty_weight_g, Some(125.0));
    assert!(saved.empty_weight_measured_at.is_some());

    // An open session is not consumption.
    assert!(active_entries(&f, f.pet).await.is_empty());

    // Close by pet alone (unique open session); no need to repeat food or tare.
    let session = fs::resolve_open_session(&f.db, f.hh, None, Some(f.pet), None, None)
        .await
        .unwrap();
    let mut close = close_input(Reading {
        gross_g: Some(155.0),
        net_g: None,
    });
    close.idempotency_key = Some("close-1".into());
    let closed = fs::close_session(&f.db, f.hh, &f.actor, &session, close.clone())
        .await
        .unwrap();
    let s = &closed.session;
    assert_eq!(s.status, "closed");
    assert_eq!(s.offered_g, Some(85.0));
    assert_eq!(s.leftover_g, Some(30.0));
    assert_eq!(s.disappearance_g, Some(55.0));
    assert_eq!(s.estimated_eaten_g, Some(55.0));
    assert_eq!(s.estimated_kcal, Some(55.0));
    assert_eq!(s.leftover_disposition.as_deref(), Some("discarded"));
    // Retried close returns the same result.
    let again = fs::close_session(&f.db, f.hh, &f.actor, &session, close)
        .await
        .unwrap();
    assert_eq!(again.diary_entry_ids, closed.diary_entry_ids);

    let entries = active_entries(&f, f.pet).await;
    assert_eq!(entries.len(), 1);
    let e = &entries[0];
    assert_eq!(e.feeding_session_id, Some(s.id));
    assert_eq!(e.intake_status, "consumed_partial");
    assert_eq!(e.offered_amount, Some(85.0));
    assert_eq!(e.consumed_amount, Some(55.0));
    assert_eq!(e.computed_kcal, Some(55.0));
    assert_eq!(e.calculation_status, "estimated");
    assert_eq!(e.fed_on, today());
    assert!(e.original_wording.contains("blue bowl"));

    // A second session in a "separate chat": remembered tare + aliases.
    let second = fs::open_session(
        &f.db,
        f.hh,
        &f.actor,
        OpenSession {
            bowl_ref: Some("Cuenco Azul".into()),
            food: FoodChoice {
                food_ref: Some("pollo renal".into()),
                ..Default::default()
            },
            ..open_input(
                &f,
                food.id,
                TareChoice::SavedBowl,
                Reading {
                    gross_g: Some(225.0),
                    net_g: None,
                },
            )
        },
    )
    .await
    .unwrap();
    assert_eq!(second.session.tare_source, "saved_bowl");
    assert_eq!(second.totals.as_ref().unwrap().offered_g, 100.0);
    // Interim weighing does not double count.
    let after_check = fs::add_measurement(
        &f.db,
        f.hh,
        &f.actor,
        &second.session,
        AddMeasurement {
            kind: "interim".into(),
            reading: Reading {
                gross_g: Some(180.0),
                net_g: None,
            },
            amount_g: None,
            before: Reading::default(),
            food: FoodChoice::default(),
            observed_at: None,
            original_wording: None,
            notes: None,
            device_id: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(after_check.totals.as_ref().unwrap().max_in_bowl_g, 55.0);
    let s2 = fs::resolve_open_session(&f.db, f.hh, None, None, None, Some("blue bowl"))
        .await
        .unwrap();
    let closed2 = fs::close_session(
        &f.db,
        f.hh,
        &f.actor,
        &s2,
        close_input(Reading {
            gross_g: Some(145.0),
            net_g: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(closed2.session.disappearance_g, Some(80.0));
    assert_eq!(closed2.session.estimated_kcal, Some(80.0));
}

#[tokio::test]
async fn weigh_session_validation_corrections_and_undo() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    blue_bowl(&f).await;

    // Gross readings without any tare are rejected; saved tare without one too.
    assert!(
        fs::open_session(
            &f.db,
            f.hh,
            &f.actor,
            open_input(
                &f,
                food.id,
                TareChoice::None,
                Reading {
                    gross_g: Some(210.0),
                    net_g: None
                }
            )
        )
        .await
        .is_err()
    );
    assert!(
        fs::open_session(
            &f.db,
            f.hh,
            &f.actor,
            open_input(
                &f,
                food.id,
                TareChoice::SavedBowl,
                Reading {
                    gross_g: Some(210.0),
                    net_g: None
                }
            )
        )
        .await
        .is_err()
    );
    assert!(
        fs::open_session(
            &f.db,
            f.hh,
            &f.actor,
            open_input(
                &f,
                food.id,
                TareChoice::Fresh(125.0),
                Reading {
                    gross_g: Some(100.0),
                    net_g: None
                }
            )
        )
        .await
        .is_err()
    );
    assert!(
        fs::open_session(
            &f.db,
            f.hh,
            &f.actor,
            open_input(
                &f,
                food.id,
                TareChoice::Fresh(-1.0),
                Reading {
                    gross_g: Some(210.0),
                    net_g: None
                }
            )
        )
        .await
        .is_err()
    );

    // Net-only session (scale zeroed with bowl on it).
    let view = fs::open_session(
        &f.db,
        f.hh,
        &f.actor,
        open_input(
            &f,
            food.id,
            TareChoice::None,
            Reading {
                gross_g: None,
                net_g: Some(85.0),
            },
        ),
    )
    .await
    .unwrap();
    let session = view.session.clone();
    // Leftover heavier than possible → ask about top-ups.
    let err = fs::close_session(
        &f.db,
        f.hh,
        &f.actor,
        &session,
        close_input(Reading {
            gross_g: None,
            net_g: Some(90.0),
        }),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(err.contains("top_up"), "{err}");
    // A gross leftover needs a tare this session doesn't have.
    assert!(
        fs::close_session(
            &f.db,
            f.hh,
            &f.actor,
            &session,
            close_input(Reading {
                gross_g: Some(150.0),
                net_g: None
            })
        )
        .await
        .is_err()
    );
    // Explicit top-up of 20 g then close.
    fs::add_measurement(
        &f.db,
        f.hh,
        &f.actor,
        &session,
        AddMeasurement {
            kind: "top_up".into(),
            reading: Reading::default(),
            amount_g: Some(20.0),
            before: Reading::default(),
            food: FoodChoice::default(),
            observed_at: None,
            original_wording: Some("added 20 g more".into()),
            notes: None,
            device_id: None,
            idempotency_key: None,
        },
    )
    .await
    .unwrap();
    let closed = fs::close_session(
        &f.db,
        f.hh,
        &f.actor,
        &session,
        close_input(Reading {
            gross_g: None,
            net_g: Some(90.0),
        }),
    )
    .await
    .unwrap();
    assert_eq!(closed.session.offered_g, Some(105.0));
    assert_eq!(closed.session.disappearance_g, Some(15.0));
    let first_entry = closed.diary_entry_ids[0];

    // Owner correction: the leftover was actually 95 g.
    let final_id = closed
        .measurements
        .iter()
        .find(|m| m.kind == "final")
        .unwrap()
        .id;
    let corrected = fs::correct_session(
        &f.db,
        f.hh,
        &f.actor,
        session.id,
        CorrectSession {
            measurement_id: Some(final_id),
            reading: Some(Reading {
                gross_g: None,
                net_g: Some(95.0),
            }),
            reason: Some("misread the scale".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(corrected.session.disappearance_g, Some(10.0));
    assert_ne!(corrected.diary_entry_ids, vec![first_entry]);
    let entries = active_entries(&f, f.pet).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].consumed_amount, Some(10.0));
    // An impossible correction is rejected and changes nothing.
    assert!(
        fs::correct_session(
            &f.db,
            f.hh,
            &f.actor,
            session.id,
            CorrectSession {
                measurement_id: Some(final_id),
                reading: Some(Reading {
                    gross_g: None,
                    net_g: Some(500.0)
                }),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    // Shared bowl: intake becomes unknown, never assumed.
    let shared = fs::correct_session(
        &f.db,
        f.hh,
        &f.actor,
        session.id,
        CorrectSession {
            attribution: Some("shared_unattributed".into()),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(shared.session.estimated_eaten_g, None);
    assert_eq!(shared.session.estimated_kcal, None);
    let entries = active_entries(&f, f.pet).await;
    assert_eq!(entries[0].intake_status, "consumed_unknown_amount");
    assert_eq!(entries[0].computed_kcal, None);

    // Reopen removes the diary entry; cancel leaves nothing eaten.
    let reopened = fs::reopen_session(&f.db, f.hh, &f.actor, session.id)
        .await
        .unwrap();
    assert_eq!(reopened.session.status, "open");
    assert!(active_entries(&f, f.pet).await.is_empty());
    let cancelled = fs::cancel_session(&f.db, f.hh, &f.actor, session.id, Some("test"))
        .await
        .unwrap();
    assert_eq!(cancelled.session.status, "cancelled");
    assert!(active_entries(&f, f.pet).await.is_empty());
}

#[tokio::test]
async fn multiple_open_sessions_need_selection_and_households_are_isolated() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    let bowl = blue_bowl(&f).await;
    let green = fs::upsert_bowl(
        &f.db,
        f.hh,
        &f.actor,
        None,
        BowlInput {
            name: Some("Green bowl".into()),
            empty_weight_g: Some(Some(100.0)),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    // Bowl names/aliases must be unique.
    assert!(
        fs::upsert_bowl(
            &f.db,
            f.hh,
            &f.actor,
            None,
            BowlInput {
                name: Some("Cuenco azul".into()),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    fs::open_session(
        &f.db,
        f.hh,
        &f.actor,
        open_input(
            &f,
            food.id,
            TareChoice::Fresh(125.0),
            Reading {
                gross_g: Some(200.0),
                net_g: None,
            },
        ),
    )
    .await
    .unwrap();
    let mut second = open_input(
        &f,
        food.id,
        TareChoice::SavedBowl,
        Reading {
            gross_g: Some(160.0),
            net_g: None,
        },
    );
    second.bowl_ref = Some("green bowl".into());
    fs::open_session(&f.db, f.hh, &f.actor, second)
        .await
        .unwrap();
    let err = fs::resolve_open_session(&f.db, f.hh, None, Some(f.pet), None, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("Several open sessions"), "{err}");
    let by_bowl = fs::resolve_open_session(&f.db, f.hh, None, Some(f.pet), Some(green.id), None)
        .await
        .unwrap();
    assert_eq!(by_bowl.bowl_id, Some(green.id));

    // Another household cannot see or touch any of it.
    assert!(
        fs::list_bowls(&f.db, f.stranger_hh, true)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        fs::list_sessions(&f.db, f.stranger_hh, None, Some("any"), 10)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        fs::resolve_open_session(&f.db, f.stranger_hh, Some(by_bowl.id), None, None, None)
            .await
            .is_err()
    );
    assert!(
        fs::resolve_bowl(&f.db, f.stranger_hh, Some(bowl.id), None)
            .await
            .is_err()
    );
    assert!(
        fs::reopen_session(&f.db, f.stranger_hh, "x", by_bowl.id)
            .await
            .is_err()
    );
    assert!(
        fs::cancel_session(&f.db, f.stranger_hh, "x", by_bowl.id, None)
            .await
            .is_err()
    );
    assert!(
        fs::correct_session(
            &f.db,
            f.stranger_hh,
            "x",
            by_bowl.id,
            CorrectSession {
                tare_g: Some(1.0),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );
    let mut stolen = open_input(
        &f,
        food.id,
        TareChoice::None,
        Reading {
            gross_g: None,
            net_g: Some(50.0),
        },
    );
    stolen.pet_id = f.stranger_pet;
    stolen.bowl_ref = None;
    assert!(
        fs::open_session(&f.db, f.stranger_hh, "x", stolen)
            .await
            .is_err(),
        "other household's food"
    );
    assert!(
        fs::upsert_bowl(
            &f.db,
            f.stranger_hh,
            "x",
            Some(bowl.id),
            BowlInput {
                name: Some("mine".into()),
                ..Default::default()
            }
        )
        .await
        .is_err()
    );

    // Deleting a pet removes its sessions and unassigns nothing else.
    let removed = db::delete_pet(&f.db, f.hh, &f.actor, f.pet)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(removed.removed.get("feeding_sessions"), Some(&2));
    assert!(
        fs::list_sessions(&f.db, f.hh, None, Some("any"), 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn session_keeps_food_snapshot_from_when_it_went_into_the_bowl() {
    let f = fixture().await;
    let food = renal_pouch(&f).await;
    blue_bowl(&f).await;
    let view = fs::open_session(
        &f.db,
        f.hh,
        &f.actor,
        open_input(
            &f,
            food.id,
            TareChoice::Fresh(125.0),
            Reading {
                gross_g: Some(225.0),
                net_g: None,
            },
        ),
    )
    .await
    .unwrap();
    nutrition::update_food(
        &f.db,
        f.hh,
        &f.actor,
        food.id,
        FoodItemPatch {
            kcal_per_basis: Some(Some(200.0)),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let closed = fs::close_session(
        &f.db,
        f.hh,
        &f.actor,
        &view.session,
        close_input(Reading {
            gross_g: Some(175.0),
            net_g: None,
        }),
    )
    .await
    .unwrap();
    assert_eq!(closed.session.estimated_kcal, Some(50.0));
    let entry = &active_entries(&f, f.pet).await[0];
    assert_eq!(entry.food_item_version, Some(1));
    assert_eq!(entry.snapshot.kcal_per_basis, Some(100.0));
}

#[tokio::test]
async fn web_htmx_library_and_weigh_session_flow() {
    use axum::{
        body::{Body, to_bytes},
        http::{Request, StatusCode, header},
    };
    use std::sync::Arc;
    use tower::ServiceExt;

    let tmp = tempfile::tempdir().unwrap();
    let config = crate::ocr::tests::test_config(tmp.path());
    let f = fixture().await;
    let user = db::create_account(&f.db, "web-lib@test.local", "Owner", "hash")
        .await
        .unwrap();
    let session = db::create_session(&f.db, user.id).await.unwrap();
    let pet = db::create_pet(
        &f.db,
        user.household_id,
        &user.audit_actor(),
        "Luna",
        "Cat",
        None,
        None,
    )
    .await
    .unwrap();
    let state = crate::AppState {
        db: f.db.clone(),
        agent: Arc::new(crate::agent::CaptureAgent::new(&config)),
        chat: Arc::new(crate::agent::ChatAgent::new(&config)),
        mailer: Arc::new(crate::email::Mailer::Disabled),
        files: Arc::new(crate::storage::FileStore::from_config(&config).unwrap()),
        config: Arc::new(config),
    };
    let app = crate::web::router(state);
    let cookie = format!("pethealth_session={session}");
    let post = |path: String, body: String| {
        Request::post(path)
            .header(header::COOKIE, &cookie)
            .header(header::ORIGIN, "http://localhost:3000")
            .header(header::HOST, "localhost:3000")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("hx-request", "true")
            .body(Body::from(body))
            .unwrap()
    };
    async fn html(res: axum::response::Response) -> String {
        assert_eq!(res.status(), StatusCode::OK);
        String::from_utf8(to_bytes(res.into_body(), 4_000_000).await.unwrap().to_vec()).unwrap()
    }

    // Add a food with alias and pouch conversion.
    let page = html(app.clone().oneshot(post("/food/catalogue".into(), format!(
        "pet_id={pet}&name=Renal+Mousse&category=prescription_diet&nutrition_basis=per_100g&kcal_per_basis=100&nutrition_confidence=verified&nutrition_source=label&aliases=mousse,+renal+tray&conversion_unit=tray&conversion_amount=100&conversion_base_unit=g"
    ))).await.unwrap()).await;
    assert!(
        page.contains("Also called: mousse, renal tray"),
        "aliases shown"
    );
    assert!(page.contains("1 tray = 100 g"));
    let food = nutrition::list_foods(&f.db, user.household_id, None, None, false, false, 5)
        .await
        .unwrap()
        .remove(0);

    // Pet favourite toggle and an extra alias.
    let page = html(
        app.clone()
            .oneshot(post(
                format!("/food/catalogue/{}/pet-favorite", food.id),
                format!("pet_id={pet}"),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(
        page.contains("Added to Luna’s usual foods")
            || page.contains("Added to Luna&#x27;s usual foods")
            || page.contains("usual foods")
    );
    let page = html(
        app.clone()
            .oneshot(post(
                format!("/food/catalogue/{}/aliases", food.id),
                format!("pet_id={pet}&alias=her+usual&pet_scoped=1"),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(page.contains("her usual (one pet)"));
    // Bad conversion shows an error, not a crash.
    let page = html(
        app.clone()
            .oneshot(post(
                format!("/food/catalogue/{}/conversions", food.id),
                format!("pet_id={pet}&unit=g&amount=5&base_unit=g"),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(page.contains("auth-error"));

    // Bowl, then a weigh session opened, checked and closed.
    html(
        app.clone()
            .oneshot(post(
                "/food/bowls".into(),
                format!("pet_id={pet}&name=White+bowl&empty_weight_g=125&assign_to_pet=1"),
            ))
            .await
            .unwrap(),
    )
    .await;
    let bowl = fs::list_bowls(&f.db, user.household_id, false)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(bowl.assigned_pet_id, Some(pet));
    let page = html(app.clone().oneshot(post("/food/sessions".into(), format!(
        "pet_id={pet}&food_item_id={}&bowl_id={}&tare_mode=saved&weight_g=210&reading_mode=gross", food.id, bowl.id
    ))).await.unwrap()).await;
    assert!(page.contains("Open #"), "open session listed");
    assert!(page.contains("Nothing counts as eaten"));
    let sid = fs::list_sessions(&f.db, user.household_id, Some(pet), Some("open"), 5)
        .await
        .unwrap()[0]
        .session
        .id;
    let page = html(
        app.clone()
            .oneshot(post(
                format!("/food/sessions/{sid}/measure"),
                format!("pet_id={pet}&kind=interim&weight_g=300&reading_mode=gross"),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(page.contains("top_up"), "unexplained increase rejected");
    let page = html(app.clone().oneshot(post(format!("/food/sessions/{sid}/close"), format!(
        "pet_id={pet}&weight_g=155&reading_mode=gross&disposition=discarded&attribution=single_pet"
    ))).await.unwrap()).await;
    assert!(page.contains("~55 g eaten (est.)"), "summary shown");
    assert!(page.contains("~55 kcal"));
    assert!(page.contains("Reopen"));

    // Undo via reopen, then cancel.
    let page = html(
        app.clone()
            .oneshot(post(
                format!("/food/sessions/{sid}/reopen"),
                format!("pet_id={pet}"),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(page.contains("Reopened session"));
    let page = html(
        app.clone()
            .oneshot(post(
                format!("/food/sessions/{sid}/cancel"),
                format!("pet_id={pet}"),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert!(page.contains("nothing recorded as eaten"));

    // Another household's pet id is rejected.
    let res = app
        .clone()
        .oneshot(post(
            "/food/bowls".into(),
            format!("pet_id={}&name=Hack", f.pet),
        ))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
