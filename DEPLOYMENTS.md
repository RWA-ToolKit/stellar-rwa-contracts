# Deployments

This file records the deployed contract ids for each network so that anyone
can audit a deployment against the repository. It is the single source of
truth: the web app and API repos link back here rather than maintaining their
own copies.

## Deployment order and links

For a new environment, follow the order used by `scripts/deploy.sh`:

1. Deploy and initialize **compliance**. Add the issuer/operator addresses
   that must pass the compliance gate before they hold or transfer the sample
   asset.
2. Deploy and initialize **registry**. It is an independent discovery
   contract; it does not gate token deployment.
3. Deploy and initialize **dividend**. It is also independent at deployment
   time; each distribution names its asset-token address when it is created.
4. Deploy and initialize **asset-token**, passing the compliance contract id
   as `compliance_contract`. Its transfer and mint paths call
   `compliance.is_allowed`.
5. Register the asset-token id with the registry using `register_asset`.
   Dividend claims later read `balance` and `total_supply` from the named
   asset-token and transfer the payout token.

```text
asset-token ──calls is_allowed──▶ compliance
dividend ──calls balance / total_supply──▶ asset-token
issuer/operator ──register_asset(asset-token)──▶ registry
dividend ──transfers──▶ payout token
```

The registry and dividend contracts have no stored deployment-time link to
the token. The compliance address is the required link configured in
asset-token initialization. The sample deployment uses one operator for
convenience; production deployments should review [SECURITY.md](SECURITY.md)
and select independent admin addresses where appropriate.

## Testnet

| Contract    | Id | Deploying commit | WASM sha256 |
| ----------- | -- | ---------------- | ----------- |
| compliance  | `CBUERYDM7DXTZLLKDBRJKUBPFJ7M4OSUN4T7XKUARU345RLXNAIQD2IU` | _TBD_ | _TBD_ |
| registry    | `CBX5SMLTXX6JP4HA5GQIO2V6QM7WCUGL2GZ6D4U773HMRI6RXISKPUR3` | _TBD_ | _TBD_ |
| dividend    | `CAR4XY3CEBQWFOL27JEWFW34KXSIZA7RFKDQMEIV7ZU723RWY37I2SYX` | _TBD_ | _TBD_ |
| asset-token | _TBD_ | _TBD_ | _TBD_ |

> **Note for maintainers:** run `NETWORK=testnet IDENTITY=rwa-admin ./scripts/deploy.sh`
> to produce a fresh deployment, then fill in the ids, the git commit (`git rev-parse HEAD`),
> and the WASM sha256 (`sha256sum target/wasm32v1-none/release/<contract>.wasm`).
> Use `scripts/generate_addresses.py` to sync the ids to the sister repos.

Deployments are produced by `scripts/deploy.sh`; copy the printed ids into the
table above.

To onboard another asset onto deployed compliance and registry contracts, use
`scripts/onboard_asset.sh`. It allowlists the issuer and the initial holders
(`HOLDERS_FILE`, a CSV of `address,jurisdiction[,expires_at]`), deploys and
initializes the asset-token against the given compliance contract (or reuses
`ASSET_TOKEN_ID`), and registers it. It asks before each step and reads each
result back, stopping on the first mismatch. Settings are documented at the
top of the script; `DRY_RUN=1` prints the commands without sending anything.
Its tests run against a stub CLI: `bash scripts/tests/onboard_asset_test.sh`.

## Mainnet

No mainnet contract ids have been published in this repository.

## Soroban protocol compatibility

All four contracts depend on Soroban SDK 26. Stellar's Soroban versioning
tracks the SDK/environment major with the protocol major; this source release
therefore sets protocol 26 as its minimum compatibility floor. See the
[Soroban versioning model](https://github.com/stellar/stellar-core/blob/master/docs/versioning-soroban.md).
This is a build compatibility floor, not a claim that every listed deployment
has been re-tested on every later protocol.

| Contract | Soroban SDK | Minimum protocol | Deployment verification |
|---|---:|---:|---|
| compliance | 26 | 26 | Rebuild the recorded commit and verify its WASM hash. |
| registry | 26 | 26 | Rebuild the recorded commit and verify its WASM hash. |
| dividend | 26 | 26 | Rebuild the recorded commit and verify its WASM hash. |
| asset-token | 26 | 26 | Rebuild the recorded commit and verify its WASM hash. |

Before a network protocol upgrade is adopted, review Stellar's upgrade guide
and relevant CAPs for host-function, resource-cost, and storage/TTL changes;
upgrade Soroban SDK deliberately, run the contract suite and release Wasm
build, then record the reviewed protocol and source commit here. Until that
review is complete, treat later protocols as unverified for this release.

## Verifying a deployment

To confirm that a deployed contract matches a given commit of this repository,
use `scripts/verify_deployment.sh`. It checks out the requested commit in a
temporary worktree, builds the wasm, fetches the deployed wasm, and compares
their sha256 hashes.

```sh
# Verify a contract against the current HEAD
scripts/verify_deployment.sh HEAD <contract-id>

# Verify a contract against a specific commit or tag
scripts/verify_deployment.sh v1.2.3 <contract-id>

# Verify against a non-default network (third positional argument)
scripts/verify_deployment.sh v1.2.3 <contract-id> testnet
```

The script prints `MATCH` when the locally built wasm matches the deployed
contract and `MISMATCH` otherwise, exiting non-zero on a mismatch so it can be
used in CI or audit scripts.

Requirements: `stellar` CLI (>= 26.0.0), `git`, and `sha256sum` (or `shasum`).
