//! Total value locked stays consistent when a valuation update targets a
//! deactivated asset (issue #847).
//!
//! `deactivate_asset` subtracts the stored valuation from TVL and
//! `reactivate_asset` adds the stored valuation back. Both only balance if the
//! stored valuation cannot change in between, so `update_valuation` and
//! `update_valuation_from_oracle` reject a deactivated asset with
//! `AssetDeactivated`.
#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events},
    Address, Env, String,
};

const TARGET: i128 = 1_000;
const OTHER: i128 = 250;

struct Setup {
    env: Env,
    client: RegistryContractClient<'static>,
    admin: Address,
    oracle: Address,
    /// Registered at `TARGET`.
    id: u64,
}

/// A registry with an oracle and two active assets, so a wrong adjustment to
/// the first shows up against the second asset's remaining value.
fn setup() -> Setup {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    let oracle = Address::generate(&env);
    client.initialize(&admin);
    client.set_oracle(&admin, &Some(oracle.clone()));
    let register = |valuation: i128| {
        client.register_asset(
            &Address::generate(&env),
            &Address::generate(&env),
            &String::from_str(&env, "Asset"),
            &String::from_str(&env, "bond"),
            &valuation,
        )
    };
    let id = register(TARGET);
    register(OTHER);
    Setup {
        env,
        client,
        admin,
        oracle,
        id,
    }
}

/// Higher, lower, zero and unchanged valuations are all rejected on both write
/// paths, with no change to the entry, TVL or event stream.
#[test]
fn test_rejected_update_leaves_tvl_entry_and_events_unchanged() {
    let s = setup();
    s.client.deactivate_asset(&s.admin, &s.id);
    assert_eq!(s.client.total_value_locked(), OTHER);
    let before = s.client.get_asset(&s.id);

    for valuation in [5_000, 1, 0, TARGET, i128::MAX] {
        assert_eq!(
            s.client.try_update_valuation(&s.admin, &s.id, &valuation),
            Err(Ok(Error::AssetDeactivated.into()))
        );
        assert_eq!(s.env.events().all().events().len(), 0);
        assert_eq!(
            s.client
                .try_update_valuation_from_oracle(&s.oracle, &s.id, &valuation),
            Err(Ok(Error::AssetDeactivated.into()))
        );
        assert_eq!(s.env.events().all().events().len(), 0);
        assert_eq!(s.client.total_value_locked(), OTHER);
        assert_eq!(s.client.get_asset(&s.id), before);
    }
}

/// Reactivation restores the value that deactivation removed, whatever updates
/// were attempted in between.
#[test]
fn test_reactivation_restores_original_value_after_rejected_updates() {
    let s = setup();
    s.client.deactivate_asset(&s.admin, &s.id);
    let _ = s.client.try_update_valuation(&s.admin, &s.id, &9_999);
    let _ = s
        .client
        .try_update_valuation_from_oracle(&s.oracle, &s.id, &9_999);

    s.client.reactivate_asset(&s.admin, &s.id);

    assert_eq!(s.client.get_asset(&s.id).valuation, TARGET);
    assert_eq!(s.client.total_value_locked(), TARGET + OTHER);
}

/// Once reactivated the asset can be revalued again, and a later deactivation
/// removes the new valuation rather than the old one.
#[test]
fn test_update_after_reactivation_then_deactivate_balances() {
    let s = setup();
    s.client.deactivate_asset(&s.admin, &s.id);
    s.client.reactivate_asset(&s.admin, &s.id);

    s.client.update_valuation(&s.admin, &s.id, &400);
    assert_eq!(s.client.total_value_locked(), 400 + OTHER);
    s.client
        .update_valuation_from_oracle(&s.oracle, &s.id, &600);
    assert_eq!(s.client.total_value_locked(), 600 + OTHER);

    s.client.deactivate_asset(&s.admin, &s.id);
    assert_eq!(s.client.total_value_locked(), OTHER);
}

/// One deactivated asset does not block updates to the active ones.
#[test]
fn test_other_active_asset_still_updates() {
    let s = setup();
    s.client.deactivate_asset(&s.admin, &s.id);

    s.client.update_valuation(&s.admin, &(s.id + 1), &700);

    assert_eq!(s.client.total_value_locked(), 700);
}
