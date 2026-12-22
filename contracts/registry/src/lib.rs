#![no_std]
#![warn(missing_docs)]
//! # Registry Contract
//!
//! A canonical, on-chain index of every tokenized asset on the platform. Each
//! issuer registers their asset-token contract here; the registry assigns a
//! monotonically increasing id and tracks issuer, type, valuation and active
//! status. It also reports total value locked (TVL) across active assets.

use asset_token::AssetMetadata;
use soroban_sdk::{
    contract, contractclient, contracterror, contractimpl, contracttype, symbol_short, Address,
    Env, String, Vec,
};
use rwa_common::validation::check_str as common_check_str;
mod makeem_version;

// NOTE: The `Ids` instance-storage key is retained in the enum only for
// forward-compatibility reads of contracts already deployed; it is no longer
// written. New registrations are enumerated via the monotonic Counter alone.

/// A single registered asset.
#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetEntry {
    /// Registry-assigned numeric id. Ids start at 1 and increase
    /// monotonically; they are never recycled, even after deactivation.
    pub id: u64,
    /// On-chain address of the asset-token contract for this asset.
    pub token_contract: Address,
    /// Address of the issuer that registered the asset.
    pub issuer: Address,
    /// Human-readable asset name (1..=[`MAX_NAME_LEN`] bytes).
    pub name: String,
    /// Canonical asset-type string (one of the values in `VALID_ASSET_TYPES`).
    pub asset_type: String,
    /// Valuation in USD cents.
    pub valuation: i128,
    /// Ledger sequence at registration.
    pub created_at: u32,
    /// Whether the asset is currently active. Deactivated assets are excluded
    /// from TVL and the active count but remain in the registry.
    pub active: bool,
}

/// Per-asset-type aggregate returned by
/// [`RegistryContract::get_type_summary`] (issue #905).
#[contracttype]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeSummary {
    /// Assets ever registered with this type, including deactivated ones.
    pub asset_count: u64,
    /// Currently active assets of this type.
    pub active_count: u64,
    /// Sum of the valuations of the active assets of this type, in USD cents.
    /// Summed over every type this equals [`RegistryContract::total_value_locked`].
    pub total_valuation: i128,
}

#[contracttype]
#[derive(Clone)]
enum DataKey {
    Admin,
    /// Address nominated by the current admin via `propose_admin`, pending
    /// acceptance via `accept_admin` (issue #4). Absent when there is no
    /// proposal in flight.
    PendingAdmin,
    Counter,
    Ids,
    /// Per-issuer running totals behind `get_issuer_summary` (issue #910).
    IssuerSummary(Address),
    Asset(u64),
    ActiveCount,
    IssuerIndex(Address),
    TypeIndex(String),
    TotalValuation,
    /// Running [`TypeSummary`] per asset type, maintained alongside
    /// `TotalValuation` (issue #905). Absent for a type registered before
    /// this key existed until `backfill_type_summary` is called for it.
    TypeSummary(String),
    /// Reverse index from token contract address to its registered asset id,
    /// used to reject double-registration of the same token contract
    /// (issue #308: duplicate registration would double-count in TVL).
    TokenContractIndex(Address),
    /// Optional price-oracle address allowed to call the scoped
    /// `update_valuation_from_oracle` entry point only (issue #736).
    Oracle,
}

/// Error codes returned by the registry contract.
#[contracterror]
#[derive(Clone, Debug, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Error {
    /// `initialize` was called on an already-initialized contract.
    AlreadyInitialized = 1,
    /// The contract has not been initialized yet.
    NotInitialized = 2,
    /// The caller is not authorized for the requested operation.
    Unauthorized = 3,
    /// No asset exists with the requested id.
    AssetNotFound = 4,
    /// A valuation was negative.
    InvalidValuation = 5,
    /// An arithmetic operation would overflow or underflow `i128`.
    Overflow = 6,
    /// An input failed validation (e.g. empty name, unknown asset type).
    InvalidInput = 7,
    /// `accept_admin` or `cancel_admin_proposal` called with no pending
    /// admin proposal on file (issue #4).
    NoPendingAdmin = 8,
    /// A token contract is already registered under a different asset id.
    DuplicateAsset = 9,
    /// No oracle has been configured for `update_valuation_from_oracle`.
    NoOracle = 10,
    /// A valuation update was attempted on a deactivated asset. Valuation
    /// changes on deactivated assets are rejected; reactivate the asset first
    /// with `reactivate_asset` if a change is intended.
    AssetDeactivated = 11,
}

const DAY_IN_LEDGERS: u32 = 17_280;
// See docs/storage-ttl-strategy.md for the policy and full extend_ttl inventory.
const INSTANCE_BUMP_AMOUNT: u32 = 30 * DAY_IN_LEDGERS;
const INSTANCE_LIFETIME_THRESHOLD: u32 = INSTANCE_BUMP_AMOUNT - DAY_IN_LEDGERS;

/// Maximum number of assets `get_all_assets` will return in a single call,
/// regardless of the requested `limit` (issue #310). Callers that need more
/// must page through with successive calls using the returned count to
/// compute the next `start_id`.
pub const MAX_PAGE_SIZE: u32 = 100;

/// Maximum number of entries returned by legacy unpaginated issuer/type
/// views. Callers needing more entries must use the corresponding `_page`
/// getter (issue #856).
pub const MAX_UNPAGINATED_VIEW_SIZE: u32 = MAX_PAGE_SIZE;

/// Maximum byte length for an asset name (issue #439).
///
/// Matches the cap enforced by the asset-token contract's `check_str` helper
/// so the two layers are consistent. The web wizard already limits the name
/// field to 64 characters in Step2AssetDetails; names containing multi-byte
/// UTF-8 characters count toward this limit by **bytes**, not code-points,
/// so a name consisting of 32 two-byte characters (e.g. é, ñ) reaches the
/// limit with only 32 visible glyphs.
pub const MAX_NAME_LEN: u32 = 64;

/// Maximum byte length for an `asset_type` string (issue #675).
///
/// The longest canonical type in `VALID_ASSET_TYPES` is `"real_estate"`
/// (11 bytes), so 32 bytes leaves ample headroom while still bounding the
/// storage and resource cost of the `TypeIndex` key and the stored entry.
/// `register_asset` rejects any `asset_type` outside `1..=MAX_ASSET_TYPE_LEN`
/// bytes with [`Error::InvalidInput`] before the allow-list check runs.
pub const MAX_ASSET_TYPE_LEN: u32 = 32;

/// Contract ABI/behavior version. Bump on any change to storage layout or
/// externally observable behavior so clients and the indexer can detect it.
pub const VERSION: u32 = 4;

/// Minimal client interface to an asset-token contract, used by the registry
/// to look up an asset's admin for authorization checks.
#[contractclient(name = "AssetClient")]
pub trait AssetInterface {
    /// Returns the asset-token contract's metadata, including its admin.
    fn get_metadata(env: Env) -> AssetMetadata;
}

/// The registry contract type. All entry points live in the
/// `#[contractimpl]` block below.
#[contract]
pub struct RegistryContract;

#[contractimpl]
impl RegistryContract {
    /// Returns the contract's ABI/behavior version number.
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
    /// privileged call and catching `Error::NotInitialized`. Reads only the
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

    /// Initialize the registry and set the first admin. Callable exactly once.
    ///
    /// # Parameters
    /// - `admin`: Address that will administer the registry.  Must authorize
    ///   the call.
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
            panic_err(&env, Error::AlreadyInitialized);
        }
        admin.require_auth();
        env.storage().instance().set(&DataKey::Admin, &admin);
        env.storage().instance().set(&DataKey::Counter, &0u64);
        env.storage().instance().set(&DataKey::ActiveCount, &0u64);
        env.storage()
            .instance()
            .set(&DataKey::TotalValuation, &0i128);
        bump(&env);
        env.events().publish((symbol_short!("init"),), admin);
    }

    /// Register a new tokenized asset and return its assigned id.
    ///
    /// `valuation` is copied into the registry entry and TVL at registration
    /// time.  It is independent from any valuation stored by the token
    /// contract: the registry has no callback or synchronization hook when a
    /// token updates its metadata valuation.  Divergence is therefore possible
    /// and callers must verify both records; use [`Self::update_valuation`]
    /// to bring the registry entry back in line.
    ///
    /// Duplicate registration of the same `token_contract` address is
    /// rejected (issue #308): re-registering an existing token would
    /// double-count its valuation in TVL.
    ///
    /// # Parameters
    /// - `issuer`: Address of the asset issuer.  Must authorize the call.
    /// - `token_contract`: On-chain address of the asset-token contract.  Must
    ///   not already be registered.
    /// - `name`: Human-readable name of the asset.  Must be non-empty and at
    ///   most [`MAX_NAME_LEN`] (64) bytes.
    /// - `asset_type`: Category from the allowed list (`"real_estate"`,
    ///   `"invoice"`, `"commodity"`, `"bond"`, `"equity"`, `"fund"`).
    ///   Case-sensitive, no leading/trailing whitespace.  Must be between 1
    ///   and [`MAX_ASSET_TYPE_LEN`] (32) bytes inclusive.
    /// - `valuation`: Initial USD-cent valuation.  Must be ≥ 0.
    ///
    /// # Authority
    /// `issuer` must sign the transaction (`issuer.require_auth()`).
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::InvalidValuation`] — `valuation` < 0.
    /// - [`Error::InvalidInput`] — `name` is empty or longer than
    ///   [`MAX_NAME_LEN`] bytes; `asset_type` is empty, longer than
    ///   [`MAX_ASSET_TYPE_LEN`] bytes, or not in the allowed list.
    /// - [`Error::DuplicateAsset`] — `token_contract` is already registered.
    /// - [`Error::Overflow`] — TVL would overflow `i128`.
    ///
    /// # Events
    /// Emits topic `("register", issuer)` with data `id`.
    ///
    /// # Example (illustrative — see `tests/` for a runnable version)
    ///
    /// ```text
    /// // Register a tokenised real-estate asset worth $500,000 (in USD cents: 50_000_000_00).
    /// // Returns the new numeric asset id.
    /// let asset_id = client.register_asset(
    ///     &issuer,
    ///     &token_contract,
    ///     &String::from_str(&env, "Downtown Office Building"),
    ///     &String::from_str(&env, "real_estate"),
    ///     &5_000_000_000_i128, // USD cents
    /// );
    /// ```
    pub fn register_asset(
        env: Env,
        issuer: Address,
        token_contract: Address,
        name: String,
        asset_type: String,
        valuation: i128,
    ) -> u64 {
        Self::assert_init(&env);
        issuer.require_auth();
        if valuation < 0 {
            panic_err(&env, Error::InvalidValuation);
        }
        // Require non-empty name within MAX_NAME_LEN bytes (issues #48 / #439 / #765).
        // Delegates to the shared rwa-common guard so the cap stays consistent
        // with the asset-token contract automatically.
        common_check_str(&env, &name, 1, MAX_NAME_LEN, Error::InvalidInput);
        // Bound asset_type before the allow-list check (issue #675): an
        // unbounded string would bloat the stored entry and the TypeIndex key,
        // enabling storage-spam DoS. The allow-list check below already
        // rejects anything that is not a canonical type, but the explicit
        // length cap keeps the guard independent of that list.
        common_check_str(
            &env,
            &asset_type,
            1,
            MAX_ASSET_TYPE_LEN,
            Error::InvalidInput,
        );
        validate_asset_type(&env, &asset_type);
        // Reject re-registering the same token contract under a new id
        // (issue #308): otherwise TVL and the explore page would double-count
        // the same underlying asset.
        let token_index_key = DataKey::TokenContractIndex(token_contract.clone());
        if env.storage().persistent().has(&token_index_key) {
            panic_err(&env, Error::DuplicateAsset);
        }
        let id: u64 = env.storage().instance().get(&DataKey::Counter).unwrap_or(0) + 1;
        let entry = AssetEntry {
            id,
            token_contract,
            issuer: issuer.clone(),
            name,
            asset_type,
            valuation,
            created_at: env.ledger().sequence(),
            active: true,
        };
        env.storage().persistent().set(&DataKey::Asset(id), &entry);
        env.storage().persistent().extend_ttl(
            &DataKey::Asset(id),
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
        env.storage().persistent().set(&token_index_key, &id);
        env.storage().persistent().extend_ttl(
            &token_index_key,
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
        env.storage().instance().set(&DataKey::Counter, &id);
        let active_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ActiveCount)
            .unwrap_or(0)
            .checked_add(1)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::ActiveCount, &active_count);

        let issuer_key = DataKey::IssuerIndex(entry.issuer.clone());
        let mut issuer_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&issuer_key)
            .unwrap_or_else(|| Vec::new(&env));
        issuer_ids.push_back(id);
        env.storage().persistent().set(&issuer_key, &issuer_ids);
        env.storage().persistent().extend_ttl(
            &issuer_key,
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
        update_issuer_summary(&env, &entry.issuer, |s| {
            s.asset_count += 1;
            s.active_count += 1;
            s.total_valuation = s
                .total_valuation
                .checked_add(entry.valuation)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        });

        let type_key = DataKey::TypeIndex(entry.asset_type.clone());
        let mut type_ids: Vec<u64> = env
            .storage()
            .persistent()
            .get(&type_key)
            .unwrap_or_else(|| Vec::new(&env));
        update_type_summary(&env, &entry.asset_type, type_ids.is_empty(), |summary| {
            summary.asset_count += 1;
            summary.active_count += 1;
            summary.total_valuation = summary
                .total_valuation
                .checked_add(entry.valuation)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        });
        type_ids.push_back(id);
        env.storage().persistent().set(&type_key, &type_ids);
        env.storage().persistent().extend_ttl(
            &type_key,
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );

        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValuation)
            .unwrap_or(0);
        let new_tvl = tvl
            .checked_add(entry.valuation)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::TotalValuation, &new_tvl);

        bump(&env);
        env.events()
            .publish((symbol_short!("register"), issuer), id);
        id
    }

    /// Fetch a single asset entry by its registry id.
    ///
    /// # Parameters
    /// - `asset_id`: Registry-assigned numeric id of the asset.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// - [`Error::AssetNotFound`] — no asset with `asset_id` exists.
    ///
    /// # Events
    /// None.
    pub fn get_asset(env: Env, asset_id: u64) -> AssetEntry {
        let entry = env
            .storage()
            .persistent()
            .get(&DataKey::Asset(asset_id))
            .unwrap_or_else(|| panic_err(&env, Error::AssetNotFound));
        env.storage().persistent().extend_ttl(
            &DataKey::Asset(asset_id),
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
        entry
    }

    /// Returns all assets registered by a given issuer.
    ///
    /// Backed by a per-issuer index, so cost scales with that issuer's asset
    /// count, not the whole registry.  Includes both active and deactivated
    /// assets; use the `active` field on each [`AssetEntry`] to filter if
    /// needed.
    ///
    /// The result is capped at [`MAX_UNPAGINATED_VIEW_SIZE`] entries (issue
    /// #856). For
    /// issuers with more assets than that, use
    /// [`Self::get_assets_by_issuer_page`] to page through the full list.
    ///
    /// # Parameters
    /// - `issuer`: Issuer address to query.
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order.
    /// The index is append-only, so the ordering is stable across calls.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_assets_by_issuer(env: Env, issuer: Address) -> Vec<AssetEntry> {
        let ids = Self::index_ids(&env, &DataKey::IssuerIndex(issuer));
        Self::fetch_assets_page(&env, &ids, 0, MAX_UNPAGINATED_VIEW_SIZE)
    }

    /// A page of assets registered by a given issuer (issue #430).
    ///
    /// Returns up to `page_size` entries starting at offset `page * page_size`
    /// within the issuer's id index. `page_size` is silently clamped to
    /// [`MAX_PAGE_SIZE`] so no single call can exceed the per-call bound. Page
    /// through the full list by incrementing `page` until the returned
    /// `Vec` is shorter than `page_size` (or empty).
    ///
    /// Order: ascending asset id, i.e. registration order. The index is
    /// append-only, so the same ids appear in the same order as
    /// `get_assets_by_issuer` and as `get_all_assets` filtered by issuer.
    ///
    /// # Parameters
    /// - `issuer`: Issuer address to query.
    /// - `page`: Zero-based page index. The offset into the issuer's id index
    ///   is `page * min(page_size, MAX_PAGE_SIZE)` (saturating). A `page` past
    ///   the end of the list returns an empty `Vec`.
    /// - `page_size`: Maximum number of entries to return. Clamped to
    ///   [`MAX_PAGE_SIZE`]; a value of `0` returns an empty `Vec`.
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order,
    /// containing at most `min(page_size, MAX_PAGE_SIZE)` entries. The range
    /// is half-open: it starts at the computed offset (inclusive) and ends at
    /// `offset + page_size` (exclusive) or the end of the index, whichever
    /// comes first.
    ///
    /// # Authority
    /// None — anyone may call. This is a public read-only query.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    ///
    /// Example — iterate all assets for an issuer in blocks of 50:
    /// ```text
    /// page=0, page_size=50  → first  50 assets (ids[  0.. 49])
    /// page=1, page_size=50  → next   50 assets (ids[ 50.. 99])
    /// page=2, page_size=50  → last   N  assets (ids[100..100+N-1], N < 50)
    /// ```
    pub fn get_assets_by_issuer_page(
        env: Env,
        issuer: Address,
        page: u32,
        page_size: u32,
    ) -> Vec<AssetEntry> {
        let ids = Self::index_ids(&env, &DataKey::IssuerIndex(issuer));
        let capped = page_size.min(MAX_PAGE_SIZE);
        let offset = page.saturating_mul(capped);
        Self::fetch_assets_page(&env, &ids, offset, capped)
    }

    /// Per-issuer totals in one read (issue #910): how many assets the issuer
    /// has registered, how many are active, and the summed valuation of the
    /// active ones, i.e. the issuer's share of [`Self::total_value_locked`].
    ///
    /// Maintained as a running total on register, deactivate, reactivate and
    /// every valuation update, the same way as `total_value_locked`, so the
    /// cost does not depend on how many assets the issuer has. An issuer with
    /// no assets gets all zeros.
    ///
    /// # Parameters
    /// - `issuer`: Issuer address to query.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_issuer_summary(env: Env, issuer: Address) -> IssuerSummary {
        let key = DataKey::IssuerSummary(issuer);
        match env.storage().persistent().get(&key) {
            Some(summary) => {
                env.storage().persistent().extend_ttl(
                    &key,
                    INSTANCE_LIFETIME_THRESHOLD,
                    INSTANCE_BUMP_AMOUNT,
                );
                summary
            }
            None => IssuerSummary::default(),
        }
    }

    /// Returns all assets of a given asset type.
    ///
    /// Backed by a per-type index, so cost scales with that type's asset count,
    /// not the whole registry.  Includes both active and deactivated assets;
    /// use the `active` field on each [`AssetEntry`] to filter if needed.
    ///
    /// Matching is **byte-exact**: the index key is the `asset_type` string as
    /// stored at registration time — case-sensitive, whitespace-sensitive.
    /// `"real_estate"`, `"Real_Estate"`, and `"real_estate "` are three
    /// distinct index keys; since only the values in `VALID_ASSET_TYPES` can
    /// ever be registered (see `validate_asset_type`), a query must match one
    /// of those canonical strings exactly to return any results.
    ///
    /// The result is capped at [`MAX_UNPAGINATED_VIEW_SIZE`] entries (issue
    /// #856). For
    /// types with more assets than that, use [`Self::get_assets_by_type_page`]
    /// to page through the full list.
    ///
    /// # Parameters
    /// - `asset_type`: Exact canonical asset-type string to query.
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order.
    /// The index is append-only, so the ordering is stable across calls.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_assets_by_type(env: Env, asset_type: String) -> Vec<AssetEntry> {
        let ids = Self::index_ids(&env, &DataKey::TypeIndex(asset_type));
        Self::fetch_assets_page(&env, &ids, 0, MAX_UNPAGINATED_VIEW_SIZE)
    }

    /// A page of assets of a given type (issue #430).
    ///
    /// Returns up to `page_size` entries starting at offset `page * page_size`
    /// within the type's id index. `page_size` is silently clamped to
    /// [`MAX_PAGE_SIZE`]. A `page_size` of zero returns an empty vector.
    /// Page through by incrementing `page` until the result is shorter than
    /// `page_size` (or empty). See
    /// [`get_assets_by_issuer_page`] for a pagination example.
    ///
    /// Order: ascending asset id, i.e. registration order. The index is
    /// append-only, so the same ids appear in the same order as
    /// `get_assets_by_type` and as `get_all_assets` filtered by type.
    ///
    /// # Parameters
    /// - `asset_type`: Exact canonical asset-type string to query.
    /// - `page`: Zero-based page index. The offset into the type's id index is
    ///   `page * min(page_size, MAX_PAGE_SIZE)` (saturating). A `page` past the
    ///   end of the list returns an empty `Vec`.
    /// - `page_size`: Maximum number of entries to return. Clamped to
    ///   [`MAX_PAGE_SIZE`]; a value of `0` returns an empty `Vec`.
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order,
    /// containing at most `min(page_size, MAX_PAGE_SIZE)` entries. The range
    /// is half-open: it starts at the computed offset (inclusive) and ends at
    /// `offset + page_size` (exclusive) or the end of the index, whichever
    /// comes first.
    ///
    /// # Authority
    /// None — this public read requires no authorization.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_assets_by_type_page(
        env: Env,
        asset_type: String,
        page: u32,
        page_size: u32,
    ) -> Vec<AssetEntry> {
        let ids = Self::index_ids(&env, &DataKey::TypeIndex(asset_type));
        let capped = page_size.min(MAX_PAGE_SIZE);
        let offset = page.saturating_mul(capped);
        Self::fetch_assets_page(&env, &ids, offset, capped)
    }

    /// Returns a page of registered assets: ids `[start_id, start_id + limit)`,
    /// capped at the current counter.
    ///
    /// Page through the full registry by calling again with
    /// `start_id + limit`.  `limit` is silently clamped to [`MAX_PAGE_SIZE`]
    /// (issue #310) so a misbehaving caller cannot force an unbounded
    /// response; small registries that request the whole set in one call
    /// (e.g. `start_id = 1, limit = u32::MAX`) keep working exactly as before
    /// as long as they fit under the cap.
    ///
    /// # Parameters
    /// - `start_id`: First asset id to include (inclusive). Values below 1 are
    ///   treated as 1. A value above the highest assigned id returns an empty
    ///   `Vec` after a single counter read, without any asset lookups.
    /// - `limit`: Maximum number of assets to return; clamped to
    ///   [`MAX_PAGE_SIZE`]. A value of `0` returns an empty `Vec`.
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order.
    /// The id range is half-open: `[start_id, start_id + limit)`, further
    /// capped at the current counter. Ids with no stored entry (should not
    /// occur in practice) are skipped.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_all_assets(env: Env, start_id: u64, limit: u32) -> Vec<AssetEntry> {
        let counter: u64 = env.storage().instance().get(&DataKey::Counter).unwrap_or(0);
        let mut out = Vec::new(&env);
        let start = start_id.max(1);
        // Ids are 1-based, so `start == counter` is the last asset and only
        // `start > counter` is out of range (issue #839).
        if start > counter || limit == 0 {
            return out;
        }
        let capped_limit = limit.min(MAX_PAGE_SIZE);
        let end = start
            .saturating_add(capped_limit as u64)
            .min(counter.saturating_add(1));
        let mut id = start;
        while id < end {
            if let Some(entry) = env.storage().persistent().get(&DataKey::Asset(id)) {
                env.storage().persistent().extend_ttl(
                    &DataKey::Asset(id),
                    INSTANCE_LIFETIME_THRESHOLD,
                    INSTANCE_BUMP_AMOUNT,
                );
                out.push_back(entry);
            }
            id += 1;
        }
        out
    }

    /// Returns assets whose valuation lies in `[min_valuation, max_valuation]`
    /// (inclusive) among ids `[start_id, start_id + limit)` (issue #901).
    ///
    /// Follows the [`Self::get_all_assets`] cursor convention: `limit` is the
    /// size of the id window scanned (clamped to [`MAX_PAGE_SIZE`], `0` yields
    /// an empty `Vec`), so a call never reads more than one capped page.
    /// Advance `start_id` by `limit` to continue; a window may hold fewer
    /// matches than `limit`. Returns an empty `Vec` if `min_valuation >
    /// max_valuation`. Inactive assets are included, as in `get_all_assets`.
    ///
    /// # Authority
    /// None — anyone may call.
    pub fn get_assets_by_valuation_range_page(
        env: Env,
        min_valuation: i128,
        max_valuation: i128,
        start_id: u64,
        limit: u32,
    ) -> Vec<AssetEntry> {
        let mut out = Vec::new(&env);
        if min_valuation > max_valuation {
            return out;
        }
        let counter: u64 = env.storage().instance().get(&DataKey::Counter).unwrap_or(0);
        let start = start_id.max(1);
        let end = start
            .saturating_add(limit.min(MAX_PAGE_SIZE) as u64)
            .min(counter + 1);
        let mut id = start;
        while id < end {
            let entry: Option<AssetEntry> = env.storage().persistent().get(&DataKey::Asset(id));
            if let Some(entry) = entry {
                if entry.valuation >= min_valuation && entry.valuation <= max_valuation {
                    out.push_back(entry);
                }
            }
            id += 1;
        }
        out
    }

    /// Deactivate an asset. Admin only.
    ///
    /// Deactivated assets are excluded from TVL and the active count.
    /// Idempotent: does nothing and emits no event if the asset is already
    /// inactive.  Use [`Self::reactivate_asset`] to reverse.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `asset_id`: Registry id of the asset to deactivate.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::AssetNotFound`] — no asset with `asset_id` exists.
    /// - [`Error::Overflow`] — TVL underflows (should not occur in practice).
    ///
    /// # Events
    /// Emits topic `("deactvate",)` with data `asset_id` (only when the asset
    /// was previously active).
    pub fn deactivate_asset(env: Env, admin: Address, asset_id: u64) {
        let mut entry: AssetEntry = env
            .storage()
            .persistent()
            .get(&DataKey::Asset(asset_id))
            .unwrap_or_else(|| panic_err(&env, Error::AssetNotFound));
        Self::require_admin_or_asset_admin(&env, &admin, &entry.token_contract);
        // Issue #673: bump the instance TTL (covering the admin-critical
        // `Admin`/`PendingAdmin`/`Oracle` keys) on every privileged call, even
        // the idempotent no-op path, so admin state can never lapse.
        bump(&env);
        let was_active = entry.active;
        if !was_active {
            return;
        }
        entry.active = false;
        env.storage()
            .persistent()
            .set(&DataKey::Asset(asset_id), &entry);
        env.storage().persistent().extend_ttl(
            &DataKey::Asset(asset_id),
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
        let active_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ActiveCount)
            .unwrap_or(0u64)
            .checked_sub(1)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::ActiveCount, &active_count);
        update_issuer_summary(&env, &entry.issuer, |s| {
            s.active_count = s.active_count.saturating_sub(1);
            s.total_valuation = s
                .total_valuation
                .checked_sub(entry.valuation)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        });
        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValuation)
            .unwrap_or(0);
        let new_tvl = tvl
            .checked_sub(entry.valuation)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::TotalValuation, &new_tvl);
        update_type_summary(&env, &entry.asset_type, false, |summary| {
            summary.active_count = summary.active_count.saturating_sub(1);
            summary.total_valuation = summary
                .total_valuation
                .checked_sub(entry.valuation)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        });
        bump(&env);
        env.events()
            .publish((symbol_short!("deactvate"),), asset_id);
    }

    /// Update an asset's valuation. Admin only.
    ///
    /// Adjusts total value locked accordingly and emits a `valuation` event
    /// carrying the asset id and both the old and new valuations, so indexers
    /// can observe the change without polling (issue #3).
    ///
    /// Valuation changes on **deactivated** assets are explicitly rejected
    /// (issue #661): a deactivated asset is excluded from TVL, so silently
    /// accepting a new valuation would leave the stored entry inconsistent
    /// with the intent of deactivation. Reactivate the asset first with
    /// [`Self::reactivate_asset`] if a change is intended.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `asset_id`: Registry id of the asset to update.
    /// - `new_valuation`: New USD-cent valuation.  Must be ≥ 0.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::AssetNotFound`] — no asset with `asset_id` exists.
    /// - [`Error::AssetDeactivated`] — the asset is deactivated.
    /// - [`Error::InvalidValuation`] — `new_valuation` < 0.
    /// - [`Error::Overflow`] — TVL would overflow or underflow `i128`.
    ///
    /// # Events
    /// Emits topic `("valuation", asset_id)` with data
    /// `(old_valuation, new_valuation)`.
    pub fn update_valuation(env: Env, admin: Address, asset_id: u64, new_valuation: i128) {
        Self::require_admin(&env, &admin);
        apply_valuation(&env, asset_id, new_valuation);
    }

    /// Set (or clear, with `None`) the price oracle allowed to update
    /// valuations. Admin only; the oracle has no other permissions.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Events
    /// Emits topic `("oracle",)` with data `oracle` (`None` when cleared).
    pub fn set_oracle(env: Env, admin: Address, oracle: Option<Address>) {
        Self::require_admin(&env, &admin);
        match &oracle {
            Some(address) => env.storage().instance().set(&DataKey::Oracle, address),
            None => env.storage().instance().remove(&DataKey::Oracle),
        }
        bump(&env);
        env.events().publish((symbol_short!("oracle"),), oracle);
    }

    /// Returns the configured oracle, if any.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Returns
    /// `Some(address)` of the configured oracle, or `None` if no oracle has
    /// been set.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_oracle(env: Env) -> Option<Address> {
        // Issue #673: `Oracle` is admin-critical instance state; bump on read
        // so a read-only workload cannot let it lapse.
        bump(&env);
        env.storage().instance().get(&DataKey::Oracle)
    }

    /// Update an asset's valuation from the configured price oracle.
    ///
    /// Scoped equivalent of [`Self::update_valuation`]: the only state this
    /// entry point can change is the asset's valuation and the derived TVL.
    /// The oracle cannot register, deactivate, reactivate or update any other
    /// asset metadata, nor call any other admin-only registry function.
    /// Uses the same TVL adjustment and `valuation` event as the admin path.
    ///
    /// # Authority
    /// `oracle` must equal the address configured by [`Self::set_oracle`] and
    /// must sign the transaction. No admin authority is required.
    ///
    /// # Errors
    /// - [`Error::NoOracle`] — no oracle is configured.
    /// - [`Error::Unauthorized`] — `oracle` is not the configured oracle.
    /// - [`Error::InvalidValuation`] — `new_valuation` < 0.
    /// - [`Error::AssetNotFound`] — no asset with `asset_id` exists.
    /// - [`Error::AssetDeactivated`] — the asset is deactivated.
    /// - [`Error::Overflow`] — TVL would overflow or underflow `i128`.
    pub fn update_valuation_from_oracle(
        env: Env,
        oracle: Address,
        asset_id: u64,
        new_valuation: i128,
    ) {
        let configured: Address = env
            .storage()
            .instance()
            .get(&DataKey::Oracle)
            .unwrap_or_else(|| panic_err(&env, Error::NoOracle));
        if oracle != configured {
            panic_err(&env, Error::Unauthorized);
        }
        oracle.require_auth();
        apply_valuation(&env, asset_id, new_valuation);
    }

    /// Reactivate a previously deactivated asset. Admin only.
    ///
    /// Adds the asset's valuation back into TVL and increments the active
    /// count.  Idempotent: does nothing and emits no event if the asset is
    /// already active.
    ///
    /// The registry has no pause flag. This operation changes the registry
    /// entry's active state and does not inspect the token contract's pause
    /// state.
    ///
    /// Deactivation is not treated as final: assets are sometimes deactivated
    /// by mistake (wrong id, premature admin action), and re-registering under
    /// a new id would break existing references.  Reactivation restores the
    /// same entry in place instead.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `asset_id`: Registry id of the asset to reactivate.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    /// - [`Error::AssetNotFound`] — no asset with `asset_id` exists.
    /// - [`Error::Overflow`] — TVL would overflow `i128`.
    ///
    /// # Events
    /// Emits topic `("reactvate",)` with data `asset_id` (only when the asset
    /// was previously inactive).
    pub fn reactivate_asset(env: Env, admin: Address, asset_id: u64) {
        let mut entry: AssetEntry = env
            .storage()
            .persistent()
            .get(&DataKey::Asset(asset_id))
            .unwrap_or_else(|| panic_err(&env, Error::AssetNotFound));
        Self::require_admin_or_asset_admin(&env, &admin, &entry.token_contract);
        // Issue #673: bump the instance TTL on every privileged call, including
        // the idempotent no-op path, so admin-critical keys never lapse.
        bump(&env);
        if entry.active {
            return;
        }
        entry.active = true;
        env.storage()
            .persistent()
            .set(&DataKey::Asset(asset_id), &entry);
        env.storage().persistent().extend_ttl(
            &DataKey::Asset(asset_id),
            INSTANCE_LIFETIME_THRESHOLD,
            INSTANCE_BUMP_AMOUNT,
        );
        let active_count: u64 = env
            .storage()
            .instance()
            .get(&DataKey::ActiveCount)
            .unwrap_or(0u64)
            .checked_add(1)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::ActiveCount, &active_count);
        update_issuer_summary(&env, &entry.issuer, |s| {
            s.active_count += 1;
            s.total_valuation = s
                .total_valuation
                .checked_add(entry.valuation)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        });
        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValuation)
            .unwrap_or(0);
        let new_tvl = tvl
            .checked_add(entry.valuation)
            .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::TotalValuation, &new_tvl);
        update_type_summary(&env, &entry.asset_type, false, |summary| {
            summary.active_count += 1;
            summary.total_valuation = summary
                .total_valuation
                .checked_add(entry.valuation)
                .unwrap_or_else(|| panic_err(&env, Error::Overflow));
        });
        bump(&env);
        env.events()
            .publish((symbol_short!("reactvate"),), asset_id);
    }

    /// Returns the sum of valuations across all currently active assets, in
    /// USD cents.
    ///
    /// Maintained incrementally on register/deactivate/reactivate/update, so
    /// this is a single storage read regardless of registry size.
    ///
    /// Each asset entry's valuation is a snapshot taken at registration and
    /// changed only through this contract's `update_valuation`; it is not
    /// synced from the asset-token contract.  The asset-token contract's
    /// `update_valuation` bounds
    /// any single change to `MAX_VALUATION_CHANGE_BPS` (50%) of the previous
    /// value precisely because a runaway or mistyped valuation there would
    /// otherwise skew this TVL figure.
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
    pub fn total_value_locked(env: Env) -> i128 {
        env.storage()
            .instance()
            .get(&DataKey::TotalValuation)
            .unwrap_or(0)
    }

    /// Asset count, active count and total active valuation for one asset
    /// type (issue #905), so dashboards can break TVL down by type without
    /// paging through [`Self::get_assets_by_type_page`].
    ///
    /// Maintained incrementally on register/deactivate/reactivate/valuation
    /// updates, so this is a single storage read.  For a type registered
    /// before this view existed, and not yet backfilled with
    /// [`Self::backfill_type_summary`], the summary is computed from the
    /// type's assets instead, which costs one read per asset.
    ///
    /// # Parameters
    /// - `asset_type`: Exact canonical asset-type string (byte-exact, as in
    ///   [`Self::get_assets_by_type`]).  An unknown type returns all zeros.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_type_summary(env: Env, asset_type: String) -> TypeSummary {
        let key = DataKey::TypeSummary(asset_type.clone());
        if let Some(summary) = env.storage().persistent().get(&key) {
            env.storage().persistent().extend_ttl(
                &key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
            return summary;
        }
        compute_type_summary(&env, &asset_type)
    }

    /// Compute and store the running summary for a type registered before
    /// [`Self::get_type_summary`] existed (issue #905). Admin only.
    ///
    /// Until this runs, writes to such a type leave its summary absent and
    /// `get_type_summary` recomputes it on every call.  Reads every asset of
    /// the type once, so a type with more assets than fit in one invocation's
    /// footprint cannot be backfilled.  Calling it again recomputes the
    /// summary from scratch, which also repairs any drift.
    ///
    /// # Parameters
    /// - `admin`: Current admin address.  Must authorize the call.
    /// - `asset_type`: Exact canonical asset-type string.
    ///
    /// # Authority
    /// `admin` must be the stored admin and must sign the transaction.
    ///
    /// # Errors
    /// - [`Error::NotInitialized`] — contract not yet initialized.
    /// - [`Error::Unauthorized`] — `admin` does not match the stored admin.
    ///
    /// # Events
    /// Emits topic `("typesum", asset_type)` with data
    /// `(asset_count, active_count, total_valuation)`.
    pub fn backfill_type_summary(env: Env, admin: Address, asset_type: String) -> TypeSummary {
        Self::require_admin(&env, &admin);
        let summary = compute_type_summary(&env, &asset_type);
        store_type_summary(&env, &asset_type, &summary);
        bump(&env);
        env.events().publish(
            (symbol_short!("typesum"), asset_type),
            (
                summary.asset_count,
                summary.active_count,
                summary.total_valuation,
            ),
        );
        summary
    }

    /// Total number of registered assets, including deactivated ones.
    ///
    /// Backed by a monotonically-increasing counter — this is a single
    /// instance-storage read regardless of registry size.  The value equals
    /// the highest asset id ever assigned; ids are never recycled.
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
    pub fn asset_count(env: Env) -> u64 {
        env.storage().instance().get(&DataKey::Counter).unwrap_or(0)
    }

    /// Number of assets that are currently active (excludes deactivated ones).
    ///
    /// Maintained incrementally on register/deactivate/reactivate, so this
    /// is a single instance-storage read regardless of registry size.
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
    pub fn active_count(env: Env) -> u64 {
        env.storage()
            .instance()
            .get(&DataKey::ActiveCount)
            .unwrap_or(0)
    }

    // ---- pagination helpers (issue #455) ----

    /// Total number of registered assets (active and inactive), as `u32`.
    ///
    /// Equivalent to `asset_count`; provided under this name so callers that
    /// are building paginated UIs can use a uniform naming convention:
    /// `get_total_asset_count` / `get_assets_page` pair naturally together.
    ///
    /// **Deprecated** (#766): prefer `asset_count()` which returns the same
    /// value as `u64` without truncation, and whose name matches the counter
    /// it reads (`DataKey::Counter`).  This function is kept for backwards
    /// compatibility and will be removed in a future version.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Returns
    /// The highest asset id ever assigned, truncated to `u32`.
    ///
    /// # Authority
    /// None — anyone may call.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_total_asset_count(env: Env) -> u32 {
        env.storage()
            .instance()
            .get::<DataKey, u64>(&DataKey::Counter)
            .unwrap_or(0) as u32
    }

    /// Return a page of assets by zero-based index offset.
    ///
    /// `start_index` is a zero-based position in the logical list of all
    /// registered assets ordered by id, including deactivated assets.
    /// `page_size` is capped at
    /// [`MAX_PAGE_SIZE`] (100); passing `0` or a value above the cap returns
    /// up to the cap. An `start_index` at or beyond the total count returns
    /// an empty `Vec`, which signals the end of the list.
    ///
    /// This is a convenient index-based companion to `get_all_assets`, which
    /// uses an id-based range. Both ultimately iterate over the same ordered
    /// sequence of registered ids.
    ///
    /// # Parameters
    /// - `start_index`: Zero-based index of the first asset to return. The
    ///   corresponding asset id is `start_index + 1`. An index at or beyond
    ///   the total count (up to `u32::MAX`) returns an empty `Vec` after a
    ///   single counter read, without any asset lookups.
    /// - `page_size`: Maximum number of entries to return. Clamped to
    ///   [`MAX_PAGE_SIZE`]; a value of `0` (or above the cap) is treated as
    ///   [`MAX_PAGE_SIZE`].
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order,
    /// containing at most `min(page_size, MAX_PAGE_SIZE)` entries. The range
    /// is half-open: it starts at `start_index` (inclusive) and ends at
    /// `start_index + page_size` (exclusive) or the end of the list.
    ///
    /// # Authority
    /// None — this read-only method is open to any caller.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_assets_page(env: Env, start_index: u32, page_size: u32) -> Vec<AssetEntry> {
        let counter: u64 = env.storage().instance().get(&DataKey::Counter).unwrap_or(0);
        // `start_index` is zero-based, so `start_index == counter` is already
        // one past the last asset. Also covers the empty registry (issue #839).
        if start_index as u64 >= counter {
            return Vec::new(&env);
        }
        let capped = if page_size == 0 || page_size > MAX_PAGE_SIZE {
            MAX_PAGE_SIZE
        } else {
            page_size
        };
        // Registry ids are 1-based and contiguous (no gaps after deactivation).
        // Convert zero-based start_index to a 1-based id.
        let start_id: u64 = (start_index as u64).saturating_add(1);
        let mut out = Vec::new(&env);
        let end_id = start_id
            .saturating_add(capped as u64)
            .min(counter.saturating_add(1));
        let mut id = start_id;
        while id < end_id {
            if let Some(entry) = env.storage().persistent().get(&DataKey::Asset(id)) {
                env.storage().persistent().extend_ttl(
                    &DataKey::Asset(id),
                    INSTANCE_LIFETIME_THRESHOLD,
                    INSTANCE_BUMP_AMOUNT,
                );
                out.push_back(entry);
            }
            id += 1;
        }
        out
    }

    /// Return a page of assets filtered by their `active` flag.
    ///
    /// When `active_only` is `true`, only assets whose `active` field is
    /// `true` are included; when `false`, only inactive (deactivated) assets
    /// are returned. This is useful for building paginated "active assets"
    /// or "deactivated assets" views without pulling the whole registry to
    /// the client.
    ///
    /// `start_index` and `page_size` have the same semantics as
    /// `get_assets_page`, but they count positions in the **filtered** list
    /// rather than across all assets. The scan walks the full id range from
    /// 1 up to the current counter, skipping assets that do not match the
    /// filter, and returns at most `page_size` (capped at [`MAX_PAGE_SIZE`])
    /// matching entries starting from `start_index` in the filtered order.
    ///
    /// Because this is a linear scan over all registered ids the cost scales
    /// with the total registry size, not just the matching subset. For large
    /// registries, prefer per-issuer or per-type index queries when possible.
    ///
    /// # Parameters
    /// - `start_index`: Zero-based index into the **filtered** list of the
    ///   first asset to return. An index at or beyond the filtered count
    ///   returns an empty `Vec`.
    /// - `page_size`: Maximum number of matching entries to return. Clamped to
    ///   [`MAX_PAGE_SIZE`]; a value of `0` (or above the cap) is treated as
    ///   [`MAX_PAGE_SIZE`].
    /// - `active_only`: When `true`, only active assets are considered; when
    ///   `false`, only deactivated assets are considered.
    ///
    /// # Returns
    /// A `Vec` of [`AssetEntry`] in ascending asset-id (registration) order,
    /// containing at most `min(page_size, MAX_PAGE_SIZE)` matching entries.
    /// The range is half-open over the filtered list: it starts at
    /// `start_index` (inclusive) and ends at `start_index + page_size`
    /// (exclusive) or the end of the list.
    ///
    /// # Authority
    /// None — this read query is intentionally available to any caller.
    ///
    /// # Errors
    /// None.
    ///
    /// # Events
    /// None.
    pub fn get_active_assets_page(
        env: Env,
        start_index: u32,
        page_size: u32,
        active_only: bool,
    ) -> Vec<AssetEntry> {
        let counter: u64 = env.storage().instance().get(&DataKey::Counter).unwrap_or(0);
        if counter == 0 {
            return Vec::new(&env);
        }
        let capped = if page_size == 0 || page_size > MAX_PAGE_SIZE {
            MAX_PAGE_SIZE
        } else {
            page_size
        };
        let mut skipped: u32 = 0;
        let mut out = Vec::new(&env);
        let mut id: u64 = 1;
        while id <= counter && (out.len() as u32) < capped {
            if let Some(entry) = env
                .storage()
                .persistent()
                .get::<DataKey, AssetEntry>(&DataKey::Asset(id))
            {
                if entry.active == active_only {
                    if skipped < start_index {
                        skipped += 1;
                    } else {
                        env.storage().persistent().extend_ttl(
                            &DataKey::Asset(id),
                            INSTANCE_LIFETIME_THRESHOLD,
                            INSTANCE_BUMP_AMOUNT,
                        );
                        out.push_back(entry);
                    }
                }
            }
            id += 1;
        }
        out
    }

    /// Returns the configured admin address.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Returns
    /// The address currently holding the admin role.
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
        // Issue #673: `Admin` is admin-critical instance state; bump on read.
        bump(&env);
        env.storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_err(&env, Error::NotInitialized))
    }

    /// Propose a new admin. The role does not transfer until `new_admin` calls
    /// [`Self::accept_admin`] (issue #4).
    ///
    /// The two-step handover makes a mistyped `new_admin` harmless — re-propose
    /// or cancel — rather than permanently bricking administration in a single
    /// call.
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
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
        Self::require_admin(&env, &admin);
        // Shared admin-handover helper (issue #764).
        rwa_common::admin::propose(&env, &DataKey::PendingAdmin, &new_admin);
        bump(&env);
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
        Self::require_admin(&env, &admin);
        // Shared admin-handover helper (issue #764).
        if !rwa_common::admin::cancel(&env, &DataKey::PendingAdmin) {
            panic_err(&env, Error::NoPendingAdmin);
        }
        bump(&env);
        env.events()
            .publish((symbol_short!("cancelled"), admin), ());
    }

    /// Accept a pending admin proposal and complete the handover.
    ///
    /// Must be called by the proposed successor (`new_admin`); the role only
    /// ever moves here, never in [`Self::propose_admin`] (issue #4).
    /// Emits `set_admin` carrying both the previous and new admin so
    /// off-chain indexers can observe this security-critical transition
    /// (issue #2).
    ///
    /// See docs/admin-handover.md for the full two-step handover rationale.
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
    ///
    /// # Events
    /// Emits topic `("set_admin", old_admin)` with data `new_admin`.
    pub fn accept_admin(env: Env, new_admin: Address) {
        // Shared admin-handover helper (issue #764).
        let result = rwa_common::admin::accept(
            &env,
            &DataKey::Admin,
            &DataKey::PendingAdmin,
            &new_admin,
        );
        match result {
            None => panic_err(&env, Error::NoPendingAdmin),
            Some(Err(())) => panic_err(&env, Error::Unauthorized),
            Some(Ok((old_admin, _))) => {
                bump(&env);
                env.events()
                    .publish((symbol_short!("set_admin"), old_admin), new_admin);
            }
        }
    }

    /// Returns the address currently proposed as the next admin, if any.
    ///
    /// Returns `None` when no proposal is in flight.
    ///
    /// # Parameters
    /// None.
    ///
    /// # Returns
    /// `Some(address)` of the pending admin nominee, or `None` when no
    /// proposal is in flight.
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
        // Issue #673: `PendingAdmin` is admin-critical instance state; bump on
        // read so an in-flight handover proposal cannot silently expire.
        bump(&env);
        rwa_common::admin::get_pending(&env, &DataKey::PendingAdmin)
    }

    // ---- internal helpers ----

    /// Read an id index (issuer/type), extending its TTL if present.
    fn index_ids(env: &Env, key: &DataKey) -> Vec<u64> {
        if let Some(ids) = env.storage().persistent().get(key) {
            env.storage().persistent().extend_ttl(
                key,
                INSTANCE_LIFETIME_THRESHOLD,
                INSTANCE_BUMP_AMOUNT,
            );
            ids
        } else {
            Vec::new(env)
        }
    }

    /// Resolve a list of asset ids to their entries, extending each TTL.
    fn fetch_assets(env: &Env, ids: &Vec<u64>) -> Vec<AssetEntry> {
        let mut out = Vec::new(env);
        for id in ids.iter() {
            if let Some(entry) = env.storage().persistent().get(&DataKey::Asset(id)) {
                env.storage().persistent().extend_ttl(
                    &DataKey::Asset(id),
                    INSTANCE_LIFETIME_THRESHOLD,
                    INSTANCE_BUMP_AMOUNT,
                );
                out.push_back(entry);
            }
        }
        out
    }

    /// Resolve a paginated slice of an id list to asset entries, extending TTLs.
    /// `offset` is the 0-based start index into `ids`; `limit` is the maximum
    /// number of entries to return (caller is responsible for clamping to
    /// `MAX_PAGE_SIZE` before calling). This is the shared implementation
    /// backing `get_assets_by_issuer_page` and `get_assets_by_type_page`
    /// (issue #430).
    fn fetch_assets_page(env: &Env, ids: &Vec<u64>, offset: u32, limit: u32) -> Vec<AssetEntry> {
        let mut out = Vec::new(env);
        let total = ids.len();
        if offset >= total || limit == 0 {
            return out;
        }
        let end = total.min(offset.saturating_add(limit));
        let mut idx = offset;
        while idx < end {
            let id = ids.get(idx).unwrap();
            if let Some(entry) = env.storage().persistent().get(&DataKey::Asset(id)) {
                env.storage().persistent().extend_ttl(
                    &DataKey::Asset(id),
                    INSTANCE_LIFETIME_THRESHOLD,
                    INSTANCE_BUMP_AMOUNT,
                );
                out.push_back(entry);
            }
            idx += 1;
        }
        out
    }

    fn assert_init(env: &Env) {
        if !env.storage().instance().has(&DataKey::Admin) {
            panic_err(env, Error::NotInitialized);
        }
    }

    fn require_admin(env: &Env, admin: &Address) {
        let stored: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_err(env, Error::NotInitialized));
        admin.require_auth();
        if stored != *admin {
            panic_err(env, Error::Unauthorized);
        }
        // Issue #673: admin-critical instance keys (`Admin`, `PendingAdmin`,
        // `Oracle`) share the instance TTL, so bump it on every privileged
        // call rather than only on registration.
        bump(env);
    }

    fn require_admin_or_asset_admin(env: &Env, admin: &Address, asset_token: &Address) {
        let stored: Address = env
            .storage()
            .instance()
            .get(&DataKey::Admin)
            .unwrap_or_else(|| panic_err(env, Error::NotInitialized));
        admin.require_auth();
        if *admin == stored {
            // Issue #673: keep admin-critical instance keys alive on every
            // privileged call.
            bump(env);
            return;
        }
        let asset_admin = AssetClient::new(env, asset_token).get_metadata().admin;
        if *admin == asset_admin {
            return;
        }
        panic_err(env, Error::Unauthorized);
    }
}

fn bump(env: &Env) {
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

/// Apply `change` to the stored summary of `asset_type` (issue #905).
///
/// When no summary is stored yet, one is started from zero only if
/// `is_new_type` (the type had no assets before this write).  Otherwise the
/// type predates the summary and is left absent until
/// `backfill_type_summary` runs, rather than storing a partial total.
fn update_type_summary(
    env: &Env,
    asset_type: &String,
    is_new_type: bool,
    change: impl FnOnce(&mut TypeSummary),
) {
    let key = DataKey::TypeSummary(asset_type.clone());
    let mut summary: TypeSummary = match env.storage().persistent().get(&key) {
        Some(summary) => summary,
        None if is_new_type => TypeSummary::default(),
        None => return,
    };
    change(&mut summary);
    store_type_summary(env, asset_type, &summary);
}

fn store_type_summary(env: &Env, asset_type: &String, summary: &TypeSummary) {
    let key = DataKey::TypeSummary(asset_type.clone());
    env.storage().persistent().set(&key, summary);
    env.storage()
        .persistent()
        .extend_ttl(&key, INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

/// Summary of `asset_type` computed from its assets (one read per asset).
fn compute_type_summary(env: &Env, asset_type: &String) -> TypeSummary {
    let mut summary = TypeSummary::default();
    let ids: Vec<u64> = env
        .storage()
        .persistent()
        .get(&DataKey::TypeIndex(asset_type.clone()))
        .unwrap_or_else(|| Vec::new(env));
    for id in ids.iter() {
        if let Some(entry) = env
            .storage()
            .persistent()
            .get::<_, AssetEntry>(&DataKey::Asset(id))
        {
            summary.asset_count += 1;
            if entry.active {
                summary.active_count += 1;
                summary.total_valuation = summary
                    .total_valuation
                    .checked_add(entry.valuation)
                    .unwrap_or_else(|| panic_err(env, Error::Overflow));
            }
        }
    }
    summary
}

fn panic_err(env: &Env, error: Error) -> ! {
    soroban_sdk::panic_with_error!(env, error)
}

/// Allowed asset types (issue #48). Any type outside this list is rejected.
const VALID_ASSET_TYPES: &[&str] = &[
    "real_estate",
    "invoice",
    "commodity",
    "bond",
    "equity",
    "fund",
];

/// Validates that the given asset_type matches one of the allowed types.
/// This is a **byte-exact comparison** (case- and whitespace-sensitive).
/// For example, "Real_Estate" or "real_estate " will be rejected.
/// Only exact matches like "real_estate" (in lowercase, no leading/trailing whitespace) are accepted.
fn validate_asset_type(env: &Env, asset_type: &String) {
    let bytes = asset_type.to_bytes();
    for &valid in VALID_ASSET_TYPES {
        let v = valid.as_bytes();
        if bytes.len() as usize == v.len() {
            let mut matches = true;
            for i in 0..v.len() {
                if bytes.get(i as u32).unwrap_or(0) != v[i] {
                    matches = false;
                    break;
                }
            }
            if matches {
                return;
            }
        }
    }
    panic_err(env, Error::InvalidInput);
}

/// Per-issuer aggregate returned by `get_issuer_summary` (issue #910).
#[contracttype]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IssuerSummary {
    /// Assets ever registered by the issuer, active or not.
    pub asset_count: u64,
    /// Of those, the ones currently active.
    pub active_count: u64,
    /// Sum of `valuation` over the issuer's active assets, in USD cents.
    pub total_valuation: i128,
}

/// Load, change and store an issuer's running totals.
fn update_issuer_summary(env: &Env, issuer: &Address, change: impl FnOnce(&mut IssuerSummary)) {
    let key = DataKey::IssuerSummary(issuer.clone());
    let mut summary: IssuerSummary = env.storage().persistent().get(&key).unwrap_or_default();
    change(&mut summary);
    env.storage().persistent().set(&key, &summary);
    env.storage()
        .persistent()
        .extend_ttl(&key, INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}

/// Shared valuation write path for the admin and oracle entry points.
fn apply_valuation(env: &Env, asset_id: u64, new_valuation: i128) {
    if new_valuation < 0 {
        panic_err(env, Error::InvalidValuation);
    }
    let mut entry: AssetEntry = env
        .storage()
        .persistent()
        .get(&DataKey::Asset(asset_id))
        .unwrap_or_else(|| panic_err(env, Error::AssetNotFound));
    // Issue #661: valuation changes on deactivated assets are explicitly
    // rejected. Deactivated assets are excluded from TVL, so accepting a new
    // valuation here would silently diverge from the deactivation intent.
    if !entry.active {
        panic_err(env, Error::AssetDeactivated);
    }
    let old_valuation = entry.valuation;
    entry.valuation = new_valuation;
    env.storage()
        .persistent()
        .set(&DataKey::Asset(asset_id), &entry);
    env.storage().persistent().extend_ttl(
        &DataKey::Asset(asset_id),
        INSTANCE_LIFETIME_THRESHOLD,
        INSTANCE_BUMP_AMOUNT,
    );

    if entry.active {
        update_issuer_summary(env, &entry.issuer, |s| {
            s.total_valuation = s
                .total_valuation
                .checked_sub(old_valuation)
                .and_then(|v| v.checked_add(new_valuation))
                .unwrap_or_else(|| panic_err(env, Error::Overflow));
        });
        let tvl: i128 = env
            .storage()
            .instance()
            .get(&DataKey::TotalValuation)
            .unwrap_or(0);
        let new_tvl = tvl
            .checked_sub(old_valuation)
            .and_then(|v| v.checked_add(new_valuation))
            .unwrap_or_else(|| panic_err(env, Error::Overflow));
        env.storage()
            .instance()
            .set(&DataKey::TotalValuation, &new_tvl);
        update_type_summary(env, &entry.asset_type, false, |summary| {
            summary.total_valuation = summary
                .total_valuation
                .checked_sub(old_valuation)
                .and_then(|v| v.checked_add(new_valuation))
                .unwrap_or_else(|| panic_err(env, Error::Overflow));
        });
    }

    bump(env);
    env.events().publish(
        (symbol_short!("valuation"), asset_id),
        (old_valuation, new_valuation),
    );
}

#[cfg(test)]
mod test_oracle_valuation;
#[cfg(test)]
mod test_type_summary;
#[cfg(test)]
mod test;
#[cfg(test)]
mod test_jhaydeeee_counter_u64_max;
// Issue #768: renamed from numbered (test_558_…, etc.) to feature-named files.
#[cfg(test)]
mod test_assets_by_type_page_events;
#[cfg(test)]
mod test_assets_by_type_page_resource_cost;
#[cfg(test)]
mod test_freezyyy_asset_id_reuse;
#[cfg(test)]
mod test_reactivate_asset_zero_input;
#[cfg(test)]
mod test_reactivate_asset_events;
#[cfg(test)]
mod test_rdj_get_asset_not_found;
#[cfg(test)]
mod test_assets_page_zero_empty;
#[cfg(test)]
mod test_valreb_valuation_range;
#[cfg(test)]
mod test_ochedev6789_issuer_page_deactivated;
#[cfg(test)]
mod test_issuer_summary;
#[cfg(test)]
mod test_ochedev6789_issuer_page_events;
#[cfg(test)]
mod test_jhaydeeee_page_size_zero;
#[cfg(test)]
mod test_ochedev6789_issuer_page_resource_cost;
#[cfg(test)]
mod test_ochedev6789_issuer_page_zero_empty;
#[cfg(test)]
mod test_admin_ttl_extension;
#[cfg(test)]
mod test_page_start_bounds;
#[cfg(test)]
mod test_deactivated_valuation;
