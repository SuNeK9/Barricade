# Sprint 0: Project Zomboid Build 42.23

- [x] TZ-01: archive the 42.22.2 prototype, establish the six-crate workspace, define domain and transport contracts, and add CLI and CI checks.
- [x] TZ-02: merge the RakNet 4 UDP transport and capture proxy into `main` (`80b046c`).
- [x] TZ-03: add the bounded wire codec, packet registry, per-peer limits, session and world state, and fixed-timestep server loop. Tests use in-memory channels and synthetic packet IDs.
- [x] TZ-04: connect `knox-server` to `RakNetServer` over UDP. Localhost tests cover handshakes, fragmentation, reconnects, admission limits, rate limits and shutdown.
- [x] TZ-05B: merge the isolated Build 42.23 sandbox and PowerShell launch scripts into `main` (`2cec2ab`).
- [x] TZ-06: add server-owned doors, item transfers, player profiles and atomic world snapshots. Tests cover competing pickups in one tick, reconnects with recycled IDs, Windows file replacement and corrupt saves.

## Milestone 0: capture a stock session

`knox-server` is ready for Build 42.23 probes. Discovery mode logs unknown `0x86` packet IDs, payload lengths and up to 16 payload bytes in hex at `info`. Keep these logs private. Verify gameplay IDs against captures before implementing handlers.

- [ ] Forward a local stock 42.23 client session through `knox-proxy` to a matching reference server.
- [ ] Capture and inspect both directions, record reproducible [observations](PROTOCOL.md) and add sanitized golden tests.

## Milestone 1: share a persistent world

`knox-server` saves `<save_dir>/world.knoxdb` every 60 seconds and on graceful shutdown. Set `autosave_interval_secs = 0` for shutdown only. After a crash, the server resumes from the last committed snapshot. Startup stops if the snapshot is corrupt or its world name differs from `world_name`.

The checks below require captured Build 42.23 gameplay packets and two stock clients.

- [ ] Connect two unmodified 42.23 clients to the same Knoxframe world.
- [ ] Verify that each player sees the other move.
- [ ] Open a shared door and verify its state on both clients.
- [ ] Transfer one item exactly once. Confirm that only the recipient holds it.
- [ ] Restart the server and reconnect both clients. Verify the door state and item ownership again.
