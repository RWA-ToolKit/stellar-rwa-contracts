//! Internal helpers — not part of the public contract interface.

use soroban_sdk::{symbol_short, Env, IntoVal, String, Val};

use crate::Error;

/// Debug-only diagnostic event (issue #740). `release-with-logs` sets
/// `debug-assertions = true`; the standard release profile does not, so this
/// code is compiled out of production wasm entirely.
#[cfg(debug_assertions)]
fn diagnostic(env: &Env, error: Error, value: Option<Val>) {
    match value {
        Some(value) => env
            .events()
            .publish((symbol_short!("panic_dbg"), value), error),
        None => env.events().publish((symbol_short!("panic_dbg"),), error),
    }
}

/// Abort the current invocation with the given contract error.
pub(crate) fn panic_err(env: &Env, error: Error) -> ! {
    #[cfg(debug_assertions)]
    diagnostic(env, error, None);
    soroban_sdk::panic_with_error!(env, error)
}

/// Like [`panic_err`], but publishes the offending value as a debug-only
/// diagnostic event topic before panicking.
pub(crate) fn panic_err_value<T>(env: &Env, error: Error, value: T) -> !
where
    T: IntoVal<Env, Val>,
{
    #[cfg(debug_assertions)]
    diagnostic(env, error, Some(value.into_val(env)));
    soroban_sdk::panic_with_error!(env, error)
}

/// Reject strings that are empty or exceed `max_len` bytes (issue #46).
pub(crate) fn check_str(env: &Env, s: &String, min_len: u32, max_len: u32) {
    let len = s.len();
    if len < min_len || len > max_len {
        panic_err_value(env, Error::InvalidInput, (min_len, max_len, len));
    }
}

/// Minimum ledger-sequence gap enforced between consecutive valuation updates
/// (issue #835). `MAX_VALUATION_CHANGE_BPS` bounds a single call's change, but
/// without a cooldown an admin could chain many small calls in the same or
/// adjacent ledgers to ramp the valuation arbitrarily. Requiring at least this
/// many ledgers between updates turns the per-call cap into a real rate limit.
pub(crate) const MIN_VALUATION_UPDATE_GAP_LEDGERS: u32 = 1;

/// Enforce the minimum ledger-sequence gap between valuation updates
/// (issue #835). `last_update_ledger` is the ledger sequence of the previous
/// valuation update, if any. Panics with `Error::InvalidInput` when the current
/// ledger is too close to the previous update.
pub(crate) fn check_valuation_update_gap(env: &Env, last_update_ledger: Option<u32>) {
    if let Some(last) = last_update_ledger {
        let current = env.ledger().sequence();
        if current.saturating_sub(last) < MIN_VALUATION_UPDATE_GAP_LEDGERS {
            panic_err_value(env, Error::InvalidInput, (last, current));
        }
    }
}
