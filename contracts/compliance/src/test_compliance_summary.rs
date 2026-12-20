//! Issue #917: `get_compliance_summary` and the counters behind it.
#![cfg(test)]

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Ledger as _},
    Env,
};

fn setup() -> (Env, ComplianceContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(100);
    let id = env.register(ComplianceContract, ());
    let client = ComplianceContractClient::new(&env, &id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    (env, client, admin)
}

fn allow(
    env: &Env,
    client: &ComplianceContractClient,
    admin: &Address,
    expires_at: u32,
) -> Address {
    let who = Address::generate(env);
    client.add_to_allowlist(admin, &who, &String::from_str(env, "US"), &expires_at);
    who
}

/// `(allowlist, allowed, suspended, blocked)`
fn summary(client: &ComplianceContractClient) -> (u32, u32, u32, u32) {
    let s = client.get_compliance_summary();
    (
        s.allowlist_count,
        s.allowed_count,
        s.suspended_count,
        s.blocked_jurisdiction_count,
    )
}

#[test]
fn empty_program_is_all_zeros() {
    let (_env, client, _admin) = setup();
    assert_eq!(summary(&client), (0, 0, 0, 0));
}

#[test]
fn counts_follow_suspend_reinstate_and_remove() {
    let (env, client, admin) = setup();
    let a = allow(&env, &client, &admin, 0);
    let b = allow(&env, &client, &admin, 0);
    allow(&env, &client, &admin, 0);
    assert_eq!(summary(&client), (3, 3, 0, 0));

    client.suspend(&admin, &a);
    client.suspend(&admin, &b);
    assert_eq!(summary(&client), (3, 1, 2, 0));
    // Suspending an already-suspended address changes nothing.
    client.suspend(&admin, &a);
    assert_eq!(summary(&client), (3, 1, 2, 0));

    client.reinstate(&admin, &a);
    assert_eq!(summary(&client), (3, 2, 1, 0));

    // Removing a suspended address drops it from both counts.
    client.remove(&admin, &b);
    assert_eq!(summary(&client), (2, 2, 0, 0));
}

#[test]
fn re_approving_a_suspended_address_unsuspends_it() {
    let (env, client, admin) = setup();
    let a = allow(&env, &client, &admin, 0);
    let b = allow(&env, &client, &admin, 0);
    client.suspend(&admin, &a);
    client.suspend(&admin, &b);

    client.add_to_allowlist(&admin, &a, &String::from_str(&env, "DE"), &0);
    assert_eq!(summary(&client), (2, 1, 1, 0));

    let mut batch = Vec::new(&env);
    batch.push_back(AllowlistEntry {
        address: b.clone(),
        jurisdiction: String::from_str(&env, "US"),
        expires_at: 0,
    });
    client.add_to_allowlist_batch(&admin, &batch);
    assert_eq!(summary(&client), (2, 2, 0, 0));
}

#[test]
fn blocked_jurisdictions_are_counted() {
    let (env, client, admin) = setup();
    client.block_jurisdiction(&admin, &String::from_str(&env, "KP"));
    client.block_jurisdiction(&admin, &String::from_str(&env, "IR"));
    assert_eq!(summary(&client).3, 2);
    client.unblock_jurisdiction(&admin, &String::from_str(&env, "IR"));
    assert_eq!(summary(&client).3, 1);
}

/// Bug fixed alongside #917: `prune_expired` removed expired records from the
/// allowlist pages but never decremented `AllowlistCount`, so the count (and
/// `get_allowlist_count`) kept including pruned addresses.
#[test]
fn prune_expired_keeps_the_counts_in_step() {
    let (env, client, admin) = setup();
    allow(&env, &client, &admin, 0);
    allow(&env, &client, &admin, 150);
    let expiring_suspended = allow(&env, &client, &admin, 150);
    client.suspend(&admin, &expiring_suspended);
    assert_eq!(summary(&client), (3, 2, 1, 0));

    env.ledger().set_sequence_number(200);
    assert_eq!(client.prune_expired(&admin, &0), 0);

    assert_eq!(client.get_allowlist().len(), 1);
    assert_eq!(client.get_allowlist_count(), 1);
    assert_eq!(summary(&client), (1, 1, 0, 0));
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}
