//! #897: end-to-end issuer workflow across compliance, asset-token and
//! dividend: allowlist -> mint -> transfer -> distribute -> claim.
//!
//! The registry step is not covered here: the dividend crate has no
//! `registry` dev-dependency and this change deliberately edits no Cargo
//! files. Written against the APIs used by `test_claim_storage_layout.rs`;
//! never compiled or run by the author.
#![cfg(test)]

use super::*;
use asset_token::{AssetTokenContract, AssetTokenContractClient};
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, token, Address, Env, String, Vec};

#[test]
fn makeem_issuer_workflow_end_to_end() {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let alice = Address::generate(&env);
    let bob = Address::generate(&env);

    // Compliance: allowlist issuer and holders.
    let comp_id = env.register(ComplianceContract, ());
    let comp = ComplianceContractClient::new(&env, &comp_id);
    comp.initialize(&admin);
    let us = String::from_str(&env, "US");
    for who in [&admin, &alice, &bob] {
        comp.add_to_allowlist(&admin, who, &us, &0);
    }
    assert!(comp.is_allowed(&alice));

    // Asset token: initial supply 0, then mint and transfer.
    let asset_id = env.register(AssetTokenContract, ());
    let asset = AssetTokenContractClient::new(&env, &asset_id);
    asset.initialize(
        &admin,
        &String::from_str(&env, "Loft"),
        &String::from_str(&env, "LFT"),
        &String::from_str(&env, "real_estate"),
        &0i128,
        &0u32,
        &comp_id,
        &String::from_str(&env, "desc"),
        &1000i128,
    );
    asset.mint(&admin, &alice, &1000);
    asset.transfer(&alice, &bob, &400);
    assert_eq!(asset.balance(&alice), 600);
    assert_eq!(asset.balance(&bob), 400);
    assert_eq!(asset.total_supply(), 1000);

    // Dividend: distribute 1000 payment tokens by snapshot, then claim.
    let pay_id = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    token::StellarAssetClient::new(&env, &pay_id).mint(&admin, &1000);
    let div_id = env.register(DividendContract, ());
    let dividend = DividendContractClient::new(&env, &div_id);
    dividend.initialize(&admin);
    let mut eligible = Vec::new(&env);
    eligible.push_back((alice.clone(), 600i128));
    eligible.push_back((bob.clone(), 400i128));
    let id = dividend.create_distribution(&admin, &asset_id, &pay_id, &1000, &eligible);

    assert_eq!(dividend.claimable(&id, &alice), 600);
    assert_eq!(dividend.claimable(&id, &bob), 400);
    dividend.claim(&id, &alice);
    dividend.claim(&id, &bob);

    let pay = token::Client::new(&env, &pay_id);
    assert_eq!(pay.balance(&alice), 600);
    assert_eq!(pay.balance(&bob), 400);
    assert_eq!(dividend.claimable(&id, &alice), 0);
}
