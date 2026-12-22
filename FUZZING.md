# Fuzzing Guide

This directory contains fuzz targets for the RWA contracts. The targets focus on:

- Arithmetic paths that handle `i128` overflow/underflow and boundary conditions
  (issue #378: `fuzz_dividend_arithmetic`)
- Compliance contract edge cases across jurisdiction blocking, expiry handling,
  batch operations, and the minimum-holding-period rule (issue #456)
- Asset-token `transfer_batch` summed-amount arithmetic and per-recipient
  compliance gating, with edge-case amounts (issue #493:
  `asset_token_transfer_batch`)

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
```

The targets run as ordinary Rust binaries (`fn main`) using the `arbitrary`
crate for structured input generation. They are designed to be driven by a
fuzzing engine (AFL++, libFuzzer via `cargo-fuzz`) but can also be run as
deterministic smoke tests.

## Building and Running

### Prerequisites

The main workspace uses the stable toolchain in the root `rust-toolchain.toml`.
The libFuzzer command-line path uses the separate toolchain pinned in
`fuzz/rust-toolchain.toml` (nightly-2026-06-08) and `cargo-fuzz` 0.13.2:

```bash
rustup toolchain install nightly-2026-06-08 --component llvm-tools-preview
cargo +nightly-2026-06-08 install --locked cargo-fuzz --version 0.13.2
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
cargo +nightly-2026-06-08 fuzz run <target> -- -max_total_time=600
```

Available `<target>` names:

| Binary                          | What it covers                                        |
|---------------------------------|-------------------------------------------------------|
| `compliance_batch_allowlist`    | Batch add with random valid/invalid entries; counter invariants |
| `compliance_expiry`             | Off-by-one in expiry, sentinel `0`, integer overflow  |
| `compliance_jurisdiction_race`  | Block/unblock vs approve/suspend interaction; list invariants |
| `compliance_is_allowed`         | All branches of `is_allowed` including holding period |
| `asset_token_transfer_batch`    | `transfer_batch` amount checks, balance conservation, compliance gates, self-transfers |

Minimum recommended CI runtime: **10 minutes per target** (`-max_total_time=600`).

### CI coverage

The current CI workflow excludes `rwa-fuzz` from the Wasm build and does not
run the host fuzz binaries. The deterministic harnesses can be compiled and
run locally with the commands above. If a CI smoke job is introduced, list each
binary explicitly, give each run a timeout, and keep those short runs separate
from longer fuzzing campaigns.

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
cargo +nightly-2026-06-08 fuzz run fuzz_dividend_arithmetic -- -max_len=1000 -max_total_time=300
```

## Interpreting Results

Each target asserts one or more invariants (documented in the source file's
top-level doc comment). A violated invariant produces an `assert!` panic with
a descriptive message. A crash file is saved to
`artifacts/<target-name>/crash-*` when using `cargo fuzz`.

To replay a crash:
```bash
cargo +nightly-2026-06-08 fuzz run <target> artifacts/<target-name>/crash-<hash>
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

| Target | Contract | Bug class or motivation | Invariants verified |
|---|---|---|---|
| `fuzz_dividend_arithmetic` | dividend | Overflow/underflow and rounding at claim boundaries (issue #378). | Claims never exceed the pool; checked arithmetic rejects overflow/underflow; rounding dust is bounded. |
| `compliance_batch_allowlist` | compliance | Partial batch mutation and counter/list divergence on invalid entries (issue #456). | Counter equals stored list length; a rejected batch commits no partial entries. |
| `compliance_expiry` | compliance | Expiry off-by-one and mishandling the `0` never-expire sentinel (issue #456). | Positive expiry is enforced at its ledger boundary; `0` never expires. |
| `compliance_jurisdiction_race` | compliance | Inconsistent results when jurisdiction blocks change around KYC updates; the repository does not record a single originating issue. | A blocked jurisdiction always denies; the blocked list and lookup flag agree. |
| `compliance_is_allowed` | compliance | Missed state combinations across status, expiry, blocks, and holding periods (issue #456). | Result matches the contract policy for the generated state combination. |
| `asset_token_transfer_batch` | asset-token | Overflow, partial batch effects, or missed transfer gates (issue #493). | Successful batches preserve supply, use positive amounts, require compliance and an unpaused token; self-transfers do not change balances. |
