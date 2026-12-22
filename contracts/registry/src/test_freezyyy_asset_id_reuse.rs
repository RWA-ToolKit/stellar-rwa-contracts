#![cfg(test)]
//! #890 — `deactivate_asset` followed by `register_asset`. Confirmed
//! behaviour: ids come from a monotonically increasing counter, so a freed id
//! is never reused; the deactivated entry stays readable, and its token
//! contract stays indexed so it cannot be registered again.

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

fn register(env: &Env, client: &RegistryContractClient, issuer: &Address, token: &Address) -> u64 {
    client.register_asset(
        issuer,
        token,
        &String::from_str(env, "Asset"),
        &String::from_str(env, "real_estate"),
        &100,
    )
}

#[test]
fn test_asset_id_never_reused_after_deactivation() {
    let (env, client, admin) = setup();
    let issuer = Address::generate(&env);
    let t1 = Address::generate(&env);
    let t2 = Address::generate(&env);
    let t3 = Address::generate(&env);

    assert_eq!(register(&env, &client, &issuer, &t1), 1);
    client.deactivate_asset(&admin, &1);
    assert_eq!(client.active_count(), 0);

    // New registration gets id 2, not the freed id 1.
    assert_eq!(register(&env, &client, &issuer, &t2), 2);
    assert_eq!(client.asset_count(), 2);
    assert_eq!(client.active_count(), 1);

    // Asset 1 is untouched: still its original token, still inactive.
    let old = client.get_asset(&1);
    assert_eq!(old.token_contract, t1);
    assert!(!old.active);

    // A second deactivate/register cycle keeps incrementing.
    client.deactivate_asset(&admin, &2);
    assert_eq!(register(&env, &client, &issuer, &t3), 3);
    assert_eq!(client.asset_count(), 3);
}

/// The token-contract index is not released on deactivation, so the same
/// token contract cannot be re-registered under a fresh id.
#[test]
fn test_reregister_deactivated_token_contract_is_duplicate() {
    let (env, client, admin) = setup();
    let issuer = Address::generate(&env);
    let t1 = Address::generate(&env);
    register(&env, &client, &issuer, &t1);
    client.deactivate_asset(&admin, &1);
    let res = client.try_register_asset(
        &issuer,
        &t1,
        &String::from_str(&env, "Asset"),
        &String::from_str(&env, "real_estate"),
        &100,
    );
    assert_eq!(res.err(), Some(Ok(Error::DuplicateAsset)));
    assert_eq!(client.asset_count(), 1);
}
