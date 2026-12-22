//! #887: case handling of `block_jurisdiction` / `is_jurisdiction_blocked`.
//!
//! Actual behaviour (pinned here): both functions run the input through
//! `normalize_jurisdiction`, which strips spaces and uppercases, so "US",
//! "us" and "Us" are the SAME jurisdiction. Non-2-letter input panics with
//! `Error::InvalidJurisdiction`. The issue's "either both blocked or
//! distinct" is therefore resolved as "case-insensitive via normalisation".
#![cfg(test)]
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
fn test_jurisdiction_case_sensitivity() {
    let (env, client, admin) = setup();
    client.block_jurisdiction(&admin, &String::from_str(&env, "US"));
    for v in ["US", "us", "Us", "uS", " u s "] {
        assert!(client.is_jurisdiction_blocked(&String::from_str(&env, v)));
    }
    assert!(!client.is_jurisdiction_blocked(&String::from_str(&env, "GB")));
    // Stored in canonical uppercase form.
    let list = client.get_blocked_jurisdictions();
    assert_eq!(list.len(), 1);
    assert_eq!(list.get(0).unwrap(), String::from_str(&env, "US"));
}

#[test]
fn test_block_lowercase_then_check_uppercase_and_no_duplicate() {
    let (env, client, admin) = setup();
    client.block_jurisdiction(&admin, &String::from_str(&env, "gb"));
    assert!(client.is_jurisdiction_blocked(&String::from_str(&env, "GB")));
    // Re-blocking with different casing does not add a second list entry.
    client.block_jurisdiction(&admin, &String::from_str(&env, "Gb"));
    assert_eq!(client.get_blocked_jurisdictions().len(), 1);
    // Unblocking with another casing clears it.
    client.unblock_jurisdiction(&admin, &String::from_str(&env, "gB"));
    assert!(!client.is_jurisdiction_blocked(&String::from_str(&env, "GB")));
}

#[test]
fn test_is_jurisdiction_blocked_rejects_malformed_input() {
    let (env, client, _admin) = setup();
    for v in ["", "U", "USA", "U1"] {
        assert!(client
            .try_is_jurisdiction_blocked(&String::from_str(&env, v))
            .is_err());
    }
}
