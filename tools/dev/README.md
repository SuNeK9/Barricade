# Knoxframe Clean Vanilla PZ 42.23 Dev Harness (`tools/dev/`)

One-command PowerShell launchers for running an isolated, zero-mod **Project Zomboid Build 42.23** reference server, `knox-proxy`, `knox-server`, and 1-2 clean vanilla clients on Windows (works in **Windows PowerShell 5.1** and **PowerShell 7+**).

## Isolation & Safety Guarantee

- **`%USERPROFILE%\Zomboid` is NEVER touched.** All clean profiles, configs, saves, logs, and `.knoxcap` captures live outside git in `G:\Projects\Knoxframe-pz-clean\` (configurable via `-SandboxDir`).
- **Steam Workshop and your Steam `ProjectZomboid` install are NEVER modified.**
- If your Steam client `ProjectZomboid64.json` has injected mod VM arguments (such as `-agentlib:zbNative` or `-javaagent:`), `setup-clean-pz.ps1` generates a sanitized copy at `G:\Projects\Knoxframe-pz-clean\ProjectZomboid64.clean.json` and `start-client.ps1` passes it via `-pzexeconfig` while leaving your Steam install intact.

---

## One-Time Setup

Run from the repository root:

```powershell
.\tools\dev\setup-clean-pz.ps1
```

To wipe only the reference server's world (`server-ref\Saves`) and reset `knox_ref.ini` to clean defaults:

```powershell
.\tools\dev\setup-clean-pz.ps1 -ResetWorld
```

---

## Scenario A: Record Clean 42.23 Traffic Through `knox-proxy`

Open separate PowerShell terminals from the repository root:

1. **Terminal 1 - Official Vanilla Reference Server** (4 GB RAM, localhost `127.0.0.1:16261` / UDP `16262`):
   ```powershell
   .\tools\dev\start-ref-server.ps1
   ```
   Wait until the server console logs `SERVER STARTED`. (To stop later, type `quit` and press Enter.)

2. **Terminal 2 - Transparent Capture Proxy** (`127.0.0.1:16265` -> `127.0.0.1:16261`, aux `16266` -> `16262`):
   ```powershell
   .\tools\dev\start-proxy.ps1 -Name b4223_handshake
   ```

3. **Terminal 3 - Clean Vanilla Client (Slot 1)**:
   ```powershell
   .\tools\dev\start-client.ps1 -Slot 1
   ```
   In the game window: click **JOIN**, enter IP `127.0.0.1`, Port `16265` (Direct/UDP Port `16266` if prompted), and any username (e.g. `dev1`).

4. **Stop proxy and inspect the capture**:
   Press `Ctrl+C` in Terminal 2 to flush the `.knoxcap` file, then run:
   ```powershell
   .\tools\dev\inspect-latest.ps1
   ```
   Optional detailed views:
   ```powershell
   .\tools\dev\inspect-latest.ps1 -Timeline
   .\tools\dev\inspect-latest.ps1 -Timeline -Hex -PacketId 0x10
   ```

---

## Scenario B: Test Rust `knox-server` with 1 or 2 Clean Clients

1. **Terminal 1 - Start `knox-server`** (binds `127.0.0.1:16261`):
   ```powershell
   .\tools\dev\start-knox.ps1
   ```

2. **Terminal 2 - Launch Player 1 (and optionally Player 2)**:
   ```powershell
   .\tools\dev\start-client.ps1 -Slot 1
   .\tools\dev\start-client.ps1 -Slot 2
   ```
   In each clean windowed client (`1280x720`), click **JOIN**, enter IP `127.0.0.1`, Port `16261`, and distinct usernames (`dev1`, `dev2`).

---

## Script Reference

| Script | Purpose | Key Parameters |
| --- | --- | --- |
| `setup-clean-pz.ps1` | Detect Steam PZ installs, create isolated sandbox, sanitize client JSON if modded | `-SandboxDir`, `-GameDir`, `-ServerDir`, `-ResetWorld` |
| `start-ref-server.ps1` | Start clean vanilla Java PZ server (`-nosteam`, localhost, zero mods) | `-SandboxDir`, `-RamGb` (default `4`) |
| `start-proxy.ps1` | Start `knox-proxy` relay and record `.knoxcap` files into `<SandboxDir>\captures` | `-Name`, `-SandboxDir`, `-Listen`, `-Upstream`, `-AuxListen`, `-AuxUpstream` |
| `start-client.ps1` | Start clean windowed PZ client in Slot 1 or 2 (`-nosteam`, isolated `-cachedir`) | `-Slot` (`1` or `2`), `-SandboxDir`, `-DirectConnect` |
| `start-knox.ps1` | Run Rust `knox-server` from repo root | `-Bind`, `-LogLevel` |
| `inspect-latest.ps1` | Inspect the newest `.knoxcap` capture in `<SandboxDir>\captures` | `-SandboxDir`, `-Timeline`, `-Hex`, `-PacketId` |
