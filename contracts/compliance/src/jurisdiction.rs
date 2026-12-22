//! Jurisdiction-blocking helpers for the compliance contract.

use soroban_sdk::{Env, String, Vec};

use crate::DataKey;

// The jurisdiction normaliser lives in `internal::normalize_jurisdiction`.

/// Validate that a jurisdiction code is a well-formed ISO 3166-1 alpha-2 code:
/// exactly two uppercase ASCII letters. Returns `true` when valid.
///
/// This bounds the size of jurisdiction strings stored in `BlockedList` and
/// prevents malformed or oversized codes from being persisted via
/// `block_jurisdiction` / `unblock_jurisdiction`.
pub(crate) fn is_valid_jurisdiction(code: &String) -> bool {
    if code.len() != 2 {
        return false;
    }
    let mut i: u32 = 0;
    while i < 2 {
        match code.get(i) {
            Some(b) if b >= b'A' && b <= b'Z' => {}
            _ => return false,
        }
        i += 1;
    }
    true
}

/// Return the current list of blocked jurisdiction codes, or an empty vec.
pub(crate) fn blocked_list(env: &Env) -> Vec<String> {
    env.storage()
        .instance()
        .get(&DataKey::BlockedList)
        .unwrap_or_else(|| Vec::new(env))
}
