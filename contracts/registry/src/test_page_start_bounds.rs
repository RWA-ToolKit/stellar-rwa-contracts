//! Start-offset boundaries for `get_assets_page` and `get_all_assets`
//! (issue #839).
//!
//! `get_assets_page` takes a zero-based index, so `count - 1` is the last asset
//! and `count` is already out of range. `get_all_assets` takes a one-based id,
//! so `count` is the last asset and `count + 1` is out of range. Out-of-range
//! calls must return empty without looking up any asset.
#![cfg(test)]

use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup_with_assets(n: u32) -> (Env, RegistryContractClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &contract_id);
    client.initialize(&Address::generate(&env));
    let issuer = Address::generate(&env);
    for _ in 0..n {
        client.register_asset(
            &issuer,
            &Address::generate(&env),
            &String::from_str(&env, "Asset"),
            &String::from_str(&env, "bond"),
            &1_000,
        );
    }
    (env, client)
}

/// Persistent entries read by the last call, i.e. its asset lookups. The
/// counter lives in instance storage and is not included.
fn persistent_reads(env: &Env) -> u32 {
    let resources = env.cost_estimate().resources();
    resources.memory_read_entries + resources.disk_read_entries
}

#[test]
fn test_assets_page_start_index_boundaries() {
    let (_env, client) = setup_with_assets(3);

    let last = client.get_assets_page(&2, &10);
    assert_eq!(last.len(), 1);
    assert_eq!(last.get(0).unwrap().id, 3);

    for start in [3, 4, u32::MAX - 1, u32::MAX] {
        for page_size in [0, 1, MAX_PAGE_SIZE, u32::MAX] {
            assert_eq!(
                client.get_assets_page(&start, &page_size).len(),
                0,
                "start_index={start} page_size={page_size}"
            );
        }
    }
}

#[test]
fn test_all_assets_start_id_boundaries() {
    let (_env, client) = setup_with_assets(3);

    let last = client.get_all_assets(&3, &10);
    assert_eq!(last.len(), 1);
    assert_eq!(last.get(0).unwrap().id, 3);

    for start in [4, 5, u32::MAX as u64, u64::MAX - 1, u64::MAX] {
        for limit in [0, 1, MAX_PAGE_SIZE, u32::MAX] {
            assert_eq!(
                client.get_all_assets(&start, &limit).len(),
                0,
                "start_id={start} limit={limit}"
            );
        }
    }
}

/// A zero size keeps its different, documented meaning in each getter.
#[test]
fn test_zero_size_at_last_asset() {
    let (_env, client) = setup_with_assets(3);
    assert_eq!(client.get_assets_page(&2, &0).len(), 1);
    assert_eq!(client.get_all_assets(&3, &0).len(), 0);
}

#[test]
fn test_empty_registry_is_empty_for_any_start() {
    let (_env, client) = setup_with_assets(0);
    for start in [0, 1, u32::MAX] {
        assert_eq!(client.get_assets_page(&start, &0).len(), 0);
        assert_eq!(client.get_assets_page(&start, &10).len(), 0);
        assert_eq!(client.get_all_assets(&(start as u64), &0).len(), 0);
        assert_eq!(client.get_all_assets(&(start as u64), &10).len(), 0);
    }
    assert_eq!(client.get_all_assets(&u64::MAX, &10).len(), 0);
}

/// Deactivation does not shrink the id range, so it must not move the bound.
#[test]
fn test_deactivated_last_asset_stays_in_range() {
    let (_env, client) = setup_with_assets(3);
    client.deactivate_asset(&client.get_admin(), &3);

    assert_eq!(client.get_assets_page(&2, &10).get(0).unwrap().id, 3);
    assert_eq!(client.get_all_assets(&3, &10).get(0).unwrap().id, 3);
    assert_eq!(client.get_assets_page(&3, &10).len(), 0);
    assert_eq!(client.get_all_assets(&4, &10).len(), 0);
}

/// Out-of-range calls read the same entries however far out they are, and
/// exactly one fewer than a call that returns a single asset.
#[test]
fn test_out_of_range_start_reads_no_assets() {
    let (env, client) = setup_with_assets(3);

    client.get_assets_page(&2, &1);
    let one_asset = persistent_reads(&env);
    for start in [3, 4, u32::MAX] {
        client.get_assets_page(&start, &MAX_PAGE_SIZE);
        assert_eq!(persistent_reads(&env), one_asset - 1, "index {start}");
    }

    client.get_all_assets(&3, &1);
    let one_asset = persistent_reads(&env);
    for start in [4, 5, u64::MAX] {
        client.get_all_assets(&start, &MAX_PAGE_SIZE);
        assert_eq!(persistent_reads(&env), one_asset - 1, "id {start}");
    }
}
