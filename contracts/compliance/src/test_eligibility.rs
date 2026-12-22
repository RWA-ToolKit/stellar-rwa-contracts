//! `eligibility_of` reports why `is_allowed` denies an address (issue #849).
#![cfg(test)]
use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    Address, Env, String,
};

fn setup() -> (Env, ComplianceContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(100);
    let client = ComplianceContractClient::new(&env, &env.register(ComplianceContract, ()));
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

fn approved(
    env: &Env,
    client: &ComplianceContractClient,
    admin: &Address,
    expires_at: u32,
) -> Address {
    let who = Address::generate(env);
    client.add_to_allowlist(admin, &who, &String::from_str(env, "US"), &expires_at);
    who
}

/// Assert the reason, that reading it publishes nothing, and that the gate
/// agrees with it.
fn check(env: &Env, client: &ComplianceContractClient, who: &Address, expected: Eligibility) {
    assert_eq!(client.eligibility_of(who), expected);
    assert_eq!(env.events().all().events().len(), 0);
    assert_eq!(client.is_allowed(who), expected == Eligibility::Allowed);
}

#[test]
fn test_never_registered_and_removed() {
    let (env, client, admin) = setup();
    check(
        &env,
        &client,
        &Address::generate(&env),
        Eligibility::NotRegistered,
    );
    let who = approved(&env, &client, &admin, 0);
    check(&env, &client, &who, Eligibility::Allowed);
    client.remove(&admin, &who);
    check(&env, &client, &who, Eligibility::NotRegistered);
}

#[test]
fn test_suspended_then_reinstated() {
    let (env, client, admin) = setup();
    let who = approved(&env, &client, &admin, 0);
    client.suspend(&admin, &who);
    check(&env, &client, &who, Eligibility::Suspended);
    client.reinstate(&admin, &who);
    check(&env, &client, &who, Eligibility::Allowed);
}

/// The distinction the issue asks for: an expired holder still reads
/// `Approved` from `status_of`, and is not the same as one never onboarded.
#[test]
fn test_expired_at_exclusive_boundary_and_after_prune() {
    let (env, client, admin) = setup();
    let who = approved(&env, &client, &admin, 110);
    env.ledger().set_sequence_number(109);
    check(&env, &client, &who, Eligibility::Allowed);
    env.ledger().set_sequence_number(110);
    check(&env, &client, &who, Eligibility::KycExpired);
    assert_eq!(client.status_of(&who), Some(ComplianceStatus::Approved));
    client.prune_expired(&admin, &0);
    check(&env, &client, &who, Eligibility::NotRegistered);
}

#[test]
fn test_jurisdiction_blocked_then_unblocked() {
    let (env, client, admin) = setup();
    let who = approved(&env, &client, &admin, 0);
    let us = String::from_str(&env, "US");
    client.block_jurisdiction(&admin, &us);
    check(&env, &client, &who, Eligibility::JurisdictionBlocked);
    client.unblock_jurisdiction(&admin, &us);
    check(&env, &client, &who, Eligibility::Allowed);
}

#[test]
fn test_holding_period_boundary_and_fail_open() {
    let (env, client, admin) = setup();
    let who = approved(&env, &client, &admin, 0);
    client.set_min_holding_period(&admin, &who, &10);
    // No acquisition recorded yet: documented fail-open.
    check(&env, &client, &who, Eligibility::Allowed);
    client.record_acquisition(&admin, &who);
    check(&env, &client, &who, Eligibility::HoldingPeriodActive);
    env.ledger().set_sequence_number(109);
    check(&env, &client, &who, Eligibility::HoldingPeriodActive);
    env.ledger().set_sequence_number(110);
    check(&env, &client, &who, Eligibility::Allowed);
    // An effectively infinite period must saturate, not overflow.
    client.set_min_holding_period(&admin, &who, &u64::MAX);
    check(&env, &client, &who, Eligibility::HoldingPeriodActive);
}

/// With every rule failing at once, clearing them one by one reveals the
/// documented order.
#[test]
fn test_first_failing_rule_wins() {
    let (env, client, admin) = setup();
    let us = String::from_str(&env, "US");
    let who = approved(&env, &client, &admin, 110);
    client.set_min_holding_period(&admin, &who, &1_000);
    client.record_acquisition(&admin, &who);
    client.block_jurisdiction(&admin, &us);
    client.suspend(&admin, &who);
    env.ledger().set_sequence_number(110);

    check(&env, &client, &who, Eligibility::Suspended);
    client.reinstate(&admin, &who);
    check(&env, &client, &who, Eligibility::KycExpired);
    client.add_to_allowlist(&admin, &who, &us, &0);
    check(&env, &client, &who, Eligibility::JurisdictionBlocked);
    client.unblock_jurisdiction(&admin, &us);
    check(&env, &client, &who, Eligibility::HoldingPeriodActive);
    client.set_min_holding_period(&admin, &who, &0);
    check(&env, &client, &who, Eligibility::Allowed);
}

/// No entry point writes the legacy statuses, so plant them in storage.
#[test]
#[allow(deprecated)]
fn test_legacy_statuses_are_not_approved() {
    let (env, client, admin) = setup();
    let who = approved(&env, &client, &admin, 0);
    for status in [ComplianceStatus::Pending, ComplianceStatus::Rejected] {
        let mut record = client.get_record(&who).unwrap();
        record.status = status;
        env.as_contract(&client.address, || {
            env.storage()
                .persistent()
                .set(&DataKey::Record(who.clone()), &record)
        });
        check(&env, &client, &who, Eligibility::NotApproved);
    }
}

/// The gate still publishes the events indexers rely on.
#[test]
fn test_is_allowed_events_are_preserved() {
    let (env, client, admin) = setup();
    let who = approved(&env, &client, &admin, 110);
    client.set_min_holding_period(&admin, &who, &5);
    client.record_acquisition(&admin, &who);
    assert!(!client.is_allowed(&who));
    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                client.address.clone(),
                soroban_sdk::IntoVal::into_val(&(symbol_short!("hldfail"), who.clone()), &env),
                soroban_sdk::IntoVal::into_val(&(100u64, 5u64, 100u64), &env),
            )
        ]
    );
    env.ledger().set_sequence_number(110);
    assert!(!client.is_allowed(&who));
    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                client.address.clone(),
                soroban_sdk::IntoVal::into_val(&(symbol_short!("expired"), who.clone()), &env),
                soroban_sdk::IntoVal::into_val(&110u32, &env),
            )
        ]
    );
}
