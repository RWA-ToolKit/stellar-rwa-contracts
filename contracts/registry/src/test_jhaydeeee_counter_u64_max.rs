//! #886: registry behaviour with the asset counter at `u64::MAX`.
//!
//! The counter is forced via direct instance-storage write. Actual behaviour:
//! `get_all_assets` computes `counter + 1` unguarded, so with the counter at
//! `u64::MAX` it overflows and the call fails (the release profile sets
//! `overflow-checks = true`). `get_assets_page` uses saturating math and
//! returns an empty page. This test documents the gap vs. the issue's hope
//! that `get_all_assets` would not panic.
#![cfg(test)]
use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env};

fn setup_max() -> (Env, RegistryContractClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    env.as_contract(&contract_id, || {
        env.storage().instance().set(&DataKey::Counter, &u64::MAX);
    });
    (env, client)
}

#[test]
fn test_asset_count_reports_u64_max() {
    let (_env, client) = setup_max();
    assert_eq!(client.asset_count(), u64::MAX);
}

#[test]
fn test_get_all_assets_counter_u64_max_overflows() {
    let (_env, client) = setup_max();
    // Unguarded `counter + 1` overflows (documented gap, see module docs).
    assert!(client.try_get_all_assets(&1u64, &10u32).is_err());
}

#[test]
fn test_get_assets_page_counter_u64_max_returns_empty() {
    let (_env, client) = setup_max();
    // Saturating arithmetic: no panic; no entries exist, so empty.
    assert_eq!(client.get_assets_page(&0u32, &10u32).len(), 0);
    assert_eq!(client.get_assets_page(&u32::MAX, &10u32).len(), 0);
}
