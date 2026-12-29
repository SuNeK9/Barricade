# Sprint 0: Project Zomboid Build 42.23

- [x] TZ-01: archive the 42.22.2 prototype, establish the six-crate workspace, define domain and transport contracts, and add CLI and CI checks.

## Milestone 0: capture a stock session

- [ ] Implement the `knox-raknet` transport behind the TZ-01 contracts (TZ-02).
- [ ] Forward a local stock 42.23 client session through `knox-proxy` to a matching reference server.
- [ ] Capture and inspect both directions, record reproducible [observations](PROTOCOL.md) and add sanitized golden tests.

## Milestone 1: share a persistent world

- [ ] Connect two unmodified 42.23 clients to the same Knoxframe world.
- [ ] Verify that each player sees the other move.
- [ ] Open a shared door and verify its state on both clients.
- [ ] Transfer one item exactly once. Confirm that only the recipient holds it.
- [ ] Restart the server and reconnect both clients. Verify the door state and item ownership again.
