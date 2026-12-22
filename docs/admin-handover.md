# Admin handover

Each contract (`compliance`, `asset-token`, `registry`, and `dividend`) keeps
its admin independently. The current admin proposes a successor; only that
address can accept. A new proposal replaces any existing pending proposal, and
the current admin can cancel the pending proposal at any time.

## Proposal expiry

Pending admin proposals expire. When `propose_admin` is called, the contract
records the current ledger sequence alongside the nominee, and `accept_admin`
rejects the proposal once the window has passed. This bounds how long a
compromised successor key can be used to take over the contract without the
current admin having to remember to cancel.

The window is not the same length in every contract:

| Contract | Window (`ADMIN_PROPOSAL_TTL_LEDGERS`) | At ~5s per ledger | Defined in |
|---|---|---|---|
| `compliance` | 120,960 ledgers | about 7 days | `contracts/compliance/src/lib.rs` |
| `asset-token` | 120,960 ledgers | about 7 days | `contracts/asset-token/src/lib.rs` |
| `registry` | 17,280 ledgers | about 1 day | `contracts/common/src/admin.rs` |
| `dividend` | 17,280 ledgers | about 1 day | `contracts/dividend/src/lib.rs` |

> The `dividend` row, and the statements about `dividend` administration below,
> come from its last complete source (commit `07d43c3`) and its committed
> interface spec. `contracts/dividend/src/lib.rs` is currently cut off before
> its admin functions. Re-check them when that file is restored.

An expired proposal is not cleared: `get_pending_admin` still reports the
nominee until it is replaced or cancelled, but it can no longer be accepted. To
retry, the current admin calls `propose_admin` again, which stores a fresh
ledger sequence and restarts the window. `cancel_admin_proposal` works at any
time.

## CLI walkthrough

Set the contract ID to the instance being handed over, then configure the
network and both identities. The successor identity must already exist and be
available on the selected network.

```bash
NETWORK=testnet
CONTRACT_ID="<contract-id>" # compliance, asset-token, registry, or dividend
CURRENT_ADMIN_IDENTITY=rwa-admin
NEW_ADMIN_IDENTITY=rwa-admin-successor
CURRENT_ADMIN_ADDR="$(stellar keys address "$CURRENT_ADMIN_IDENTITY")"
NEW_ADMIN_ADDR="$(stellar keys address "$NEW_ADMIN_IDENTITY")"

invoke() {
  local source="$1"
  shift
  stellar contract invoke \
    --id "$CONTRACT_ID" \
    --source "$source" \
    --network "$NETWORK" \
    -- "$@"
}

# Current admin proposes; inspect the pending nominee.
invoke "$CURRENT_ADMIN_IDENTITY" propose_admin \
  --admin "$CURRENT_ADMIN_ADDR" --new_admin "$NEW_ADMIN_ADDR"
invoke "$CURRENT_ADMIN_IDENTITY" get_pending_admin

# Successor accepts using its own identity.
invoke "$NEW_ADMIN_IDENTITY" accept_admin --new_admin "$NEW_ADMIN_ADDR"
invoke "$CURRENT_ADMIN_IDENTITY" get_admin
invoke "$CURRENT_ADMIN_IDENTITY" get_pending_admin
```

To cancel instead, the current admin runs
`invoke "$CURRENT_ADMIN_IDENTITY" cancel_admin_proposal --admin "$CURRENT_ADMIN_ADDR"`.
`get_pending_admin` then returns `None`, and an attempt to accept the cancelled
proposal fails with `NoPendingAdmin`. To replace a nominee, call `propose_admin`
again with the new address; only the latest nominee can accept.

`asset-token` has no `get_admin`; read the `admin` field of `get_metadata`
instead.

## If the current admin key is compromised

The two-step handover protects against a mistyped or unresponsive successor. It
does not protect against a stolen *current* admin key. This section covers that
case, including when a legitimate proposal is already in flight.

### What the attacker can do to a handover

The contracts cannot tell the attacker from the legitimate admin, because both
hold the same key. In all four contracts:

- **Cancel it.** `cancel_admin_proposal` needs only the current admin's
  authorization, so the attacker can cancel every rescue proposal.
- **Replace it.** A new `propose_admin` overwrites the pending nominee, after
  which the original successor's `accept_admin` fails with `Unauthorized`.
- **Take the role.** The attacker can nominate an address they control and
  accept from it straight away. There is no minimum delay between the two calls.

Once any nominee accepts, the previous admin key has no authority over that
contract. No contract has a recovery role, an admin override or an upgrade
entry point, so **a completed hostile handover cannot be reversed on-chain**.

The same rule helps the defender. `accept_admin` needs only the nominee's
authorization, so while a legitimate proposal is pending and unexpired, the
successor can complete it without using the compromised key again.

### What the attacker can do without a handover

The stolen key already has every admin power, so stopping a takeover does not
stop the damage:

| Contract | Exposure while the key is compromised | Emergency stop |
|---|---|---|
| `compliance` | Approve, suspend or remove any address; block or unblock jurisdictions. Every token using this contract as its gate is affected. | None |
| `asset-token` | Mint to any compliant address, swap the compliance contract, freeze balances, change the valuation, replace the guardian. | `pause` (admin or guardian) |
| `registry` | Change valuations, deactivate or reactivate assets, set the oracle. | None |
| `dividend` | Cancel a distribution nobody has claimed from yet, or reclaim one past its deadline. Both pay the escrow to the calling admin. | None |

An `asset-token` admin also reaches beyond that token: `registry` lets it
deactivate and reactivate the token's own entry, and `dividend` lets it create
distributions for the token. Treat that key as exposed in those contracts too.

`pause` is a limited tool here. It blocks `transfer`, `transfer_batch`,
`transfer_from`, `mint`, `mint_batch`, `burn` and `approve`, but not
`set_compliance`, `set_guardian` or the handover functions. The compromised
admin can also `unpause` and remove the guardian. Pausing from a separate
guardian key slows the attacker down; it does not contain them.

> [compliance.md](compliance.md) and [registry.md](registry.md) describe an
> emergency pause for those contracts. The current source has no `pause` entry
> point in either, so do not plan a response around one.

### Response procedure

Speed matters more than order: several contracts may be at risk, and each is
settled by whichever valid transaction lands first. Act on every contract in
parallel where you can.

1. **Remove the compromised signer from the admin account, if you can.** The
   contracts store an address, not a key. If the admin is a Stellar account
   whose remaining signers meet its high threshold, use `set_options` to remove
   the compromised signer. This locks the attacker out of every contract that
   uses that address, with no handover needed. If the compromised key meets the
   high threshold alone, the attacker can do the same to you, so do not delay.
   If the admin is a contract account, use its own signer rotation.
2. **If that is not possible, complete any legitimate pending proposal.** Check
   `get_pending_admin` on each contract. If it returns your successor, have the
   successor call `accept_admin` at once. Do not cancel or re-propose first:
   that uses the contested key and gives up your head start.
3. **Otherwise, propose a clean successor and accept immediately.** Have the
   `accept_admin` transaction ready before sending `propose_admin`. Pay for
   transactions from an uncompromised account, since the attacker can drain the
   admin account's balance or use up its sequence numbers.
4. **If the pending nominee is not yours**, overwrite it with `propose_admin`
   for your own successor and accept. Cancelling alone leaves the attacker free
   to propose again.
5. **Pause each affected `asset-token`** from the guardian key in parallel, if
   one is set.
6. **Repeat for all four contracts.** Each stores its admin separately, and
   there is one `asset-token` instance per asset. Start with `compliance`, which
   gates transfers for every token that uses it, then `asset-token`, then
   `dividend` if it holds escrow, then `registry`.

If the attacker accepts first on any contract, treat that instance as lost: tell
holders and integrators to stop using it, and plan a redeployment. If the lost
contract is `compliance`, a token whose admin you still control can be pointed
at a replacement with `set_compliance`. The replacement must already approve that
token's admin, or the call is rejected.

### After regaining control

A handover changes the admin and clears the pending proposal. It does not undo
anything else the attacker set:

- Confirm the admin on all four contracts, and that `get_pending_admin` returns
  `None`.
- `asset-token`: check `guardian`, `compliance_contract`, `paused`, `valuation`
  and `total_supply` in `get_metadata`, and review frozen balances.
- `registry`: check `get_oracle`. An oracle set by the attacker can still change
  valuations after the handover. Check valuations and active flags.
- `compliance`: review allowlist and jurisdiction changes.
- `dividend`: review cancelled and reclaimed distributions.
- Rebuild the timeline from the `proposed`, `cancelled` and `set_admin` events,
  which carry the admin address, and from each contract's other admin events.

Report a compromise caused by a contract flaw through
[SECURITY.md](../SECURITY.md), not a public issue.

### Preparing in advance

- Use an admin address that needs more than one signer, such as a multisig
  Stellar account. The contracts call `require_auth` on the stored address, so
  this needs no contract change, and it is the strongest mitigation available
  today: one stolen key can then neither cancel, propose nor act as admin.
- Use different admin addresses per contract where practical, so one compromise
  does not expose all four. `scripts/deploy.sh` sets the same admin everywhere.
- Set an `asset-token` guardian whose key is stored separately.
- Alert on every `proposed`, `cancelled` and `set_admin` event you did not plan.
- Keep planned handovers short. Have the successor ready to accept before you
  propose.

## Evaluation: a mandatory timelock on `accept_admin`

There is currently no timelock. This section evaluates adding a minimum delay
between `propose_admin` and `accept_admin`. It is an assessment for maintainers
to decide on, not a description of current behaviour.

**What it would improve**

- A hostile takeover could no longer finish within seconds. The `proposed` event
  would become an early warning.
- During the delay the legitimate admin still holds the key, so they could
  cancel or overwrite the hostile proposal and avoid permanent loss.

**What it would not fix**

- **The attacker can still cancel.** Both sides hold the same key, so each can
  cancel the other's proposals indefinitely. A fast, permanent loss becomes a
  stalemate.
- **It delays the rescue as well.** Today a pending legitimate proposal can be
  accepted at once, which is the defender's best move. With a timelock the
  attacker has the whole delay to cancel it.
- **It does not limit direct admin powers.** Minting, swapping the compliance
  contract, allowlist edits and dividend cancellation would all stay immediate,
  and the stalemate leaves the attacker more time to use them.

**Design constraints if it is adopted**

- The delay must be well below the expiry window. A one-day delay would leave
  almost no time to accept in `registry` and `dividend`, whose window is also
  about one day, so those windows would need to grow first.
- Re-proposing must restart the delay. Otherwise an attacker could let a harmless
  proposal age and then swap in their own address.
- It changes behaviour in all four contracts, so it needs a new error code,
  `VERSION` bumps and a way for clients to read the earliest acceptance ledger.

**Assessment.** A timelock alone is only a partial mitigation. It helps when the
compromise is noticed within the delay *and* someone other than the attacker can
act on it, which a single shared key does not provide. A multisig admin address
addresses the cause and is available now. A timelock becomes more useful when
combined with an independent role that can veto a proposal but cannot propose or
accept, or with a pre-set recovery address. Either would need its own limits,
since a compromised veto key could block legitimate handovers.
