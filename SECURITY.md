# Security Policy

These contracts custody real-world asset value. Please report vulnerabilities responsibly.

## Reporting a Vulnerability

**Do not open a public issue.** Use [GitHub private vulnerability reporting](https://github.com/RWA-ToolKit/stellar-rwa-contracts/security/advisories/new)
to send a confidential report to the repository maintainers. Repository
administrators must keep private vulnerability reporting enabled for this
channel to accept reports.

Include:
- Description of the vulnerability
- Steps to reproduce
- Impact assessment
- Your contact information

## Response Timeline

These are targets, not guarantees. The clock starts when the report is submitted
through the private channel above.

| Stage | Target |
|-------|--------|
| Initial response (acknowledgement that a maintainer has seen the report) | within **48 hours** |
| Initial assessment: severity, whether it is accepted, and a fix timeline | within **7 days** |
| Patch for critical severity | within **30 days** |
| Public disclosure, coordinated with the reporter | within **90 days** |

If you have not received an initial response within the target, please add a
comment on your advisory to ping the maintainers again.

## Scope

- Smart contracts in `contracts/`
- Documentation in `docs/`
- Fuzzing targets in `fuzz/`
- Deployment scripts in `scripts/`
- Deployed contract instances listed in [`DEPLOYMENTS.md`](DEPLOYMENTS.md), including the named Testnet contracts. No Mainnet contract ids are currently published.

### Known trust assumptions

These behaviours are intentional in the current source. They are not treated as
vulnerabilities on their own, but operators must account for them.

- **Single-admin sweep of unclaimed dividends (issue #842).**
  `dividend.reclaim_unclaimed` transfers the whole remaining balance of a
  distribution (`total_amount - distributed`) to the stored admin address once
  the distribution's deadline has passed. It requires one admin signature and
  has no second approval, timelock, or separate recipient. `cancel_distribution`
  likewise returns the whole escrow to the admin while no claim has been
  processed. The trust assumption is that the admin key is the only party able
  to sweep these funds, and that the key is held securely. A compromised admin
  key can reclaim the entire unclaimed pool of any distribution whose deadline
  has passed. Operators should:
  - run the admin as a multisig account or a hardware-backed key, so that no
    single key can sign a reclaim (see [Key Management](docs/admin-handover.md#key-management));
  - set and publish a deadline for each distribution that holders can rely on
    and that has been reviewed before the distribution is created. A
    distribution with no deadline can never be reclaimed;
  - monitor the `reclaim` and `cancel` events (see [`docs/EVENTS.md`](docs/EVENTS.md))
    and alert on any reclaim or cancellation that was not scheduled.

  A separate treasury recipient for reclaimed funds is a possible fix. It would
  change the function's ABI and storage, so it is a proposal for the maintainers
  and is not implemented here.

- **Asset-token snapshot is caller-supplied (issue #851).**
  `dividend.create_distribution`, which wraps `create_distribution_deadline`,
  reads one value from the linked asset token: `total_supply()`, which must be
  greater than zero or the call fails with `ZeroSupply`. It does not read any
  holder balance from the asset token. The denominator stored for the
  distribution is the sum of the admin-supplied `eligible` list, not the
  asset token's `total_supply()`. Distributions therefore trust that the
  `eligible` snapshot reflects the asset token's holders at creation time. The
  contract does not verify it, and a wrong or malicious snapshot is not caught
  on chain. Operators should build the `eligible` list from the asset token's
  balances at creation and review it before the distribution is funded (see
  [the security considerations in `docs/dividend.md`](docs/dividend.md#security-considerations)).

## Supported Versions

Security fixes are made on the default branch and released from it. There are
no long-lived release branches and no tagged releases yet, so only the latest
source receives fixes.

| Version / branch | Supported for security fixes |
|------------------|------------------------------|
| `main` (latest source) | Yes |
| Any other branch, fork or older commit | No: please reproduce against `main` first |
| Deployed contract instances in [`DEPLOYMENTS.md`](DEPLOYMENTS.md) | In scope for reports (see below); a fix means a new deployment of the patched source |

All deployed contract ids listed in [`DEPLOYMENTS.md`](DEPLOYMENTS.md) are in
scope, including an instance whose deployed version predates the current source
version. The current source `VERSION` constants are: asset-token `1`, compliance
`2`, dividend `5`, and registry `2`. These values are exposed by each contract's
`version()` function.

## Out of Scope

- Third-party dependencies (report to their maintainers)
- Social engineering or phishing
- Denial of service attacks on testnet

## Safe Harbor

We consider good-faith security research that follows this policy to be authorized and will not pursue legal action.
