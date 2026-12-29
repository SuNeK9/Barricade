# Knoxframe v2

Knoxframe is an independent Rust multiplayer server project targeting stock Project Zomboid **Build 42.23**. This workspace starts over from the 42.22.2 prototype, archived locally at `archive/b42.22-proto` and `legacy-42.22-proto`.

Sprint 0 covers the domain types, transport contracts and command-line tools. The server loads settings, logs the active configuration and waits for Ctrl+C. It opens no sockets and accepts no players yet. Both proxy commands validate their arguments, log `knox-proxy stub ready` and exit without reading or writing a capture.

## Run locally

Use Rust 1.101 or later with Cargo. The tests and CLI checks run without game files.

```sh
cargo test --workspace --locked
cargo run -p knox-server -- --bind 127.0.0.1:16261 --log-level info
```

Press Ctrl+C to stop the server. To load settings from a file, pass `--config server.toml`. Unspecified keys keep their defaults, and `--bind` overrides `bind_addr`. For example:

```toml
server_name = "Local test"
max_players = 8
```

To check the proxy CLI:

```sh
cargo run -p knox-proxy -- run --listen 127.0.0.1:16262 --upstream 127.0.0.1:16261 --capture-dir .captures
cargo run -p knox-proxy -- inspect .captures/example.knoxcap
```

## Workspace

| Crate | Current scope |
| --- | --- |
| [knox-core](crates/knox-core) | Build version, IDs, ticks, coordinates and delivery types |
| [knox-raknet](crates/knox-raknet) | Transport settings, peer events, outbound packets and errors |
| [knox-protocol](crates/knox-protocol) | Target build and wire codec errors |
| [knox-formats](crates/knox-formats) | Map and file format errors |
| [knox-proxy](crates/knox-proxy) | `run` and `inspect` command stubs |
| [knox-server](crates/knox-server) | TOML settings, CLI overrides, tracing and shutdown |

See [architecture](docs/ARCHITECTURE.md), [protocol observations](docs/PROTOCOL.md), [milestones](docs/STATUS.md) and [contributor rules](AGENTS.md).

## Clean room and license

Knoxframe has no affiliation with The Indie Stone. Use your own licensed installation for interoperability testing. Keep game assets, decompiled Java, raw captures, credentials and personal saves out of the repository.

The original Knoxframe code is available under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Neither license grants rights to Project Zomboid or its assets.
