#![cfg(test)]
//! Issue #894: `get_asset` with unknown ids returns the typed
//! `AssetNotFound` error (not an unwrap panic). Ids are 1-based, so id 0 is
//! never valid.
use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup() -> (Env, RegistryContractClient<'static>) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client)
}

#[test]
fn test_get_asset_id_zero_and_out_of_range() {
    let (env, client) = setup();
    // Empty registry: id 0 and id 1 are both unknown.
    assert_eq!(client.try_get_asset(&0), Err(Ok(Error::AssetNotFound)));
    assert_eq!(client.try_get_asset(&1), Err(Ok(Error::AssetNotFound)));

    let id = client.register_asset(
        &Address::generate(&env),
        &Address::generate(&env),
        &String::from_str(&env, "Asset"),
        &String::from_str(&env, "real_estate"),
        &100,
    );
    assert_eq!(id, 1);
    assert!(client.try_get_asset(&1).is_ok());
    // Id 0 stays invalid and count + 1 is unknown.
    assert_eq!(client.try_get_asset(&0), Err(Ok(Error::AssetNotFound)));
    let next = client.asset_count() + 1;
    assert_eq!(client.try_get_asset(&next), Err(Ok(Error::AssetNotFound)));
}
