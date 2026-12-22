//! Issue #845: a first admin proposal and a replacement emit distinguishable
//! events. The existing `proposed` event is unchanged and is emitted first.

#![cfg(test)]

use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Events},
    Address, Env, IntoVal, String,
};

fn setup() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let compliance_id = env.register(ComplianceContract, ());
    let admin = Address::generate(&env);
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    compliance.initialize(&admin);
    compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);

    let token_id = env.register(AssetTokenContract, ());
    AssetTokenContractClient::new(&env, &token_id).initialize(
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
    (env, token_id, admin)
}

#[test]
fn first_proposal_emits_created_event() {
    let (env, token_id, admin) = setup();
    let client = AssetTokenContractClient::new(&env, &token_id);
    let successor = Address::generate(&env);

    client.propose_admin(&admin, &successor);

    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                token_id.clone(),
                (symbol_short!("proposed"), admin.clone()).into_val(&env),
                successor.clone().into_val(&env),
            ),
            (
                token_id.clone(),
                (symbol_short!("prop_new"), admin.clone()).into_val(&env),
                successor.clone().into_val(&env),
            ),
        ]
    );
}

#[test]
fn replacement_emits_replaced_event_with_previous_pending() {
    let (env, token_id, admin) = setup();
    let client = AssetTokenContractClient::new(&env, &token_id);
    let first = Address::generate(&env);
    let second = Address::generate(&env);

    client.propose_admin(&admin, &first);
    client.propose_admin(&admin, &second);

    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                token_id.clone(),
                (symbol_short!("proposed"), admin.clone()).into_val(&env),
                second.clone().into_val(&env),
            ),
            (
                token_id.clone(),
                (symbol_short!("prop_repl"), admin.clone()).into_val(&env),
                (first.clone(), second.clone()).into_val(&env),
            ),
        ]
    );
}
