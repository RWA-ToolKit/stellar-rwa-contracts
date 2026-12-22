# Fuzzing Guide

This directory contains fuzz targets for the RWA contracts. The targets focus on:

- Arithmetic paths that handle `i128` overflow/underflow and boundary conditions
  (issue #378: `fuzz_dividend_arithmetic`)
- Compliance contract edge cases across jurisdiction blocking, expiry handling,
  batch operations, and the minimum-holding-period rule (issue #456)
- Asset-token `transfer_batch` summed-amount arithmetic and per-recipient
  compliance gating, with edge-case amounts (issue #493:
  `asset_token_transfer_batch`)
- The real asset-token and compliance contracts driven together through random
  KYC, jurisdiction, ledger and token operations, checked against an
  independent model (issue #846: `asset_token_compliance`)

## Lockfile

`fuzz/` is listed as a workspace member in the root `Cargo.toml`
(`members = ["contracts/*", "fuzz"]`), so it shares the single root
`Cargo.lock` file. There is no separate `fuzz/Cargo.lock`. Both the main
test suite and the fuzz targets always build against the same resolved
dependency versions; there is no drift risk between the two.

If you are evaluating whether to use `cargo-fuzz` (which historically set
up `fuzz/` as its own independent workspace), note that this repository's
fuzz targets run as ordinary Rust binaries instead, which lets them live
inside the shared workspace without a separate lockfile.

## Fuzz crate layout

```
fuzz/
  Cargo.toml
  fuzz_targets/
    compliance_batch_allowlist.rs     # batch operations with valid/invalid inputs
    compliance_expiry.rs              # expiry edge cases across ledger sequences
    compliance_jurisdiction_race.rs   # jurisdiction block + KYC approval interactions
    compliance_is_allowed.rs          # is_allowed with all reachable state combinations
    asset_token_transfer_batch.rs     # transfer_batch with edge-case amounts and compliance gating
    asset_token_compliance.rs         # both real contracts together vs an independent model
```

The targets run as ordinary Rust binaries (`fn main`) using the `arbitrary`
crate for structured input generation. They are designed to be driven by a
fuzzing engine (AFL++, libFuzzer via `cargo-fuzz`) but can also be run as
deterministic smoke tests.

## Quick start: `make fuzz` (issue #914)

One command builds and runs every registered target with the same time
budget, so there is nothing to remember per file:

```bash
make fuzz                                           # all targets, 120 s each
make fuzz TARGET=compliance_expiry                  # one target
make fuzz TARGET=compliance_expiry FUZZ_TIME=600    # longer budget
make fuzz TARGET=asset_token_transfer_batch FUZZ_ARGS=12345   # replay a seed
make fuzz-list                                      # target names
```

`make fuzz` calls `scripts/fuzz.sh`, which you can also run directly
(`scripts/fuzz.sh [TARGET...]`, same variables). It:

- reads the target list from the `[[bin]]` entries in `fuzz/Cargo.toml`, so a
  new target is picked up as soon as it is registered there;
- builds them with the `fuzz` Cargo profile: release optimisations, but
  panics **unwind** and debug assertions are on. The harnesses make contract
  calls that are meant to fail, and the Soroban test environment reports those
  failures by catching a panic. Under the workspace release profile
  (`panic = "abort"`) the first expected failure kills the process, which is
  why a plain `cargo run --release` of `compliance_batch_allowlist` aborts;
- runs each target under `timeout FUZZ_TIME` (`gtimeout` on macOS with
  coreutils). A target that panics, exits non-zero or overruns fails;
- runs the remaining targets after a failure and prints a summary, exiting
  `1` if any target failed and `2` on a usage error such as an unknown
  `TARGET`.

**Budget:** the default of 120 seconds per target matches the CI smoke cap
below. Today's harnesses are deterministic and finish in seconds, so the
budget is a ceiling that catches hangs. For a longer local campaign before a PR
that touches arithmetic- or state-heavy code, raise `FUZZ_TIME` and vary
`FUZZ_ARGS` for targets that take a seed.

`fuzz_targets/dividend_arithmetic.rs` is a libFuzzer target that is not
registered in `fuzz/Cargo.toml` (the fuzz crate does not depend on the
dividend contract), so `make fuzz` does not run it.

## Building and Running

### Prerequisites

```bash
cargo install cargo-fuzz
```

### Compliance fuzz targets (issue #456)

Build and run any compliance target:

```bash
cd fuzz
# replace <target> with one of the names below
cargo run --bin <target>
```

To run with libFuzzer (nightly only):
```bash
cargo +nightly fuzz run <target> -- -max_total_time=600
```

Available `<target>` names:

| Binary                          | What it covers                                        |
|---------------------------------|-------------------------------------------------------|
| `compliance_batch_allowlist`    | Batch add with random valid/invalid entries; counter invariants |
| `compliance_expiry`             | Off-by-one in expiry, sentinel `0`, integer overflow  |
| `compliance_jurisdiction_race`  | Block/unblock vs approve/suspend interaction; list invariants |
| `compliance_is_allowed`         | All branches of `is_allowed` including holding period |
| `asset_token_transfer_batch`    | `transfer_batch` amount checks, balance conservation, compliance gates, self-transfers |
| `asset_token_compliance`        | Token operations vs KYC changes on both real contracts: no success for a denied party, no wrong rejection, failed calls change nothing |

Minimum recommended CI runtime: **10 minutes per target** (`-max_total_time=600`).

### CI smoke tests (issue #706)

The `fuzz-smoke` CI job runs `asset_token_compliance` with its default seed,
capped at 10 minutes so a stuck harness fails CI rather than running
indefinitely. `cargo test --workspace` only compiles the other targets; run
them locally as shown above. A short deterministic run is not a replacement for
a longer fuzzing campaign.

### Asset-token transfer_batch target (issue #493)

Models `AssetToken::transfer_batch` (`contracts/asset-token/src/lib.rs`) over an
in-memory ledger. Each run generates 100,000 random batches, including amounts
of `0`, `1`, `-1`, `i128::MIN`, `i128::MAX` and arbitrary `i128` values,
repeated recipients, self-transfers, and non-compliant recipients.

```bash
cd fuzz
cargo run --bin asset_token_transfer_batch           # default seed
cargo run --bin asset_token_transfer_batch -- 12345  # reproduce a specific seed
```

### Asset-token + compliance target (issue #846)

Runs sequences of up to 48 operations against the real contracts and compares
every result, balance, allowance, the supply and each address's eligibility
with a model that re-implements the rules. Use `--profile fuzz`, which is much
faster than the default. `--release` does not work here: it aborts on panic,
while a rejected contract call unwinds.

```bash
cd fuzz
cargo run --profile fuzz --bin asset_token_compliance              # default seed, 500 cases
cargo run --profile fuzz --bin asset_token_compliance -- 12345     # another seed
cargo run --profile fuzz --bin asset_token_compliance -- 1 100000  # seed and number of cases
```

A failure prints the seed, the case number and the operations. A run of 500
cases or more also fails if some token operation never succeeded or was never
denied for each reason, so a run that stops testing anything is noticed.

Soroban transactions are atomic, so a suspension cannot land between a
transfer's two compliance checks. The target explores orderings between calls.
Jurisdiction caps, frozen balances and entry archival are not modelled.

### Dividend arithmetic target (issue #378)

```bash
# From the repo root — verify the fuzz crate compiles:
cargo build -p dividend-fuzz

# Run the dividend arithmetic fuzzer (from repo root):
cargo fuzz run --manifest-path fuzz/Cargo.toml fuzz_dividend_arithmetic

# Or equivalently from the fuzz/ subdirectory:
cd fuzz
cargo run --bin fuzz_dividend_arithmetic
```

Or with libFuzzer:
```bash
cargo +nightly fuzz run fuzz_dividend_arithmetic -- -max_len=1000 -max_total_time=300
```

## Interpreting Results

Each target asserts one or more invariants (documented in the source file's
top-level doc comment). A violated invariant produces an `assert!` panic with
a descriptive message. A crash file is saved to
`artifacts/<target-name>/crash-*` when using `cargo fuzz`.

To replay a crash:
```bash
cargo +nightly fuzz run <target> artifacts/<target-name>/crash-<hash>
```

## Filing Findings

If the fuzzer discovers a crash or invariant violation:
1. Minimise the reproducer: `cargo fuzz tmin <target> artifacts/<target-name>/crash-<hash>`
2. Open a new issue with:
   - Target name and a description of the violated invariant
   - The minimised reproducer (attach the crash file)
   - Steps to reproduce (`cargo fuzz run ...`)
   - Expected vs actual behaviour
3. Fix the underlying bug before merging the PR that adds the reproducer to
   `fuzz/corpus/<target>/`.

## Current Coverage

| Target                         | Contract   | Invariants verified |
|--------------------------------|------------|---------------------|
| `fuzz_dividend_arithmetic`     | dividend   | claim total <= pool; overflow/underflow detection; dust |
| `compliance_batch_allowlist`   | compliance | counter == list len; atomic batch commit/revert |
| `compliance_expiry`            | compliance | expiry boundary semantics; sentinel `0` never lapses |
| `compliance_jurisdiction_race` | compliance | blocked jur always denies; blocked list <-> flag consistency |
| `compliance_is_allowed`        | compliance | correct boolean for all status x expiry x block x hold-period combinations |
| `asset_token_transfer_batch`   | asset-token | success implies positive amounts, compliant recipients, unpaused token; total supply conserved; no negative balances; self-transfer batches are no-ops |
| `asset_token_compliance`       | asset-token + compliance | success implies every checked party is eligible; permitted calls succeed; failed calls change nothing; supply equals the sum of balances; `is_allowed`, `eligibility_of` and `check_eligibility` match the model |
