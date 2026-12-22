//! On-chain pointer from the deployed `VERSION` to its changelog (#899).

use soroban_sdk::{contractimpl, Env, String};

use crate::AssetTokenContract;
use crate::AssetTokenContractClient;
use crate::VERSION;

/// Changelog location for this contract's `VERSION`. Update together with
/// `VERSION` (or point at a content-addressed document).
pub const VERSION_NOTES_URI: &str =
    "https://github.com/RWA-ToolKit/stellar-rwa-contracts/blob/main/CHANGELOG.md";

#[contractimpl]
impl AssetTokenContract {
    /// Returns `(VERSION, notes_uri)`: the contract version and a URI of the
    /// changelog describing it. Read-only, no auth, no events.
    pub fn version_info(env: Env) -> (u32, String) {
        (VERSION, String::from_str(&env, VERSION_NOTES_URI))
    }

    /// Returns the changelog URI for the current `VERSION`.
    pub fn version_notes_uri(env: Env) -> String {
        String::from_str(&env, VERSION_NOTES_URI)
    }
}
