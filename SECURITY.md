# Security Policy

> [!WARNING]
> **Early Pre-Alpha: local `127.0.0.1` `-nosteam` testing only.**
> Barricade does not implement Steam authentication, password verification, account storage, admin roles, permissions, or bans yet. **Do not run `barricade-server` on the public internet or untrusted networks.**

## Supported versions

| Version / Branch | Security fixes | Public-internet deployment |
| --- | --- | --- |
| `main` (`0.1.x` Pre-Alpha) | Yes (best effort) | Unsupported until M3 authentication lands |
| `archive/b42.22-proto` | No (archived) | Unsupported |

## Reporting a vulnerability

Report security bugs privately through GitHub Security Advisories instead of opening a public issue:

- **Private report:** <https://github.com/xhthc/Barricade/security/advisories/new>

Include:
- The affected crate and commit (`git rev-parse --short HEAD`).
- Exact reproduction steps, a minimal byte payload, or a failing unit/UDP test.
- Expected impact (crash/panic, unbounded memory allocation, infinite loop, state corruption, or authority bypass).

Never include copyrighted Project Zomboid files, real Steam/auth tokens, private captures, or personal machine paths in a report.

## Scope

### In scope

We accept reports for defects in `barricade-raknet`, `barricade-protocol`, `barricade-formats`, `barricade-server`, and `barricade-proxy`:

- Remote panics or aborts reachable from untrusted UDP datagrams or malformed game packets.
- Memory exhaustion, unbounded `Vec`/`String` allocations, or decompression bombs from crafted wire input or map files.
- Infinite loops, CPU exhaustion, or UDP amplification vectors in RakNet framing, split reassembly, ACK/NACK decoding, or rate limiting.
- Packet auth-stage bypasses (`PreAuthAllowed` / `AuthenticatedOnly` / `InWorldOnly`), direction bypasses, or server-authority bypasses (item duplication, container ownership bypass, out-of-range edits, chat author spoofing).
- Path traversal or snapshot corruption in `world.barricadedb` persistence.

### Out of scope (known Pre-Alpha gaps)

The following gaps are already tracked for Milestone 3 ([docs/ROADMAP.md](docs/ROADMAP.md)) and are not reportable as vulnerabilities right now:

- Missing Steam ticket verification, passwords, accounts, whitelists, bans, and admin RBAC.
- Cleartext local `-nosteam` protocol traffic.
- Issues caused by running third-party Workshop or local client mods.
