# Admin handover

Each contract (`compliance`, `asset-token`, `registry`, and `dividend`) keeps
its admin independently. The current admin proposes a successor; only that
address can accept. A new proposal replaces any existing pending proposal, and
the current admin can cancel the pending proposal at any time.

## Proposal expiry

Pending admin proposals expire. When `propose_admin` is called, the contract
records the current ledger sequence alongside the nominee. The proposal can be
accepted only within `ADMIN_PROPOSAL_TTL_LEDGERS` ledgers of that sequence. The
window is **not** the same in every contract:

| Contract | `ADMIN_PROPOSAL_TTL_LEDGERS` | Approx. window (~5s ledgers) | Proposal made at ledger `L`: last ledger that can accept | Error when expired |
| --- | --- | --- | --- | --- |
| `compliance` | `7 * 17_280` = 120,960 | 7 days | `L + TTL - 1` (expired from `L + TTL`) | `AdminProposalExpired` (#11) |
| `asset-token` | `7 * 17_280` = 120,960 | 7 days | `L + TTL` | `AdminProposalExpired` (#16) |
| `dividend` | `17_280` | 1 day | `L + TTL` | `AdminProposalExpired` (#18) |
| `registry` | `17_280` (shared helper in `rwa-common`) | 1 day | `L + TTL` | none; see below |

Check these values against the source before relying on them: the constants are
in each contract's `lib.rs` (or `rwa-common` for `registry`).

`registry` has no `AdminProposalExpired` error variant. Its `accept_admin` maps
the shared helper's expiry outcome onto its own error enum, and that mapping
does not compile on `main` yet. Until it is repaired, treat any failed accept
after the window as expired and re-propose; do not rely on a specific error code
for `registry`.

The window bounds how long a compromised successor key could take over the
contract without the current admin having to remember to cancel. After it
elapses, `accept_admin` fails and the pending proposal can no longer be
accepted. Expiry is only enforced at accept time. `get_pending_admin` still
reports the nominee until it is replaced or cancelled. (`compliance` also tries
to clear a stale proposal during an expired accept, but the failed invocation is
rolled back, so the nominee stays readable.) To retry, the current admin must
call `propose_admin` again, which stores a fresh ledger sequence and restarts
the window. `cancel_admin_proposal` continues to work at any time.

## Key management

The admin address controls the privileged functions listed in
[`AUTHORITY_MATRIX.md`](AUTHORITY_MATRIX.md): minting, pausing, allowlist and
jurisdiction changes, valuation updates, dividend reclaim and cancellation, and
the handover itself. A single software key is the weakest option for that role:
one leaked key lets an attacker use all of these at once. The contracts
also do not refuse a single-key admin, so this is an operating decision.

Recommendations for production deployments:

- **Use a hardware-backed key or a multisig admin.** Prefer a hardware wallet,
  or a Stellar account or smart-account contract that requires several signers
  before it authorizes. Avoid a single key on a server, in CI, or in a shared
  secret store.
- **Know what the contract checks.** The contracts do not inspect the type of
  admin address. Each privileged call and `accept_admin` calls `require_auth`
  on the address, so the requirement is whatever that account needs to
  authorize a Soroban invocation. For a classic Stellar account, set the signer
  weights and thresholds so that no single signer can authorize alone. For a
  contract account, its `__check_auth` must enforce the policy. Test either
  setup on the target network before using it, for example by simulating an
  admin-only call and confirming it is rejected without the required signatures.
- **Keep roles separate.** The asset-token guardian can only call `pause` (see
  the authority matrix). Give it its own key rather than the admin key.
- **Keep signers in separate custody** and record the signer set, threshold and
  owner of each signer in your operations log. Update that record on every
  signer change.

### Handover with a multisig admin

Use the same three steps as the script below: propose, accept, verify. The
differences are who must sign each step and when you check.

Before the handover:

- Confirm the current admin on each contract with `get_admin` and check that it
  matches your records.
- Confirm the successor address through a channel other than the one that
  carries the transaction. Check its signer set and threshold, and confirm that
  its signers can authorize a test invocation on the target network.
- Check `get_pending_admin`. If a proposal already exists and you did not make
  it, cancel it and investigate before going on.
- Plan to accept within the window in the table above for that contract.
- Monitor the `proposed`, `prop_new`, `prop_repl`, `cancelled` and `set_admin`
  events for each contract (see [`EVENTS.md`](EVENTS.md)). A `prop_repl` you did
  not schedule means the proposal was replaced: cancel the proposal and
  investigate. `dividend` does not emit `prop_new` or `prop_repl` yet.

Proposing (current multisig admin):

- `propose_admin` needs the current admin's signers to reach their threshold,
  because it authorizes `admin`. Collect those signatures with your signing
  workflow.
- Confirm `get_pending_admin` returns the intended successor, and that the
  `proposed` event (and `prop_new` or `prop_repl`) matches.

Accepting (successor multisig):

- `accept_admin(new_admin)` calls `new_admin.require_auth()`. The successor's
  required signers must authorize this invocation. The nominee address alone is
  not enough.
- The accept must land within the contract's window.

After the handover:

- `get_admin` returns the successor, and `get_pending_admin` returns `None`.
- The `set_admin` event has topic `(set_admin, old_admin)` and data
  `new_admin`.
- Simulate an admin-only call signed by the old admin, and confirm it is
  rejected with `Unauthorized`. Use `--send=no` for the simulation.
- Remove the old admin's signers from any runbook or automation that can still
  sign for it, and update the signer record.

### Using the script with a multisig admin

The script below assumes that each identity is a single key. For a multisig
admin, replace the single-identity `--source` calls with your multisig signing
flow. Keep the same order: propose, verify the nominee, accept, verify the
result.

## Handover steps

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
