# 00.02 · Open a deterministic native window

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [00.01](../../phases/00-foundation/01-cargo-workspace.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md)

## Allowed files

- `apps/desktop/src/main.rs`
- `apps/desktop/src/lib.rs`
- `apps/desktop/src/app.rs`
- `apps/desktop/src/scenes.rs`
- `apps/desktop/tests/minimal_window.rs`

No server access or final layout.

## Work

1. Expose a library view and an `AppSpec` with a default state and an `empty` scene. Keep the binary responsible for startup and forwarding Rune flags.
2. Render a labeled shell with a bounded content region and an accessible focusable control. Launch once on Windows and verify keyboard activation in the headless runtime.

## Acceptance

Add the following cases to the `minimal_window` integration target. The tree contains the expected label, the control changes state exactly once and two runs agree on the semantic tree. Close the window cleanly. Register `empty` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test minimal_window
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene empty --snap "apps/desktop/target/empty.png" --tree "apps/desktop/target/empty.json" --settle
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 00.02 in the tracker and stop.
