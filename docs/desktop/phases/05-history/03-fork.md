# 05.03 · Fork a conversation into a new thread

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [05.02](../../phases/05-history/02-branch-switch.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts) · [server.test.ts](../../../../apps/server/test/server.test.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{answer,sidebar}.rs`
- `apps/desktop/tests/fork.rs`

No client-side cloning of SQLite rows or attachments.

## Work

1. Send the selected fromTurnId and optional title to fork. Use the response snapshot and new thread ID. Refresh the rail and select the fork after success.
2. Keep drafts, selection and source links separate from the original. Prevent duplicate submits and preserve the original on failure.

## Acceptance

Add the following cases to the `fork` integration target. Fork a middle turn, then append in the fork. Confirm distinct IDs, expected ancestry and an unchanged original. Test a null root, rejected request and rapid double click. Register `fork` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test fork
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene fork --snap "apps/desktop/target/fork.png" --tree "apps/desktop/target/fork.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 05.03 in the tracker and stop.
