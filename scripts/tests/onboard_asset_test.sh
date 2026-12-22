#!/usr/bin/env bash
#
# Tests for scripts/onboard_asset.sh (issue #908) against a stub `stellar`
# CLI that records every call and answers like a healthy network. No network
# or real CLI needed:  bash scripts/tests/onboard_asset_test.sh

# Assertions are strings that `check` evals, so `$out`, `$status` and friends
# are meant to expand late (SC2016) and are only read there (SC2034).
# shellcheck disable=SC2016,SC2034

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SCRIPT="$ROOT/scripts/onboard_asset.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

ISSUER="GISSUERAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
H1="GHOLDERONEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
H2="GHOLDERTWOAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
COMP="CCOMPLIANCEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
REG="CREGISTRYAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
TOKEN="CTOKENAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"

mkdir -p "$WORK/bin"
# The stub logs its arguments and fakes results. STUB_LINK_COMPLIANCE lets a
# test make get_metadata report a different compliance contract.
cat >"$WORK/bin/stellar" <<EOF
#!/usr/bin/env bash
echo "\$*" >>"$WORK/calls.log"
fn=""
for a in "\$@"; do
  if [[ "\$prev" == "--" ]]; then fn="\$a"; fi
  prev="\$a"
done
case "\$1 \$2" in
  "keys address") echo "$ISSUER"; exit 0 ;;
  "contract deploy") echo "$TOKEN"; exit 0 ;;
esac
case "\$fn" in
  version) echo 4 ;;
  is_allowed)
    if grep -q -- "add_to_allowlist.*--address \$(echo "\$*" | sed -E 's/.*--address ([A-Z0-9]+).*/\1/')" "$WORK/calls.log"; then
      echo true
    else
      echo false
    fi ;;
  get_metadata) echo "{\"admin\":\"$ISSUER\",\"compliance_contract\":\"\${STUB_LINK_COMPLIANCE:-$COMP}\"}" ;;
  register_asset) echo '"7"' ;;
  get_asset) echo "{\"id\":7,\"token_contract\":\"$TOKEN\"}" ;;
  *) echo null ;;
esac
EOF
chmod +x "$WORK/bin/stellar"

touch "$WORK/wasm"
cat >"$WORK/holders.csv" <<EOF
address,jurisdiction,expires_at
# initial investors
$H1,US,0
$H2, de ,123456
EOF

run() {
  : >"$WORK/calls.log"
  (
    cd "$WORK"
    PATH="$WORK/bin:$PATH" NETWORK=testnet IDENTITY=issuer YES=1 \
      COMPLIANCE_ID="$COMP" REGISTRY_ID="$REG" WASM="$WORK/wasm" \
      ASSET_NAME="Loft" ASSET_SYMBOL=LFT ASSET_TYPE=real_estate \
      TOTAL_SUPPLY=1000 DECIMALS=2 VALUATION=500000 ASSET_DESCRIPTION="desc" \
      env "$@" bash "$SCRIPT"
  )
}

# try [VAR=value...]: run the script, capturing output in $out, exit in $status.
try() {
  status=0
  out="$(run "$@" 2>&1)" || status=$?
}

pass=0
fail=0
check() {
  if eval "$2"; then
    echo "ok   - $1"
    pass=$((pass + 1))
  else
    echo "FAIL - $1"
    fail=$((fail + 1))
  fi
}

# 1. Happy path: every step runs in order and is verified.
try HOLDERS_FILE="$WORK/holders.csv"
check "happy path exits 0" '[[ $status -eq 0 ]]'
check "issuer is allowlisted before the token is initialized" \
  '[[ $(grep -n "add_to_allowlist --admin $ISSUER --address $ISSUER" "$WORK/calls.log" | cut -d: -f1) -lt $(grep -n "initialize" "$WORK/calls.log" | cut -d: -f1) ]]'
check "both holders are allowlisted with their jurisdiction and expiry" \
  'grep -q "address $H1 --jurisdiction US --expires_at 0" "$WORK/calls.log" && grep -q "address $H2 --jurisdiction de --expires_at 123456" "$WORK/calls.log"'
check "token is initialized with the given compliance contract" \
  'grep -q "initialize .*--compliance_contract $COMP" "$WORK/calls.log"'
check "registration uses the deployed token and is read back" \
  'grep -q "register_asset --issuer $ISSUER --token_contract $TOKEN" "$WORK/calls.log" && grep -q "get_asset --asset_id 7" "$WORK/calls.log"'
check "summary names the new registry id" '[[ "$out" == *"asset id 7"* ]]'

# 2. A token linked to the wrong compliance contract stops before registering.
try ASSET_TOKEN_ID="$TOKEN" STUB_LINK_COMPLIANCE=CWRONG
check "wrong compliance link fails" '[[ $status -ne 0 && "$out" == *"not linked to compliance"* ]]'
check "nothing is registered after a failed link check" '! grep -q register_asset "$WORK/calls.log"'
check "an existing ASSET_TOKEN_ID is not redeployed" '! grep -q "contract deploy" "$WORK/calls.log"'

# 3. Bad input is rejected before any network call.
printf 'GBAD,US\n' >"$WORK/bad.csv"
try HOLDERS_FILE="$WORK/bad.csv"
check "malformed holder address is rejected" '[[ $status -ne 0 && "$out" == *"bad.csv:1"* ]]'
check "no CLI call is made for invalid input" '[[ ! -s "$WORK/calls.log" ]]'
try ASSET_TYPE=yacht
check "unknown asset type is rejected" '[[ $status -ne 0 && "$out" == *"not one of"* ]]'

# 4. Declining a prompt stops the run there.
try YES=0 <<<"n"
check "answering no stops the run" '[[ $status -ne 0 && "$out" == *"stopped at your request"* ]]'
check "declining the first change makes no change" '! grep -q "add_to_allowlist\|contract deploy\|register_asset" "$WORK/calls.log"'

# 5. Dry run prints the plan and calls nothing.
try DRY_RUN=1 HOLDERS_FILE="$WORK/holders.csv"
check "dry run exits 0 without calling the CLI" '[[ $status -eq 0 && ! -s "$WORK/calls.log" ]]'
check "dry run prints the register call" '[[ "$out" == *"[dry-run] stellar contract invoke --id $REG"*"register_asset"* ]]'

echo
echo "$pass passed, $fail failed"
[[ $fail -eq 0 ]]
