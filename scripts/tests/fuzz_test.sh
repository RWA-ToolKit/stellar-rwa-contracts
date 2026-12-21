#!/usr/bin/env bash
# Tests for scripts/fuzz.sh (issue #914). Uses a stub cargo and stub target
# binaries, so it runs in seconds and needs no Rust toolchain.
#
# Usage: bash scripts/tests/fuzz_test.sh

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
SCRIPT="$ROOT/scripts/fuzz.sh"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

pass=0
fail=0
check() {
  local name="$1" cond="$2"
  if [[ "$cond" == 1 ]]; then
    pass=$((pass + 1))
    echo "ok   $name"
  else
    fail=$((fail + 1))
    echo "FAIL $name"
  fi
}

# Run the script against the stub crate, capturing combined output in $OUT
# and the exit code in $RC.
run_args() {
  OUT="$(env FUZZ_MANIFEST="$WORK/Cargo.toml" CARGO="$WORK/cargo" CARGO_TARGET_DIR="$WORK/target" \
    FUZZ_TIME="${FT:-5}" ${FA:+FUZZ_ARGS="$FA"} bash "$SCRIPT" "$@" 2>&1)"
  RC=$?
}

# Stub fuzz crate: three targets with known behaviour.
mkdir -p "$WORK/target/fuzz"
cat >"$WORK/Cargo.toml" <<'EOF'
[package]
name = "stub-fuzz"

[dependencies]
libfuzzer-sys = "0.4"

[[bin]]
name = "passes"
path = "fuzz_targets/passes.rs"

[[bin]]
name = "crashes"
path = "fuzz_targets/crashes.rs"

[[bin]]
name = "hangs"
path = "fuzz_targets/hangs.rs"
EOF
cat >"$WORK/cargo" <<EOF
#!/usr/bin/env bash
echo "cargo \$*" >>"$WORK/cargo.log"
EOF
printf '#!/usr/bin/env bash\necho "passes args: $*"\n' >"$WORK/target/fuzz/passes"
printf '#!/usr/bin/env bash\necho "assertion failed" >&2\nexit 3\n' >"$WORK/target/fuzz/crashes"
printf '#!/usr/bin/env bash\nexec sleep 30\n' >"$WORK/target/fuzz/hangs"
chmod +x "$WORK/cargo" "$WORK"/target/fuzz/*

# --list reads the real manifest.
real_list="$(bash "$SCRIPT" --list)"
expected="$(grep -A1 '^\[\[bin\]\]' "$ROOT/fuzz/Cargo.toml" | sed -n 's/^name = "\(.*\)"/\1/p')"
check "--list prints every [[bin]] in fuzz/Cargo.toml" "$([[ "$real_list" == "$expected" && -n "$real_list" ]] && echo 1)"

run_args --list
check "--list honours FUZZ_MANIFEST" "$([[ "$OUT" == $'passes\ncrashes\nhangs' ]] && echo 1)"

run_args nope
check "unknown target exits 2" "$([[ $RC -eq 2 && "$OUT" == *"unknown target 'nope'; available: passes crashes hangs"* ]] && echo 1)"

FT=0 run_args passes
check "FUZZ_TIME=0 is rejected" "$([[ $RC -eq 2 && "$OUT" == *"FUZZ_TIME must be a positive"* ]] && echo 1)"
FT=abc run_args passes
check "non-numeric FUZZ_TIME is rejected" "$([[ $RC -eq 2 ]] && echo 1)"

rm -f "$WORK/cargo.log"
FA="12345 --verbose" run_args passes
check "single passing target exits 0" "$([[ $RC -eq 0 && "$OUT" == *"ok       passes"* ]] && echo 1)"
check "builds only the requested target with the fuzz profile" "$(grep -qx "cargo build --profile fuzz --manifest-path $WORK/Cargo.toml --bin passes" "$WORK/cargo.log" && echo 1)"
check "FUZZ_ARGS reach the target" "$([[ "$OUT" == *"passes args: 12345 --verbose"* ]] && echo 1)"

FT=1 run_args
check "all targets run when none is named" "$(grep -q -- "--bin passes --bin crashes --bin hangs" "$WORK/cargo.log" && echo 1)"
check "a crash fails the run with its exit code" "$([[ $RC -eq 1 && "$OUT" == *"FAILED   crashes (exit 3"* ]] && echo 1)"
check "a target over budget is reported as TIMEOUT" "$([[ "$OUT" == *"TIMEOUT  hangs (over 1s)"* ]] && echo 1)"
check "targets after a failure still run" "$([[ "$OUT" == *"ok       passes"* && "$OUT" == *"==> hangs"* ]] && echo 1)"

cat >"$WORK/cargo" <<'EOF'
#!/usr/bin/env bash
exit 101
EOF
run_args passes
check "a build failure stops before running targets" "$([[ $RC -eq 101 && "$OUT" != *"==> passes"* ]] && echo 1)"

echo "$pass passed, $fail failed"
[[ $fail -eq 0 ]]
