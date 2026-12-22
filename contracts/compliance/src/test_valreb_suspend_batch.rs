#![cfg(test)]
//! Tests for `suspend_batch` / `reinstate_batch` (issue #902).

use super::*;
use soroban_sdk::{testutils::Address as _, vec, Address, Env, String};

fn setup() -> (Env, ComplianceContractClient<'static>, Address, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(ComplianceContract, ());
    let client = ComplianceContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    let a = Address::generate(&env);
    let b = Address::generate(&env);
    for who in [&a, &b] {
        client.add_to_allowlist(&admin, who, &String::from_str(&env, "US"), &0);
    }
    (env, client, admin, a, b)
}

#[test]
fn suspend_then_reinstate_batch_round_trip() {
    let (env, client, admin, a, b) = setup();
    let list = vec![&env, a.clone(), b.clone()];
    client.suspend_batch(&admin, &list);
    assert!(!client.is_allowed(&a));
    assert!(!client.is_allowed(&b));
    client.reinstate_batch(&admin, &list);
    assert!(client.is_allowed(&a));
    assert!(client.is_allowed(&b));
}

#[test]
fn suspend_batch_is_all_or_nothing_on_unknown_address() {
    let (env, client, admin, a, _b) = setup();
    let unknown = Address::generate(&env);
    let list = vec![&env, a.clone(), unknown];
    assert!(client.try_suspend_batch(&admin, &list).is_err());
    assert!(client.is_allowed(&a));
}

#[test]
fn reinstate_batch_rejects_non_suspended() {
    let (env, client, admin, a, _b) = setup();
    let list = vec![&env, a];
    assert!(client.try_reinstate_batch(&admin, &list).is_err());
}

#[test]
fn batch_requires_admin() {
    let (env, client, _admin, a, _b) = setup();
    let other = Address::generate(&env);
    let list = vec![&env, a];
    assert!(client.try_suspend_batch(&other, &list).is_err());
}
