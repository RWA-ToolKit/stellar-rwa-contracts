//! #889 — `transfer_batch` with one non-compliant recipient among compliant
//! ones. Confirmed behaviour: the whole call reverts with
//! `RecipientNotCompliant` and no entry is partially applied.
#![cfg(test)]
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String, Vec};

struct Ctx {
    env: Env,
    token: AssetTokenContractClient<'static>,
    compliance: ComplianceContractClient<'static>,
    admin: Address,
}

fn ctx(supply: i128) -> Ctx {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);
    let token_id = env.register(AssetTokenContract, ());
    let token = AssetTokenContractClient::new(&env, &token_id);
    token.initialize(
        &admin,
        &String::from_str(&env, "Manhattan Loft"),
        &String::from_str(&env, "MLOFT"),
        &String::from_str(&env, "real_estate"),
        &supply,
        &2u32,
        &compliance_id,
        &String::from_str(&env, "A tokenized NYC loft"),
        &50_000_000i128,
    );
    Ctx {
        env,
        token,
        compliance,
        admin,
    }
}

fn approved(c: &Ctx) -> Address {
    let a = Address::generate(&c.env);
    c.compliance
        .add_to_allowlist(&c.admin, &a, &String::from_str(&c.env, "US"), &0);
    a
}

/// Recipient #3 of 5 is not allow-listed: the call fails with
/// `RecipientNotCompliant` and no balance (including the earlier compliant
/// recipients' and the sender's) changes.
#[test]
fn test_transfer_batch_partial_compliance_failure_reverts_all() {
    let c = ctx(1_000);
    let r1 = approved(&c);
    let r2 = approved(&c);
    let stranger = Address::generate(&c.env);
    let r4 = approved(&c);
    let r5 = approved(&c);
    let mut batch: Vec<(Address, i128)> = Vec::new(&c.env);
    batch.push_back((r1.clone(), 10));
    batch.push_back((r2.clone(), 20));
    batch.push_back((stranger.clone(), 30));
    batch.push_back((r4.clone(), 40));
    batch.push_back((r5.clone(), 50));

    let res = c.token.try_transfer_batch(&c.admin, &batch);
    assert_eq!(res.err(), Some(Ok(Error::RecipientNotCompliant)));

    assert_eq!(c.token.balance(&c.admin), 1_000);
    for a in [&r1, &r2, &stranger, &r4, &r5] {
        assert_eq!(c.token.balance(a), 0);
    }
    assert_eq!(c.token.total_supply(), 1_000);
}

/// Control: the same batch with the stranger allow-listed succeeds in full.
#[test]
fn test_transfer_batch_all_compliant_applies_every_entry() {
    let c = ctx(1_000);
    let r1 = approved(&c);
    let r2 = approved(&c);
    let mut batch: Vec<(Address, i128)> = Vec::new(&c.env);
    batch.push_back((r1.clone(), 10));
    batch.push_back((r2.clone(), 20));
    c.token.transfer_batch(&c.admin, &batch);
    assert_eq!(c.token.balance(&c.admin), 970);
    assert_eq!(c.token.balance(&r1), 10);
    assert_eq!(c.token.balance(&r2), 20);
    assert_eq!(c.token.total_supply(), 1_000);
}
