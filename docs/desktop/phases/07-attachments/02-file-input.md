# 07.02 · Accept files from the picker and drop target

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [07.01](../../phases/07-attachments/01-attachment-transport.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [Desktop architecture](../../ARCHITECTURE.md) · [Composer.tsx](../../../../apps/web/src/components/Composer.tsx) · [AttachmentBar.tsx](../../../../apps/web/src/components/AttachmentBar.tsx) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,lib,uploads,scenes}.rs`
- `apps/desktop/src/views/{mod,composer}.rs`
- `apps/desktop/tests/file_input.rs`

No sending, chip deletion or automatic file opening.

## Work

1. Send both native file selection and drop events to one staging path. Allocate local IDs and bind to draft scope before asynchronous reading. Reject unavailable paths and directories.
2. Read and upload on workers, show per-file progress state and enforce request limits before sending. Treat picker cancellation as a no-op.

## Acceptance

Add the following cases to the `file_input` integration target. Inject fake dialog and drop events for the same inputs, test cancellation, duplicate filenames, an unreadable path and a late result after switching. Check the native picker and drag target once on Windows. Register `upload` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test file_input
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene upload --snap "apps/desktop/target/upload.png" --tree "apps/desktop/target/upload.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 07.02 in the tracker and stop.
