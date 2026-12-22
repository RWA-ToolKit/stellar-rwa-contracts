#![cfg(test)]
//! `bulk_status_of` (issue #911) and `is_initialized` (issue #912).

extern crate std;

use super::*;
use soroban_sdk::{
    testutils::{Address as _, Events, Ledger as _},
    vec, Address, Env, String, Vec,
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

fn approve(
    env: &Env,
    client: &ComplianceContractClient,
    admin: &Address,
    expires_at: u32,
) -> Address {
    let who = Address::generate(env);
    client.add_to_allowlist(admin, &who, &String::from_str(env, "US"), &expires_at);
    who
}

#[test]
fn reports_each_status_in_input_order() {
    let (env, client, admin) = setup();
    let approved = approve(&env, &client, &admin, 0);
    let suspended = approve(&env, &client, &admin, 0);
    client.suspend(&admin, &suspended);
    let removed = approve(&env, &client, &admin, 0);
    client.remove(&admin, &removed);
    let unseen = Address::generate(&env);

    let got = client.bulk_status_of(&vec![
        &env,
        unseen.clone(),
        approved.clone(),
        suspended.clone(),
        removed.clone(),
        approved.clone(),
    ]);
    assert_eq!(
        got,
        vec![
            &env,
            None,
            Some(ComplianceStatus::Approved),
            Some(ComplianceStatus::Suspended),
            None,
            Some(ComplianceStatus::Approved),
        ]
    );
}

#[test]
fn agrees_with_status_of_including_expired_records() {
    let (env, client, admin) = setup();
    let expiring = approve(&env, &client, &admin, 200);
    let suspended = approve(&env, &client, &admin, 0);
    client.suspend(&admin, &suspended);
    env.ledger().set_sequence_number(500); // `expiring` is now past its expiry

    let addrs = vec![&env, expiring.clone(), suspended, Address::generate(&env)];
    let bulk = client.bulk_status_of(&addrs);
    for (i, a) in addrs.iter().enumerate() {
        assert_eq!(bulk.get(i as u32).unwrap(), client.status_of(&a));
    }
    // Stored status, not the transfer decision: still Approved, though
    // is_allowed now refuses it.
    assert_eq!(bulk.get(0).unwrap(), Some(ComplianceStatus::Approved));
    assert!(!client.is_allowed(&expiring));
}

#[test]
fn an_empty_list_returns_an_empty_list() {
    let (env, client, _admin) = setup();
    assert_eq!(client.bulk_status_of(&Vec::new(&env)).len(), 0);
}

#[test]
fn accepts_exactly_the_maximum_and_rejects_one_more() {
    let (env, client, admin) = setup();
    let mut addrs = Vec::new(&env);
    for _ in 0..MAX_BULK_STATUS {
        addrs.push_back(approve(&env, &client, &admin, 0));
    }
    let got = client.bulk_status_of(&addrs);
    assert_eq!(got.len(), MAX_BULK_STATUS);
    assert!(got.iter().all(|s| s == Some(ComplianceStatus::Approved)));

    addrs.push_back(Address::generate(&env));
    assert_eq!(
        client.try_bulk_status_of(&addrs),
        Err(Ok(soroban_sdk::Error::from(Error::BatchTooLarge)))
    );
}

#[test]
fn a_full_batch_fits_the_footprint_limit() {
    let (env, client, admin) = setup();
    let mut addrs = Vec::new(&env);
    for _ in 0..MAX_BULK_STATUS {
        addrs.push_back(approve(&env, &client, &admin, 0));
    }
    env.cost_estimate().budget().reset_default();
    client.bulk_status_of(&addrs);
    let r = env.cost_estimate().resources();
    let footprint = r.disk_read_entries + r.memory_read_entries + r.write_entries;
    std::println!(
        "bulk_status_of x{MAX_BULK_STATUS}: footprint={footprint} writes={} cpu={} mem={} read_bytes={}",
        r.write_entries,
        r.instructions,
        r.mem_bytes,
        r.disk_read_bytes
    );
    assert_eq!(r.write_entries, 0, "a read-only view must not write");
    assert!(
        footprint <= 100,
        "footprint {footprint} exceeds the 100-entry limit"
    );
}

#[test]
fn emits_no_events() {
    let (env, client, admin) = setup();
    let a = approve(&env, &client, &admin, 0);
    let _ = env.events().all();
    client.bulk_status_of(&vec![&env, a]);
    assert_eq!(env.events().all().events().len(), 0);
}

#[test]
fn is_initialized_tracks_initialize() {
    let env = Env::default();
    env.mock_all_auths();
    let id = env.register(ComplianceContract, ());
    let client = ComplianceContractClient::new(&env, &id);
    assert!(!client.is_initialized());
    client.initialize(&Address::generate(&env));
    assert!(client.is_initialized());
}

#[test]
fn version_is_bumped() {
    let (_env, client, _admin) = setup();
    assert_eq!(client.version(), 4);
}
