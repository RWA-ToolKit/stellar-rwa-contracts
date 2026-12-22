use soroban_sdk::contracttype;

/// Why an address does, or does not, pass the compliance gate (issue #849).
///
/// Returned by the compliance contract's `eligibility_of` and by the asset
/// token's `check_eligibility`. `Allowed` is the only value for which
/// `is_allowed` returns `true`.
///
/// When several rules fail at once, the first one in the order the compliance
/// contract checks them is reported: registration, status, expiry,
/// jurisdiction, holding period.
///
/// The numeric values are part of the ABI. Never renumber or reuse them; add
/// new reasons at the end.
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Eligibility {
    /// Passes every rule; `is_allowed` returns `true`.
    Allowed = 0,
    /// No KYC record: never onboarded, removed, or pruned after expiry.
    NotRegistered = 1,
    /// A record exists but an admin suspended it.
    Suspended = 2,
    /// The approval lapsed (`expires_at != 0 && ledger >= expires_at`).
    KycExpired = 3,
    /// The record's jurisdiction is blocked.
    JurisdictionBlocked = 4,
    /// The minimum holding period has not elapsed yet.
    HoldingPeriodActive = 5,
    /// Denied without a more specific reason: a legacy `Pending`/`Rejected`
    /// record, or a compliance contract that only implements `is_allowed`.
    NotApproved = 6,
}
