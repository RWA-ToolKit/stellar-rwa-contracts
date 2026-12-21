import { test } from "node:test";
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import { createServer } from "node:http";
import { mkdtemp, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Keypair, nativeToScVal, xdr } from "@stellar/stellar-sdk";
import {
  fileCursorStore,
  loadConfig,
  normalizeEvent,
  relayOnce,
  webhookSink,
} from "../src/relay.js";

const CONTRACT = "CA3D5KRYM6CB7OWQ6TWYRR3Z4T7GNZLKERYNZGGA5SOAOPIFY6YQGAXE";
const holder = Keypair.random().publicKey();
const other = Keypair.random().publicKey();

const sym = (s) => xdr.ScVal.scvSymbol(s);
const addr = (a) => nativeToScVal(a, { type: "address" });

// Events shaped like rpc.Server#getEvents results, with real XDR values.
function event(n, topic, value, extra = {}) {
  return {
    id: `0000000${n}-0000000001`,
    type: "contract",
    ledger: 1000 + n,
    ledgerClosedAt: "2026-12-21T00:00:00Z",
    contractId: CONTRACT,
    txHash: `tx${n}`,
    inSuccessfulContractCall: true,
    topic,
    value,
    ...extra,
  };
}

const transferEvent = (n) =>
  event(
    n,
    [sym("transfer"), addr(holder), addr(other)],
    nativeToScVal([250n, 750n, 250n], { type: ["i128", "i128", "i128"] }),
  );

function fakeRpc(pages) {
  const requests = [];
  return {
    requests,
    async getEvents(req) {
      requests.push(req);
      return pages.shift() ?? { events: [], cursor: req.cursor, latestLedger: 2000 };
    },
  };
}

test("normalizeEvent decodes topics and data into JSON-safe values", () => {
  const record = normalizeEvent(transferEvent(1), { [CONTRACT]: "asset-token" });
  assert.deepEqual(record, {
    id: "00000001-0000000001",
    ledger: 1001,
    ledgerClosedAt: "2026-12-21T00:00:00Z",
    txHash: "tx1",
    contractId: CONTRACT,
    contract: "asset-token",
    event: "transfer",
    category: "value",
    topics: [holder, other],
    data: ["250", "750", "250"],
  });
  // Must survive JSON (i128 decodes to BigInt, which JSON.stringify rejects).
  assert.doesNotThrow(() => JSON.stringify(record));
});

test("normalizeEvent categorises compliance events and keeps unknown ones", () => {
  const suspend = normalizeEvent(event(2, [sym("suspend"), addr(holder)], xdr.ScVal.scvVoid()));
  assert.equal(suspend.category, "kyc");
  assert.equal(suspend.data, null);
  const block = normalizeEvent(event(3, [sym("blockjur")], nativeToScVal("KP", { type: "string" })));
  assert.equal(block.category, "jurisdiction");
  assert.equal(block.data, "KP");
  const pause = normalizeEvent(event(4, [sym("pause")], addr(holder)));
  assert.equal(pause.category, "control");
  const future = normalizeEvent(event(5, [sym("newthing")], xdr.ScVal.scvVoid()));
  assert.equal(future.category, "other");
  assert.equal(future.contract, null);
});

test("relayOnce starts at startLedger, then continues from the returned cursor", async () => {
  const rpc = fakeRpc([
    { events: [transferEvent(1), transferEvent(2)], cursor: "c2", latestLedger: 1500 },
    { events: [transferEvent(3)], cursor: "c3", latestLedger: 1501 },
  ]);
  const seen = [];
  const sink = async (r) => seen.push(r.id);

  const first = await relayOnce({ rpc, contractIds: [CONTRACT], startLedger: 1000, sink, limit: 2 });
  assert.deepEqual(first, { cursor: "c2", fetched: 2, delivered: 2, latestLedger: 1500 });
  assert.deepEqual(rpc.requests[0], {
    filters: [{ type: "contract", contractIds: [CONTRACT] }],
    limit: 2,
    startLedger: 1000,
  });

  const second = await relayOnce({ rpc, contractIds: [CONTRACT], cursor: first.cursor, startLedger: 1000, sink });
  assert.equal(second.cursor, "c3");
  assert.equal(rpc.requests[1].cursor, "c2");
  assert.equal(rpc.requests[1].startLedger, undefined, "cursor and startLedger are mutually exclusive");
  assert.deepEqual(seen, ["00000001-0000000001", "00000002-0000000001", "00000003-0000000001"]);
});

test("relayOnce skips events from failed invocations but counts them as fetched", async () => {
  const rpc = fakeRpc([
    {
      events: [transferEvent(1), transferEvent(2, {}), { ...transferEvent(3), inSuccessfulContractCall: false }],
      cursor: "c3",
      latestLedger: 1500,
    },
  ]);
  const seen = [];
  const result = await relayOnce({ rpc, contractIds: [CONTRACT], startLedger: 1, sink: async (r) => seen.push(r.id) });
  assert.equal(result.fetched, 3);
  assert.equal(result.delivered, 2);
  assert.equal(seen.length, 2);
});

test("a sink failure rejects, so the caller never saves the cursor past undelivered events", async () => {
  const rpc = fakeRpc([{ events: [transferEvent(1), transferEvent(2)], cursor: "c2", latestLedger: 1500 }]);
  let calls = 0;
  const sink = async () => {
    calls += 1;
    if (calls === 2) throw new Error("receiver down");
  };
  await assert.rejects(relayOnce({ rpc, contractIds: [CONTRACT], cursor: "c0", sink }), /receiver down/);
});

test("an empty page keeps the previous cursor", async () => {
  const rpc = fakeRpc([{ events: [], latestLedger: 1500 }]);
  const result = await relayOnce({ rpc, contractIds: [CONTRACT], cursor: "c9", sink: async () => {} });
  assert.equal(result.cursor, "c9");
  assert.equal(result.delivered, 0);
});

async function withServer(handler, fn) {
  const server = createServer(handler);
  await new Promise((r) => server.listen(0, "127.0.0.1", r));
  try {
    return await fn(`http://127.0.0.1:${server.address().port}/hook`);
  } finally {
    await new Promise((r) => server.close(r));
  }
}

test("webhookSink signs the body and retries until the receiver accepts", async () => {
  const received = [];
  let status = 503;
  await withServer(
    (req, res) => {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        received.push({ headers: req.headers, body });
        res.statusCode = status;
        status = 200; // fail once, then accept
        res.end();
      });
    },
    async (url) => {
      const sink = webhookSink({ url, secret: "s3cret", backoffMs: 1 });
      await sink(normalizeEvent(transferEvent(1)));
    },
  );
  assert.equal(received.length, 2, "one failed attempt, one retry");
  const { headers, body } = received[1];
  assert.equal(headers["content-type"], "application/json");
  assert.equal(headers["x-relay-event-id"], "00000001-0000000001");
  const expected = createHmac("sha256", "s3cret").update(body).digest("hex");
  assert.equal(headers["x-relay-signature"], `sha256=${expected}`);
  assert.equal(JSON.parse(body).event, "transfer");
});

test("webhookSink gives up after the retry budget and surfaces the error", async () => {
  let attempts = 0;
  await withServer(
    (req, res) => {
      attempts += 1;
      res.statusCode = 500;
      res.end();
    },
    async (url) => {
      const sink = webhookSink({ url, retries: 2, backoffMs: 1 });
      await assert.rejects(sink(normalizeEvent(transferEvent(1))), /webhook responded 500/);
    },
  );
  assert.equal(attempts, 3);
});

test("fileCursorStore round-trips and treats a missing file as no cursor", async () => {
  const dir = await mkdtemp(join(tmpdir(), "relay-"));
  const store = fileCursorStore(join(dir, "cursor.json"));
  assert.equal(await store.load(), undefined);
  await store.save("0000123-0000000004");
  assert.equal(await store.load(), "0000123-0000000004");
  assert.deepEqual(JSON.parse(await readFile(join(dir, "cursor.json"), "utf8")), { cursor: "0000123-0000000004" });
});

test("loadConfig validates required settings and limits", () => {
  const base = { RPC_URL: "https://soroban-testnet.stellar.org", CONTRACT_IDS: CONTRACT };
  const c = loadConfig({ ...base, START_LEDGER: "42", CONTRACT_LABELS: `${CONTRACT}=compliance` });
  assert.equal(c.startLedger, 42);
  assert.deepEqual(c.contractIds, [CONTRACT]);
  assert.deepEqual(c.labels, { [CONTRACT]: "compliance" });
  assert.equal(c.pollIntervalMs, 5000);
  assert.equal(c.allowHttp, false);

  assert.throws(() => loadConfig({ CONTRACT_IDS: CONTRACT }), /RPC_URL is required/);
  assert.throws(() => loadConfig({ RPC_URL: base.RPC_URL }), /CONTRACT_IDS is required/);
  assert.throws(() => loadConfig({ ...base, CONTRACT_IDS: Array(6).fill(CONTRACT).join(",") }), /at most 5/);
  assert.throws(() => loadConfig({ ...base, CONTRACT_IDS: "GABC" }), /not a contract id/);
  assert.throws(() => loadConfig({ ...base, START_LEDGER: "-1" }), /non-negative integer/);
  assert.equal(loadConfig({ ...base, RPC_URL: "http://localhost:8000" }).allowHttp, true);
});
