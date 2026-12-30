# Sprint 0: Project Zomboid Build 42.23

- [x] TZ-01: archive the 42.22.2 prototype, establish the six-crate workspace, define domain and transport contracts, and add CLI and CI checks.
- [x] TZ-02: merge the RakNet 4 UDP transport and capture proxy into `main` (`80b046c`).
- [x] TZ-03: add the bounded wire codec, packet registry, per-peer limits, session and world state, and fixed-timestep server loop. Tests use in-memory channels and synthetic packet IDs.
- [x] TZ-04: connect `knox-server` to `RakNetServer` over UDP. Localhost tests cover handshakes, fragmentation, reconnects, admission limits, rate limits and shutdown.
- [x] TZ-05B: merge the isolated Build 42.23 sandbox and PowerShell launch scripts into `main` (`2cec2ab`).
- [x] TZ-06: add server-owned doors, item transfers, player profiles and atomic world snapshots. Tests cover competing pickups in one tick, reconnects with recycled IDs, Windows file replacement and corrupt saves.

## Milestone 0: stock capture and login

- [x] Capture a local stock 42.23.0 client and reference server through `knox-proxy` (M1, both directions). The Phase 1 codecs reproduced all 211 matching application messages byte for byte. The capture stays outside the repository.
- [x] TZ-08: implement RakVoice negotiation, Login, SpawnRegion, RequestData, profile lookup for a new character, immediate queue admission, radio, fishing and clock messages. Localhost UDP tests cover two concurrent logins and duplicate-name rejection.

M1 events 14–15 carry `0x2c` and Login before the `0x2d` reply at event 24. Four `0x0075` spawn regions follow. `0x002b` section 0 carries the options, game time and world dictionary (133,396 bytes in 131 parts). The client acknowledges it with `03 00`, checks slot zero and joins the queue. It then requests sections 1–5 separately. The first terrain request is `0x0029`.

`knox-server --game-dir <PATH>` reads `media/scripts` once at startup. Without this flag the server uses eight vanilla item names. Both modes generate the bootstrap in Rust with one fallback spawn point per region. Phase 1 checks the build and reserves a username for the connection. It does not verify passwords. Use a private test network and a disposable client cache.

Direct test on 2026-12-30: a stock 42.23.0 `-nosteam` client connected to `knox-server` with `--game-dir` (5,093 items). It left `LoadingQueueState`, completed `WorldDictionary.init()` and sent two `RequestZipList` batches for 1 and 39 chunks. The client then waited in `WorldStreamer.isBusy()`. Tests without game files use simulated UDP clients.

Discovery mode logs unknown `0x86` IDs, lengths and up to 16 payload bytes at `info`. Keep these logs private. Terrain, character creation records and movement still need handlers.

## Milestone 1: share a persistent world

`knox-server` saves `<save_dir>/world.knoxdb` every 60 seconds and on graceful shutdown. Set `autosave_interval_secs = 0` for shutdown only. After a crash, the server resumes from the last committed snapshot. Startup stops if the snapshot is corrupt or its world name differs from `world_name`.

The checks below require captured Build 42.23 gameplay packets and two stock clients.

- [ ] Connect two unmodified 42.23 clients to the same Knoxframe world.
- [ ] Verify that each player sees the other move.
- [ ] Open a shared door and verify its state on both clients.
- [ ] Transfer one item exactly once. Confirm that only the recipient holds it.
- [ ] Restart the server and reconnect both clients. Verify the door state and item ownership again.
