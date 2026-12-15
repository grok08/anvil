# 00.04 · Decide whether the renderer is viable

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [00.03](../../phases/00-foundation/03-theme-fonts.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [PROTOCOL.md](../../PROTOCOL.md) · [artifacts.ts](../../../../packages/protocol/src/artifacts.ts) · [citations.ts](../../../../apps/web/src/components/citations.ts)

## Allowed files

- `apps/desktop/src/scenes.rs`
- `apps/desktop/src/views/mod.rs`
- `apps/desktop/src/views/probe.rs`
- `apps/desktop/src/lib.rs`
- `apps/desktop/tests/fixtures/rendering/`
- `apps/desktop/tests/rendering_probe.rs`

No network, production parser or assumption that math was typeset.

## Work

1. Build a deterministic `rendering` scene with a table, Rust and TypeScript fences, Mermaid, inline and fenced equations, both link forms, a composer and bar and line charts from a sample spec.
2. Drive link clicks and text entry. Inspect first and delayed frames, compare with a live window and document any math fallback. Measure one text-only rebuild, visible startup, idle working set and binary size using the same profile as 00.01.

## Acceptance

Add the following cases to the `rendering_probe` integration target. A click returns the expected destination, the composer retains input, and the chart labels and answer appear. Record platform, timings and observed limitations. Flag missing features for the phase reviewer. Register `rendering` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test rendering_probe
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering --snap "apps/desktop/target/rendering.png" --tree "apps/desktop/target/rendering.json" --settle
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 00.04 in the tracker and stop.
