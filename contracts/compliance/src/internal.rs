//! Low-level helpers shared across compliance submodules.

use soroban_sdk::Env;

use crate::Error;

/// Maximum allowed minimum holding period, in ledgers.
///
/// Bounds the holding-period configuration so an admin (or a compromised admin
/// key) cannot set an absurdly large value that would effectively freeze all
/// holders' transfer eligibility indefinitely. Chosen as a generous horizon
/// (~1 year at ~5s per ledger) while still catching obvious misconfiguration.
pub(crate) const MAX_MIN_HOLDING_PERIOD_LEDGERS: u64 = 6_307_200;

/// Abort the current invocation with the given contract error.
pub(crate) fn panic_with_error(env: &Env, error: Error) -> ! {
    soroban_sdk::panic_with_error!(env, error)
}

/// Validate a configured minimum holding period (issue #829).
///
/// Rejects values above [`MAX_MIN_HOLDING_PERIOD_LEDGERS`] with a descriptive
/// error so misconfiguration is caught at call time rather than silently
/// accepted. A value of `0` is permitted and represents an explicitly disabled
/// holding-period control; callers should surface that distinction via events.
pub(crate) fn validate_min_holding_period(env: &Env, min_ledgers: u64) {
    if min_ledgers > MAX_MIN_HOLDING_PERIOD_LEDGERS {
        panic_with_error(env, Error::InvalidHoldingPeriod);
    }
}

/// Normalize and validate a jurisdiction code (issue #47).
/// Strips spaces, uppercases, then enforces exactly 2 ASCII alpha characters
/// so only real ISO-3166-1 alpha-2 codes (e.g. "US", "KE") are accepted.
pub(crate) fn normalize_jurisdiction(
    env: &Env,
    jurisdiction: &soroban_sdk::String,
) -> soroban_sdk::String {
    let raw = jurisdiction.to_bytes();
    let len = raw.len();
    let mut buf = [0u8; 2];
    let mut out_len: usize = 0;
    for i in 0..len {
        let b = raw.get(i).unwrap_or(0);
        if b == b' ' {
            continue;
        }
        if out_len >= 2 || !b.is_ascii_alphabetic() {
            panic_with_error(env, Error::InvalidJurisdiction);
        }
        buf[out_len] = b.to_ascii_uppercase();
        out_len += 1;
    }
    if out_len != 2 {
        panic_with_error(env, Error::InvalidJurisdiction);
    }
    soroban_sdk::String::from_bytes(env, &buf[..2])
}
