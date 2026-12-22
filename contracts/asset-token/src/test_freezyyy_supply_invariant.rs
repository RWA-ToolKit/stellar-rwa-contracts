//! #892 — `total_supply()` equals the sum of all `balance()` values after each
//! step of a fixed mint / mint_batch / burn / transfer_batch / transfer
//! sequence. Deterministic, not randomized.
#![cfg(test)]
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String, Vec};

fn setup() -> (Env, AssetTokenContractClient<'static>, Address, [Address; 3]) {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    let us = String::from_str(&env, "US");
    compliance.add_to_allowlist(&admin, &admin, &us, &0);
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
    let a = Address::generate(&env);
    let b = Address::generate(&env);
    let c = Address::generate(&env);
    for x in [&a, &b, &c] {
        compliance.add_to_allowlist(&admin, x, &us, &0);
    }
    (env, token, admin, [a, b, c])
}

fn check(token: &AssetTokenContractClient, holders: &[&Address], expected: i128) {
    let sum: i128 = holders.iter().map(|h| token.balance(h)).sum();
    assert_eq!(sum, token.total_supply());
    assert_eq!(token.total_supply(), expected);
}

#[test]
fn test_supply_equals_sum_of_balances_across_mixed_operations() {
    let (env, token, admin, [a, b, c]) = setup();
    let h = [&admin, &a, &b, &c];
    check(&token, &h, 1_000);

    token.mint(&admin, &a, &200);
    check(&token, &h, 1_200);

    let mut mb: Vec<(Address, i128)> = Vec::new(&env);
    mb.push_back((b.clone(), 300));
    mb.push_back((c.clone(), 100));
    token.mint_batch(&admin, &mb);
    check(&token, &h, 1_600);

    token.burn(&a, &50);
    check(&token, &h, 1_550);

    let mut tb: Vec<(Address, i128)> = Vec::new(&env);
    tb.push_back((a.clone(), 10));
    tb.push_back((b.clone(), 20));
    tb.push_back((c.clone(), 30));
    token.transfer_batch(&admin, &tb);
    check(&token, &h, 1_550);

    token.transfer(&b, &c, &25);
    check(&token, &h, 1_550);

    token.burn(&b, &100);
    check(&token, &h, 1_450);

    // Spot-check individual balances against hand-computed values.
    assert_eq!(token.balance(&admin), 940);
    assert_eq!(token.balance(&a), 160);
    assert_eq!(token.balance(&b), 195);
    assert_eq!(token.balance(&c), 155);
}

/// A failed burn (over balance) must leave the invariant untouched.
#[test]
fn test_failed_burn_leaves_supply_and_balances_unchanged() {
    let (_env, token, admin, [a, b, c]) = setup();
    let h = [&admin, &a, &b, &c];
    token.mint(&admin, &a, &10);
    assert!(token.try_burn(&a, &11).is_err());
    check(&token, &h, 1_010);
}
