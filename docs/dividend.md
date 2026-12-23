# Dividend Contract

**Who should read this:** Integrators building distribution and claim flows,
issuer operators funding or cancelling distributions, and auditors reviewing
eligibility snapshots, payout accounting, and authorization rules.

Distributes yield/dividends to asset-token holders in proportion to their
holdings. An issuer funds a distribution with a payment token; each holder then
claims their share, paid from escrow held by this contract.

- Testnet: `CAR4XY3CEBQWFOL27JEWFW34KXSIZA7RFKDQMEIV7ZU723RWY37I2SYX`

## Multi-asset / cross-token dividends (issue #730)

`create_distribution` already accepts an explicit `payment_token`, so an issuer
can fund and pay a distribution in any SAC/SEP-41 token (e.g. USDC) while the
holder snapshot still comes from a different RWA asset token. To make the
default explicit and keep the single-token API backward compatible,
`create_distribution_with_payout(admin, asset_token, payout_token, total_amount,
eligible)` is also available: pass `Some(payout_token)` for a cross-token
distribution, or `None` to default the payout token to `asset_token`. The chosen
token is stored as `Distribution.payment_token`, is the token escrowed at
creation, and is the token transferred on every `claim`. Cross-token payouts are
covered end to end by `test_cross_token_distribution_end_to_end`.

## Known limitation: one payment token per distribution (issue #918)

A distribution pays out in exactly one token. An issuer who wants to pay one
dividend event partly in a stablecoin and partly in another asset (say 70% USDC
and 30% EURC) creates **one distribution per payment token**. A single
distribution holding a `payment_tokens: Vec<(Address, i128)>` was considered
and deliberately not adopted:

- **One token's failure would block the others.** Each claim would transfer
  every token in turn, so a holder who cannot receive one of them (no
  trustline, or a frozen or deauthorized SAC balance) could not claim the rest
  either. With separate distributions, a failed claim in one token leaves the
  holder's other claims unaffected.
- **Claim cost grows with the number of tokens.** Every claim would make one
  cross-contract transfer per token, on top of the per-claim cost described in
  [Holder-snapshot scaling limits](#holder-snapshot-scaling-limits-issue-429).
- **It changes the stored `Distribution` layout.** `total_amount`,
  `distributed` and `payment_token` would all become per-token, along with
  reclaim, cancel and the events. That is an incompatible storage and ABI
  change for a case that separate records already cover.

### Splitting one dividend across several tokens

1. Create one distribution per payment token, passing the **same** `eligible`
   snapshot and the same `deadline` to each. Each holder's share is computed
   independently against the identical snapshot, so every holder receives the
   same proportion of each token's amount.
2. Rounding dust (see [Rounding & dust](#rounding--dust-issue-4)) is per
   distribution, so a split leaves at most `N - 1` units of dust per token,
   not per event.
3. Holders claim each distribution separately; `claimable` reports their
   share of each.

**Atomicity.** A Soroban transaction carries a single contract invocation, so
the distributions are created in separate transactions. If a later one fails
(for example, insufficient balance of the second token), the earlier ones are
already funded. Cancel them before any claim (see
[Cancellation event](#cancellation-event-issue-588)) or retry the failed one.
Check the admin's balance of every token before starting.

**Reporting.** The distributions share an `asset_token`, so they appear
together, with consecutive ids, in `get_distributions_for_asset`. Record which
ids form one dividend event off-chain, or create them back to back so they share
a creation ledger.

Revisit this if issuers routinely split payouts across more than two tokens, or
need the split to be all-or-nothing on chain. That would call for a wrapper
contract that creates and funds the per-token distributions in one invocation.

## Proportional formula

At claim time a holder can claim:

```
claimable = total_amount * balance(holder) / total_supply
```

where `balance` and `total_supply` are represented in the asset token's raw
integer units. Integer division floors the result. With an asset token using
zero decimals, fractional holdings cannot be represented and a small claim can
round to zero, making it unclaimable. Each holder can claim a given
distribution **once**.

### Rounding & dust (issue #4)

Flooring means each holder's payout can fall short of their exact
proportional share by a fractional remainder. These losses accumulate rather
than cancel. For `N` eligible holders, the total dust left stranded in
escrow after everyone claims is bounded by `0 <= dust <= N - 1` units of
`payment_token` (derived from `sum(total_amount * balance_i / supply) =
total_amount` exactly, so the sum of the `N` per-holder fractional losses is
< `N`, and — being an integer — is at most `N - 1`). This is expected,
documented behaviour: rounding some holder up instead would let total claims
exceed `total_amount`. See `reclaim_unclaimed` and `withdraw_unclaimed` for
mechanisms that can recover stranded funds, and
`test_uneven_distribution_leaves_dust` in `test.rs` for a worked example.

## `Distribution`

| Field            | Type      | Meaning                              |
|------------------|-----------|--------------------------------------|
| `id`             | `u64`     | Distribution id (1-based)            |
| `asset_token`    | `Address` | Token whose holders are paid         |
| `payment_token`  | `Address` | Token used to pay (e.g. a SAC)       |
| `total_amount`   | `i128`    | Total escrowed for the distribution  |
| `distributed`    | `i128`    | Amount paid out, including claims and admin recovery |
| `snapshot_ledger`| `u32`     | Ledger at creation (reference)       |
| `created_at`     | `u32`     | Ledger at creation                   |
| `completed`      | `bool`    | True once `distributed >= total` **or** the distribution was cancelled |
| `cancelled`      | `bool`    | True if `cancel_distribution` was called (issue #428). Distinguishes a cancelled distribution from a fully-paid one: both set `completed = true`, but only a cancelled distribution also sets this flag. Always `false` for distributions that reach completion through normal claims or `reclaim_unclaimed`. |
| `deadline`       | `u32`     | Ledger after which claims stop and admin may reclaim; `0` = no deadline |

## Claim deadline & reclaim policy (issue #2)

**Policy, decided up front:**

1. `deadline == 0` (the default, via `create_distribution`) means there is no
   deadline: the distribution is claimable forever and can never be
   reclaimed.
2. `create_distribution_deadline(..., deadline)` sets a ledger sequence
   number after which `claim` is rejected with `DeadlinePassed (#13)`. Up to
   and including that ledger, claiming works normally.

   **Clock choice:** the deadline is a **ledger sequence number**, compared
   against `env.ledger().sequence()` — never against
   `env.ledger().timestamp()`. Ledger sequence numbers are assigned by
   consensus and are identical for every validator, so the boundary is
   deterministic: a claim in ledger `L` succeeds iff `deadline == 0 ||
   L <= deadline`, and fails with `DeadlinePassed (#13)` once `L > deadline`.
   Wall-clock timestamps, by contrast, are validator-supplied and can drift
   by a few seconds between nodes; a timestamp-based deadline would let a
   claim land on either side of the boundary depending on which validator
   closed the ledger. Because no timestamp is consulted, there is no
   tolerance window to tune and no clock-skew manipulation surface. The same
   rule applies to `reclaim_unclaimed` and to the deadline check in
   `withdraw_unclaimed`: recovery is permitted only once
   `env.ledger().sequence() > deadline`. The exact boundary is covered by
   `test_claim_at_exact_deadline_ledger` and
   `test_claim_one_ledger_after_deadline` in `contracts/dividend/src/test.rs`.
=======
3. After the deadline passes, and **only** the contract **admin** (not the
   issuer, not any holder) may call `reclaim_unclaimed(admin, distribution_id)`
   to sweep `total_amount - distributed` out of escrow to the admin. This is
   restricted to admin because the admin is the party that funded the escrow;
   allowing any other role to reclaim would let a non-funder walk off with
   holder-entitled funds.
4. Reclaiming marks the distribution `completed` (as if fully claimed) and
   clears its snapshot/supply storage. Reclaiming twice, reclaiming before
   the deadline (`DeadlineNotReached (#14)`), or reclaiming a distribution
   with no deadline set (`NoDeadline (#15)`) are all rejected.

## Minimum-age withdrawal (issue #453)

The contract admin may call
`withdraw_unclaimed(admin, distribution_id, recipient, min_age_ledgers)` on a
distribution once `current_ledger - created_at >= min_age_ledgers`. This path
does not require a claim deadline; the caller supplies the minimum age for
each withdrawal. It transfers only `total_amount - distributed`, so prior
holder payouts are untouched. The distribution is marked completed and its
claim snapshot is removed to prevent further claims. Calls before the minimum
age fail with `DistributionTooYoung (#16)`; calls with no remaining balance
fail with `NothingToClaim (#6)`. A `withdraw` event records the admin, recipient,
distribution id, and amount. If a claim deadline was configured, withdrawal
also waits until that deadline passes (`DeadlineNotReached (#14)` otherwise).

## Cross-contract interfaces

```rust
#[contractclient(name = "AssetClient")]
pub trait AssetInterface {
    fn balance(env: Env, id: Address) -> i128;
    fn total_supply(env: Env) -> i128;
}

#[contractclient(name = "TokenClient")]
pub trait TokenInterface {
    fn transfer(env: Env, from: Address, to: Address, amount: i128);
}
```

## Functions

- `initialize(admin)` — sets admin. Once only.
- `create_distribution(admin, asset_token, payment_token, total_amount, eligible) -> u64` —
  admin auth; validates `eligible`, then pulls `total_amount` of `payment_token`
  from the admin into the contract's escrow and freezes `eligible` as the
  entitlement snapshot. `InvalidAmount (#5)` if `total_amount <= 0` or an
  `eligible` entry is negative; `ZeroSupply (#8)` if the asset has no supply;
  `DuplicateHolder (#11)` if an address is repeated in `eligible`. Validation
  runs before the escrow transfer, so a rejected call moves no funds.
  Equivalent to `create_distribution_deadline(..., 0)` — no deadline.
- `create_distribution_deadline(admin, asset_token, payment_token, total_amount, eligible, deadline) -> u64` —
  same as above, plus sets the claim `deadline` (see policy above).
- `claimable(distribution_id, holder) -> i128` — the holder's remaining share
  (0 if already claimed / holds nothing / empty supply).
  **Panics** in two cases:
  - `DistributionNotFound (#4)` — if `distribution_id` does not exist.
  - `ArithmeticOverflow (#10)` — if `total_amount * snapshot_balance` does not
    fit in an `i128` (i.e. the product overflows 128-bit signed arithmetic).
    Integrators must ensure that `total_amount * max_holder_balance < i128::MAX`
    before creating a distribution; see `test_claimable_overflow_guarded` in
    `contracts/dividend/src/test.rs` for the concrete assertion.
- `claim(distribution_id, holder)` — holder auth; pays the claimable amount from
  escrow, marks claimed, updates `distributed`/`completed`. Errors:
  `AlreadyClaimed (#7)`, `NothingToClaim (#6)`, `DeadlinePassed (#13)`.
- `reclaim_unclaimed(admin, distribution_id) -> i128` — admin auth; after the
  deadline, sweeps `total_amount - distributed` to the admin. Errors:
  `NoDeadline (#15)`, `DeadlineNotReached (#14)`, `NothingToClaim (#6)`.
- `withdraw_unclaimed(admin, distribution_id, recipient, min_age_ledgers) -> i128` —
  admin auth; after the requested number of ledgers since creation, transfers
  the remaining amount to `recipient`. Errors: `DistributionTooYoung (#16)` or
  `NothingToClaim (#6)`.
- `cancel_distribution(admin, distribution_id)` — admin auth; returns escrowed
  funds to the issuer. Only works while nothing has been claimed (`distributed == 0`).
  Errors: `InvalidAmount (#5)` if any claim has been made. Emits a `cancel`
  event on success (see [Cancellation event](#cancellation-event-issue-588)).
- `get_distribution(distribution_id) -> Distribution` — `DistributionNotFound (#4)`.
- `get_distributions_for_asset(asset_token) -> Vec<Distribution>`
- `has_claimed(distribution_id, holder) -> bool`
- `claimed_amount(distribution_id, holder) -> i128` — returns the amount
  already paid for this claim, or `0` when the holder has not claimed.
- `get_admin() -> Address`
- `propose_admin(admin, new_admin)` — admin auth; records a pending successor.
  The role does not move yet.
- `accept_admin(new_admin)` — pending successor's auth; completes the handover.
- `cancel_admin_proposal(admin)` — admin auth; clears the pending successor.
  See [issue #4](fixes/issue-4.md) for the rationale and the
  [CLI handover walkthrough](admin-handover.md).

## Errors

| Code | Name                 | Cause                                |
|------|----------------------|--------------------------------------|
| 1    | AlreadyInitialized   | double init                          |
| 2    | NotInitialized       | used before init                     |
| 3    | Unauthorized         | non-admin create                     |
| 4    | DistributionNotFound | unknown distribution id              |
| 5    | InvalidAmount        | `total_amount <= 0`, or an `eligible` entry has a negative balance |
| 6    | NothingToClaim       | claimable is zero                    |
| 7    | AlreadyClaimed       | holder already claimed this dist     |
| 8    | ZeroSupply           | `asset_token` total supply is `<= 0` |
| 9    | OverDistributed      | a claim would push `distributed` past `total_amount` |
| 10   | ArithmeticOverflow   | `total_amount * balance`, the snapshot total, or the running `distributed` total would overflow `i128` |
| 11   | DuplicateHolder      | the same address appears more than once in `eligible` |
| 12   | NoPendingAdmin       | admin handover operation has no pending proposal |
| 13   | DeadlinePassed       | claim attempted after the distribution deadline |
| 14   | DeadlineNotReached   | recovery attempted before the distribution deadline |
| 15   | NoDeadline           | reclaim attempted when the distribution has no deadline |
| 16   | DistributionTooYoung | withdrawal attempted before the minimum age |

## Events

| Topic     | Data                       | When                |
|-----------|----------------------------|---------------------|
| `init`    | admin                      | initialize          |
| `created` | (admin) → (id, total)      | distribution funded |
| `claim`   | (holder) → (id, amount)    | holder claims       |
| `withdraw` | (admin) → (id, recipient, amount) | remaining escrow withdrawn |
| `cancel`  | (admin) → distribution_id  | distribution cancelled |
| `set_admin` | (old_admin) → new_admin | admin handed over    |

### Cancellation event (issue #588)

`cancel_distribution` emits exactly one event per successful call:

| Topic      | Data              | When                          |
|------------|-------------------|-------------------------------|
| `("cancel", admin)` | `distribution_id: u64` | `cancel_distribution` succeeds |

- The event is emitted **only** on a successful cancellation, i.e. while
  nothing has been claimed yet (`distributed == 0`). A rejected call (any claim
  already made, `InvalidAmount (#5)`) emits nothing and changes no state.
- It signals two things to indexers: the escrowed `total_amount` has been
  refunded to the issuer, and the distribution is now `completed = true` with
  `cancelled = true`. No further `claim` events can follow for that id.
- Because the event carries the `admin` in its topic and the
  `distribution_id` in its data, the indexing API can reconstruct cancellation
  activity without polling raw storage.

## Storage / TTL

Listing of the contract `DataKey` variants and their storage behaviour. This
table is generated from the `DataKey` enum in `contracts/dividend/src/lib.rs`
via `scripts/generate_storage_docs.py` and reflects the snapshot-based
distribution model (issue #163): `Snapshot` and `Supply` freeze the
entitlement basis at `create_distribution` time, and `AssetIds` indexes
distributions per asset token (issue #166).

| Key | Payload | Storage | TTL / Notes |
|-----|---------|---------|-------------|
| `Admin` | - | instance | set once in `initialize`; never removed |
| `Counter` | - | instance | monotonically increasing distribution id |
| `Ids` | - | unused | legacy variant kept in the enum for ABI/storage-key stability; not read or written by any function |
| `Dist(u64)` | distribution id | persistent | `extend_ttl` on create and on every `claim`/`complete` update |
| `Claimed(u64, Address)` | distribution id, holder | persistent | set once per `(distribution, holder)` on `claim`; no explicit `extend_ttl` call |
| `AssetIds(Address)` | asset token | persistent | `Vec<u64>` of distribution ids for that asset token; appended and TTL-extended on every `create_distribution` |
| `Supply(u64)` | distribution id | persistent | snapshot total supply (the `claimable` denominator), frozen at creation; TTL-extended on create; removed once the distribution completes |
| `Snapshot(u64)` | distribution id | persistent | the frozen `eligible: Vec<(Address, i128)>` entitlement list; TTL-extended on create; removed once the distribution completes |

## Security considerations

- Funds are **escrowed** in the contract at creation, so payouts can't exceed
  what was funded.
- Double-claim is prevented by a per-`(distribution, holder)` claimed flag.
- Entitlements come from a **creation-time snapshot**: `create_distribution`
  takes an admin-supplied `eligible: Vec<(Address, i128)>` and freezes it, and
  every holder's share is `total_amount * snapshot_balance / sum(snapshot)`.
  Post-creation asset-token transfers cannot inflate or dilute a share.
- **Trust assumption (issue #293):** the `eligible` list is *not* cross-checked
  against `AssetClient::balance`. A malicious or buggy admin can assign shares
  to addresses/amounts unrelated to real holdings. Building an `eligible` list
  that mirrors the asset token's holders is the caller's responsibility. The
  contract only enforces structural sanity: each entry's balance must be
  non-negative (issue #291) and no address may appear twice (issue #290) — a
  duplicate would otherwise be counted in the denominator but be unclaimable,
  permanently stranding that slice of the escrow. The only asset-token value
  read at creation is `total_supply()`, used as a non-zero check; see
  [Known trust assumptions in `SECURITY.md`](../SECURITY.md#known-trust-assumptions)
  (issue #851).
- **`asset_token` validation (issue #674):** `create_distribution` (and
  `create_distribution_deadline`) performs an early sanity cross-contract call
  to the supplied `asset_token` — it invokes `version()` on the token before
  any funds are escrowed. If the address does not implement the expected
  asset-token interface (e.g. it is an EOA, an unrelated contract, or a
  malformed address), the probe fails and the whole `create_distribution` call
  is rejected, so no distribution is stored and no funds move. This turns what
  would otherwise be a deferred failure into a fail-fast check at creation
  time. Note that this is only a *sanity* check: it confirms the address
  responds to the asset-token interface, not that its balances are meaningful
  or that the admin picked the intended token. Choosing the correct
  `asset_token` remains the admin's responsibility. If validation were ever
  bypassed or the token later became unreachable, the failure would surface at
  `claim` time (the `balance`/`total_supply` cross-contract calls would trap),
  potentially after funds were already locked into the distribution — which is
  exactly the failure mode this early probe is meant to prevent.
=======

## Holder-snapshot scaling limits (issue #429)

The holder snapshot is stored as a single persistent ledger entry
(`DataKey::Snapshot(id)`, type `Vec<(Address, i128)>`).  Two hard limits
follow from this layout.  Neither is currently enforced by the contract; both
are documented here so integrators can account for them before deploying.

### Limit 1 — snapshot size at creation time

`create_distribution` / `create_distribution_deadline` receives the entire
`eligible` list as a transaction argument and writes it as one ledger entry.
Soroban caps both the total serialised size of a transaction's arguments and
the maximum size of a single ledger entry.  As of Soroban protocol 21+:

* A single persistent ledger entry may not exceed **~64 KB** serialised.
* A create-distribution transaction argument may not exceed the host's
  per-transaction byte limit.

**Measured (issue #909, soroban-sdk 26.1.1).** The entry-size limit bundled
with the SDK for Mainnet is **65,536 bytes**. An `(Address, i128)` entry for
an account (`G…`) holder serialises to exactly **76 bytes**, so the written
ledger entry is `80 + 76·N` bytes for a short storage key (`DataKey::Snapshot(id)`
adds about 24 more). Measured written sizes:

| Holders (N) | Ledger entry written | Share of 65,536 |
|------------:|---------------------:|----------------:|
| 100         | 7,680 B              | 12%             |
| 500         | 38,080 B             | 58%             |
| 800         | 60,880 B             | 93%             |
| 860         | 65,440 B             | 99.9%           |
| 870         | 66,200 B             | **over**        |

So a single distribution tops out at about **860 account holders** (contract
`C…` holders encode 4 bytes smaller, about 900). The per-transaction write
limit (132,096 bytes) and the transaction-size limit are not reached first.

**Consequence:** If the admin supplies more than about 860 holders, the
`create_distribution` call will fail with a host resource or ledger-entry size
error before any funds move.  There is no explicit error code for this; the
failure occurs inside the host before contract code runs.

**Recommendation:** Keep each distribution under ~750 holders.  If the asset
token has more holders, split the population into multiple distributions with
disjoint `eligible` lists that together cover all holders.  The compliance
contract uses pages of 200 as its analogous limit (issue #177).

### Limit 2 — per-claim CPU/memory cost

`claim` calls `claimable`, which calls `snapshot_balance`.
`snapshot_balance` deserialises the *entire* `Snapshot(id)` entry and
performs a linear scan to find the calling holder.

This means:

* Every claim reads and decodes the full `N`-entry snapshot, regardless of
  where the holder appears in it.
* CPU instructions and read-bytes ledger cost grow **O(N)** with the number of
  eligible holders — the last claimer pays the same cost as the first.
* The cost is far below the per-transaction limits at any `N` that can be
  created. Measured (issue #909) with a contract that stores the same
  `Vec<(Address, i128)>` and scans it for the **last** holder, natively:
  860 holders took 1.81 M CPU instructions and 174 KB of memory (limits:
  600 M and 40 MiB), and the claim reads one entry of about 65 KB (limit:
  200,000 bytes). Wasm execution costs several times the native CPU figure,
  which still leaves two orders of magnitude of headroom.

**Consequence:** claims are not the binding limit; snapshot size at creation
is. A distribution that could be created can be claimed from.

**Recommendation:** Keep each distribution to about 750 holders, leaving
headroom below the ~860 creation limit.  A future version of
this contract may replace the linear scan with a `Map`-keyed snapshot to
reduce per-claim cost to O(1).

### Summary

| Limit              | Root cause                          | Practical cap    |
|--------------------|-------------------------------------|------------------|
| Creation size      | Single 65,536-byte ledger entry     | ≈ 860 account holders (measured) |
| Per-claim CPU cost | Full snapshot deserialise + O(N) scan | not binding below the creation limit |

Both limits are **silent**: the contract emits no custom error; the failure
comes from the Soroban host.  Admins must account for these bounds when
constructing the `eligible` list.

### Partial and streaming claims (issue #909)

Issue #909 asked whether holders should be able to claim in installments, or
the admin's reclaim be streamed, as holder sets grow. Evaluated against the
measurements above, neither addresses a limit the contract can actually hit:

- **`reclaim_unclaimed` does not grow with the holder set.** It reads the
  distribution record, makes one token transfer of the whole remainder, and
  deletes the `Snapshot` and `Supply` entries. Deleting an entry writes no
  bytes, so its cost is the same for 10 holders or 860.
- **A claim is already per holder.** Each holder claims their own share in
  their own transaction, so no transaction pays for more than one holder's
  transfer. Splitting one holder's claim into installments would repeat the
  dominant cost, reading and scanning the snapshot, once per installment, and
  would need a per-holder "claimed so far" amount instead of the current
  `Claimed` flag, making claims more expensive, not less.
- **The real ceiling is creation**, at about 860 holders per distribution,
  because the snapshot is one ledger entry.

**Decision:** no partial-claim mechanism. Holder sets above about 750 are
served today by splitting the holders into several distributions with
disjoint `eligible` lists, each funded with its share of the payout
(`total_amount` in proportion to that group's share of the summed balances).

**If one distribution must exceed ~860 holders,** the change worth making is
to the snapshot layout, not to claims: store one entry per holder
(`Snapshot(id, holder) -> i128`), written in pages by an admin
`add_to_snapshot` call before the distribution opens. That removes the size
ceiling and makes each claim read one small entry instead of the whole list,
at the price of one ledger entry (and its rent) per holder and a multi-step
creation flow that must not open for claims until complete. It is a storage
layout change to a contract whose source does not currently compile on
`main` (`contracts/dividend/src/lib.rs` was truncated by 25d37c9), so it is
left as a design note until that is fixed and a holder set this large is a
real requirement.

## Record dates: distributions from a snapshot (#728)

An RWA dividend is normally owed to whoever held the token on a *record date*,
not whoever holds it when they get round to claiming. Two pieces do that:

1. **`asset-token::snapshot(admin) -> id`** fixes every balance at the current
   ledger. It costs O(1): a holder's balance is only written down the first
   time it changes after the snapshot (the ERC20Snapshot approach), so
   holders who never move cost nothing. Read it back with
   `balance_at(id, holder)` and `total_supply_at(id)`.
2. **`dividend::create_distribution_snapshot(admin, asset_token,
   payment_token, total_amount, snapshot_id, holders, deadline)`** sizes the
   distribution on `balance_at(snapshot_id, …)` for each listed holder. The
   balances come from the token itself rather than from the caller, so they
   are verifiable on chain. Holders with zero at the snapshot are left out.

Eligibility was already frozen at *creation* time: `create_distribution` stores
the eligible list, so later transfers never change anyone's share. What the
snapshot adds is that the frozen balances are the token's own record at a
chosen ledger, not numbers the admin supplied.

```text
snap = asset.snapshot(admin)          # record date
...                                   # trading continues
dividend.create_distribution_snapshot(admin, asset, usdc, 1_000_000, snap, holders, 0)
```

`balance_at` walks the snapshots taken after the one asked for, so its cost
grows with how many snapshots followed. Taking one per distribution keeps that
small. While at least one snapshot exists, the first balance change per holder
per snapshot also writes one small entry, which adds one ledger entry to that
transfer's footprint.
