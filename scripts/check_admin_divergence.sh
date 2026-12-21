#!/usr/bin/env bash
# Compare the asset-token and compliance administrators for an asset.
#
# Usage: NETWORK=testnet ./scripts/check_admin_divergence.sh <asset-token-id>
# Requires the Stellar CLI and an initialized asset-token contract.
set -euo pipefail

if [[ $# -ne 1 ]]; then
  echo "usage: $0 <asset-token-id>" >&2
  exit 64
fi

NETWORK="${NETWORK:-testnet}"
TOKEN_ID="$1"

invoke() {
  stellar contract invoke --id "$TOKEN_ID" --network "$NETWORK" -- "$@"
}

metadata="$(invoke get_metadata)"
asset_admin="$(printf '%s' "$metadata" | jq -r '.admin // empty')"
compliance_id="$(printf '%s' "$metadata" | jq -r '.compliance_contract // empty')"

if [[ -z "$asset_admin" || -z "$compliance_id" ]]; then
  echo "unable to read admin/compliance_contract from get_metadata" >&2
  exit 1
fi

compliance_admin="$(stellar contract invoke --id "$compliance_id" --network "$NETWORK" -- get_admin | jq -r '. // empty')"
printf 'asset-token admin: %s\ncompliance admin:   %s\n' "$asset_admin" "$compliance_admin"

if [[ "$asset_admin" != "$compliance_admin" ]]; then
  echo 'WARNING: asset-token and compliance administrators diverge.' >&2
  exit 2
fi
echo 'OK: administrators match.'
