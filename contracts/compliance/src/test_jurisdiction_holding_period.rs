//! Issue #907: minimum holding periods configured per jurisdiction, with the
//! existing per-holder period as an override.
#![cfg(test)]
extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events, Ledger as _},
    Env,
};
use std::format;

fn setup() -> (Env, ComplianceContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(1_000);
    let id = env.register(ComplianceContract, ());
    let client = ComplianceContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

/// An approved holder in `jurisdiction` who acquired tokens at ledger 1_000.
fn holder_in(
    env: &Env,
    client: &ComplianceContractClient,
    admin: &Address,
    jurisdiction: &str,
) -> Address {
    let holder = Address::generate(env);
    client.add_to_allowlist(admin, &holder, &String::from_str(env, jurisdiction), &0);
    client.record_acquisition(admin, &holder);
    holder
}

fn at(env: &Env, ledger: u32) {
    env.ledger().set_sequence_number(ledger);
}

fn s(env: &Env, v: &str) -> String {
    String::from_str(env, v)
}

#[test]
fn jurisdictions_get_different_lockups() {
    let (env, client, admin) = setup();
    client.set_jurisdiction_holding_period(&admin, &s(&env, "US"), &500);
    client.set_jurisdiction_holding_period(&admin, &s(&env, "DE"), &100);
    let us = holder_in(&env, &client, &admin, "US");
    let de = holder_in(&env, &client, &admin, "DE");
    let ke = holder_in(&env, &client, &admin, "KE");

    at(&env, 1_099);
    assert!(!client.is_allowed(&us));
    assert!(!client.is_allowed(&de));
    assert!(client.is_allowed(&ke), "no period configured for KE");

    at(&env, 1_100);
    assert!(client.is_allowed(&de), "DE's 100-ledger period has elapsed");
    assert!(!client.is_allowed(&us));

    at(&env, 1_500);
    assert!(client.is_allowed(&us));
}

#[test]
fn a_per_holder_period_overrides_the_jurisdiction_both_ways() {
    let (env, client, admin) = setup();
    client.set_jurisdiction_holding_period(&admin, &s(&env, "US"), &500);
    let shorter = holder_in(&env, &client, &admin, "US");
    let longer = holder_in(&env, &client, &admin, "US");
    client.set_min_holding_period(&admin, &shorter, &50);
    client.set_min_holding_period(&admin, &longer, &900);

    assert_eq!(client.get_effective_holding_period(&shorter), Some(50));
    assert_eq!(client.get_effective_holding_period(&longer), Some(900));

    at(&env, 1_050);
    assert!(client.is_allowed(&shorter));
    at(&env, 1_500);
    assert!(
        !client.is_allowed(&longer),
        "the holder's longer period applies"
    );
    at(&env, 1_900);
    assert!(client.is_allowed(&longer));

    // Clearing the override falls back to the jurisdiction's period.
    client.set_min_holding_period(&admin, &shorter, &0);
    assert_eq!(client.get_effective_holding_period(&shorter), Some(500));
}

#[test]
fn jurisdiction_codes_are_normalized_and_clearing_removes_the_period() {
    let (env, client, admin) = setup();
    client.set_jurisdiction_holding_period(&admin, &s(&env, "us"), &500);
    assert_eq!(
        client.get_jurisdiction_holding_period(&s(&env, "US")),
        Some(500)
    );
    assert_eq!(
        client.get_jurisdiction_holding_period(&s(&env, "Us")),
        Some(500)
    );
    let holder = holder_in(&env, &client, &admin, "US");
    assert!(!client.is_allowed(&holder));

    client.set_jurisdiction_holding_period(&admin, &s(&env, "US"), &0);
    let events = format!("{:?}", env.events().all());
    assert!(events.contains("jurhld"), "clearing still emits jurhld");
    assert_eq!(client.get_jurisdiction_holding_period(&s(&env, "US")), None);
    assert_eq!(client.get_effective_holding_period(&holder), None);
    assert!(client.is_allowed(&holder));
}

#[test]
fn no_acquisition_record_still_fails_open() {
    let (env, client, admin) = setup();
    client.set_jurisdiction_holding_period(&admin, &s(&env, "US"), &500);
    let holder = Address::generate(&env);
    client.add_to_allowlist(&admin, &holder, &s(&env, "US"), &0);
    // Same rule as the per-holder period: no `record_acquisition`, no lock.
    assert!(client.is_allowed(&holder));
}

#[test]
fn holder_without_a_kyc_record_uses_only_their_own_period() {
    let (env, client, admin) = setup();
    let stranger = Address::generate(&env);
    assert_eq!(client.get_effective_holding_period(&stranger), None);
    client.set_min_holding_period(&admin, &stranger, &30);
    assert_eq!(client.get_effective_holding_period(&stranger), Some(30));
}

#[test]
fn setter_is_admin_only_and_validates_the_code() {
    let (env, client, admin) = setup();
    let other = Address::generate(&env);
    assert_eq!(
        client.try_set_jurisdiction_holding_period(&other, &s(&env, "US"), &10),
        Err(Ok(soroban_sdk::Error::from(Error::Unauthorized)))
    );
    assert_eq!(
        client.try_set_jurisdiction_holding_period(&admin, &s(&env, "USA"), &10),
        Err(Ok(soroban_sdk::Error::from(Error::InvalidJurisdiction)))
    );
    assert_eq!(client.get_jurisdiction_holding_period(&s(&env, "US")), None);
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}
