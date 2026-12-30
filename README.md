<div align="center">

<img src="assets/knoxframe.png" width="144" alt="Pixel art of a watchtower above a lit cabin">

<h1>Barricade</h1>

<p>A native Rust dedicated server for Project Zomboid Build 42.23.0</p>

<p><strong>English</strong> · <a href="README_RU.md">Русский</a></p>

<p>
  <a href="#what-works-right-now">Status</a> ·
  <a href="#resource-usage-vs-vanilla-java-42230">Benchmarks</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#known-issues-and-missing-features">Known Issues</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="https://github.com/xhthc/Knoxframe/issues/new?template=bug_report.yml">Issues</a>
</p>

</div>

> [!IMPORTANT]
> **Early Pre-Alpha (`42.23.0 bda9fe80f6`, `WorldVersion 253`).** Barricade is under active development and is not ready for public production servers. Only a core slice of the Build 42.23.0 protocol is implemented (`64 / 306` opcodes registered).

> [!WARNING]
> **Local test network only (`127.0.0.1`, `-nosteam`).** Barricade does not implement Steam authentication, password verification, or admin roles and permissions yet. Do not expose this server to the public internet. Steam authentication is a hard blocker before any public release or The Indie Stone forum announcement.

> [!CAUTION]
> **Clean-room project.** This repository contains zero Project Zomboid Java source code, zero game assets, and zero copyrighted files. Running the server against native Muldraugh requires your own licensed Steam copy of Project Zomboid (`--game-dir`).

## Why Barricade

The stock Project Zomboid Build 42.23.0 Java dedicated server takes roughly 25 seconds to boot and reserves about 788 MB of private memory before a single player joins. On heavily modded roleplay servers, JVM garbage collection pauses, high per-world RAM overhead, and client-trusted state create both hosting costs and item-duplication issues. Barricade rewrites the dedicated server in Rust with bounded wire parsing, zero `unsafe` code, and server-authoritative checks for item ownership, transfers, and world state.

## Resource usage vs vanilla Java (42.23.0)

Measured on Windows 11 Pro (20-core / 28-thread Intel CPU, 32 GiB RAM, `rustc 1.101.0`, PZ `42.23.0 bda9fe80f6`). Full methodology, raw per-run logs, and reproduction commands live in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

| Server build and load | Boot time | Private memory | Working set | Peak working set | Status |
| --- | ---: | ---: | ---: | ---: | --- |
| Barricade (`knox-server --release`, 0 players idle, `--game-dir`) | **194 ms** (median, 3 runs) | **58.16 MiB** (`60.98 MB`) | 61.32 MiB (`64.30 MB`) | 61.32 MiB (`64.30 MB`) | `[MEASURED]` |
| Barricade (`knox-server --release`, 2 players) | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` |
| Barricade (`knox-server` DEBUG, 2 live stock clients in Muldraugh, TZ-11) | n/a | 38.78 MiB (`40.66 MB`) | 42.80 MiB (`44.88 MB`) | 54.08 MiB | `[HISTORICAL]` |
| Vanilla Java `knox_ref` (`-nosteam -Xms2g -Xmx4g`, 0 players idle, TZ-05B) | 25.4 s | **787.7 MB** (`~751.2 MiB`) | 4,827.1 MB* | n/a | `[HISTORICAL]` |

*\*On Windows, ZGC maps the same Java heap across multiple virtual address views, which inflates Working Set (`4,827.1 MB`). Compare **Private memory** (`60.98 MB` vs `787.7 MB` idle) for a fair footprint metric.*

Post-TZ-12B Barricade builds load all 1,420 procedural loot tables, 1,715 room loot mappings, 516 tilesets (60,779 sprites), and 5,093 typed item definitions at startup, which adds roughly 20 MiB over the pre-loot TZ-11 DEBUG run. On the same machine in `--release`, `knox-formats` loads all 516 tilesets in `53.34 ms` and synthesizes and verifies all 169 Muldraugh spawn-grid chunks in `14.08 ms`.

2-player `--release`, 32-player soak, 100-player load testing, and vanilla Java benchmarks with active players are `[PENDING]`.

## What works right now

Every claim below carries its verification level: `[LIVE-VERIFIED]` (tested with unmodified `42.23.0` Steam clients), `[E2E-VERIFIED]` (headless localhost UDP integration tests), or `[UNIT-VERIFIED]` (crate unit tests and offline format checks). See [docs/STATUS.md](docs/STATUS.md) for full run logs.

- **Two-client native Muldraugh multiplayer `[LIVE-VERIFIED]`:** Two unmodified Build `42.23.0 bda9fe80f6` clients connect directly to `knox-server` over RakNet 4 UDP, stream a 13x13 grid (169 chunks) synthesized from `.lotheader`/`.lotpack`/`.tiles`, spawn clothed inside the Muldraugh spawn house, and see each other move in real time. Zero Java exceptions or protocol errors appeared across both client logs in the latest 9-minute two-player playtest.
- **Shared doors and atomic persistence `[LIVE-VERIFIED]`:** Single doors sync across clients (`0x00C5`) and persist across server restarts in `world.knoxdb` v4 along with player positions, inventories, `WorldDictionary`, and `seeded_loot_chunks` (so emptied containers never re-seed).
- **Timed anti-dupe item transfers `[LIVE-VERIFIED]`:** Container-to-player and player-to-container transfers (`0x0078`) run on a server-side tick queue with the vanilla progress bar, mid-timer item reservation locks (competing pickups return `Reject`), and cancel/disconnect release.
- **Appliances, loot tables, and weapon equip `[LIVE-VERIFIED]`:** Muldraugh containers roll deterministic vanilla `ItemPickerJava` tables (`194 / 243` spawn-grid containers stocked with `524` items across `300` types; stoves spawn empty; fridges and freezers spawn food only). Stoves toggle on and off from the inventory panel (`0x007A` `ISToggleStoveAction`), and weapons equip cleanly into hands and hotbar (`ISEquipWeaponAction` / `0x0013 Equip`).
- **Live multiplayer chat `[LIVE-VERIFIED]`:** `General` and `Say` chat messages (`0x0110` / `0x0111`) relay between players with overhead floating text, range checks, and server-bound author names. `Shout` (`< 60` tiles) and `Whisper` PM lifecycle (`0x010E` / `0x010F` / `0x0112` / `0x0116`) are `[E2E-VERIFIED]`.
- **Universal item codec and `WorldDictionary` parity `[UNIT-VERIFIED]` `[E2E-VERIFIED]`:** `5,092 / 5,092` non-`Animal` Build `42.23.0` items encode and roundtrip through `0x007D` with zero `ItemVisual` NPE traps and `5,093 / 5,093` `WorldDictionary` short-ID parity (`Base.Axe = 4360`, `Base.Bandage = 2689`). `Base.Animal` is excluded from loot minting and cleanly rejected without its 259-byte blob.
- **Session lifecycle and heartbeat `[E2E-VERIFIED]`:** Graceful disconnect broadcasts `0x0069 PlayerTimeout` and `0x010F PlayerLeaveChat`, FIFO `OnlineId` recycling with a monotonic `session_generation` fence prevents stale-ID races, graceful shutdown broadcasts `0x006C ServerQuit`, and a 2-second idle `0x000D` heartbeat prevents ghost timeouts.
- **Multi-part doors, windows, light switches, climbs, and 3D ground items `[E2E-VERIFIED]`:** 4-part double doors, N-part garage doors (`65 B` / `77 B` `hasParts` payloads), `IsoWindow` open/close, `IsoLightSwitch`, climb/vault state relays (`0x0010`..`0x0013`, `0x0057`), and 3D ground WorldItems (`0x0081` / `0x0084` with `ContainerId 0x09`) pass headless UDP E2E tests and `verify_iso_chunk_42_23` (`169 / 169` Muldraugh chunks and `1,122` real `server-ref` chunks at 100% sprite match).

## Known issues and missing features

### Confirmed live playtest issues (TZ-14B audit)

1. **Invisible trees (flat green floor blobs):** `knox-formats` emits Muldraugh's `.lotheader` placeholder sprite `jumbo_tree_01_0` (`0x001C1800`) verbatim as `IsoTree` and sets `erosion.init = 1` with `eHaveSpawned = 0`. Real vanilla chunks never send `jumbo_tree_01_0`; Erosion replaces it with seasonal tree species sprites first.
2. **Dark square / chunk-boundary shadow seam near the cone-lined road:** Seen visually in the live playtest with zero client log errors or warnings. `chunk.rs` currently writes zero extra blend/room header entries and uninitialized square erosion alongside a static default `ClimateManagerPacket`. Byte-level diffing of that exact square against `server-ref` is still needed to isolate the exact visual cause.
3. **Stove Settings dial does not toggle the stove:** Clicking Turn On/Off in the inventory panel works via `0x007A` (`ISToggleStoveAction`), but using the Stove Settings dialog sends `C->S 0x00C5` (`SyncIsoObject`), which has no match arm in `protocol_handler.rs::handle_frame` yet and is dropped.
4. **Windows cannot be smashed:** `0x0059` (`SmashWindow`) and `0x0089` (`AddBrokenGlass`) are not registered in `knox-protocol` yet, so discovery mode ignores them.
5. **Eating food does not fill hunger or show the "Well Fed" moodle:** `session.rs` starts `hunger` at `0.2` with no passive hunger decay tick, `protocol_handler.rs` clamps hunger to `0.0..=1.0`, and `PlayerStatsPacket::encode` (`0x00A8`) hardcodes `healthFromFoodTimer = 0.0`.
6. **Crafting recipes (such as making meat patties) are rejected:** `NetTimedAction` only parses 8 core actions; craft recipes and Build 42 `0x012D` (`GameEntity`) are not implemented yet.
7. **Raw ANSI escape codes (`←[2m`) in Windows PowerShell 5.1:** `knox-server` initializes `tracing_subscriber::fmt()` with ANSI colors enabled without enabling Windows console VT processing.
8. **Partial persistence scope:** `world.knoxdb` v4 persists doors, containers, items, profiles, `WorldDictionary`, and `seeded_loot_chunks`, but toggled stove/light/window states and partially eaten food fractions currently live in memory only.

### Major systems not implemented yet

- **Security and administration:** Steam authentication, password verification, account database, admin roles, permissions, kicks/bans, and whitelist/blacklist.
- **Character persistence:** Full returning-profile reload (`0x0004 LoadPlayerProfile`); reconnecting players keep saved position and inventory but still pass through character creation.
- **Zombies and combat (M3):** Zombie spawning, AI, pathing, melee/firearm hit validation, health/wounds, and death/corpses.
- **World simulation (M4):** Vehicles, construction and barricades, electricity/water utilities, farming, animals, fluid containers, erosion, and dynamic weather.
- **Extensibility and scale (M5):** Workshop Lua mod compatibility, server-side `mlua` plugins, and 100-player load and soak verification.

## Screenshots

Screenshots are being staged in [assets/screenshots/](assets/screenshots/README.md).

<!--
Drop the 4 cropped, privacy-safe PNGs into assets/screenshots/ and uncomment this block:

| Native Muldraugh 2-player session | Timed anti-dupe transfer |
| :---: | :---: |
| ![Two players in Muldraugh](assets/screenshots/01-muldraugh-multiplayer.png) | ![Timed inventory transfer](assets/screenshots/02-inventory-timed-transfer.png) |

| Stove toggle, weapon equip, and chat | Release server footprint |
| :---: | :---: |
| ![Stove, axe, and chat](assets/screenshots/03-stove-equip-chat.png) | ![Server startup and memory](assets/screenshots/04-server-footprint.png) |
-->

## Quick start

Requires Rust `1.101` or newer and a local Steam installation of Project Zomboid **Build 42.23.0** (`bda9fe80f6`). Unit and UDP E2E tests run without game files.

```sh
git clone https://github.com/xhthc/Knoxframe.git
cd Knoxframe
cargo test --workspace --locked
cargo build --release --locked -p knox-server
```

Run the native Muldraugh server on loopback:

```sh
./target/release/knox-server \
  --bind 127.0.0.1:16261 \
  --game-dir "<path-to-ProjectZomboid>" \
  --save-dir "<save-dir>" \
  --log-level info
```

On Windows, the isolated sandbox launcher starts `knox-server` and two clean `-nosteam` clients without touching `%USERPROFILE%\Zomboid` (pass `-SandboxDir <sandbox-dir>` to override the local default):

```powershell
.\tools\dev\play-knox.ps1 -Players 2 -Release -ResetWorld -SandboxDir "<sandbox-dir>"
```

Connect from a stock `42.23.0` client started with `-nosteam` and a disposable `-cachedir` to `127.0.0.1:16261`. Press `Ctrl+C` to flush `world.knoxdb` and shut down cleanly.

## Roadmap

Full subsystem matrix: [docs/ROADMAP.md](docs/ROADMAP.md).

| Milestone | Scope | Status |
| --- | --- | --- |
| **M0** | Six-crate workspace, RakNet 4 UDP transport, capture proxy, Build `42.23.0` login handshake | `[LIVE-VERIFIED]` |
| **M1** | Native Muldraugh v253 chunks, 2-client movement, shared doors, anti-dupe transfers, `world.knoxdb` | `[LIVE-VERIFIED]` |
| **M2** | Universal 5,092-item codec, vanilla loot tables, appliances, timed actions, chat, ground items, lifecycle | `[LIVE-VERIFIED]` (core) / `[IN-PROGRESS]` (stove dial, windows, hunger, trees, `0x0004`) |
| **M3** | Steam auth, passwords, admin/roles, zombie simulation, combat, wounds, player death | `[PLANNED]` |
| **M4** | Vehicles, building/barricades, crafting (`0x012D`), utilities, erosion, farming, animals, fluids | `[PLANNED]` |
| **M5** | Workshop Lua mod loading, `mlua` server plugin API, 32-player and 100-player load verification | `[PLANNED]` |

## Repository layout and protocol coverage

The public project name is **Barricade**; the local Cargo workspace and crate names keep their original `knox-*` identifiers from `Knoxframe`.

| Crate | Responsibility |
| --- | --- |
| [knox-core](crates/knox-core) | Pure domain types: `BuildVersion`, IDs, ticks, coordinates, delivery modes (zero I/O or async) |
| [knox-raknet](crates/knox-raknet) | RakNet 4 UDP transport, framing, ACK/NACK, split reassembly, per-peer rate and size limits |
| [knox-protocol](crates/knox-protocol) | Bounded Build `42.23.0` wire codecs, 16-class `InventoryItem` encoder, packet registry |
| [knox-formats](crates/knox-formats) | `.lotheader`/`.lotpack`/`.tiles` map readers, v253 chunk synthesizer, script and Lua loot parsers |
| [knox-proxy](crates/knox-proxy) | Local MITM capture, offline inspector, diffing, and Milestone 1 auditor (dev only) |
| [knox-server](crates/knox-server) | Fixed-tick authoritative game loop, session lifecycle, timed action queues, `world.knoxdb` v4 |

**Protocol coverage:** `64 / 306` Build `42.23.0` `0x86` opcodes registered in [crates/knox-protocol/src/registry.rs](crates/knox-protocol/src/registry.rs), plus `2` RakVoice (`0x2C` / `0x2D`) negotiation frames.

More docs: [Architecture](docs/ARCHITECTURE.md) · [Protocol notes](docs/PROTOCOL.md) · [Status log](docs/STATUS.md) · [Benchmarks](docs/BENCHMARKS.md) · [Changelog](CHANGELOG.md) · [Contributor rules](AGENTS.md).

## Clean room and license

Barricade is an independent clean-room project with no affiliation with The Indie Stone or Project Zomboid. Project Zomboid is a trademark of The Indie Stone.

Original code in this repository is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Neither license grants rights to Project Zomboid or its assets.
