#!/usr/bin/env bash
#
# Guided onboarding of one real-world asset onto existing compliance and
# registry contracts (issue #908). Runs the multi-contract sequence that is
# easy to get wrong by hand, asking before each step and reading the result
# back afterwards:
#
#   1. Preflight: CLI, identity, and that both contracts answer `version`.
#   2. Allowlist the issuer on compliance (asset-token's `initialize` mints the
#      whole supply to the issuer, which compliance must allow).
#   3. Allowlist the initial holders from HOLDERS_FILE, if given.
#   4. Deploy and initialize the asset-token linked to COMPLIANCE_ID, or reuse
#      ASSET_TOKEN_ID; verify its metadata names that compliance contract.
#   5. Register the token in the registry; verify the stored entry.
#
# Usage:
#   COMPLIANCE_ID=C... REGISTRY_ID=C... \
#   ASSET_NAME="Manhattan Loft" ASSET_SYMBOL=MLOFT ASSET_TYPE=real_estate \
#   TOTAL_SUPPLY=1000000 DECIMALS=2 VALUATION=500000000 \
#   ASSET_DESCRIPTION="A tokenized loft" HOLDERS_FILE=holders.csv \
#   ./scripts/onboard_asset.sh
#
# Settings (environment variables, also read from .env like deploy.sh):
#   NETWORK            testnet (default) | futurenet | mainnet | ...
#   IDENTITY           stellar CLI identity of the issuer/admin (default rwa-admin)
#   COMPLIANCE_ID      existing compliance contract (required)
#   REGISTRY_ID        existing registry contract (required)
#   ASSET_TOKEN_ID     existing asset-token to register instead of deploying one
#   ASSET_NAME, ASSET_SYMBOL, ASSET_TYPE, TOTAL_SUPPLY, DECIMALS, VALUATION,
#   ASSET_DESCRIPTION  asset-token / registry fields (VALUATION in USD cents)
#   ISSUER_JURISDICTION  ISO-3166 code for the issuer's KYC record (default US)
#   HOLDERS_FILE       CSV of `address,jurisdiction[,expires_at]` (header and
#                      `#` comment lines are skipped; expires_at defaults to 0)
#   WASM               asset-token wasm (default target/wasm32v1-none/release/asset_token.wasm)
#   YES=1              answer yes to every step prompt (not the mainnet check)
#   DRY_RUN=1          print the stellar commands instead of running them
#
# Requirements: stellar CLI (>= 22) and a funded IDENTITY that is the admin of
# COMPLIANCE_ID. Registering requires the registry to accept IDENTITY as issuer.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EXPLICIT_NETWORK="${NETWORK:-}"
EXPLICIT_IDENTITY="${IDENTITY:-}"
if [[ -f "$ROOT/.env" ]]; then
  set -a
  # shellcheck disable=SC1091
  . "$ROOT/.env"
  set +a
fi
NETWORK="${EXPLICIT_NETWORK:-${NETWORK:-testnet}}"
IDENTITY="${EXPLICIT_IDENTITY:-${IDENTITY:-rwa-admin}}"
ISSUER_JURISDICTION="${ISSUER_JURISDICTION:-US}"
WASM="${WASM:-$ROOT/target/wasm32v1-none/release/asset_token.wasm}"
YES="${YES:-0}"
DRY_RUN="${DRY_RUN:-0}"
ASSET_TOKEN_ID="${ASSET_TOKEN_ID:-}"
HOLDERS_FILE="${HOLDERS_FILE:-}"

# Kept in step with VALID_ASSET_TYPES in contracts/registry/src/lib.rs.
VALID_ASSET_TYPES="real_estate invoice commodity bond equity fund"

die() {
  echo "ERROR: $*" >&2
  exit 1
}

step() {
  echo
  echo "==> $*"
}

# confirm <question>: continue on yes, stop the whole run otherwise.
confirm() {
  if [[ "$YES" == "1" ]]; then
    return 0
  fi
  local answer
  read -r -p "    $1 [y/N] " answer
  [[ "$answer" == "y" || "$answer" == "Y" ]] || die "stopped at your request; nothing after this step was run."
}

# stellar_cmd <args...>: run (or, with DRY_RUN=1, print) one stellar CLI call.
stellar_cmd() {
  if [[ "$DRY_RUN" == "1" ]]; then
    echo "    [dry-run] stellar $*" >&2
    return 0
  fi
  stellar "$@"
}

# invoke <contract-id> <fn> [args...]: echoes the call's result.
invoke() {
  local id="$1"
  shift
  stellar_cmd contract invoke --id "$id" --source "$IDENTITY" --network "$NETWORK" -- "$@"
}

# unquote <value>: strip surrounding JSON quotes from a CLI result.
unquote() {
  local v="$1"
  v="${v#\"}"
  echo "${v%\"}"
}

# ---- configuration checks (no network calls) ----

[[ -n "${COMPLIANCE_ID:-}" ]] || die "COMPLIANCE_ID is required"
[[ -n "${REGISTRY_ID:-}" ]] || die "REGISTRY_ID is required"
for var in ASSET_NAME ASSET_TYPE VALUATION; do
  [[ -n "${!var:-}" ]] || die "$var is required"
done
if [[ -z "$ASSET_TOKEN_ID" ]]; then
  for var in ASSET_SYMBOL TOTAL_SUPPLY DECIMALS ASSET_DESCRIPTION; do
    [[ -n "${!var:-}" ]] || die "$var is required when deploying a new asset-token (or set ASSET_TOKEN_ID)"
  done
  [[ "$TOTAL_SUPPLY" =~ ^[0-9]+$ && "$TOTAL_SUPPLY" -gt 0 ]] || die "TOTAL_SUPPLY must be a positive integer"
  [[ "$DECIMALS" =~ ^[0-9]+$ ]] || die "DECIMALS must be a non-negative integer"
fi
[[ "$VALUATION" =~ ^[0-9]+$ ]] || die "VALUATION must be a non-negative integer (USD cents)"
case " $VALID_ASSET_TYPES " in
  *" $ASSET_TYPE "*) ;;
  *) die "ASSET_TYPE '$ASSET_TYPE' is not one of: $VALID_ASSET_TYPES" ;;
esac
[[ "$ISSUER_JURISDICTION" =~ ^[A-Za-z]{2}$ ]] || die "ISSUER_JURISDICTION must be a two-letter code"

# Parse HOLDERS_FILE up front so a bad line stops the run before any change.
HOLDER_ADDRS=()
HOLDER_JURS=()
HOLDER_EXPIRY=()
if [[ -n "$HOLDERS_FILE" ]]; then
  [[ -f "$HOLDERS_FILE" ]] || die "HOLDERS_FILE '$HOLDERS_FILE' not found"
  line_no=0
  while IFS= read -r line || [[ -n "$line" ]]; do
    line_no=$((line_no + 1))
    line="${line%$'\r'}"
    [[ -z "${line//[[:space:]]/}" || "$line" == \#* ]] && continue
    IFS=',' read -r addr jur expiry _ <<<"$line"
    addr="${addr//[[:space:]]/}"
    jur="${jur//[[:space:]]/}"
    expiry="${expiry//[[:space:]]/}"
    if [[ $line_no -eq 1 && "$addr" == "address" ]]; then
      continue
    fi
    [[ "$addr" =~ ^[GC][A-Z2-7]{55}$ ]] || die "$HOLDERS_FILE:$line_no: '$addr' is not a Stellar address"
    [[ "$jur" =~ ^[A-Za-z]{2}$ ]] || die "$HOLDERS_FILE:$line_no: jurisdiction '$jur' must be two letters"
    expiry="${expiry:-0}"
    [[ "$expiry" =~ ^[0-9]+$ ]] || die "$HOLDERS_FILE:$line_no: expires_at '$expiry' must be a ledger number"
    HOLDER_ADDRS+=("$addr")
    HOLDER_JURS+=("$jur")
    HOLDER_EXPIRY+=("$expiry")
  done <"$HOLDERS_FILE"
fi

cat <<EOF
Onboarding plan
  network:        $NETWORK
  identity:       $IDENTITY
  compliance:     $COMPLIANCE_ID
  registry:       $REGISTRY_ID
  asset-token:    ${ASSET_TOKEN_ID:-<deploy new from $WASM>}
  asset:          $ASSET_NAME (${ASSET_SYMBOL:-existing token}), type $ASSET_TYPE, valuation $VALUATION
  initial holders: ${#HOLDER_ADDRS[@]}
EOF

if [[ "$NETWORK" == "mainnet" && "$DRY_RUN" != "1" ]]; then
  echo "WARNING: this targets mainnet and will spend live fees."
  read -r -p "Type 'mainnet' to continue: " confirmation
  [[ "$confirmation" == "mainnet" ]] || die "aborting mainnet onboarding without explicit confirmation"
fi

# ---- 1. preflight ----

step "1/5 Preflight"
if [[ "$DRY_RUN" != "1" ]]; then
  command -v stellar >/dev/null 2>&1 || die "stellar CLI not found on PATH"
fi
ISSUER="$(stellar_cmd keys address "$IDENTITY")" || die "identity '$IDENTITY' not found (stellar keys generate ...)"
ISSUER="${ISSUER:-<issuer of $IDENTITY>}"
echo "    issuer: $ISSUER"
invoke "$COMPLIANCE_ID" version >/dev/null || die "compliance $COMPLIANCE_ID did not answer version on $NETWORK"
invoke "$REGISTRY_ID" version >/dev/null || die "registry $REGISTRY_ID did not answer version on $NETWORK"
if [[ -z "$ASSET_TOKEN_ID" && "$DRY_RUN" != "1" ]]; then
  [[ -f "$WASM" ]] || die "$WASM not found; run 'stellar contract build' first"
fi
echo "    both contracts reachable"

# allow <address> <jurisdiction> <expires_at>: allowlist and verify.
allow() {
  local addr="$1" jur="$2" expiry="$3" allowed
  invoke "$COMPLIANCE_ID" add_to_allowlist \
    --admin "$ISSUER" --address "$addr" --jurisdiction "$jur" --expires_at "$expiry" >/dev/null
  if [[ "$DRY_RUN" == "1" ]]; then
    return 0
  fi
  allowed="$(invoke "$COMPLIANCE_ID" is_allowed --address "$addr")"
  [[ "$(unquote "$allowed")" == "true" ]] || die "compliance still rejects $addr after allowlisting (is_allowed=$allowed)"
  echo "    verified: $addr is allowed ($jur)"
}

# ---- 2. issuer ----

step "2/5 Allowlist the issuer on compliance"
if [[ "$DRY_RUN" != "1" && "$(unquote "$(invoke "$COMPLIANCE_ID" is_allowed --address "$ISSUER")")" == "true" ]]; then
  echo "    issuer already allowed; skipping"
else
  confirm "Allowlist issuer $ISSUER ($ISSUER_JURISDICTION) on $COMPLIANCE_ID?"
  allow "$ISSUER" "$ISSUER_JURISDICTION" 0
fi

# ---- 3. initial holders ----

step "3/5 Allowlist ${#HOLDER_ADDRS[@]} initial holder(s)"
if [[ ${#HOLDER_ADDRS[@]} -eq 0 ]]; then
  echo "    no HOLDERS_FILE given; skipping"
else
  confirm "Allowlist ${#HOLDER_ADDRS[@]} holder(s) from $HOLDERS_FILE?"
  for i in "${!HOLDER_ADDRS[@]}"; do
    allow "${HOLDER_ADDRS[$i]}" "${HOLDER_JURS[$i]}" "${HOLDER_EXPIRY[$i]}"
  done
fi

# ---- 4. asset-token ----

step "4/5 Asset-token linked to compliance"
if [[ -n "$ASSET_TOKEN_ID" ]]; then
  echo "    using existing asset-token $ASSET_TOKEN_ID"
else
  confirm "Deploy a new asset-token and initialize it with compliance $COMPLIANCE_ID?"
  ASSET_TOKEN_ID="$(stellar_cmd contract deploy --wasm "$WASM" --source "$IDENTITY" --network "$NETWORK")"
  ASSET_TOKEN_ID="${ASSET_TOKEN_ID:-<new asset-token>}"
  echo "    deployed: $ASSET_TOKEN_ID"
  invoke "$ASSET_TOKEN_ID" initialize \
    --admin "$ISSUER" \
    --name "$ASSET_NAME" \
    --symbol "$ASSET_SYMBOL" \
    --asset_type "$ASSET_TYPE" \
    --total_supply "$TOTAL_SUPPLY" \
    --decimals "$DECIMALS" \
    --compliance_contract "$COMPLIANCE_ID" \
    --asset_description "$ASSET_DESCRIPTION" \
    --valuation "$VALUATION" >/dev/null
fi
if [[ "$DRY_RUN" != "1" ]]; then
  metadata="$(invoke "$ASSET_TOKEN_ID" get_metadata)"
  [[ "$metadata" == *"\"compliance_contract\":\"$COMPLIANCE_ID\""* ]] ||
    die "asset-token $ASSET_TOKEN_ID is not linked to compliance $COMPLIANCE_ID: $metadata"
  echo "    verified: asset-token uses compliance $COMPLIANCE_ID"
fi

# ---- 5. registry ----

step "5/5 Register in the registry"
confirm "Register $ASSET_TOKEN_ID as '$ASSET_NAME' ($ASSET_TYPE, valuation $VALUATION)?"
ASSET_ID="$(invoke "$REGISTRY_ID" register_asset \
  --issuer "$ISSUER" \
  --token_contract "$ASSET_TOKEN_ID" \
  --name "$ASSET_NAME" \
  --asset_type "$ASSET_TYPE" \
  --valuation "$VALUATION")"
ASSET_ID="$(unquote "${ASSET_ID:-<new id>}")"
if [[ "$DRY_RUN" != "1" ]]; then
  [[ "$ASSET_ID" =~ ^[0-9]+$ ]] || die "register_asset returned '$ASSET_ID', expected an asset id"
  entry="$(invoke "$REGISTRY_ID" get_asset --asset_id "$ASSET_ID")"
  [[ "$entry" == *"\"token_contract\":\"$ASSET_TOKEN_ID\""* ]] ||
    die "registry entry $ASSET_ID does not point at $ASSET_TOKEN_ID: $entry"
  echo "    verified: registry asset $ASSET_ID -> $ASSET_TOKEN_ID"
fi

cat <<EOF

============================================================
  Onboarding complete on $NETWORK
============================================================
  issuer:          $ISSUER
  compliance:      $COMPLIANCE_ID
  asset-token:     $ASSET_TOKEN_ID
  registry:        $REGISTRY_ID (asset id $ASSET_ID)
  holders allowed: ${#HOLDER_ADDRS[@]}
============================================================
EOF
