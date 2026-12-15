# 06.03 · Inspect applied memory in context

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [06.02](../../phases/06-memory/02-memory-mode.md), [04.05](../../phases/04-answers/05-answer-actions.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [MemoryInspector.tsx](../../../../apps/web/src/components/MemoryInspector.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{mod,memory,answer,topbar}.rs`
- `apps/desktop/tests/memory_inspector.rs`

No mutation calls or fabricated memory content.

## Work

1. Fetch scoped snapshots and show saved count, profile, facts and episodic summaries. Render the four memory buckets in turn pills. Open and highlight the cited record where available.
2. Use the documented global and project query values. Wait for extraction only on an appropriate refresh. Discard stale replies by scope and request generation.

## Acceptance

Add the following cases to the `memory_inspector` integration target. Test empty, loading and failure states, a missing cited record, delayed global reply after project switch and a saved turn with no memory citations. Inspect focus on drawer close. Register `memory` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test memory_inspector
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene memory --snap "apps/desktop/target/memory.png" --tree "apps/desktop/target/memory.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 06.03 in the tracker and stop.
