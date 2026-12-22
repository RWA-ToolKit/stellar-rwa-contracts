#![no_std]
//! # Asset Token Contract
//!
//! A compliant token representing a tokenized real-world asset (real estate,
//! invoice, commodity, ...). Every transfer is gated by an external compliance
//! contract: both the sender and the recipient must pass `is_allowed` before any
//! balance moves. Minting is likewise gated on the recipient, so only KYC-approved
//! addresses can ever hold the asset.
//!
//! Valuation is stored in USD cents (`i128`). Amounts are integer token units in
//! the token's own `decimals` base. A zero-decimal token therefore cannot
//! represent fractional token units; downstream proportional calculations can
//! floor small claims to zero.
//!
//! ## Admin is independent of the compliance admin (issue #3)
//!
//! The `admin` stored in [`AssetMetadata`] (mint/pause/valuation/etc.) and the
//! admin of the linked `compliance_contract` are tracked in entirely separate
//! storage and are never compared to each other. Only `compliance_contract`'s
//! `is_allowed` result is consulted here; its admin's identity is opaque to
//! this contract. A real issuer can therefore have compliance administered by
//! a dedicated compliance officer while a different address runs the asset
//! token. `scripts/deploy.sh` uses one address for both only as a convenience
//! default for its sample single-operator deployment.

#[cfg(test)]
extern crate std;

use rwa_common::Eligibility;
use soroban_sdk::{
    contract, contractclient, contracterror, contractimpl, contracttype, symbol_short, Address,
    Env, String, Vec,
};

mod internal;
use internal::{check_str, panic_err};

#[cfg(test)]
mod test_rdj_allowance;

#[cfg(test)]
mod test_guardian_scope;

/// Cross-contract client for the compliance contract. Only the method the asset
/// token needs is declared here, decoupling the two contracts at build time.
#[contractclient(name = "ComplianceClient")]
pub trait ComplianceInterface {
    fn is_allowed(env: Env, address: Address) -> bool;
    fn eligibility_of(env: Env, address: Address) -> Eligibility;
    fn get_allowlist(env: Env) -> Vec<Address>;
    fn get_jurisdiction(env: Env, address: Address) -> Option<String>;
    fn get_jurisdiction_cap(env: Env, jurisdiction: String) -> Option<u32>;
}

/// On-chain metadata describing the tokenized asset.
///
/// Amounts (`total_supply`, `valuation`) follow the fixed-point scaling
/// convention described in `docs/token-scaling.md` (see its "Convention"
/// section).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetMetadata {
    pub name: String,
    pub symbol: String,
    /// e.g. "real_estate", "invoice", "commodity".
    pub asset_type: String,
    pub total_supply: i128,
    pub decimals: u32,
    pub admin: Address,
    pub compliance_contract: Address,
    pub asset_description: String,
    /// Asset value in USD cents.
    pub valuation: i128,
    pub paused: bool,
    /// Optional emergency-pause delegate (issue #1). May call `pause` but
    /// not `unpause`, `mint`, `mint_batch`, or any other admin action.
    /// Absent (`None`) by default.
    pub guardian: Option<Address>,
    /// Address nominated by the current admin via `propose_admin`, pending
    /// acceptance via `accept_admin` (issue #4). Absent when there is no
    /// proposal in flight.
    pub pending_admin: Option<Address>,
    /// Ledger sequence at which `pending_admin` was proposed (issue #671).
    /// `accept_admin` rejects the proposal once more than
    /// [`ADMIN_PROPOSAL_TTL_LEDGERS`] ledgers have elapsed since this value,
    /// bounding the window in which a compromised successor key could be used.
    /// `None` when there is no proposal in flight.
    pub pending_admin_proposed_at: Option<u32>,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Metadata,
    Balance(Address),
    /// Amount of a holder's balance that cannot be transferred or burned
    /// (issue #738). Kept separate from the balance itself and from compliance
    /// status so a partial freeze does not affect KYC approval.
    FrozenBalance(Address),
    Allowance(Address, Address),
    /// Minimum ledger gap between successive `update_valuation` calls
    /// (issue #921). Absent means no cooldown.
    ValuationCooldown,
    /// Ledger sequence of the last successful valuation change (issue #921).
    LastValuationLedger,
}

/// SEP-41 allowance record: amount plus the ledger sequence it expires at.
#[contracttype]
#[derive(Clone)]
pub struct AllowanceValue {
    pub amount: i128,
    pub expiration_ledger: u32,
}

#[contracterror]
#[derive(Clone, Debug, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    AlreadyInitialized = 1,
    NotInitialized = 2,
    Unauthorized = 3,
    InsufficientBalance = 4,
    InvalidAmount = 5,
    Paused = 6,
    /// The sender fails the compliance gate. Call `check_eligibility` for the
    /// reason (issue #849).
    SenderNotCompliant = 7,
    /// The recipient fails the compliance gate. Call `check_eligibility` for
    /// the reason (issue #849).
    RecipientNotCompliant = 8,
    Overflow = 9,
    InvalidInput = 10,
    InvalidCompliance = 11,
    /// `accept_admin` or `cancel_admin_proposal` called with no pending
    /// admin proposal on file (issue #4).
    NoPendingAdmin = 12,
    InsufficientAllowance = 13,
    ValuationChangeTooLarge = 14,
    /// A transfer or mint would push the recipient jurisdiction above its
    /// configured holding cap (issue #737).
    JurisdictionCapExceeded = 15,
    /// `accept_admin` was called after the pending admin proposal expired
    /// (issue #671). The current admin must re-propose.
    AdminProposalExpired = 16,
    /// `update_valuation` was called before the configured minimum ledger
    /// gap since the previous valuation change had elapsed (issue #921).
    /// Wait, or use `override_valuation` for an urgent correction.
    ValuationCooldownActive = 17,
}

#[cfg(test)]
mod test_freezyyy_approve_batch;

/// Maximum byte lengths for string metadata fields (issue #46).
const MAX_NAME_LEN: u32 = 64;
const MAX_SYMBOL_LEN: u32 = 16;
const MAX_ASSET_TYPE_LEN: u32 = 32;
const MAX_DESC_LEN: u32 = 256;

#[cfg(test)]
mod test_valreb_transfer_from_allowance;

const DAY_IN_LEDGERS: u32 = 17_280;
const INSTANCE_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
const INSTANCE_LIFETIME_THRESHOLD: u32 = INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;

/// `update_valuation` rejects any single change larger than this fraction of
/// the previous valuation, expressed in basis points (5_000 = 50%). This
/// guards against a mistyped USD-cent value propagating to the registry's
/// total value locked. Chosen as a generous-but-bounded ceiling: legitimate
/// re-appraisals rarely move a real-world asset's value by more than half in
/// one update, while a fat-fingered extra digit (a 10x+ change) is reliably
/// caught. A valuation of `0` is exempt since there is no prior magnitude to
/// compare against.
const MAX_VALUATION_CHANGE_BPS: i128 = 5_000;
const BPS_DENOMINATOR: i128 = 10_000;

/// Upper bound for the valuation cooldown (issue #921): 30 days of ledgers.
/// A longer gap would mostly lock the admin out of routine re-appraisals and
/// push every change through `override_valuation`, defeating the point.
pub const MAX_VALUATION_COOLDOWN_LEDGERS: u32 = 30 * DAY_IN_LEDGERS;

/// Number of ledgers a pending admin proposal stays acceptable (issue #671).
/// After this many ledgers have elapsed since `propose_admin`, `accept_admin`
/// rejects the proposal with [`Error::AdminProposalExpired`] and the current
/// admin must re-propose. This bounds the window in which a successor key that
/// is compromised after nomination can still be used to seize the role.
/// Kept identical across the asset-token, compliance, dividend and registry
/// contracts; see `docs/admin-handover.md`.
pub const ADMIN_PROPOSAL_TTL_LEDGERS: u32 = 7 * DAY_IN_LEDGERS;
#[cfg(test)]
mod test_jhaydeeee_transfer_batch;

/// Contract ABI/behavior version. Bump on any change to storage layout or
/// externally observable behavior so clients and the indexer can detect it.
pub const VERSION: u32 = 2;

#[contract]
pub struct AssetTokenContract;

#[contractimpl]
impl AssetTokenContract {
    /// Returns the contract's ABI/behavior version number.
    ///
    /// Callers and indexers can use this to detect schema or behavior changes
    /// without probing individual storage entries.
    ///
    /// # Parameters
    /// - `_env`: Soroban environment (unused).
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn version(_env: Env) -> u32 {
        VERSION
    }

    /// Initialize the token, store metadata, and mint the full `total_supply`
    /// to the admin. Callable exactly once.
    ///
    /// The admin must already be compliance-approved on `compliance_contract`
    /// to hold the initial supply; [`Error::RecipientNotCompliant`] is raised
    /// otherwise.
    ///
    /// # Parameters
    /// - `admin`: Initial admin address (mint / pause / valuation / etc.).
    ///   Must authorize the call and be compliance-approved.
    /// - `name`: Human-readable token name (1–64 bytes).
    /// - `symbol`: Ticker symbol (1–16 bytes).
    /// - `asset_type`: Asset class, e.g. `"real_estate"` (1–32 bytes).
    /// - `total_supply`: Total tokens to mint.  Must be ≥ 0.
    /// - `decimals`: Decimal precision of token amounts.
    /// - `compliance_contract`: Address of the compliance contract that gates
    ///   transfers and mints.
    /// - `asset_description`: Free-text description of the asset (1–256 bytes).
    /// - `valuation`: Initial USD-cent valuation of the asset.  Must be ≥ 0.
    ///
    /// # Authority
    /// `admin` must sign the transaction (`admin.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::AlreadyInitialized`] — contract was already initialized.
    /// - [`Error::InvalidAmount`] — `total_supply` or `valuation` is negative.
    /// - [`Error::InvalidInput`] — any string field is empty or exceeds its
    ///   maximum length.
    /// - [`Error::RecipientNotCompliant`] — `admin` is not approved on the
    ///   compliance contract.
    ///
    /// # Events
    /// Emits topic `("genesis", admin)` with data `total_supply` (one-time
    /// initialization marker).  Also emits topic `("mint", admin)` with data
    /// `total_supply` so indexers that sum `mint` events see the initial
    /// allocation (issue #176).
    #[allow(clippy::too_many_arguments)]
    pub fn initialize(
        env: Env,
        admin: Address,
        name: String,
        symbol: String,
        asset_type: String,
        total_supply: i128,
        decimals: u32,
        compliance_contract: Address,
        asset_description: String,
        valuation: i128,
    ) {
        if env.storage().instance().has(&DataKey::Metadata) {
            panic_err(&env, Error::AlreadyInitialized);
        }
        admin.require_auth();
        if total_supply < 0 || valuation < 0 {
            panic_err(&env, Error::InvalidAmount);
        }
        // Validate string metadata: non-empty and within max lengths (issue #46).
        check_str(&env, &name, 1, MAX_NAME_LEN);
        check_str(&env, &symbol, 1, MAX_SYMBOL_LEN);
        check_str(&env, &asset_type, 1, MAX_ASSET_TYPE_LEN);
        check_str(&env, &asset_description, 1, MAX_DESC_LEN);
        // The admin must be allowed to hold the initial supply.
        if !Self::compliant(&env, &compliance_contract, &admin) {
            panic_err(&env, Error::RecipientNotCompliant);
        }
        let metadata = AssetMetadata {
            name,
            symbol,
            asset_type,
            total_supply,
            decimals,
            admin: admin.clone(),
            compliance_contract,
            asset_description,
            valuation,
            paused: false,
            guardian: None,
            pending_admin: None,
            pending_admin_proposed_at: None,
        };
        env.storage().instance().set(&DataKey::Metadata, &metadata);
        Self::set_balance(&env, &admin, total_supply);
        Self::bump(&env);
        // Emit `genesis` for the one-time initialization event, and also `mint`
        // (matching `mint`/`mint_batch`) so indexers that sum `mint` topics to
        // track supply see the initial allocation instead of under-reporting it
        // (issue #176). Each topic carries a single `total_supply` value, not a
        // duplicated tuple (issue #175).
        env.events()
            .publish((symbol_short!("genesis"), admin.clone()), total_supply);
        env.events()
            .publish((symbol_short!("mint"), admin.clone()), total_supply);
    }

    /// Transfer `amount` tokens from `from` to `to`.
    ///
    /// Both parties must be compliance-approved and the token must not be
    /// paused.  `amount` must be strictly positive.
    ///
    /// ## Deliberate policy: zero-amount transfers
    /// A `transfer` of `0` is rejected with [`Error::InvalidAmount`] via
    /// [`Self::check_amount`], rather than silently succeeding as a no-op.
    /// A zero-amount call that emits a `transfer` event with no balance
    /// change is misleading to indexers/observers and still costs the
    /// caller fees for nothing; requiring a strictly positive amount makes
    /// that intent explicit and forces callers to skip the call entirely
    /// instead of relying on the contract to swallow it.
    ///
    /// ## Deliberate policy: self-transfers (`from == to`)
    /// A transfer where `from == to` is **allowed** (it is not rejected)
    /// but is short-circuited into a pure no-op: balances are not touched,
    /// but a `transfer` event is still emitted with
    /// `new_from_bal == new_to_bal == from_bal` so downstream indexers see a
    /// consistent event shape.  Rejecting self-transfers outright would be an
    /// additional special case for callers to defend against; treating it as
    /// an explicit no-op is simpler and cannot corrupt balances.
    ///
    /// # Parameters
    /// - `from`: Sender address.  Must authorize the call, be
    ///   compliance-approved, and have a sufficient balance.
    /// - `to`: Recipient address.  Must be compliance-approved.
    /// - `amount`: Number of tokens to transfer.  Must be > 0.
    ///
    /// # Authority
    /// `from` must sign the transaction (`from.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::InvalidAmount`] — `amount` ≤ 0.
    /// - [`Error::Paused`] — token is paused.
    /// - [`Error::SenderNotCompliant`] — `from` is not compliance-approved.
    /// - [`Error::RecipientNotCompliant`] — `to` is not compliance-approved.
    /// - [`Error::InsufficientBalance`] — `from` balance < `amount`.
    /// - [`Error::Overflow`] — recipient balance would overflow `i128`.
    ///
    /// # Events
    /// Emits topic `("transfer", from, to)` with data
    /// `(amount, new_from_bal, new_to_bal)`.
    pub fn transfer(env: Env, from: Address, to: Address, amount: i128) {
        from.require_auth();
        Self::check_amount(&env, amount);
        let meta = Self::metadata(&env);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &from) {
            panic_err(&env, Error::SenderNotCompliant);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &to) {
            panic_err(&env, Error::RecipientNotCompliant);
        }
        let from_bal = Self::balance(env.clone(), from.clone());
        let frozen: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::FrozenBalance(from.clone()))
            .unwrap_or(0);
        if from_bal - frozen < amount {
            panic_err(&env, Error::InsufficientBalance);
        }
        // A jurisdiction cap only constrains an *increase* in a jurisdiction's
        // aggregate holdings. Intra-jurisdiction transfers (and self-transfers)
        // leave that aggregate unchanged, so they are exempt.
        if from != to {
            let compliance_client = ComplianceClient::new(&env, &meta.compliance_contract);
            if compliance_client.get_jurisdiction(&from) != compliance_client.get_jurisdiction(&to) {
                Self::enforce_jurisdiction_cap(
                    &env,
                    &meta.compliance_contract,
                    &to,
                    amount,
                    meta.total_supply,
                );
            }
        }
        // A self-transfer is a no-op: reading `to_bal` and writing it back after
        // the `from` write would otherwise overwrite the debit and inflate the
        // balance. Skip the balance moves entirely once funds/compliance checks
        // have passed.
        if from == to {
            Self::bump(&env);
            // Keep the payload shape identical to the normal path
            // (amount, new_from_bal, new_to_bal) so indexers can decode both
            // uniformly; a self-transfer leaves the balance unchanged.
            env.events().publish(
                (symbol_short!("transfer"), from, to),
                (amount, from_bal, from_bal),
            );
            return;
        }
        let to_bal = Self::balance(env.clone(), to.clone());
        let new_from_bal = from_bal - amount;
        Self::set_balance(&env, &from, new_from_bal);
        let new_to_bal = to_bal
            .checked_add(amount)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        Self::set_balance(&env, &to, new_to_bal);
        Self::bump(&env);
        // Include post-balances so indexers don't need to re-read state (issue #41).
        env.events().publish(
            (symbol_short!("transfer"), from, to),
            (amount, new_from_bal, new_to_bal),
        );
    }

    /// Batch transfer to multiple compliance-approved recipients in a single
    /// call. Each `(recipient, amount)` pair is checked individually; if any
    /// entry fails, the entire call reverts and no balances move.
    ///
    /// # Example (illustrative — see `tests/` for a runnable version)
    ///
    /// ```text
    /// // Transfer 100 units to alice and 50 units to bob in one atomic call.
    /// // Tuple ordering: (recipient: Address, amount: i128)
    /// let transfers = vec![&env, (alice.clone(), 100_i128), (bob.clone(), 50_i128)];
    /// client.transfer_batch(&from, &transfers);
    /// ```
    ///
    /// ## Atomicity: all-or-nothing, including a failing middle entry
    /// Entries are processed in order, but a failure at any position (first,
    /// middle or last) reverts the whole invocation. Earlier entries that
    /// already succeeded are not kept, and no `transfer` event from the batch
    /// is observable. Callers never receive a partially applied batch and
    /// cannot skip a failing recipient; to exclude one, remove it and resubmit.
    ///
    /// This is the batch counterpart to [`Self::transfer`] and follows the same
    /// established pattern as `mint_batch`. Apart from the all-or-nothing
    /// guarantee above, semantics match calling `transfer` once per entry, with
    /// the following deliberate policies:
    ///
    /// ## Deliberate policy: the sender is gated once, not per entry
    /// The sender is the same `from` for every entry, so `require_auth`,
    /// the pause check and the sender-side compliance check
    /// ([`Error::SenderNotCompliant`]) each run exactly once, before the loop.
    /// Repeating them per entry would cost a cross-contract call each time and
    /// cannot change the outcome, since none of the three depends on the
    /// batch's contents.
    ///
    /// ## Deliberate policy: atomicity comes from revert, not rollback logic
    /// There is no compensation or undo path. Any failing entry calls
    /// `panic_err`, which aborts the invocation and discards every balance
    /// write made by earlier entries. This is the same guarantee
    /// `mint_batch` relies on, and it is why a partial batch can never be
    /// observed by an observer.
    ///
    /// ## Deliberate policy: balances are re-read per entry
    /// The sender's balance is read fresh at the start of each iteration, so
    /// entries that spend the same balance accumulate correctly rather than
    /// each being validated against the pre-batch balance. This also makes
    /// repeated recipients, and a recipient that is also the sender, behave
    /// exactly as a sequence of `transfer` calls would. As in `transfer`, a
    /// self-transfer (`from == to`) is short-circuited into a no-op that emits
    /// the event but does not move balances, so a later entry debiting `from`
    /// is not clobbered.
    ///
    /// ## Cost model
    /// `Self::compliant` is a cross-contract call into `compliance_contract`
    /// and runs once per entry, so both resource cost and the number of
    /// cross-contract calls scale linearly with `transfers.len()`. Callers
    /// submitting large recipient lists should budget resource limits
    /// accordingly and split very large batches across multiple calls.
    ///
    /// Like `mint_batch`, there is no cap on the number of entries; the caller
    /// pays for the resources it consumes.
    ///
    /// ## Overflow handling
    /// The per-recipient amounts are summed with explicit checked arithmetic
    /// (`checked_add`) before any balance is debited. If the running total
    /// would exceed `i128::MAX`, the call reverts with [`Error::Overflow`].
    /// This does not rely on Cargo's `overflow-checks` flag, so the behavior is
    /// deterministic across all build profiles (debug, release, release-with-logs).
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Paused`] — token is paused.
    /// - [`Error::SenderNotCompliant`] — `from` is not compliance-approved.
    /// - [`Error::InvalidAmount`] — any amount in the batch is ≤ 0.
    /// - [`Error::RecipientNotCompliant`] — any recipient is not
    ///   compliance-approved.
    /// - [`Error::InsufficientBalance`] — `from` balance is insufficient for
    ///   the summed amount.
    /// - [`Error::Overflow`] — the summed amount overflows `i128`, or a
    ///   recipient balance would overflow `i128`.
    pub fn transfer_batch(env: Env, from: Address, transfers: Vec<(Address, i128)>) {
        from.require_auth();
        let meta = Self::metadata(&env);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &from) {
            panic_err(&env, Error::SenderNotCompliant);
        }
        // Sum the batch amounts with explicit checked arithmetic so an
        // overflowing total fails deterministically with `Error::Overflow`
        // regardless of the build profile's `overflow-checks` setting.
        let mut total_amount: i128 = 0;
        for (_, amount) in transfers.iter() {
            Self::check_amount(&env, amount);
            total_amount = total_amount
                .checked_add(amount)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        }
        let from_jurisdiction = ComplianceClient::new(&env, &meta.compliance_contract)
            .get_jurisdiction(&from);
        for (to, amount) in transfers.iter() {
            Self::check_amount(&env, amount);
            if !Self::compliant(&env, &meta.compliance_contract, &to) {
                panic_err(&env, Error::RecipientNotCompliant);
            }
            let compliance_client = ComplianceClient::new(&env, &meta.compliance_contract);
            if from_jurisdiction != compliance_client.get_jurisdiction(&to) {
                Self::enforce_jurisdiction_cap(
                    &env,
                    &meta.compliance_contract,
                    &to,
                    amount,
                    meta.total_supply,
                );
            }
            let from_bal = Self::balance(env.clone(), from.clone());
            let frozen: i128 = env
                .storage()
                .persistent()
                .get(&DataKey::FrozenBalance(from.clone()))
                .unwrap_or(0);
            if from_bal - frozen < amount {
                panic_err(&env, Error::InsufficientBalance);
            }
            // A self-transfer is a no-op for the same reason as in `transfer`:
            // debiting and then crediting the same key would otherwise overwrite
            // the debit and inflate the balance. Emit the same event shape so
            // indexers decode both paths uniformly.
            if from == to {
                env.events().publish(
                    (symbol_short!("transfer"), from.clone(), to),
                    (amount, from_bal, from_bal),
                );
                continue;
            }
            let to_bal = Self::balance(env.clone(), to.clone());
            let new_from_bal = from_bal - amount;
            Self::set_balance(&env, &from, new_from_bal);
            let new_to_bal = to_bal
                .checked_add(amount)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
            Self::set_balance(&env, &to, new_to_bal);
            env.events().publish(
                (symbol_short!("transfer"), from.clone(), to),
                (amount, new_from_bal, new_to_bal),
            );
        }
        Self::bump(&env);
    }

    /// Mint new tokens to a compliance-approved recipient. Admin only.
    ///
    /// ## Deliberate policy: mint gates the recipient
    /// Unlike `transfer`, `mint` has no "sender" to gate — but the recipient
    /// (`to`) is checked against the compliance contract exactly like the
    /// `to` side of a `transfer`, and reverts with
    /// [`Error::RecipientNotCompliant`] if it fails.  This is deliberate:
    /// minting is the only way new supply enters circulation, so if it were
    /// not gated an admin could hand tokens to an unverified address that no
    /// `transfer` could ever reach.  [`Self::mint_batch`] applies the same
    /// per-recipient check to every entry in the batch.  See
    /// `docs/asset-token.md` for the documented decision.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `to`: Recipient address.  Must be compliance-approved.
    /// - `amount`: Number of tokens to mint.  Must be > 0.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidAmount`] — `amount` ≤ 0.
    /// - [`Error::Paused`] — token is paused.
    /// - [`Error::RecipientNotCompliant`] — `to` is not compliance-approved.
    /// - [`Error::Overflow`] — total supply or recipient balance would overflow
    ///   `i128`.
    ///
    /// # Events
    /// Emits topic `("mint", to)` with data `amount`.
    pub fn mint(env: Env, admin: Address, to: Address, amount: i128) {
        let mut meta = Self::require_admin(&env, &admin);
        Self::check_amount(&env, amount);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &to) {
            panic_err(&env, Error::RecipientNotCompliant);
        }
        let new_supply = meta
            .total_supply
            .checked_add(amount)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        Self::enforce_jurisdiction_cap(
            &env,
            &meta.compliance_contract,
            &to,
            amount,
            new_supply,
        );
        let to_bal = Self::balance(env.clone(), to.clone());
        let new_to_bal = to_bal
            .checked_add(amount)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        Self::set_balance(&env, &to, new_to_bal);
        meta.total_supply = new_supply;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events().publish((symbol_short!("mint"), to), amount);
    }

    /// Batch-mint to multiple compliance-approved recipients in a single call.
    /// Admin only.
    ///
    /// Each `(recipient, amount)` pair is checked individually against the
    /// compliance contract; if any recipient fails compliance the entire call
    /// reverts.
    ///
    /// Cost model: [`Self::compliant`] (a cross-contract call into
    /// `compliance_contract`) is invoked once per entry in `recipients`, so
    /// both resource cost and cross-contract call count scale linearly with
    /// `recipients.len()`.  Split very large batches across multiple
    /// `mint_batch` calls if needed.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `recipients`: Vec of `(to, amount)` pairs.  Each amount must be > 0
    ///   and each recipient must be compliance-approved.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidAmount`] — any amount in the batch is ≤ 0.
    /// - [`Error::Paused`] — token is paused.
    /// - [`Error::RecipientNotCompliant`] — any recipient is not
    ///   compliance-approved.
    /// - [`Error::Overflow`] — total supply or any recipient balance would
    ///   overflow `i128`.
    ///
    /// # Events
    /// Emits one topic `("mint", to)` with data `amount` per entry in the
    /// batch.
    pub fn mint_batch(env: Env, admin: Address, recipients: Vec<(Address, i128)>) {
        let mut meta = Self::require_admin(&env, &admin);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        let mut new_supply = meta.total_supply;
        for (to, amount) in recipients.iter() {
            Self::check_amount(&env, amount);
            if !Self::compliant(&env, &meta.compliance_contract, &to) {
                panic_err(&env, Error::RecipientNotCompliant);
            }
            new_supply = new_supply
                .checked_add(amount)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
            Self::enforce_jurisdiction_cap(
                &env,
                &meta.compliance_contract,
                &to,
                amount,
                new_supply,
            );
            let to_bal = Self::balance(env.clone(), to.clone());
            let new_to_bal = to_bal
                .checked_add(amount)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
            Self::set_balance(&env, &to, new_to_bal);
            env.events().publish((symbol_short!("mint"), to), amount);
        }
        meta.total_supply = new_supply;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
    }

    /// Burn `amount` of the caller's own tokens, reducing total supply.
    ///
    /// ## Deliberate policy: a suspended holder may not burn
    /// `burn` checks the caller against the compliance contract exactly like
    /// the `from` side of a `transfer`, and reverts with
    /// [`Error::SenderNotCompliant`] if the caller is not currently approved
    /// (whether suspended or removed outright).  Burning still moves balance
    /// and total-supply state, so it is treated as a balance-changing
    /// operation subject to the same compliance gate.  A holder who needs to
    /// exit while suspended must first be reinstated.  See
    /// `docs/asset-token.md` for the documented decision.
    ///
    /// # Parameters
    /// - `from`: Address burning tokens.  Must authorize the call,
    ///   be compliance-approved, and have a sufficient balance.
    /// - `amount`: Number of tokens to burn.  Must be > 0.
    ///
    /// # Authority
    /// `from` must sign the transaction (`from.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::InvalidAmount`] — `amount` ≤ 0.
    /// - [`Error::Paused`] — token is paused.
    /// - [`Error::SenderNotCompliant`] — `from` is not compliance-approved.
    /// - [`Error::InsufficientBalance`] — `from` balance < `amount`.
    /// - [`Error::Overflow`] — total supply underflows (should not occur in
    ///   practice).
    ///
    /// # Events
    /// Emits topic `("burn", from)` with data `amount`.
    pub fn burn(env: Env, from: Address, amount: i128) {
        from.require_auth();
        Self::check_amount(&env, amount);
        let mut meta = Self::metadata(&env);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &from) {
            panic_err(&env, Error::SenderNotCompliant);
        }
        let from_bal = Self::balance(env.clone(), from.clone());
        let frozen: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::FrozenBalance(from.clone()))
            .unwrap_or(0);
        if from_bal - frozen < amount {
            panic_err(&env, Error::InsufficientBalance);
        }
        Self::set_balance(&env, &from, from_bal - amount);
        meta.total_supply = meta
            .total_supply
            .checked_sub(amount)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events().publish((symbol_short!("burn"), from), amount);
    }

    /// Authorize `spender` to move up to `amount` of `from`'s tokens until
    /// `expiration_ledger` (inclusive). Passing `amount == 0` clears the
    /// allowance regardless of `expiration_ledger`. (SEP-41)
    ///
    /// Each call replaces any existing allowance for the same `(from, spender)`
    /// pair; it does not add to it. The new `amount` and `expiration_ledger`
    /// fully overwrite the previous values.
    ///
    /// Paused tokens reject `approve` the same as `transfer`, since an
    /// approval is only meaningful if a matching `transfer_from` could later
    /// succeed (documented in docs/asset-token.md).
    pub fn approve(
        env: Env,
        from: Address,
        spender: Address,
        amount: i128,
        expiration_ledger: u32,
    ) {
        from.require_auth();
        if amount < 0 {
            panic_err(&env, Error::InvalidAmount);
        }
        let meta = Self::metadata(&env);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        if amount > 0 && expiration_ledger < env.ledger().sequence() {
            panic_err(&env, Error::InvalidInput);
        }
        let key = DataKey::Allowance(from.clone(), spender.clone());
        env.storage().temporary().set(
            &key,
            &AllowanceValue {
                amount,
                expiration_ledger,
            },
        );
        if amount > 0 {
            let live_for = expiration_ledger.saturating_sub(env.ledger().sequence());
            env.storage()
                .temporary()
                .extend_ttl(&key, live_for, live_for);
        }
        env.events().publish(
            (symbol_short!("approve"), from, spender),
            (amount, expiration_ledger),
        );
    }

    /// Returns the remaining amount `spender` may transfer from `from`. (SEP-41)
    ///
    /// Returns `0` once `expiration_ledger` has passed, matching the spec's
    /// "expired allowances read as zero" semantics rather than returning a
    /// stale value.
    ///
    /// # Parameters
    /// - `from`: Token owner.
    /// - `spender`: Authorized spender.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn allowance(env: Env, from: Address, spender: Address) -> i128 {
        let key = DataKey::Allowance(from, spender);
        match env.storage().temporary().get::<_, AllowanceValue>(&key) {
            Some(v) if v.expiration_ledger >= env.ledger().sequence() => v.amount,
            _ => 0,
        }
    }

    /// Move `amount` from `from` to `to` using a prior [`Self::approve`].
    /// Subject to the same pause and compliance gates as [`Self::transfer`].
    /// (SEP-41)
    ///
    /// Both `from` (the approval owner) and `to` are checked against the
    /// compliance contract before the allowance or any balance is touched, so
    /// an approval can never be used to route funds to an unapproved recipient.
    /// The `spender` itself only moves funds it was allowed and is not checked.
    ///
    /// # Parameters
    /// - `spender`: Address exercising the allowance.  Must authorize the call.
    /// - `from`: Token owner.  Must be compliance-approved.
    /// - `to`: Recipient.  Must be compliance-approved.
    /// - `amount`: Number of tokens to move.  Must be > 0.
    ///
    /// # Authority
    /// `spender` must sign the transaction (`spender.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::InvalidAmount`] — `amount` ≤ 0.
    /// - [`Error::Paused`] — token is paused.
    /// - [`Error::SenderNotCompliant`] — `from` is not compliance-approved.
    /// - [`Error::RecipientNotCompliant`] — `to` is not compliance-approved.
    /// - [`Error::InsufficientAllowance`] — allowance expired or insufficient.
    /// - [`Error::InsufficientBalance`] — `from` balance < `amount`.
    /// - [`Error::Overflow`] — recipient balance would overflow `i128`.
    ///
    /// # Events
    /// Emits topic `("transfer", from, to)` with data
    /// `(amount, new_from_bal, new_to_bal)`.
    pub fn transfer_from(env: Env, spender: Address, from: Address, to: Address, amount: i128) {
        spender.require_auth();
        Self::check_amount(&env, amount);
        let meta = Self::metadata(&env);
        if meta.paused {
            panic_err(&env, Error::Paused);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &from) {
            panic_err(&env, Error::SenderNotCompliant);
        }
        if !Self::compliant(&env, &meta.compliance_contract, &to) {
            panic_err(&env, Error::RecipientNotCompliant);
        }
        let compliance_client = ComplianceClient::new(&env, &meta.compliance_contract);
        if compliance_client.get_jurisdiction(&from) != compliance_client.get_jurisdiction(&to) {
            Self::enforce_jurisdiction_cap(
                &env,
                &meta.compliance_contract,
                &to,
                amount,
                meta.total_supply,
            );
        }
        let key = DataKey::Allowance(from.clone(), spender.clone());
        let current = env
            .storage()
            .temporary()
            .get::<_, AllowanceValue>(&key)
            .unwrap_or(AllowanceValue {
                amount: 0,
                expiration_ledger: 0,
            });
        if current.expiration_ledger < env.ledger().sequence() || current.amount < amount {
            panic_err(&env, Error::InsufficientAllowance);
        }
        let from_bal = Self::balance(env.clone(), from.clone());
        let frozen: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::FrozenBalance(from.clone()))
            .unwrap_or(0);
        if from_bal - frozen < amount {
            panic_err(&env, Error::InsufficientBalance);
        }
        let new_from_bal = from_bal - amount;
        Self::set_balance(&env, &from, new_from_bal);
        let to_bal = Self::balance(env.clone(), to.clone());
        let new_to_bal = to_bal
            .checked_add(amount)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        Self::set_balance(&env, &to, new_to_bal);
        env.storage().temporary().set(
            &key,
            &AllowanceValue {
                amount: current.amount - amount,
                expiration_ledger: current.expiration_ledger,
            },
        );
        Self::bump(&env);
        env.events().publish(
            (symbol_short!("transfer"), from, to),
            (amount, new_from_bal, new_to_bal),
        );
    }

    /// Returns the current token balance of `id`.
    ///
    /// Returns `0` for addresses that have never held tokens.
    ///
    /// # Parameters
    /// - `id`: Address to query.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn balance(env: Env, id: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::Balance(id))
            .unwrap_or(0)
    }

    /// Why each address passes or fails the compliance gate (issue #849).
    ///
    /// A rejected call fails with [`Error::SenderNotCompliant`] or
    /// [`Error::RecipientNotCompliant`], and Soroban discards every event of a
    /// failed call, so the reason cannot be published from the failing
    /// transaction. Simulate this read-only view before submitting, or after a
    /// rejection, to get it.
    ///
    /// Pass the parties the operation checks: `[from, to]` for `transfer` and
    /// `transfer_from` (the spender is not checked), `[from, to_1, to_2, ..]`
    /// for `transfer_batch`, the recipients for `mint`/`mint_batch`, and
    /// `[from]` for `burn`. The result has one entry per address, in the same
    /// order.
    ///
    /// It covers the compliance gate only. A transfer between `Allowed`
    /// parties can still fail on pause, balance, allowance or jurisdiction
    /// cap, and eligibility can change before a later transaction executes.
    ///
    /// If the configured compliance contract predates `eligibility_of`, this
    /// falls back to `is_allowed` and reports a denial as
    /// [`Eligibility::NotApproved`].
    ///
    /// Makes one cross-contract call per address, so keep to the batch sizes
    /// recommended in `docs/asset-token.md`.
    ///
    /// # Parameters
    /// - `addresses`: Addresses to query.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    ///
    /// # Events
    /// None of its own; the `is_allowed` fallback may emit compliance events.
    pub fn check_eligibility(env: Env, addresses: Vec<Address>) -> Vec<Eligibility> {
        let meta = Self::metadata(&env);
        let gate = ComplianceClient::new(&env, &meta.compliance_contract);
        let mut out = Vec::new(&env);
        for address in addresses.iter() {
            out.push_back(match gate.try_eligibility_of(&address) {
                Ok(Ok(eligibility)) => eligibility,
                _ if gate.is_allowed(&address) => Eligibility::Allowed,
                _ => Eligibility::NotApproved,
            });
        }
        out
    }

    /// Returns the current total token supply.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    ///
    /// # Events
    /// None.
    pub fn total_supply(env: Env) -> i128 {
        Self::metadata(&env).total_supply
    }

    /// Pause every balance-changing operation.
    ///
    /// Callable by the admin or by the optional guardian (issue #1) if one
    /// has been set via [`Self::set_guardian`].  The guardian cannot unpause,
    /// mint, or perform any other admin action.
    ///
    /// While paused, `transfer`, `transfer_from`, `mint`, `mint_batch`,
    /// `burn`, and `approve` all revert with [`Error::Paused`].  Read-only
    /// calls (`balance`, `allowance`, `get_metadata`, `total_supply`) keep
    /// working.  This is intentionally total: a pause is meant to freeze
    /// token state during an incident, not just block trading while admin
    /// actions continue.
    ///
    /// # Parameters
    /// - `caller`: Admin or guardian address.  Must authorize the call.
    ///
    /// # Authority
    /// `caller` must be the stored admin or the configured guardian, and must
    /// sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `caller` is neither the admin nor the
    ///   guardian.
    ///
    /// # Events
    /// Emits topic `("pause", role)` with data `caller`, where `role` is the
    /// symbol `admin` or `guardian` (issue #844). If one address holds both
    /// roles, `admin` is reported, since it acts with the wider authority.
    pub fn pause(env: Env, caller: Address) {
        caller.require_auth();
        // Re-read the stored metadata on every call so the authorization check
        // always reflects the *current* admin/guardian. In particular, if the
        // admin has cleared the guardian via `set_guardian(admin, None)` while
        // a pause transaction was in flight, the stale guardian is rejected
        // here rather than being honoured from a cached value.
        let mut meta = Self::metadata(&env);
        let role = if meta.admin == caller {
            symbol_short!("admin")
        } else if meta.guardian.as_ref() == Some(&caller) {
            symbol_short!("guardian")
        } else {
            panic_err(&env, Error::Unauthorized)
        };
        meta.paused = true;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("pause"), role), caller);
    }

    /// Resume transfers and mints. Admin only; the guardian cannot unpause.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    ///
    /// # Events
    /// Emits topic `("unpause",)` with data `admin`. No role topic is needed:
    /// only the admin can reach this call.
    pub fn unpause(env: Env, admin: Address) {
        let mut meta = Self::require_admin(&env, &admin);
        meta.paused = false;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events().publish((symbol_short!("unpause"),), admin);
    }

    /// Set or clear the optional guardian address. Admin only.
    ///
    /// Pass `None` to remove the guardian and restrict [`Self::pause`] back
    /// to the admin alone.
    /// This admin configuration remains available while the token is paused;
    /// the pause state gates token operations, not guardian changes.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `guardian`: `Some(address)` to set the guardian, or `None` to clear
    ///   it.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    ///
    /// # Events
    /// Emits topic `("guardian",)` with data `guardian` (the new guardian
    /// value, which may be `None`).
    pub fn set_guardian(env: Env, admin: Address, guardian: Option<Address>) {
        let mut meta = Self::require_admin(&env, &admin);
        // `None` clears the guardian in instance storage, so a subsequent
        // `pause` from the former guardian fails with `Unauthorized`.
        meta.guardian = guardian;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("guardian"),), meta.guardian);
    }

    /// Returns the full [`AssetMetadata`] struct.
    ///
    /// Returned amounts follow the fixed-point scaling convention documented
    /// in `docs/token-scaling.md` (see its "Convention" section).
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    ///
    /// # Events
    /// None.
    pub fn get_metadata(env: Env) -> AssetMetadata {
        Self::metadata(&env)
    }

    /// Update the recorded USD-cent valuation of the asset. Admin only.
    ///
    /// A single update may not move the valuation by more than
    /// `MAX_VALUATION_CHANGE_BPS` (50%) of its previous value, to guard
    /// against a mistyped USD-cent value propagating to the registry's TVL.
    /// A valuation of `0` is exempt since there is no prior magnitude to
    /// compare against.  Larger re-appraisals must be phased across multiple
    /// calls.
    ///
    /// Because the cap is per call, repeated calls could otherwise compound it
    /// (two calls can move the value 125%).  When a cooldown is configured
    /// with [`Self::set_valuation_cooldown`], a call within that many ledgers
    /// of the previous valuation change is rejected, turning the cap into a
    /// rate limit (issue #921).  [`Self::override_valuation`] skips the
    /// cooldown for urgent corrections.
    ///
    /// This updates only the token metadata.  If this token is also registered
    /// in the registry, the registry's valuation is an independent snapshot
    /// from registration and is **not** updated by this call.  Use a separate
    /// registry update workflow when the records need to agree.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `new_valuation`: New USD-cent valuation.  Must be ≥ 0.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidAmount`] — `new_valuation` < 0.
    /// - [`Error::ValuationChangeTooLarge`] — change exceeds 50% of the
    ///   previous valuation.
    /// - [`Error::Overflow`] — overflow while computing the allowed change
    ///   threshold.
    /// - [`Error::ValuationCooldownActive`] — a cooldown is configured and
    ///   fewer ledgers than it have passed since the last valuation change.
    ///
    /// # Events
    /// Emits topic `("valuation",)` with data `(old_valuation, new_valuation)`.
    pub fn update_valuation(env: Env, admin: Address, new_valuation: i128) {
        let meta = Self::require_admin(&env, &admin);
        if Self::cooldown_remaining(&env) > 0 {
            panic_err(&env, Error::ValuationCooldownActive);
        }
        let old_valuation = Self::apply_valuation(&env, meta, new_valuation);
        env.events().publish(
            (symbol_short!("valuation"),),
            (old_valuation, new_valuation),
        );
    }

    /// Update the valuation without waiting for the cooldown, for an urgent
    /// correction (issue #921). Admin only.
    ///
    /// The per-call 50% cap still applies, and the change restarts the
    /// cooldown.  It emits its own event topic so monitoring can tell an
    /// override apart from a routine update and alert on it.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `new_valuation`: New USD-cent valuation.  Must be ≥ 0.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// Same as [`Self::update_valuation`], except never
    /// [`Error::ValuationCooldownActive`].
    ///
    /// # Events
    /// Emits topic `("valovrd",)` with data `(old_valuation, new_valuation)`.
    pub fn override_valuation(env: Env, admin: Address, new_valuation: i128) {
        let meta = Self::require_admin(&env, &admin);
        let old_valuation = Self::apply_valuation(&env, meta, new_valuation);
        env.events().publish(
            (symbol_short!("valovrd"),),
            (old_valuation, new_valuation),
        );
    }

    /// Set the minimum number of ledgers between successive
    /// [`Self::update_valuation`] calls (issue #921). Admin only.
    ///
    /// `0` turns the cooldown off (the default).  At about 5 seconds per
    /// ledger, `17_280` is one day.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `ledgers`: Minimum gap, `0..=MAX_VALUATION_COOLDOWN_LEDGERS`.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidInput`] — `ledgers` exceeds
    ///   `MAX_VALUATION_COOLDOWN_LEDGERS`.
    ///
    /// # Events
    /// Emits topic `("valcool",)` with data `(old_ledgers, new_ledgers)`.
    pub fn set_valuation_cooldown(env: Env, admin: Address, ledgers: u32) {
        Self::require_admin(&env, &admin);
        if ledgers > MAX_VALUATION_COOLDOWN_LEDGERS {
            panic_err(&env, Error::InvalidInput);
        }
        let old = Self::valuation_cooldown(&env);
        if ledgers == 0 {
            env.storage().instance().remove(&DataKey::ValuationCooldown);
        } else {
            env.storage()
                .instance()
                .set(&DataKey::ValuationCooldown, &ledgers);
        }
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("valcool"),), (old, ledgers));
    }

    /// The configured minimum ledger gap between valuation updates; `0` when
    /// there is no cooldown (issue #921).
    ///
    /// # Authority
    /// None — anyone may call.
    pub fn get_valuation_cooldown(env: Env) -> u32 {
        Self::valuation_cooldown(&env)
    }

    /// Ledger sequence of the last valuation change made through
    /// [`Self::update_valuation`] or [`Self::override_valuation`], or `None`
    /// if there has been none since this feature shipped (issue #921).
    ///
    /// # Authority
    /// None — anyone may call.
    pub fn get_last_valuation_ledger(env: Env) -> Option<u32> {
        env.storage().instance().get(&DataKey::LastValuationLedger)
    }

    /// Ledgers left until [`Self::update_valuation`] is accepted again: `0`
    /// when it can be called now (issue #921).
    ///
    /// # Authority
    /// None — anyone may call.
    pub fn valuation_cooldown_remaining(env: Env) -> u32 {
        Self::cooldown_remaining(&env)
    }

    /// Shared body of `update_valuation` / `override_valuation`: checks the
    /// value and the per-call cap, stores it, and records the ledger. Returns
    /// the previous valuation.
    fn apply_valuation(env: &Env, mut meta: AssetMetadata, new_valuation: i128) -> i128 {
        if new_valuation < 0 {
            panic_err(env, Error::InvalidAmount);
        }
        let old_valuation = meta.valuation;
        if old_valuation > 0 {
            let diff = (new_valuation - old_valuation).abs();
            let max_change = old_valuation
                .checked_mul(MAX_VALUATION_CHANGE_BPS)
                .and_then(|v| v.checked_div(BPS_DENOMINATOR))
                .unwrap_or_else(|| panic_err(env, Error::Overflow));
            if diff > max_change {
                panic_err(env, Error::ValuationChangeTooLarge);
            }
        }
        meta.valuation = new_valuation;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        env.storage()
            .instance()
            .set(&DataKey::LastValuationLedger, &env.ledger().sequence());
        Self::bump(env);
        old_valuation
    }

    fn valuation_cooldown(env: &Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::ValuationCooldown)
            .unwrap_or(0)
    }

    /// Ledgers still to wait before `update_valuation` is accepted; `0` when
    /// no cooldown is configured or there has been no change yet.
    fn cooldown_remaining(env: &Env) -> u32 {
        let cooldown = Self::valuation_cooldown(env);
        if cooldown == 0 {
            return 0;
        }
        let Some(last) = env
            .storage()
            .instance()
            .get::<_, u32>(&DataKey::LastValuationLedger)
        else {
            return 0;
        };
        last.saturating_add(cooldown)
            .saturating_sub(env.ledger().sequence())
    }

    /// Point the token at a different compliance contract. Admin only.
    ///
    /// Does not re-validate existing holders against the new gate: a holder
    /// approved under the old contract keeps their balance even if the new
    /// contract would reject them.  It only checks that `compliance` implements
    /// `is_allowed` and approves the admin, to catch a misconfigured address
    /// before it bricks every transfer.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `compliance`: Address of the new compliance contract.  Must implement
    ///   [`ComplianceInterface`] and return `true` for `admin`.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidCompliance`] — `compliance` does not implement
    ///   `is_allowed`, or does not approve the admin.
    ///
    /// # Events
    /// Emits topic `("setcomp",)` with data `(old_compliance, new_compliance)`.
    pub fn set_compliance(env: Env, admin: Address, compliance: Address) {
        let mut meta = Self::require_admin(&env, &admin);
        // Probe the target for the expected interface (`is_allowed`) before
        // accepting the swap: calling it here, before any state changes,
        // means an address that doesn't implement `ComplianceInterface`
        // traps this invocation instead of silently bricking every future
        // transfer once it's already wired in as the gate.
        if !Self::compliant(&env, &compliance, &admin) {
            panic_err(&env, Error::InvalidCompliance);
        }
        let old_compliance = meta.compliance_contract.clone();
        meta.compliance_contract = compliance.clone();
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("setcomp"),), (old_compliance, compliance));
    }

    /// Propose a new admin. The role does not transfer until `new_admin` calls
    /// [`Self::accept_admin`] (issue #4).
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
    ///
    /// The two-step handover makes a mistyped `new_admin` harmless — re-propose
    /// or cancel — rather than permanently bricking administration.  Note this
    /// does not affect the optional guardian (issue #1), which is set
    /// independently via [`Self::set_guardian`].
    ///
    /// The proposal records the current ledger sequence and expires after
    /// [`ADMIN_PROPOSAL_TTL_LEDGERS`] ledgers (issue #671); an expired proposal
    /// is rejected by [`Self::accept_admin`] and must be re-proposed.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `new_admin`: Address being nominated as successor.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    ///
    /// # Events
    /// Emits topic `("proposed", admin)` with data `new_admin`. Also emits,
    /// after it (issue #845): `("prop_new", admin)` with data `new_admin` when
    /// there was no pending proposal, or `("prop_repl", admin)` with data
    /// `(previous_pending, new_admin)` when this call replaces one.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) {
        let mut meta = Self::require_admin(&env, &admin);
        let previous = meta.pending_admin.clone();
        meta.pending_admin = Some(new_admin.clone());
        meta.pending_admin_proposed_at = Some(env.ledger().sequence());
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events().publish(
            (symbol_short!("proposed"), admin.clone()),
            new_admin.clone(),
        );
        match previous {
            None => env
                .events()
                .publish((symbol_short!("prop_new"), admin), new_admin),
            Some(prev) => env
                .events()
                .publish((symbol_short!("prop_repl"), admin), (prev, new_admin)),
        }
    }

    /// Cancel a pending admin proposal.
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::NoPendingAdmin`] — no proposal is currently in flight.
    ///
    /// # Events
    /// Emits topic `("cancelled", admin)` with data `()`.
    pub fn cancel_admin_proposal(env: Env, admin: Address) {
        let mut meta = Self::require_admin(&env, &admin);
        if meta.pending_admin.is_none() {
            panic_err(&env, Error::NoPendingAdmin);
        }
        meta.pending_admin = None;
        meta.pending_admin_proposed_at = None;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("cancelled"), admin), ());
    }

    /// Accept a pending admin proposal and complete the handover.
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
    ///
    /// Must be called by the proposed successor (`new_admin`); the role only
    /// ever moves here, never in [`Self::propose_admin`] (issue #4).
    /// Emits `set_admin` carrying both the previous and new admin so
    /// off-chain indexers can observe this security-critical transition
    /// (issue #2).
    ///
    /// The proposal expires [`ADMIN_PROPOSAL_TTL_LEDGERS`] ledgers after it was
    /// made (issue #671); accepting later reverts with
    /// [`Error::AdminProposalExpired`] and the current admin must re-propose.
    ///
    /// # Parameters
    /// - `new_admin`: The address accepting the admin role.  Must match the
    ///   pending proposal and must sign the transaction.
    ///
    /// # Authority
    /// `new_admin` must sign the transaction (`new_admin.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::NoPendingAdmin`] — no proposal is currently in flight.
    /// - [`Error::Unauthorized`] — `new_admin` does not match the pending
    ///   proposal.
    /// - [`Error::AdminProposalExpired`] — the proposal is older than
    ///   [`ADMIN_PROPOSAL_TTL_LEDGERS`] ledgers.
    ///
    /// # Events
    /// Emits topic `("set_admin", old_admin)` with data `new_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) {
        new_admin.require_auth();
        let mut meta = Self::metadata(&env);
        let pending = meta
            .pending_admin
            .clone()
            .unwrap_or_else(|| panic_err(&env, Error::NoPendingAdmin));
        if pending != new_admin {
            panic_err(&env, Error::Unauthorized);
        }
        let proposed_at = meta
            .pending_admin_proposed_at
            .unwrap_or_else(|| panic_err(&env, Error::NoPendingAdmin));
        if env.ledger().sequence().saturating_sub(proposed_at) > ADMIN_PROPOSAL_TTL_LEDGERS {
            panic_err(&env, Error::AdminProposalExpired);
        }
        let old_admin = meta.admin.clone();
        meta.admin = new_admin.clone();
        meta.pending_admin = None;
        meta.pending_admin_proposed_at = None;
        env.storage().instance().set(&DataKey::Metadata, &meta);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("set_admin"), old_admin), new_admin);
    }

    /// Returns the address currently proposed as the next admin, if any.
    ///
    /// Returns `None` when no proposal is in flight.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    ///
    /// # Events
    /// None.
    pub fn get_pending_admin(env: Env) -> Option<Address> {
        Self::metadata(&env).pending_admin
    }

    /// Freeze `amount` of `holder`'s balance (issue #738).
    ///
    /// A frozen amount remains part of the holder's balance and of total
    /// supply, but cannot be transferred or burned until unfrozen. This is
    /// deliberately independent of the compliance allowlist: the holder's KYC
    /// status is untouched, unlike `compliance::suspend`. Multiple freezes
    /// accumulate; the total frozen may never exceed the holder's balance.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] — `amount` ≤ 0.
    /// - [`Error::InsufficientBalance`] — freezing would exceed the balance.
    ///
    /// # Events
    /// Emits topic `("freeze", holder)` with data `amount`.
    pub fn freeze_balance(env: Env, admin: Address, holder: Address, amount: i128) {
        Self::require_admin(&env, &admin);
        Self::check_amount(&env, amount);
        let key = DataKey::FrozenBalance(holder.clone());
        let frozen: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        let balance = Self::balance(env.clone(), holder.clone());
        let next = frozen
            .checked_add(amount)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        if next > balance {
            panic_err(&env, Error::InsufficientBalance);
        }
        Self::set_frozen(&env, &holder, next);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("freeze"), holder), amount);
    }

    /// Release `amount` of a holder's frozen balance. Admin only.
    ///
    /// # Errors
    /// - [`Error::InvalidAmount`] — `amount` ≤ 0.
    /// - [`Error::InsufficientBalance`] — `amount` exceeds the frozen amount.
    ///
    /// # Events
    /// Emits topic `("unfreeze", holder)` with data `amount`.
    pub fn unfreeze_balance(env: Env, admin: Address, holder: Address, amount: i128) {
        Self::require_admin(&env, &admin);
        Self::check_amount(&env, amount);
        let key = DataKey::FrozenBalance(holder.clone());
        let frozen: i128 = env.storage().persistent().get(&key).unwrap_or(0);
        if frozen < amount {
            panic_err(&env, Error::InsufficientBalance);
        }
        Self::set_frozen(&env, &holder, frozen - amount);
        Self::bump(&env);
        env.events()
            .publish((symbol_short!("unfreeze"), holder), amount);
    }

    /// Amount of `holder`'s balance currently frozen.
    pub fn frozen_balance(env: Env, holder: Address) -> i128 {
        env.storage()
            .persistent()
            .get(&DataKey::FrozenBalance(holder))
            .unwrap_or(0)
    }

    /// Balance available to transfer/burn (balance minus frozen amount).
    pub fn transferable_balance(env: Env, holder: Address) -> i128 {
        Self::balance(env.clone(), holder.clone()) - Self::frozen_balance(env, holder)
    }

    // ---- internal helpers ----

    fn metadata(env: &Env) -> AssetMetadata {
        env.storage()
            .instance()
            .get(&DataKey::Metadata)
            .unwrap_or_else(|| panic_err(env, Error::NotInitialized))
    }

    fn require_admin(env: &Env, admin: &Address) -> AssetMetadata {
        let meta = Self::metadata(env);
        admin.require_auth();
        if meta.admin != *admin {
            panic_err(env, Error::Unauthorized);
        }
        meta
    }

    fn compliant(env: &Env, compliance: &Address, who: &Address) -> bool {
        ComplianceClient::new(env, compliance).is_allowed(who)
    }

    /// Reject an increase in `holder`'s holdings if the jurisdiction cap
    /// configured in the compliance contract would be breached (issue #737).
    ///
    /// The compliance contract owns the *rules* (caps and each holder's
    /// jurisdiction) while this contract owns the *balances*. Aggregate
    /// holdings are derived read-only by walking compliance's allowlist and
    /// summing this contract's local balances for holders in the same
    /// jurisdiction, so no cross-contract state writes are needed. A
    /// self-transfer or a transfer between two holders in the same
    /// jurisdiction leaves the aggregate unchanged and is skipped by callers.
    fn enforce_jurisdiction_cap(
        env: &Env,
        compliance: &Address,
        holder: &Address,
        increase: i128,
        total_supply: i128,
    ) {
        if increase <= 0 {
            return;
        }
        let client = ComplianceClient::new(env, compliance);
        let Some(jurisdiction) = client.get_jurisdiction(holder) else {
            return; // KYC gating rejects unknown holders separately.
        };
        let Some(cap_bps) = client.get_jurisdiction_cap(&jurisdiction) else {
            return; // Uncapped jurisdiction.
        };
        let mut held = 0i128;
        for other in client.get_allowlist().iter() {
            if client.get_jurisdiction(&other) == Some(jurisdiction.clone()) {
                held += Self::balance(env.clone(), other);
            }
        }
        let limit = total_supply.saturating_mul(cap_bps as i128) / 10_000;
        if held + increase > limit {
            panic_err(env, Error::JurisdictionCapExceeded);
        }
    }

    fn check_amount(env: &Env, amount: i128) {
        if amount <= 0 {
            panic_err(env, Error::InvalidAmount);
        }
    }

    fn set_balance(env: &Env, id: &Address, amount: i128) {
        let key = DataKey::Balance(id.clone());
        env.storage().persistent().set(&key, &amount);
        env.storage().persistent().extend_ttl(
            &key,
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
    }

    fn set_frozen(env: &Env, id: &Address, amount: i128) {
        let key = DataKey::FrozenBalance(id.clone());
        if amount == 0 {
            env.storage().persistent().remove(&key);
            return;
        }
        env.storage().persistent().set(&key, &amount);
        env.storage().persistent().extend_ttl(
            &key,
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
    }

    fn bump(env: &Env) {
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
    }
}

#[cfg(test)]
mod test_eligibility;
#[cfg(test)]
mod test_frozen_balance;
#[cfg(test)]
mod test_jurisdiction_cap;
#[cfg(test)]
mod test_makeem_approve;
#[cfg(test)]
mod test_mint_batch;
#[cfg(test)]
mod test_pause_role;

#[cfg(test)]
mod test_admin_proposal_expiry;
#[cfg(test)]
mod test_admin_proposal_events;

#[cfg(test)]
mod test;

#[cfg(test)]
mod test_valuation_cooldown;
