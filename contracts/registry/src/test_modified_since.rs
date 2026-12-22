//! Issue #922: ledger-based incremental sync via `get_assets_modified_since`.
#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    Address, Env, String,
};
use std::vec::Vec as StdVec;

fn setup() -> (Env, RegistryContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(100);
    let id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

fn register(env: &Env, client: &RegistryContractClient, issuer: &Address) -> u64 {
    client.register_asset(
        issuer,
        &Address::generate(env),
        &String::from_str(env, "Asset"),
        &String::from_str(env, "real_estate"),
        &1_000,
    )
}

fn at(env: &Env, ledger: u32) {
    env.ledger().set_sequence_number(ledger);
}

/// `(id, modified_ledger)` pairs, in the order returned.
fn changes(
    client: &RegistryContractClient,
    since: u32,
    offset: u32,
    limit: u32,
) -> StdVec<(u64, u32)> {
    client
        .get_assets_modified_since(&since, &offset, &limit)
        .iter()
        .map(|c| (c.entry.id, c.modified_ledger))
        .collect()
}

#[test]
fn empty_registry_returns_nothing() {
    let (_env, client, _admin) = setup();
    assert!(changes(&client, 0, 0, 10).is_empty());
}

#[test]
fn registration_is_reported_at_its_ledger() {
    let (env, client, admin) = setup();
    at(&env, 110);
    let a = register(&env, &client, &admin);
    at(&env, 120);
    let b = register(&env, &client, &admin);

    assert_eq!(changes(&client, 0, 0, 10), [(a, 110), (b, 120)]);
    assert_eq!(changes(&client, 111, 0, 10), [(b, 120)]);
    // The bound is inclusive.
    assert_eq!(changes(&client, 120, 0, 10), [(b, 120)]);
    assert!(changes(&client, 121, 0, 10).is_empty());
    assert_eq!(client.get_asset_last_modified(&a), 110);
}

#[test]
fn every_kind_of_change_moves_the_asset_forward_once() {
    let (env, client, admin) = setup();
    at(&env, 110);
    let a = register(&env, &client, &admin);
    let b = register(&env, &client, &admin);
    let c = register(&env, &client, &admin);

    at(&env, 200);
    client.update_valuation(&admin, &a, &2_000);
    assert_eq!(changes(&client, 0, 0, 10), [(b, 110), (c, 110), (a, 200)]);
    assert_eq!(changes(&client, 150, 0, 10), [(a, 200)]);

    at(&env, 300);
    client.deactivate_asset(&admin, &b);
    assert_eq!(changes(&client, 150, 0, 10), [(a, 200), (b, 300)]);
    let latest = client.get_assets_modified_since(&300, &0, &10);
    assert!(
        !latest.get(0).unwrap().entry.active,
        "returns the stored entry"
    );

    at(&env, 400);
    client.reactivate_asset(&admin, &b);
    client.update_valuation(&admin, &c, &1_500);
    // Each asset appears once, at its latest change.
    assert_eq!(changes(&client, 0, 0, 10), [(a, 200), (b, 400), (c, 400)]);
    assert_eq!(client.get_asset_last_modified(&b), 400);
}

#[test]
fn idempotent_calls_do_not_count_as_changes() {
    let (env, client, admin) = setup();
    at(&env, 110);
    let a = register(&env, &client, &admin);
    at(&env, 200);
    // Already active: reactivate is a no-op and writes nothing.
    client.reactivate_asset(&admin, &a);
    assert_eq!(client.get_asset_last_modified(&a), 110);
    assert!(changes(&client, 111, 0, 10).is_empty());
}

#[test]
fn offset_and_limit_page_through_the_matches() {
    let (env, client, admin) = setup();
    let mut ids = StdVec::new();
    for i in 0..5u32 {
        at(&env, 110 + i);
        ids.push(register(&env, &client, &admin));
    }
    // Matches from ledger 111 on: ids[1..5].
    assert_eq!(changes(&client, 111, 0, 2), [(ids[1], 111), (ids[2], 112)]);
    assert_eq!(changes(&client, 111, 2, 2), [(ids[3], 113), (ids[4], 114)]);
    assert!(changes(&client, 111, 4, 2).is_empty());
    assert!(changes(&client, 111, 0, 0).is_empty());
    assert!(changes(&client, 0, u32::MAX, 10).is_empty());
}

#[test]
fn page_size_is_capped() {
    let (env, client, admin) = setup();
    // Enough assets that a full page plus the binary search over all of them
    // must still fit the per-invocation ledger-entry footprint.
    for _ in 0..(MAX_MODIFIED_PAGE_SIZE * 4 + 3) {
        register(&env, &client, &admin);
    }
    assert_eq!(
        client.get_assets_modified_since(&0, &0, &u32::MAX).len(),
        MAX_MODIFIED_PAGE_SIZE
    );
    assert_eq!(
        client
            .get_assets_modified_since(&0, &(MAX_MODIFIED_PAGE_SIZE * 4), &u32::MAX)
            .len(),
        3
    );
    // A page from the middle, after a search over all of the entries.
    assert_eq!(
        client
            .get_assets_modified_since(&0, &MAX_MODIFIED_PAGE_SIZE, &u32::MAX)
            .len(),
        MAX_MODIFIED_PAGE_SIZE
    );
}

#[test]
fn last_modified_of_unknown_asset_is_an_error() {
    let (_env, client, _admin) = setup();
    assert_eq!(
        client.try_get_asset_last_modified(&42),
        Err(Ok(soroban_sdk::Error::from(Error::AssetNotFound)))
    );
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}

#[test]
fn assets_from_before_the_upgrade_fall_back_to_created_at() {
    let (env, client, admin) = setup();
    at(&env, 110);
    let a = register(&env, &client, &admin);
    at(&env, 120);
    let b = register(&env, &client, &admin);
    // Simulate a deployment upgraded from VERSION 3, which wrote neither key.
    env.as_contract(&client.address, || {
        let storage = env.storage().persistent();
        storage.remove(&DataKey::ModOrder);
        storage.remove(&DataKey::LastModified(a));
        storage.remove(&DataKey::LastModified(b));
    });
    assert_eq!(changes(&client, 0, 0, 10), [(a, 110), (b, 120)]);
    assert_eq!(client.get_asset_last_modified(&a), 110);

    // The first write after the upgrade builds the order from the existing ids.
    at(&env, 200);
    client.update_valuation(&admin, &a, &1_200);
    assert_eq!(changes(&client, 0, 0, 10), [(b, 120), (a, 200)]);
    at(&env, 210);
    let c = register(&env, &client, &admin);
    assert_eq!(changes(&client, 121, 0, 10), [(a, 200), (c, 210)]);
}
