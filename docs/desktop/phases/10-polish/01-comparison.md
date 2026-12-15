# 10.01 · Run a candidate against a saved answer

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [05.02](../../phases/05-history/02-branch-switch.md), [09.04](../../phases/09-services/04-quota.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [Desktop architecture](../../ARCHITECTURE.md) · [ModelComparison.tsx](../../../../apps/web/src/components/ModelComparison.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [turn-engine.ts](../../../../packages/engine/src/turn-engine.ts)

## Allowed files

- `apps/desktop/src/{app,worker,turn,scenes}.rs`
- `apps/desktop/src/views/{answer,dialogs/mod,dialogs/compare}.rs`
- `apps/desktop/tests/comparison.rs`

No concurrent active turns on one thread or silent attachment reuse.

## Work

1. Open a split view for a completed turn on an idle thread. Run a single new candidate from the original parent and prompt with readOnlyMemory enabled. Preserve explicit null roots and the prior active leaf.
2. Route candidate events through the existing scheduler, approvals and error handling. Disable invalid concurrent runs and clearly handle prompts whose attachments cannot be reused.

## Acceptance

Add the following cases to the `comparison` integration target. Compare a root and nested turn. Assert correct payload, a visible original while streaming, one live request, accurate model and usage, 409 handling and an actionable approval. Register `compare` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test comparison
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene compare --snap "apps/desktop/target/compare.png" --tree "apps/desktop/target/compare.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 10.01 in the tracker and stop.
