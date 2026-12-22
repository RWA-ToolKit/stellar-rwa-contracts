#![cfg(test)]
//! `is_initialized` (issue #912).

use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup(approve_admin: bool) -> (Env, AssetTokenContractClient<'static>, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    if approve_admin {
        compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);
    }
    let token_id = env.register(AssetTokenContract, ());
    let token = AssetTokenContractClient::new(&env, &token_id);
    (env, token, admin, compliance_id)
}

fn init(
    env: &Env,
    token: &AssetTokenContractClient,
    admin: &Address,
    compliance_id: &Address,
) -> bool {
    token
        .try_initialize(
            admin,
            &String::from_str(env, "Init Asset"),
            &String::from_str(env, "INIT"),
            &String::from_str(env, "real_estate"),
            &1_000,
            &7,
            compliance_id,
            &String::from_str(env, "is_initialized test"),
            &100,
        )
        .is_ok()
}

#[test]
fn false_before_and_true_after_initialize() {
    let (env, token, admin, compliance_id) = setup(true);
    assert!(!token.is_initialized());
    assert!(init(&env, &token, &admin, &compliance_id));
    assert!(token.is_initialized());
}

#[test]
fn a_failed_initialize_leaves_it_false() {
    // The admin is not on the allowlist, so initialize reverts.
    let (env, token, admin, compliance_id) = setup(false);
    assert!(!init(&env, &token, &admin, &compliance_id));
    assert!(!token.is_initialized());
}

#[test]
fn version_is_bumped() {
    let (_env, token, _admin, _compliance_id) = setup(true);
    assert_eq!(token.version(), 2);
}
