//! Smoke tests for the dry-run batch helpers (#900). Not compiled or run
//! by the author; see PR description.
#![cfg(test)]

use super::*;
use soroban_sdk::Env;

#[test]
fn version_info_matches_version() {
    let env = Env::default();
    let id = env.register(AssetTokenContract, ());
    let c = AssetTokenContractClient::new(&env, &id);
    let (v, uri) = c.version_info();
    assert_eq!(v, VERSION);
    assert_eq!(uri, c.version_notes_uri());
}
