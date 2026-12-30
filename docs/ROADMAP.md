# Barricade Roadmap (M0-M5)

Status tags used across this matrix:
- `[LIVE-VERIFIED]`: verified with unmodified Project Zomboid Build `42.23.0 bda9fe80f6` clients.
- `[E2E-VERIFIED]`: verified by headless localhost UDP integration tests (`cargo test --workspace`).
- `[UNIT-VERIFIED]`: verified by unit tests and offline format/codec checks.
- `[IN-PROGRESS]`: partially implemented with known open defects listed in [README.md](../README.md#known-issues-and-missing-features).
- `[PLANNED]`: not implemented yet.

## Milestone summary

| Milestone | Goal | Status |
| --- | --- | --- |
| **M0** | 6-crate Rust workspace, RakNet 4 UDP transport, capture proxy, Build `42.23.0` login handshake | `[LIVE-VERIFIED]` |
| **M1** | Native Muldraugh v253 chunk synthesis, 2-client movement, shared doors, anti-dupe transfers, `world.barricadedb` | `[LIVE-VERIFIED]` |
| **M2** | Universal 5,092-item codec, vanilla loot tables, appliances, timed actions, chat, ground items, lifecycle | `[LIVE-VERIFIED]` (core) / `[E2E-VERIFIED]` (TZ-SHIP-01 fixes) / `[PLANNED]` (`0x0004`) |
| **M3** | Steam auth, passwords, admin/roles, zombies, combat, health/wounds, player death | `[PLANNED]` |
| **M4** | Vehicles, construction/barricades, crafting (`0x012D`), utilities, erosion, farming, animals, fluids | `[PLANNED]` |
| **M5** | Workshop Lua mods, `mlua` server plugins, 32-player and 100-player load verification | `[PLANNED]` |

## Detailed subsystem matrix

### 1. Transport and RakNet 4 (`barricade-raknet`)

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| RakNet 4 handshake, 33-byte `UnconnectedPong`, MTU negotiation | M0 | `[LIVE-VERIFIED]` | Stock `42.23.0` client connects at MTU 1400 |
| Reliable/ordered/split packet framing, ACK/NACK, burst send window | M0-M1 | `[LIVE-VERIFIED]` | Tested beyond 512-packet window (676 delayed-ACK parts) |
| Per-peer packet rate limits, split caps, admission cap, clean shutdown | M0-M1 | `[E2E-VERIFIED]` | Enforced before gameplay dispatch |
| RakVoice (`0x2C` / `0x2D`) negotiation | M0 | `[LIVE-VERIFIED]` | Handshake complete; voice relay `[PLANNED]` |
| Packet fragmentation under 32-100 player burst load | M5 | `[PLANNED]` | Pending load test tool |

### 2. Auth, Steam, and administration

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Build version check (`42.23.0`) and active duplicate-username rejection | M0 | `[LIVE-VERIFIED]` | Local `-nosteam` only |
| Session lifecycle (`0x0069 PlayerTimeout`, `0x006C ServerQuit`, FIFO `OnlineId` + `session_generation`) | M2 | `[E2E-VERIFIED]` | Eliminates stale-ID reuse races |
| Steam ticket verification (`SteamGameServer` auth) | M3 | `[PLANNED]` | **Hard blocker before any public release** |
| Account password hashing, whitelist/blacklist, kicks and bans | M3 | `[PLANNED]` | Not implemented yet |
| Admin roles, permissions (`0x0130 PlayerRole`), RCON / server commands | M3 | `[PLANNED]` | Currently sends default non-admin role only |

### 3. World, map, and chunks (`barricade-formats`, `barricade-server`)

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| `.lotheader` / `.lotpack` / `.tiles` parsing (`516` tilesets, `60,779` sprites) | M1 | `[LIVE-VERIFIED]` | `100%` sprite parity against `1,122` `server-ref` chunks |
| `WorldVersion 253` `IsoChunk` synthesis and 13x13 streaming | M1 | `[LIVE-VERIFIED]` | `14.08 ms` for 169 Muldraugh chunks in `--release` |
| Exact per-square `.lotheader` room lookup | M2 | `[UNIT-VERIFIED]` | Verified across `243` Muldraugh spawn-grid containers |
| Multi-region spawn selection (West Point, Rosewood, Riverside) | M2 | `[UNIT-VERIFIED]` | All 4 regions parsed; Muldraugh verified live |
| Erosion tree species expansion (replacing `jumbo_tree_01_0` placeholder) | M2 | `[UNIT-VERIFIED]` | Deterministic seasonal vanilla `IsoTree` sprites (`0` placeholders in `169` Muldraugh chunks); pending GUI sign-off |
| Chunk blend/shadow seam audit (road boundary dark square) | M2 | `[IN-PROGRESS]` | Needs byte-level diff against `server-ref` |
| Full `IsoRegion`, roofs/lighting, and dynamic `ClimateManager` weather | M4 | `[PLANNED]` | Currently static morning climate snapshot |

### 4. Items, loot, and persistence (`barricade-protocol`, `barricade-formats`, `barricade-server`)

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| 16-class `InventoryItem` wire codec (`5,092 / 5,092` non-`Animal` items) | M2 | `[UNIT-VERIFIED]` | Zero `ItemVisual` NPE traps; `12-74 B` blobs |
| `WorldDictionary` stock order (`Base.Axe = 4360`, `Base.Bandage = 2689`) | M2 | `[UNIT-VERIFIED]` | Persisted with tombstones in `world.barricadedb` v4 |
| Authentic `ItemPickerJava` room/container loot rolling (`1,420` procedural / `1,715` rooms) | M2 | `[LIVE-VERIFIED]` | Empty stoves; food-only fridges/freezers; no re-seed on reload |
| Timed `0x0078` anti-dupe transfers + `reserved_items` lock + cancel | M2 | `[LIVE-VERIFIED]` | Vanilla progress bar; competing pickups get `Reject` |
| 3D ground WorldItems (`0x0081 AddItemToMap`, `0x0084 RemoveItemFromSquare`, `ContainerId 0x09`) | M2 | `[E2E-VERIFIED]` | Pending final live stock UI drop/pickup sign-off |
| `world.barricadedb` v4 atomic snapshot (doors, items, profiles, `WorldDictionary`, `seeded_loot_chunks`) | M1-M2 | `[LIVE-VERIFIED]` | Backward-compatible with v1/v2/v3; appliance/window/food-fraction persistence pending |
| `Base.Animal` 259+ B payload and `FluidContainer` item components | M4 | `[PLANNED]` | `Base.Animal` cleanly excluded from loot minting |

### 5. Doors, appliances, windows, and building

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Single `IsoDoor` open/close (`0x007A` -> `0x00C5`) and persistence | M1 | `[LIVE-VERIFIED]` | Synced across clients and restarts |
| 4-part `DoubleDoor` and N-part `GarageDoor` (`65 B` / `77 B` `hasParts`) | M2 | `[E2E-VERIFIED]` | Verified in `verify_iso_chunk_42_23` and UDP E2E |
| `IsoStove` toggle via inventory panel (`0x007A`) and Settings dial (`C->S 0x00C5`) | M2 | `[LIVE-VERIFIED]` / `[E2E-VERIFIED]` | Inventory toggle `[LIVE-VERIFIED]`; Settings dial (`C->S 0x00C5`, clamped `0..=500`, `secondsTimer >= 0`) `[E2E-VERIFIED]` |
| `IsoLightSwitch` and `IsoWindow` open/close (`0x007A` and `C->S 0x00C5`) | M2 | `[E2E-VERIFIED]` | State currently in-memory only |
| Window smashing and broken glass (`0x0059 SmashWindow`, `0x0089 AddBrokenGlass`) | M2 | `[E2E-VERIFIED]` | Registered (`66 / 306` opcodes), broadcasts `0x00C5` + `0x0089` on smash and `0x00C5` on glass removal |
| Barricades, carpentry/metalworking construction, world crafting (`0x012D GameEntity`) | M4 | `[PLANNED]` | Craft actions currently return `Reject` |

### 6. Player state, health, and chat

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Clothed character spawn, mutual movement (`0x000D`), 2 s idle heartbeat | M1-M2 | `[LIVE-VERIFIED]` | `0` exceptions in 9-minute 2-player live test |
| Weapon equip/unequip (`ISEquipWeaponAction`, `0x0013`) and clothing wear (`ISWearClothing`) | M2 | `[LIVE-VERIFIED]` | Fire Axe equip verified live; clothing relays `[E2E-VERIFIED]` |
| Climb/vault state relays (`0x0010`..`0x0013`, `0x0057`) | M2 | `[E2E-VERIFIED]` | Wall climb exercised cleanly in live playtest |
| Live chat (`General`, `Say` with floating overhead text) | M2 | `[LIVE-VERIFIED]` | `Shout` and `Whisper` PM (`0x010E`..`0x0116`) `[E2E-VERIFIED]` |
| Eating food (`ISEatFoodAction`, `0x0080` / `0x0088` / `0x00A8`) | M2 | `[E2E-VERIFIED]` | Reduces hunger toward `0.0` and sets `healthFromFoodTimer > 0.0` ("Well Fed") in `160 B` `0x00A8`; passive decay `[PLANNED]` |
| Returning profile full reload (`0x0004 LoadPlayerProfile`) | M2 | `[PLANNED]` | Position and items restore, but client recreates appearance |
| BodyDamage wounds, bleeding, infection, XP/skills, moodles, player death | M3 | `[PLANNED]` | Default healthy stats only |

### 7. Zombies and combat

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Zombie population spawning, cell migration, and state sync | M3 | `[PLANNED]` | `0x0033 ZombieRequest` accepted as no-op |
| Zombie pathing, hearing/sight aggro, and horde clustering | M3 | `[PLANNED]` | Server-authoritative simulation |
| Melee and firearm hit validation, shove/stomp, PvP toggle, corpses | M3 | `[PLANNED]` | Required for playable survival loop |

### 8. Vehicles

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Vehicle spawning, physics ownership handoff, fuel, and part inventory | M4 | `[PLANNED]` | Not started |
| Entering/exiting seats, towing, keys, and collision damage | M4 | `[PLANNED]` | Not started |

### 9. Utilities, farming, animals, and fluids

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Electricity and water shutoff timers, generators, stove heat/cooking | M4 | `[PLANNED]` | Stoves toggle state only; cooking simulation pending |
| Farming, foraging, trapping, fishing simulation | M4 | `[PLANNED]` | `FishingData` currently sends static bootstrap reply |
| Build 42 livestock/animals, fluid containers, liquid mixing | M4 | `[PLANNED]` | Excluded from M2 scope |

### 10. Roleplay, `mlua` plugins, and security

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Clean-room bounded parser, `#![forbid(unsafe_code)]`, zero panics outside tests | M0-M2 | `[UNIT-VERIFIED]` | Enforced via workspace lints and `cargo clippy -D warnings` |
| Windows PowerShell 5.1 ANSI log compatibility (`NO_COLOR` / `WT_SESSION` / TTY) | M2 | `[UNIT-VERIFIED]` | Disables ANSI escapes on legacy Windows conhost/PowerShell 5.1 (`main.rs`) |
| Workshop Lua mod loading and checksum verification | M5 | `[PLANNED]` | Vanilla `-nosteam` only today |
| Server-side `mlua` plugin API and RP hooks (economy, logging, anti-cheat) | M5 | `[PLANNED]` | Target for RP server operators |
| 32-player soak and 100-player load benchmarks | M5 | `[PLANNED]` | See [docs/BENCHMARKS.md](BENCHMARKS.md) |
