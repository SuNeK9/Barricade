# Knoxframe v2 coordination

The Orchestrator writes each task specification (TZ), sets the acceptance criteria and defines shared interfaces. Check the assigned TZ, branch, working tree and active ownership before editing. Preserve unrelated local changes.

| Owner | Checkout | Responsibilities |
| --- | --- | --- |
| Astra 6.3 | Primary repository, `main` | `knox-core`, `knox-protocol` core codecs, `knox-server`, integration merges |
| Neon 4 | Separate Git worktree | `knox-raknet`, `knox-proxy`, `knox-formats`, packet captures and golden tests |

**Golden rule: never modify a crate owned by the other agent without explicit Orchestrator instruction.** If a change needs a different interface, send the proposed signature and its impact to the Orchestrator first. Hand off the branch, commit, checks and any open issues to Astra for integration.

## Coding rules

- Forbid `unsafe` in every crate. Outside tests, never use `unwrap`, `expect` or `panic!`. Return errors to the caller.
- Keep `knox-core` free of I/O, async runtimes and networking dependencies.
- Treat all network input as untrusted. Check lengths, counts and arithmetic before allocating. Bound queues, buffers and reassembly per peer, enforce rate limits and reject invalid channels.
- Work clean-room. Never commit decompiled Java code, copyrighted game assets, raw authentication secrets or personal save files. Keep captures in `.captures/`. Use synthetic or sanitized fixtures for golden tests.

## Required before handoff

Run all three commands from the workspace root and report the results. CI also checks the committed lockfile.

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
