# Barricade Architecture (Build 42.23.0)

**Barricade** is organized as a six-crate Rust workspace (`barricade-*`). Every crate forbids `unsafe` (`unsafe_code = "forbid"`), and non-test code denies `unwrap`, `expect`, and `panic!`.

## Workspace crates

| Crate | Scope | Dependencies boundary |
| --- | --- | --- |
| `barricade-core` | `BuildVersion::PZ_42_23` (`42.23.0`), `PeerId`, `OnlineId`, `ServerTick`, `SquareCoord`, `ChunkCoord`, `CellCoord`, `WorldPos`, delivery modes | Pure Rust types; zero I/O, async, or network dependencies |
| `barricade-raknet` | RakNet 4 UDP server, handshake, 33-byte `UnconnectedPong`, reliability/ACK/NACK, split reassembly, per-peer rate and size caps | `tokio`, `bytes`, `barricade-core` |
| `barricade-protocol` | Bounded wire reader/writer, `PacketRegistry` (`66 / 306` Build `42.23.0` `0x86` opcodes + `2` RakVoice frames), 16-class `InventoryItem` wire codec | Pure codecs; zero `barricade-formats` or I/O dependencies |
| `barricade-formats` | `.lotheader` / `.lotpack` / `.tiles` parsers, `WorldVersion 253` `IsoChunk` synthesizer and verifier, `ItemCatalog` (`5,093` items), `LootTables` (`1,420` procedural / `1,715` rooms), spawnpoints | File parsing and synthesis; zero networking |
| `barricade-proxy` | Development-only local MITM relay, `.barricadecap` recorder, offline inspector, capture diffing, and Milestone 1 auditor | Never required to run the server |
| `barricade-server` | Fixed-tick authoritative engine (`20 Hz` default), `SessionManager`, `ProtocolHandler`, timed transfer/action queues, `WorldState`, atomic `world.barricadedb` v4 storage | Orchestrates `barricade-raknet`, `barricade-protocol`, and `barricade-formats` |

## World coordinates

- **Chunk:** 8x8 squares (`CHUNK_SIZE_SQUARES = 8`).
- **Cell:** 32x32 chunks, or 256x256 squares (`CHUNKS_PER_CELL = 32`).
- **Z levels:** `-32` through `31` (Build 42 extended height range).
- Coordinate conversions in `SquareCoord` and `ChunkCoord` use Euclidean division: square `(-1, 256)` belongs to chunk `(-1, 32)` and cell `(-1, 1)`.
- Each connected player maintains a 13x13 chunk interest window (`169` chunks) refreshed as they cross chunk boundaries.

## Runtime data flow

```text
Stock PZ 42.23.0 Client (UDP)
            │
            ▼
┌────────────────────────┐  PeerEvent / OutboundPacket (bytes::Bytes + reliability)
│    barricade-raknet    │  UDP framing, MTU 1400, ACK/NACK, split reassembly, rate limits
└───────────┬────────────┘
            │
            ▼
┌────────────────────────┐  PacketRegistry::validate_incoming (direction, auth stage, max bytes)
│   barricade-protocol   │  Bounded decode/encode (66 gameplay opcodes + 0x2C/0x2D RakVoice)
└───────────┬────────────┘
            │
            ▼
┌────────────────────────┐  Fixed-tick authoritative loop (20 Hz default)
│    barricade-server    │  Sessions · Timed transfer/action queues · Chat · WorldState
└──────┬──────────┬──────┘
       │          │
       ▼          ▼
barricade-formats  world.barricadedb v4
(Muldraugh         (atomic lock + temp + rename,
 .lotpack,          CRC-32, WorldDictionary,
 .tiles,            doors, items, profiles,
 scripts,           seeded_loot_chunks)
 Lua loot)
```

1. **Startup:** `barricade-server` loads `ServerConfig` (CLI flags + optional TOML). When `--game-dir` is supplied, `barricade-formats` parses `516` `.tiles` sheets (`60,779` sprites), `1,420` procedural + `1,715` room Lua loot tables, `1,004` item script files (`5,093` items in stock Build `42.23.0` Java `HashMap` bucket order), and Muldraugh spawnpoints once into memory.
2. **Ingress validation:** `barricade-raknet` enforces per-peer MTU, split limits (`1 MiB` max), connection caps, and idle timeouts before delivering reassembled payloads. `barricade-server` applies per-peer token-bucket rate limiting (`512` pkt/s default, burst `512`, `20` strikes disconnect) and `PacketRegistry::validate_incoming` checks direction, payload size, and auth stage (`PreAuthAllowed` -> `AuthenticatedOnly` -> `InWorldOnly`).
3. **Chunk synthesis and loot:** On `0x0029 RequestZipList`, `NativeMapChunkProvider` synthesizes `WorldVersion 253` `IsoChunk` payloads from cached cells (LRU capacity `16`), extracts doors, windows, stoves, light switches, containers, and per-square rooms, and rolls deterministic vanilla `ItemPickerJava` loot once per chunk.
4. **Timed actions and anti-dupe:** `0x0078` item transfers and `0x007A` timed actions enter per-tick server queues. Transfers acquire a `reserved_items` lock while the progress bar runs so competing pickups receive `Reject`, and cancellation (`0x0079 GeneralAction`) or disconnect releases every lock cleanly.
5. **Session lifecycle:** Disconnecting `InWorld` peers trigger `0x0069 PlayerTimeout` and `0x010F PlayerLeaveChat`. `SessionManager` recycles `OnlineId`s via a FIFO queue paired with a monotonic `session_generation` fence. Silent players receive a 2-second `0x000D` heartbeat. Graceful shutdown broadcasts `0x006C ServerQuit` and flushes `world.barricadedb`.

## Persistence (`world.barricadedb` v4)

- Binary file header (`24` bytes): magic `BARRDB01`, format version `4`, target `BuildVersion` (`42.23.0`), payload length, and IEEE CRC-32.
- Atomic writes use an OS file lock (`world.barricadedb.lock`), write to `world.barricadedb.tmp`, and replace `world.barricadedb`. Corrupt snapshots or mismatched `world_name` halt startup instead of silently wiping state.
- Persists `world_name`, `world_seed`, `tick`, `doors`, `profiles` (username -> last position + offline inventory key), `items`, `seeded_loot_chunks`, and `WorldDictionary` (`full_type -> i16`, `next_dict_info_id`, tombstones). Backward-compatible reader loads v1, v2, and v3 snapshots.
- Default autosave runs every 60 seconds (`autosave_interval_secs = 0` limits saves to graceful shutdown).
- Toggled stove, light switch, and window states plus partial food consumption fractions are currently in-memory only and not yet included in the v4 schema.

## Security invariants and current gaps

- All network input is untrusted: lengths, collection counts, float finiteness, coordinates (`z` in `-32..=31`), container ownership, interaction range, and chat author binding are checked server-side.
- `strict_unknown_packets` defaults to `false` (discovery mode logs unknown `0x86` opcodes without dispatching them).
- **Not implemented yet:** Steam authentication, password verification, admin permissions, and `0x0004 LoadPlayerProfile` full character reload. Keep `bind_addr` on loopback (`127.0.0.1`) until M3 authentication lands.

## Verification baseline

- `231` default unit and headless UDP E2E tests pass via `cargo test --workspace --locked` without game files.
- `4` `#[ignore]` local Build `42.23.0` tests verify all `5,092` non-`Animal` items, `5,093` `WorldDictionary` IDs, `169 / 169` Muldraugh chunks, and `1,122` real `server-ref` chunks against a local Steam installation.
- See [PROTOCOL.md](PROTOCOL.md) for wire layouts and [STATUS.md](STATUS.md) for live playtest logs.
