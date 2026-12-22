# Authority Matrix

Issue #345. Every contract in this workspace has its own admin address and
its own privileged methods — there is no shared access-control contract.
This document is the single place that lists every privileged (state
mutating, restricted-caller) function across all four contracts, the role
required to call it, and the error raised when the wrong address calls it.

All four contracts follow the same two patterns:

- **Admin-gated**: the caller passes an `admin: Address` argument, the
  contract loads the stored admin from instance storage, calls
  `admin.require_auth()` (so the Soroban host enforces that the *passed-in*
  address actually authorized the invocation — a caller cannot simply pass
  someone else's address), and then compares the passed-in address against
  the stored admin. A mismatch panics with `Error::Unauthorized`. Calling
  before `initialize` panics with `Error::NotInitialized`.
- **Self-authorized**: the caller passes their own address as an explicit
  argument (e.g. `from`, `holder`, `issuer`) and the method calls
  `<that address>.require_auth()`. Only that address (or one of its signers)
  can invoke it; there is no admin override.

Read-only view functions (`get_*`, `is_*`, `balance`, `total_supply`,
`version`, etc.) are omitted — they take no privileged action and have no
required role.

### Explicitly open view functions (compliance)

The following compliance functions are confirmed to be intentionally open to
any caller — no auth gate, no privileged check:

| Function | Rationale |
|---|---|
| `get_allowlist_count` | Pure O(1) counter read from instance storage. No side-effects; exposing the count to any caller is consistent with all other `get_*` view functions on this contract. Confirmed by `test_get_allowlist_count_open_to_any_caller`. |

### Events emitted by compliance (for indexers)

| Function | Topics | Data | Notes |
|---|---|---|---|
| `initialize` | `("init",)` | `admin: Address` | Emitted once at deploy time. |
| `add_to_allowlist` / `add_to_allowlist_batch` | `("approved", address)` | `(jurisdiction, expires_at, prev_jurisdiction, prev_expires_at, was_suspended)` | Emitted per address; payload carries before/after state for audit. |
| `suspend` | `("suspend", address)` | `()` | |
| `reinstate` | `("reinstat", address)` | `()` | Emitted after the status flip to `Approved` is persisted. Confirmed by `test_reinstate_emits_event`. `reinstate` does **not** renew `expires_at`; an expired-but-suspended record will be flipped to `Approved` in storage yet still fail `is_allowed` — see `test_reinstate_while_record_expired_is_deliberate_not_panic`. |
| `remove` | `("removed", address)` | `()` | |
| `block_jurisdiction` | `("blockjur",)` | `jurisdiction: String` | Idempotent; event only on first block. |
| `unblock_jurisdiction` | `("unblkjur",)` | `jurisdiction: String` | |
| `is_allowed` (expiry path) | `("expired", address)` | `expires_at: u32` | Emitted lazily at check time when a record is found to be expired. |
| `propose_admin` | `("proposed", admin)` | `new_admin: Address` | |
| `cancel_admin_proposal` | `("cancelled", admin)` | `()` | |
| `accept_admin` | `("set_admin", old_admin)` | `new_admin: Address` | |
| `set_min_holding_period` | `("minhld", holder)` | `min_ledgers: u64` | |
| `record_acquisition` | `("acquired", holder)` | `ledger: u64` | Only emitted on first acquisition; idempotent. |
| `prune_expired` | `("expired", address)` | `expires_at: u32` | One event per pruned address. |

## compliance (`contracts/compliance`)

| Function | Required role | Failure mode when called by the wrong address |
|---|---|---|
| `initialize` | Self (the `admin` being installed); only succeeds once | `require_auth` failure if that `admin` did not authorize; a second call panics `Error::AlreadyInitialized` (#1) |
| `add_to_allowlist` | Admin | `Error::Unauthorized` (#5); `Error::NotInitialized` (#2) if uninitialized |
| `add_to_allowlist_batch` | Admin | `Error::Unauthorized` (#5); a single invalid entry aborts the whole batch with `Error::InvalidExpiry` (#4) or `Error::InvalidJurisdiction` (#6) |
| `suspend` | Admin | `Error::Unauthorized` (#5) |
| `reinstate` | Admin | `Error::Unauthorized` (#5) |
| `remove` | Admin | `Error::Unauthorized` (#5) |
| `block_jurisdiction` | Admin | `Error::Unauthorized` (#5) |
| `unblock_jurisdiction` | Admin | `Error::Unauthorized` (#5) |
| `set_jurisdiction_cap` | Admin | `Error::Unauthorized` (#5); `Error::InvalidCap` (#10) above 10,000 bps |
| `prune_expired` | Admin | `Error::Unauthorized` (#5) |
| `set_min_holding_period` | Admin | `Error::Unauthorized` (#5) |
| `record_acquisition` | Admin | `Error::Unauthorized` (#5) |
| `propose_admin` | Admin | `Error::Unauthorized` (#5) |
| `cancel_admin_proposal` | Admin | `Error::Unauthorized` (#5); `Error::NoPendingAdmin` (#7) if no proposal |
| `accept_admin` | Pending admin (self) | `Error::Unauthorized` (#5) if not the proposed successor; `Error::NoPendingAdmin` (#7) if no proposal; `Error::AdminProposalExpired` (#11) once the proposal has lapsed |

## asset-token (`contracts/asset-token`)

| Function | Required role | Failure mode when called by the wrong address |
|---|---|---|
| `initialize` | Self (the `admin` being installed); only succeeds once | `require_auth` failure if that `admin` did not authorize; a second call panics `Error::AlreadyInitialized` (#1) |
| `transfer` | Self (the `from` address) | `require_auth` failure (host-level auth error) if `from` did not authorize; separately reverts with `Error::SenderNotCompliant` (#7) / `Error::RecipientNotCompliant` (#8) / `Error::Paused` (#6) / `Error::InsufficientBalance` (#4) on business-rule failure |
| `transfer_batch` | Self (the `from` address) | `require_auth` failure if `from` did not authorize; separately reverts with `Error::SenderNotCompliant` (#7) / `Error::RecipientNotCompliant` (#8) / `Error::Paused` (#6) / `Error::InvalidAmount` / `Error::InsufficientBalance` (#4) on business-rule failure |
| `mint` | Admin | `Error::Unauthorized` (#3) |
| `mint_batch` | Admin | `Error::Unauthorized` (#3) |
| `burn` | Self (the `from` address) | `require_auth` failure if `from` did not authorize |
| `approve` | Self (the `from` address) | `require_auth` failure if `from` did not authorize |
| `transfer_from` | Spender (self), within the allowance `from` approved | `require_auth` failure if `spender` did not authorize; `Error::InsufficientAllowance` (#13) without a live, sufficient allowance; otherwise reverts like `transfer` |
| `pause` | Admin **or** Guardian | `Error::Unauthorized` (#3) if the caller is neither the stored admin nor the stored guardian. The guardian is permitted to call **only** `pause`; every other admin-only function below rejects a guardian-only signature with `Error::Unauthorized` (#3). See `test_guardian_scope.rs`. |
| `unpause` | Admin | `Error::Unauthorized` (#3); a guardian-only signature is rejected |
| `update_valuation` | Admin | `Error::Unauthorized` (#3); a guardian-only signature is rejected |
| `override_valuation` | Admin | `Error::Unauthorized` (#3) |
| `set_valuation_cooldown` | Admin | `Error::Unauthorized` (#3) |
| `set_compliance` | Admin | `Error::Unauthorized` (#3); a guardian-only signature is rejected |
| `freeze_balance` | Admin | `Error::Unauthorized` (#3) |
| `unfreeze_balance` | Admin | `Error::Unauthorized` (#3) |
| `set_guardian` | Admin | `Error::Unauthorized` (#3); a guardian-only signature is rejected (the guardian cannot rotate itself) |
| `propose_admin` | Admin | `Error::Unauthorized` (#3); a guardian-only signature is rejected |
| `cancel_admin_proposal` | Admin | `Error::Unauthorized` (#3); `Error::NoPendingAdmin` (#12) if no proposal; a guardian-only signature is rejected |
| `accept_admin` | Pending admin (self) | `Error::Unauthorized` (#3) if not the proposed successor; `Error::NoPendingAdmin` (#12) if no proposal; `Error::AdminProposalExpired` (#16) once the proposal has lapsed |

## dividend (`contracts/dividend`)

| Function | Required role | Failure mode when called by the wrong address |
|---|---|---|
| `initialize` | Self (the `admin` being installed); only succeeds once | `require_auth` failure if that `admin` did not authorize; a second call panics `Error::AlreadyInitialized` (#1) |
| `create_distribution` | Admin, or the asset token's own admin | `Error::Unauthorized` (#3) |
| `create_distribution_with_payout` | Admin, or the asset token's own admin | `Error::Unauthorized` (#3) |
| `create_distribution_deadline` | Admin, or the asset token's own admin | `Error::Unauthorized` (#3) |
| `claim` | Self (the `holder` address) | `require_auth` failure if `holder` did not authorize; separately reverts with `Error::AlreadyClaimed` (#7) / `Error::NothingToClaim` (#6) on business-rule failure |
| `reclaim_unclaimed` | Admin | `Error::Unauthorized` (#3); `Error::NoDeadline` (#15) if the distribution has no deadline; `Error::DeadlineNotReached` (#14) before it; `Error::NothingToClaim` (#6) if nothing remains |
| `cancel_distribution` | Admin | `Error::Unauthorized` (#3); `Error::InvalidAmount` (#5) once a claim was paid; `Error::NothingToClaim` (#6) if already completed |
| `propose_admin` | Admin | `Error::Unauthorized` (#3) |
| `cancel_admin_proposal` | Admin | `Error::Unauthorized` (#3); `Error::NoPendingAdmin` (#12) if no proposal |
| `accept_admin` | Pending admin (self) | `Error::Unauthorized` (#3) if not the proposed successor; `Error::NoPendingAdmin` (#12) if no proposal |

## registry (`contracts/registry`)

| Function | Required role | Failure mode when called by the wrong address |
|---|---|---|
| `initialize` | Self (the `admin` being installed); only succeeds once | `require_auth` failure if that `admin` did not authorize; a second call panics `Error::AlreadyInitialized` (#1) |
| `register_asset` | Self (the `issuer` address) | `require_auth` failure if `issuer` did not authorize |
| `deactivate_asset` | Admin, or the asset token's own admin | `Error::Unauthorized` (#3) |
| `reactivate_asset` | Admin, or the asset token's own admin | `Error::Unauthorized` (#3) |
| `update_valuation` | Admin | `Error::Unauthorized` (#3) |
| `set_oracle` | Admin | `Error::Unauthorized` (#3) |
| `update_valuation_from_oracle` | Oracle configured with `set_oracle` | `Error::Unauthorized` (#3) if `oracle` is not the configured oracle; `Error::NoOracle` (#10) if none is set |
| `propose_admin` | Admin | `Error::Unauthorized` (#3) |
| `cancel_admin_proposal` | Admin | `Error::Unauthorized` (#3); `Error::NoPendingAdmin` (#8) if no proposal |
| `accept_admin` | Pending admin (self) | `Error::Unauthorized` (#3) if not the proposed successor; `Error::NoPendingAdmin` (#8) if no proposal |

## Cross-contract trust

- `asset-token.transfer`/`mint` call into `compliance.is_allowed` for both
  sender and recipient. `compliance` does not authenticate the caller of
  `is_allowed` (it is a public view function) — the security boundary is
  that only `asset-token` is configured, via admin-only `set_compliance`, to
  gate transfers on its result.
- `dividend.create_distribution` reads token balances/supply from
  `asset-token` but does not require any special role on the `asset-token`
  side beyond public view access.

## Maintaining this document

Whenever an entry point that calls `require_auth()` is added to a contract,
directly or through a helper, add a row here in the same commit. Remove the
row when the function goes away.

`scripts/check_authority_matrix.py` runs in CI (issue #843) and compares this
document with the contract sources. It fails when:

- an entry point requires authorization but has no row;
- an entry point changes state, or takes an `admin`, `caller`, `guardian`,
  `operator` or `oracle` address, without calling `require_auth`;
- a row names a function that does not exist, or claims an authorization the
  code does not perform (or the reverse);
- a contract source is truncated or cannot be parsed.

If an entry point is meant to be callable by anyone although it changes state,
give it a row whose role starts with `Permissionless` and explain why. There
are none today. Do not use such a row to silence the check for a function that
should be restricted.

The check proves that `require_auth` is reached somewhere, not that it runs on
every path or against the right address. Reviewers still verify that.

```bash
python3 scripts/check_authority_matrix.py
python3 -m unittest discover -s scripts/tests
```
