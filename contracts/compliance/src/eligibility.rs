//! The compliance rules, evaluated in one place (issue #849).
//!
//! `is_allowed` and `eligibility_of` are both derived from [`evaluate`], so the
//! boolean gate and the reported reason cannot disagree.

use rwa_common::Eligibility;
use soroban_sdk::{Address, Env};

use crate::{ComplianceStatus, DataKey, KycRecord};

/// Outcome of the first failing rule, with the data `is_allowed` publishes.
pub(crate) enum Verdict {
    Allowed,
    NotRegistered,
    NotApproved,
    Suspended,
    KycExpired {
        expires_at: u32,
    },
    JurisdictionBlocked,
    HoldingPeriodActive {
        first_acquired: u64,
        min_ledgers: u64,
        now: u64,
    },
}

impl Verdict {
    pub(crate) fn eligibility(&self) -> Eligibility {
        match self {
            Verdict::Allowed => Eligibility::Allowed,
            Verdict::NotRegistered => Eligibility::NotRegistered,
            Verdict::NotApproved => Eligibility::NotApproved,
            Verdict::Suspended => Eligibility::Suspended,
            Verdict::KycExpired { .. } => Eligibility::KycExpired,
            Verdict::JurisdictionBlocked => Eligibility::JurisdictionBlocked,
            Verdict::HoldingPeriodActive { .. } => Eligibility::HoldingPeriodActive,
        }
    }
}

/// Apply every compliance rule to `address`, stopping at the first failure.
///
/// Read-only: no storage writes, TTL extensions or events. Never panics.
pub(crate) fn evaluate(env: &Env, address: &Address) -> Verdict {
    let storage = env.storage().persistent();
    let Some(record) = storage.get::<DataKey, KycRecord>(&DataKey::Record(address.clone())) else {
        return Verdict::NotRegistered;
    };
    match record.status {
        ComplianceStatus::Approved => {}
        ComplianceStatus::Suspended => return Verdict::Suspended,
        _ => return Verdict::NotApproved,
    }
    let now = env.ledger().sequence();
    // Boundary semantics (issue #341): `expires_at` is exclusive. A record
    // is still valid at `expires_at - 1`, and lapses starting exactly at
    // ledger `expires_at` (i.e. `now >= expires_at` is expired, not
    // `now > expires_at`). This matches `add_to_allowlist`, which already
    // rejects `expires_at <= now` as already-expired at creation time.
    if record.expires_at != 0 && now >= record.expires_at {
        return Verdict::KycExpired {
            expires_at: record.expires_at,
        };
    }
    if storage
        .get(&DataKey::Blocked(record.jurisdiction))
        .unwrap_or(false)
    {
        return Verdict::JurisdictionBlocked;
    }
    // Minimum holding period check (issue #454).
    // If a holding period has been set for this address, verify that
    // enough ledgers have elapsed since the first recorded acquisition.
    // Burning tokens (address == zero / the contract itself) should always
    // be permitted; we cannot detect that case from inside the compliance
    // contract, so we rely on the caller not registering a holding period
    // for the burn address. If no `FirstAcquiredLedger` entry exists we
    // fail-open (treat the period as satisfied) so existing holders whose
    // acquisition was never recorded are not inadvertently locked out.
    let min_ledgers: u64 = storage
        .get(&DataKey::MinHoldingPeriod(address.clone()))
        .unwrap_or(0);
    if min_ledgers > 0 {
        if let Some(first_acquired) =
            storage.get::<DataKey, u64>(&DataKey::FirstAcquiredLedger(address.clone()))
        {
            let now = now as u64;
            if now < first_acquired.saturating_add(min_ledgers) {
                return Verdict::HoldingPeriodActive {
                    first_acquired,
                    min_ledgers,
                    now,
                };
            }
        }
    }
    Verdict::Allowed
}
