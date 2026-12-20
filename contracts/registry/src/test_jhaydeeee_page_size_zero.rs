//! #885: `page_size = 0` across every registry page function.
//!
//! Actual behaviour: `get_assets_by_issuer_page` and `get_assets_by_type_page`
//! and `get_all_assets` return an empty `Vec` for 0, while `get_assets_page`
//! and `get_active_assets_page` treat 0 as `MAX_PAGE_SIZE` (not empty). Zero
//! never returns entries from "other pages" beyond the requested window.
//! (Issuer-page and `get_assets_page` zero cases are also covered by
//! existing files; they are repeated here for a side-by-side comparison.)
#![cfg(test)]
use super::*;
use soroban_sdk::{testutils::Address as _, Address, Env, String};

fn setup(n: u32) -> (Env, RegistryContractClient<'static>, Address) {
    let env = Env::default();
    env.mock_all_auths();
    let contract_id = env.register(RegistryContract, ());
    let client = RegistryContractClient::new(&env, &contract_id);
    let admin = Address::generate(&env);
    client.initialize(&admin);
    let issuer = Address::generate(&env);
    for _ in 0..n {
        client.register_asset(
            &issuer,
            &Address::generate(&env),
            &String::from_str(&env, "Asset"),
            &String::from_str(&env, "bond"),
            &100,
        );
    }
    (env, client, issuer)
}

#[test]
fn test_zero_page_size_empty_for_issuer_type_and_all_assets() {
    let (env, client, issuer) = setup(3);
    for page in [0u32, 1, 2] {
        assert_eq!(
            client.get_assets_by_issuer_page(&issuer, &page, &0u32).len(),
            0
        );
        assert_eq!(
            client
                .get_assets_by_type_page(&String::from_str(&env, "bond"), &page, &0u32)
                .len(),
            0
        );
    }
    assert_eq!(client.get_all_assets(&1u64, &0u32).len(), 0);
}

#[test]
fn test_zero_page_size_means_max_for_assets_page_and_active_page() {
    let (_env, client, _issuer) = setup(3);
    // 0 is treated as MAX_PAGE_SIZE: all 3 assets, not an empty page.
    assert_eq!(client.get_assets_page(&0u32, &0u32).len(), 3);
    assert_eq!(client.get_active_assets_page(&0u32, &0u32, &true).len(), 3);
    // Offset still respected: starting at index 2 yields only the last one.
    assert_eq!(client.get_assets_page(&2u32, &0u32).len(), 1);
    assert_eq!(client.get_active_assets_page(&2u32, &0u32, &true).len(), 1);
    // Past the end stays empty (nothing leaks from other pages).
    assert_eq!(client.get_assets_page(&3u32, &0u32).len(), 0);
    assert_eq!(client.get_active_assets_page(&3u32, &0u32, &true).len(), 0);
    assert_eq!(client.get_active_assets_page(&0u32, &0u32, &false).len(), 0);
}
