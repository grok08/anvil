# 10.03 · Navigate entirely by keyboard

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [10.02](../../phases/10-polish/02-adopt-result.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [App.tsx](../../../../apps/web/src/App.tsx) · [Sidebar.tsx](../../../../apps/web/src/components/Sidebar.tsx) · [Composer.tsx](../../../../apps/web/src/components/Composer.tsx)

## Allowed files

- `apps/desktop/src/{app,lib,shortcuts,scenes}.rs`
- `apps/desktop/src/views/{mod,sidebar,composer,dialogs/mod,dialogs/switcher}.rs`
- `apps/desktop/tests/shortcuts.rs`

No system-wide hotkeys or global OS registration.

## Work

1. Wire platform modifiers for N, B and K to new chat, sidebar and quick switcher. Search by title and select by stable ID. Support arrows, Enter and dismissal.
2. Route Escape to the topmost overlay first and then to eligible stop. Restore focus. Protect IME and editor shortcuts from global handlers.

## Acceptance

Add the following cases to the `shortcuts` integration target. Replay shortcuts under both modifier mappings, nested overlays, no results, preedit and a running turn. Verify one action per key and no accidental interruption. Register `switcher` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test shortcuts
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene switcher --snap "apps/desktop/target/switcher.png" --tree "apps/desktop/target/switcher.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 10.03 in the tracker and stop.
