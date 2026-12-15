# 06.01 · Manage projects and thread membership

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [05.04](../../phases/05-history/04-thread-management.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [api.ts](../../../../packages/protocol/src/api.ts) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [Sidebar.tsx](../../../../apps/web/src/components/Sidebar.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{sidebar,mod,projects}.rs`
- `apps/desktop/tests/projects.rs`

No new database rules or memory editing.

## Work

1. Implement create, edit and confirmed delete for projects, including description and custom instructions. Use server-returned records and refresh affected lists.
2. Assign threads through the existing update route, including null for removal. Apply the selected project to new chats and keep project drafts apart. Reconcile deleted scope from fresh server state.

## Acceptance

Add the following cases to the `projects` integration target. Test create, filtering, reassignment, clear membership, invalid edits and delete failure. Verify the project used by the first send and surviving thread visibility after deletion. Register `projects` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test projects
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene projects --snap "apps/desktop/target/projects.png" --tree "apps/desktop/target/projects.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 06.01 in the tracker and stop.
