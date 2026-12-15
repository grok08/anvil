# 02.02 · Load the local catalog and threads

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [02.01](../../phases/02-shell/01-app-runtime.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{mod,status}.rs`
- `apps/desktop/tests/startup.rs`

Defer quota, memory, MCP and auth calls to their feature tasks.

## Work

1. After frame one, request health, models without quota, projects and threads on workers. Apply initial lists without entry animation. Keep independent loading and error states.
2. Add a connection indicator, retry action and `offline` scene. Keep completed data if one request fails. Preserve a newer selection when an older catalog arrives.

## Acceptance

Add the following cases to the `startup` integration target. Show the shell before a delayed reply, handle one failed list, reconnect once and reject replies from the previous server. The scene makes zero live requests. Register `offline` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test startup
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene offline --snap "apps/desktop/target/offline.png" --tree "apps/desktop/target/offline.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 02.02 in the tracker and stop.
