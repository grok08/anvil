# 03.06 · Resolve tool approvals inside chat

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.04](../../phases/03-chat/04-send-turn.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [Desktop architecture](../../ARCHITECTURE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [events.ts](../../../../packages/protocol/src/events.ts) · [app.ts](../../../../apps/server/src/app.ts) · [server.test.ts](../../../../apps/server/test/server.test.ts)

## Allowed files

- `apps/desktop/src/{app,turn,worker,scenes}.rs`
- `apps/desktop/src/views/{answer,sidebar}.rs`
- `apps/desktop/tests/approvals.rs`

No global trust edits or client-side auto-approval.

## Work

1. Show the server name, tool, reason and escaped argument preview. Wire Approve, Always allow in thread and Deny to the existing decision endpoint. Surface waiting threads in the rail.
2. Track in-flight IDs, disable repeat decisions, handle expired requests and clear on resolution or turn end. Keep the SSE reader open during the decision.

## Acceptance

Add the following cases to the `approvals` integration target. Test all three request bodies, double click, transient failure then retry, 404 expiry, switching threads and cancellation. A scripted waiting turn can finish after the decision. Register `approval` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test approvals
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene approval --snap "apps/desktop/target/approval.png" --tree "apps/desktop/target/approval.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.06 in the tracker and stop.
