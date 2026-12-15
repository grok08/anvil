# 07.03 · Manage attachment chips and removal

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [07.02](../../phases/07-attachments/02-file-input.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [PROTOCOL.md](../../PROTOCOL.md) · [AttachmentBar.tsx](../../../../apps/web/src/components/AttachmentBar.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [Composer.tsx](../../../../apps/web/src/components/Composer.tsx)

## Allowed files

- `apps/desktop/src/{app,worker,uploads,scenes}.rs`
- `apps/desktop/src/views/{composer,attachments}.rs`
- `apps/desktop/tests/staging.rs`

No changes to the submission payload in this task.

## Work

1. Show uploading, ready and failed chips with accessible retry and remove actions. Block submit while an upload is unresolved. Keep the queue scoped to its draft.
2. Remove unlinked uploads through the API. Handle delayed success after local removal, ownership conflicts and failed cleanup. Never delete an attachment already committed to a turn.

## Acceptance

Add the following cases to the `staging` integration target. Test failed upload then retry, removing during upload, linked-file 409, switching threads and deletion failure. Verify unlinked cleanup is issued at most once per ID. Register `staging` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test staging
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene staging --snap "apps/desktop/target/staging.png" --tree "apps/desktop/target/staging.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 07.03 in the tracker and stop.
