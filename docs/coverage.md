# Code coverage

Tool: [`cargo-llvm-cov`](https://github.com/taiki-e/cargo-llvm-cov).

## Local command

```sh
cargo install cargo-llvm-cov   # once
cargo llvm-cov --workspace --exclude rwa-fuzz --fail-under-lines 50 --summary-only
cargo llvm-cov --workspace --exclude rwa-fuzz --html   # browsable report in target/llvm-cov/html
```

## CI

- `.github/workflows/ci.yml` has a report-only `coverage` job (summary, no floor).
- `.github/workflows/coverage.yml` enforces the floor and uploads `lcov.info`
  as a workflow artifact.

## Threshold

Line coverage must be at least **50%**. This number is a conservative guess:
it has not been measured, because nothing could be run when it was chosen.
After the first green run, set it a few points below the observed value and
raise it over time.

## Known caveats

- The workspace currently fails dependency resolution on main (the `fuzz`
  crate's `arbitrary` version), and `contracts/dividend/src/lib.rs` is
  truncated upstream, so the dividend crate cannot compile. The coverage job
  fails until both are fixed. The fuzz crate is excluded from the run
  (`--exclude rwa-fuzz`), but resolution is workspace-wide, so excluding does
  not by itself cure the resolution error.
- Action versions use the same tag style as the existing workflows; open PRs
  that pin Actions to SHAs should be mirrored here once merged.
