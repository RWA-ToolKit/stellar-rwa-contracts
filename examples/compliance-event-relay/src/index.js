#!/usr/bin/env node
// Entry point: relay events from the RWA contracts to a webhook or stdout.
// Configuration is read from environment variables; see README.md.

import { rpc } from "@stellar/stellar-sdk";
import { fileCursorStore, loadConfig, relayOnce, stdoutSink, webhookSink } from "./relay.js";

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

async function main() {
  const config = loadConfig(process.env);
  const server = new rpc.Server(config.rpcUrl, { allowHttp: config.allowHttp });
  const store = fileCursorStore(config.cursorFile);
  const sink = config.webhookUrl
    ? webhookSink({ url: config.webhookUrl, secret: config.webhookSecret })
    : stdoutSink();

  let cursor = await store.load();
  let startLedger = config.startLedger;
  if (!cursor && startLedger === undefined) {
    // No saved position and no explicit start: follow from the current ledger.
    startLedger = (await server.getLatestLedger()).sequence;
  }
  const log = (msg) => process.stderr.write(`[relay] ${msg}\n`);
  log(cursor ? `resuming from saved cursor` : `starting at ledger ${startLedger}`);

  let stopping = false;
  process.on("SIGINT", () => {
    stopping = true;
  });
  process.on("SIGTERM", () => {
    stopping = true;
  });

  while (!stopping) {
    const result = await relayOnce({
      rpc: server,
      contractIds: config.contractIds,
      cursor,
      startLedger,
      sink,
      limit: config.pageLimit,
      labels: config.labels,
    });
    if (result.cursor && result.cursor !== cursor) {
      cursor = result.cursor;
      await store.save(cursor);
    }
    if (result.delivered > 0) log(`delivered ${result.delivered} event(s), latest ledger ${result.latestLedger}`);
    if (config.once) break;
    // A full page means more is waiting; otherwise wait for new ledgers.
    if (result.fetched < config.pageLimit) await sleep(config.pollIntervalMs);
  }
}

main().catch((err) => {
  process.stderr.write(`[relay] fatal: ${err.message}\n`);
  process.exit(1);
});
