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
- [x] TZ-12/12B: merge the one-click `play-knox.ps1` launcher, full 5,093-item Build 42.23.0 schema, vanilla Lua loot tables parser/roller, and chunk room extraction into `main` (`0502f7f`).
- [x] TZ-13: add the universal 16-class Build 42.23.0 `InventoryItem` wire codec covering all 5,093 vanilla items with guaranteed `WorldDictionary` short-ID parity (`0x002B/0` <-> `0x007D`), wire deterministic room-based Muldraugh loot spawning via `LootTables` and `NativeMapLoader::load_chunk_rooms`, and persist `world_seed` + `seeded_loot_chunks` in `world.knoxdb` v3 (preserving v1/v2 backward compatibility).
- [x] TZ-14A: fix all TZ-SPEC-02 P0/P1 `item_codec.rs`/`item_schema.rs`/`item_factory.rs` defects across all 5,093 Build `42.23.0` items (`ItemVisual` omit/RGB-tint fix eliminating the 114-item `AllowRandomTint` NPE, `Map` `fontCount`/`symbolCount` header order, `KeyRing` 0 B tail, `Animal` exclusion & typed `Err` guard, `Weapon`/`Food`/`Radio`/`Literature`/`Drainable`/`WeaponPart`/`Key`/`Moveable` fields, `i8::MAX` condition clamp, `8 B` `extra_data` min, omit `E 0x0000_2000`), add `0x0069 PlayerTimeout`, `0x006C ServerQuit`, `0x010F PlayerLeaveChat`, FIFO `OnlineId` + `session_generation` fence and 2 s silent-player `0x000D` heartbeat, persist `WorldDictionary` in `world.knoxdb` v4 with `ItemCatalog::stock_42_23_order` (`Base.Axe = 4360`, `Base.Bandage = 2689`), emit `MuscleStrainFactor = "1.0"`, fix `spawn.rs::player_trailer` 3 B shift, and add exact per-square `room_name_for_square` loot lookup.

An offline replay of `1798593222_b4223_m1_flow.knoxcap` reproduced 2,391 Phase 2 and 633 Phase 3 messages byte for byte. The door count includes 79 single-door `0x00c5` messages. Garage groups and other object types have different layouts. The capture has no rejection samples. The UDP tests exercise both rejection formats.

`knox-server` saves `<save_dir>/world.knoxdb` every 60 seconds and on graceful shutdown. Set `autosave_interval_secs = 0` for shutdown only. After a crash, the server resumes from the last committed snapshot. Startup stops if the snapshot is corrupt or its world name differs from `world_name`.

Snapshot v3 extends v2 with `world_seed` and `seeded_loot_chunks` so emptied Muldraugh containers never re-seed after a restart. The reader remains backward-compatible with v1 and v2 snapshots (marking occupied v1/v2 container chunks as seeded on load). Older binaries cannot read a v3 snapshot. Reconnect restores position and transferred items by username. The client still creates the character and chooses its starting outfit on each login.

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

### TZ-13 universal all-items codec & Muldraugh loot, 2026-12-30

- `knox-protocol::packets::item_codec` implements `WireItemClass` (all 16 Build 42.23.0 item classes), `ItemWireSpec`, and `encode_inventory_item`, wired into `InventoryItem::from_wire_spec` (`0x007D`) with zero `knox-formats` dependency.
- `bootstrap::world_dict_item_registry_ids` and `world_dict_ordered_short_names` provide a single shared source of truth guaranteeing 1:1 `WorldDictionary` short-ID parity between `0x002B/0` (`ConnectionDetails`) and `0x007D`.
- `CreatePlayerResponse` (`0x0005`) has a regression test verifying all 17 `BodyPart.stiffness` floats (`BodyPart + 77..81`) equal `0.0`.
- `knox-server::item_factory::ItemFactory` maps every `ItemCatalog` entry to `ItemWireSpec`. Local Build 42.23.0 verification encoded **5,093 / 5,093** vanilla items through `encode_inventory_item` and `0x007D` roundtrip with **0 errors** and **5,093 / 5,093** `WorldDictionary` ID parity (blob sizes 16–175 B).
- `NativeMapChunkProvider` loads `LoadedChunk.rooms` via `NativeMapLoader::load_chunk_rooms` and `LootTables` from `--game-dir`. Across the 169-chunk Muldraugh spawn grid, **243 / 243** containers across 55 seeded chunks stocked **746** deterministic vanilla items (**352** unique item types across 10 classes), keeping `Base.Axe` and `Base.Bandage` available in the spawn nightstand `(10694, 9382, 0)`. Reloading from `world.knoxdb` v3 seeded **0** duplicate items.
- Headless UDP E2E (`multi_class_loot_transfer_race_and_restart_no_reseed_over_udp`) verifies 6 item classes (`Food`, `Weapon`, `Literature`, `Clothing`, `Drainable`, `Container`), `0x0086` -> `0x007D`, `0x0078` transfers, `0x09` ground drop + 2-player race (1 `Accept`, 1 `Reject`), and restart persistence with zero loot re-seeding. Live GUI inspection remains for user one-click run via `play-knox.ps1`.

### TZ-14A bytecode-audit stability hotfix, 2026-12-30

- `knox-formats::item_schema` parses all Build `42.23.0` weapon (`ClipSize`, `MinRangeRanged`, `RecoilDelay`, `AimingTime`, `ReloadTime`, `HitChance`, `MinAngle`, `MaxAngle`, `FireMode`, `CyclicRateMultiplier`, `Min/MaxSightRange`), food (`Proteins`, `Lipids`, `Carbohydrates`, `UnhappyChange`, `BoredomChange`, `IsCookable`, `DangerousUncooked`, `StressChange`, `FatigueChange`, `EnduranceChange`, `PainReduction`, `FluReduction`, `FoodSicknessChange`, `PoisonPower`), literature (`CanBeWrite`), drainable (`UseDelta` default `0.03125`), key (`Padlock`), and radio script properties; `ItemCatalog::stock_42_23_order` reproduces Build `42.23.0` Java `HashMap` bucket order (`cap = 8192`), placing `Base.Axe` at `4360` and `Base.Bandage` at `2689`.
- `knox-protocol::packets::item_codec` resolves all P0/P1 audit findings: omits `H 0x08` (`ItemVisual`) by default (or emits `mask = 0x01` + 3B RGB tint), drops redundant `E 0x0000_2000` (`wetCooldown`) and `Clothing` `0x10`, clamps condition to signed `i8::MAX` (`127`), accepts `8 B` `extra_data`, emits 0 B tail for `KeyRing`, rejects `Animal` without `>= 259 B` `extra_data`, fixes `Map` `i16(2), u8(fontCount), i32(symbolCount)` order, emits `Radio` `has_device_data = 0` by default (exact `mediaType: i8` tail when explicit), canonical `Literature` page widths (`i8`/`i16`/`i32`), `floor()` drainable/weapon-part uses, and full `Weapon`/`Food`/`Key`/`Moveable` fields.
- `knox-protocol` adds `0x0069 PlayerTimeout` (5 B), `0x006C ServerQuit` (3 B), and `0x010F PlayerLeaveChat` (11 B), emits `MuscleStrainFactor = "1.0"` and core sandbox defaults in `ConnectionDetails`, and fixes the 3-byte `extraInfoFlags`/`voiceType` shift in `spawn.rs::player_trailer`.
- `knox-server` broadcasts `0x0069` on `InWorld` peer disconnect before FIFO `OnlineId` recycling (`session_generation` fence), sends `0x006C` on graceful shutdown, runs a 2-second silent-player `0x000D` heartbeat, persists `WorldDictionary` (`full_type -> i16`, `next_dict_info_id`, `removed = 0x08` tombstones) in `world.knoxdb` v4 (backward-compatible with v1/v2/v3), and resolves exact per-square rooms via `room_name_for_square` (reassigning 52/243 Muldraugh spawn-grid containers to their exact `.lotheader` room; note that the spawn trailer at `(10692, 9383, 0)` is an open-plan `livingroom` in `41_36.lotheader` while adjacent Muldraugh houses such as `(10693, 9395, 0)` resolve to exact `kitchen`).
- Local Build `42.23.0` verification (`all_items_muldraugh`): **5,092 / 5,092** non-`Animal` items encoded with **0** errors and **0** `ItemVisual(mask = 0x00)` NPE traps (12–74 B blobs), `Base.Animal` excluded from loot and cleanly rejected without blob, **5,093 / 5,093** `WorldDictionary` parity (`Base.Axe = 4360`, `Base.Bandage = 2689`), and **243 / 243** containers stocked (**750** items across **360** types) with **0** re-seeding after v4 reload.
