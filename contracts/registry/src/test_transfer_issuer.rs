#![cfg(test)]
//! `transfer_issuer` (issue #915): reassign an asset's issuer of record while
//! keeping its id and everything else about it.

extern crate std;

use super::*;
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Events},
    Address, Env, IntoVal, String,
};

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

fn ids(entries: &soroban_sdk::Vec<AssetEntry>) -> std::vec::Vec<u64> {
    entries.iter().map(|e| e.id).collect()
}

fn err<T: core::fmt::Debug, E: core::fmt::Debug>(
    result: Result<T, Result<soroban_sdk::Error, E>>,
) -> soroban_sdk::Error {
    match result {
        Err(Ok(e)) => e,
        other => panic!("expected a contract error, got {other:?}"),
    }
}

#[test]
fn moves_the_issuer_and_keeps_everything_else() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let id = register(&env, &client, &seller, 5_000);
    let before = client.get_asset(&id);
    let tvl = client.total_value_locked();

    client.transfer_issuer(&admin, &id, &buyer);

    let after = client.get_asset(&id);
    assert_eq!(after.issuer, buyer);
    assert_eq!(
        AssetEntry {
            issuer: seller.clone(),
            ..after.clone()
        },
        before,
        "only the issuer field may change"
    );
    assert_eq!(client.total_value_locked(), tvl);
    assert_eq!(client.get_total_asset_count(), 1);
    assert_eq!(
        ids(&client.get_assets_by_issuer(&seller)),
        std::vec::Vec::<u64>::new()
    );
    assert_eq!(ids(&client.get_assets_by_issuer(&buyer)), [id]);
}

#[test]
fn the_new_issuers_index_stays_in_ascending_order() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let a1 = register(&env, &client, &seller, 1);
    let b2 = register(&env, &client, &buyer, 1);
    let a3 = register(&env, &client, &seller, 1);
    let b4 = register(&env, &client, &buyer, 1);

    // An older id lands in the middle of the buyer's list, not at the end.
    client.transfer_issuer(&admin, &a3, &buyer);
    assert_eq!(ids(&client.get_assets_by_issuer(&buyer)), [b2, a3, b4]);
    client.transfer_issuer(&admin, &a1, &buyer);
    assert_eq!(ids(&client.get_assets_by_issuer(&buyer)), [a1, b2, a3, b4]);
    assert_eq!(
        ids(&client.get_assets_by_issuer(&seller)),
        std::vec::Vec::<u64>::new()
    );

    // Paged reads see the same order.
    assert_eq!(
        ids(&client.get_assets_by_issuer_page(&buyer, &0, &2)),
        [a1, b2]
    );
    assert_eq!(
        ids(&client.get_assets_by_issuer_page(&buyer, &1, &2)),
        [a3, b4]
    );
}

#[test]
fn the_old_issuer_keeps_its_other_assets() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let a1 = register(&env, &client, &seller, 1);
    let a2 = register(&env, &client, &seller, 1);
    let a3 = register(&env, &client, &seller, 1);

    client.transfer_issuer(&admin, &a2, &buyer);
    assert_eq!(ids(&client.get_assets_by_issuer(&seller)), [a1, a3]);
    assert_eq!(ids(&client.get_assets_by_issuer(&buyer)), [a2]);
}

#[test]
fn transferring_back_restores_the_original_indexes() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let a1 = register(&env, &client, &seller, 1);
    let a2 = register(&env, &client, &seller, 1);

    client.transfer_issuer(&admin, &a1, &buyer);
    client.transfer_issuer(&admin, &a1, &seller);
    assert_eq!(ids(&client.get_assets_by_issuer(&seller)), [a1, a2]);
    assert_eq!(
        ids(&client.get_assets_by_issuer(&buyer)),
        std::vec::Vec::<u64>::new()
    );
    assert_eq!(client.get_asset(&a1).issuer, seller);
}

#[test]
fn emits_one_issuer_event_with_old_and_new() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let id = register(&env, &client, &seller, 1);
    let _ = env.events().all();

    client.transfer_issuer(&admin, &id, &buyer);

    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                client.address.clone(),
                (symbol_short!("issuer"), id).into_val(&env),
                (seller, buyer).into_val(&env),
            ),
        ]
    );
}

#[test]
fn requires_the_admin_and_the_new_issuer_to_sign() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let id = register(&env, &client, &seller, 1);

    client.transfer_issuer(&admin, &id, &buyer);

    let signers: std::vec::Vec<Address> = env.auths().into_iter().map(|(a, _)| a).collect();
    assert!(signers.contains(&admin), "admin must authorize");
    assert!(signers.contains(&buyer), "new issuer must authorize");
    assert!(!signers.contains(&seller), "the old issuer is not asked");
}

#[test]
fn a_non_admin_is_rejected() {
    let (env, client, _admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let id = register(&env, &client, &seller, 1);

    // Not even the current issuer may move the asset on its own.
    let e = err(client.try_transfer_issuer(&seller, &id, &buyer));
    assert_eq!(e, soroban_sdk::Error::from(Error::Unauthorized));
    assert_eq!(client.get_asset(&id).issuer, seller);
}

#[test]
fn an_unknown_asset_is_rejected() {
    let (env, client, admin) = setup();
    let e = err(client.try_transfer_issuer(&admin, &42, &Address::generate(&env)));
    assert_eq!(e, soroban_sdk::Error::from(Error::AssetNotFound));
}

#[test]
fn transferring_to_the_current_issuer_is_rejected() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let id = register(&env, &client, &seller, 1);
    let e = err(client.try_transfer_issuer(&admin, &id, &seller));
    assert_eq!(e, soroban_sdk::Error::from(Error::InvalidInput));
    assert_eq!(ids(&client.get_assets_by_issuer(&seller)), [id]);
}

#[test]
fn a_deactivated_asset_can_change_issuer_without_touching_tvl() {
    let (env, client, admin) = setup();
    let seller = Address::generate(&env);
    let buyer = Address::generate(&env);
    let live = register(&env, &client, &seller, 700);
    let id = register(&env, &client, &seller, 300);
    client.deactivate_asset(&admin, &id);
    let tvl = client.total_value_locked();
    assert_eq!(tvl, 700);

    client.transfer_issuer(&admin, &id, &buyer);

    let entry = client.get_asset(&id);
    assert_eq!(entry.issuer, buyer);
    assert!(!entry.active);
    assert_eq!(client.total_value_locked(), tvl);
    assert_eq!(ids(&client.get_assets_by_issuer(&seller)), [live]);
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}
