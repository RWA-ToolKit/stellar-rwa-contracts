#![cfg(test)]
//! `decimals` bound at `initialize` (issue #916).

use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{testutils::Address as _, Address, Env, String};

struct Setup {
    env: Env,
    token: AssetTokenContractClient<'static>,
    compliance_id: Address,
    admin: Address,
}

fn setup() -> Setup {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    let admin = Address::generate(&env);
    compliance.initialize(&admin);
    compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);
    let token_id = env.register(AssetTokenContract, ());
    let token = AssetTokenContractClient::new(&env, &token_id);
    Setup {
        env,
        token,
        compliance_id,
        admin,
    }
}

fn try_init(s: &Setup, decimals: u32) -> Result<(), Error> {
    let env = &s.env;
    match s.token.try_initialize(
        &s.admin,
        &String::from_str(env, "Decimals Asset"),
        &String::from_str(env, "DEC"),
        &String::from_str(env, "real_estate"),
        &1_000_000,
        &decimals,
        &s.compliance_id,
        &String::from_str(env, "decimals bound test"),
        &500,
    ) {
        Ok(Ok(())) => Ok(()),
        Err(Ok(e)) => Err(Error::try_from(e).expect("a contract error")),
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn max_decimals_is_18() {
    assert_eq!(MAX_DECIMALS, 18);
}

#[test]
fn zero_decimals_is_accepted() {
    let s = setup();
    assert_eq!(try_init(&s, 0), Ok(()));
    assert_eq!(s.token.get_metadata().decimals, 0);
}

#[test]
fn common_values_are_accepted() {
    for d in [2u32, 6, 7] {
        let s = setup();
        assert_eq!(try_init(&s, d), Ok(()), "decimals {d}");
        assert_eq!(s.token.get_metadata().decimals, d);
    }
}

#[test]
fn the_maximum_is_inclusive() {
    let s = setup();
    assert_eq!(try_init(&s, MAX_DECIMALS), Ok(()));
    assert_eq!(s.token.get_metadata().decimals, MAX_DECIMALS);
}

#[test]
fn one_above_the_maximum_is_rejected() {
    let s = setup();
    assert_eq!(try_init(&s, MAX_DECIMALS + 1), Err(Error::InvalidInput));
}

#[test]
fn extreme_values_are_rejected() {
    for d in [77u32, 255, 1_000, u32::MAX] {
        let s = setup();
        assert_eq!(try_init(&s, d), Err(Error::InvalidInput), "decimals {d}");
    }
}

#[test]
fn a_rejected_initialize_leaves_the_token_uninitialized() {
    let s = setup();
    assert_eq!(try_init(&s, 255), Err(Error::InvalidInput));
    // Nothing was stored, so a corrected call still succeeds and mints the
    // supply to the admin exactly once.
    assert_eq!(try_init(&s, 7), Ok(()));
    assert_eq!(s.token.get_metadata().decimals, 7);
    assert_eq!(s.token.balance(&s.admin), 1_000_000);
    assert_eq!(s.token.total_supply(), 1_000_000);
}

#[test]
fn version_is_bumped() {
    let s = setup();
    assert_eq!(s.token.version(), 2);
}
