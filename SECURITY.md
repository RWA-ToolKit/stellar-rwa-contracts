# Security

## Guardian changes (asset-token)

`asset-token::set_guardian` installs or removes the emergency-pause delegate. Because the guardian can call `pause` immediately, guardian changes are a high-risk operation and must be monitored.

### Monitoring

Guardian changes emit events that off-chain monitoring should alert on:

- **Guardian proposal** — emitted when the admin proposes a new guardian (or removal). The change is not yet effective.
- **Guardian activation** — emitted once the timelock/cooldown has elapsed and the change is accepted, at which point the new guardian can call `pause`.

Alerting on both events gives token holders and operators a window to react before a new guardian becomes active. Any unexpected guardian proposal or activation should be treated as a potential admin-key compromise.

### Timelock

Guardian changes follow a two-step, timelocked flow mirroring `propose_admin`/`accept_admin`: a proposed guardian only becomes active after the cooldown has elapsed and the change is accepted. Until then, the proposed guardian cannot call `pause`.
