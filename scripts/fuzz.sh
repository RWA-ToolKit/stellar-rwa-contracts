#!/usr/bin/env bash
# Run the fuzz harnesses in fuzz/ with a fixed time budget each (issue #914).
#
# Usage: scripts/fuzz.sh [--list] [TARGET...]
#        make fuzz [TARGET=<name>] [FUZZ_TIME=<seconds>] [FUZZ_ARGS="<args>"]
#
# With no TARGET, every [[bin]] registered in fuzz/Cargo.toml runs in turn.
# Each target is built with the `fuzz` Cargo profile (release optimisations,
# but panics unwind, which the harnesses need; see Cargo.toml) and then given
# FUZZ_TIME seconds (default 120, the CI smoke cap in FUZZING.md). A
# target that panics, exits non-zero or runs past its budget fails the run;
# the remaining targets still run so one report covers them all.
#
# Environment:
#   FUZZ_TIME        seconds allowed per target (default 120)
#   FUZZ_ARGS        extra arguments for every target, e.g. a seed
#   FUZZ_MANIFEST    fuzz crate manifest (default fuzz/Cargo.toml)
#   CARGO            cargo command (default cargo)
#   CARGO_TARGET_DIR build directory (default <repo>/target)
#
# Exit codes: 0 all passed, 1 a target failed or timed out, 2 usage error.

set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="${FUZZ_MANIFEST:-$ROOT/fuzz/Cargo.toml}"
FUZZ_TIME="${FUZZ_TIME:-120}"
CARGO="${CARGO:-cargo}"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"

usage() {
  awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "${BASH_SOURCE[0]}"
}

die() {
  echo "fuzz: $*" >&2
  exit 2
}

[[ -f "$MANIFEST" ]] || die "manifest not found: $MANIFEST"
[[ "$FUZZ_TIME" =~ ^[1-9][0-9]*$ ]] || die "FUZZ_TIME must be a positive number of seconds, got '$FUZZ_TIME'"

# Names of every [[bin]] in the manifest, in file order.
ALL=()
while IFS= read -r name; do
  ALL+=("$name")
done < <(awk '
  /^\[\[bin\]\]/ { in_bin = 1; next }
  /^\[/ { in_bin = 0 }
  in_bin && /^name[ \t]*=/ { sub(/^name[ \t]*=[ \t]*"/, ""); sub(/".*/, ""); print; in_bin = 0 }
' "$MANIFEST")
[[ ${#ALL[@]} -gt 0 ]] || die "no [[bin]] targets in $MANIFEST"

case "${1:-}" in
  -h | --help)
    usage
    exit 0
    ;;
  --list)
    printf '%s\n' "${ALL[@]}"
    exit 0
    ;;
esac

if [[ $# -gt 0 ]]; then
  TARGETS=("$@")
else
  TARGETS=("${ALL[@]}")
fi
for t in "${TARGETS[@]}"; do
  known=0
  for a in "${ALL[@]}"; do
    [[ "$t" == "$a" ]] && known=1
  done
  [[ $known -eq 1 ]] || die "unknown target '$t'; available: ${ALL[*]}"
done

# Prefer GNU timeout (gtimeout on macOS with coreutils).
TIMEOUT=""
if command -v timeout >/dev/null 2>&1; then
  TIMEOUT=timeout
elif command -v gtimeout >/dev/null 2>&1; then
  TIMEOUT=gtimeout
else
  echo "fuzz: warning: no timeout command found; targets run without the ${FUZZ_TIME}s cap" >&2
fi

EXTRA=()
if [[ -n "${FUZZ_ARGS:-}" ]]; then
  read -r -a EXTRA <<<"$FUZZ_ARGS"
fi

build_args=(build --profile fuzz --manifest-path "$MANIFEST")
for t in "${TARGETS[@]}"; do
  build_args+=(--bin "$t")
done
echo "==> building ${#TARGETS[@]} fuzz target(s)"
"$CARGO" "${build_args[@]}"

failed=0
results=()
for t in "${TARGETS[@]}"; do
  bin="$TARGET_DIR/fuzz/$t"
  [[ -x "$bin" || ! -x "$bin.exe" ]] || bin="$bin.exe"
  echo "==> $t (budget ${FUZZ_TIME}s)"
  start=$SECONDS
  status=0
  if [[ -n "$TIMEOUT" ]]; then
    "$TIMEOUT" "$FUZZ_TIME" "$bin" "${EXTRA[@]+"${EXTRA[@]}"}" || status=$?
  else
    "$bin" "${EXTRA[@]+"${EXTRA[@]}"}" || status=$?
  fi
  took=$((SECONDS - start))
  if [[ $status -eq 0 ]]; then
    results+=("ok       $t (${took}s)")
  elif [[ -n "$TIMEOUT" && $status -eq 124 ]]; then
    results+=("TIMEOUT  $t (over ${FUZZ_TIME}s)")
    failed=1
  else
    results+=("FAILED   $t (exit $status after ${took}s)")
    failed=1
  fi
done

echo "==> fuzz summary"
printf '  %s\n' "${results[@]}"
exit "$failed"
