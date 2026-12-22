//! `check_eligibility` explains compliance rejections (issue #849).
#![cfg(test)]
use super::*;
use compliance::{ComplianceContract, ComplianceContractClient};
use soroban_sdk::{
    testutils::{Address as _, Events as _, Ledger as _},
    vec, Address, Env, String, Vec,
};

struct Setup {
    env: Env,
    token: AssetTokenContractClient<'static>,
    compliance: ComplianceContractClient<'static>,
    admin: Address,
    alice: Address,
    bob: Address,
    spender: Address,
}

/// `alice` and `bob` are approved until ledger 200 in "KE", hold 100 each, and
/// have approved `spender`.
fn setup() -> Setup {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_sequence_number(100);
    let admin = Address::generate(&env);
    let compliance_id = env.register(ComplianceContract, ());
    let compliance = ComplianceContractClient::new(&env, &compliance_id);
    compliance.initialize(&admin);
    compliance.add_to_allowlist(&admin, &admin, &String::from_str(&env, "US"), &0);
    let token = AssetTokenContractClient::new(&env, &env.register(AssetTokenContract, ()));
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
    let (alice, bob) = (Address::generate(&env), Address::generate(&env));
    let spender = Address::generate(&env);
    for who in [&alice, &bob] {
        compliance.add_to_allowlist(&admin, who, &String::from_str(&env, "KE"), &200);
        token.transfer(&admin, who, &100);
        token.approve(who, &spender, &100, &1_000);
    }
    token.approve(&admin, &spender, &100, &1_000);
    Setup {
        env,
        token,
        compliance,
        admin,
        alice,
        bob,
        spender,
    }
}

const DENIALS: [Eligibility; 5] = [
    Eligibility::NotRegistered,
    Eligibility::Suspended,
    Eligibility::KycExpired,
    Eligibility::JurisdictionBlocked,
    Eligibility::HoldingPeriodActive,
];

/// Put `alice` into the state that produces `reason`, leaving `admin` allowed.
fn deny_alice(s: &Setup, reason: Eligibility) {
    match reason {
        Eligibility::NotRegistered => s.compliance.remove(&s.admin, &s.alice),
        Eligibility::Suspended => s.compliance.suspend(&s.admin, &s.alice),
        Eligibility::KycExpired => s.env.ledger().set_sequence_number(200),
        Eligibility::JurisdictionBlocked => s
            .compliance
            .block_jurisdiction(&s.admin, &String::from_str(&s.env, "KE")),
        Eligibility::HoldingPeriodActive => {
            s.compliance.set_min_holding_period(&s.admin, &s.alice, &50);
            s.compliance.record_acquisition(&s.admin, &s.alice);
        }
        Eligibility::Allowed | Eligibility::NotApproved => unreachable!(),
    }
}

/// For every denial reason: the view names it for the right party, the gate
/// agrees, and `transfer`, `transfer_from` and `transfer_batch` fail with the
/// unchanged error code, leaving no event and no balance change.
#[test]
fn test_reason_matches_every_transfer_path_for_both_parties() {
    for reason in DENIALS {
        let s = setup();
        deny_alice(&s, reason);
        assert!(!s.compliance.is_allowed(&s.alice));

        for (from, to, reasons, error) in [
            (
                &s.alice,
                &s.admin,
                [reason, Eligibility::Allowed],
                Error::SenderNotCompliant,
            ),
            (
                &s.admin,
                &s.alice,
                [Eligibility::Allowed, reason],
                Error::RecipientNotCompliant,
            ),
        ] {
            let parties = vec![&s.env, from.clone(), to.clone()];
            assert_eq!(
                s.token.check_eligibility(&parties),
                Vec::from_array(&s.env, reasons)
            );
            let balances = (s.token.balance(from), s.token.balance(to));

            assert_eq!(
                s.token.try_transfer(from, to, &1),
                Err(Ok(error.into())),
                "transfer {reason:?}"
            );
            // Even `is_allowed`'s own `expired`/`hldfail` events are discarded
            // with the failed call: nothing could carry the reason on-ledger.
            assert_eq!(s.env.events().all().events().len(), 0);
            assert_eq!(
                s.token.try_transfer_from(&s.spender, from, to, &1),
                Err(Ok(error.into())),
                "transfer_from {reason:?}"
            );
            assert_eq!(
                s.token
                    .try_transfer_batch(from, &vec![&s.env, (to.clone(), 1i128)]),
                Err(Ok(error.into())),
                "transfer_batch {reason:?}"
            );
            assert_eq!((s.token.balance(from), s.token.balance(to)), balances);
        }
    }
}

#[test]
fn test_reason_explains_mint_and_burn_rejections() {
    for reason in DENIALS {
        let s = setup();
        deny_alice(&s, reason);
        let alice = vec![&s.env, s.alice.clone()];
        assert_eq!(s.token.check_eligibility(&alice), vec![&s.env, reason]);
        assert_eq!(
            s.token.try_mint(&s.admin, &s.alice, &1),
            Err(Ok(Error::RecipientNotCompliant.into()))
        );
        assert_eq!(
            s.token
                .try_mint_batch(&s.admin, &vec![&s.env, (s.alice.clone(), 1i128)]),
            Err(Ok(Error::RecipientNotCompliant.into()))
        );
        assert_eq!(
            s.token.try_burn(&s.alice, &1),
            Err(Ok(Error::SenderNotCompliant.into()))
        );
    }
}

/// A batch fails with one code whichever entry was refused; the view says
/// which entry and why.
#[test]
fn test_reason_locates_the_refused_batch_entry() {
    let s = setup();
    let stranger = Address::generate(&s.env);
    s.compliance.suspend(&s.admin, &s.bob);
    let transfers = vec![
        &s.env,
        (s.alice.clone(), 1i128),
        (s.bob.clone(), 1i128),
        (stranger.clone(), 1i128),
    ];
    assert_eq!(
        s.token.try_transfer_batch(&s.admin, &transfers),
        Err(Ok(Error::RecipientNotCompliant.into()))
    );
    assert_eq!(s.token.balance(&s.alice), 100);
    assert_eq!(
        s.token.check_eligibility(&vec![
            &s.env,
            s.admin.clone(),
            s.alice.clone(),
            s.bob.clone(),
            stranger
        ]),
        vec![
            &s.env,
            Eligibility::Allowed,
            Eligibility::Allowed,
            Eligibility::Suspended,
            Eligibility::NotRegistered,
        ]
    );
}

/// The spender of `transfer_from` is not gated, so a denied spender is not a
/// reason for rejection.
#[test]
fn test_spender_is_not_a_checked_party() {
    let s = setup();
    assert_eq!(
        s.token.check_eligibility(&vec![&s.env, s.spender.clone()]),
        vec![&s.env, Eligibility::NotRegistered]
    );
    s.token.transfer_from(&s.spender, &s.alice, &s.bob, &10);
    assert_eq!(s.token.balance(&s.bob), 110);
}

#[test]
fn test_check_eligibility_needs_no_auth_and_works_while_paused() {
    let s = setup();
    s.token.pause(&s.admin);
    s.env.set_auths(&[]);
    assert_eq!(
        s.token.check_eligibility(&vec![&s.env, s.alice.clone()]),
        vec![&s.env, Eligibility::Allowed]
    );
    assert!(s.token.check_eligibility(&Vec::new(&s.env)).is_empty());
}

#[test]
fn test_check_eligibility_before_initialize() {
    let env = Env::default();
    let token = AssetTokenContractClient::new(&env, &env.register(AssetTokenContract, ()));
    assert_eq!(
        token.try_check_eligibility(&Vec::new(&env)),
        Err(Ok(Error::NotInitialized.into()))
    );
}

/// A compliance contract that only offers `is_allowed`, as deployed before
/// `eligibility_of` existed. It allows exactly one address.
mod legacy_gate {
    use soroban_sdk::{contract, contractimpl, Address, Env, String};

    #[contract]
    pub struct LegacyGate;

    #[contractimpl]
    impl LegacyGate {
        pub fn __constructor(env: Env, allowed: Address) {
            env.storage().instance().set(&0u32, &allowed);
        }
        pub fn is_allowed(env: Env, address: Address) -> bool {
            env.storage().instance().get(&0u32) == Some(address)
        }
        pub fn get_jurisdiction(_env: Env, _address: Address) -> Option<String> {
            None
        }
    }
}

#[test]
fn test_gate_without_eligibility_of_falls_back_to_is_allowed() {
    let s = setup();
    let gate = s.env.register(legacy_gate::LegacyGate, (s.admin.clone(),));
    s.token.set_compliance(&s.admin, &gate);
    assert_eq!(
        s.token
            .check_eligibility(&vec![&s.env, s.admin.clone(), s.alice.clone()]),
        vec![&s.env, Eligibility::Allowed, Eligibility::NotApproved]
    );
    // Transfers never depend on the newer method.
    s.token.transfer(&s.admin, &s.admin, &1);
    assert_eq!(
        s.token.try_transfer(&s.admin, &s.alice, &1),
        Err(Ok(Error::RecipientNotCompliant.into()))
    );
}
