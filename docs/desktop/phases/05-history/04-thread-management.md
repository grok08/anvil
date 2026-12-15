# 05.04 · Rename and delete threads safely

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [05.03](../../phases/05-history/03-fork.md), [02.03](../../phases/02-shell/03-sidebar.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [Sidebar.tsx](../../../../apps/web/src/components/Sidebar.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,drafts,scenes}.rs`
- `apps/desktop/src/views/{sidebar,timeline}.rs`
- `apps/desktop/tests/thread_management.rs`

No project deletion or destructive tests on existing chats.

## Work

1. Add rename and confirmed delete. Validate titles, prevent accidental deletion of an active turn and apply the server response before changing selection.
2. Clean only the deleted thread’s draft, cached snapshot and sequence. Fall back to a valid chat or new draft. Reject delayed replies for removed IDs.

## Acceptance

Add the following cases to the `thread_management` integration target. Test empty title, cancel, failure, rename reorder, deletion of selected and unselected threads and late responses. Check persistence after relaunch. Register `threads` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test thread_management
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene threads --snap "apps/desktop/target/threads.png" --tree "apps/desktop/target/threads.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 05.04 in the tracker and stop.
