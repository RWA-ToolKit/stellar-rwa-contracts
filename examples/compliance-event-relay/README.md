# Compliance event relay (reference implementation)

A minimal relay that follows the RWA contracts' events through Stellar RPC
(`getEvents`) and forwards each one, as a flat JSON record, to an off-chain
compliance or transaction-monitoring system (issue #913). It is a starting
point to adapt, not a hosted service: it has no database and keeps only a
cursor file.

```text
asset-token / compliance / registry / dividend
        │  contract events
        ▼
Stellar RPC getEvents ──► relay ──► webhook (POST, HMAC-signed)  or  stdout (NDJSON)
                            │
                            └── .relay-cursor.json (resume point)
```

## Run it

Requires Node.js 22.12 or newer.

```bash
cd examples/compliance-event-relay
npm install

export RPC_URL=https://soroban-testnet.stellar.org
export CONTRACT_IDS=$COMPLIANCE_ID,$ASSET_ID,$REGISTRY_ID,$DIVIDEND_ID
export CONTRACT_LABELS=$COMPLIANCE_ID=compliance,$ASSET_ID=asset-token,$REGISTRY_ID=registry,$DIVIDEND_ID=dividend

npm start                                   # NDJSON on stdout
WEBHOOK_URL=https://compliance.example/hook WEBHOOK_SECRET=... npm start
```

| Variable | Default | Meaning |
|---|---|---|
| `RPC_URL` | required | Stellar RPC endpoint. `http://` is allowed for a local node. |
| `CONTRACT_IDS` | required | Comma-separated contract ids, at most 5 (an RPC filter limit). |
| `CONTRACT_LABELS` | none | `<id>=<name>` pairs added to each record as `contract`. |
| `START_LEDGER` | latest ledger | Where to start when there is no saved cursor. RPC keeps only recent history (about 7 days on public RPC), so back-fill older events from an indexer. |
| `CURSOR_FILE` | `.relay-cursor.json` | Where the resume cursor is stored. |
| `WEBHOOK_URL` | none | POST each record here. Without it, records are printed to stdout. |
| `WEBHOOK_SECRET` | none | Adds `X-Relay-Signature: sha256=<HMAC-SHA256 of the body>`. |
| `POLL_INTERVAL_MS` | `5000` | Wait between polls once caught up. |
| `PAGE_LIMIT` | `100` | Events requested per `getEvents` call. |
| `ONCE` | off | `1` fetches a single page and exits, e.g. from cron. |

## Record format

One record per event, for example a transfer:

```json
{
  "id": "0027362167195959296-0000000001",
  "ledger": 6370751,
  "ledgerClosedAt": "2026-12-21T18:23:32Z",
  "txHash": "b570d3a8…",
  "contractId": "CA…",
  "contract": "asset-token",
  "event": "transfer",
  "category": "value",
  "topics": ["G…from", "G…to"],
  "data": ["250", "750", "250"]
}
```

- `event` is the first topic, the `symbol_short!` name from
  [`docs/EVENTS.md`](../../docs/EVENTS.md); `topics` holds the remaining topics
  and `data` the event data, both decoded from XDR. `i128`/`u64` values are
  strings so no precision is lost in JSON.
- `category` groups events for reporting: `kyc` (approval, suspension,
  expiry, holding periods), `jurisdiction` (block, unblock, caps), `value`
  (mint, burn, transfer, freeze, dividend payments), `control` (pause,
  guardian, valuation, compliance link, registry changes), `admin` (role
  handover) and `other` for anything not in the list in `src/relay.js`.
  Unknown events are still relayed, so a contract upgrade cannot silently drop
  data.

## Delivery guarantees

- **At least once.** The cursor is saved only after every event in a page
  was delivered. If the webhook fails (after 5 retries with exponential
  backoff) the relay exits without advancing, and the next start replays from
  the saved cursor. Receivers should de-duplicate on `id` (also sent as the
  `X-Relay-Event-Id` header).
- **In order** within the configured contracts, as RPC returns them.
- **Successful calls only.** A reverted invocation emits no events (see
  `docs/EVENTS.md`), and any event marked `inSuccessfulContractCall: false`
  is skipped.
- **Event ≠ final state.** Some events are notifications, not state changes:
  `expired` is emitted both when `is_allowed` denies a stale record and when
  `prune_expired` deletes it. Reconcile against contract reads
  (`get_record`, `get_compliance_summary`, balances) for reports that must
  reflect state.

## Production notes

Things this example leaves to you: running it under a supervisor (it exits on
a delivery failure by design), alerting when it falls behind
(`latest ledger` is logged), storing the secret outside the environment, and
mapping records to your reporting schema (for example SAR or travel-rule
fields). For more than five contracts, run one relay per group with separate
cursor files.

## Tests

```bash
npm test
```

The tests build events from real XDR values and cover decoding, cursor
handling, skipped failed calls, webhook signing and retries, and
configuration checks.
