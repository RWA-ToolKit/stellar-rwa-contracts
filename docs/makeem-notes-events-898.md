# Note to maintainers: event catalog (#898)

`docs/EVENTS.md` already enumerates every event topic and data tuple per
contract, so no new catalog is added here. Remaining gaps relative to the
issue text:

- The catalog is per-repo rather than per-contract and is maintained by hand;
  the suggested sync script that greps `env.events().publish(` is not present.
- The `simulate_transfer_batch`, `simulate_mint_batch`, `version_info` and
  `version_notes_uri` functions are read-only and emit no events, so
  `docs/EVENTS.md` needs no change for them.
- The dividend section of `docs/EVENTS.md` was not re-verified against source
  because `contracts/dividend/src/lib.rs` on `main` ends mid doc-comment
  (before `cancel_distribution`).
