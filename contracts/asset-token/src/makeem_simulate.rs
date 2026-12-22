//! Read-only dry-run variants of `transfer_batch` and `mint_batch` (#900).
//!
//! Neither function writes storage, publishes events, or requires auth, so
//! integrators can validate a batch off-chain via simulation before paying
//! for the real call. Each returns one `u32` per entry, in input order:
//! `0` means the entry passes the checks below, any other value is the
//! numeric [`Error`] code the real call would revert with for that entry.
//!
//! Not simulated: the jurisdiction holding cap (`JurisdictionCapExceeded`),
//! which panics inside its helper; a batch can still revert on it.

use soroban_sdk::{contractimpl, Address, Env, Vec};

use crate::{AssetTokenContract, AssetTokenContractClient, DataKey, Error};

#[contractimpl]
impl AssetTokenContract {
    /// Dry-run `transfer_batch`. Returns per-entry result codes (0 = ok).
    /// If the token is paused or `from` is not compliant, every entry gets
    /// that error code. Balance is checked against the running total of
    /// earlier entries, mirroring the real call.
    pub fn simulate_transfer_batch(
        env: Env,
        from: Address,
        transfers: Vec<(Address, i128)>,
    ) -> Vec<u32> {
        let meta = Self::metadata(&env);
        let mut out: Vec<u32> = Vec::new(&env);
        let gate = if meta.paused {
            Error::Paused as u32
        } else if !Self::compliant(&env, &meta.compliance_contract, &from) {
            Error::SenderNotCompliant as u32
        } else {
            0
        };
        let frozen: i128 = env
            .storage()
            .persistent()
            .get(&DataKey::FrozenBalance(from.clone()))
            .unwrap_or(0);
        let mut available = Self::balance(env.clone(), from.clone()) - frozen;
        for (to, amount) in transfers.iter() {
            let code = if gate != 0 {
                gate
            } else if amount <= 0 {
                Error::InvalidAmount as u32
            } else if !Self::compliant(&env, &meta.compliance_contract, &to) {
                Error::RecipientNotCompliant as u32
            } else if available < amount {
                Error::InsufficientBalance as u32
            } else {
                if from != to {
                    available -= amount;
                }
                0
            };
            out.push_back(code);
        }
        out
    }

    /// Dry-run `mint_batch`. Returns per-entry result codes (0 = ok).
    /// A non-admin caller or a paused token yields that error for every
    /// entry. `admin` is compared to the stored admin but is not
    /// authenticated.
    pub fn simulate_mint_batch(
        env: Env,
        admin: Address,
        recipients: Vec<(Address, i128)>,
    ) -> Vec<u32> {
        let meta = Self::metadata(&env);
        let mut out: Vec<u32> = Vec::new(&env);
        let gate = if meta.admin != admin {
            Error::Unauthorized as u32
        } else if meta.paused {
            Error::Paused as u32
        } else {
            0
        };
        let mut supply = meta.total_supply;
        for (to, amount) in recipients.iter() {
            let code = if gate != 0 {
                gate
            } else if amount <= 0 {
                Error::InvalidAmount as u32
            } else if !Self::compliant(&env, &meta.compliance_contract, &to) {
                Error::RecipientNotCompliant as u32
            } else {
                match supply.checked_add(amount) {
                    Some(s) => {
                        supply = s;
                        0
                    }
                    None => Error::Overflow as u32,
                }
            };
            out.push_back(code);
        }
        out
    }
}
