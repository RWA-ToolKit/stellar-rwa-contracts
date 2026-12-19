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

/// Snapshot of the asset-token admin and the linked compliance contract's
/// admin, plus whether the two have drifted apart (issue #828).
///
/// `compliance_admin` is `None` when no compliance contract is configured, so
/// integrators and off-chain monitors can distinguish "no compliance link"
/// from "admins match". `drifted` is `true` only when a compliance contract is
/// linked and its admin differs from the asset-token admin.
///
/// Operational runbook: rotate both admins together. Rotating the asset-token
/// admin alone leaves the compliance admin (and its allowlist authority) live;
/// after any admin rotation, call this view to confirm `drifted == false`.
pub(crate) fn admin_drift(
    asset_admin: &soroban_sdk::Address,
    compliance_admin: Option<soroban_sdk::Address>,
) -> (soroban_sdk::Address, Option<soroban_sdk::Address>, bool) {
    let drifted = match &compliance_admin {
        Some(comp) => comp != asset_admin,
        None => false,
    };
    (asset_admin.clone(), compliance_admin, drifted)
}
