#![cfg(test)]
//! `get_issuer_summary` (issue #910) and `is_initialized` (issue #912).

extern crate std;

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

fn register(env: &Env, client: &RegistryContractClient, issuer: &Address, valuation: i128) -> u64 {
    client.register_asset(
        issuer,
        &Address::generate(env),
        &String::from_str(env, "Asset"),
        &String::from_str(env, "real_estate"),
        &valuation,
    )
}

fn summary(asset_count: u64, active_count: u64, total_valuation: i128) -> IssuerSummary {
    IssuerSummary {
        asset_count,
        active_count,
        total_valuation,
    }
}

#[test]
fn an_issuer_with_no_assets_is_all_zeros() {
    let (env, client, _admin) = setup();
    assert_eq!(
        client.get_issuer_summary(&Address::generate(&env)),
        summary(0, 0, 0)
    );
}

#[test]
fn registration_is_counted_per_issuer() {
    let (env, client, _admin) = setup();
    let a = Address::generate(&env);
    let b = Address::generate(&env);
    register(&env, &client, &a, 1_000);
    register(&env, &client, &b, 250);
    register(&env, &client, &a, 500);

    assert_eq!(client.get_issuer_summary(&a), summary(2, 2, 1_500));
    assert_eq!(client.get_issuer_summary(&b), summary(1, 1, 250));
}

#[test]
fn deactivation_and_reactivation_move_the_active_totals() {
    let (env, client, admin) = setup();
    let a = Address::generate(&env);
    let first = register(&env, &client, &a, 1_000);
    register(&env, &client, &a, 500);

    client.deactivate_asset(&admin, &first);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 1, 500));
    // Deactivating again is a no-op and must not subtract twice.
    client.deactivate_asset(&admin, &first);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 1, 500));

    client.reactivate_asset(&admin, &first);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 2, 1_500));
    client.reactivate_asset(&admin, &first);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 2, 1_500));
}

#[test]
fn valuation_updates_adjust_the_issuer_total() {
    let (env, client, admin) = setup();
    let a = Address::generate(&env);
    let id = register(&env, &client, &a, 1_000);
    register(&env, &client, &a, 500);

    client.update_valuation(&admin, &id, &4_000);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 2, 4_500));
    client.update_valuation(&admin, &id, &0);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 2, 500));

    let oracle = Address::generate(&env);
    client.set_oracle(&admin, &Some(oracle.clone()));
    client.update_valuation_from_oracle(&oracle, &id, &750);
    assert_eq!(client.get_issuer_summary(&a), summary(2, 2, 1_250));
}

#[test]
fn issuer_totals_always_sum_to_total_value_locked() {
    let (env, client, admin) = setup();
    let issuers: std::vec::Vec<Address> = (0..3).map(|_| Address::generate(&env)).collect();
    let mut ids = std::vec::Vec::new();
    // A fixed sequence mixing every write path.
    for (i, v) in [100i128, 2_000, 30, 400, 5_000, 60].into_iter().enumerate() {
        ids.push(register(&env, &client, &issuers[i % 3], v));
    }
    client.deactivate_asset(&admin, &ids[1]);
    client.update_valuation(&admin, &ids[0], &900);
    client.update_valuation(&admin, &ids[4], &1);
    client.deactivate_asset(&admin, &ids[5]);
    client.reactivate_asset(&admin, &ids[1]);
    client.update_valuation(&admin, &ids[1], &7_000);

    let summed: i128 = issuers
        .iter()
        .map(|i| client.get_issuer_summary(i).total_valuation)
        .sum();
    let counted: u64 = issuers
        .iter()
        .map(|i| client.get_issuer_summary(i).active_count)
        .sum();
    let assets: u64 = issuers
        .iter()
        .map(|i| client.get_issuer_summary(i).asset_count)
        .sum();
    assert_eq!(summed, client.total_value_locked());
    assert_eq!(counted, client.active_count());
    assert_eq!(assets, client.asset_count());

    // And each issuer's total matches its own assets.
    for issuer in &issuers {
        let expected: i128 = client
            .get_assets_by_issuer(issuer)
            .iter()
            .filter(|e| e.active)
            .map(|e| e.valuation)
            .sum();
        assert_eq!(client.get_issuer_summary(issuer).total_valuation, expected);
    }
}

#[test]
fn a_rejected_valuation_update_leaves_the_summary_unchanged() {
    let (env, client, admin) = setup();
    let a = Address::generate(&env);
    let id = register(&env, &client, &a, 1_000);
    assert!(client.try_update_valuation(&admin, &id, &-1).is_err());
    assert_eq!(client.get_issuer_summary(&a), summary(1, 1, 1_000));
}

#[test]
fn is_initialized_tracks_initialize() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &id);
    assert!(!client.is_initialized());
    client.initialize(&Address::generate(&env));
    assert!(client.is_initialized());
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}
