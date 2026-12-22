//! The `pause` event names the role that triggered it (issue #844).
#![cfg(test)]
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{
    testutils::{Address as _, Events as _, MockAuth, MockAuthInvoke},
    vec, Address, Env, IntoVal, String, Symbol,
};

fn setup() -> (Env, AssetTokenContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    compliance.initialize(&admin);
    compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);
    let token = AssetTokenContractClient::new(&env, &env.register(AssetTokenContract, ()));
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
    (env, token, admin)
}

/// The last call published exactly `("pause", role)` with the caller as data.
fn assert_pause_event(env: &Env, token: &AssetTokenContractClient, role: &str, caller: &Address) {
    assert_eq!(
        env.events().all(),
        vec![
            env,
            (
                token.address.clone(),
                (symbol_short!("pause"), Symbol::new(env, role)).into_val(env),
                caller.into_val(env),
            )
        ]
    );
}

#[test]
fn test_pause_by_admin_reports_admin() {
    let (env, token, admin) = setup();
    token.pause(&admin);
    assert_pause_event(&env, &token, "admin", &admin);

    // Configuring a different guardian does not change what the admin reports.
    token.set_guardian(&admin, &Some(Address::generate(&env)));
    token.pause(&admin);
    assert_pause_event(&env, &token, "admin", &admin);
}

#[test]
fn test_pause_by_guardian_reports_guardian() {
    let (env, token, admin) = setup();
    let guardian = Address::generate(&env);
    token.set_guardian(&admin, &Some(guardian.clone()));
    token.pause(&guardian);
    assert_pause_event(&env, &token, "guardian", &guardian);
}

#[test]
fn test_pause_by_address_holding_both_roles_reports_admin() {
    let (env, token, admin) = setup();
    token.set_guardian(&admin, &Some(admin.clone()));
    token.pause(&admin);
    assert_pause_event(&env, &token, "admin", &admin);
}

/// The role follows the stored roles, so a guardian that accepts the admin
/// role is reported as `admin` and the former admin can no longer pause.
#[test]
fn test_pause_role_follows_admin_handover() {
    let (env, token, admin) = setup();
    let guardian = Address::generate(&env);
    token.set_guardian(&admin, &Some(guardian.clone()));
    token.propose_admin(&admin, &guardian);
    token.accept_admin(&guardian);
    token.pause(&guardian);
    assert_pause_event(&env, &token, "admin", &guardian);
    assert_eq!(token.try_pause(&admin), Err(Ok(Error::Unauthorized.into())));
}

#[test]
fn test_pause_by_unauthorized_caller_emits_nothing() {
    let (env, token, admin) = setup();
    token.set_guardian(&admin, &Some(Address::generate(&env)));
    let result = token.try_pause(&Address::generate(&env));
    assert_eq!(result, Err(Ok(Error::Unauthorized.into())));
    assert_eq!(env.events().all().events().len(), 0);
    assert!(!token.get_metadata().paused);
}

/// Naming the guardian without its signature is not enough.
#[test]
fn test_pause_requires_the_named_callers_signature() {
    let (env, token, admin) = setup();
    let guardian = Address::generate(&env);
    let attacker = Address::generate(&env);
    token.set_guardian(&admin, &Some(guardian.clone()));
    let signed_by_attacker = MockAuth {
        address: &attacker,
        invoke: &MockAuthInvoke {
            contract: &token.address,
            fn_name: "pause",
            args: (guardian.clone(),).into_val(&env),
            sub_invokes: &[],
        },
    };
    assert!(token
        .mock_auths(&[signed_by_attacker])
        .try_pause(&guardian)
        .is_err());
    assert!(!token.get_metadata().paused);
}

/// `unpause` is admin-only, so its event is unchanged.
#[test]
fn test_unpause_event_is_unchanged() {
    let (env, token, admin) = setup();
    token.pause(&admin);
    token.unpause(&admin);
    assert_eq!(
        env.events().all(),
        vec![
            &env,
            (
                token.address.clone(),
                (symbol_short!("unpause"),).into_val(&env),
                admin.into_val(&env),
            )
        ]
    );
}
