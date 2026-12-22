//! Issue #905: per-asset-type summary (count, active count, total valuation).
#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup() -> (Env, RegistryContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

fn register(
    env: &Env,
    client: &RegistryContractClient,
    admin: &Address,
    kind: &str,
    valuation: i128,
) -> u64 {
    client.register_asset(
        admin,
        &Address::generate(env),
        &String::from_str(env, "Asset"),
        &String::from_str(env, kind),
        &valuation,
    )
}

fn summary(env: &Env, client: &RegistryContractClient, kind: &str) -> (u64, u64, i128) {
    let s = client.get_type_summary(&String::from_str(env, kind));
    (s.asset_count, s.active_count, s.total_valuation)
}

#[test]
fn unknown_type_is_all_zeros() {
    let (env, client, _admin) = setup();
    assert_eq!(summary(&env, &client, "real_estate"), (0, 0, 0));
    assert_eq!(summary(&env, &client, "not_a_type"), (0, 0, 0));
}

#[test]
fn registration_is_counted_per_type() {
    let (env, client, admin) = setup();
    register(&env, &client, &admin, "real_estate", 1_000);
    register(&env, &client, &admin, "real_estate", 2_500);
    register(&env, &client, &admin, "invoice", 400);

    assert_eq!(summary(&env, &client, "real_estate"), (2, 2, 3_500));
    assert_eq!(summary(&env, &client, "invoice"), (1, 1, 400));
    assert_eq!(summary(&env, &client, "bond"), (0, 0, 0));
}

#[test]
fn deactivate_reactivate_and_revalue_keep_it_in_step() {
    let (env, client, admin) = setup();
    let a = register(&env, &client, &admin, "real_estate", 1_000);
    let b = register(&env, &client, &admin, "real_estate", 2_000);

    client.update_valuation(&admin, &a, &1_500);
    assert_eq!(summary(&env, &client, "real_estate"), (2, 2, 3_500));

    client.deactivate_asset(&admin, &b);
    assert_eq!(summary(&env, &client, "real_estate"), (2, 1, 1_500));
    // Idempotent: deactivating again changes nothing.
    client.deactivate_asset(&admin, &b);
    assert_eq!(summary(&env, &client, "real_estate"), (2, 1, 1_500));

    client.reactivate_asset(&admin, &b);
    assert_eq!(summary(&env, &client, "real_estate"), (2, 2, 3_500));
    client.reactivate_asset(&admin, &b);
    assert_eq!(summary(&env, &client, "real_estate"), (2, 2, 3_500));
}

#[test]
fn per_type_totals_add_up_to_tvl() {
    let (env, client, admin) = setup();
    register(&env, &client, &admin, "real_estate", 1_000);
    let inv = register(&env, &client, &admin, "invoice", 300);
    register(&env, &client, &admin, "commodity", 700);
    client.deactivate_asset(&admin, &inv);

    let mut sum = 0i128;
    for kind in [
        "real_estate",
        "invoice",
        "commodity",
        "bond",
        "equity",
        "fund",
    ] {
        sum += summary(&env, &client, kind).2;
    }
    assert_eq!(sum, client.total_value_locked());
    assert_eq!(sum, 1_700);
}

#[test]
fn a_type_from_before_the_upgrade_is_computed_then_backfilled() {
    let (env, client, admin) = setup();
    let a = register(&env, &client, &admin, "real_estate", 1_000);
    register(&env, &client, &admin, "real_estate", 2_000);
    // Simulate a deployment upgraded from VERSION 3, which kept no summary.
    env.as_contract(&client.address, || {
        env.storage()
            .persistent()
            .remove(&DataKey::TypeSummary(String::from_str(&env, "real_estate")));
    });

    // Without a stored summary the view computes it from the type's assets…
    assert_eq!(summary(&env, &client, "real_estate"), (2, 2, 3_000));
    // …and writes don't start a partial running total.
    client.deactivate_asset(&admin, &a);
    register(&env, &client, &admin, "real_estate", 500);
    assert_eq!(summary(&env, &client, "real_estate"), (3, 2, 2_500));
    let stored = env.as_contract(&client.address, || {
        env.storage()
            .persistent()
            .has(&DataKey::TypeSummary(String::from_str(&env, "real_estate")))
    });
    assert!(!stored, "a legacy type stays unsummarised until backfilled");

    // Backfill stores it; later writes keep it current.
    let backfilled = client.backfill_type_summary(&admin, &String::from_str(&env, "real_estate"));
    assert_eq!(
        (
            backfilled.asset_count,
            backfilled.active_count,
            backfilled.total_valuation
        ),
        (3, 2, 2_500)
    );
    client.reactivate_asset(&admin, &a);
    assert_eq!(summary(&env, &client, "real_estate"), (3, 3, 3_500));
}

#[test]
fn backfill_is_admin_only() {
    let (env, client, _admin) = setup();
    let other = Address::generate(&env);
    assert_eq!(
        client.try_backfill_type_summary(&other, &String::from_str(&env, "real_estate")),
        Err(Ok(soroban_sdk::Error::from(Error::Unauthorized)))
    );
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}
