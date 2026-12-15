# 05.02 · Switch siblings and start a branch

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [05.01](../../phases/05-history/01-dag.md), [04.05](../../phases/04-answers/05-answer-actions.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [PROTOCOL.md](../../PROTOCOL.md) · [dag.ts](../../../../apps/web/src/state/dag.ts) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{answer,timeline,composer}.rs`
- `apps/desktop/tests/branch_switch.rs`

No local history deletion or forking.

## Work

1. Show a one-based position for siblings. Revert to the selected sibling’s latest leaf and adopt the returned snapshot. Guard active streams because revert can interrupt a turn.
2. Implement Branch from here with a cancellable parent banner. Send the selected parent once, preserve it on refusal and clear it on acceptance or intentional cancellation.

## Acceptance

Add the following cases to the `branch_switch` integration target. Check nested switching, explicit root null versus omitted parent, an in-flight selection change, failed revert and cancel. Reopening the thread shows the server’s active path. Register `branches` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test branch_switch
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene branches --snap "apps/desktop/target/branches.png" --tree "apps/desktop/target/branches.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 05.02 in the tracker and stop.
