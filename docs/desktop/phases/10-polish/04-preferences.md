# 10.04 · Persist appearance and server selection

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [10.03](../../phases/10-polish/03-shortcuts.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [useFontPreferences.ts](../../../../apps/web/src/hooks/useFontPreferences.ts) · [fonts.ts](../../../../apps/web/src/lib/fonts.ts) · [index.css](../../../../apps/web/src/styles/index.css) · [App.tsx](../../../../apps/web/src/App.tsx)

## Allowed files

- `apps/desktop/src/{lib,app,worker,theme,preferences,scenes}.rs`
- `apps/desktop/src/views/{topbar,dialogs/settings}.rs`
- `apps/desktop/tests/preferences.rs`

No server supervision, secret storage or account changes.

## Work

1. Add theme and text scale preferences with reset, validated server URL and documented precedence. Persist versioned settings off-thread. Use server-scoped drafts and caches.
2. Validate a new target before switching, block switching during live work and invalidate stale replies. Handle corrupt settings and failed writes without losing the active configuration.

## Acceptance

Add the following cases to the `preferences` integration target. Test restart, invalid URL, CLI override, reset, extreme scale, stale server reply and no cross-server draft leakage. Recheck compact and wide layouts in both themes. Register `settings` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test preferences
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene settings --snap "apps/desktop/target/settings.png" --tree "apps/desktop/target/settings.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 10.04 in the tracker and stop.
