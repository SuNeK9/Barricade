# Sprint 0: Project Zomboid Build 42.23

- [x] TZ-01: archive the 42.22.2 prototype, establish the six-crate workspace, define domain and transport contracts, and add CLI and CI checks.
- [x] TZ-02: merge the RakNet 4 UDP transport and capture proxy into `main` (`80b046c`).
- [x] TZ-03: add the bounded wire codec, packet registry, per-peer limits, session and world state, and fixed-timestep server loop. Tests use in-memory channels and synthetic packet IDs.
- [x] TZ-04: connect `knox-server` to `RakNetServer` over UDP. Localhost tests cover handshakes, fragmentation, reconnects, admission limits, rate limits and shutdown.
- [x] TZ-05B: merge the isolated Build 42.23 sandbox and PowerShell launch scripts into `main` (`2cec2ab`).
- [x] TZ-06: add server-owned doors, item transfers, player profiles and atomic world snapshots. Tests cover competing pickups in one tick, reconnects with recycled IDs, Windows file replacement and corrupt saves.

## Milestone 0: stock capture and login

- [x] Capture a local stock 42.23.0 client and reference server through `knox-proxy` (M1, both directions). The Phase 1 codecs reproduced all 211 matching application messages byte for byte. The capture stays outside the repository.
- [x] TZ-07: merge the 33-byte `UnconnectedPong` fix, capture inspector and [42.23.0 protocol specification](PROTOCOL.md) into `main` (`2b2bc35`).
- [x] TZ-08: implement RakVoice negotiation, Login, SpawnRegion, RequestData, profile lookup for a new character, immediate queue admission, radio, fishing and clock messages. Localhost UDP tests cover two concurrent logins and duplicate-name rejection.

M1 events 14–15 carry `0x2c` and Login before the `0x2d` reply at event 24. Four `0x0075` spawn regions follow. `0x002b` section 0 carries the options, game time and world dictionary (133,396 bytes in 131 parts). The client acknowledges it with `03 00`, checks slot zero and joins the queue. It then requests sections 1–5 separately. The first terrain request is `0x0029`.

`knox-server --game-dir <PATH>` reads `media/scripts` once at startup. The same ordered catalog supplies the world dictionary, clothing slots, model aliases and inventory IDs. Without game files, tests use a 15-item catalog. Phase 1 checks the build and reserves a username for the connection. It does not verify passwords. Use a private test network and a disposable client cache.

Discovery mode logs unknown `0x86` IDs, lengths and up to 16 payload bytes at `info`. Keep these logs private.

## Milestone 1: share a persistent world

- [x] TZ-09/09B: merge the native map loader, tile definitions, interactive v253 serialization, RakNet burst handling and shutdown flush into `main` (`4976746`).
- [x] TZ-10: stream v253 chunks, spawn clothed characters, announce players in both directions, relay movement with server-assigned IDs, and handle single doors and single-item transfers. The server updates a 13×13 subscription grid as players cross chunk boundaries.
- [x] TZ-11: integrate native Muldraugh, register doors and furniture compartments, seed starter items once and restore world and profile state on reconnect. Live verification limits are listed below.

An offline replay of `1798593222_b4223_m1_flow.knoxcap` reproduced 2,391 Phase 2 and 633 Phase 3 messages byte for byte. The door count includes 79 single-door `0x00c5` messages. Garage groups and other object types have different layouts. The capture has no rejection samples. The UDP tests exercise both rejection formats.

`knox-server` saves `<save_dir>/world.knoxdb` every 60 seconds and on graceful shutdown. Set `autosave_interval_secs = 0` for shutdown only. After a crash, the server resumes from the last committed snapshot. Startup stops if the snapshot is corrupt or its world name differs from `world_name`.

Snapshot v2 stores each door's object index. The reader accepts v1 and assigns index 1 to north doors and 2 to west doors. Older binaries cannot read a v2 snapshot. Reconnect restores position and transferred items by username. The client still creates the character and chooses its starting outfit on each login.

`milestone_shared_world_race_and_restart_over_udp` starts two clients against a seeded `BoundServer`. Both see one door open. One pickup succeeds and the other receives `Reject`. After a graceful restart the test checks the door, positions and inventory over UDP, then transfers the recovered item through the ground to the other player. A separate test delays ACKs across 676 reliable chunk parts, exceeding the RakNet send window of 512.

### TZ-10 flat terrain test, 2026-12-30

Two stock `42.23.0 bda9fe80f6` clients used `-nosteam`, separate temporary caches and a direct connection to `knox-server` at `127.0.0.1:16471`. The Rust server loaded 5,093 items from `--game-dir`. No proxy or Java server ran in the connection path. Both clients logged `WorldStreamer.isBusy() loop end`, `Player data received from the server`, `game loading took 6 seconds`, `STATE: exit zombie.gameStates.GameLoadingState` and `ReceivePlayerConnect` (MTU 1400).

| Online ID | `CreatePlayer` UTC | `PlayerConnect: InWorld` UTC | Worn slots in the inventory UI | Applied `0x000d` |
| --- | --- | --- | --- | ---: |
| 0 | 02:17:23.070720 | 02:17:26.434007 | 5: belt, polo, long socks, sneakers, pants | 134 |
| 1 | 02:17:26.879156 | 02:17:31.116391 | 6: belt, cap, crop top, socks, strapped shoes, skirt | 123 |

Each client received 169 initial chunks in batches of 40, 40, 40, 40 and 9. Both spawned at `(10695.5, 9383.5, 0)`, saw the other character move and walked on the visible surface. The server accepted `ScoreboardUpdate` and `SyncPerks` before `PlayerConnect` on both connections. Neither client logged a Java exception or crashed. Each console recorded 49 warnings, 57 Lua `WARN:MISSING` settings messages and 14 error-level messages about fonts, fluid names, a recipe icon and map metadata. The server logged no malformed or rejected packets in this run. Both peers timed out after the test processes stopped.

### TZ-11 native Muldraugh, 2026-12-30

`--game-dir` loads 516 tilesheets, 60,779 sprites and 5,093 items from the stock installation. The server advertises the verified `unemployed` point from `Muldraugh, KY/spawnpoints.lua` at `(10695.5, 9383.5, 0)`. With no game directory or a missing map cell, the server streams flat terrain. A corrupt cell fails the request.

The first load of the spawn chunk places `Base.Axe` (ID 1) and `Base.Bandage` (ID 2) in the nightstand at `(10694, 9382, 0)`, object 4, compartment 0. Seeding requires an empty item table and `next_item_id == 1`. Map registration preserves saved door revisions. `PlayerConnect` restores the owner's items via `0x007d` and sends subscribed door and item state. The first matching full-grid `0x00d8` skips duplicate additions. Later requests and streamed chunks refresh the requested area.

Two stock `42.23.0 bda9fe80f6` clients with separate temporary caches connected directly to `127.0.0.1:16491` using `-nosteam`. Both entered the furnished house at 02:52:07–08 UTC wearing five items each. Each received 169 chunks in 382 parts and sent 164 applied movement updates. The local v253 test verified 57 doors, 243 containers, 76 windows and 50 trees in that grid. At 02:52:19.379 UTC the Windows debug server's working set was **44,875,776 bytes (44.875776 MB, 42.796875 MiB)** with both players in world. Private bytes were 40,660,992. No Java server or proxy ran.

`alice1` took both items, returned the axe to the drawer, and `alice2` took it. At 02:52:32 UTC `ISOpenCloseDoor` opened the north door at `(10695, 9381, 0)`, object 4, for both players. Ctrl+C saved tick 2860 with 64 doors, two profiles, two items and next ID 3. Shutdown reported zero unsent commands and no save error. The same `--save-dir` reloaded on the same port. Both returning profiles received `0x00c5` and one private `0x007d`. The clients showed the open door, one bandage for `alice1` and one Firefighter Axe for `alice2`.

Each client logged 49 warnings, 57 missing Lua settings and 14 error-level entries for fonts, fluid names, a recipe icon and map metadata. Neither client logged a Java exception, duplicate item ID or JVM crash in the transfer and reconnect checks. Earlier trials exposed a missing weapon mask, repeated inventory additions and a pre-connect `0x0086`; the subsequent live runs verified those fixes.

The transfer run also exposed one unknown `0x002a` cancellation and one unsupported `0x09` ground drop. The updated codec and localhost UDP tests cover cancellation, ground drop, pickup by the other player, stale pickup rejection and restart. Stock ground rendering and a final live run with zero unknown or rejected packets remain unverified. An earlier exploratory run logged `0x0010` during wall climbing. Equipment actions remain unsupported.

### Two-client live sign-off

- [x] Connect two unmodified 42.23 clients to the same Knoxframe world.
- [x] Verify that each player sees the other move.
- [x] Spawn clothed in a real Muldraugh house.
- [x] Open a shared door and verify its state on both clients.
- [x] Transfer the axe through a drawer and confirm sole ownership. The competing pickup and `Reject` were tested over localhost UDP.
- [x] Restart the server and reconnect both profiles. Verify the door state and item ownership again.
- [ ] Confirm `0x09` ground drop and pickup in the stock UI and repeat the packet check on the final build.
