#![cfg(test)]
//! Issue #895: `add_to_allowlist` on a currently suspended address.
//!
//! Actual behaviour: `add_to_allowlist` unconditionally writes a fresh record
//! with status `Approved`, so re-adding a suspended address DOES un-suspend it
//! (the `approved` event reports `was_suspended = true`). This is a second
//! reinstatement path next to `reinstate`; this test pins that behaviour
//! rather than changing it.
use super::*;
use soroban_sdk::{testutils::Address as _, Env};

fn setup() -> (Env, ComplianceContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(ComplianceContract, ());
    let client = ComplianceContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

#[test]
fn test_add_to_allowlist_on_suspended_address() {
    let (env, client, admin) = setup();
    let holder = Address::generate(&env);
    client.add_to_allowlist(&admin, &holder, &String::from_str(&env, "US"), &0);
    client.suspend(&admin, &holder);
    assert_eq!(client.status_of(&holder), Some(ComplianceStatus::Suspended));
    assert!(!client.is_allowed(&holder));

    client.add_to_allowlist(&admin, &holder, &String::from_str(&env, "GB"), &0);

    // Gap vs. the issue's concern: the status is cleared, not preserved.
    assert_eq!(client.status_of(&holder), Some(ComplianceStatus::Approved));
    assert!(client.is_allowed(&holder));
    assert_eq!(
        client.get_jurisdiction(&holder),
        Some(String::from_str(&env, "GB"))
    );
    // No duplicate allowlist slot is created.
    assert_eq!(client.get_allowlist_count(), 1);
}
