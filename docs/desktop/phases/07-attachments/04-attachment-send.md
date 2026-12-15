# 07.04 · Send files with a prompt or steer

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [07.03](../../phases/07-attachments/03-staging.md), [03.05](../../phases/03-chat/05-steer-stop.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [Desktop architecture](../../ARCHITECTURE.md) · [App.tsx](../../../../apps/web/src/App.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [api.ts](../../../../packages/protocol/src/api.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,turn,uploads,scenes}.rs`
- `apps/desktop/src/views/{composer,answer,attachments}.rs`
- `apps/desktop/tests/attachment_send.rs`

No model-side file parsing or automatic downloads.

## Work

1. Snapshot ready IDs at submission, send them once on start or steer and remove only accepted chips. Preserve the existing draft and chips on rejection. Reconcile uncertain results from a fresh snapshot before reuse.
2. Show stored attachment metadata after reload. Fetch bytes only on explicit action and handle missing content. Respect thread ownership and the ten-ID maximum.

## Acceptance

Add the following cases to the `attachment_send` integration target. Test new chat, steer 409, a new upload during send, switched thread, lost response after acceptance, deleted file and attempted reuse. Assert saved attachments render once and remain linked. Register `attachments` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test attachment_send
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene attachments --snap "apps/desktop/target/attachments.png" --tree "apps/desktop/target/attachments.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 07.04 in the tracker and stop.
