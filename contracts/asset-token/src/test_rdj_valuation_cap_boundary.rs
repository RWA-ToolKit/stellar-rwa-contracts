#![cfg(test)]
//! Boundary coverage for the `MAX_VALUATION_CHANGE_BPS` cap in
//! `update_valuation` (issue #896).
//!
//! The initial valuation is 50_000_000 and the cap is 5_000 bps (50%), so the
//! largest permitted swing is exactly 25_000_000. The check is `diff > max`,
//! so a change equal to the cap is accepted and one unit more is rejected.
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String};

const START: i128 = 50_000_000;
const CAP: i128 = 25_000_000;

fn setup() -> (Env, AssetTokenContractClient<'static>, Address) {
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
        &1_000i128,
        &2u32,
        &compliance_id,
        &String::from_str(&env, "A tokenized NYC loft"),
        &START,
    );
    (env, token, admin)
}

#[test]
fn test_update_valuation_at_exact_bps_cap_boundary() {
    let (_env, token, admin) = setup();
    // Exactly +50% is accepted.
    token.update_valuation(&admin, &(START + CAP));
    assert_eq!(token.get_metadata().valuation, START + CAP);
}

#[test]
fn test_update_valuation_one_above_upward_cap_rejected() {
    let (_env, token, admin) = setup();
    let res = token.try_update_valuation(&admin, &(START + CAP + 1));
    assert_eq!(res, Err(Ok(Error::ValuationChangeTooLarge)));
    assert_eq!(token.get_metadata().valuation, START);
}

#[test]
fn test_update_valuation_downward_cap_boundary() {
    let (_env, token, admin) = setup();
    // One unit beyond -50% is rejected, exactly -50% is accepted.
    let res = token.try_update_valuation(&admin, &(START - CAP - 1));
    assert_eq!(res, Err(Ok(Error::ValuationChangeTooLarge)));
    token.update_valuation(&admin, &(START - CAP));
    assert_eq!(token.get_metadata().valuation, START - CAP);
}
