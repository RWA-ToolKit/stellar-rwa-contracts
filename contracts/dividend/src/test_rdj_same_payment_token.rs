#![cfg(test)]
//! Issue #893: `create_distribution` where `payment_token == asset_token`.
//!
//! Actual behaviour (from source): there is no guard against the two being
//! equal. The escrow is pulled with a plain token `transfer` of the asset
//! token itself, and the snapshot is frozen from the supplied `eligible`
//! list, so eligibility is not affected by the escrow move. This test pins
//! that. NOTE: on main the dividend crate's lib.rs is truncated (file ends
//! inside a doc comment), so this test cannot compile until that is fixed.
use super::*;
use asset_token::{AssetTokenContract, AssetTokenContractClient};
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String, Vec};

#[test]
fn test_create_distribution_same_token_as_payment() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let comp_id = env.register(ComplianceContract, ());
    let comp = ComplianceContractClient::new(&env, &comp_id);
    comp.initialize(&admin);
    let div_id = env.register(DividendContract, ());
    let dividend = DividendContractClient::new(&env, &div_id);
    dividend.initialize(&admin);
    // The escrow transfer is compliance-gated, so the dividend contract must
    // be allowlisted to receive the asset token.
    for a in [&admin, &div_id] {
        comp.add_to_allowlist(&admin, a, &String::from_str(&env, "US"), &0);
    }
    let asset_id = env.register(AssetTokenContract, ());
    let asset = AssetTokenContractClient::new(&env, &asset_id);
    asset.initialize(
        &admin,
        &String::from_str(&env, "Loft"),
        &String::from_str(&env, "LFT"),
        &String::from_str(&env, "real_estate"),
        &1_000i128,
        &0u32,
        &comp_id,
        &String::from_str(&env, "desc"),
        &1_000i128,
    );

    let mut eligible = Vec::new(&env);
    eligible.push_back((admin.clone(), 1_000i128));
    let id = dividend.create_distribution(&admin, &asset_id, &asset_id, &100, &eligible);

    let d = dividend.get_distribution(&id);
    assert_eq!(d.asset_token, asset_id);
    assert_eq!(d.payment_token, asset_id);
    assert_eq!(d.total_amount, 100);
    // Escrow moved out of the admin's asset balance into the dividend contract.
    assert_eq!(asset.balance(&admin), 900);
    assert_eq!(asset.balance(&div_id), 100);
    // The frozen snapshot is unaffected by the escrow transfer.
    assert_eq!(dividend.claimable(&id, &admin), 100);
}
