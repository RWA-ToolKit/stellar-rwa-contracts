//! Tests for the pause grace period (issue #903).
#![cfg(test)]
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{
    testutils::{Address as _, Ledger},
    Address, Env, String,
};

fn setup() -> (Env, AssetTokenContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    let user = Address::generate(&env);
    for who in [&admin, &user] {
        compliance.add_to_allowlist(&admin, who, &String::from_str(&env, "US"), &0);
    }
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
        &50_000_000i128,
    );
    (env, token, admin, user)
}

#[test]
fn default_grace_is_zero_and_pause_is_immediate() {
    let (_env, token, admin, user) = setup();
    assert_eq!(token.get_pause_grace_period(), 0);
    token.pause(&admin);
    assert!(token.try_transfer(&admin, &user, &10).is_err());
}

#[test]
fn pause_with_grace_takes_effect_after_period() {
    let (env, token, admin, user) = setup();
    env.ledger().set_timestamp(1_000);
    token.set_pause_grace_period(&admin, &60);
    token.pause(&admin);
    assert_eq!(token.pause_effective_at(), Some(1_060));
    token.transfer(&admin, &user, &10);
    env.ledger().set_timestamp(1_060);
    assert!(token.try_transfer(&admin, &user, &10).is_err());
}

#[test]
fn unpause_clears_effective_at() {
    let (_env, token, admin, _user) = setup();
    token.set_pause_grace_period(&admin, &60);
    token.pause(&admin);
    token.unpause(&admin);
    assert_eq!(token.pause_effective_at(), None);
}

#[test]
fn grace_setter_rejects_non_admin_and_oversized() {
    let (env, token, admin, _user) = setup();
    let other = Address::generate(&env);
    assert!(token.try_set_pause_grace_period(&other, &1).is_err());
    assert!(token
        .try_set_pause_grace_period(&admin, &(7 * 86_400 + 1))
        .is_err());
}
