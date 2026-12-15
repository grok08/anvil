# 02.04 · Select a model from the catalog

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [02.02](../../phases/02-shell/02-startup.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [TopBar.tsx](../../../../apps/web/src/components/TopBar.tsx) · [models.ts](../../../../packages/protocol/src/models.ts) · [client.ts](../../../../apps/web/src/api/client.ts)

## Allowed files

- `apps/desktop/src/{app,scenes}.rs`
- `apps/desktop/src/views/{mod,topbar}.rs`
- `apps/desktop/tests/model_picker.rs`

No provider login, quota refresh or model execution.

## Work

1. Build a searchable grouped picker with Auto, provider names, reasoning capability and context size. Preserve the exact request ID and server default.
2. Expose selected model and theme toggle in the top bar. Handle an empty catalog and refresh removing the selected model with an explicit fallback.

## Acceptance

Add the following cases to the `model_picker` integration target. Keyboard-select a filtered result, dismiss with Escape, refresh an unavailable model and reopen. The displayed label and request ID agree. Theme changes preserve selection. Register `models` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test model_picker
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene models --snap "apps/desktop/target/models.png" --tree "apps/desktop/target/models.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 02.04 in the tracker and stop.
