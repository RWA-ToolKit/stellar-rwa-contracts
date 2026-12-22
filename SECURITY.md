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

## Severity Classification

Severity is based on impact and on how realistic the attack is. The examples are
illustrative, and the maintainers set the final severity during the initial
assessment. Please include your own estimate and reasoning in the report.

| Severity | Definition | Examples in these contracts |
|----------|------------|-----------------------------|
| **Critical** | Direct theft, permanent loss or unauthorized creation of assets, or takeover of a contract, without a privileged key | Minting `asset-token` supply without admin authorization; moving another holder's balance without their authorization or allowance; draining `dividend` escrow or claiming twice; becoming admin without being the accepted nominee |
| **High** | Bypass of a core control, or funds locked or frozen for a long time, without a privileged key | Transferring to or from an address that `compliance` rejects; transferring while the token is paused; making a funded distribution permanently unclaimable for eligible holders |
| **Medium** | Incorrect state or loss of availability with limited or recoverable impact, or an attack that needs unusual conditions | Corrupting `registry` total value locked or valuations; making a public entry point exceed transaction limits through attacker-controlled growth; a delegated role such as the guardian or oracle acting beyond its documented scope |
| **Low** | Minor impact with no loss of funds or control | Missing or misleading events; a wrong error code; documentation that could lead an integrator to an unsafe setup |

Behaviour that the documentation describes as an admin power, such as an admin
minting tokens, is not a vulnerability in itself. A way for someone else to use
that power is. For a leaked admin key, see the
[incident response procedure](docs/admin-handover.md#if-the-current-admin-key-is-compromised).

## Bug Bounty

**There is currently no paid bug bounty programme.** The project has not
announced rewards for any severity and is not listed on a bug bounty platform.
Please do not expect payment for a report. The severity levels above are used to
prioritise fixes and do not imply a reward.

The response timeline and [safe harbor](#safe-harbor) apply to every good-faith
report regardless.

### Proposal: future bounty programme (not in effect)

> **Proposal only, awaiting a maintainer decision.** Nothing in this subsection
> is an offer, and no platform has been selected or contacted.

If the maintainers decide to fund a programme, they would need to settle:

- **Tiers.** Rewards could follow the severity levels above, from Critical down
  to Low. Amounts, currency and total budget are deliberately not suggested here.
- **Platform.** Either a hosted platform (Immunefi and HackenProof are two that
  cover smart contracts) or payments managed by the maintainers.
- **Scope and timing.** For example, whether rewards start only with a Mainnet
  deployment, since only Testnet contracts are published today.
- **Rules.** Eligibility, duplicate reports, proof-of-concept requirements and
  who approves payment.

A programme takes effect only when this section is updated to announce it.

## Scope

- Smart contracts in `contracts/`
- Documentation in `docs/`
- Fuzzing targets in `fuzz/`
- Deployment scripts in `scripts/`
- Deployed contract instances listed in [`DEPLOYMENTS.md`](DEPLOYMENTS.md), including the named Testnet contracts. No Mainnet contract ids are currently published.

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

## Operational Runbook: Rotating Asset-Token and Compliance Admins

The asset-token contract's `admin` and the linked compliance contract's admin
are stored independently and are not cross-checked on-chain. Rotating one does
not rotate the other, so a stale compliance admin remains a live authority even
after the asset-token admin is rotated.

Use the asset-token contract's admin-drift view function to compare the two
admin addresses and detect divergence before and after any rotation. When no
compliance contract is linked, the view reports that case without panicking.

When rotating authority (for example after an incident or operator change):

1. Query the admin-drift view on the asset-token contract and record the
   current asset-token admin and compliance admin.
2. Rotate the asset-token admin and the compliance admin together, in the same
   change window, so no stale authority remains.
3. Re-query the admin-drift view and confirm it reports no drift.
4. Monitor the admin-drift view off-chain and alert on any drift between the
   two admin addresses.
