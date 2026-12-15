# 06.02 · Select the active thread’s memory mode

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [06.01](../../phases/06-memory/01-projects.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [Desktop architecture](../../ARCHITECTURE.md) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [api.ts](../../../../packages/protocol/src/api.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [TopBar.tsx](../../../../apps/web/src/components/TopBar.tsx) · [drafts.ts](../../../../apps/web/src/lib/drafts.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,drafts,scenes}.rs`
- `apps/desktop/src/views/{topbar,composer}.rs`
- `apps/desktop/tests/memory_mode.rs`

No changes to server extraction or retention semantics.

## Work

1. Expose full, read_only and incognito modes for new and existing conversations. Carry the choice on create and use the memory-mode route for an existing thread.
2. Apply acknowledged mode changes to the correct scope. Keep incognito drafts out of persistent storage, remove any previously saved copy and explain that server history is separate.

## Acceptance

Add the following cases to the `memory_mode` integration target. Test all modes, rejection, switching during a request, first send and relaunch. No incognito draft text reaches the draft file. An inactive thread response cannot alter the current label. Register `memory-mode` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test memory_mode
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene memory-mode --snap "apps/desktop/target/memory-mode.png" --tree "apps/desktop/target/memory-mode.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 06.02 in the tracker and stop.
