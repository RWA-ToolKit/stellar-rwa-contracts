//! Tests for `contract_health` (issue #904).
#![cfg(test)]
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup() -> (Env, AssetTokenContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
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
    (env, token, admin, compliance_id)
}

#[test]
fn health_reports_initial_state() {
    let (_env, token, admin, compliance_id) = setup();
    let h = token.contract_health();
    assert!(!h.paused);
    assert_eq!(h.admin, admin);
    assert_eq!(h.guardian, None);
    assert_eq!(h.compliance_contract, compliance_id);
    assert_eq!(h.pending_admin, None);
}

#[test]
fn health_tracks_pause_guardian_and_pending_admin() {
    let (env, token, admin, _c) = setup();
    let guardian = Address::generate(&env);
    let next = Address::generate(&env);
    token.set_guardian(&admin, &Some(guardian.clone()));
    token.propose_admin(&admin, &next);
    token.pause(&guardian);
    let h = token.contract_health();
    assert!(h.paused);
    assert_eq!(h.guardian, Some(guardian));
    assert_eq!(h.pending_admin, Some(next));
    token.unpause(&admin);
    assert!(!token.contract_health().paused);
}
