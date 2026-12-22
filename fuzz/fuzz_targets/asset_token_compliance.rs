//! Fuzz target: asset-token and compliance driven together (issue #846).
//!
//! Both real contracts are registered in one host. Random sequences of KYC
//! changes (approve, suspend, reinstate, remove, prune, jurisdiction blocks,
//! holding periods), ledger advances and token operations run against them,
//! and every outcome is compared with [`Model`], an independent
//! re-implementation of the rules that never asks the contracts whether an
//! address is allowed.
//!
//! Invariants, checked after every operation:
//! - No token operation succeeds when a checked party is non-compliant.
//! - An operation the rules permit is not rejected, and a rejected one fails
//!   with the error for the first rule it breaks.
//! - A failed call changes no balance, allowance or supply; a successful one
//!   changes exactly what it should.
//! - Total supply equals the sum of all balances.
//! - `is_allowed`, `eligibility_of` and `check_eligibility` agree with the
//!   model for every address.
//!
//! # What "race" means here
//!
//! Issue #846 gives a suspend landing between a transfer's two `is_allowed`
//! checks as an example. That cannot happen: a Soroban transaction executes
//! atomically and the compliance contract never calls back out, so both checks
//! read the same compliance state. The orderings that exist are those between
//! whole invocations, and those are what the operation sequences explore, e.g.
//! approve -> transfer -> suspend -> transfer_from with the earlier allowance.
//!
//! Not modelled: jurisdiction holding caps and frozen balances (neither is a
//! compliance-status rule), and ledger-entry archival (TTLs are set beyond the
//! ledgers a case can reach).
//!
//! # How to run
//!
//! ```bash
//! cd fuzz
//! cargo run --profile fuzz --bin asset_token_compliance               # default seed
//! cargo run --profile fuzz --bin asset_token_compliance -- 12345      # other seed
//! cargo run --profile fuzz --bin asset_token_compliance -- 1 100000   # seed, cases
//! ```
//!
//! Do not use `--release`: that profile aborts on panic, while a rejected
//! contract call unwinds.
//!
//! A violated invariant panics after printing the seed, case number and
//! operations, which reproduce it.

use arbitrary::{Arbitrary, Unstructured};
use asset_token::{AssetTokenContract, AssetTokenContractClient, Error as TokenError};
use compliance::{
    AllowlistEntry, ComplianceContract, ComplianceContractClient, Error as ComplianceError,
};
use rwa_common::Eligibility;
use soroban_sdk::{
    testutils::{Address as _, EnvTestConfig, Ledger as _},
    Address, Env, InvokeError, String, Vec as SorobanVec,
};
use std::collections::BTreeMap;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Index 0 is the admin of both contracts and holds the initial supply.
const USERS: usize = 5;
const JURISDICTIONS: [&str; 3] = ["US", "KE", "DE"];
const INITIAL_SUPPLY: i128 = 1_000;
const OPS_PER_CASE: usize = 48;
const DEFAULT_CASES: usize = 500;
/// Beyond any ledger a case can reach.
const FAR_LEDGER: u32 = 1_000_000;

#[derive(Debug, Clone, Copy, Arbitrary)]
struct User(u8);

impl User {
    fn index(self) -> usize {
        self.0 as usize % USERS
    }
}

#[derive(Debug, Clone, Copy, Arbitrary)]
struct Jurisdiction(u8);

impl Jurisdiction {
    fn index(self) -> usize {
        self.0 as usize % JURISDICTIONS.len()
    }
}

/// `None` never expires; `Some(n)` expires `n % 16` ledgers from now, so `0`
/// is an already-expired (invalid) input and boundaries are hit often.
#[derive(Debug, Clone, Copy, Arbitrary)]
struct Expiry(Option<u8>);

#[derive(Debug, Clone, Copy)]
enum Amount {
    Small(i128),
    Any(i128),
    Max,
    Zero,
    /// The sender's whole balance, or one more than that.
    Whole {
        plus_one: bool,
    },
}

/// Mostly amounts that can succeed, so compliance decides the outcome.
impl<'a> Arbitrary<'a> for Amount {
    fn arbitrary(u: &mut Unstructured<'a>) -> arbitrary::Result<Self> {
        Ok(match u.int_in_range(0..=15u8)? {
            0 => Amount::Zero,
            1 => Amount::Max,
            2 => Amount::Any(u.arbitrary()?),
            3 => Amount::Whole { plus_one: true },
            4 => Amount::Whole { plus_one: false },
            _ => Amount::Small(u.int_in_range(1..=20)?),
        })
    }
}

#[derive(Debug, Clone, Arbitrary)]
enum Op {
    Approve(User, Jurisdiction, Expiry),
    ApproveBatch([(User, Jurisdiction, Expiry); 2]),
    Suspend(User),
    Reinstate(User),
    Remove(User),
    /// Unbounded: which records a bounded pass reaches depends on page order.
    Prune,
    Block(Jurisdiction),
    Unblock(Jurisdiction),
    HoldingPeriod(User, u8),
    RecordAcquisition(User),
    AdvanceLedger(u8),
    Pause,
    Unpause,
    Allowance(User, User, Amount),
    Transfer(User, User, Amount),
    TransferFrom(User, User, User, Amount),
    TransferBatch(User, [(User, Amount); 3], u8),
    Mint(User, Amount),
    MintBatch([(User, Amount); 3], u8),
    Burn(User, Amount),
}

impl Op {
    /// Draw an operation, weighting token operations to about half of all
    /// steps and keeping pauses short-lived so they do not hide the rest.
    fn generate(u: &mut Unstructured, paused: bool) -> arbitrary::Result<Op> {
        if paused && u.ratio(1u8, 3u8)? {
            return Ok(Op::Unpause);
        }
        let op = if u.ratio(1u8, 3u8)? {
            match u.int_in_range(0..=3u8)? {
                0 => Op::Transfer(u.arbitrary()?, u.arbitrary()?, u.arbitrary()?),
                1 => Op::TransferFrom(
                    u.arbitrary()?,
                    u.arbitrary()?,
                    u.arbitrary()?,
                    u.arbitrary()?,
                ),
                2 => Op::TransferBatch(u.arbitrary()?, u.arbitrary()?, u.arbitrary()?),
                _ => Op::Mint(u.arbitrary()?, u.arbitrary()?),
            }
        } else {
            u.arbitrary()?
        };
        if matches!(op, Op::Pause) && !u.ratio(1u8, 3u8)? {
            return Op::generate(u, true);
        }
        Ok(op)
    }
}

#[derive(Debug, Clone, Copy)]
struct Kyc {
    suspended: bool,
    jurisdiction: usize,
    expires_at: u32,
}

/// The documented rules, restated over plain data.
#[derive(Debug, Clone, Default)]
struct Model {
    ledger: u32,
    kyc: [Option<Kyc>; USERS],
    blocked: [bool; JURISDICTIONS.len()],
    min_holding: [u64; USERS],
    acquired_at: [Option<u64>; USERS],
    paused: bool,
    balances: [i128; USERS],
    allowances: BTreeMap<(usize, usize), i128>,
    supply: i128,
}

impl Model {
    fn eligibility(&self, user: usize) -> Eligibility {
        let Some(kyc) = self.kyc[user] else {
            return Eligibility::NotRegistered;
        };
        let held_for = self.acquired_at[user].map(|at| self.ledger as u64 - at);
        if kyc.suspended {
            Eligibility::Suspended
        } else if kyc.expires_at != 0 && kyc.expires_at <= self.ledger {
            Eligibility::KycExpired
        } else if self.blocked[kyc.jurisdiction] {
            Eligibility::JurisdictionBlocked
        } else if held_for.is_some_and(|held| held < self.min_holding[user]) {
            Eligibility::HoldingPeriodActive
        } else {
            Eligibility::Allowed
        }
    }

    fn check(&self, user: usize, error: TokenError) -> Result<(), TokenError> {
        if self.eligibility(user) == Eligibility::Allowed {
            Ok(())
        } else {
            Err(error)
        }
    }

    fn not_paused(&self) -> Result<(), TokenError> {
        if self.paused {
            return Err(TokenError::Paused);
        }
        Ok(())
    }

    fn debit(&mut self, from: usize, amount: i128) -> Result<(), TokenError> {
        if self.balances[from] < amount {
            return Err(TokenError::InsufficientBalance);
        }
        self.balances[from] -= amount;
        Ok(())
    }

    fn transfer(&mut self, from: usize, to: usize, amount: i128) -> Result<(), TokenError> {
        positive(amount)?;
        self.not_paused()?;
        self.check(from, TokenError::SenderNotCompliant)?;
        self.check(to, TokenError::RecipientNotCompliant)?;
        self.debit(from, amount)?;
        self.balances[to] += amount;
        Ok(())
    }

    fn transfer_from(
        &mut self,
        spender: usize,
        from: usize,
        to: usize,
        amount: i128,
    ) -> Result<(), TokenError> {
        positive(amount)?;
        self.not_paused()?;
        self.check(from, TokenError::SenderNotCompliant)?;
        self.check(to, TokenError::RecipientNotCompliant)?;
        let allowance = self.allowances.entry((from, spender)).or_default();
        if *allowance < amount {
            return Err(TokenError::InsufficientAllowance);
        }
        *allowance -= amount;
        self.debit(from, amount)?;
        self.balances[to] += amount;
        Ok(())
    }

    fn transfer_batch(&mut self, from: usize, entries: &[(usize, i128)]) -> Result<(), TokenError> {
        self.not_paused()?;
        self.check(from, TokenError::SenderNotCompliant)?;
        let mut total = 0i128;
        for &(_, amount) in entries {
            positive(amount)?;
            total = total.checked_add(amount).ok_or(TokenError::Overflow)?;
        }
        for &(to, amount) in entries {
            self.transfer(from, to, amount)?;
        }
        Ok(())
    }

    fn mint(&mut self, to: usize, amount: i128) -> Result<(), TokenError> {
        positive(amount)?;
        self.not_paused()?;
        self.check(to, TokenError::RecipientNotCompliant)?;
        self.supply = self
            .supply
            .checked_add(amount)
            .ok_or(TokenError::Overflow)?;
        self.balances[to] += amount;
        Ok(())
    }

    fn mint_batch(&mut self, entries: &[(usize, i128)]) -> Result<(), TokenError> {
        self.not_paused()?;
        entries.iter().try_for_each(|&(to, n)| self.mint(to, n))
    }

    fn burn(&mut self, from: usize, amount: i128) -> Result<(), TokenError> {
        positive(amount)?;
        self.not_paused()?;
        self.check(from, TokenError::SenderNotCompliant)?;
        self.debit(from, amount)?;
        self.supply -= amount;
        Ok(())
    }

    fn approve(&mut self, from: usize, spender: usize, amount: i128) -> Result<(), TokenError> {
        if amount < 0 {
            return Err(TokenError::InvalidAmount);
        }
        self.not_paused()?;
        self.allowances.insert((from, spender), amount);
        Ok(())
    }

    fn expiry(&self, expiry: Expiry) -> u32 {
        expiry.0.map_or(0, |n| self.ledger + n as u32 % 16)
    }

    fn add_kyc(&mut self, entries: &[(usize, usize, u32)]) -> Result<(), ComplianceError> {
        for &(user, jurisdiction, expires_at) in entries {
            if expires_at != 0 && expires_at <= self.ledger {
                return Err(ComplianceError::InvalidExpiry);
            }
            self.kyc[user] = Some(Kyc {
                suspended: false,
                jurisdiction,
                expires_at,
            });
        }
        Ok(())
    }

    fn set_suspended(&mut self, user: usize, suspended: bool) -> Result<(), ComplianceError> {
        let kyc = self.kyc[user]
            .as_mut()
            .ok_or(ComplianceError::RecordNotFound)?;
        if !suspended && !kyc.suspended {
            return Err(ComplianceError::NotSuspended);
        }
        kyc.suspended = suspended;
        Ok(())
    }
}

fn positive(amount: i128) -> Result<(), TokenError> {
    if amount <= 0 {
        return Err(TokenError::InvalidAmount);
    }
    Ok(())
}

/// What a run exercised, so that a run which never reached an interesting
/// state is reported instead of passing silently.
#[derive(Debug, Default)]
struct Coverage {
    outcomes: BTreeMap<(&'static str, std::string::String), u64>,
    denials: BTreeMap<(&'static str, std::string::String), u64>,
}

/// Result of a generated `try_*` call.
type Call<E> = Result<Result<(), E>, Result<soroban_sdk::Error, InvokeError>>;

struct Harness {
    env: Env,
    token: AssetTokenContractClient<'static>,
    compliance: ComplianceContractClient<'static>,
    users: Vec<Address>,
    model: Model,
}

impl Harness {
    fn new() -> Self {
        let env = Env::new_with_config(EnvTestConfig {
            capture_snapshot_at_drop: false,
        });
        env.mock_all_auths();
        env.cost_estimate().budget().reset_unlimited();
        env.cost_estimate().disable_resource_limits();
        env.ledger().with_mut(|l| {
            l.sequence_number = 100;
            l.min_persistent_entry_ttl = 2 * FAR_LEDGER;
            l.min_temp_entry_ttl = 2 * FAR_LEDGER;
            l.max_entry_ttl = 4 * FAR_LEDGER;
        });
        let users: Vec<Address> = (0..USERS).map(|_| Address::generate(&env)).collect();
        let admin = &users[0];
        let compliance_id = env.register(ComplianceContract, ());
        let compliance = ComplianceContractClient::new(&env, &compliance_id);
        compliance.initialize(admin);
        compliance.add_to_allowlist(admin, admin, &String::from_str(&env, JURISDICTIONS[0]), &0);
        let token = AssetTokenContractClient::new(&env, &env.register(AssetTokenContract, ()));
        let text = String::from_str(&env, "Fuzzed");
        token.initialize(
            admin,
            &text,
            &text,
            &text,
            &INITIAL_SUPPLY,
            &0,
            &compliance_id,
            &text,
            &1,
        );

        let mut model = Model {
            ledger: 100,
            supply: INITIAL_SUPPLY,
            ..Model::default()
        };
        model.balances[0] = INITIAL_SUPPLY;
        model.add_kyc(&[(0, 0, 0)]).unwrap();
        // Everyone but the last user starts approved, funded and with an
        // allowance for the next user; the last one starts unregistered.
        for i in 1..USERS - 1 {
            let jurisdiction = i % JURISDICTIONS.len();
            let code = String::from_str(&env, JURISDICTIONS[jurisdiction]);
            compliance.add_to_allowlist(admin, &users[i], &code, &0);
            compliance.record_acquisition(admin, &users[i]);
            token.transfer(admin, &users[i], &100);
            token.approve(&users[i], &users[i + 1], &1_000, &FAR_LEDGER);
            model.add_kyc(&[(i, jurisdiction, 0)]).unwrap();
            model.acquired_at[i] = Some(model.ledger as u64);
            model.transfer(0, i, 100).unwrap();
            model.approve(i, i + 1, 1_000).unwrap();
        }
        Harness {
            env,
            token,
            compliance,
            users,
            model,
        }
    }

    fn amount(&self, amount: Amount, from: usize) -> i128 {
        match amount {
            Amount::Small(n) | Amount::Any(n) => n,
            Amount::Max => i128::MAX,
            Amount::Zero => 0,
            Amount::Whole { plus_one } => {
                self.model.balances[from].saturating_add(plus_one as i128)
            }
        }
    }

    fn entries(
        &self,
        from: usize,
        entries: &[(User, Amount)],
        len: u8,
    ) -> (Vec<(usize, i128)>, SorobanVec<(Address, i128)>) {
        let plain: Vec<_> = entries[..len as usize % (entries.len() + 1)]
            .iter()
            .map(|&(to, n)| (to.index(), self.amount(n, from)))
            .collect();
        let mut args = SorobanVec::new(&self.env);
        for &(to, n) in &plain {
            args.push_back((self.users[to].clone(), n));
        }
        (plain, args)
    }

    /// Compare a token call with the model and adopt the model's next state.
    /// `parties` are the addresses the operation must check.
    fn settle<E>(
        &mut self,
        name: &'static str,
        parties: &[usize],
        actual: Call<E>,
        mut next: Model,
        expected: Result<(), TokenError>,
        coverage: &mut Coverage,
    ) {
        let denied: Vec<Eligibility> = parties
            .iter()
            .map(|&p| self.model.eligibility(p))
            .filter(|&e| e != Eligibility::Allowed)
            .collect();
        // Stated on its own, not only through the error comparison below:
        // this is the property the issue is about.
        assert!(
            actual.is_err() || denied.is_empty(),
            "{name} succeeded although a party is {denied:?}"
        );
        let actual = outcome(actual);
        assert_eq!(
            actual,
            expected.map_err(|e| e as u32),
            "{name} disagrees with the model (expected {expected:?})"
        );
        if let Err(TokenError::SenderNotCompliant | TokenError::RecipientNotCompliant) = expected {
            *coverage
                .denials
                .entry((name, format!("{:?}", denied[0])))
                .or_default() += 1;
        }
        let label = expected.map_or_else(|e| format!("{e:?}"), |()| "ok".into());
        *coverage.outcomes.entry((name, label)).or_default() += 1;
        if expected.is_ok() {
            std::mem::swap(&mut self.model, &mut next);
        }
    }

    fn settle_kyc<E>(
        &mut self,
        actual: Call<E>,
        next: Model,
        expected: Result<(), ComplianceError>,
    ) {
        assert_eq!(
            outcome(actual),
            expected.map_err(|e| e as u32),
            "compliance call disagrees with the model (expected {expected:?})"
        );
        if expected.is_ok() {
            self.model = next;
        }
    }

    fn apply(&mut self, op: &Op, coverage: &mut Coverage) {
        let admin = self.users[0].clone();
        let mut next = self.model.clone();
        let code = |env: &Env, j: usize| String::from_str(env, JURISDICTIONS[j]);
        match op {
            Op::Approve(user, jurisdiction, expiry) => {
                let (user, jurisdiction) = (user.index(), jurisdiction.index());
                let expires_at = next.expiry(*expiry);
                let actual = self.compliance.try_add_to_allowlist(
                    &admin,
                    &self.users[user],
                    &code(&self.env, jurisdiction),
                    &expires_at,
                );
                let expected = next.add_kyc(&[(user, jurisdiction, expires_at)]);
                self.settle_kyc(actual, next, expected);
            }
            Op::ApproveBatch(entries) => {
                let plain = entries.map(|(u, j, e)| (u.index(), j.index(), next.expiry(e)));
                let mut args = SorobanVec::new(&self.env);
                for (user, jurisdiction, expires_at) in plain {
                    args.push_back(AllowlistEntry {
                        address: self.users[user].clone(),
                        jurisdiction: code(&self.env, jurisdiction),
                        expires_at,
                    });
                }
                let actual = self.compliance.try_add_to_allowlist_batch(&admin, &args);
                let expected = next.add_kyc(&plain);
                self.settle_kyc(actual, next, expected);
            }
            Op::Suspend(user) => {
                let actual = self
                    .compliance
                    .try_suspend(&admin, &self.users[user.index()]);
                let expected = next.set_suspended(user.index(), true);
                self.settle_kyc(actual, next, expected);
            }
            Op::Reinstate(user) => {
                let actual = self
                    .compliance
                    .try_reinstate(&admin, &self.users[user.index()]);
                let expected = next.set_suspended(user.index(), false);
                self.settle_kyc(actual, next, expected);
            }
            Op::Remove(user) => {
                let actual = self
                    .compliance
                    .try_remove(&admin, &self.users[user.index()]);
                let expected = next.kyc[user.index()]
                    .take()
                    .map(|_| ())
                    .ok_or(ComplianceError::RecordNotFound);
                self.settle_kyc(actual, next, expected);
            }
            Op::Prune => {
                self.compliance.prune_expired(&admin, &0);
                for kyc in next.kyc.iter_mut() {
                    if kyc.is_some_and(|k| k.expires_at != 0 && k.expires_at <= next.ledger) {
                        *kyc = None;
                    }
                }
                self.model = next;
            }
            Op::Block(jurisdiction) => {
                let j = jurisdiction.index();
                self.compliance
                    .block_jurisdiction(&admin, &code(&self.env, j));
                self.model.blocked[j] = true;
            }
            Op::Unblock(jurisdiction) => {
                let j = jurisdiction.index();
                self.compliance
                    .unblock_jurisdiction(&admin, &code(&self.env, j));
                self.model.blocked[j] = false;
            }
            Op::HoldingPeriod(user, ledgers) => {
                let ledgers = *ledgers as u64 % 64;
                self.compliance
                    .set_min_holding_period(&admin, &self.users[user.index()], &ledgers);
                self.model.min_holding[user.index()] = ledgers;
            }
            Op::RecordAcquisition(user) => {
                self.compliance
                    .record_acquisition(&admin, &self.users[user.index()]);
                let now = self.model.ledger as u64;
                self.model.acquired_at[user.index()].get_or_insert(now);
            }
            Op::AdvanceLedger(n) => {
                self.model.ledger += *n as u32 % 16;
                self.env.ledger().set_sequence_number(self.model.ledger);
            }
            Op::Pause => {
                self.token.pause(&admin);
                self.model.paused = true;
            }
            Op::Unpause => {
                self.token.unpause(&admin);
                self.model.paused = false;
            }
            Op::Allowance(from, spender, amount) => {
                let (from, spender) = (from.index(), spender.index());
                let amount = self.amount(*amount, from);
                let actual = self.token.try_approve(
                    &self.users[from],
                    &self.users[spender],
                    &amount,
                    &FAR_LEDGER,
                );
                let expected = next.approve(from, spender, amount);
                // `approve` is deliberately not compliance-gated.
                self.settle("approve", &[], actual, next, expected, coverage);
            }
            Op::Transfer(from, to, amount) => {
                let (from, to) = (from.index(), to.index());
                let amount = self.amount(*amount, from);
                let actual = self
                    .token
                    .try_transfer(&self.users[from], &self.users[to], &amount);
                let expected = next.transfer(from, to, amount);
                self.settle("transfer", &[from, to], actual, next, expected, coverage);
            }
            Op::TransferFrom(spender, from, to, amount) => {
                let (spender, from, to) = (spender.index(), from.index(), to.index());
                let amount = self.amount(*amount, from);
                let actual = self.token.try_transfer_from(
                    &self.users[spender],
                    &self.users[from],
                    &self.users[to],
                    &amount,
                );
                let expected = next.transfer_from(spender, from, to, amount);
                self.settle(
                    "transfer_from",
                    &[from, to],
                    actual,
                    next,
                    expected,
                    coverage,
                );
            }
            Op::TransferBatch(from, entries, len) => {
                let from = from.index();
                let (plain, args) = self.entries(from, entries, *len);
                let actual = self.token.try_transfer_batch(&self.users[from], &args);
                let expected = next.transfer_batch(from, &plain);
                let parties: Vec<_> = [from]
                    .into_iter()
                    .chain(plain.iter().map(|e| e.0))
                    .collect();
                self.settle("transfer_batch", &parties, actual, next, expected, coverage);
            }
            Op::Mint(to, amount) => {
                let to = to.index();
                let amount = self.amount(*amount, to);
                let actual = self.token.try_mint(&admin, &self.users[to], &amount);
                let expected = next.mint(to, amount);
                self.settle("mint", &[to], actual, next, expected, coverage);
            }
            Op::MintBatch(entries, len) => {
                let (plain, args) = self.entries(0, entries, *len);
                let actual = self.token.try_mint_batch(&admin, &args);
                let expected = next.mint_batch(&plain);
                let parties: Vec<_> = plain.iter().map(|e| e.0).collect();
                self.settle("mint_batch", &parties, actual, next, expected, coverage);
            }
            Op::Burn(from, amount) => {
                let from = from.index();
                let amount = self.amount(*amount, from);
                let actual = self.token.try_burn(&self.users[from], &amount);
                let expected = next.burn(from, amount);
                self.settle("burn", &[from], actual, next, expected, coverage);
            }
        }
        self.check_state();
    }

    /// The contracts hold exactly the state the model predicts.
    fn check_state(&self) {
        let model = &self.model;
        assert_eq!(self.token.total_supply(), model.supply, "total supply");
        assert_eq!(
            model.balances.iter().sum::<i128>(),
            model.supply,
            "supply must equal the sum of balances"
        );
        let mut all = SorobanVec::new(&self.env);
        for (i, user) in self.users.iter().enumerate() {
            assert_eq!(
                self.token.balance(user),
                model.balances[i],
                "balance of user {i}"
            );
            let expected = model.eligibility(i);
            assert_eq!(
                self.compliance.is_allowed(user),
                expected == Eligibility::Allowed,
                "is_allowed(user {i}), expected {expected:?}"
            );
            assert_eq!(
                self.compliance.eligibility_of(user),
                expected,
                "eligibility_of(user {i})"
            );
            all.push_back(user.clone());
        }
        for (i, actual) in self.token.check_eligibility(&all).iter().enumerate() {
            assert_eq!(actual, model.eligibility(i), "check_eligibility(user {i})");
        }
        for (&(from, spender), &amount) in &model.allowances {
            assert_eq!(
                self.token
                    .allowance(&self.users[from], &self.users[spender]),
                amount,
                "allowance of user {spender} over user {from}"
            );
        }
    }
}

/// Reduce a `try_*` result to the contract error code. Anything else, such as
/// a host trap, is a finding in itself.
fn outcome<E>(result: Call<E>) -> Result<(), u32> {
    match result {
        Ok(Ok(())) => Ok(()),
        Err(Ok(error)) if error.is_type(soroban_sdk::xdr::ScErrorType::Contract) => {
            Err(error.get_code())
        }
        Err(Ok(error)) => panic!("call failed with a host error: {error:?}"),
        Err(Err(error)) => panic!("call aborted without an error code: {error:?}"),
        Ok(Err(_)) => panic!("call returned a value that does not decode"),
    }
}

fn run_case(u: &mut Unstructured, trace: &mut Vec<Op>, coverage: &mut Coverage) {
    let mut harness = Harness::new();
    harness.check_state();
    for _ in 0..OPS_PER_CASE {
        let Ok(op) = Op::generate(u, harness.model.paused) else {
            break;
        };
        trace.push(op.clone());
        harness.apply(&op, coverage);
    }
}

fn main() {
    let mut args = std::env::args().skip(1).map(|a| {
        a.parse::<u64>()
            .unwrap_or_else(|_| panic!("expected a number, got {a:?}"))
    });
    let seed = args.next().unwrap_or(0x846);
    let cases = args.next().unwrap_or(DEFAULT_CASES as u64);

    let mut coverage = Coverage::default();
    let mut operations = 0u64;
    for case in 0..cases {
        // Each case has its own stream, so `seed` and `case` reproduce it.
        // xorshift64 needs a non-zero state.
        let mut state = (seed ^ case.wrapping_mul(0x9E37_79B9_7F4A_7C15)).max(1);
        let mut raw = vec![0u8; 8192];
        for byte in raw.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = (state >> 32) as u8;
        }
        let mut trace = Vec::new();
        let result = catch_unwind(AssertUnwindSafe(|| {
            run_case(&mut Unstructured::new(&raw), &mut trace, &mut coverage)
        }));
        operations += trace.len() as u64;
        if result.is_err() {
            eprintln!("invariant violated: seed {seed}, case {case}, operations:");
            for (i, op) in trace.iter().enumerate() {
                eprintln!("  {i}: {op:?}");
            }
            std::process::exit(1);
        }
    }

    println!("seed {seed}: {cases} cases, {operations} operations, no violation");
    for ((name, outcome), n) in &coverage.outcomes {
        println!("  {name:<15} {outcome:<22} {n}");
    }
    println!("compliance denials by reason:");
    for ((name, reason), n) in &coverage.denials {
        println!("  {name:<15} {reason:<22} {n}");
    }

    // A long enough run must reach every gated path in every state; otherwise
    // "no violation" would say nothing about it.
    if cases >= DEFAULT_CASES as u64 {
        for name in [
            "transfer",
            "transfer_from",
            "transfer_batch",
            "mint",
            "mint_batch",
            "burn",
        ] {
            assert!(
                coverage.outcomes.contains_key(&(name, "ok".into())),
                "{name} never succeeded"
            );
            for reason in [
                Eligibility::NotRegistered,
                Eligibility::Suspended,
                Eligibility::KycExpired,
                Eligibility::JurisdictionBlocked,
                Eligibility::HoldingPeriodActive,
            ] {
                assert!(
                    coverage
                        .denials
                        .contains_key(&(name, format!("{reason:?}"))),
                    "{name} was never denied for {reason:?}"
                );
            }
        }
    }
}
