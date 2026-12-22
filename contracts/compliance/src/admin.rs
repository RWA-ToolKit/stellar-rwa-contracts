//! Admin-related storage helpers for the compliance contract.

use soroban_sdk::{Address, Env};

use crate::{internal::panic_with_error, DataKey, Error, KycRecord};

/// Maximum allowed minimum holding period, in ledgers.
///
/// Caps the holding period so a misconfigured (or compromised) admin cannot
/// freeze holders' transfer eligibility indefinitely. Roughly one year at
/// ~5s per ledger (~6.3M ledgers) is a generous upper bound for any real
/// compliance policy.
pub(crate) const MAX_MIN_HOLDING_PERIOD: u64 = 6_311_520;

/// Verify that `admin` matches the stored admin and has authorized the call.
///
/// Admin-critical instance keys (`Admin`, `PendingAdmin`, compliance contract
/// address) must never lapse. Every privileged call funnels through this
/// helper, so we bump the instance TTL here to guarantee the admin entries are
/// refreshed on each privileged call — not only on read or initialize.
pub(crate) fn require_admin(env: &Env, admin: &Address) {
    // Refresh instance TTL before reading admin-critical keys so they cannot
    // expire between privileged calls (see docs/storage-ttl-strategy.md).
    bump_instance(env);

    let stored: Address = env
        .storage()
        .instance()
        .get(&DataKey::Admin)
        .unwrap_or_else(|| panic_with_error(env, Error::NotInitialized));
    admin.require_auth();
    if stored != *admin {
        panic_with_error(env, Error::Unauthorized);
    }
}

/// Validate a configured minimum holding period (in ledgers).
///
/// Rejects values above [`MAX_MIN_HOLDING_PERIOD`] with a descriptive error so
/// misconfiguration is caught at call time rather than silently accepted.
/// A value of `0` is permitted and explicitly means the control is disabled.
pub(crate) fn validate_min_holding_period(env: &Env, min_ledgers: u64) {
    if min_ledgers > MAX_MIN_HOLDING_PERIOD {
        panic_with_error(env, Error::InvalidHoldingPeriod);
    }
}

/// Load the KYC record for `address`, panicking with `RecordNotFound` if absent.
pub(crate) fn load_record(env: &Env, address: &Address) -> KycRecord {
    env.storage()
        .persistent()
        .get(&DataKey::Record(address.clone()))
        .unwrap_or_else(|| panic_with_error(env, Error::RecordNotFound))
}

/// Extend instance TTL so state remains live after any state-writing call.
pub(crate) fn bump_instance(env: &Env) {
    use crate::{INSTANCE_BUMP_AMOUNT, INSTANCE_LIFETIME_THRESHOLD};
    env.storage()
        .instance()
        .extend_ttl(INSTANCE_LIFETIME_THRESHOLD, INSTANCE_BUMP_AMOUNT);
}
