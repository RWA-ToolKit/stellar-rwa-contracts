#![cfg(test)]
//! Tests for `get_assets_by_valuation_range_page` (issue #901).

use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup() -> (Env, RegistryContractClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    for v in [100i128, 500, 1_000, 5_000] {
        client.register_asset(
            &Address::generate(&env),
            &Address::generate(&env),
            &String::from_str(&env, "Asset"),
            &String::from_str(&env, "real_estate"),
            &v,
        );
    }
    (env, client)
}

#[test]
fn range_is_inclusive() {
    let (_env, client) = setup();
    let r = client.get_assets_by_valuation_range_page(&500, &1_000, &1, &10);
    assert_eq!(r.len(), 2);
    assert_eq!(r.get(0).unwrap().valuation, 500);
    assert_eq!(r.get(1).unwrap().valuation, 1_000);
}

#[test]
fn inverted_range_and_zero_limit_are_empty() {
    let (_env, client) = setup();
    assert_eq!(client.get_assets_by_valuation_range_page(&10, &1, &1, &10).len(), 0);
    assert_eq!(client.get_assets_by_valuation_range_page(&0, &9_999, &1, &0).len(), 0);
}

#[test]
fn window_limits_scanned_ids() {
    let (_env, client) = setup();
    let r = client.get_assets_by_valuation_range_page(&0, &9_999, &2, &2);
    assert_eq!(r.len(), 2);
    assert_eq!(r.get(0).unwrap().id, 2);
}

#[test]
fn no_match_returns_empty() {
    let (_env, client) = setup();
    assert_eq!(client.get_assets_by_valuation_range_page(&6_000, &9_000, &1, &10).len(), 0);
}
