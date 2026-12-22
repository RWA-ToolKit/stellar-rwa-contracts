//! #888: `cancel_distribution` called twice in a row.
//!
//! Expectations come from the pre-truncation source of `cancel_distribution`
//! (git history before 25d37c9): a cancelled distribution has
//! `completed = true`, so a second cancel panics with `Error::NothingToClaim`
//! (#6) before any token transfer, and the escrow is refunded exactly once.
//! NOTE: upstream `lib.rs` is currently truncated, so this file cannot compile
//! until the dividend lib is restored.
#![cfg(test)]
use super::*;
use asset_token::{AssetTokenContract, AssetTokenContractClient};
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, token, Address, Env, String, Vec};

fn setup() -> (Env, DividendContractClient<'static>, Address, Address, u64) {
    let env = Env::default();
    env.mock_all_auths();
    let admin = Address::generate(&env);
    let holder = Address::generate(&env);
    let comp_id = env.register(ComplianceContract, ());
    let comp = ComplianceContractClient::new(&env, &comp_id);
    comp.initialize(&admin);
    for a in [&admin, &holder] {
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
    asset.transfer(&admin, &holder, &400);
    let pay_id = env
        .register_stellar_asset_contract_v2(admin.clone())
        .address();
    token::StellarAssetClient::new(&env, &pay_id).mint(&admin, &10_000);
    let div_id = env.register(DividendContract, ());
    let dividend = DividendContractClient::new(&env, &div_id);
    dividend.initialize(&admin);
    let mut eligible = Vec::new(&env);
    eligible.push_back((holder, 400i128));
    eligible.push_back((admin.clone(), 600i128));
    let id = dividend.create_distribution(&admin, &asset_id, &pay_id, &1000, &eligible);
    (env, dividend, admin, pay_id, id)
}

#[test]
fn test_cancel_distribution_twice_rejected() {
    let (env, dividend, admin, pay_id, id) = setup();
    let pay = token::TokenClient::new(&env, &pay_id);
    assert_eq!(pay.balance(&admin), 9_000);

    dividend.cancel_distribution(&admin, &id);
    assert_eq!(pay.balance(&admin), 10_000);

    // Second cancel is rejected with NothingToClaim (#6).
    let res = dividend.try_cancel_distribution(&admin, &id);
    assert!(res.is_err());
    assert!(matches!(res, Err(Ok(e)) if e == Error::NothingToClaim));

    // No second refund: balance unchanged, state still cancelled + completed.
    assert_eq!(pay.balance(&admin), 10_000);
    let d = dividend.get_distribution(&id);
    assert!(d.completed);
    assert!(d.cancelled);
}
