//! Issue #845: a first admin proposal and a replacement emit distinguishable
//! events. The existing `proposed` event is unchanged and is emitted first.

#![cfg(test)]

use super::*;
use soroban_sdk::{
    symbol_short,
    testutils::{Address as _, Events},
    Address, Env, IntoVal,
};

fn setup() -> (Env, Address, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(ComplianceContract, ());
    let admin = Address::generate(&env);
    ComplianceContractClient::new(&env, &contract_id).initialize(&admin);
    (env, contract_id, admin)
}

#[test]
fn first_proposal_emits_created_event() {
    let (env, contract_id, admin) = setup();
    let client = ComplianceContractClient::new(&env, &contract_id);
    let successor = Address::generate(&env);

    client.propose_admin(&admin, &successor);

    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                contract_id.clone(),
                (symbol_short!("proposed"), admin.clone()).into_val(&env),
                successor.clone().into_val(&env),
            ),
            (
                contract_id.clone(),
                (symbol_short!("prop_new"), admin.clone()).into_val(&env),
                successor.clone().into_val(&env),
            ),
        ]
    );
}

#[test]
fn replacement_emits_replaced_event_with_previous_pending() {
    let (env, contract_id, admin) = setup();
    let client = ComplianceContractClient::new(&env, &contract_id);
    let first = Address::generate(&env);
    let second = Address::generate(&env);

    client.propose_admin(&admin, &first);
    client.propose_admin(&admin, &second);

    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                contract_id.clone(),
                (symbol_short!("proposed"), admin.clone()).into_val(&env),
                second.clone().into_val(&env),
            ),
            (
                contract_id.clone(),
                (symbol_short!("prop_repl"), admin.clone()).into_val(&env),
                (first.clone(), second.clone()).into_val(&env),
            ),
        ]
    );
}

#[test]
fn proposal_after_cancel_emits_created_event_again() {
    let (env, contract_id, admin) = setup();
    let client = ComplianceContractClient::new(&env, &contract_id);
    let first = Address::generate(&env);
    let second = Address::generate(&env);

    client.propose_admin(&admin, &first);
    client.cancel_admin_proposal(&admin);
    client.propose_admin(&admin, &second);

    // Cancelling clears the pending slot, so the next proposal is a creation,
    // not a replacement.
    assert_eq!(
        env.events().all(),
        soroban_sdk::vec![
            &env,
            (
                contract_id.clone(),
                (symbol_short!("proposed"), admin.clone()).into_val(&env),
                second.clone().into_val(&env),
            ),
            (
                contract_id.clone(),
                (symbol_short!("prop_new"), admin.clone()).into_val(&env),
                second.clone().into_val(&env),
            ),
        ]
    );
}
