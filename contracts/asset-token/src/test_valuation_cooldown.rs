//! Issue #921: a minimum ledger gap between `update_valuation` calls, so the
//! per-call 50% cap cannot be compounded by rapid repeated calls, with an
//! admin override for urgent corrections.
#![cfg(test)]
extern crate std;

use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{
    testutils::{Address as _, Events, Ledger},
    Address, Env, String,
};
use std::format;

struct Setup {
    env: Env,
    token: AssetTokenContractClient<'static>,
    admin: Address,
}

fn setup() -> Setup {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(1_000);

    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);

    let token_id = env.register(AssetTokenContract, ());
    let token = AssetTokenContractClient::new(&env, &token_id);
    token.initialize(
        &admin,
        &String::from_str(&env, "Manhattan Loft"),
        &String::from_str(&env, "MLOFT"),
        &String::from_str(&env, "real_estate"),
        &1_000i128,
        &2u32,
        &compliance_id,
        &String::from_str(&env, "A tokenized NYC loft"),
        &100_000_000i128,
    );
    Setup { env, token, admin }
}

/// The contract error as `try_*` calls report it.
fn err(e: Error) -> soroban_sdk::Error {
    e.into()
}

fn advance(env: &Env, ledgers: u32) {
    env.ledger().with_mut(|li| li.sequence_number += ledgers);
}

#[test]
fn no_cooldown_by_default_keeps_existing_behaviour() {
    let s = setup();
    assert_eq!(s.token.get_valuation_cooldown(), 0);
    assert_eq!(s.token.get_last_valuation_ledger(), None);

    // Back-to-back updates in the same ledger still work when no cooldown is set.
    s.token.update_valuation(&s.admin, &120_000_000);
    s.token.update_valuation(&s.admin, &150_000_000);
    assert_eq!(s.token.get_metadata().valuation, 150_000_000);
    assert_eq!(s.token.get_last_valuation_ledger(), Some(1_000));
    assert_eq!(s.token.valuation_cooldown_remaining(), 0);
}

#[test]
fn update_within_the_cooldown_is_rejected_and_allowed_once_it_elapses() {
    let s = setup();
    s.token.set_valuation_cooldown(&s.admin, &100);
    s.token.update_valuation(&s.admin, &140_000_000);
    assert_eq!(s.token.valuation_cooldown_remaining(), 100);

    // Same ledger, and one ledger before the gap ends: rejected.
    assert_eq!(
        s.token.try_update_valuation(&s.admin, &190_000_000),
        Err(Ok(err(Error::ValuationCooldownActive)))
    );
    advance(&s.env, 99);
    assert_eq!(s.token.valuation_cooldown_remaining(), 1);
    assert_eq!(
        s.token.try_update_valuation(&s.admin, &190_000_000),
        Err(Ok(err(Error::ValuationCooldownActive)))
    );
    assert_eq!(s.token.get_metadata().valuation, 140_000_000);

    // Exactly `cooldown` ledgers later: accepted, and the cooldown restarts.
    advance(&s.env, 1);
    assert_eq!(s.token.valuation_cooldown_remaining(), 0);
    s.token.update_valuation(&s.admin, &190_000_000);
    assert_eq!(s.token.get_metadata().valuation, 190_000_000);
    assert_eq!(s.token.get_last_valuation_ledger(), Some(1_100));
    assert_eq!(s.token.valuation_cooldown_remaining(), 100);
}

#[test]
fn cooldown_stops_the_per_call_cap_being_compounded() {
    let s = setup();
    s.token.set_valuation_cooldown(&s.admin, &17_280);
    // Without the cooldown two +50% calls in one ledger would reach 225%.
    s.token.update_valuation(&s.admin, &150_000_000);
    assert_eq!(
        s.token.try_update_valuation(&s.admin, &225_000_000),
        Err(Ok(err(Error::ValuationCooldownActive)))
    );
    assert_eq!(s.token.get_metadata().valuation, 150_000_000);
}

#[test]
fn the_first_update_after_enabling_the_cooldown_is_not_blocked() {
    let s = setup();
    // No valuation change has been recorded yet, so there is nothing to wait for.
    s.token.set_valuation_cooldown(&s.admin, &500);
    assert_eq!(s.token.valuation_cooldown_remaining(), 0);
    s.token.update_valuation(&s.admin, &110_000_000);
    assert_eq!(s.token.get_metadata().valuation, 110_000_000);
}

#[test]
fn override_skips_the_cooldown_but_keeps_the_cap_and_restarts_it() {
    let s = setup();
    s.token.set_valuation_cooldown(&s.admin, &1_000);
    s.token.update_valuation(&s.admin, &120_000_000);
    advance(&s.env, 10);

    s.token.override_valuation(&s.admin, &100_000_000);
    let events = format!("{:?}", s.env.events().all());
    assert!(
        events.contains("valovrd"),
        "override must emit its own topic: {events}"
    );
    assert_eq!(s.token.get_metadata().valuation, 100_000_000);
    assert_eq!(s.token.get_last_valuation_ledger(), Some(1_010));
    assert_eq!(s.token.valuation_cooldown_remaining(), 1_000);

    // The 50% per-call cap still applies to overrides.
    assert_eq!(
        s.token.try_override_valuation(&s.admin, &151_000_000),
        Err(Ok(err(Error::ValuationChangeTooLarge)))
    );
    assert_eq!(
        s.token.try_override_valuation(&s.admin, &-1),
        Err(Ok(err(Error::InvalidAmount)))
    );
}

#[test]
fn only_the_admin_can_configure_or_override() {
    let s = setup();
    let other = Address::generate(&s.env);
    assert_eq!(
        s.token.try_set_valuation_cooldown(&other, &10),
        Err(Ok(err(Error::Unauthorized)))
    );
    assert_eq!(
        s.token.try_override_valuation(&other, &110_000_000),
        Err(Ok(err(Error::Unauthorized)))
    );
    assert_eq!(s.token.get_valuation_cooldown(), 0);
}

#[test]
fn cooldown_is_bounded_and_can_be_turned_off() {
    let s = setup();
    assert_eq!(
        s.token
            .try_set_valuation_cooldown(&s.admin, &(MAX_VALUATION_COOLDOWN_LEDGERS + 1)),
        Err(Ok(err(Error::InvalidInput)))
    );
    s.token
        .set_valuation_cooldown(&s.admin, &MAX_VALUATION_COOLDOWN_LEDGERS);
    // Read events straight after the call: a later view call replaces them.
    let events = format!("{:?}", s.env.events().all());
    assert!(
        events.contains("valcool"),
        "setting the cooldown must emit an event"
    );
    assert_eq!(
        s.token.get_valuation_cooldown(),
        MAX_VALUATION_COOLDOWN_LEDGERS
    );

    s.token.update_valuation(&s.admin, &110_000_000);
    s.token.set_valuation_cooldown(&s.admin, &0);
    assert_eq!(s.token.get_valuation_cooldown(), 0);
    s.token.update_valuation(&s.admin, &120_000_000);
    assert_eq!(s.token.get_metadata().valuation, 120_000_000);
}

#[test]
fn version_reports_the_new_behaviour() {
    let s = setup();
    assert_eq!(s.token.version(), 2);
}
