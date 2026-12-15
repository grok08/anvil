# 06.05 · Manage episodes and memory feedback

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [06.04](../../phases/06-memory/04-profile-facts.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [MemoryInspector.tsx](../../../../apps/web/src/components/MemoryInspector.tsx) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{memory,answer}.rs`
- `apps/desktop/tests/memory_feedback.rs`

No bulk deletion, inferred feedback or server learning changes.

## Work

1. Support confirmed episode deletion and feedback on a cited memory with optional note and turn ID. Offer helpful, unhelpful, wrong and creepy verdicts.
2. Prevent double submission, preserve the draft on failure and refresh only the intended scope. Keep historic citations readable when their target disappears.

## Acceptance

Add the following cases to the `memory_feedback` integration target. Exercise all verdicts, a missing turn, an oversized note, cancelled deletion, server failure and successful deletion followed by reload. Confirm the saved feedback targets the original memory ID. Register `feedback` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test memory_feedback
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene feedback --snap "apps/desktop/target/feedback.png" --tree "apps/desktop/target/feedback.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 06.05 in the tracker and stop.
