# Changelog

All notable changes in Barricade are tracked here against actual `main` merges. Target game build: **Project Zomboid Build 42.23.0** (`bda9fe80f6`, `WorldVersion 253`).

## Pre-Alpha v0.1-prealpha (2026-12-30)

### TZ-SHIP-01: Pre-release polish, 5 surgical fixes, path sanitization, and live screenshots
- Replaced raw `.lotheader` `jumbo_tree_01_0` (`0x001C1800`) placeholders inside `IsoTree` (`class_id = 0x1C`) with deterministic Build `42.23.0` seasonal vanilla jumbo tree sprites (`SEASONAL_JUMBO_TREE_SPRITES`, verified against `1,122` `server-ref` chunks; `0` placeholder sprites remain across `169 / 169` Muldraugh chunks).
- Handled inbound `C->S 0x00C5 SyncIsoObject` for `IsoStove` (`16`, clamping `maxTemperature` to `0.0..=500.0` and `secondsTimer >= 0`), `IsoLightSwitch` (`29`), and `IsoWindow` (`26`) with reach validation, `WorldState` updates, and chunk subscriber rebroadcasts.
- Registered `0x0059 SmashWindow` (`13 B`, `NetObject + action`) and `0x0089 AddBrokenGlass` (`9 B`, `Tile`) in `barricade-protocol` (`66 / 306` opcodes), wired authoritative window `destroyed` / `glass_removed` transitions and broadcasts (`0x00C5` + `0x0089` on smash, `0x00C5` on glass removal) in `barricade-server`.
- Wired `healthFromFoodTimer` into `PlayerStatsPacket` (`0x00A8`, exact `160 B`) and `ISEatFoodAction` so reducing hunger into the well-fed range (`<= 0.15`) emits positive `healthFromFoodTimer` ("Well Fed" moodle trigger).
- Disabled ANSI color escapes by default on legacy Windows PowerShell 5.1 consoles in `barricade-server/src/main.rs` (`WT_SESSION` / VT env / `NO_COLOR` / TTY detection).
- Removed all hardcoded local drive paths from local smoke tests and all 7 `tools/dev/*.ps1` scripts (switching defaults to `$env:BARRICADE_SANDBOX_DIR` / `%LOCALAPPDATA%\barricade-pz-clean`), updated public GitHub links to `xhthc/Barricade`, and attached 3 cropped live multiplayer PNG screenshots to `README.md` and `README_RU.md`.

### TZ-14B (`c884cab`): Appliances, timed actions, chat, multi-part doors, and ground items
- Blocked generic `other` loot fallback on 15 specialized appliance and storage container types (`stove`, `microwave`, `toaster`, `coffeemaker`, `fridge`, `freezer`, `medicine`, `washer`, `dryer`, `clothingwasher`, `clothingdryer`, `barbecue`, `fireplace`, `oven`, `bin`) and applied authentic `ItemPickerJava` roll modifiers (`VANILLA_LOOT_MODIFIER = 0.6`). Stoves now spawn empty and fridges/freezers spawn food only.
- Serialized interactive `IsoStove` (`class_id = 16`, 11-byte OFF tail), `IsoLightSwitch` (`class_id = 29`, 23 B room or modifiable RGB/bulb tail), and multi-part `DoubleDoor` / `GarageDoor` segment indices (`+2/+4/+8` open offsets). `verify_iso_chunk_42_23` passes `169 / 169` Muldraugh chunks and `1,122` real `server-ref` chunks at 100% sprite match.
- Replaced instant `0x0078` transfers with a tick-driven timed queue and mid-timer `reserved_items` lock (competing pickups return `Reject`; cancel and disconnect release locks).
- Added a `0x007A` / `0x0079` timed action scheduler covering `ISOpenCloseDoor` (single, 4-part double, N-part garage), `ISOpenCloseWindow`, `ISToggleStoveAction`, `ISToggleLightAction`, `ISEquipWeaponAction`, `ISUnequipAction`, `ISWearClothing`, and `ISEatFoodAction`.
- Fixed `0x00C5 SyncIsoObject` door offsets (`19`, `20`, `25..27`), added `hasParts` garage lists (`65 B` / `77 B`), and added typed `Stove`, `Window`, and `LightSwitch` sync payloads.
- Added `0x0010`..`0x0013` and `0x0057` climb/vault relays, `0x0080` / `0x0088` / `0x00A8` item and player stats sync, live chat (`0x0110` / `0x0111` / `0x0112` / `0x0116` + `0x010E` / `0x010F` PM lifecycle), and 3D ground WorldItems (`0x0081` / `0x0084` + `ContainerId` `0x01` / `0x02` / `0x09`).

### TZ-14A (`8077a59`): Item codec audit hotfixes, lifecycle packets, `world.barricadedb` v4, exact room loot
- Resolved all TZ-SPEC-02 P0/P1 `InventoryItem` wire codec defects across Build `42.23.0` (`ItemVisual` omit/RGB-tint fix removing the 114-item `AllowRandomTint` NPE, `Map` header order, `KeyRing` 0 B tail, `Base.Animal` exclusion and typed `Err` guard, `i8::MAX` condition clamp, `Weapon` / `Food` / `Radio` / `Literature` / `Drainable` / `WeaponPart` / `Key` / `Moveable` fields).
- Matched stock Java `HashMap` bucket order in `ItemCatalog::stock_42_23_order` (`Base.Axe = 4360`, `Base.Bandage = 2689`) and persisted `WorldDictionary` with tombstones in `world.barricadedb` v4 (backward-compatible with v1/v2/v3).
- Added `0x0069 PlayerTimeout`, `0x006C ServerQuit`, `0x010F PlayerLeaveChat`, FIFO `OnlineId` recycling with `session_generation` fencing, and a 2-second idle `0x000D` heartbeat.
- Fixed `spawn.rs::player_trailer` 3-byte shift, emitted `MuscleStrainFactor = "1.0"`, and switched loot lookup to exact per-square `room_name_for_square`.

### TZ-13 (`6287121`): Universal item codec and persistent Muldraugh loot
- Implemented `WireItemClass` and `encode_inventory_item` across all 16 Build `42.23.0` item classes with 1:1 `WorldDictionary` short-ID parity (`0x002B/0` <-> `0x007D`).
- Wired deterministic room-based Muldraugh loot spawning and persisted `world_seed` + `seeded_loot_chunks` in `world.barricadedb` v3.

### TZ-12 / TZ-12B (`0502f7f`): `play-barricade.ps1` launcher, 5,093-item schema, Lua loot tables
- Added isolated Windows sandbox launcher `tools/dev/play-barricade.ps1` and proxy Milestone 1 auditor.
- Parsed all `5,093` Build `42.23.0` item scripts (`ItemCatalog`), `1,420` procedural loot tables, `1,715` room mappings (`LootTables`), and `.lotheader` room geometry.

### TZ-11 (`30f30bd`): Native Muldraugh integration and two-client live sign-off
- Connected two unmodified Build `42.23.0` clients directly to `barricade-server` in native Muldraugh with clothed spawn, mutual movement, shared door state, item transfers, and restart persistence (`38.78 MiB` private / `42.80 MiB` working set in debug build).

### TZ-09 / TZ-09B & TZ-10 (`4976746`, `1efe4ff`): Native v253 chunk engine and flat-terrain multiplayer
- Added `.tiles` loader (`516` tilesets, `60,779` sprites), `WorldVersion 253` `IsoChunk` synthesizer and verifier, RakNet burst hardening, 13x13 chunk streaming, clothed spawn, movement relay, single doors, and anti-dupe item transfers.

### TZ-07 & TZ-08 (`2b2bc35`, `06a8f24`): Build 42.23.0 protocol spec and Phase 1 login
- Fixed 33-byte `UnconnectedPong`, documented Build `42.23.0` wire protocol (`docs/PROTOCOL.md`), and implemented RakVoice negotiation, Login, SpawnRegion, RequestData, queue admission, radio, fishing, and clock sync.

### TZ-01 through TZ-06 (`cd1e439`..`d14f25a`): v2 workspace bootstrap
- Replaced the Build `42.22.2` prototype with the 6-crate Build `42.23.0` workspace (`barricade-core`, `barricade-raknet`, `barricade-protocol`, `barricade-formats`, `barricade-proxy`, `barricade-server`), bounded wire codec, packet registry, RakNet 4 UDP transport, capture proxy, isolated clean sandbox scripts, authoritative doors/items, and atomic `world.barricadedb` snapshots.

## Archived Prototype (2026-12-13)

### `archive/b42.22-proto` (`9304ff5`, tag `legacy-42.22-proto`)
- Initial single-player Rust prototype targeting Project Zomboid Build `42.22.2` (`pz-*` crates). Archived when Build `42.23.0` changed wire framing and world serialization to `WorldVersion 253`.
