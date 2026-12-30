# Sprint 0: Project Zomboid Build 42.23

- [x] TZ-01: archive the 42.22.2 prototype, establish the six-crate workspace, define domain and transport contracts, and add CLI and CI checks.
- [x] TZ-03: add the bounded wire codec, packet registry, per-peer limits, session and world state, and fixed-timestep server loop. Tests use in-memory channels and synthetic packet IDs.

## Milestone 0: capture a stock session

- [ ] TZ-02: Neon 4 is implementing `knox-raknet` and `knox-proxy` in parallel on `feat/neon-raknet-proxy`.
- [ ] TZ-04: connect `RakNetServer` to the server loop after the transport merge. Register gameplay IDs only after checking 42.23 captures.
- [ ] Forward a local stock 42.23 client session through `knox-proxy` to a matching reference server.
- [ ] Capture and inspect both directions, record reproducible [observations](PROTOCOL.md) and add sanitized golden tests.

## Milestone 1: share a persistent world

- [ ] Connect two unmodified 42.23 clients to the same Knoxframe world.
- [ ] Verify that each player sees the other move.
- [ ] Open a shared door and verify its state on both clients.
- [ ] Transfer one item exactly once. Confirm that only the recipient holds it.
- [ ] Restart the server and reconnect both clients. Verify the door state and item ownership again.
