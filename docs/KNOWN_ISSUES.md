# Known Issues and Open Engineering Debt

Baseline: `v0.1.0-prealpha` (`main`, Project Zomboid Build `42.23.0 bda9fe80f6`, `WorldVersion 253`, `66 / 306` opcodes registered).

Status tags match [docs/STATUS.md](STATUS.md) and [docs/ROADMAP.md](ROADMAP.md): `[LIVE-VERIFIED]`, `[E2E-VERIFIED]`, `[UNIT-VERIFIED]`, `[OPEN]`, and `[PENDING]`.

## P0 — Security and public-release blockers

Do not expose `barricade-server` to the public internet until every item below is closed.

| Area | Current behavior on `main` | Impact |
| --- | --- | --- |
| Steamworks authentication | Loopback `-nosteam` mode only; no `SteamGameServer` ticket verification. | Any client can claim any identity; hard blocker for any public release. |
| Account passwords | `LoginRequest` (`0x0001`) checks build version and active case-insensitive username collision only; passwords are ignored and no account store exists. | Disconnected profiles have no authenticated owner; another player can reclaim a saved username. |
| Lua checksum (`0x0000`) | `ConnectionDetails` sends `DoLuaChecksum = "false"`; `0x0000 Checksum` is unimplemented. | Modified client Lua scripts pass unchecked. |
| RBAC and admin packets | `PlayerRolePacket` (`0x0130`) sends a hardcoded non-admin role; admin and moderation opcodes (`0x00E3`..`0x00F1`, kicks, bans, whitelists) are absent. | No server administration, role capabilities, or moderation enforcement. |
| Persistence and `0x0004` reload | `world.barricadedb` v4 saves doors, containers, items, profiles, `WorldDictionary`, and `seeded_loot_chunks`; stove/light/window toggles, partial food fractions, health, stats, and XP stay in memory. `0x0004 LoadPlayerProfile` always reports slot `0` missing. | Appliance states and partial food reset on restart; returning players recreate character appearance. |
| Movement and action authority | `0x000D` accepts any finite `(x, y)` and valid `z` without collision or speed bounds and broadcasts to all peers; relays (`0x0010`..`0x0013`, `0x0057`) lack full visibility, obstruction, and server-side timing checks. | Clients can teleport, clip through walls, or emit out-of-range state changes. |

## P1 — Verified protocol, transport, and format bugs

| Component / Opcode | Verified defect on `main` | Reference |
| --- | --- | --- |
| `barricade-raknet` mixed reliability | `deliver_ordered_frame` delivers sequenced frames without advancing `next_order_index`, while outbound sequenced sends share ordered indexing; mixing `UnreliableSequenced` and `ReliableOrdered` on one channel can strand ordered frames. | `crates/barricade-raknet/src/server.rs` |
| `barricade-raknet` retry retention | `collect_nack_retransmits` and `collect_rto_retransmits` stop at `MAX_RETRIES` without evicting the entry, so active peers can retain exhausted `in_flight` slots until ACK or disconnect. | `crates/barricade-raknet/src/server.rs` |
| Single RakNet channel | Game sends hardcode `ChannelId(0)` with `ReliableOrdered` instead of vanilla channels `0..14` and per-packet reliability modes. | `crates/barricade-server/src/protocol_handler.rs` |
| `0x002B RequestData` cap | Hard `TRANSFER_LIMIT = 204,800 B` (`200 * 1024 B`) limit with no `PartDataACK (type = 4)` continuation window; rejects large modded `ConnectionDetails` payloads. | `crates/barricade-protocol/src/packets/transfer.rs` |
| `0x0078` batches and `ContainerId` | Decodes single-entry transactions only (`count == 1`). Server `container_key` rejects `DeadBody` (`0x01`), `IsoObject` (`0x03`), `InventoryContainer` (`0x08`, bags-in-bags), and unimplemented tags (`0x05`, `0x06`). `extra_data` rewrites outer `registry_id` and `item_id` without remapping nested `registry_id` shorts. | `crates/barricade-protocol/src/packets/items.rs`, `item_codec.rs`, `crates/barricade-server/src/protocol_handler.rs` |
| v253 `server-ref` chunk verifier | `222 / 1,344` real `server-ref` chunks fail strict `verify_iso_chunk_42_23` (nonzero `IsoFloorBloodSplat` counts, non-empty generators, rare object prefixes and trailers). | `crates/barricade-formats/src/chunk.rs`, `tests/muldraugh_smoke.rs` |
| Build 42 entities and `Base.Animal` | `Base.Animal` (`>= 259 B` payload) is excluded from loot and rejected on wire; Build 42 `0x012D GameEntity`, `0x012E SyncEntityResource`, `FluidContainer`, and `Durability` components are unimplemented. | `crates/barricade-formats/src/item_schema.rs`, `crates/barricade-protocol/src/packets/item_codec.rs` |
| Playtest visual and survival items | `[OPEN]` Muldraugh road dark square / chunk-boundary shadow seam (zero client errors; needs byte-level diff vs `server-ref`). `[PLANNED]` Passive hunger decay. Five TZ-SHIP-01 fixes (`IsoTree` seasonal sprites `[UNIT-VERIFIED]`, stove dial `C->S 0x00C5` `[E2E-VERIFIED]`, `0x0059`/`0x0089` window smash `[E2E-VERIFIED]`, `healthFromFoodTimer` `[E2E-VERIFIED]`, PowerShell 5.1 ANSI log guard `[UNIT-VERIFIED]`) plus `0x09` 3D ground drop/pickup await fresh live GUI sign-off. | [docs/STATUS.md](STATUS.md) |
| `barricade-proxy` M1 auditor | `container_id_wire_len` handles only tags `0x00`, `0x01`, `0x04`, and `0x07` (missing `0x02 WorldObject` and `0x09 Floor`), and `slice_contains_i32_be` matches item IDs via a raw 4-byte window scan that can produce false positives. | `crates/barricade-proxy/src/audit.rs` |

## P2 — Architecture and 100-player scale hotspots

Static baseline captured with `korsai 0.24.0` (`.korsai-baseline.json`, `482` findings) and `deslop-please 0.3.0` (`.deslop-please.allow`, `70` findings).

| Area / Rule | Location | Why it matters |
| --- | --- | --- |
| `blocking-in-async` (`korsai`: 5) | `crates/barricade-server/src/engine.rs` (`run`, `drain`), `transport.rs` (`bind`), `crates/barricade-proxy/src/relay.rs` (`start_relay`, `run_capture_writer`) | Synchronous `std::fs` writes, opens, and renames run on Tokio tasks and can stall tick or relay loops. |
| `module-cycle` (`korsai`: 5 / `deslop-please`: 4) | `barricade-server` (8-module cycle across `chunks`, `storage`, `world`, `engine`, `protocol_handler`, `transport`, `item_factory`, `session`), `barricade-formats` (`item_schema` <-> `catalog`), `barricade-protocol` (`frame` <-> `packets`), `barricade-proxy` (`inspect` <-> `audit`) | Tightly coupled internals make isolated testing and refactors harder across crates. |
| `panic-reachable-from-pub` (`korsai`: 22) | `barricade-formats` (`chunk.rs`, `loot.rs`, `catalog.rs`, `item_schema.rs`), `barricade-protocol` (`codec.rs`, `item_codec.rs`, `items.rs`, `player_sync.rs`, `spawn.rs`), `barricade-server` (`chunks.rs`, `protocol_handler.rs`) | Indexing, `copy_from_slice`, and `swap` calls remain reachable from public entrypoints without type-level bounds. |
| `silent-error` (7), `log-and-swallow` (1), `inert-config-field` (1), `duplicate-body` (4) | `barricade-raknet/src/server.rs` (`disconnect_peer` ignored), `barricade-proxy/src/relay.rs` (`task.await` ignored), `barricade-server/src/chunks.rs` (loot load error swallowed), `config.rs` (`server_name` unused), `barricade-formats` (duplicated binary helpers) | Hides disconnect/shutdown errors, leaves dead config fields, and duplicates low-level readers. |
| `field-leak` & `long-file` (`deslop-please`: 25 / 3) | `WorldState` and `PeerSession` internals accessed cross-module; `udp_e2e.rs` (`3,483` lines), `chunk.rs` (`2,675` lines), `protocol_handler.rs` (`2,599` lines) | Large monolithic handlers and exposed struct fields increase regression risk as M3-M5 systems land. |
| Serialized outbound forwarder | `crates/barricade-server/src/transport.rs` (`mpsc::channel(4096)`), `engine.rs` | One forwarder task serializes all outbound peer writes and retries; one slow peer or burst can back-pressure the loop. |
| `O(N^2)` movement and state fan-out | `crates/barricade-server/src/protocol_handler.rs` (`PLAYER_UPDATE_RELIABLE`, `STATE`, `EQUIP`) | Every movement and relay packet broadcasts to all `sessions.in_world()` peers without spatial interest filtering or coalescing. |
| Uncached synchronous chunk synthesis | `crates/barricade-server/src/chunks.rs`, `protocol_handler.rs` | Chunks synthesize synchronously on request with no shared compressed wire cache across overlapping subscribers. |
| Multi-player `--release` benchmarks `[PENDING]` | [docs/BENCHMARKS.md](BENCHMARKS.md) | Only 0-player idle `--release` is `[MEASURED]`; 2-player `--release`, 32-player soak, and 100-player load targets remain `[PENDING]`. |

## P3 — Unimplemented subsystems (M3-M5)

| Milestone | Subsystem | Current state |
| --- | --- | --- |
| **M3** | Zombies and population AI | `0x0033 ZombieRequest` accepted as no-op; no spawning, pathing, ownership handoff, or horde sync. |
| **M3** | Combat, wounds, and corpses | No melee or firearm hit validation, bleeding/infection, death, respawn, or lootable corpses. |
| **M4** | Vehicles | No vehicle spawning, physics authority, seats, fuel, parts, trunks, towing, or keys. |
| **M4** | Construction, barricades, and utilities | No carpentry/metalworking builds, barricades, generators, electricity/water shutoff, or cooking heat. |
| **M4** | Crafting, farming, animals, and fluids | No `0x012D`/`0x012E` recipes/workstations, farming/foraging/trapping, livestock, or `FluidContainer` mixing. |
| **M5** | Factions, safehouses, trading, and admin | No factions, safehouse claims, player-to-player trading, RCON, or moderation tools. |
| **M5** | Modding and `mlua` plugins | No Workshop Lua mod loading, checksum verification, or sandboxed `mlua` server plugin API. |
