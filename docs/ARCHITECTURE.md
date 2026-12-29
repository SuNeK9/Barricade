# Build 42.23 architecture

`knox-core` supplies the shared domain types. It has no I/O or async runtime. `BuildVersion::PZ_42_23` displays as `42.23.0`, and `knox-protocol::TARGET_BUILD` selects it for this workspace.

## World coordinates

A chunk covers 8×8 squares. A cell spans 32×32 chunks, or 256×256 squares. Z ranges from −32 through 31. Use the `SquareCoord` and `ChunkCoord` conversions for both axes. They use Euclidean division: square `(-1, 256)` belongs to chunk `(-1, 32)` and cell `(-1, 1)`.

## Planned data flow

1. `knox-raknet` will own UDP framing, reliability and peer sessions. `PeerEvent` describes incoming events. `OutboundPacket` describes a send request. Both payloads use `bytes::Bytes` with a reliability mode and ordering channel.
2. `knox-protocol` will decode bounded payloads into client requests and encode server responses. Keep transport framing out of the gameplay codecs.
3. `knox-server` will validate requests against authoritative world state, apply accepted actions on server ticks and send results through the codec and transport. `knox-formats` will read the map, chunk and script files that supply world data.
4. For authorized local tests, `knox-proxy` will sit between a stock client and the reference server. It will record both directions for inspection and [protocol notes](PROTOCOL.md). Normal server operation will not require the proxy.

## Server authority and limits

For anti-cheat checks, the server must validate movement, interaction distance and item ownership before changing state. Reject duplicate transfers. Enforce per-peer packet rates and size limits before expensive processing.

`RakNetConfig` defaults to `127.0.0.1:16261`, 32 connections, 300 packets per second per peer, a 1,400-byte MTU, 1 MiB per split packet and a 10-second idle timeout. GUID `0` is a placeholder for TZ-02.

TZ-01 implements the domain types and the server process lifecycle. Transport, file readers, codecs and recording remain contracts or CLI stubs. The configured limits take effect when the transport is implemented.
