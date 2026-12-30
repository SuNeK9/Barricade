# Project Zomboid Build `42.23.0` Clean-Room Wire Protocol Specification

Verified against a full local `-nosteam` live capture (`b4223_m1_flow.barricadecap`, PZ `42.23.0`, `9,265` UDP datagrams, `9,422` significant decoded events, `167/167` split reassemblies, `decode_errors=0`, `unknown=0`) and cross-checked against the historical `archive/b42.22-proto` baseline.

All offsets in packet tables are relative to byte `0` of the decoded RakNet application payload (including the 3-byte `0x86` header for game packets) unless stated otherwise. All multi-byte integers and IEEE-754 floats in the PZ application layer are **Big-Endian** (`BE`).

---

## 1. Transport & RakNet `42.23.0` Parameters

| Parameter | Observed Build `42.23.0` Value | Evidence / Notes |
| --- | --- | --- |
| Transport | RakNet 4.x over UDP | Primary UDP port (`16261` upstream) carried 100% of traffic (`pri=9265`, `aux=0`) in `-nosteam`. |
| `OFFLINE_MAGIC` | `00 FF FF 00 FE FE FE FE FD FD FD FD 12 34 56 78` | Standard 16-byte RakNet offline magic. |
| `protocol_version` | `6` (`0x06`) | Observed in `OpenConnectionRequest1` (`0x05`). |
| `UnconnectedPing` (`0x01`) | `33` bytes | `0x01` + `time_ms: i64 BE` + `OFFLINE_MAGIC (16B)` + `client_guid: u64 BE` (`0`). |
| `UnconnectedPong` (`0x1c`) | **`33` bytes** (empty MOTD) | `0x1c` + `ping_time: i64 BE` + `server_guid: u64 BE` + `OFFLINE_MAGIC (16B)`. **No 2-byte `0x0000` MOTD length prefix** when MOTD is empty! |
| `OpenConnectionRequest1` (`0x05`) | `1464` bytes UDP payload (`1492` MTU on wire) | `0x05` + `OFFLINE_MAGIC (16B)` + `proto (0x06)` + `1446` zero padding bytes (`1464 + 28 IP/UDP = 1492`). |
| `OpenConnectionReply1` (`0x06`) | `28` bytes | `use_security=false`, `mtu=1492` (`0x05d4`). |
| `OpenConnectionRequest2` (`0x07`) | `34` bytes | Inverted IPv4 `SystemAddress` (7B), `mtu=1492`, `client_guid: u64 BE`. |
| `OpenConnectionReply2` (`0x08`) | `35` bytes | `mtu=1492`, `use_encryption=false`. |
| `ConnectionRequestAccepted` (`0x10`) / `NewIncomingConnection` (`0x13`) | `internals=10` | `10` internal IPv4 `SystemAddress` slots (7B each) before `request_time: i64 BE` and `reply_time: i64 BE`. |
| Bundled first post-handshake datagram | `DataDatagram` `flags=0x84`, `seq=1`, `len=217` | Stock client packs **3 ReliableOrdered frames** into a single UDP datagram: `NewIncomingConnection` (`0x13`), ZNet `0x2c`, and PZ `0x86 0x0001` (`Login`). |

### Exact `33`-Byte `UnconnectedPong` (`0x1c`) Layout

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0` | `1` | `u8` | `0x1c` (`ID_UNCONNECTED_PONG`) |
| `1..9` | `8` | `i64 BE` | `ping_time` (echoed verbatim from `0x01`) |
| `9..17` | `8` | `u64 BE` | `server_guid` |
| `17..33` | `16` | `[u8; 16]` | `OFFLINE_MAGIC` |

When MOTD is empty (standard Build `42.23.0` behavior), the datagram ends at byte `33`. Decoders accepting non-empty MOTD may also support a `u16 BE` length prefix followed by MOTD bytes when `len >= 35`.

---

## 2. Non-`0x86` ZNet Control Layer (`0x2c` / `0x2d`)

Connected RakNet application frames are **not** exclusively `0x86`-prefixed. Two RakVoice/ZNet voice control frames are exchanged immediately after `NewIncomingConnection` (the only non-`0x86` application payloads across all `9,422` events):

### `0x2c` (`44`) `C->S` — RakVoice Channel Open Request (`5` bytes)

Sent by the client bundled inside the same datagram as `NewIncomingConnection` and `Login` (`ReliableOrdered`, channel `0`).

| Offset | Width | Type | Observed Value | Meaning |
| --- | ---: | --- | --- | --- |
| `0` | `1` | `u8` | `0x2c` | `ID_RAKVOICE_OPEN_CHANNEL_REQUEST` |
| `1..5` | `4` | `u32 BE` | `0x00000000` | Client voice init flags / version (`0`) |

### `0x2d` (`45`) `S->C` — RakVoice Server Configuration Reply (`33` bytes)

Sent by the server shortly after receiving `0x2c` and before `SpawnRegion` (`0x0075`).

| Offset | Width | Type | Observed Value | Meaning |
| --- | ---: | --- | --- | --- |
| `0` | `1` | `u8` | `0x2d` | `ID_RAKVOICE_OPEN_CHANNEL_REPLY` |
| `1..5` | `4` | `u32 BE` | `1` (`0x00000001`) | `voice_enabled` (`1` = enabled) |
| `5..9` | `4` | `u32 BE` | `24000` (`0x00005dc0`) | `sample_rate_hz` |
| `9..13` | `4` | `u32 BE` | `20` (`0x00000014`) | `frame_period_ms` |
| `13..17` | `4` | `u32 BE` | `5` (`0x00000005`) | `complexity` |
| `17..21` | `4` | `u32 BE` | `8000` (`0x00001f40`) | `buffering_us` |
| `21..25` | `4` | `f32 BE` | `10.0` (`0x41200000`) | `min_distance` |
| `25..29` | `4` | `f32 BE` | `100.0` (`0x42c80000`) | `max_distance` |
| `29..33` | `4` | `u32 BE` | `1` (`0x00000001`) | `is_3d` (`1` = positional 3D voice) |

---

## 3. PZ `0x86` Envelope, Primitives & Build `42.23.0` World Version

### Application Envelope

| Offset | Width | Type | Description |
| --- | ---: | --- | --- |
| `0` | `1` | `u8` | `0x86` (`134`, `ID_USER_PACKET_ENUM`) |
| `1..3` | `2` | `u16 BE` | `PacketType` ordinal (observed `0x0001..=0x0130`, i.e., `1..=304`) |
| `3..` | `N` | bytes | Packet-specific Big-Endian body |

### Core Primitives (Verified on Live `42.23.0` Traffic)

- **Integer & Float Byte Order:** All `i16`/`u16`, `i32`/`u32`, `i64`/`u64`, `f32`, and `f64` fields are **Big-Endian** (`BE`).
- **Booleans & Enums:** `u8` (`0`/`1` for booleans; 0-based `u8` enum ordinals unless noted).
- **`StringUTF`:** `len: i16 BE` followed by `len` raw UTF-8 **bytes** (not codepoints — confirmed on Cyrillic character names and localized radio text, e.g., 5 Cyrillic letters = `0x000a` = `10` UTF-8 bytes).
  - Empty or null strings serialize as `len = 0` (`00 00`, 0 bytes following); `len <= 0` decodes to `""`.
  - Maximum valid positive `i16` length is `32,767`; observed strings in capture range from `0` bytes (`BadWordListFile=""`, `Mods=""`) up to `166` bytes (radio transcript lines).
- **WorldVersion:** **`253`** (`0x000000fd`), independently verified in three places:
  1. `ConnectionDetails` (`0x002b id=0`) SandboxOptions header (`"SAND"` + `i32(253)`),
  2. `SentChunk` (`0x0028`) decompressed zlib chunk header (`0x000000fd`),
  3. `IsoRegionServerPacket` (`0x00c1`) payload header (`0x000000fd`).

---

## 4. Phase 1 — Login & Server Bootstrap Packet Schemas

Observed handshake & login sequence in `-nosteam` (with `DoLuaChecksum=false`, so `Checksum` `0x0000` is omitted):

```text
C->S 0x2c (5B) + 0x0001 Login (84B)
S->C 0x2d (33B voice config)
S->C 0x0075 SpawnRegion x4 (Muldraugh, West Point, Rosewood, Riverside)
S->C 0x002b RequestData(type=3 PartData, id=0 ConnectionDetails, 131 chunks = 133,396B)
C->S 0x002b RequestData(type=3, id=0)  [5B ACK]
S->C 0x006a SyncClock (12B, repeating ~every 10s)
C->S 0x0004 LoadPlayerProfile (4B)  <->  S->C 0x0004 (5B)
C->S 0x0002 LoginQueueRequest (3B)  <->  S->C 0x0002 (4B: ConnectionImmediate)
C->S 0x002b RequestData(type=1 Request, id=1..=5) <-> S->C 0x002b (FullData / PartData)
```

### `0x0001` (`1`) `C->S` — `Login` (`84` bytes observed)

| Offset | Width | Type | Field | Observed Example |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 01` | Envelope + `Login` |
| `3..` | `2+U` | `StringUTF` | `username` | Length `4` (4B UTF-8) |
| `5+U..` | `2+P` | `StringUTF` | `password` | Length `60` (bcrypt hash) |
| `7+U+P..` | `2+V` | `StringUTF` | `client_version` | `"42.23.0"` (`00 07` + 7 ASCII bytes) |
| `end-4..end` | `4` | `i32 BE` | `auth_type` | `1` (standard password auth); `0` trailing bytes |

### `0x0075` (`117`) `S->C` — `SpawnRegion` (`4` packets, `16,714..16,778` bytes, `split=12`)

Sent once per configured spawn town (`idx=1..=4`: `Muldraugh, KY`, `West Point, KY`, `Rosewood, KY`, `Riverside, KY`).

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 75` |
| `3..7` | `4` | `i32 BE` | `region_index` (1-based: `1`, `2`, `3`, `4`) |
| `7..` | var | `KahluaTable` | Serialized Lua table (`entry_count: i32 BE` = `3`) |

`KahluaTable` wire encoding (verified across `0x0075` and `0x0007`):
- Header: `count: i32 BE`, followed by `count` `(key_type: u8, key_value, val_type: u8, val_value)` entries.
- Type tags: `0x00 = StringUTF`, `0x01 = f64 BE`, `0x02 = nested KahluaTable`, `0x03 = bool (u8)`.
- Top-level keys in every `0x0075` packet:
  1. `"name"` (`StringUTF`) — e.g. `"Muldraugh, KY"`
  2. `"file"` (`StringUTF`) — e.g. `"media/maps/Muldraugh, KY/spawnpoints.lua"`
  3. `"points"` (`KahluaTable`) — maps profession key (`StringUTF`, e.g. `"chef"`, 25 professions) -> 1-based array table (`f64 BE` key `1.0..N.0`) -> `{ "posX": f64, "posY": f64, "posZ": f64 }`.

### `0x002b` (`43`) `S->C` & `C->S` — `RequestData` (`155` `S->C`, `6` `C->S`)

Chunked bootstrap blob transfer (`REQUEST_DATA_CHUNK_SIZE = 1024`, window ACK threshold `204,800` bytes).

#### Common Header (`0..5`)

| Offset | Width | Type | Field | Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 2b` | Envelope + `RequestData` |
| `3` | `1` | `u8` | `type` | `0=None`, `1=Request`, `2=FullData`, `3=PartData` (also 5B `C->S` ACK!), `4=PartDataACK` |
| `4` | `1` | `u8` | `id` | `0=ConnectionDetails`, `1=ZombieOutfitDescriptors`, `2=PlayerZombieDescriptors`, `3=RadioData`, `4=WorldMap`, `5=PlayerVisited` |

#### Variants

- **`C->S` `Request` (`5` bytes):** `86 00 2b 01 <id>` (`id = 1..=5`).
- **`C->S` `PartData` ACK (`5` bytes):** `86 00 2b 03 00` — stock client acknowledges `ConnectionDetails` using `type = 0x03` with **zero trailing bytes** (not `0x04`). Servers MUST accept both `[0x03, id]` (5B) and `[0x04, id]` as ACK.
- **`S->C` `FullData` (`5 + N` bytes, used when `N < 1024`):** bytes `5..` are raw blob payload.
- **`S->C` `PartData` (`17 + chunk_len` bytes, max `1041` bytes):**

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `5..9` | `4` | `u32 BE` | `total_size` (full uncompressed blob length) |
| `9..13` | `4` | `u32 BE` | `offset` (byte offset in blob; steps by `0x400 = 1024`) |
| `13..17` | `4` | `u32 BE` | `chunk_len` (`1..=1024`) |
| `17..17+chunk_len` | `chunk_len` | bytes | Slice of inner blob |

#### Observed Build `42.23.0` Bootstrap Transfers

| `id` | Name | `C->S` Trigger | `S->C` Type | Chunks | Total Bytes | Inner Payload Notes |
| ---: | --- | --- | --- | ---: | ---: | --- |
| `0` | `ConnectionDetails` | Pushed by server; ACK `03 00` | `PartData (3)` | `131` | `133,396` | Role, spawn region, `138` ServerOptions, `"SAND"` v253 (`269` SandboxOptions), GameTime, WorldDictionary (`"ITEM"`, entities/recipes) |
| `1` | `ZombieOutfitDescriptors` | `01 01` | `PartData (3)` | `4` | `4,010` | Starts with ASCII magic `"PSTZ"` |
| `2` | `PlayerZombieDescriptors` | `01 02` | `FullData (2)` | `1` | `2` | `00 00` (`u16` count = 0) |
| `3` | `RadioData` | `01 03` | `PartData (3)` | `14` | `13,380` | `i32` count (`0x160 = 352`) + UUID `StringUTF` entries |
| `4` | `WorldMap` | `01 04` | `FullData (2)` | `1` | `5` | `00 00 00 00 00` |
| `5` | `PlayerVisited` | `01 05` | `PartData (3)` | `4` | `3,921` | `i32` uncompressed len (`0x003d4790`) + `i32` zlib len (`0x00000f49`) + zlib `78 9c` grid |

#### Inner `ConnectionDetails` (`id=0`, `133,396` bytes) Top-Level Layout

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..7` | `7` | header | `connection_flags: i32 BE (0)`, `max_players: u8 (8)`, `reserved: [u8; 2] (00 00)` |
| `7..59` | var | `Role` | `name: StringUTF ("user")`, `desc: StringUTF`, `rgba: [f32 BE; 4]`, `position: i32 BE (2000)`, `cap_count: u8`, `caps: [u8; cap_count]`, `read_only: u8` |
| `59..74` | var | `StringUTF` | Default spawn region (`"Muldraugh, KY"`) |
| `74..90` | `16` | `[i32 BE; 4]` | `reserved (0)`, `spawn_x (10745)`, `spawn_y (9412)`, `spawn_z (0)` |
| `90..4107` | var | `ServerOptions` | `count: i32 BE (138)` + `count × (key: StringUTF, value: StringUTF)` |
| `4107..11184` | var | `SandboxOptions` | Magic `"SAND"` (4B), `world_version: i32 BE (253)`, `sandbox_ver: i32 BE (6)`, `count: i32 BE (269)` + `count × (key: StringUTF, val: StringUTF)` |
| `11184..16702` | var | `GameTime` & state | Preset name (`"Apocalypse"`), `GameTime` scalars + Lua table (`dynamicRadio`, etc.) |
| `16702..133396` | var | `WorldDictionary` | Item (`"ITEM"`), object, entity, and recipe ID registries |

### `0x006a` (`106`) `S->C` — `SyncClock` (`12` bytes, `30` packets, ~10s interval)

| Offset | Width | Type | Field | Observed Sample |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 6a` | Envelope + `SyncClock` |
| `3` | `1` | `u8` | `fast_forward` | `0x00` (`false`) |
| `4..8` | `4` | `f32 BE` | `time_of_day` (hours `0.0..24.0`) | `0x4112eabb` (`9.182307h`), advancing `+0.044h` per ~10s |
| `8..12` | `4` | `i32 BE` | `nights_survived` | `0` |

### `0x0004` (`4`) `C->S` & `S->C` — `LoadPlayerProfile` (`4`B `C->S`, `5`B `S->C`)

- **`C->S` (`4` bytes):** `86 00 04 | slot: u8 (0x00)` — queries whether saved character exists for local player slot.
- **`S->C` (`5` bytes):** `86 00 04 | slot: u8 (0x00) | exists: u8 (0x00 = false, triggers character creation)`.

### `0x0002` (`2`) `C->S` & `S->C` — `LoginQueueRequest` (`3`B `C->S`, `4`B `S->C`)

- **`C->S` (`3` bytes):** `86 00 02` (empty body trigger).
- **`S->C` (`4` bytes):** `86 00 02 | queue_type: u8` (`0=None`, `1=ConnectionImmediate`, `2=PlaceInQueue` followed by telemetry block). Observed: `86 00 02 01`.

---

## 5. Phase 2 — Pre-Spawn, Chunks & Player Connect

### Service Bootstrap Triggers (`0x00c2`, `0x0126`, `0x00da`)

- **`0x00c2` (`194`) `IsoRegionClientRequestFullUpdate`:**
  - `C->S` (`3` bytes): `86 00 c2` (empty body trigger).
  - Server responds asynchronously with **`0x00c1` (`193`) `IsoRegionServerPacket`** (`122` packets, `111..6,443` bytes).

#### `0x00c1` (`193`) `S->C` — `IsoRegionServerPacket` (`111..6,443` bytes, `122` packets)

| Offset | Width | Type | Field | Observed Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 c1` | Envelope + `IsoRegionServerPacket` |
| `3..11` | `8` | `i64 BE` | `timestamp` | Monotonic server timestamp (ms/ns) |
| `11..15` | `4` | `i32 BE` | `outer_payload_len` | `total_packet_len - 15` (e.g. `164` for 1-chunk `175B` pkt, `6,432` for 42-chunk `6,443B` pkt) |
| `15..19` | `4` | `i32 BE` | `chunk_count` | Number of serialized region chunks (`1`, `6`, `7`, or `42` observed) |
| `19..` | var | records | `chunk_count` region records | Each record: `rec_len: i32 BE`, `world_version: i32 BE (253)`, `wx: i32 BE`, `wy: i32 BE`, `data_len: i32 BE`, `z_layer_count: i32 BE`, `grid_bytes_len: i32 BE`, followed by per-square region flag bytes (`0x10..0x13`) |

#### `0x0090` (`144`) `C->S` & `S->C` — `GlobalObjects` (`1` `C->S`, `126` `S->C`)

| Variant | Dir & Len | Offset | Type | Field |
| --- | --- | ---: | --- | --- |
| `subtype=0` (`ClientCommand`) | `C->S` (`67B`) | `0..3` / `3` / `4` / `5..` | `hdr` / `u8(0)` / `u8(2)` / var | `system: StringUTF ("farming")`, `command: StringUTF ("destroy")`, `has_args: u8 (1)`, `args: KahluaTable` (`x`, `y`, `z`) |
| `subtype=1` (`ServerCommand`) | `S->C` (`56B`) | `0..3` / `3` / `4..` | `hdr` / `u8(1)` / var | `system: StringUTF ("farming")`, `command: StringUTF ("hoursElapsed")`, `has_args: u8 (1)`, `args: KahluaTable` |
| `subtype=3` (`UpdateObject`) | `S->C` (`26..144B`, `125` pkts) | `0..3` / `3` / `4..` | `hdr` / `u8(3)` / var | `system: StringUTF ("feedingTrough")`, `x: i32 BE`, `y: i32 BE`, `z: u8`, `mod_data: KahluaTable` (`linkedX`, `linkedY`, `feedAmount`, `maxFeed`, `maxWater`, `water`) |
- **`0x0126` (`294`) `RadioServerData`:**
  - `C->S` (`3` bytes): `86 01 26` (empty body trigger).
  - `S->C` (`439` bytes):
    - `[3..7]` `category_count: i32 BE` (`5`: `Amateur`, `Television`, `Radio`, `Emergency`, `Military`)
    - Per category: `category_name: StringUTF`, `channel_count: i32 BE`, followed by `channel_count` entries of `(frequency_khz: i32 BE, channel_name: StringUTF)`
    - Final byte: `0x00` (`u8` trailing flag).
- **`0x00da` (`218`) `FishingData`:**
  - `C->S` (`3` bytes): `86 00 da` (empty body trigger).
  - `S->C` (`19` bytes): `4 × i32 BE` (`[3..7]`, `[7..11]`, `[11..15]`, `[15..19]`, observed `63196, 55481, 0, 0`).

### Terrain & Object-State Streaming (`0x0029`, `0x0028`, `0x00d8`, `0x00d7`)

#### `0x0029` (`41`) `C->S` — `RequestZipList` (`187..807` bytes, `48` packets)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 29` |
| `3..7` | `4` | `i32 BE` | `count` (observed `9..40` chunks per batch; `7 + count * 20` bytes total) |
| `7..` | `20 * count` | entries | Repeated `{ req_id: i32 BE, wx: i32 BE, wy: i32 BE, client_crc: i64 BE }` |

`client_crc` is `0` when the chunk is not cached locally on the client, or the unsigned IEEE 802.3 CRC-32 (`java.util.zip.CRC32`) zero-extended to `i64 BE` matching bytes `9..17` of the chunk's `IsoChunk` payload (`CRC32(raw_iso_chunk[17..])`). Verified across **830/830** streamed chunks in the reference capture.

#### `0x0028` (`40`) `S->C` — `SentChunk` (`36..1027` bytes, `1,177` packets)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 28` |
| `3..7` | `4` | `i32 BE` | `req_id` (matches `0x0029` entry) |
| `7..11` | `4` | `i32 BE` | `total_parts` (`>= 1`) |
| `11..15` | `4` | `i32 BE` | `part_index` (`0..total_parts`) |
| `15..19` | `4` | `i32 BE` | `total_bytes` (full compressed RFC 1950 zlib payload size) |
| `19..23` | `4` | `i32 BE` | `part_offset` (byte offset, steps by `1000`) |
| `23..27` | `4` | `i32 BE` | `part_len` (`1..=1000`) |
| `27..27+part_len` | `part_len` | bytes | RFC 1950 zlib stream slice (`78 9c ...` from vanilla `Deflater`, or `78 01 ...` stored blocks accepted identically by `Inflater`); decompresses bit-for-bit to a `WorldVersion 253` `IsoChunk` record (`599/830` unchanged chunks match `Saves/.../map/<x>/<y>.bin` byte-for-byte) |

#### Verified `WorldVersion 253` `IsoChunk` Binary Layout (`raw_iso_chunk` / `map/<x>/<y>.bin`)

Verified across **830/830** decompressed `0x0028` wire chunks (`crc_and_len_ok = 830/830`, `world_version = 253`) and **1,344** saved `.bin` files:

1. **Outer 17-Byte Frame (`0..17`):**
   - `[0]` `flags: u8` (`0x00`)
   - `[1..5]` `world_version: i32 BE` = **`253`** (`0x000000FD`)
   - `[5..9]` `total_len: i32 BE` (full byte length of `raw_iso_chunk`, including bytes `0..17`)
   - `[9..17]` `checksum: i64 BE` = `CRC32_IEEE(raw_iso_chunk[17..]) as u32 as i64`
2. **19-Byte `IsoChunk` Header (`17..36` for standard `extra_count = 0` chunks):**
   - `[17]` `chunk_flags: u8` (`0x00`)
   - `[18]` `neighbor_blend_mask: u8` (4-bit N/S/W/E neighbor loaded bitmask; `0x0F` for interior chunks)
   - `[19]` `blending_entry_count: u8` (`0x00` normally; when non-zero, followed by `count × 4B` `(i16, i16)` entries before the remaining header fields)
   - `[20..24]` `[u8; 4]` (`01 1f 00 00` observed across `1,342/1,344` chunks)
   - `[24..28]` `max_level: i32 BE` (`>= 0`, e.g. `0..3`)
   - `[28..32]` `min_level: i32 BE` (`<= 0`, e.g. `0` or `-1` (`0xFFFFFFFF`) for procedural basements)
   - `[32..36]` `floor_blood_splats_count: i32 BE` (`0` for clean chunks)
3. **64 Square Columns (`x = 0..8` outer, `y = 0..8` inner — X-major, Y-minor):**
   - `z_mask: u64 BE` — bit `(z + 32)` set for each populated level `z ∈ -32..=31` (e.g. `z=0` -> `0x0000_0001_0000_0000`, `z=-1,0,1` -> `0x0000_0003_8000_0000`).
   - For each set bit in `z_mask` (ascending `z`):
     - `erosion_flag: u8` (`0x00` = uninitialized / 0 extra bytes; `0x03` = 3 bytes erosion data; `0x05` = extended erosion record).
     - `square_bitheader: u8`:
       - `(bh & 0x0F) == 0x01` (`0x11`/`0x31`): `1` object (implicit count)
       - `(bh & 0x0F) == 0x03` (`0x13`/`0x33`): `2` objects (implicit count)
       - `(bh & 0x0F) == 0x05` (`0x15`/`0x35`): `3` objects (implicit count)
       - `(bh & 0x0F) == 0x09` (`0x19`/`0x39`): `object_count: u16 BE` (`>= 4`) follows immediately
     - Repeated `object_count` serialized objects:
       - `object_flags: u8` (`0x00` regular `IsoObject`, `0x02` `specialObjects` such as `IsoDoor`)
       - `serialize: u8` (`0x01`)
       - `class_id: u8` (`0x00` = `IsoObject`, `0x11` = `IsoDoor`, `0x1c` = `IsoTree`)
       - `sprite_id: i32 BE` (numeric `IsoSprite.ID` = `(tileset_base << 10) | tile_idx`)
       - `object_bitheader: u8` (`0x00` = static object with zero optional fields; `0x01`/`0x03` = `attachedAnimSprite`; `0x20` = `ItemContainer`; `0x40` = `GameEntity` component)
     - `square_trailer: u8` (`0x00` when no `staticMovingObjects`/overlays/modData).
4. **28-Byte `IsoChunk` Trailer (standard `extra_count = 0`):**
   - `erosion_init: u8 (0x01)`, `eTickStamp: i32 BE (0)`, `eHaveSpawned: i32 BE (0)`, `moisture: f32 BE`, `minerals: f32 BE`, `epoch: u8`, `soil: i32 BE (0)`, `sentinel: i32 BE (-1)`, `extra_count: u16 BE (0)`.

**`WorldVersion 251 -> 253` Structural Deltas:**
- `world_version` field bumped from `251` (`0x000000FB`, Build `42.22`) to `253` (`0x000000FD`, Build `42.23.0`).
- Outer 17-byte header (`flags: u8`, `world_version: i32 BE`, `total_len: i32 BE`, `crc32: i64 BE`) and RFC 1950 zlib wire wrapping are unchanged.
- `IsoObject` `BitHeader` bit `0x40` carries Build 42 `GameEntity`/`EntityScript` component blocks (e.g. `"ES_GravelFloor"`, `"ES_Wood_Crate_Lvl2"`) on craftable/interactive objects; plain static map tiles (`BitHeader = 0x00`) retain the compact 8-byte `IsoObject` record.
- `IsoChunk` uses 64-bit per-column Z-masks (`bit = z + 32`) supporting negative basement levels (`min_level = -1`, `0x8000_0000` in low `u32`).

#### Build `42.23.0` `.lotheader` (`LOTH`) & `.lotpack` (`LOTP`) Map Cell Layout

- **`<cx>_<cy>.lotheader` (`LOTH`, Little-Endian):** `magic ("LOTH")`, `version: i32 (1)`, `tile_count: i32`, `tile_count` `\n`-terminated UTF-8 tile names, `width: i32 (8)`, `height: i32 (8)`, `min_level: i32`, `max_level: i32`, `room_count: i32`, per-room `(name_line, layer: i32, rect_count + rects[x,y,w,h], meta_count + metas[type,x,y])`, `building_count: i32`, per-building `(room_id_count + room_ids[i32])`, and trailing `1,024`-byte (`32×32`) per-chunk zombie intensity grid.
- **`world_<cx>_<cy>.lotpack` (`LOTP`, Little-Endian):** `magic ("LOTP")`, `version: i32 (1)`, `chunk_count: i32 (1024)`, `1,024 × u64 LE` monotonically non-decreasing byte offsets (indexed X-major `local_cx * 32 + local_cy`), followed by RLE `i32 LE` square streams per chunk (`-1, skip` skips `skip` empty squares; `count > 1` reads `room_id: i32 LE` + `count - 1` tile table indices into `.lotheader`).

#### `0x00d8` (`216`) `C->S` — `ChunkObjectStateRequest` (`11..683` bytes, `97` packets)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 d8` |
| `3..7` | `4` | `i32 BE` | `i16_count` (`= 2 * chunk_count`; initial request `338` = `169` = `13×13` chunks) |
| `7..` | `2 * i16_count` | pairs | Repeated `(wx: i16 BE, wy: i16 BE)` |

Server replies per requested chunk with **`0x00d7` (`215`) `ChunkObjectStateResponse`** (`20..337` bytes, `173` packets): `[3..5]` `wx: i16 BE`, `[5..7]` `wy: i16 BE`, followed by per-square `(square_idx: u16 BE, object_index: u16 BE, state_payload...)` entries terminated by `0xFFFF` (`-1i16`).

### `0x0005` (`5`) — `CreatePlayer` (Character Creation & Spawn Record)

#### `C->S` Request (`816` bytes)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 05` |
| `3` | `1` | `u8` | `slot` (`0..=3`) |
| `4..19` | var | `StringUTF` | `spawn_region` (`"Muldraugh, KY"`) |
| `19..23` | `4` | `i32 BE` | `descriptor_id` (`1`) |
| `23..105` | var | `SurvivorDesc` | `forename`, `surname`, `torso` (`"Kate"`), `gender: i32 BE` (`0`/`1`), `profession` (`"base:unemployed"` — namespaced ID!), `extras_flag: i32 BE`, `xp_boost_count: i32 BE` + `(perk, boost)` pairs, `voice_prefix: StringUTF` (`"VoiceFemale"`), `voice_pitch: f32 BE`, `voice_type: i32 BE` |
| `105..721` | var | `WornItems` | `worn_count: i16 BE` (`7`) + per item: `body_location: StringUTF` (namespaced e.g. `"base:belt"`), `item_type: StringUTF`, `texture: StringUTF`, `color: [f32 BE; 4]`, `tex_idx: [i32 BE; 2]`, `tint: [f32 BE; 4]` (40B fixed suffix per item) |
| `721..814` | `93` | `HumanVisual` | Color/hair/skin presence bitmask (`0x2c`), RGB triplets, hair/beard/skin strings (`"PonyTailBraids"`), body hair/skin/rot bytes, blood/dirt/hole `u8`-counted arrays, body visuals list, natural hair/beard colors |
| `814..816` | `2` | `i16 BE` | `trait_count` (`0`) + `trait_count × StringUTF` |

#### `S->C` Response (`3,824` bytes, `split=3`)

| Offset | Width | Type | Section |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 05` |
| `3` | `1` | `u8` | `slot` (`0`) |
| `4..6` | `2` | `[u8; 2]` | Serialization flags (`01 01`) |
| `6..14` | `8` | `[f32 BE; 2]` | `offset_x` (`0.0`), `offset_y` (`0.0`) |
| `14..26` | `12` | `[f32 BE; 3]` | Spawn world coordinates `x` (`10695.5`), `y` (`9383.5`), `z` (`0.0`) |
| `26..30` | `4` | `i32 BE` | `direction` (`5` = SW) |
| `30` | `1` | `u8` | `has_mod_data` (`0`) |
| `31` | `1` | `u8` | `has_descriptor` (`1`) |
| `32..144` | `112` | `SurvivorDesc` | Server-assigned descriptor + starting perk boosts (`Fitness=3`, `Strength=3`) |
| `144..238` | `94` | `HumanVisual` | Character visual record |
| `238..~820` | var | `ItemContainer` | Root inventory container (`type="none"`, `is_explored=1`), containing `7` serialized starting `InventoryItem` entries (`Base.Belt2`, `Base.Hat_GolfHat`, ...) |
| `~820..3451` | var | Character state | Sleep state, character stats (`f32` array), 17 body-part damage records, thermoregulator, health, traits, recipes/books |
| `3451..3630` | var | Perk XP | `Perk` XP floats and perk level ints (`Fitness`, `Strength`) |
| `3630..3824` | var | Player block | Worn-item body-location index map (`base:belt`, `base:hat`, ...), equipped hand indices, nutrition, display/chat/voice/craft settings |

### Loading Gate, Clock Sync, Player Connect & Scoreboard

- **`0x0003` (`3`) `LoginQueueDone` (`11` bytes both directions):**
  - `C->S`: `86 00 03 | loading_time_ms: i64 BE` (observed `10078` ms).
  - `S->C`: `86 00 03 | 0i64` (releases client loading screen gate).
- **`0x0064` (`100`) `TimeSync` (`19` bytes both directions):**
  - `C->S`: `86 00 64 | client_time_ns: i64 BE | server_time_ns: i64 BE (0)`.
  - `S->C`: `86 00 64 | client_time_ns: i64 BE (echo) | server_time_ns: i64 BE`.
- **`0x0006` (`6`) `PlayerConnect` (`C->S`, `5` bytes — CHANGED vs Build `42.22`!):**

| Offset | Width | Type | Field | Observed |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 06` | Envelope + `PlayerConnect` |
| `3` | `1` | `u8` | `slot` | `0x00` |
| `4` | `1` | `u8` | `chunk_grid_width` | `0x0d` (`13` -> `13×13 = 169` chunks) |

  *(In Build `42.22`, `0x0006` was `6` bytes with a trailing `extra_info_flags: u8` and `chunk_grid_width=19`. Build `42.23.0` removed that trailing byte.)*

- **`0x0007` (`7`) `ConnectedPlayer` (`S->C`, `417` bytes):**
  - `[3..5]` `i16 BE` (`-1` = local player sentinel), `[5]` `slot: u8 (0)`, `[6..8]` `online_id: i16 BE (0)`
  - `[8..52]` `GameTime` block (`multiplier: f32`, `nights_survived: i32`, `target_zombies: i32`, `prev_time: f32`, `cur_time: f32`, `day: i32`, `month: i32`, `year: i32`, `legacy: f32, f32, i32`)
  - `[52]` `has_lua_table: u8 (1)` + serialized `KahluaTable` (`dynamicRadio`, etc.)
  - Followed by `bare_hands_id`, spawn `(x, y, z: f32 BE)`, account `StringUTF`, safety bytes/timers, `Role` struct, extra flags, tag + RGB, hours survived (`f64`), kills (`i32`), display name + RGB, flags, attachment count, sneak/strength/fitness levels.
- **`0x0130` (`304`) `S->C` — Player Role Sync (`57` bytes — NEW in Build `42.23.0`!):**
  Sent immediately after `0x0007` (`ConnectedPlayer`). Ordinal `304` exceeds Build `42.22`'s maximum ordinal `302` (`0x012e`).

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 01 30` |
| `3..5` | `2` | `i16 BE` | `player_online_id` (`0`) |
| `5..57` | `52` | `Role` | `name: StringUTF`, `description: StringUTF`, `rgba: [f32 BE; 4]`, `position: i32 BE`, `cap_count: u8`, `caps: [u8; cap_count]`, `read_only: u8` |

- **`0x00bb` (`187`) `ScoreboardUpdate`:**
  - `C->S` (`3` bytes): `86 00 bb` (trigger).
  - `S->C` (`21` bytes for 1 player): `[3..7]` `player_count: i32 BE (1)`, followed per player by `username: StringUTF`, `display_name: StringUTF`, `ping_ms: i16 BE (0)`.
- **Chat & World Init Sequence Immediately Following `0x0006`:**
  - `0x0027` (`39` `ServerMap`), `0x010d` (`269` `InitPlayerChat`, 64B), `0x010e` (`270` `PlayerJoinChat` ×5, 56..60B), `0x0113` (`275` `AddChatTab` ×5, 5B), `0x0115` (`277` `PlayerConnectedToChat`, 3B), `0x00bc` (`188` `Weather`, 51B), `0x0007` (`7` `ConnectedPlayer`, 417B), `0x0130` (`304` Role Sync, 57B), `0x00bf` (`191` `ClimateManagerPacket`, 152B), `0x00c0` (`192` `SyncPuddles`, 15B), `0x006e` (`110` `MetaData`, 19B), `0x00bb` (`187` `ScoreboardUpdate`, 21B).

#### `0x0027` (`39`) `S->C` — `ServerMap` (`26` bytes, `15` packets)

| Offset | Width | Type | Field | Observed Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 27` | Envelope + `ServerMap` |
| `3` | `1` | `u8` | `player_slot` | `0x00` |
| `4..8` | `4` | `i32 BE` | `center_x` | World tile X of player chunk-grid center (e.g. `10695`) |
| `8..12` | `4` | `i32 BE` | `center_y` | World tile Y of player chunk-grid center (e.g. `9383`) |
| `12` | `1` | `u8` | `chunk_grid_width` | `13` (`0x0d`, matching `0x0006`) |
| `13..26` | `13` | `[u8; 13]` | `grid_row_status` | Per-row/cell readiness bytes updating from `0x00` to `0x01` as chunks load |

#### `0x006e` (`110`) `S->C` — `MetaData` (`19` bytes, `1` packet)

| Offset | Width | Type | Field | Observed Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 6e` | Envelope + `MetaData` |
| `3..19` | `16` | `[i32 BE; 4]` | `collection_counts` | `0, 0, 0, 0` (four `i32` section counts on fresh world) |

#### `0x00bf` (`191`) `S->C` — `ClimateManagerPacket` (`152` bytes, `8` packets, subtype `0`)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 bf` |
| `3` | `1` | `u8` | `subtype` (`0x00` = climate variable snapshot) |
| `4..56` | `52` | `[f32 BE; 13]` | Desaturation, global light intensity, night strength, precipitation intensity, temperature, fog intensity, wind intensity, wind angle intensity, cloud intensity, ambient, view distance, daylight strength, humidity |
| `56..120` | `64` | `[f32 BE; 16]` | Global light color (interior RGBA + exterior RGBA) and fog color (interior RGBA + exterior RGBA) |
| `120` | `1` | `u8` | `precipitation_is_snow` (`0`/`1`) |
| `121..145` | `24` | `[f32 BE; 6]` | Air mass, daily air mass, air mass temperature, current snow fraction, snow strength, wind power |
| `145..151` | `6` | `u8, f32 BE, u8` | `daily_fog`, `daily_fog_strength`, `winter_sprites_enabled` |
| `151` | `1` | `u8` | `weather_period_active` (`0x00` ends the `152`-byte packet) |

---

## 6. Phase 3 — Milestone 1 Gameplay Packet Layouts

### 6.1 Player Movement — `0x000d` (`13`) `PlayerUpdateReliable` (`C->S`, `787` packets, `42` or `47` bytes)

Verified against **all `787/787`** captured packets with zero parse mismatches. (`0x000e` `PlayerUpdateUnreliable` did **not** appear in this session; single-player/local movement used `0x000d` exclusively.)

| Offset | Width | Type | Field | Observed Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 0d` | Envelope + `PlayerUpdateReliable` |
| `3..5` | `2` | `i16 BE` | `player_slot` | `0` |
| `5` | `1` | `u8` | `prediction_type` | `0` (`654` pkts = static/direct), `1` (`133` pkts = moving); `2` adds `8B` `(path_x: f32, path_y: f32)` after `distance` |
| `6..10` | `4` | `f32 BE` | `x` | World X coordinate (e.g. `10695.5`) |
| `10..14` | `4` | `f32 BE` | `y` | World Y coordinate (e.g. `9383.5`) |
| `14..18` | `4` | `f32 BE` | `z` | Floor level (e.g. `0.0`) |
| `18..22` | `4` | `f32 BE` | `direction` | Facing angle in radians (`-π..π`, e.g. `0.7854`) |
| `22..26` | `4` | `f32 BE` | `move_direction` | Movement heading radians |
| `26..30` | `4` | `f32 BE` | `speed` | Movement speed scalar |
| `30` | `1` | `u8` | `distance` | Path/prediction distance (`0` for type 0, `20` (`0x14`) for type 1) |
| `31..33`* | `2` | `u16 BE` | `state_flags` | Bitmask (`0x4000`, `0x4008`, `0x4100`, `0x5100`, `0xc000`, ...) |
| `33`* | `1` | `u8` | `var_count` | `1` (`309` pkts -> `42B` total) or `2` (`478` pkts -> `47B` total) |
| `34..`* | `5 * var_count` | entries | Repeated `{ var_id: u8 (0..=2), value: f32 BE }` | Animation/movement variables |
| `end-3` | `1` | `u8` | `disconnect_flag` | `0` |
| `end-2..end` | `2` | `i16 BE` | `hit_vehicle_id` | `-1` (`0xffff`) when not in/hitting vehicle |

*\*Shift offsets by `+8` bytes when `prediction_type == 2`.*

---

### 6.2 Door & Window Toggle — `0x007a` (`122`) + `0x00c5` (`197`)

**Verified Door Toggle Flow (observed 18 times in capture):**

1. **`C->S` `0x007a` (`122` `NetTimedAction`, `66` bytes):** Requests `ISOpenCloseDoor` targeting a specific `(x, y, z, object_index)`.
2. **`S->C` `0x007a` (`15` bytes):** `state=2 (Accept)`, `duration_ms=0` (instant door toggle).
3. **`S->C` `0x00c5` (`197` `SyncIsoObject`, `31` bytes for single door, `80` bytes for 4-tile garage door):** Authoritative door open/closed & lock state broadcast.
4. **`S->C` `0x007a` (`7` bytes):** `state=3 (Done)`.

#### `0x007a` (`122`) — `NetTimedAction` (`45` `C->S`, `70` `S->C`)

| Offset | Width | Type | Field | Notes |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 7a` | Envelope + `NetTimedAction` |
| `3` | `1` | `u8` | `transaction_id` | Monotonic per-client transaction counter (`1, 2, 3, ...`) |
| `4` | `1` | `u8` | `state` | `0=Reject`, `1=Request (C->S)`, `2=Accept (S->C)`, `3=Done (S->C)` |
| `5..7` | `2` | `i16 BE` | `player_ref` | Client local slot (`0`) inbound; server online ID (`0`) outbound |
| `7..15` (`S->C` `Accept`) | `8` | `i64 BE` | `duration_ms` | `0` for `ISOpenCloseDoor`, `20` for `ISOpenCloseWindow`/`ISToggleLightAction`/`ISToggleStoveAction`, `1000` for `ISWearClothing`/`ISEquipWeaponAction`, `4640` for `ISEatFoodAction`, `-1` for `ISWaitWhileGettingUp` |
| `7..` (`C->S` `Request`) | var | payload | `action_name: StringUTF`, `extra_str: StringUTF` (empty `00 00`), `arg_count: i32 BE`, followed by typed `(type_tag: u8, key: StringUTF, val_tag: u8, value)` entries |

Observed `ISOpenCloseDoor` (`66B`) argument table entries:
- `character`: `val_tag=0x08`, `slot: i16 BE (0)`, `u8 (0)`
- `item` (`IsoObject` reference): `val_tag=0x07`, `exists: u8 (1)`, `object_index: i16 BE`, `x: i32 BE`, `y: i32 BE`, `z: u8`.

#### `0x00c5` (`197`) — `SyncIsoObject` (`293` `S->C`, `10` `C->S`)

| Offset | Width | Type | Field | Door (`0x0011`) Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 c5` | Envelope + `SyncIsoObject` |
| `3..7` | `4` | `i32 BE` | `x` | Tile X |
| `7..11` | `4` | `i32 BE` | `y` | Tile Y |
| `11..15` | `4` | `i32 BE` | `z` | Tile Z (`0`) |
| `15` | `1` | `i8` | `object_index` | Index of object on `IsoGridSquare` (e.g. `1..4`) |
| `16` | `1` | `u8` | `has_custom_data` | `0x01` |
| `17..19` | `2` | `u16 BE` | `sync_type_flags` | `0x0011` = `IsoDoor`, `0x001a` = `IsoWindow` (`28B`), `0x0110` = `IsoStove` (`27B`) |
| `19` | `1` | `u8` | **`is_open`** | **`0x00` = closed, `0x01` = open** (verified toggling `0 -> 1 -> 0` on same door `(10659, 9417, 0)`) |
| `20` | `1` | `u8` | `locked` | `0x00` = unlocked, `0x01` = locked |
| `21` | `1` | `u8` | `locked_by_key` | `0x00` / `0x01` |
| `22` | `1` | `u8` | `locked_by_padlock` / key flag | `0x00` / `0x01` |
| `23` | `1` | `u8` | `is_destroyed` / extra flag | `0x00` |
| `24..28` | `4` | `i32 BE` | `health` | `500` (`0x000001f4`) |
| `28..30` | `2` | `[u8; 2]` | `curtain / extra flags` | `00 00` |
| `30` | `1` | `u8` | `has_garage_group` | `0x00` ends single-door packet (`31B` total); `0x01` appends `tile_count: u8 (4)` + `tile_count × 12B` `(exists: u8, obj_idx: i16 BE, x: i32 BE, y: i32 BE, z: u8)` (`80B` total for 4-tile garage door; also sent `C->S` when syncing linked garage door tiles) |

#### Disambiguation of Other World-Object Candidate IDs Checked in Capture

| ID (hex/dec) | Name | Dir & Len | Verified Role in Build `42.23.0` |
| --- | --- | --- | --- |
| `0x0038` (`56`) | `Thump` | `C->S` & `S->C` (`9B`/`18B`) | Zombie thumping door/window (`zombie_id: i16 BE`, `type: u8`, `has_target: u8`, optional `obj_idx: i16 BE, x: i32, y: i32, z: u8`). **Not** player door toggle. |
| `0x0059` (`89`) | `SmashWindow` | `C->S` & `S->C` (`16B`) | Window smash action (`exists: u8 (1)`, `obj_idx: i16 BE`, `x: i32`, `y: i32`, `z: u8`, `action: u8`). |
| `0x0089` (`137`) | `AddBrokenGlass` | `C->S` & `S->C` (`12B`) | Spawns broken glass on square (`x: i32 BE`, `y: i32 BE`, `z: u8`). Paired with `0x0059`. |
| `0x00b4` (`180`) | `WorldSoundPacket` | `C->S` & `S->C` (`39B`) | Acoustic sound emission (`x, y, z, radius, volume: [i32 BE; 5]`, `stress: u8`, `stress_mod: f32`, `f2: f32`, `7B` source/flags). **Not** door state. |

---

### 6.3 Item & Container Transfer — `0x0078` (`120`), `0x007e` (`126`), `0x007d` (`125`)

**Verified Item Transfer Flow (observed 14 times in capture: both container -> inventory and inventory -> container):**

1. **`C->S` `0x0078` (`120` `ItemTransaction`, `33` bytes):** Requests moving `item_id` from `source: ContainerID` to `destination: ContainerID`.
2. **`S->C` `0x0078` (`41` bytes):** `state=2 (Accept)` echoing full descriptor + `duration_ms: i64 BE` (observed `200` ms or `1000` ms).
3. **Upon transfer completion (server authoritative):**
   - **`S->C` `0x007e` (`126` `RemoveInventoryItemFromContainer`, `12` or `23` bytes):** Removes `item_id` from source container.
   - **`S->C` `0x007d` (`125` `AddInventoryItemToContainer`, `32..2607` bytes):** Adds serialized `InventoryItem` to destination container.
   - **`S->C` `0x0078` (`41` bytes):** `state=3 (Done)`.

#### Shared `ContainerID` Wire Encoding (Observed Types)

| `type_byte` | Name | Total Width | Layout After `type_byte` |
| --- | --- | ---: | --- |
| `0x00` | `Undefined` / Special | `1` byte | *(no extra bytes; observed in `0x007d` world-sync)* |
| `0x01` | `Floor` / `IsoObject` (1-idx) | `12` bytes | `x: i32 BE`, `y: i32 BE`, `z: u8`, `object_index: i16 BE` |
| `0x04` | `ObjectContainer` | `14` bytes | `x: i32 BE`, `y: i32 BE`, `z: u8`, `object_index: i16 BE`, `container_index: i16 BE` |
| `0x07` | `PlayerInventory` | `3` bytes | `player_online_id: i16 BE` |

#### `0x0078` (`120`) — `ItemTransaction` (`14` `C->S`, `28` `S->C`)

| Offset | Width | Type | Field | Notes |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 78` | Envelope + `ItemTransaction` |
| `3` | `1` | `u8` | `transaction_id` | Monotonic counter (`1..14`) |
| `4` | `1` | `u8` | `state` | `0=Reject`, `1=Request (C->S)`, `2=Accept (S->C)`, `3=Done (S->C)` |
| `5..7` | `2` | `i16 BE` | `player_id` | Local slot / online ID (`0`) |
| `7..10` | `3` | `[u8; 3]` | `extra_flags` | `00 00 00` |
| `10` | `1` | `u8` | `has_item_id` | `0x01` |
| `11..15` | `4` | `i32 BE` | `item_id` | Unique item ID (matches `0x007e` and `0x007d`, e.g. `0x695bf810`) |
| `15..` | var | `ContainerID` | `source` | `14B` (`0x04`) when taking from container; `3B` (`0x07`) when putting from inventory |
| `next..` | var | `ContainerID` | `destination` | `3B` (`0x07`) when taking; `14B` (`0x04`) when putting |
| `32` (`C->S`) | `1` | `u8` | `direction / extra` | `0x00` (`33B` total for `ObjectContainer <-> PlayerInventory`) |
| `32..41` (`S->C`) | `9` | `u8 + i64 BE` | `result_flag (0x04)` + `duration_ms: i64 BE` | `41B` total (`duration_ms` observed: `200`, `1000`) |

#### `0x007e` (`126`) `S->C` — `RemoveInventoryItemFromContainer` (`12` or `23` bytes, `15` packets)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 7e` |
| `3..` | `3` or `14` | `ContainerID` | Target container (`0x07` = `3B` -> `12B` total; `0x04` = `14B` -> `23B` total) |
| `end-6..end-4` | `2` | `u16 BE` | `item_count` (`1`) |
| `end-4..end` | `4 * count` | `[i32 BE]` | Removed `item_id`s |

#### `0x007d` (`125`) `S->C` — `AddInventoryItemToContainer` (`32..2607` bytes, `377` packets)

| Offset | Width | Type | Field |
| --- | ---: | --- | --- |
| `0..3` | `3` | hdr | `86 00 7d` |
| `3..` | var | `ContainerID` | Target container (`0x00`, `0x01`, `0x04`, or `0x07`) |
| `next..+2` | `2` | `u16 BE` | `item_entry_count` (`1` for single transfer) |
| `next..+4` | `4` | `i32 BE` | `stack_count` (`1`) |
| `next..+4` | `4` | `i32 BE` | `serialized_item_len` |
| `next..` | `len` | bytes | Serialized `InventoryItem` blob (registry short ID, `0xff` marker, `item_id: i32 BE`, item class fields) |

#### `0x0086` (`134`) `C->S` — `RequestItemsForContainer` (`17` or `19` bytes, `5` packets)

| Offset | Width | Type | Field | Observed Values |
| --- | ---: | --- | --- | --- |
| `0..3` | `3` | hdr | `86 00 86` | Envelope + `RequestItemsForContainer` |
| `3..5` | `2` | `i16 BE` | `player_online_id` | `0` |
| `5..` | `12` or `14` | `ContainerID` | `target_container` | `0x04` (`ObjectContainer`, `14B` -> `19B` total, e.g. `04 000029c8 000024d2 00 0002 0001`) or `0x01` (`Floor/IsoObject`, `12B` -> `17B` total) |

Server responds with one or more `0x007d` (`AddInventoryItemToContainer`) packets populating the requested container.

#### Related Inventory, Equip & Visual Sync Packets Verified in Capture

| ID (hex/dec) | Name | Dir & Len | Observed Layout / Purpose |
| --- | --- | --- | --- |
| `0x0079` (`121`) | `GeneralAction` | `C->S` (`7B`) | `transaction_id: u8`, `state: u8 (0)`, `player_slot: i16 BE (0)` (cancel/finish general action). |
| `0x0013` (`19`) | `Equip` | `C->S` (`13B`), `S->C` (`56B`) | `C->S`: `player_id: i16 BE`, `primary_item_id: i32 BE` (`-1` if none), `secondary_item_id: i32 BE` (`-1` if none). `S->C`: `player_id: i16 BE`, `has_item: u8`, serialized equipped item. |
| `0x0011` (`17`) | `SyncClothing` | `C->S` & `S->C` (`505B`) | `player_id: i16 BE`, `worn_count: u8 (8)`, repeated `(item_id: i32 BE, full_type: StringUTF, location: StringUTF, tex_idx: [i32 BE; 2], tint_rgba: [f32 BE; 4])`. Triggered after `ISWearClothing` (`0x007a`). |
| `0x0012` (`18`) | `SyncVisuals` | `C->S` & `S->C` (`1847..1855B`, `split=2`) | `player_id: i16 BE`, full `ItemVisuals` blood/dirt/hole/visual array sync. Paired with `0x0011`. |

---

## 7. Verified Wire Deltas: Build `42.22` vs Build `42.23.0`

| Area | Build `42.22` (`archive/b42.22-proto`) | Verified Build `42.23.0` Live Capture | Impact |
| --- | --- | --- | --- |
| `UnconnectedPong` (`0x1c`) | Assumed `>= 35` bytes (`u16` MOTD length always present) | **Exact `33` bytes** when MOTD is empty (no `0x0000` length prefix) | Caused `3` decode errors in `barricade-raknet`; servers must emit `33B` for empty MOTD so stock `42.23.0` clients recognize the server. |
| WorldVersion | `251` (`0x000000fb`) | **`253` (`0x000000fd`)** | Confirmed in `ConnectionDetails` (`"SAND"`), decompressed `SentChunk` (`0x0028`), and `IsoRegionServerPacket` (`0x00c1`). |
| `PlayerConnect` (`0x0006`) | `6` bytes (`slot: u8, range: u8=19, extra_flags: u8=0`) | **`5` bytes (`slot: u8, range: u8=13`)** | Trailing `extra_info_flags` byte removed; default local grid narrowed from `19×19` to `13×13` (`169` chunks in `0x00d8`). |
| Max `PacketType` ordinal | `302` (`0x012e`, 303 enum entries) | **At least `304` (`0x0130`)** | New `S->C` `0x0130` (`57B`, `online_id: i16 + Role`) sent immediately after `ConnectedPlayer` (`0x0007`). |
| `Login` (`0x0001`) version | `"42.22.2"` | `"42.23.0"` | Same 4-field layout (`user`, `pass`, `version`, `auth_type: i32 BE`). |
| `CreatePlayer` (`0x0005`) IDs | Unprefixed profession/location names in legacy notes | Namespaced registry IDs (`"base:unemployed"`, `"base:belt"`, `"base:hat"`, ...) | Binary field layout of `0x0005` `C->S` unchanged (`816B`); `S->C` uses WorldVersion `253` (`3,824B`). |
| Movement (`0x000d`) | Docs noted `12`/`13` constant mismatch vs stock `13`/`14` | Confirmed **`0x000d` (`13`)** (`787/787` pkts); `0x000e` (`14`) not emitted in capture | Exact `42B`/`47B` layout verified across all `787` packets. |
| `RequestData` (`0x002b`) ACK | Client sent `type=3` (`PartData`, 5B) instead of `type=4` | Confirmed identical in `42.23.0` (`86 00 2b 03 00`) | Server must accept 5B `[0x03, id]` as ACK. |
| Non-`0x86` ZNet frames | Mentioned `0x2c..0x2e` without wire schema | Verified exact **`0x2c` (`5B`)** and **`0x2d` (`33B`)** layouts | Transport must forward non-`0x86` connected frames verbatim via `PeerEvent::Payload`. |

---

## 8. Verified Build `42.23.0` `.tiles` Format & `WorldVersion 253` Interactive Object Layouts

Verified empirically against all 7 vanilla `.tiles` files in `media/tile_definitions/` and `1,344` live `WorldVersion 253` chunks in `server-ref/Saves/Multiplayer/barricade_ref/map/`.

### 8.1 Build `42.23.0` `.tiles` (`tdef`) Binary Layout & `sprite_id` Formula

- **Header (Little-Endian):** `magic: [u8; 4]` (`"tdef"`), `version: i32 LE` (`1`), `sheet_count: i32 LE`.
- **Per-Tileset Record (`sheet_count` entries):**
  - `sheet_name`: `\n`-terminated UTF-8 line (e.g. `"fixtures_doors_01"`)
  - `image_name`: `\n`-terminated UTF-8 line (e.g. `"fixtures_doors_01.png"`)
  - `cols: i32 LE`, `rows: i32 LE`, `sheet_id: i32 LE` (`1`-based), `tile_count: i32 LE` (`== cols * rows`)
  - Repeated `tile_count` tiles (`tile_idx = 0..tile_count`):
    - `prop_count: i32 LE`
    - Repeated `prop_count` `(key_line, value_line)` `\n`-terminated UTF-8 pairs (e.g. `doorN=""`, `doorW=""`, `DoubleDoor="1".."8"`, `GarageDoor="1".."6"`, `windowN=""`, `windowW=""`, `WindowLocked=""`, `OpenTileOffset="2"`, `SmashedTileOffset="4"`, `GlassRemovedOffset="6"`, `container="fridge"`, `ContainerCapacity="40"`, `Freezer=""`, `FreezerCapacity="20"`, `solidfloor=""`, `FloorOverlay=""`, `WallOverlay=""`, `tree="1".."8"`).
- **Exact `IsoWorld` File Numbers & `sprite_id` Formula:**
  - **File `1` (`newtiledefinitions.tiles`, `420` sheets):** `stride = 1024`, `sprite_id = (sheet_id - 1) * 1024 + tile_idx`.
  - **Files `N >= 2`:** `stride = 512`, `sprite_id = 1_048_576 + (N - 2) * 262_144 + (sheet_id - 1) * 512 + tile_idx`:
    - `N = 2`: `tiledefinitions_erosion.tiles` (`base = 0x0010_0000`, `28` sheets)
    - `N = 4`: `tiledefinitions_overlays.tiles` (`base = 0x0018_0000`, `32` sheets)
    - `N = 5`: `tiledefinitions_b42chunkcaching.tiles` (`base = 0x001C_0000`, `1` sheet)
    - `N = 6`: `jumbo_trees_big.tiles` (`base = 0x0020_0000`, `24` sheets)
    - `N = 8`: `jumbo_trees.tiles` (`base = 0x0028_0000`, `11` sheets)
  - **Skipped patch files:** `tiledefinitions_noiseworks.patch.tiles` (`95` sheets) only patches audio metadata and does not register sprite IDs.
  - **Synthetic vanilla placeholder:** `"jumbo_tree_01_0"` is registered outside `.tiles` at `7 * 262_144 + 6144 = 0x001C_1800`.
  - **Duplicate sprite names** across later files preserve the first-registered `sprite_id` (matching `IsoSpriteManager.AddSprite`).

### 8.2 `WorldVersion 253` `IsoObject` BitHeader & Interactive Object Records

All fields are Big-Endian. Every serialized `IsoGridSquare` object starts with `[object_flags: u8, serialize: u8 (0x01), class_id: u8, sprite_id: i32 BE, object_bitheader: u8]` (except `0x06 IsoWorldInventoryObject`).

#### `IsoObject` Base `object_bitheader` (`u8`) & Extended `ext_bitheader` (`u16 BE`)

| Bit | Scope | Meaning & Payload |
| --- | --- | --- |
| `0x01` / `0x03` | `obh` (`u8`) | Attached anim sprites (`FloorOverlay` / `WallOverlay`): `0x03` = 1 entry, `0x01` without `0x02` = `count: u8` entries. Each entry is `(sprite_id: i32 BE, flags: u8)` (`0x08` = `copyTargetAlpha`, `0x10` appends `alpha: f32 BE`). |
| `0x04` | `obh` (`u8`) | 1-byte name/flags sub-header (`0x04` = `1B` extra byte, `0x08` = `name: StringUTF`). |
| `0x10` | `obh` (`u8`) | Zero-byte boolean object flag. |
| `0x20` | `obh` (`u8`) | Outline on mouseover (set on interactive `IsoDoor` and container `IsoObject`s; 0 payload bytes). |
| `0x40` | `obh` (`u8`) | Extended 16-bit Big-Endian `ext_bitheader: u16 BE` follows immediately. |
| `0x0002` | `ext` (`u16`) | **`ItemContainer` list:** `container_count: u8`, repeated `container_count × ItemContainer`. |
| `0x0010` | `ext` (`u16`) | `key_id: i32 BE`. |
| `0x0080` | `ext` (`u16`) | `render_y_offset: f32 BE`. |
| `0x0100` | `ext` (`u16`) | Zero-byte flag. |
| `0x1000` | `ext` (`u16`) | Build 42 `GameEntity`: `component_count: u8`, repeated `component_count × (len: i32 BE, payload: [u8; len])`. |

#### `ItemContainer` Record (inside `IsoObject` `ext & 0x0002`, `class_id = 0x00`, `object_flags = 0x00`)

| Field | Type | Notes |
| --- | --- | --- |
| `type` | `StringUTF` | `u16 BE` length + UTF-8 container type (e.g. `"fridge"`, `"freezer"`, `"counter"`, `"crate"`, `"shelves"`) |
| `explored` | `u8` | `0x00` = unexplored, `0x01` = explored |
| `group_count` | `u16 BE` | `0x0000` for an empty interactive container; when `> 0`, repeated `(instances: i32 BE, item_len: i32 BE, item_bytes: [u8; item_len], extra_ids: [i32 BE; instances - 1])` |
| `has_been_looted` | `u8` | `0x00` / `0x01` |
| `capacity` | `i32 BE` | Container capacity from `ContainerCapacity` (default `50`) or `FreezerCapacity` (default `15`) |

#### `IsoDoor` Record (`object_flags = 0x02`, `class_id = 0x11`, `obh |= 0x20`)

| Offset (after `IsoObject`) | Width | Type | Field | Notes |
| ---: | ---: | --- | --- | --- |
| `0` | `1` | `u8` | `open` | `0x00` = closed, `0x01` = open |
| `1` | `1` | `u8` | `locked` | `0x01` if `forceLocked` property present |
| `2` | `1` | `u8` | `north` | `0x01` = `doorN`, `0x00` = `doorW` |
| `3..7` | `4` | `i32 BE` | `health` | `500` standard (`0x1f4`), `100` fence gates, `2000` force-locked |
| `7..11` | `4` | `i32 BE` | `max_health` | Matches initial `health` |
| `11..15` | `4` | `i32 BE` | `closed_sprite_id` | Vanilla closed `IsoSprite` ID |
| `15..19` | `4` | `i32 BE` | `open_sprite_id` | `closed_sprite_id + 2` for single-tile doors |
| `19..23` | `4` | `i32 BE` | `key_id` | `-1` (`0xffffffff`) when unkeyed |
| `23` | `1` | `u8` | `locked_by_key` | `0x00` / `0x01` |
| `24` | `1` | `u8` | `has_curtain` | `0x00` ends the `25B` record; `0x01` appends `curtain_open: u8, curtain_inside: u8` |

#### `IsoWindow` Record (`object_flags = 0x02`, `class_id = 0x1a`, `obh = 0x00`)

| Offset (after `IsoObject`) | Width | Type | Field | Notes |
| ---: | ---: | --- | --- | --- |
| `0` | `1` | `u8` | `open` | `0x00` = closed |
| `1` | `1` | `u8` | `north` | `0x01` = `windowN`, `0x00` = `windowW` |
| `2..6` | `4` | `i32 BE` | `health` | `50` (`0x00000032`) |
| `6..10` | `4` | `[u8; 4]` | `locked`, `perma_locked`, `destroyed`, `glass_removed` | `perma_locked = 1` when `WindowLocked` property present |
| `10..30` | `20` | `4 × (u8, i32 BE)` | `open`, `closed`, `smashed`, `glass_removed` sprites | Presence byte `0x01` + `sprite_id + offset` (`OpenTileOffset`, `0`, `SmashedTileOffset`, `GlassRemovedOffset`) |
| `30..34` | `4` | `i32 BE` | `max_health` | `50` (`0x00000032`) |

#### `IsoTree` Record (`object_flags = 0x00`, `class_id = 0x1c`)

- `2` bytes after `IsoObject`: `logs: u8` (`[1, 1, 2, 3, 4, 5, 6, 8][tree_size - 1]`), `size: u8` (`max((logs - 1) * 8, 4)`).

#### Square Object Ordering & `obj_index` Alignment

- `FloorOverlay` tiles attach to the square's first `solidfloor` object via `obh |= 0x01/0x03`, and `WallOverlay` tiles attach to the last wall object matching `attachedN`/`attachedW`/`attachedSE` rather than occupying separate `IsoGridSquare.Objects` slots.
- Replacing duplicate `diamondFloor` tiles in-place and attaching overlays keeps every door's and container's 0-based `obj_index` aligned with stock Build `42.23.0` (`0x007a` `ObjectChange` / `0x0078` `ContainerID`).

---

## 9. Milestone 2 Recon (Chat, Player Disconnect/Despawn & Time/Climate Sync)

Clean-room wire findings verified from `1798593222_b4223_m1_flow.barricadecap` (`355.55 s` single-player Build `42.23.0` session) and cross-checked against `archive/b42.22-proto`. Items not exercised in the single-player capture are explicitly flagged as requiring a 2-player live capture.

### 9.1 Chat Bootstrap & Message Flow

Immediately after `C->S` `0x0006` (`PlayerConnect`), the vanilla Build `42.23.0` server sends the chat bootstrap burst (`+83.292812 s`):

| Order | ID (hex/dec) | Dir | Len | Verified Build `42.23.0` Wire Layout |
| --- | --- | --- | ---: | --- |
| 1 | `0x010d` (`269`) `InitPlayerChat` | `S->C` | `64` | `tab_count: i16 BE (2)`, repeated `(tab_id: i16 BE, title_key: StringUTF)`: `(1, "UI_chat_admin_tab_title_id")`, `(0, "UI_chat_main_tab_title_id")` |
| 2..11 | `0x010e` (`270`) `PlayerJoinChat` (×5) | `S->C` | `56..60` | `chat_type: i32 BE`, `tab_id: i16 BE (0)`, `chat_id: i32 BE`, `has_settings: u8 (0x01)`. When `has_settings == 1`: `unique: u8`, `rgba: [f32 BE; 4]`, `font: StringUTF ("Dialogue")`, `11` boolean display flags, `range: f32 BE`, `has_zombie_attract: u8` (`+4B` `zombie_attract_range: f32 BE` when `1`). Observed channels: `(0, 0)` General (`56B`), `(2, 1)` Say (`60B`, range `30.0`, attract `15.0`), `(6, 3)` Radio (`56B`), `(3, 2)` Shout (`60B`, range `60.0`), `(8, 5)` Server (`56B`). *(Short `14B` form uses `has_settings = 0`.)* |
| 2..11 | `0x0113` (`275`) `AddChatTab` (×5) | `S->C` | `5` | Interleaved 1:1 immediately after each `0x010e`: `tab_id: i16 BE (0x0000)` |
| 12 | `0x0115` (`277`) `PlayerConnectedToChat` | `S->C` | `3` | Empty body (`86 01 15`); unlocks the client chat UI |

- **Live Chat Message Packet IDs (`archive/b42.22-proto` cross-check — needs live 2-player chat capture):**
  Because `InitPlayerChat` (`269`), `PlayerJoinChat` (`270`), `AddChatTab` (`275`), and `PlayerConnectedToChat` (`277`) kept identical ordinals between Build `42.22` and Build `42.23.0`, the chat messaging ordinals from `archive/b42.22-proto` are strong candidates, but **no player chat messages were sent in `1798593222_b4223_m1_flow.barricadecap` — wire payload layouts require a live 2-player chat capture**:
  - `0x010f` (`271`) — `PlayerLeaveChat` *(unobserved in `42.23.0`; needs live capture)*
  - `0x0110` (`272`) — `ChatMessageFromPlayer` (`C->S`, candidate ID; **needs live 2-player chat capture**)
  - `0x0111` (`273`) — `ChatMessageToPlayer` (`S->C`, candidate ID; **needs live 2-player chat capture**)
  - `0x0112` (`274`) — `PlayerStartPMChat` *(needs live capture)*
  - `0x0114` (`276`) — `RemoveChatTab` *(needs live capture)*
  - `0x0070` (`112`) — `WorldMessage` (`S->C` server broadcast; **needs live capture**)

### 9.2 Player Disconnect & Remote Despawn

- **Verified client-initiated disconnect (`1798593222_b4223_m1_flow.barricadecap`, event `#9422` at `+355.532331 s`):**
  The disconnecting client sends RakNet connected control **`0x15` (`DisconnectionNotification`)** with no preceding PZ `0x86` quit packet.
- **Server-to-observer remote player removal (`RemovePlayerFromWorld` / `PlayerDisconnect`) — NEEDS 2-PLAYER LIVE CAPTURE:**
  - Because `1798593222_b4223_m1_flow.barricadecap` is a single-player capture, no second observer remained connected after `#9422` to receive a remote-player removal broadcast.
  - Cross-check of `archive/b42.22-proto` (`PacketTypes$PacketType`, `303` entries) shows `0x0069` (`105` `PlayerTimeout`), `0x006c` (`108` `ServerQuit`), `0x0073` (`115` `Kicked`), and `0x0016` (`22` `PlayerDeath`), with no entry literally named `RemovePlayerFromWorld` or `PlayerDisconnect` in `42.22`.
  - **Action required before M2 implementation:** Record a 2-player capture via `barricade-proxy` (Slot 1 observing while Slot 2 disconnects cleanly and on timeout) to confirm the exact `S->C` despawn packet ID and payload (including whether `0x0069 PlayerTimeout`, a `ScoreboardUpdate`/`ConnectedPlayer` update, or a new `> 0x012e` ordinal is emitted).

### 9.3 Time & Weather / Climate Sync Cadence

Verified across the `355.55 s` live Build `42.23.0` session (`1798593222_b4223_m1_flow.barricadecap`):

| Packet ID (hex/dec) | Dir | Count | Len | Observed Cadence | Verified Key Fields |
| --- | --- | ---: | ---: | --- | --- |
| `0x0064` (`100`) `TimeSync` | `C->S`, `S->C` | `1` + `1` | `19` | One-shot at spawn gate (`+83.265 s` -> `+83.282 s`, `17.6 ms` RTT) | `client_time_ns: i64 BE`, `server_time_ns: i64 BE` (`0` in `C->S`, server monotonic ns in `S->C`) |
| `0x006a` (`106`) `SyncClock` | `S->C` | `30` | `12` | Periodic every **`10.0..10.1 s`** (mean `10.075 s`, starts pre-spawn at `+57.45 s` through `+349.64 s`) | `fast_forward: u8 (0x00)`, `time_of_day: f32 BE` (advances `+0.0446 h` per `10 s`, e.g. `9.1823` -> `9.2269`), `nights_survived: i32 BE` |
| `0x00bc` (`188`) `Weather` | `S->C` | `1` | `51` | One-shot at spawn (`+83.293 s`, immediately after `0x0115`) | Initial forecast parameters + `StringUTF` weather tag (observed `"sunny"`) |
| `0x00bf` (`191`) `ClimateManagerPacket` | `S->C` | `8` | `152` | Spawn snapshot (`+83.30 s`), warmup (`+95.23 s`), then steady every **`37.7..38.0 s`** (mean `37.84 s`, ~10 in-game minutes) | `subtype: u8 (0x00)`, 13 core climate floats, 16 light/fog RGBA floats, `is_snow: u8`, 6 air-mass/snow/wind floats, `daily_fog` + strength + `winter_sprites`, `weather_period_active: u8` (full offset table in Section 5) |
| `0x00c0` (`192`) `SyncPuddles` | `S->C` | `28` | `15` | Spawn snapshot (`+83.30 s`), `+89.44 s`, then strictly every **`10.0 s`** (mean `10.000 s` across 26 intervals) | `3 × f32 BE` puddle/wetness values (`0.0, 0.0, 0.0` during dry `"sunny"` capture) |

---

## 10. Complete Build `42.23.0` `InventoryItem` Class Wire Matrix, `ContainerID 0x09` & `BodyPart` Muscle Strain

Empirical clean-room findings verified READ-ONLY across:
- ALL `377` `0x007D` (`AddInventoryItemToContainer`) packets in `1798593222_b4223_m1_flow.barricadecap` (`1,405` item blobs, `0` parse errors; `ContainerID` counts: `0x04`: `364`, `0x07`: `10`, `0x01`: `2`, `0x00`: `1`; `100%` of sampled `ItemVisual` entries matched `WorldDictionaryReadable.lua` registry IDs).
- `1,040/1,344` fully parsed `WorldVersion 253` chunks under `server-ref/Saves/Multiplayer/barricade_ref/map/` (`2,371` item stacks), plus targeted signature scans across all `1,344` chunks (`13` `Moveable` blobs, `12` unique) and `server-ref/vehicles.db` (`2` `MapItem` blobs).
- `0x0005` `CreatePlayerResponse` (`3,824` bytes) vs `server-ref/Saves/Multiplayer/barricade_ref/players.db` (`5,264` bytes).

Zero copyrighted game assets or raw save blobs are embedded below.

### 10.1 Common `InventoryItem.save()` / `load()` Header (`WorldVersion 253`)

Every serialized `InventoryItem` blob starts with an 8-byte common prefix (`registry_id`, `0xFF` sentinel, `item_id`, `bh1`), followed by optional fields selected by `bh1` (`BitHeaderByte`) and, when `bh1 & 0x40 != 0` (always set in Build `42.23.0`), a 32-bit `bh2` (`BitHeaderInt`):

| Offset / Flag | Width | Type | Field | Notes |
| --- | ---: | --- | --- | --- |
| `0..2` | `2` | `i16 BE` | `registry_id` | `WorldDictionary` item ID |
| `2` | `1` | `u8` | `format_marker` | Constant `0xFF` |
| `3..7` | `4` | `i32 BE` | `item_id` | Unique positive item instance ID |
| `7` | `1` | `u8` | `bh1` | Observed values in `0x007D`: `0x40` (947), `0x41` (232), `0x48` (202), `0x44` (9), `0x52` (6), `0x4c` (5), `0x53` (4) |
| `bh1 & 0x01` | `4` | `i32 BE` | `uses` | Remaining uses (`Drainable`, `Food`) |
| `bh1 & 0x02` | `4` | `[u8; 4]` | `color_rgba` | Packed tint/color (`0x42`, `0x52`, `0x53`) |
| `bh1 & 0x04` | `1` | `u8` | `condition` | Present when condition differs from `ConditionMax` |
| `bh1 & 0x08` | var | `ItemVisual` | `visual` | `flags: u8`, `full_type: StringUTF`, `alternate_model: StringUTF`, `clothing_item: StringUTF`, optional `tint: [u8; 3]` (`& 0x01`), `texture_0: u8` (`& 0x02`), `texture_1: u8` (`& 0x04`), `hue: f32 BE` (`& 0x08`), `decal: StringUTF` (`& 0x10`), plus `6` `u8`-length-prefixed overlay byte arrays |
| `bh1 & 0x10` | `0` | flag | `custom_color` | Flag only (pairs with `0x02` and `bh2 & 0x0000_0800`) |
| `bh1 & 0x40` | `4` | `u32 BE` | `bh2` | Always set in Build `42.23.0` |

Observed `bh2` bits across all `1,405` `0x007D` blobs:

| `bh2` Mask | Count (`0x007D`) | Payload | Notes |
| --- | ---: | --- | --- |
| `0x0000_0001` | `317` | `KahluaTable` | `entry_count: i32 BE`, repeated `(key_type: u8, key, val_type: u8, val)` (`modData`) |
| `0x0000_0008` | `170` | `StringUTF` | `custom_name` |
| `0x0000_0080` | `39` | `f32 BE` | `actual_weight` |
| `0x0000_0800` | `35` | `[u8; 3]` | `color_info_rgb` |
| `0x0000_2000` | `1,405` | `4` bytes | Always set in `42.23.0` (`00 00 00 00` for fresh items) |
| `0x0000_8000` | `ref` | `StringUTF` | `extra_string` / `stash_name` (observed on annotated `Base.MuldraughMap` in `vehicles.db`) |
| `0x0040_0000` | `18` | `i16 BE` | `recorded_media_index` (observed on `Base.VHS_Retail`) |
| `0x0200_0000` | `1,405` | `0` bytes | Always set in `42.23.0` (flag only) |
| `0x0400_0000` | `173` | `GameEntity` comps | `count: u8`, repeated `(len: i32 BE, bytes[len])` (e.g. `FluidContainer`, component metadata) |
| `0x2000_0000` | `48` | `4` bytes | Extended state (observed on `Crowbar`, `Key1`, `Mugl`, `MagazineCrossword`) |

**Canonical minimal fresh `InventoryItem` header (`16` bytes total):**
`registry_id: i16 BE`, `0xFF`, `item_id: i32 BE`, `bh1 = 0x40`, `bh2 = 0x0200_2000`, `0x0000_0000`.

### 10.2 Full Build `42.23.0` Item Class Wire Matrix (All 15 Vanilla `ItemType`s)

All `5,093` deduplicated vanilla items under `media/scripts/` map cleanly to 15 `base:*` `ItemType`s (`0` items without `ItemType`; Build `42.23.0` `KeyRing*` items use `base:container` with tag `base:keyring`). `13/15` classes are empirically verified below; `WeaponPart` and `Animal` were absent from both the M1 capture and `server-ref` and are marked unobserved.

| `ItemType` | Vanilla Items | `0x007D` Blobs | `server-ref` Blobs | Min Trailer | Status |
| --- | ---: | ---: | ---: | ---: | --- |
| `base:clothing` | `1,395` | `202` | `231` | `5`B (+ `ItemVisual`) | Verified |
| `base:normal` | `1,098` | `482` | `918` | `0`B (`16`B total) | Verified |
| `base:food` | `722` | `132` | `202` | `17`B | Verified |
| `base:literature` | `560` | `244` | `482` | `2`B | Verified |
| `base:weapon` (`HandWeapon`) | `409` | `152` | `229` | `20`B | Verified |
| `base:moveable` | `383` | `0` | `13` (`map/*.bin` scan) | `3`B+ (`world_sprite` + `is_light`) | Verified |
| `base:container` (`InventoryContainer`) | `308` | `40` | `71` | `22`B | Verified |
| `base:drainable` | `150` | `141` | `217` | `0`B (`16`B / `20`B w/ uses) | Verified |
| `base:radio` | `17` | `2` | `10` | `Moveable` + `DeviceData` | Verified |
| `base:alarmclockclothing` | `16` | `2` | `1` | `22`B (+ `ItemVisual`) | Verified |
| `base:map` (`MapItem`) | `15` | `0` | `2` (`vehicles.db`) | `StringUTF` + `u16` + `i32` + `u8` | Verified |
| `base:weaponpart` | `11` | `0` | `0` | — | **Unobserved** (minimal fallback) |
| `base:key` | `6` | `5` | `8` | `5`B | Verified |
| `base:alarmclock` | `2` | `3` | `2` | `17`B | Verified |
| `base:animal` | `1` | `0` | `0` | — | **Unobserved** (minimal fallback) |

Per-class trailer layouts immediately following the common `InventoryItem` header:

- **`Normal` (`base:normal`):** `0`B trailer (`16`B minimal total).
- **`Drainable` (`base:drainable`):** `0`B trailer; remaining uses carried in common `bh1 & 0x01` (`uses: i32 BE`, `16`B default / `20`B with explicit uses).
- **`Food` (`base:food`):** `age: f32 BE`, `last_aged: f32 BE`, `food_bh1: u8` (`0x01`: `calories, proteins, lipids, carbohydrates: [f32 BE; 4]`; `0x02`: `hung_change: f32 BE` = `HungerChange / 100.0`; `0x04`: `base_hunger: f32 BE`; `0x08`: `unhappy_change: f32 BE`; `0x20`: `thirst_change: f32 BE` = `ThirstChange / 100.0`; `0x40`: `food_bh2: u32 BE` bitmask for `off_age: i32`, `off_age_max: i32`, `freezing_time: f32`, `last_aged / last_frozen_update: f32`). Observed trailer lengths: `17..61`B (minimum `17`B on `Base.Antibiotics`).
- **`Weapon` (`base:weapon` / `HandWeapon`):** `weapon_bh: u32 BE` (`0x0000_0001`: `max_range: f32 BE`; `0x0000_0008`: `min_damage: f32 BE`; `0x0000_0010`: `max_damage: f32 BE`; `0x0000_0200`: `min_angle: f32 BE`; `0x0010_0000`: flag, `0`B; `0x0080_0000`: `i32 BE` (`0`); `0x0100_0000`: `i32 BE` (`0`)). Observed trailers: `20`B (`0x0180_0210`), `24`B (`0x0180_0211`), `28`B (`0x0180_0219` / `0x0190_0219`).
- **`Clothing` (`base:clothing`):** `bh1 |= 0x08` (`ItemVisual`) + `clothing_bh: u8` (`0x02`: `dirtyness: f32 BE`; `0x04`: `blood/wetness: f32 BE`; `0x08`: `wetness/state: f32 BE`; `0x10`: `last_update_hours: f32 BE`). Observed trailers: `5`B (`0x10`), `9`B (`0x12`, `0x14`, `0x18`), `13`B (`0x16`).
- **`Literature` (`base:literature`):** `lit_bh: u16 BE`: `0x0000` (`2`B minimal), `0x0010` (`2`B), `0x0003` + `number_of_pages: u16 BE` (`4`B, e.g. `220` = `0x00dc`), `0x0040` + `id_number: StringUTF` (ID cards), `0x0080` + `recipe_count: u16 BE` + `StringUTF[]` (sewing/recipe patterns).
- **`Container` (`base:container` / `InventoryContainer`, incl. Build 42 `KeyRing`):** optional `bh1 |= 0x08` (`ItemVisual` on wearable bags), then `container_id: i32 BE (-1)`, `weight_reduction: i32 BE`, embedded `ItemContainer` (`type: StringUTF`, `is_explored: u8`, `group_count: u16 BE`, nested item groups, `has_been_looted: u8`, `capacity: i32 BE`).
- **`Key` (`base:key`):** fixed `5`B trailer: `key_id: i32 BE`, `flags_or_count: u8`.
- **`AlarmClock` (`base:alarmclock`):** fixed `17`B trailer: `alarm_hour: i32 BE`, `alarm_min: i32 BE`, `alarm_set: u8`, `ring_since: f32 BE (-1.0)`, `force_dont_ring: i32 BE (-1)`.
- **`AlarmClockClothing` (`base:alarmclockclothing`):** `bh1 |= 0x08` (`ItemVisual`) + `Clothing` trailer (`5`B+: `0x10 + last_update_hours: f32 BE`) + `AlarmClock` trailer (`17`B) = `22`B minimal trailer.
- **`Radio` (`base:radio`):** `Moveable` prefix (`world_sprite: StringUTF`, `is_light: u8`) + `has_device_data: u8` + `DeviceData` (`device_name: StringUTF`, `two_way: u8`, `transmit_range: i32 BE`, `mic_range: i32 BE`, `mic_muted: u8`, `base_volume_range: f32 BE`, `device_volume: f32 BE`, `[is_portable, is_tv, is_high_tier, is_turned_on]: [u8; 4]`, `[channel, min_freq, max_freq]: [i32 BE; 3]`, `is_battery_powered: u8`, `has_battery: u8`, `power_delta: f32 BE`, `use_delta: f32 BE`, `headphone_type: i32 BE`, `has_presets: u8` + `max_presets: i32 BE` + `preset_count: i32 BE` + `(name: StringUTF, freq: i32 BE)[]`, `media_index: i16 BE`, `is_playing_media: u8`, `[media_type, flags]: [u8; 2]`).
- **`Moveable` (`base:moveable`):** `world_sprite: StringUTF`, `is_light: u8 (0)`.
- **`Map` (`base:map` / `MapItem`):** `map_id: StringUTF`, `symbols_version: u16 BE (2)`, `symbol_count: i32 BE`, symbol records when `symbol_count > 0`, trailing `u8`.
- **`WeaponPart` (`base:weaponpart`) & `Animal` (`base:animal`):** **Unobserved** in M1 capture and `server-ref`; use minimal `16`B `InventoryItem` fallback until verified with a targeted live capture.

### 10.3 `ContainerID` Type `0x09` (`Ground` / Drop Target)

Complete `ContainerID` wire table (extends Section 6.3):

| `type_byte` | Name | Total Width | Layout After `type_byte` |
| --- | --- | ---: | --- |
| `0x00` | `Undefined` / Special | `1` byte | *(no extra bytes; world-sync `0x007D` only)* |
| `0x01` | `Floor` / `IsoObject` | `12` bytes | `x: i32 BE`, `y: i32 BE`, `z: i8`, `object_index: i16 BE` |
| `0x04` | `ObjectContainer` | `14` bytes | `x: i32 BE`, `y: i32 BE`, `z: i8`, `object_index: i16 BE`, `container_index: i16 BE` |
| `0x07` | `PlayerInventory` | `3` bytes | `player_online_id: i16 BE` |
| **`0x09`** | **`Ground` (drop target)** | **`11` bytes** | **`x: i32 BE`, `y: i32 BE`, `z: i8`, `flags: u8 (0x00)`** |

Resulting `0x0078` `ItemTransaction` frame sizes for `PlayerInventory (3B) <-> Ground (11B)`: `30`B `C->S`, `38`B `S->C` (matching `barricade-protocol` `ContainerId::Ground` on `main`).

### 10.4 `0x0005` `CreatePlayerResponse` `BodyPart.stiffness` (`Muscle Strain`) Offset

In the reference `3,824`B `0x0005` `S->C` packet (`1798593222_b4223_m1_flow.barricadecap`), `BodyDamage` starts immediately after the root `ItemContainer` at packet offset `0x03d9` (`985`):

- `BodyDamage + 0..106`: `looted: u8 (0)`, `capacity: i32 BE (50)`, `asleep: u8 (0)`, `wake_time: f32 BE (-1.0)`, `stats: [f32 BE; 24]` (`96`B; fresh defaults: `stat[3]=1.0`, `stat[10]=1.0`, `stat[15]=1.0`, `stat[18]=37.0`).
- `BodyDamage + 106..1687` (packet `0x0443..0x0a70`): `17 × BodyPart` records (`93`B fixed stride when `splint_item` and `bandage_type` are empty strings):
  `0=Hand_L`, `1=Hand_R`, `2=ForeArm_L`, `3=ForeArm_R`, `4=UpperArm_L`, `5=UpperArm_R`, `6=Torso_Upper`, `7=Torso_Lower`, `8=Head`, `9=Neck`, `10=Groin`, `11=UpperLeg_L`, `12=UpperLeg_R`, `13=LowerLeg_L`, `14=LowerLeg_R`, `15=Foot_L`, `16=Foot_R`.

Exact 93-byte `BodyPart` layout:

| Offset in `BodyPart` | Width | Type | Field |
| --- | ---: | --- | --- |
| `+0..8` | `8` | `[u8; 8]` | Injury / bandage flags |
| `+8..12` | `4` | `f32 BE` | `health` (`100.0` = `42 c8 00 00`) |
| `+12` | `1` | `u8` | `infected_wound` (`0`) |
| `+13..41` | `28` | `[f32 BE; 7]` | Injury timers & pain |
| `+41..44` | `3` | `[u8; 3]` | `[have_glass (0), bandage_xp_eligible (1), stitched (0)]` |
| `+44..48` | `4` | `f32 BE` | `stitch_time` |
| `+48..50` | `2` | `[u8; 2]` | `[stitch_xp_eligible (1), splint_xp_eligible (1)]` |
| `+50..54` | `4` | `f32 BE` | `fracture_time` |
| `+54..56` | `2` | `[u8; 2]` | `[splint (0), have_bullet (0)]` |
| `+56..60` | `4` | `f32 BE` | `burn_time` |
| `+60` | `1` | `u8` | `need_burn_wash` |
| `+61..65` | `4` | `f32 BE` | `last_time_burn_wash` |
| `+65..69` | `4` | `2 × StringUTF` | `splint_item` (`00 00`), `bandage_type` (`00 00`) |
| `+69..73` | `4` | `f32 BE` | `cut_time` |
| `+73..77` | `4` | `f32 BE` | `wetness` (`0.002816` across all 17 parts in `server-ref/players.db`) |
| **`+77..81`** | **`4`** | **`f32 BE`** | **`stiffness` (`Muscle Strain`)** — packet offset `0x0490 + part_index * 93` |
| `+81..93` | `12` | `[f32 BE; 3]` | `comfrey_factor`, `garlic_factor`, `plantain_factor` |

**Empirical proof:**
- In `server-ref/Saves/Multiplayer/barricade_ref/players.db`, `BodyPart + 77..81` holds `0.7083292` on `BP[1] Hand_R`, `BP[3] ForeArm_R`, `BP[5] UpperArm_R`, and `0.1334862` on `BP[12] UpperLeg_R`, `BP[14] LowerLeg_R`, `BP[16] Foot_R`.
- In the fresh `0x0005` capture, `BodyPart + 77..81` is `0.0` on all 17 parts, and `fresh_health()` in `crates/barricade-protocol/src/packets/spawn.rs` matches the capture `2,446/2,446` bytes (`0` mismatches); `player_trailer` Fitness collections (`5 × i32 = 0`) also match identically. Keep `+77..81` and the Fitness trailer zeroed on fresh spawns and sanitize on reconnect/save loads in Sprint 5.


