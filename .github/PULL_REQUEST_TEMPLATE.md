## Summary

<!-- Describe what this PR changes and why. -->

## Affected crate(s)

- [ ] `barricade-core`
- [ ] `barricade-raknet`
- [ ] `barricade-protocol`
- [ ] `barricade-formats`
- [ ] `barricade-proxy`
- [ ] `barricade-server`
- [ ] Docs / CI / Dev tooling

## Related issue

<!-- Example: Closes #12 -->

## Verification level

Mark only what you actually ran:

- [ ] `[UNIT-VERIFIED]` Unit / codec / format tests
- [ ] `[E2E-VERIFIED]` Headless localhost UDP integration tests (`udp_e2e`)
- [ ] `[LIVE-VERIFIED]` Unmodified retail PZ `42.23.0` client in `-nosteam` mode

<!-- Note any local env-gated tests run (PZ_GAME_DIR / BARRICADE_SANDBOX_DIR) or gaps left untested. -->

## Checklist

- [ ] **Clean-room:** no decompiled Java code, no copyrighted Project Zomboid assets, no `.barricadecap` captures, saves, credentials, or local machine/home paths.
- [ ] Added or updated offline unit / UDP E2E tests for new wire codecs, parsers, or server behavior.
- [ ] `cargo fmt --all -- --check` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings.
- [ ] `cargo test --workspace --locked` passes.
