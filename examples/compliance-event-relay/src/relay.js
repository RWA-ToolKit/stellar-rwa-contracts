// Core of the compliance event relay (issue #913): fetch contract events from
// Stellar RPC, turn each into a flat JSON record, hand it to a sink, and only
// then advance the cursor. Delivery is at-least-once: a crash or a sink
// failure replays events from the last saved cursor, so receivers should
// de-duplicate on `id`.

import { createHmac } from "node:crypto";
import { readFile, rename, writeFile } from "node:fs/promises";
import { scValToNative } from "@stellar/stellar-sdk";

/**
 * Event name (first topic) -> reporting category. Names are the
 * `symbol_short!` topics listed in docs/EVENTS.md; anything not listed is
 * relayed with category "other" so new events are never dropped silently.
 */
export const CATEGORIES = {
  // Investor status: KYC approval, suspension, expiry, holding periods.
  approved: "kyc",
  suspend: "kyc",
  reinstat: "kyc",
  removed: "kyc",
  expired: "kyc",
  hldfail: "kyc",
  minhld: "kyc",
  acquired: "kyc",
  // Jurisdiction controls.
  blockjur: "jurisdiction",
  unblkjur: "jurisdiction",
  jurcap: "jurisdiction",
  // Movements of value: what transaction monitoring looks at.
  genesis: "value",
  mint: "value",
  burn: "value",
  transfer: "value",
  approve: "value",
  freeze: "value",
  unfreeze: "value",
  created: "value",
  claim: "value",
  reclaim: "value",
  cancel: "value",
  // Operational controls over an asset.
  pause: "control",
  unpause: "control",
  guardian: "control",
  setcomp: "control",
  valuation: "control",
  oracle: "control",
  register: "control",
  deactvate: "control",
  reactvate: "control",
  issuer: "control",
  // Admin role changes and setup.
  init: "admin",
  proposed: "admin",
  cancelled: "admin",
  set_admin: "admin",
};

/** Convert decoded Soroban values into JSON-safe values. */
export function toJsonSafe(value) {
  if (typeof value === "bigint") return value.toString();
  if (value instanceof Uint8Array) return Buffer.from(value).toString("hex");
  if (Array.isArray(value)) return value.map(toJsonSafe);
  if (value instanceof Map) {
    return Object.fromEntries(
      [...value.entries()].map(([k, v]) => [String(toJsonSafe(k)), toJsonSafe(v)]),
    );
  }
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.entries(value).map(([k, v]) => [k, toJsonSafe(v)]),
    );
  }
  return value;
}

/**
 * Flatten one `getEvents` result into the record the relay forwards.
 *
 * @param {object} raw     an event from `rpc.Server#getEvents`
 * @param {object} labels  optional contract id -> name map, e.g. {C...: "compliance"}
 */
export function normalizeEvent(raw, labels = {}) {
  const topics = (raw.topic ?? []).map((t) => toJsonSafe(scValToNative(t)));
  const [name, ...args] = topics;
  const event = typeof name === "string" ? name : String(name ?? "");
  const contractId = raw.contractId == null ? null : String(raw.contractId);
  return {
    id: raw.id,
    ledger: raw.ledger,
    ledgerClosedAt: raw.ledgerClosedAt,
    txHash: raw.txHash,
    contractId,
    contract: (contractId && labels[contractId]) || null,
    event,
    category: CATEGORIES[event] ?? "other",
    topics: args,
    data: raw.value == null ? null : toJsonSafe(scValToNative(raw.value)),
  };
}

/**
 * Fetch one page of events and deliver each to `sink`, in ledger order.
 *
 * The first call starts at `startLedger`; later calls pass the cursor this
 * function returned. The returned cursor is only meant to be saved once
 * every record was delivered, which is the case whenever this resolves.
 *
 * @returns {Promise<{cursor: string|undefined, fetched: number, delivered: number, latestLedger: number}>}
 */
export async function relayOnce({ rpc, contractIds, cursor, startLedger, sink, limit = 100, labels }) {
  const request = {
    filters: [{ type: "contract", contractIds }],
    limit,
  };
  if (cursor) request.cursor = cursor;
  else request.startLedger = startLedger;

  const page = await rpc.getEvents(request);
  const events = page.events ?? [];
  let delivered = 0;
  for (const raw of events) {
    // Events from a reverted invocation are not state changes.
    if (raw.inSuccessfulContractCall === false) continue;
    await sink(normalizeEvent(raw, labels));
    delivered += 1;
  }
  return { cursor: page.cursor ?? cursor, fetched: events.length, delivered, latestLedger: page.latestLedger };
}

/** Sink that writes one JSON object per line (NDJSON) to a stream. */
export function stdoutSink(stream = process.stdout) {
  return async (record) => {
    stream.write(`${JSON.stringify(record)}\n`);
  };
}

/**
 * Sink that POSTs each record as JSON to a webhook.
 *
 * With `secret`, the body is signed as `X-Relay-Signature: sha256=<hex HMAC>`
 * so the receiver can reject forged reports. Non-2xx responses and network
 * errors are retried with exponential backoff; after `retries` failed retries
 * the error propagates and the relay stops without advancing its cursor.
 */
export function webhookSink({ url, secret, retries = 5, backoffMs = 500, fetchImpl = fetch }) {
  return async (record) => {
    const body = JSON.stringify(record);
    const headers = { "content-type": "application/json", "x-relay-event-id": String(record.id) };
    if (secret) {
      headers["x-relay-signature"] = `sha256=${createHmac("sha256", secret).update(body).digest("hex")}`;
    }
    for (let attempt = 0; ; attempt += 1) {
      let failure;
      try {
        const res = await fetchImpl(url, { method: "POST", headers, body });
        if (res.ok) return;
        failure = new Error(`webhook responded ${res.status}`);
      } catch (err) {
        failure = err;
      }
      if (attempt >= retries) throw failure;
      await new Promise((r) => setTimeout(r, backoffMs * 2 ** attempt));
    }
  };
}

/** Cursor persisted in a small JSON file, written atomically. */
export function fileCursorStore(path) {
  return {
    async load() {
      try {
        return JSON.parse(await readFile(path, "utf8")).cursor ?? undefined;
      } catch (err) {
        if (err.code === "ENOENT") return undefined;
        throw err;
      }
    },
    async save(cursor) {
      const tmp = `${path}.tmp`;
      await writeFile(tmp, JSON.stringify({ cursor }));
      await rename(tmp, path);
    },
  };
}

/** Parse and validate settings from environment variables. */
export function loadConfig(env) {
  const fail = (msg) => {
    throw new Error(msg);
  };
  const rpcUrl = env.RPC_URL || fail("RPC_URL is required");
  const contractIds = (env.CONTRACT_IDS || "")
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
  if (contractIds.length === 0) fail("CONTRACT_IDS is required (comma-separated contract ids)");
  if (contractIds.length > 5) fail("CONTRACT_IDS takes at most 5 ids (an RPC getEvents filter limit)");
  for (const id of contractIds) {
    if (!/^C[A-Z2-7]{55}$/.test(id)) fail(`not a contract id: ${id}`);
  }
  const int = (name, fallback) => {
    if (env[name] === undefined || env[name] === "") return fallback;
    const n = Number(env[name]);
    if (!Number.isInteger(n) || n < 0) fail(`${name} must be a non-negative integer`);
    return n;
  };
  const labels = {};
  for (const pair of (env.CONTRACT_LABELS || "").split(",").filter(Boolean)) {
    const [id, name] = pair.split("=").map((s) => s.trim());
    if (!id || !name) fail(`CONTRACT_LABELS entry must be <id>=<name>: ${pair}`);
    labels[id] = name;
  }
  return {
    rpcUrl,
    contractIds,
    labels,
    startLedger: int("START_LEDGER", undefined),
    cursorFile: env.CURSOR_FILE || ".relay-cursor.json",
    webhookUrl: env.WEBHOOK_URL || undefined,
    webhookSecret: env.WEBHOOK_SECRET || undefined,
    pollIntervalMs: int("POLL_INTERVAL_MS", 5000),
    pageLimit: int("PAGE_LIMIT", 100),
    once: env.ONCE === "1" || env.ONCE === "true",
    allowHttp: rpcUrl.startsWith("http://"),
  };
}
