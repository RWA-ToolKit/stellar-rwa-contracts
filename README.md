# Soroban Contracts

[![CI](https://github.com/RWA-ToolKit/stellar-rwa-contracts/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/RWA-ToolKit/stellar-rwa-contracts/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/github/license/RWA-ToolKit/stellar-rwa-contracts)](LICENSE)
[![soroban-sdk 26](https://img.shields.io/badge/soroban--sdk-26-blue)](https://docs.rs/soroban-sdk/26)
[![Docs](https://img.shields.io/badge/docs-AUTHORITY__MATRIX-informational)](docs/AUTHORITY_MATRIX.md)
[![Good first issues](https://img.shields.io/github/issues/RWA-ToolKit/stellar-rwa-contracts/good%20first%20issue?label=good%20first%20issues&color=7057ff)](https://github.com/RWA-ToolKit/stellar-rwa-contracts/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22)

A collection of Soroban smart contracts for tokenized real-world assets, including an
asset token, compliance rules, dividend distribution, and a registry.

## Contracts

| Contract | Description |
| --- | --- |
| `asset-token` | Fungible asset token with transfer restrictions |
| `compliance` | Compliance rules and allow/deny lists |
| `dividend` | Dividend distribution to token holders |
| `registry` | Registry of assets and their metadata |

Every privileged (admin- or self-authorized) function across all four
contracts, the role it requires, and the error raised for the wrong caller
is documented in the [Authority Matrix](docs/AUTHORITY_MATRIX.md).

## Security & Authority Model

Before integrating or reviewing privileged contract flows, read the
[Authority Matrix](docs/AUTHORITY_MATRIX.md) for caller requirements, the
[admin handover guide](docs/admin-handover.md) for two-step ownership changes,
and the [Security Policy](SECURITY.md) for supported versions and disclosure
scope.

Browse the generated API documentation at
[RWA ToolKit rustdocs](https://rwa-toolkit.github.io/stellar-rwa-contracts/)
(published from `main` by `.github/workflows/docs.yml`).

For responsible vulnerability disclosure, see the [Security Policy](SECURITY.md).

## How compliance gating works

```
transfer(from, to, amount)
  ├─ from.require_auth()
  ├─ assert !paused
  ├─ compliance.is_allowed(from)   ── cross-contract call ──►  compliance contract
  ├─ compliance.is_allowed(to)     ── cross-contract call ──►  compliance contract
  └─ move balances + emit event
```

## Building

```sh
make build
```

This runs `stellar contract build` and produces the wasm for each contract under
`target/wasm32v1-none/release/`.

## Interface specifications

The build also emits a machine-readable interface specification per contract. These
specs describe the public contract interface (functions, arguments, and return types)
and are published as a consumable artifact so downstream consumers do not have to
hand-maintain their own view of the contract interfaces.

```sh
make interface-specs
```

Specs are written to `target/interface-specs/`, one file per contract:

```
target/interface-specs/asset-token.json
target/interface-specs/compliance.json
target/interface-specs/dividend.json
target/interface-specs/registry.json
```

Each spec is generated from the contract's wasm using
`stellar contract info interface --wasm <wasm> --output json`, so it always reflects
the interface of the built contract. This requires the Stellar CLI to be installed.

### Consuming the specs

CI attaches the generated specs to every run as the `interface-specs` artifact. To
consume them:

1. Download the `interface-specs` artifact from the desired CI run (or run
   `make interface-specs` locally).
2. Generate bindings for the web app and API from the spec files instead of
   hand-maintaining the interface definitions, e.g.:

   ```sh
   stellar contract bindings typescript \
       --wasm target/wasm32v1-none/release/asset_token.wasm \
     --output-dir packages/asset-token-bindings
   ```

   The same approach works for the other contracts by pointing `--wasm` at the
   corresponding wasm file.
3. Check the generated bindings into the consuming project (or generate them as part
   of its build) so the web app and API stay in sync with the published interface.

## Testing

```sh
cargo test
```

Runs the full test suite with no network access.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for local Soroban setup. Please keep
`cargo fmt` clean — CI enforces it.

## Topic guides and reference docs

- [Pause policy](README-pause-policy.md)
- [Valuation guard](README-valuation-guard.md)
- [Compliance contract swap](README-compliance-swap.md)
- [Authority matrix](docs/AUTHORITY_MATRIX.md)
- [Storage TTL strategy](docs/storage-ttl-strategy.md)
- [Contract guides](docs/)
- [Security policy](SECURITY.md)

## Sister repos

- **Web app:** https://github.com/RWA-ToolKit/stellar-rwa-web
- **API + Docs:** https://github.com/RWA-ToolKit/stellar-rwa-api-docs

## License

MIT — see [LICENSE](LICENSE).

## Handsoff notes

<!-- handsoff-issue-390 -->
- #390: Test concurrent claims against the same distribution

<!-- handsoff-issue-400 -->
- #400: Add an integration test exercising all four contracts together

<!-- handsoff-issue-426 -->
- #426: dividend: `cancel_distribution` can be called repeatedly and refunds the full amount each time, draining other distributions' escrow

<!-- handsoff-issue-427 -->
- #427: dividend: `claim` still pays out on a cancelled distribution because cancel leaves the snapshot in place and `claim` never checks `completed`

<!-- handsoff-issue-581 -->
- #581: dividend: test reclaim_unclaimed's unauthorised caller
