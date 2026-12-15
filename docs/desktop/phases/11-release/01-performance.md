# 11.01 · Measure and tune long conversations

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [10.04](../../phases/10-polish/04-preferences.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [scheduler.ts](../../../../apps/web/src/stream/scheduler.ts)

## Allowed files

- `apps/desktop/src/{app,worker,turn,scheduler,scenes}.rs`
- `apps/desktop/src/views/{timeline,answer,markdown,sidebar}.rs`
- `apps/desktop/tests/fixtures/perf/`
- `apps/desktop/reports/performance.md`
- `apps/desktop/tests/performance.rs`

No speculative framework patches, lockfile bumps or benchmark claims from debug snapshots.

## Work

1. Establish a repeatable fixture with 1,000 varied turns and a streaming tail. Measure frame time, scroll anchoring, composer typing, warm and cold startup, incremental build, idle CPU and working set, and binary size with recorded hardware and profiles.
2. Profile before optimizing. Scope tracked regions, cache or virtualize only the measured bottleneck. Preserve stable keys, scroll position, selection and accessibility. Record before and after results.

## Acceptance

Add the following cases to the `performance` integration target. Replay the same fixture before and after. Assert no app-driven idle frames, no timeline rebuild from a draft-only edit and intact text after a burst. Report regressions for review. Register `long-chat` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test performance
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene long-chat --snap "apps/desktop/target/long-chat.png" --tree "apps/desktop/target/long-chat.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 11.01 in the tracker and stop.
