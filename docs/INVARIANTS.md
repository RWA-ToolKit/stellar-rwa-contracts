# Contract invariants

A checklist of the properties each contract maintains across all of its
functions (issue #920), for auditors and reviewers who want to verify the
contracts without reconstructing these rules from every function's doc
comment. Each invariant names where it is enforced and the tests that check it.

How to use it: when a change touches a function, check every invariant listed
for that contract still holds and that its tests still pass. A new storage
counter, index or cross-function rule belongs here in the same PR.

**Test status** (as of 2026-12-21, `main` at `ad0a9c9`):

- **ok**: the test compiles and passes once the workspace builds.
- **fails**: the test runs but fails on `main` for reasons unrelated to the invariant (listed in [Known gaps](#known-gaps)).
- **not compiled**: the test file exists but is not built, so the invariant is currently unverified.

Test paths are relative to `contracts/`.

## asset-token

| # | Invariant | Enforced in | Tests | Status |
|---|---|---|---|---|
| AT-1 | `total_supply == Σ balance(holder)` over all holders. Only `initialize`, `mint`, `mint_batch` and `burn` change supply, and each changes one balance by the same amount. Transfers move value between balances without changing the sum. | `initialize`, `mint`, `mint_batch`, `burn`, transfer paths | `asset-token/src/test.rs`: `prop_balances_sum_to_total_supply`, `prop_supply_conserved_after_operations`, `test_total_supply_tracks_mint_burn_mint_batch` | ok |
| AT-2 | Every balance and `total_supply` is ≥ 0; amounts must be positive (zero and negative are rejected). Supply arithmetic is checked: overflow fails with `Error::Overflow`, never wraps. | `check_amount`, checked arithmetic in mint/transfer | `asset-token/src/test.rs`: `test_negative_amount_rejected`, `test_mint_negative_amount_rejected`, `test_initialize_with_negative_total_supply_fails`, `test_transfer_batch_rejects_overflowing_summed_amount` | ok |
| AT-3 | `0 ≤ frozen(holder) ≤ balance(holder)`; a holder can move at most `balance − frozen`. | `freeze`, `unfreeze`, transfer paths | `asset-token/src/test_frozen_balance.rs`: `test_freeze_cannot_exceed_balance_and_unfreeze_cannot_exceed_frozen`, `test_partial_freeze_allows_available_transfer_but_rejects_frozen_portion` | ok |
| AT-4 | Value only reaches or leaves addresses the linked compliance contract allows. A transfer needs `is_allowed(from)` and `is_allowed(to)`; minting needs it for the recipient (`mint_batch` reverts entirely if any recipient fails); burning needs it for the holder; `initialize` needs it for the admin, who receives the supply. | `compliant` checks in every balance-changing path | `asset-token/src/test.rs`: `test_transfer_blocked_when_sender_not_compliant`, `test_transfer_blocked_when_recipient_not_compliant`, `test_mint_to_noncompliant_fails`, `test_mint_batch_reverts_entirely_on_noncompliant_recipient`, `test_burn_blocked_when_holder_not_compliant`, `test_initialize_reverts_when_admin_not_compliant` | ok |
| AT-5 | While paused, no balance or allowance changes: transfers, mints, burns and approvals fail with `Error::Paused`. Reads keep working. | `paused` checks | `asset-token/src/test.rs`: `test_transfer_blocked_when_paused`, `test_mint_blocked_when_paused`, `test_mint_batch_blocked_when_paused`, `test_burn_blocked_when_paused`, `test_approve_blocked_when_paused` | ok |
| AT-6 | `transfer_from` spends exactly the amount from the allowance and never more than it; an allowance belongs to one `(owner, spender)` pair. | `transfer_from`, `approve` | `asset-token/src/test.rs`: `test_transfer_from_partial_spends_reduce_allowance_exactly`, `test_transfer_from_full_spend_zeroes_allowance`, `test_transfer_from_over_allowance_rejected` | ok |
| AT-7 | A single `update_valuation` moves the valuation by at most 50% of its previous non-zero value, and the valuation is never negative. | `update_valuation` (`MAX_VALUATION_CHANGE_BPS`) | `asset-token/src/test.rs`: `test_update_valuation_oversized_change_rejected`, `test_update_valuation_negative_rejected` | ok |

## compliance

| # | Invariant | Enforced in | Tests | Status |
|---|---|---|---|---|
| CO-1 | `is_allowed(a)` is true only if `a` has a record that is `Approved`, has not reached `expires_at` (exclusive; `0` never expires), whose jurisdiction is not blocked, and whose minimum holding period, if any, has elapsed since `record_acquisition`. | `is_allowed` | `compliance/src/test.rs`: `test_is_allowed_rejects_suspended_status`, `test_expired_kyc_not_allowed`, `test_expiry_boundary_exactly_at_expiry_is_expired`, `test_zero_expiry_never_lapses`, `test_block_jurisdiction_denies_approved`, `test_holding_period_not_yet_elapsed_is_denied`, `test_holding_period_satisfied_is_allowed` | ok |
| CO-2 | `AllowlistCount` equals the number of addresses across all allowlist pages, i.e. records not yet removed or pruned, suspended ones included. | `append_to_allowlist`, `remove_from_allowlist`, `prune_expired` | `compliance/src/test.rs`: `test_allowlist_count_tracks_add_remove_suspend`, `test_get_allowlist_count_returns_zero_after_full_removal`; `compliance/src/test_compliance_summary.rs`: `prune_expired_keeps_the_counts_in_step` | ok (`prune_expired` broke this before #917) |
| CO-3 | `SuspendedCount` equals the number of records whose status is `Suspended`, so `get_compliance_summary().allowed_count + suspended_count == allowlist_count`. | `suspend`, `reinstate`, `add_to_allowlist(_batch)`, `remove`, `prune_expired` | `compliance/src/test_compliance_summary.rs`: `counts_follow_suspend_reinstate_and_remove`, `re_approving_a_suspended_address_unsuspends_it`, `prune_expired_keeps_the_counts_in_step` | ok |
| CO-4 | Every stored jurisdiction code, whether on a record, the blocked list or a cap, is exactly two uppercase ASCII letters, so lookups are case-insensitive. | `normalize_jurisdiction` on every write and read | `compliance/src/test.rs`: `test_lowercase_jurisdiction_normalized`, `test_mixed_case_jurisdiction_normalized`, `test_block_jurisdiction_is_case_insensitive` | ok |
| CO-5 | The blocked list holds each jurisdiction at most once, and `is_jurisdiction_blocked` agrees with it. | `block_jurisdiction`, `unblock_jurisdiction` | `compliance/src/test.rs`: `test_get_blocked_jurisdictions_dedups_and_unblocks`, `test_unblock_jurisdiction_restores` | ok |
| CO-6 | A holder's first-acquisition ledger is written once and never moves, so top-ups never restart a holding period. | `record_acquisition` | `compliance/src/test_jhaydeeee_record_acquisition.rs` | ok |

## registry

| # | Invariant | Enforced in | Tests | Status |
|---|---|---|---|---|
| RE-1 | Asset ids are exactly `1..=Counter`: assigned in increasing order and never reused, even after deactivation. | `register_asset` | `registry/src/test.rs`: `test_asset_ids_increment_monotonically_and_are_never_reused`, `test_get_total_asset_count_empty_and_grows` | ok |
| RE-2 | `ActiveCount` equals the number of entries with `active == true`, and `ActiveCount ≤ Counter`. | `register_asset`, `deactivate_asset`, `reactivate_asset` | `registry/src/test.rs`: `prop_active_count_matches_active_entries`, `test_active_count_excludes_deactivated`, `test_active_count_matches_asset_count_after_deactivations`, `test_reactivate_asset_restores_tvl_and_active_count` | ok |
| RE-3 | `total_value_locked() == Σ valuation` over active entries, updated with checked arithmetic: an overflow rolls the whole call back. | register, deactivate, reactivate, `update_valuation`, oracle updates | `registry/src/test.rs`: `test_tvl_running_total_matches_full_recomputation`, `test_tvl_sums_only_active`, `test_deactivate_excludes_from_tvl`, `test_register_overflows_tvl_panics_and_rolls_back` | ok |
| RE-4 | A token contract is registered at most once (`TokenContractIndex`), so no asset is counted twice in TVL. | `register_asset` | `registry/src/test.rs`: `test_duplicate_token_contract_registration_rejected`, `test_duplicate_registration_does_not_double_count_tvl` | ok |
| RE-5 | Valuations are never negative, and a deactivated asset's valuation cannot change, so it re-enters TVL at the value it left with. | `apply_valuation` | `registry/src/test.rs`: `test_negative_valuation_rejected` (ok), `test_update_valuation_on_deactivated_asset_rejected` (fails) | partly verified |
| RE-6 | The issuer and type indexes are append-only and in ascending id order, so paged reads are stable across calls. | `register_asset` | `registry/src/test_assets_page_zero_empty.rs`, `registry/src/test_ochedev6789_issuer_page_*.rs` | ok |
| RE-7 | The registry's valuation is independent of the asset-token's own `valuation` field; neither updates the other. | by design (see `docs/valuation-convention.md`) | `asset-token/src/test.rs`: `test_update_valuation` | ok |

## dividend

The dividend crate declares none of its test files and its `lib.rs` does not
compile on `main` (see [Known gaps](#known-gaps)), so every test below is
**not compiled**. The invariants are taken from the code that remains in
`dividend/src/lib.rs` and from `docs/dividend.md`.

| # | Invariant | Enforced in | Tests |
|---|---|---|---|
| DI-1 | For every distribution, `distributed ≤ total_amount`: the sum of all claims never exceeds the escrowed amount. | `claim` (`Error::OverDistributed`) | `dividend/src/test.rs`: `prop_total_claims_never_exceed_pool` |
| DI-2 | A holder's share is `floor(total_amount × basis / Σ basis)`, computed against the snapshot frozen at creation; later transfers change nobody's share. | `create_distribution_deadline` (`Snapshot`, `Supply`), `share_of` | `dividend/src/test.rs`: `prop_distribution_claims_never_exceed_proportional_share`, `test_snapshot_basis_is_immutable_after_transfer` |
| DI-3 | Each holder claims a distribution at most once. | `claim` (`Claimed(id, holder)`) | `dividend/src/test.rs`: `test_double_claim_rejected` |
| DI-4 | A snapshot has no duplicate holders and no negative balances, and the asset's supply is non-zero, so no slice of the escrow is unclaimable by construction. Only floor-rounding dust (`≤ N − 1` units) remains. | `create_distribution_deadline` | `dividend/src/test.rs`: `test_create_distribution_rejects_duplicate_holder`, `test_create_distribution_zero_supply_rejected`, `test_uneven_distribution_leaves_dust` |
| DI-5 | A completed or cancelled distribution accepts no further claims, and escrow is reclaimed at most once, only after a non-zero deadline. | `claim`, `reclaim_unclaimed` | `docs/dividend.md` "Claim deadline & reclaim policy" |

## Across contracts

| # | Invariant | Where | Tests |
|---|---|---|---|
| X-1 | Admin roles move only through a two-step handover: the current admin proposes, the proposed address accepts within `ADMIN_PROPOSAL_TTL_LEDGERS`, and nobody else can complete it. | `rwa_common::admin` in all four contracts; `docs/admin-handover.md` | `test_propose_accept_admin_moves_role_only_on_acceptance` and `test_only_proposed_successor_can_accept` in `asset-token/src/test.rs` and `compliance/src/test.rs` (ok); the registry copy fails and the dividend copy is not compiled |
| X-2 | The asset-token trusts exactly one compliance contract, and changing it requires the new contract to allow the admin. | `asset-token::set_compliance` | `asset-token/src/test.rs`: `test_set_compliance_rejects_contract_that_blocks_admin` |
| X-3 | Every contract reports a `VERSION` that is bumped with any storage or behaviour change, with a CHANGELOG entry naming the new value. | `version()`; `scripts/check_version_bump.sh` in CI | each crate's `test_version`; compliance's `test_version_returns_expected_constant` fails (it still expects `1`) |

## Known gaps

Recorded so this list does not overstate what is verified today:

- **dividend:** `contracts/dividend/src/lib.rs` was truncated by commit
  `25d37c9` (#825) and no longer compiles, and `lib.rs` declares none of
  `test.rs`, `test_claim_storage_layout.rs` and `test_snapshot_distribution.rs`.
  DI-1 to DI-5 and the dividend copy of X-1 are unverified until both are fixed.
- **registry:** `test_update_valuation_on_deactivated_asset_rejected` (RE-5) and
  `test_propose_accept_admin_moves_role_only_on_acceptance` (X-1) fail on `main`
  with host errors instead of the expected contract error; the invariants are
  enforced in code but these tests do not currently confirm it.
- **asset-token tests:** `asset-token/src/test.rs` defines `test_version` twice,
  and `lib.rs` declares test modules that are missing (`test_admin_proposal_expiry`)
  or do not compile (`test_guardian_scope`, `test_mint_batch`). The asset-token
  "ok" rows were confirmed with those excluded locally.
- **compliance tests:** the inline `test_ttl_audit` module does not compile;
  the compliance "ok" rows were confirmed with it excluded.
- **build:** the workspace does not compile on `main` with soroban-sdk 26 until
  the fixes proposed in #972 land, so "ok" above means "passes with those fixes
  applied".
