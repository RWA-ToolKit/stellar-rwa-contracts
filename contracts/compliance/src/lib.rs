#![no_std]
//! # Compliance Contract
//!
//! Maintains the KYC allowlist and jurisdiction rules that gate who may hold or
//! transfer a tokenized real-world asset. The asset-token contract performs a
//! cross-contract call into [`ComplianceContract::is_allowed`] on every transfer
//! (for both sender and recipient) and on every mint (for the recipient).
//!
//! Time is expressed in ledger sequence numbers (`u32`), not wall-clock dates.
//! An `expires_at` of `0` means the KYC approval never expires.
//!
//! ## Admin is independent of the asset-token admin (issue #3)
//!
//! This contract's admin (set via [`ComplianceContract::initialize`]) is its
//! own, self-contained piece of state — nothing here reads or depends on the
//! `admin` stored by any asset-token contract that points at it. An issuer is
//! free to run compliance under a dedicated compliance officer's address
//! while a different address administers the asset token; `scripts/deploy.sh`
//! passes the same address for both purely as a convenience default for a
//! single-operator demo deployment, not because the contracts require it.

use soroban_sdk::{
    contract, contracterror, contractimpl, contracttype, symbol_short, Address, Env, String, Vec,
};

mod admin;
mod allowlist;
mod internal;
mod jurisdiction;
mod makeem_version;

use admin::{bump_instance, load_record, require_admin};
use allowlist::{allowlist_meta, append_to_allowlist, remove_from_allowlist};
use internal::{normalize_jurisdiction, panic_with_error};
use jurisdiction::blocked_list;

/// Approval state of an address.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComplianceStatus {
    Approved,
    /// Deprecated legacy ABI value. Kept only for backwards compatibility;
    /// the contract never writes this status and no public workflow produces it.
    #[deprecated(
        note = "Pending is retained for ABI compatibility only; current workflows never set it."
    )]
    Pending,
    /// Deprecated legacy ABI value. Kept only for backwards compatibility;
    /// the contract never writes this status and no public workflow produces it.
    #[deprecated(
        note = "Rejected is retained for ABI compatibility only; current workflows never set it."
    )]
    Rejected,
    Suspended,
}

/// One entry of an [`ComplianceContract::add_to_allowlist_batch`] call. Mirrors
/// the parameters of [`ComplianceContract::add_to_allowlist`] exactly, so each
/// entry is validated the same way it would be if submitted individually.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllowlistEntry {
    pub address: Address,
    pub jurisdiction: String,
    pub expires_at: u32,
}

/// Compliance-program health snapshot returned by
/// [`ComplianceContract::get_compliance_summary`] (issue #917).
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComplianceSummary {
    /// Addresses on the allowlist, suspended ones included; the same figure
    /// as [`ComplianceContract::get_allowlist_count`].
    pub allowlist_count: u32,
    /// Allowlisted addresses that are not suspended
    /// (`allowlist_count - suspended_count`). Records past `expires_at` stay
    /// counted until [`ComplianceContract::prune_expired`] removes them.
    pub allowed_count: u32,
    /// Addresses currently `Suspended`.
    pub suspended_count: u32,
    /// Jurisdictions currently blocked.
    pub blocked_jurisdiction_count: u32,
}

/// A single KYC record for an address.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KycRecord {
    pub address: Address,
    pub status: ComplianceStatus,
    /// Canonical ISO-3166-1 alpha-2 country code, e.g. "US", "KE", "DE".
    /// Always exactly 2 uppercase ASCII letters; see [`normalize_jurisdiction`]
    /// for the enforced canonical form.
    pub jurisdiction: String,
    /// Ledger sequence at which the record was verified.
    pub verified_at: u32,
    /// Ledger sequence at which approval expires.
    ///
    /// Sentinel: `0` means the approval **never expires**. See the
    /// module-level "The `expires_at = 0` sentinel" section for why this is
    /// safe and how [`ComplianceContract::is_allowed`] treats it.
    pub expires_at: u32,
}

/// Storage keys.
#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    /// Address nominated by the current admin via `propose_admin`, pending
    /// acceptance via `accept_admin` (issue #4). Absent when there is no
    /// proposal in flight.
    PendingAdmin,
    /// Ledger sequence at which the pending admin proposal was made
    /// (issue #671). Used to expire stale proposals after
    /// [`ADMIN_PROPOSAL_TTL_LEDGERS`]. Absent when there is no proposal.
    PendingAdminLedger,
    /// Small fixed-size (current_page, current_page_len) cursor for appends.
    AllowlistMeta,
    /// One page of up to `ALLOWLIST_PAGE_SIZE` addresses, in persistent storage
    /// (issue #177): no single entry grows without bound or shares the
    /// instance ledger entry with the rest of the contract's state.
    AllowlistPage(u32),
    /// Which page an address currently lives on, for O(1) removal.
    AllowlistPageOf(Address),
    /// Maintained counter of addresses currently on the allowlist, kept in
    /// sync by `append_to_allowlist` / `remove_from_allowlist` so
    /// `get_allowlist_count` never has to walk any pages.
    AllowlistCount,
    /// Number of records currently `Suspended` (issue #917), kept in step by
    /// `suspend`, `reinstate`, re-approval, `remove` and `prune_expired`.
    SuspendedCount,
    Record(Address),
    Blocked(String),
    /// Ordered list of every jurisdiction currently blocked, kept in sync
    /// with the individual `Blocked(String)` flags so the full blocked set
    /// can be read directly instead of being inferred off-chain from the
    /// absence of approved addresses in a jurisdiction.
    BlockedList,
    /// Minimum number of ledgers that must elapse after a holder first
    /// acquires tokens before they are permitted to transfer them (issue
    /// #454). Absent means no holding-period requirement for that address.
    MinHoldingPeriod(Address),
    /// The ledger sequence at which `address` first acquired tokens (issue
    /// #454). Set by `record_acquisition` when no prior acquisition exists.
    /// Never updated once set so that the clock always starts from the
    /// earliest acquisition, not from a later top-up.
    FirstAcquiredLedger(Address),
    /// Maximum holding, in basis points of total supply, permitted for one
    /// jurisdiction (issue #737). Absent means uncapped.
    JurisdictionCap(String),
    /// Minimum holding period, in ledgers, for every holder whose KYC record
    /// is in this jurisdiction (issue #907). A holder's own
    /// `MinHoldingPeriod` overrides it. Absent means none.
    JurisdictionHoldingPeriod(String),
}

/// Max addresses per allowlist page (issue #177). Bounds the size of any single
/// storage entry regardless of how large the KYC list grows.
const ALLOWLIST_PAGE_SIZE: u32 = 200;

/// Maximum number of addresses `get_allowlist_page` will return in a single
/// call, regardless of the requested `limit`. Callers that pass `0` or a
/// value greater than this get back exactly this many entries (or fewer, on
/// the final partial page).
pub const MAX_ALLOWLIST_PAGE_SIZE: u32 = 200;

/// Maximum number of addresses `get_allowlist` will return in a single call
/// (issue #676). Above this size the unbounded full-list read risks exceeding
/// Soroban's per-transaction resource limits, so `get_allowlist` refuses to
/// execute and callers must use `get_allowlist_page` instead.
pub const MAX_ALLOWLIST_RETURN: u32 = 1_000;

/// Maximum number of addresses `bulk_status_of` accepts in one call
/// (issue #911). Each distinct address reads one persistent record, and a
/// transaction's footprint is capped at 100 ledger entries; 50 leaves room
/// for the contract's own entries and for a caller that is itself a contract.
pub const MAX_BULK_STATUS: u32 = 50;

/// Typed contract errors. Signalled via `panic_with_error!`, which produces a
/// deterministic contract error (not an unhandled host panic).
#[contracterror]
#[derive(Clone, Debug, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    /// `initialize` was called on a contract that already has an admin set.
    AlreadyInitialized = 1,
    /// An operation requiring the stored admin was attempted before
    /// `initialize` was called.
    NotInitialized = 2,
    /// The referenced address has no KYC record (e.g. `suspend`, `reinstate`
    /// or `remove` on an address that was never approved).
    RecordNotFound = 3,
    /// An `expires_at` value is non-zero and already in the past
    /// (`expires_at <= current_ledger`).
    InvalidExpiry = 4,
    /// The caller is not the stored admin, or did not authorize the call.
    Unauthorized = 5,
    /// A jurisdiction string is not a valid two-letter ISO-3166-1 alpha-2
    /// code after normalization.
    InvalidJurisdiction = 6,
    /// `accept_admin` or `cancel_admin_proposal` called with no pending
    /// admin proposal on file (issue #4).
    NoPendingAdmin = 7,
    /// `accept_admin` was called after the pending admin proposal's expiry
    /// window elapsed (issue #671). The stale proposal is cleared, so the
    /// current admin must call `propose_admin` again.
    AdminProposalExpired = 11,
    /// `reinstate` was called on an address that is not currently `Suspended`.
    NotSuspended = 8,
    /// `set_min_holding_period` was called with `min_ledgers` overflowing when
    /// added to a realistic ledger sequence; treated as an invalid input.
    InvalidHoldingPeriod = 9,
    /// `set_jurisdiction_cap` called with a value above 10_000 bps.
    InvalidCap = 10,
    /// `bulk_status_of` was given more than [`MAX_BULK_STATUS`] addresses
    /// (issue #911).
    BatchTooLarge = 12,
}

const DAY_IN_LEDGERS: u32 = 17_280; // ~5s ledgers
// See docs/storage-ttl-strategy.md for the policy and full extend_ttl inventory.
const INSTANCE_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
const INSTANCE_LIFETIME_THRESHOLD: u32 = INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;

/// Number of ledgers a pending admin proposal stays acceptable (issue #671).
///
/// A proposal created at ledger `L` can be accepted while
/// `current_ledger < L + ADMIN_PROPOSAL_TTL_LEDGERS`; at or after that
/// ledger it is expired and `accept_admin` rejects it. This bounds the
/// window in which a compromised successor key could take over the admin
/// role without the current admin having to remember to cancel. Kept
/// identical across the compliance, asset-token, dividend and registry
/// contracts; see `docs/admin-handover.md`.
pub const ADMIN_PROPOSAL_TTL_LEDGERS: u32 = 7 * DAY_IN_LEDGERS;
#[cfg(test)]
mod test_rdj_readd_suspended;
#[cfg(test)]
mod test_jhaydeeee_record_acquisition;
#[cfg(test)]
mod test_jurisdiction_holding_period;

/// Holding period for a (normalized) jurisdiction, extending its TTL on read.
fn jurisdiction_holding_period(env: &Env, jurisdiction: &String) -> Option<u64> {
    let key = DataKey::JurisdictionHoldingPeriod(jurisdiction.clone());
    let value: Option<u64> = env.storage().persistent().get(&key);
    if value.is_some() {
        env.storage().persistent().extend_ttl(
            &key,
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
    }
    value
}

/// The holder's own period if set, else their jurisdiction's (issue #907).
fn effective_holding_period(env: &Env, holder: &Address, jurisdiction: &String) -> Option<u64> {
    env.storage()
        .persistent()
        .get::<DataKey, u64>(&DataKey::MinHoldingPeriod(holder.clone()))
        .or_else(|| jurisdiction_holding_period(env, jurisdiction))
}

#[cfg(test)]
mod test_valreb_suspend_batch;

/// Contract ABI/behavior version. Bump on any change to storage layout or
/// externally observable behavior so clients and the indexer can detect it.
pub const VERSION: u32 = 4;

#[contract]
pub struct ComplianceContract;

#[contractimpl]
impl ComplianceContract {
    /// Returns the contract's ABI/behavior version number.
    ///
    /// Callers and indexers can use this to detect schema changes without
    /// having to probe individual storage entries.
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

    /// Whether `initialize` has been called (issue #912).
    ///
    /// Lets deployment tooling check state directly instead of attempting a
    /// privileged call and catching [`Error::NotInitialized`]. Reads only the
    /// instance entry; does not extend any TTL.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn is_initialized(env: Env) -> bool {
        env.storage().instance().has(&DataKey::Admin)
    }

    /// Initialize the contract and set the first admin. Callable exactly once.
    ///
    /// # Parameters
    /// - `admin`: Address that will administer KYC records and jurisdiction
    ///   blocks. Must authorize the call.
    ///
    /// # Authority
    /// `admin` must sign the transaction (`admin.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::AlreadyInitialized`] — contract was already initialized.
    ///
    /// # Events
    /// Emits topic `("init",)` with data `admin`.
    pub fn initialize(env: Env, admin: Address) {
        if env.storage().instance().has(&DataKey::Admin) {
            panic_with_error(&env, Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage()
            .instance()
            .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
        env.events().publish((symbol_short!("init"),), admin);
    }

    /// Add (or re-approve) a single address on the KYC allowlist.
    ///
    /// Creates a [`KycRecord`] with status `Approved` for `address`, or
    /// overwrites an existing record (re-approval / reinstatement via
    /// replacement). The `jurisdiction` is normalized to an uppercase
    /// ISO-3166-1 alpha-2 code. Previous record state is captured in the
    /// emitted event for off-chain audit (issue #20).
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `address`: Address to approve.
    /// - `jurisdiction`: ISO-3166-1 alpha-2 country code (e.g. `"US"`,
    ///   `"KE"`). Whitespace is stripped; letters are uppercased. Exactly two
    ///   ASCII alpha characters required.
    /// - `expires_at`: Ledger sequence at which approval expires
    ///   (`expires_at` itself is already expired — see boundary semantics in
    ///   [`Self::is_allowed`]).  Pass `0` for a non-expiring approval.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidExpiry`] — `expires_at` is non-zero and already
    ///   in the past (`expires_at <= current_ledger`).
    /// - [`Error::InvalidJurisdiction`] — `jurisdiction` is not a valid
    ///   two-letter ASCII alpha code.
    ///
    /// # Events
    /// Emits topic `("approved", address)` with data
    /// `(jurisdiction, expires_at, prev_jurisdiction, prev_expires_at, was_suspended)`.
    pub fn add_to_allowlist(
        env: Env,
        admin: Address,
        address: Address,
        jurisdiction: String,
        expires_at: u32,
    ) {
        require_admin(&env, &admin);
        let now = env.ledger().sequence();
        if expires_at != 0 && expires_at <= now {
            panic_with_error(&env, Error::InvalidExpiry);
        }
        // Normalize jurisdiction: uppercase and trim whitespace.
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);

        // Capture previous state for audit trail (issue #20).
        let prev: Option<KycRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::Record(address.clone()));

        let record = KycRecord {
            address: address.clone(),
            status: ComplianceStatus::Approved,
            jurisdiction: jurisdiction.clone(),
            verified_at: now,
            expires_at,
        };
        env.storage()
            .persistent()
            .set(&DataKey::Record(address.clone()), &record);

        // Only a genuinely new address needs to be appended to a page; a
        // re-approval or reinstatement already has a page slot.
        if prev.is_none() {
            append_to_allowlist(&env, &address);
        }
        if matches!(prev, Some(ref r) if r.status == ComplianceStatus::Suspended) {
            adjust_suspended_count(&env, -1);
        }
        bump_instance(&env);

        // Emit before/after state so off-chain systems can distinguish a fresh
        // approval from a re-classification or reinstatement (issue #20).
        let (prev_jurisdiction, prev_expires_at, was_suspended) = match prev {
            Some(ref r) => (
                r.jurisdiction.clone(),
                r.expires_at,
                r.status == ComplianceStatus::Suspended,
            ),
            None => (jurisdiction.clone(), 0u32, false),
        };
        env.events().publish(
            (symbol_short!("approved"), address),
            (
                jurisdiction,
                expires_at,
                prev_jurisdiction,
                prev_expires_at,
                was_suspended,
            ),
        );
    }

    /// Add (or re-approve) several addresses on the KYC allowlist in one
    /// transaction (issue #338).
    ///
    /// Each [`AllowlistEntry`] carries its own `jurisdiction` and
    /// `expires_at`, so every entry is validated and normalized exactly as
    /// [`Self::add_to_allowlist`] validates a single address: same expiry
    /// check, same jurisdiction normalization, same audit-trail capture,
    /// same per-address `approved` event.
    ///
    /// If any entry fails validation (e.g. its `expires_at` is in the past,
    /// or its jurisdiction is malformed), the call panics immediately with
    /// the same error the single-address path would raise for that entry.
    /// Soroban rolls back all state changes made earlier in the same
    /// invocation when it panics, so a failing entry never silently skips
    /// itself while leaving earlier entries in the batch committed — the
    /// whole batch either fully applies or fully reverts.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `entries`: Vec of [`AllowlistEntry`] values, each specifying an
    ///   `address`, `jurisdiction`, and `expires_at`.  Validated identically
    ///   to the single-address path.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidExpiry`] — any entry's `expires_at` is already past.
    /// - [`Error::InvalidJurisdiction`] — any entry's jurisdiction is invalid.
    ///
    /// # Events
    /// Emits one `("approved", address)` event per entry in the batch (same
    /// payload as [`Self::add_to_allowlist`]).
    ///
    /// # Example (illustrative — see `tests/` for a runnable version)
    ///
    /// ```text
    /// // Approve alice (US, permanent) and bob (GB, expires at ledger 50000) in one call.
    /// // AllowlistEntry { address, jurisdiction: String, expires_at: u32 }
    /// let entries = vec![&env,
    ///     AllowlistEntry { address: alice.clone(), jurisdiction: String::from_str(&env, "US"), expires_at: 0 },
    ///     AllowlistEntry { address: bob.clone(),   jurisdiction: String::from_str(&env, "GB"), expires_at: 50000 },
    /// ];
    /// client.add_to_allowlist_batch(&admin, &entries);
    /// ```
    pub fn add_to_allowlist_batch(env: Env, admin: Address, entries: Vec<AllowlistEntry>) {
        require_admin(&env, &admin);
        let now = env.ledger().sequence();

        for entry in entries.iter() {
            let address = entry.address;
            let expires_at = entry.expires_at;
            if expires_at != 0 && expires_at <= now {
                panic_with_error(&env, Error::InvalidExpiry);
            }
            let jurisdiction = normalize_jurisdiction(&env, &entry.jurisdiction);

            let prev: Option<KycRecord> = env
                .storage()
                .persistent()
                .get(&DataKey::Record(address.clone()));

            let record = KycRecord {
                address: address.clone(),
                status: ComplianceStatus::Approved,
                jurisdiction: jurisdiction.clone(),
                verified_at: now,
                expires_at,
            };
            env.storage()
                .persistent()
                .set(&DataKey::Record(address.clone()), &record);

            if prev.is_none() {
                append_to_allowlist(&env, &address);
            }
            if matches!(prev, Some(ref r) if r.status == ComplianceStatus::Suspended) {
                adjust_suspended_count(&env, -1);
            }

            let (prev_jurisdiction, prev_expires_at, was_suspended) = match prev {
                Some(ref r) => (
                    r.jurisdiction.clone(),
                    r.expires_at,
                    r.status == ComplianceStatus::Suspended,
                ),
                None => (jurisdiction.clone(), 0u32, false),
            };
            env.events().publish(
                (symbol_short!("approved"), address),
                (
                    jurisdiction,
                    expires_at,
                    prev_jurisdiction,
                    prev_expires_at,
                    was_suspended,
                ),
            );
        }
        bump_instance(&env);
    }

    /// Suspend an approved address.
    ///
    /// The record is retained but [`Self::is_allowed`] returns `false` until
    /// the address is re-approved (via [`Self::add_to_allowlist`]) or
    /// reinstated (via [`Self::reinstate`]).
    ///
    /// Suspension does not touch the holder's first-acquisition ledger
    /// (issue #454): time spent suspended counts toward any minimum holding
    /// period, so a holder whose lock-up has elapsed while suspended is
    /// eligible again as soon as they are reinstated.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `address`: Address to suspend.  Must already have a KYC record.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::RecordNotFound`] — `address` has no KYC record.
    ///
    /// # Events
    /// Emits topic `("suspend", address)` with data `()`.
    pub fn suspend(env: Env, admin: Address, address: Address) {
        require_admin(&env, &admin);
        let mut record = load_record(&env, &address);
        if record.status != ComplianceStatus::Suspended {
            adjust_suspended_count(&env, 1);
        }
        record.status = ComplianceStatus::Suspended;
        env.storage()
            .persistent()
            .set(&DataKey::Record(address.clone()), &record);
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("suspend"), address), ());
    }

    /// Reinstate a `Suspended` address without discarding its original KYC
    /// metadata.
    ///
    /// Unlike calling [`Self::add_to_allowlist`] again (which requires the
    /// caller to resupply `jurisdiction`/`expires_at` and overwrites
    /// `verified_at`), `reinstate` flips the status back to `Approved` and
    /// leaves `jurisdiction`, `verified_at` and `expires_at` untouched.
    ///
    /// The holder's first-acquisition ledger is also left untouched, so the
    /// minimum holding period (issue #454) is not restarted by reinstatement.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `address`: Address to reinstate.  Must exist and be `Suspended`.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::RecordNotFound`] — `address` has no KYC record.
    /// - [`Error::NotSuspended`] — `address` exists but is not `Suspended`.
    ///
    /// # Events
    /// Emits topic `("reinstat", address)` with data `()`.
    pub fn reinstate(env: Env, admin: Address, address: Address) {
        require_admin(&env, &admin);
        let mut record = load_record(&env, &address);
        if record.status != ComplianceStatus::Suspended {
            panic_with_error(&env, Error::NotSuspended);
        }
        record.status = ComplianceStatus::Approved;
        adjust_suspended_count(&env, -1);
        env.storage()
            .persistent()
            .set(&DataKey::Record(address.clone()), &record);
        // Keep the original holding-period clock alive across a suspension.
        // Reinstatement must not accidentally turn a holder with an existing
        // acquisition record into a fail-open holder merely because that
        // persistent entry's TTL elapsed while the address was suspended.
        let acquisition_key = DataKey::FirstAcquiredLedger(address.clone());
        if env.storage().persistent().has(&acquisition_key) {
            env.storage().persistent().extend_ttl(
                &acquisition_key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
        }
        let holding_period_key = DataKey::MinHoldingPeriod(address.clone());
        if env.storage().persistent().has(&holding_period_key) {
            env.storage().persistent().extend_ttl(
                &holding_period_key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
        }
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("reinstat"), address), ());
    }

    /// Suspend many addresses in one admin call (issue #902). Mirrors
    /// [`Self::add_to_allowlist_batch`]: one auth check, then the single
    /// [`Self::suspend`] logic per address. All-or-nothing: any address
    /// without a KYC record aborts the whole batch.
    ///
    /// # Errors
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::RecordNotFound`] — an address has no KYC record.
    ///
    /// # Events
    /// One `("suspend", address)` event per address.
    pub fn suspend_batch(env: Env, admin: Address, addresses: Vec<Address>) {
        require_admin(&env, &admin);
        for address in addresses.iter() {
            let mut record = load_record(&env, &address);
            record.status = ComplianceStatus::Suspended;
            env.storage()
                .persistent()
                .set(&DataKey::Record(address.clone()), &record);
            env.events()
                .publish((symbol_short!("suspend"), address), ());
        }
        bump_instance(&env);
    }

    /// Reinstate many suspended addresses in one admin call (issue #902).
    /// All-or-nothing, like [`Self::suspend_batch`].
    ///
    /// # Errors
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::RecordNotFound`] — an address has no KYC record.
    /// - [`Error::NotSuspended`] — an address is not `Suspended`.
    ///
    /// # Events
    /// One `("reinstat", address)` event per address.
    pub fn reinstate_batch(env: Env, admin: Address, addresses: Vec<Address>) {
        require_admin(&env, &admin);
        for address in addresses.iter() {
            let mut record = load_record(&env, &address);
            if record.status != ComplianceStatus::Suspended {
                panic_with_error(&env, Error::NotSuspended);
            }
            record.status = ComplianceStatus::Approved;
            env.storage()
                .persistent()
                .set(&DataKey::Record(address.clone()), &record);
            env.events()
                .publish((symbol_short!("reinstat"), address), ());
        }
        bump_instance(&env);
    }

    /// Remove an address entirely from the allowlist.
    ///
    /// Deletes both the [`KycRecord`] and the address's allowlist page slot.
    /// Use [`Self::suspend`] instead to keep the record for audit while
    /// blocking transfers.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `address`: Address to remove.  Must have an existing KYC record.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::RecordNotFound`] — `address` has no KYC record.
    ///
    /// # Events
    /// Emits topic `("removed", address)` with data `()`.
    pub fn remove(env: Env, admin: Address, address: Address) {
        require_admin(&env, &admin);
        let Some(record) = env
            .storage()
            .persistent()
            .get::<_, KycRecord>(&DataKey::Record(address.clone()))
        else {
            panic_with_error(&env, Error::RecordNotFound);
        };
        if record.status == ComplianceStatus::Suspended {
            adjust_suspended_count(&env, -1);
        }
        env.storage()
            .persistent()
            .remove(&DataKey::Record(address.clone()));
        // Removing a holder starts a new compliance relationship if they are
        // later approved again. Do not let the old holding-period clock carry
        // over to that new relationship.
        env.storage()
            .persistent()
            .remove(&DataKey::FirstAcquiredLedger(address.clone()));
        remove_from_allowlist(&env, &address);
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("removed"), address), ());
    }

    /// Core compliance check called by the asset-token contract on every
    /// transfer and mint.
    ///
    /// Returns `true` only when all three conditions hold:
    /// 1. `address` has a [`KycRecord`] with status `Approved`.
    /// 2. The record has not expired (`expires_at == 0`, or
    ///    `current_ledger < expires_at`).
    /// 3. The record's jurisdiction is not currently blocked.
    ///
    /// Expiry boundary semantics (issue #341): `expires_at` is **exclusive**.
    /// A record is valid up to ledger `expires_at - 1`; it lapses starting at
    /// ledger `expires_at` (i.e. `now >= expires_at` means expired).
    ///
    /// # Parameters
    /// - `address`: Address to check.
    ///
    /// # Authority
    /// None — anyone may call (typically the asset-token contract).
    ///
    /// # Errors
    /// None — returns `false` rather than panicking for any non-compliant case.
    ///
    /// # Events
    /// Emits topic `("expired", address)` with data `expires_at` when a
    /// record is found to have lapsed at check time, so indexers can track
    /// the expiry transition without polling.
    pub fn is_allowed(env: Env, address: Address) -> bool {
        let record: Option<KycRecord> = env
            .storage()
            .persistent()
            .get(&DataKey::Record(address.clone()));
        let record = match record {
            Some(r) => r,
            None => return false,
        };
        if record.status != ComplianceStatus::Approved {
            return false;
        }
        let now = env.ledger().sequence();
        // Boundary semantics (issue #341): `expires_at` is exclusive. A record
        // is still valid at `expires_at - 1`, and lapses starting exactly at
        // ledger `expires_at` (i.e. `now >= expires_at` is expired, not
        // `now > expires_at`). This matches `add_to_allowlist`, which already
        // rejects `expires_at <= now` as already-expired at creation time.
        if record.expires_at != 0 && now >= record.expires_at {
            // Emit an expiry event so indexers can track the transition (issue #21).
            env.events()
                .publish((symbol_short!("expired"), address), record.expires_at);
            return false;
        }
        if env
            .storage()
            .persistent()
            .get(&DataKey::Blocked(record.jurisdiction.clone()))
            .unwrap_or(false)
        {
            return false;
        }
        // Minimum holding period check (issue #454).
        // If a holding period has been set for this address, verify that
        // enough ledgers have elapsed since the first recorded acquisition.
        // Burning tokens (address == zero / the contract itself) should always
        // be permitted; we cannot detect that case from inside the compliance
        // contract, so we rely on the caller not registering a holding period
        // for the burn address. If no `FirstAcquiredLedger` entry exists we
        // fail-open (treat the period as satisfied) so existing holders whose
        // acquisition was never recorded are not inadvertently locked out.
        // The period is the holder's own override if set, else the one
        // configured for the holder's jurisdiction (issue #907).
        if let Some(min_ledgers) = effective_holding_period(&env, &address, &record.jurisdiction) {
            if min_ledgers > 0 {
                if let Some(first_acquired) = env
                    .storage()
                    .persistent()
                    .get::<DataKey, u64>(&DataKey::FirstAcquiredLedger(address.clone()))
                {
                    let unlock_at = first_acquired.saturating_add(min_ledgers);
                    if (now as u64) < unlock_at {
                        env.events().publish(
                            (symbol_short!("hldfail"), address),
                            (first_acquired, min_ledgers, now as u64),
                        );
                        return false;
                    }
                }
                // No acquisition record → fail-open (see comment above).
            }
        }
        true
    }

    /// Fetch the raw KYC record for an address, if any.
    ///
    /// Returns `None` when the address has never been submitted for KYC.
    /// Use [`Self::status_of`] for a lighter-weight status-only query.
    ///
    /// # Parameters
    /// - `address`: Address to look up.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_record(env: Env, address: Address) -> Option<KycRecord> {
        env.storage().persistent().get(&DataKey::Record(address))
    }

    /// Approval status of an address, distinguishing "never submitted for KYC"
    /// from every recorded state (issue #183).
    ///
    /// Mapping:
    /// - `None` — the address has no KYC record at all (never seen).
    /// - `Some(Approved)` — currently on the allowlist. Note this does not by
    ///   itself mean `is_allowed` returns `true`: `is_allowed` additionally
    ///   checks expiry and jurisdiction blocks, neither of which changes the
    ///   stored status.
    /// - `Some(Pending)` / `Some(Rejected)` — deprecated legacy variants kept
    ///   only for ABI stability. The current contract never writes them, and
    ///   no public method can create them. Callers should treat them as
    ///   unreachable / unsupported values.
    /// - `Some(Suspended)` — was approved, then suspended via [`Self::suspend`].
    ///
    /// # Parameters
    /// - `address`: Address to query.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn status_of(env: Env, address: Address) -> Option<ComplianceStatus> {
        Self::get_record(env, address).map(|r| r.status)
    }

    /// [`Self::status_of`] for many addresses in one call (issue #911), e.g.
    /// to screen a holder list before a distribution.
    ///
    /// Returns one entry per input address, in input order, with the same
    /// meaning as `status_of`: `None` for an address never seen. Duplicates
    /// are allowed and answered each time. Like `status_of`, this reports the
    /// stored status only; it does not apply expiry, jurisdiction blocks or
    /// holding periods. Use `is_allowed` for the transfer decision.
    ///
    /// # Parameters
    /// - `addresses`: Up to [`MAX_BULK_STATUS`] (50) addresses. An empty list
    ///   returns an empty list.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::BatchTooLarge`] — more than `MAX_BULK_STATUS` addresses.
    ///
    /// # Events
    /// None.
    pub fn bulk_status_of(env: Env, addresses: Vec<Address>) -> Vec<Option<ComplianceStatus>> {
        if addresses.len() > MAX_BULK_STATUS {
            panic_with_error(&env, Error::BatchTooLarge);
        }
        let mut out = Vec::new(&env);
        for address in addresses.iter() {
            let record: Option<KycRecord> =
                env.storage().persistent().get(&DataKey::Record(address));
            out.push_back(record.map(|r| r.status));
        }
        out
    }

    /// Return every address currently on the allowlist.
    ///
    /// Iterates all allocated pages, skipping absent or empty pages so that
    /// pages emptied by heavy `remove` churn are not charged to callers
    /// (issue #306). Includes suspended addresses (their page slot is
    /// preserved by [`Self::suspend`]).
    ///
    /// # Unbounded cost (issue #676)
    ///
    /// This function transfers the **entire** allowlist in a single call, so
    /// its CPU-instruction, memory and ledger-read cost grows linearly with
    /// the number of addresses on the list. Once the allowlist grows large
    /// enough, a single invocation can exceed Soroban's per-transaction
    /// resource and fee limits, making this call unusable (effectively
    /// DoS-ing callers that rely on it).
    ///
    /// Callers should prefer the paginated alternatives:
    /// - [`Self::get_allowlist_page`] to read the list in bounded chunks, and
    /// - [`Self::get_allowlist_count`] to learn the list size in O(1).
    ///
    /// As a hard guard, this function refuses to execute when the allowlist
    /// holds more than [`MAX_ALLOWLIST_RETURN`] addresses: it panics with a
    /// clear message directing callers to paginate instead. Lists at or below
    /// that size behave exactly as before.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// Panics (with a message pointing at [`Self::get_allowlist_page`]) when
    /// the allowlist exceeds [`MAX_ALLOWLIST_RETURN`] addresses.
    ///
    /// # Events
    /// None.
    pub fn get_allowlist(env: Env) -> Vec<Address> {
        let count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::AllowlistCount)
            .unwrap_or(0u32);
        if count > MAX_ALLOWLIST_RETURN {
            panic!(
                "get_allowlist: allowlist exceeds MAX_ALLOWLIST_RETURN; use get_allowlist_page"
            );
        }
        let mut all = Vec::new(&env);
        let (current_page, _) = allowlist_meta(&env);
        for page_idx in 0..=current_page {
            let page: Option<Vec<Address>> = env
                .storage()
                .persistent()
                .get(&DataKey::AllowlistPage(page_idx));
            let page = match page {
                Some(p) if !p.is_empty() => p,
                _ => continue,
            };
            for a in page.iter() {
                all.push_back(a);
            }
        }
        all
    }

    /// Number of addresses currently on the allowlist, in O(1).
    ///
    /// Backed by a maintained counter rather than walking the allowlist
    /// pages.  The counter is incremented when a brand-new address is
    /// appended and decremented when an address is removed.  [`Self::suspend`]
    /// only flips `KycRecord::status` — the address's page membership (and
    /// thus this counter) is untouched, so suspended addresses are still
    /// counted.
    ///
    /// ## Empty / zero-count behaviour
    ///
    /// When the `AllowlistCount` key is absent from instance storage (i.e. on
    /// a freshly initialised contract or after every address has been removed)
    /// the method returns `0` via `unwrap_or(0)`.  It never panics, regardless
    /// of how many (or few) addresses are present.
    ///
    /// ## Relationship to compliance status
    ///
    /// This counter reflects **page membership**, not the result of
    /// [`Self::is_allowed`].  Concretely:
    ///
    /// - **Suspended addresses** still hold a page slot and are included in
    ///   the count.  Callers that need only the number of *currently
    ///   transferable* holders must additionally filter by
    ///   [`Self::status_of`].
    /// - **Jurisdiction blocks** do not touch pages or the counter; blocking
    ///   every jurisdiction leaves the counter unchanged.
    /// - **Expired records** remain on a page until [`Self::prune_expired`] is
    ///   called; until then they are also included in the count.
    ///
    /// ## Resource cost
    ///
    /// The call reads a single instance-storage key and is O(1) regardless of
    /// allowlist size.  In benchmarks the CPU-instruction cost is the same
    /// whether the list is empty or has hundreds of entries, confirming that
    /// no page iteration occurs.  Both figures sit well within the Soroban
    /// per-transaction limits (100 M instructions / 40 MB memory as of SDK
    /// v22); see `test_get_allowlist_count_resource_cost_baseline` for the
    /// recorded numbers.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None — this is a pure read with no state change.
    pub fn get_allowlist_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get(&DataKey::AllowlistCount)
            .unwrap_or(0u32)
    }

    /// Page through the allowlist without transferring the whole list.
    ///
    /// `offset` is the number of addresses to skip from the start of the
    /// allowlist; `limit` is the maximum number of addresses to return.
    /// `limit` is **silently clamped** to [`MAX_ALLOWLIST_PAGE_SIZE`] (200),
    /// never rejected — passing `0` or a value above the maximum returns up to
    /// 200 addresses (#717). Clamping rather than erroring matches the
    /// registry's paginated getters. 200 is also the allowlist's storage page
    /// size, so a full page costs at most two ledger reads.  Passing
    /// an `offset` at or beyond the end of the list returns an empty `Vec`,
    /// which is how callers detect the final page.
    ///
    /// # Parameters
    /// - `offset`: Number of addresses to skip (0-based).
    /// - `limit`: Maximum number of addresses to return; clamped to
    ///   [`MAX_ALLOWLIST_PAGE_SIZE`].
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_allowlist_page(env: Env, offset: u32, limit: u32) -> Vec<Address> {
        let limit = if limit == 0 || limit > MAX_ALLOWLIST_PAGE_SIZE {
            MAX_ALLOWLIST_PAGE_SIZE
        } else {
            limit
        };
        let mut result = Vec::new(&env);
        let mut skipped: u32 = 0;
        let (current_page, _) = allowlist_meta(&env);
        for page_idx in 0..=current_page {
            if result.len() as u32 >= limit {
                break;
            }
            let page: Option<Vec<Address>> = env
                .storage()
                .persistent()
                .get(&DataKey::AllowlistPage(page_idx));
            let page = match page {
                Some(p) if !p.is_empty() => p,
                _ => continue,
            };
            for a in page.iter() {
                if skipped < offset {
                    skipped += 1;
                    continue;
                }
                if result.len() as u32 >= limit {
                    break;
                }
                result.push_back(a);
            }
        }
        result
    }

    /// Block an entire jurisdiction by ISO-3166-1 alpha-2 country code.
    ///
    /// Once blocked, any address whose KYC record carries that jurisdiction
    /// will fail [`Self::is_allowed`], even if the record itself is
    /// `Approved` and unexpired.  Idempotent: blocking an already-blocked
    /// jurisdiction does not emit a second event.
    ///
    /// # Semantics: immediate, retroactive, and non-destructive
    ///
    /// A block takes effect **immediately and retroactively** for every
    /// address already on the allowlist whose [`KycRecord::jurisdiction`]
    /// matches the blocked code — it is *not* limited to new entries. The
    /// block is evaluated by [`Self::is_allowed`] at check time (it reads the
    /// `Blocked` flag for the record's jurisdiction on every call), so the
    /// very next transfer or mint involving such a holder fails, with no
    /// additional per-holder write required.
    ///
    /// Existing KYC records are **not** modified or deleted by this call:
    /// their `status` stays `Approved`, their `verified_at`/`expires_at` are
    /// untouched, and they remain on the allowlist pages (so
    /// [`Self::get_allowlist`] and [`Self::get_allowlist_count`] still include
    /// them). Only the derived result of [`Self::is_allowed`] changes. This
    /// keeps the block fully reversible: [`Self::unblock_jurisdiction`]
    /// restores eligibility for those holders without re-approval, provided
    /// their record has not expired in the meantime.
    ///
    /// # Interaction with `add_to_allowlist` / `add_to_allowlist_batch`
    ///
    /// Adding an address whose jurisdiction is currently blocked is
    /// **permitted** and succeeds normally: the record is written, the
    /// address is appended to the allowlist, and the `approved` event is
    /// emitted. The new record is simply not transferable while the block
    /// remains in force, because [`Self::is_allowed`] rejects it. Neither
    /// add path checks the blocklist, so there is no ordering hazard between
    /// a batch allowlist operation and a concurrent `block_jurisdiction`:
    ///
    /// - *Block first, then add*: the added holders are recorded but
    ///   immediately non-transferable.
    /// - *Add first, then block*: the added holders become non-transferable
    ///   as soon as the block lands.
    ///
    /// Both orderings converge on the same observable state — records
    /// present, `is_allowed` returning `false` — so a block racing an
    /// in-flight batch cannot leave a holder in a jurisdiction that is
    /// blocked yet still transferable. See the regression tests
    /// `test_block_jurisdiction_after_allowlist_invalidates_holder` and
    /// `test_block_jurisdiction_before_allowlist_blocks_new_holder` in
    /// `test.rs` for both orderings.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `jurisdiction`: Two-letter ISO country code to block.  Normalized
    ///   (whitespace stripped, uppercased) before storage.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidJurisdiction`] — not a valid two-letter alpha code.
    ///
    /// # Events
    /// Emits topic `("blockjur",)` with data `jurisdiction`.
    pub fn block_jurisdiction(env: Env, admin: Address, jurisdiction: String) {
        require_admin(&env, &admin);
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        let already_blocked: bool = env
            .storage()
            .persistent()
            .get(&DataKey::Blocked(jurisdiction.clone()))
            .unwrap_or(false);
        env.storage()
            .persistent()
            .set(&DataKey::Blocked(jurisdiction.clone()), &true);
        if !already_blocked {
            let mut list = blocked_list(&env);
            list.push_back(jurisdiction.clone());
            env.storage().instance().set(&DataKey::BlockedList, &list);
        }
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("blockjur"),), jurisdiction);
    }

    /// Un-block a previously blocked jurisdiction.
    ///
    /// Removes the jurisdiction from the blocked set and from the ordered
    /// blocked-jurisdiction list.  Idempotent: calling on a jurisdiction that
    /// is not blocked succeeds silently.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `jurisdiction`: Two-letter ISO country code to unblock.  Normalized
    ///   before the lookup.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidJurisdiction`] — not a valid two-letter alpha code.
    ///
    /// # Events
    /// Emits topic `("unblkjur",)` with data `jurisdiction`.
    pub fn unblock_jurisdiction(env: Env, admin: Address, jurisdiction: String) {
        require_admin(&env, &admin);
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        env.storage()
            .persistent()
            .remove(&DataKey::Blocked(jurisdiction.clone()));
        let list = blocked_list(&env);
        let mut next = Vec::new(&env);
        for j in list.iter() {
            if j != jurisdiction {
                next.push_back(j);
            }
        }
        env.storage().instance().set(&DataKey::BlockedList, &next);
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("unblkjur"),), jurisdiction);
    }

    /// Set a graduated holding cap for a jurisdiction (issue #737).
    ///
    /// `max_bps` is the maximum share of an asset's total supply that holders
    /// in this jurisdiction may collectively hold, in basis points
    /// (`10_000` = 100%). `0` forbids holding any supply; passing `None`
    /// removes a previously configured cap. The asset token consults this
    /// value when checking a transfer or mint that increases the jurisdiction's
    /// aggregate holdings; binary `block_jurisdiction` remains independent.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::Unauthorized`] — `admin` is not the stored admin.
    /// - [`Error::InvalidJurisdiction`] — not a two-letter alpha code.
    /// - [`Error::InvalidCap`] — `max_bps` > 10_000.
    ///
    /// # Events
    /// Emits topic `("jurcap", jurisdiction)` with data `max_bps`
    /// (`None` when cleared).
    pub fn set_jurisdiction_cap(
        env: Env,
        admin: Address,
        jurisdiction: String,
        max_bps: Option<u32>,
    ) {
        require_admin(&env, &admin);
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        let key = DataKey::JurisdictionCap(jurisdiction.clone());
        if let Some(bps) = max_bps {
            if bps > 10_000 {
                panic_with_error(&env, Error::InvalidCap);
            }
            env.storage().persistent().set(&key, &bps);
        } else {
            env.storage().persistent().remove(&key);
        }
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("jurcap"), jurisdiction), max_bps);
    }

    /// Returns the configured cap in basis points, or `None` if uncapped.
    pub fn get_jurisdiction_cap(env: Env, jurisdiction: String) -> Option<u32> {
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        env.storage()
            .persistent()
            .get(&DataKey::JurisdictionCap(jurisdiction))
    }

    /// Returns the canonical jurisdiction of an approved address, if known.
    ///
    /// Used by the asset token to classify holders when enforcing a
    /// jurisdiction cap; exposes only the jurisdiction, never the full KYC
    /// record.
    /// Everything `asset-token::transfer` asks compliance, in one call (#721):
    /// `(is_allowed(from), is_allowed(to), same_jurisdiction)`.
    pub fn check_transfer(env: Env, from: Address, to: Address) -> (bool, bool, bool) {
        let from_ok = Self::is_allowed(env.clone(), from.clone());
        let to_ok = Self::is_allowed(env.clone(), to.clone());
        let same = Self::get_jurisdiction(env.clone(), from) == Self::get_jurisdiction(env, to);
        (from_ok, to_ok, same)
    }

    pub fn get_jurisdiction(env: Env, address: Address) -> Option<String> {
        Self::get_record(env, address).map(|record| record.jurisdiction)
    }

    /// Returns `true` if the given jurisdiction is currently blocked.
    ///
    /// The `jurisdiction` is normalized before the lookup, so `"us"` and
    /// `"US"` are treated identically.
    ///
    /// # Parameters
    /// - `jurisdiction`: Two-letter ISO country code to query.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::InvalidJurisdiction`] — not a valid two-letter alpha code.
    ///
    /// # Events
    /// None.
    pub fn is_jurisdiction_blocked(env: Env, jurisdiction: String) -> bool {
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        env.storage()
            .persistent()
            .get(&DataKey::Blocked(jurisdiction))
            .unwrap_or(false)
    }

    /// Returns the ordered list of every jurisdiction currently blocked.
    ///
    /// The list is maintained in insertion order (earliest block first) and
    /// is kept in sync with the individual `Blocked(String)` flags, so
    /// callers read the authoritative set directly rather than inferring it
    /// from the absence of approved addresses.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_blocked_jurisdictions(env: Env) -> Vec<String> {
        blocked_list(&env)
    }

    /// Compliance-program health snapshot in one call (issue #917): allowlist
    /// size, how many of those are suspended or not, and how many
    /// jurisdictions are blocked.
    ///
    /// Every figure is a stored counter or list length, so the cost does not
    /// grow with the allowlist.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_compliance_summary(env: Env) -> ComplianceSummary {
        let allowlist_count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::AllowlistCount)
            .unwrap_or(0);
        let suspended_count: u32 = env
            .storage()
            .instance()
            .get(&DataKey::SuspendedCount)
            .unwrap_or(0);
        ComplianceSummary {
            allowlist_count,
            allowed_count: allowlist_count.saturating_sub(suspended_count),
            suspended_count,
            blocked_jurisdiction_count: blocked_list(&env).len(),
        }
    }

    /// Prune expired records from the allowlist. Admin only (issue #21).
    ///
    /// Removes expired entries from persistent storage and the allowlist page
    /// so indexers and [`Self::get_allowlist`] no longer count them as
    /// Approved.
    ///
    /// `max_records` bounds how many individual allowlist entries this call
    /// will inspect before returning (issue #333), so a large allowlist can
    /// be pruned incrementally across several transactions.  Passing `0` means
    /// "no bound" — scan everything, preserving prior behaviour for small
    /// allowlists.  The return value is the number of entries left unexamined
    /// once the bound is hit; callers should invoke again until the return
    /// value is `0`, which indicates a full pass completed.
    ///
    /// Only absent or already-empty pages are skipped to keep cost
    /// proportional to live pages, not historical page count (issue #306).
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `max_records`: Maximum number of allowlist entries to inspect.
    ///   `0` means inspect all.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    ///
    /// # Events
    /// Emits topic `("expired", address)` with data `expires_at` for each
    /// record pruned.
    pub fn prune_expired(env: Env, admin: Address, max_records: u32) -> u32 {
        require_admin(&env, &admin);
        let now = env.ledger().sequence();
        let (current_page, _) = allowlist_meta(&env);
        let mut examined: u32 = 0;
        for page_idx in 0..=current_page {
            let page: Option<Vec<Address>> = env
                .storage()
                .persistent()
                .get(&DataKey::AllowlistPage(page_idx));
            let page = match page {
                Some(p) if !p.is_empty() => p,
                _ => continue,
            };
            let mut next = Vec::new(&env);
            let mut changed = false;
            let mut stopped_early = false;
            let mut unexamined_in_page: u32 = 0;
            for addr in page.iter() {
                if max_records != 0 && examined >= max_records {
                    // Bound reached: keep this and every remaining entry in
                    // the page untouched, to be examined on a later call.
                    next.push_back(addr);
                    stopped_early = true;
                    unexamined_in_page += 1;
                    continue;
                }
                examined += 1;
                let record: Option<KycRecord> = env
                    .storage()
                    .persistent()
                    .get(&DataKey::Record(addr.clone()));
                let keep = match record {
                    Some(ref r) => {
                        if r.expires_at != 0 && now >= r.expires_at {
                            env.storage()
                                .persistent()
                                .remove(&DataKey::Record(addr.clone()));
                            env.storage()
                                .persistent()
                                .remove(&DataKey::AllowlistPageOf(addr.clone()));
                            env.events()
                                .publish((symbol_short!("expired"), addr.clone()), r.expires_at);
                            if r.status == ComplianceStatus::Suspended {
                                adjust_suspended_count(&env, -1);
                            }
                            false
                        } else {
                            true
                        }
                    }
                    None => false,
                };
                if keep {
                    next.push_back(addr);
                } else {
                    changed = true;
                }
            }
            if changed {
                // Every dropped entry was counted in `AllowlistCount` when it
                // was appended; without this the count kept including pruned
                // addresses (issue #917).
                let dropped = page.len() - next.len();
                let count: u32 = env
                    .storage()
                    .instance()
                    .get(&DataKey::AllowlistCount)
                    .unwrap_or(0u32);
                env.storage()
                    .instance()
                    .set(&DataKey::AllowlistCount, &count.saturating_sub(dropped));
                env.storage()
                    .persistent()
                    .set(&DataKey::AllowlistPage(page_idx), &next);
            }
            if stopped_early {
                // Entries left unexamined in this page, plus every entry on
                // pages not yet visited at all.
                let mut total_remaining = unexamined_in_page;
                for later_idx in (page_idx + 1)..=current_page {
                    let later: Option<Vec<Address>> = env
                        .storage()
                        .persistent()
                        .get(&DataKey::AllowlistPage(later_idx));
                    if let Some(p) = later {
                        total_remaining += p.len();
                    }
                }
                bump_instance(&env);
                return total_remaining;
            }
        }
        bump_instance(&env);
        0
    }

    /// Returns the configured admin address.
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
    pub fn get_admin(env: Env) -> Address {
        // Admin is the single most security-critical key in this contract: if
        // its instance entry lapses, every privileged entry point becomes
        // unusable. Bump on read as well as on every privileged write so that
        // read-only traffic (e.g. an indexer polling `get_admin`) keeps the
        // admin-critical instance entry alive (issue #673).
        bump_instance(&env);
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error(&env, Error::NotInitialized))
    }

    /// Propose a new admin. The role does not transfer until `new_admin` calls
    /// [`Self::accept_admin`] (issue #4).
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
    ///
    /// The two-step handover makes a mistyped `new_admin` harmless — re-propose
    /// or cancel — rather than permanently bricking administration in a single
    /// call.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `new_admin`: Address being nominated as successor.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// The proposal expires [`ADMIN_PROPOSAL_TTL_LEDGERS`] ledgers after it
    /// is made (issue #671): after that, [`Self::accept_admin`] rejects it
    /// with [`Error::AdminProposalExpired`] and the current admin must
    /// re-propose. Re-proposing always restarts the window.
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
    /// Emits topic `("proposed", admin)` with data `new_admin`.
    pub fn propose_admin(env: Env, admin: Address, new_admin: Address) {
        require_admin(&env, &admin);
        env.storage()
            .instance()
            .set(&DataKey::PendingAdmin, &new_admin);
        env.storage()
            .instance()
            .set(&DataKey::PendingAdminLedger, &env.ledger().sequence());
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("proposed"), admin), new_admin);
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
        require_admin(&env, &admin);
        if !env.storage().instance().has(&DataKey::PendingAdmin) {
            panic_with_error(&env, Error::NoPendingAdmin);
        }
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.storage()
            .instance()
            .remove(&DataKey::PendingAdminLedger);
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("cancelled"), admin), ());
    }

    /// Accept a pending admin proposal and complete the handover.
    ///
    /// Must be called by the proposed successor (`new_admin`); the role only
    /// ever moves here, never in [`Self::propose_admin`] (issue #4).
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
    ///
    /// Emits `set_admin` carrying both the previous and new admin so
    /// off-chain indexers can observe this security-critical transition
    /// (issue #2).
    ///
    /// # Parameters
    /// - `new_admin`: The address accepting the admin role.  Must match the
    ///   pending proposal and must sign the transaction.
    ///
    /// # Authority
    /// `new_admin` must sign the transaction (`new_admin.require_auth()`).
    ///
    /// The proposal must still be within its expiry window (issue #671): a
    /// proposal made at ledger `L` is acceptable while
    /// `current_ledger < L + ADMIN_PROPOSAL_TTL_LEDGERS`. Once expired, the
    /// stale proposal is cleared and the call fails with
    /// [`Error::AdminProposalExpired`]; the current admin must re-propose.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::NoPendingAdmin`] — no proposal is currently in flight.
    /// - [`Error::Unauthorized`] — `new_admin` does not match the pending
    ///   proposal.
    /// - [`Error::AdminProposalExpired`] — the proposal's expiry window has
    ///   elapsed.
    ///
    /// # Events
    /// Emits topic `("set_admin", old_admin)` with data `new_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) {
        new_admin.require_auth();
        let pending: Address = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdmin)
            .unwrap_or_else(|| panic_with_error(&env, Error::NoPendingAdmin));
        if pending != new_admin {
            panic_with_error(&env, Error::Unauthorized);
        }
        let proposed_at: u32 = env
            .storage()
            .instance()
            .get(&DataKey::PendingAdminLedger)
            .unwrap_or(0);
        let now = env.ledger().sequence();
        if now >= proposed_at.saturating_add(ADMIN_PROPOSAL_TTL_LEDGERS) {
            // Clear the stale proposal so it can never be accepted later.
            env.storage().instance().remove(&DataKey::PendingAdmin);
            env.storage()
                .instance()
                .remove(&DataKey::PendingAdminLedger);
            bump_instance(&env);
            panic_with_error(&env, Error::AdminProposalExpired);
        }
        let old_admin: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_with_error(&env, Error::NotInitialized));
        env.storage().instance().set(&DataKey::Admin, &new_admin);
        env.storage().instance().remove(&DataKey::PendingAdmin);
        env.storage()
            .instance()
            .remove(&DataKey::PendingAdminLedger);
        bump_instance(&env);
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
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_pending_admin(env: Env) -> Option<Address> {
        // `PendingAdmin` lives in the same instance entry as `Admin`, so a
        // read here must extend the same TTL window; otherwise an in-flight
        // handover proposal could silently vanish and `accept_admin` would
        // fail with `NoPendingAdmin` (issue #673).
        bump_instance(&env);
        env.storage().instance().get(&DataKey::PendingAdmin)
    }

    /// Returns the ledger sequence at which the pending admin proposal was
    /// made, if any (issue #671).
    ///
    /// Together with [`ADMIN_PROPOSAL_TTL_LEDGERS`] this lets off-chain
    /// tooling compute when a proposal stops being acceptable.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_pending_admin_ledger(env: Env) -> Option<u32> {
        env.storage().instance().get(&DataKey::PendingAdminLedger)
    }

    // ---- minimum holding period (issue #454) ----

    /// Set (or clear) a minimum holding period for `holder`.
    ///
    /// `min_ledgers = 0` removes the requirement entirely. Any positive
    /// value means the holder must wait at least `min_ledgers` ledger
    /// sequences after their first token acquisition before they are
    /// permitted to transfer. The clock starts when `record_acquisition` is
    /// first called for the holder; subsequent top-ups do not reset it.
    ///
    /// Admin only.
    ///
    /// # Events
    /// Emits topic `("minhld", holder)` with data `min_ledgers` on **every**
    /// state change: both when a positive period is set/overwritten and when
    /// `min_ledgers == 0` clears an existing requirement. The event is
    /// published once, after the storage write/remove, so indexers can
    /// reconstruct the current holding-period configuration without polling
    /// raw storage.
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction
    /// (`admin.require_auth()`). Any other caller — including one that signs
    /// the transaction but is not the stored admin — is rejected with
    /// [`Error::Unauthorized`]. This entry point is **not** open to arbitrary
    /// callers (issue #516).
    ///
    /// # Zero input (issue #517)
    /// `min_ledgers = 0` is deliberately accepted and means "no minimum
    /// holding period": the stored requirement for `holder` is removed
    /// entirely (rather than stored as a zero value), so
    /// [`Self::get_min_holding_period`] returns `None` afterwards and
    /// [`Self::is_allowed`] imposes no holding-period check. The `minhld`
    /// event is still emitted with `min_ledgers = 0` so indexers observe the
    /// clearing. This is intentional, not an accidental side effect.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    ///
    /// # Events
    /// Emits topic `("minhld", holder)` with data `min_ledgers`.
    pub fn set_min_holding_period(env: Env, admin: Address, holder: Address, min_ledgers: u64) {
        require_admin(&env, &admin);
        let key = DataKey::MinHoldingPeriod(holder.clone());
        if min_ledgers == 0 {
            env.storage().persistent().remove(&key);
        } else {
            env.storage().persistent().set(&key, &min_ledgers);
            env.storage().persistent().extend_ttl(
                &key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
        }
        bump_instance(&env);
        // Published outside the set/remove branches so both paths emit.
        env.events()
            .publish((symbol_short!("minhld"), holder), min_ledgers);
    }

    /// Record the ledger sequence at which `holder` first acquired tokens.
    ///
    /// This is intended to be called by the asset-token contract (or any
    /// privileged caller the admin authorises) immediately after a mint or
    /// transfer that delivers tokens to `holder` for the first time. If a
    /// `FirstAcquiredLedger` entry already exists for this holder it is left
    /// untouched — the clock always starts at the *earliest* acquisition so
    /// that a top-up does not restart the lock-up window.
    ///
    /// Callers that only want `is_allowed` to enforce the holding period
    /// must call this before the first transfer *out* by the holder is
    /// attempted; if the record is absent, `is_allowed` treats the holding
    /// period as already satisfied (fail-open for backwards compatibility).
    ///
    /// # Events
    ///
    /// Emits `acquired` with `(holder, ledger)` on the **first call only**
    /// — the call that actually writes `FirstAcquiredLedger`. A repeat
    /// (idempotent) call makes no state change and emits no event, so
    /// indexers are not fed duplicate acquisition records (issue #523).
    ///
    /// # Minimal / zero-input behaviour (issue #522)
    ///
    /// This function takes only `(admin, holder)` — there is no amount or
    /// list parameter. The minimal input is a freshly generated address
    /// with no prior state in this contract (no `FirstAcquiredLedger` entry,
    /// no KYC record, no holding period). Calling it with such an address
    /// succeeds unconditionally: it records the current ledger and emits
    /// the `acquired` event. There is no minimum-balance or
    /// pre-existing-record requirement — the function is deliberately
    /// designed to be called for any address the admin authorises,
    /// regardless of prior history.
    ///
    /// Admin only.
    ///
    /// Errors: `Unauthorized (#5)`, `NotInitialized (#2)`.
    pub fn record_acquisition(env: Env, admin: Address, holder: Address) {
        require_admin(&env, &admin);
        let key = DataKey::FirstAcquiredLedger(holder.clone());
        if !env.storage().persistent().has(&key) {
            let now = env.ledger().sequence();
            env.storage().persistent().set(&key, &(now as u64));
            env.storage().persistent().extend_ttl(
                &key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
            env.events()
                .publish((symbol_short!("acquired"), holder), now as u64);
        }
        bump_instance(&env);
    }

    /// Return the minimum holding period (in ledgers) for `holder`, if any.
    ///
    /// Returns `None` when no holding period has been set for this address.
    pub fn get_min_holding_period(env: Env, holder: Address) -> Option<u64> {
        let key = DataKey::MinHoldingPeriod(holder);
        let value: Option<u64> = env.storage().persistent().get(&key);
        if value.is_some() {
            // Persistent entries are not covered by `bump_instance`; extend
            // the entry's own TTL on read so an actively queried holding
            // period never lapses (issue #673).
            env.storage().persistent().extend_ttl(
                &key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
        }
        value
    }

    /// Return the ledger sequence at which `holder` first acquired tokens,
    /// if that has been recorded via `record_acquisition`.
    ///
    /// The value is write-once: later calls to `record_acquisition` for the
    /// same holder (e.g. a top-up transfer) do not overwrite it, so the
    /// returned ledger is always the earliest acquisition.
    pub fn get_first_acquired_ledger(env: Env, holder: Address) -> Option<u64> {
        let key = DataKey::FirstAcquiredLedger(holder);
        let value: Option<u64> = env.storage().persistent().get(&key);
        if value.is_some() {
            // Same rationale as `get_min_holding_period`: keep the
            // acquisition clock alive while it is being read (issue #673).
            env.storage().persistent().extend_ttl(
                &key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
        }
        value
    }

    /// Set (or clear) the minimum holding period for a jurisdiction
    /// (issue #907). Admin only.
    ///
    /// Applies to every holder whose KYC record is in `jurisdiction` and who
    /// has no per-holder period of their own: a value set with
    /// [`Self::set_min_holding_period`] always takes precedence, whether it
    /// is shorter or longer.  This lets, for example, Reg D and Reg S holders
    /// carry different lock-ups without configuring every holder.
    /// `min_ledgers = 0` removes the jurisdiction's requirement.  The clock is
    /// the same `record_acquisition` ledger used by the per-holder period.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `jurisdiction`: ISO-3166-1 alpha-2 code; normalized like
    ///   [`Self::block_jurisdiction`] (case-insensitive).
    /// - `min_ledgers`: Minimum ledgers after first acquisition; `0` clears.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::InvalidJurisdiction`] — `jurisdiction` is not two letters.
    ///
    /// # Events
    /// Emits topic `("jurhld", jurisdiction)` with data `min_ledgers`, also
    /// when clearing.
    pub fn set_jurisdiction_holding_period(
        env: Env,
        admin: Address,
        jurisdiction: String,
        min_ledgers: u64,
    ) {
        require_admin(&env, &admin);
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        let key = DataKey::JurisdictionHoldingPeriod(jurisdiction.clone());
        if min_ledgers == 0 {
            env.storage().persistent().remove(&key);
        } else {
            env.storage().persistent().set(&key, &min_ledgers);
            env.storage().persistent().extend_ttl(
                &key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
        }
        bump_instance(&env);
        env.events()
            .publish((symbol_short!("jurhld"), jurisdiction), min_ledgers);
    }

    /// The minimum holding period configured for a jurisdiction, if any
    /// (issue #907).  `jurisdiction` is normalized as on the setter.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::InvalidJurisdiction`] — `jurisdiction` is not two letters.
    pub fn get_jurisdiction_holding_period(env: Env, jurisdiction: String) -> Option<u64> {
        let jurisdiction = normalize_jurisdiction(&env, &jurisdiction);
        jurisdiction_holding_period(&env, &jurisdiction)
    }

    /// The holding period that applies to `holder` (issue #907): their own
    /// period if set, otherwise their KYC jurisdiction's, otherwise `None`.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    pub fn get_effective_holding_period(env: Env, holder: Address) -> Option<u64> {
        let jurisdiction = env
            .storage()
            .persistent()
            .get::<_, KycRecord>(&DataKey::Record(holder.clone()))
            .map(|record| record.jurisdiction);
        match jurisdiction {
            Some(jurisdiction) => effective_holding_period(&env, &holder, &jurisdiction),
            None => Self::get_min_holding_period(env, holder),
        }
    }
}

#[cfg(test)]
mod test_ttl_audit {
    //! TTL audit coverage for admin-critical keys (issue #673).
    //!
    //! Verifies that the admin-critical instance entry (which holds `Admin`,
    //! `PendingAdmin`, `AllowlistCount` and `BlockedList`) survives the
    //! documented TTL window when the contract is only touched by privileged
    //! calls and by the admin getters, and that the persistent holding-period
    //! keys are extended on read.

    use super::*;
    use soroban_sdk::testutils::Ledger as _;
    use soroban_sdk::{Env, String};

    fn setup() -> (Env, ComplianceContractClient<'static>, Address) {
        let env = Env::default();
        env.mock_all_auths();
        let contract_id = env.register(ComplianceContract, ());
        let client = ComplianceContractClient::new(&env, &contract_id);
        let admin = Address::generate(&env);
        client.initialize(&admin);
        // Leak the env so the returned client can borrow it for the test body.
        let env: &'static Env = Box::leak(Box::new(env));
        let client = ComplianceContractClient::new(env, &contract_id);
        (env.clone(), client, admin)
    }

    #[test]
    fn admin_survives_ttl_window_via_privileged_calls() {
        let (env, client, admin) = setup();

        // Advance close to the bump amount, then exercise a privileged call
        // that must re-extend the instance entry.
        env.ledger()
            .set_sequence_number(INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
        let new_admin = Address::generate(&env);
        client.propose_admin(&admin, &new_admin);
        assert_eq!(client.get_pending_admin(), Some(new_admin.clone()));

        // Another full window later the admin and pending proposal must still
        // be readable — the privileged call above bumped the TTL.
        env.ledger()
            .set_sequence_number(2 * INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
        assert_eq!(client.get_admin(), admin);
        assert_eq!(client.get_pending_admin(), Some(new_admin.clone()));

        // Completing the handover must also keep the entry alive.
        client.accept_admin(&new_admin);
        env.ledger()
            .set_sequence_number(3 * INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
        assert_eq!(client.get_admin(), new_admin);
        assert_eq!(client.get_pending_admin(), None);
    }

    #[test]
    fn admin_survives_ttl_window_via_reads() {
        let (env, client, admin) = setup();

        // Repeated read-only traffic alone must keep the admin entry alive.
        for window in 1..=3u32 {
            env.ledger()
                .set_sequence_number(window * INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
            assert_eq!(client.get_admin(), admin);
        }
    }

    #[test]
    fn holding_period_keys_extended_on_read() {
        let (env, client, admin) = setup();
        let holder = Address::generate(&env);

        client.set_min_holding_period(&admin, &holder, &100u64);
        client.record_acquisition(&admin, &holder);

        // Read the persistent keys near the end of their window; the reads
        // themselves must extend the entries.
        env.ledger()
            .set_sequence_number(INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
        assert_eq!(client.get_min_holding_period(&holder), Some(100u64));
        assert!(client.get_first_acquired_ledger(&holder).is_some());

        env.ledger()
            .set_sequence_number(2 * INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
        assert_eq!(client.get_min_holding_period(&holder), Some(100u64));
        assert!(client.get_first_acquired_ledger(&holder).is_some());
    }

    #[test]
    fn jurisdiction_cap_and_blocked_list_survive_ttl_window() {
        let (env, client, admin) = setup();
        let us = String::from_str(&env, "US");

        client.block_jurisdiction(&admin, &us);
        client.set_jurisdiction_cap(&admin, &us, &Some(5_000u32));

        env.ledger()
            .set_sequence_number(2 * INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS);
        // `get_admin` bumps the instance entry holding `BlockedList`.
        assert_eq!(client.get_admin(), admin);
        assert!(client.is_jurisdiction_blocked(&us));
        assert_eq!(client.get_blocked_jurisdictions().len(), 1);
    }
}

#[cfg(test)]
mod test_bulk_status;
#[cfg(test)]
mod test;
#[cfg(test)]
mod test_jhaydeeee_jurisdiction_case;
#[cfg(test)]
mod test_check_transfer;
#[cfg(test)]
mod test_compliance_summary;

/// Move the stored suspended-record count by `delta` (issue #917).
fn adjust_suspended_count(env: &Env, delta: i32) {
    let count: u32 = env
        .storage()
        .instance()
        .get(&DataKey::SuspendedCount)
        .unwrap_or(0);
    let next = if delta < 0 {
        count.saturating_sub(delta.unsigned_abs())
    } else {
        count.saturating_add(delta as u32)
    };
    env.storage()
        .instance()
        .set(&DataKey::SuspendedCount, &next);
}
