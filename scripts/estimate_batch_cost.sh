#!/usr/bin/env bash
#
# Estimate the resource cost of a batch call before submitting it (issue #919).
#
# Runs the batch once in a local Soroban test environment and compares what it
# used (CPU, memory, ledger entries, bytes, events) with the Stellar Mainnet
# per-transaction limits bundled with soroban-sdk, plus an estimated fee.
# Nothing is sent to any network.
#
# Usage:
#   scripts/estimate_batch_cost.sh <allowlist|mint|transfer> <size>
#   scripts/estimate_batch_cost.sh <allowlist|mint|transfer> --max [--cap N]
#   scripts/estimate_batch_cost.sh --native ...   # skip the Wasm build
#
#   allowlist  compliance.add_to_allowlist_batch with <size> new entries
#   mint       asset_token.mint_batch to <size> approved recipients
#   transfer   asset_token.transfer_batch to <size> approved recipients
#   --max      search 1..=N (default 1000) for the largest batch that fits
#
# By default the release Wasm of compliance and asset-token is built and
# metered, which is closest to on-chain cost. --native runs the contracts as
# Rust instead: faster, the same ledger-entry counts, but lower CPU/memory.
# Exit status: 0 if the batch fits, 1 if it is too large or fails, 2 on usage
# errors.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WASM_DIR="$ROOT/target/wasm32v1-none/release"
native=0
args=()
for arg in "$@"; do
  case "$arg" in
    --native) native=1 ;;
    -h | --help)
      sed -n '3,25p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *) args+=("$arg") ;;
  esac
done

if [[ ${#args[@]} -lt 2 ]]; then
  echo "usage: $0 [--native] <allowlist|mint|transfer> (<size>|--max [--cap N])" >&2
  exit 2
fi

cd "$ROOT"
if [[ "$native" == "1" ]]; then
  cargo run --quiet -p asset-token --example batch_cost -- "${args[@]}"
else
  echo "==> Building release Wasm (compliance, asset-token)..." >&2
  cargo build --quiet --release --target wasm32v1-none -p compliance -p asset-token
  cargo run --quiet -p asset-token --example batch_cost -- "${args[@]}" --wasm-dir "$WASM_DIR"
fi
