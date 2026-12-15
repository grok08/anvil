# 11.03 · Supervise an optional local server

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [11.02](../../phases/11-release/02-accessibility.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [index.ts](../../../../apps/server/src/index.ts) · [package.json](../../../../package.json) · [Repository architecture](../../../../docs/ARCHITECTURE.md)

## Allowed files

- `apps/desktop/src/{lib,app,main,worker,preferences,server_process}.rs`
- `apps/desktop/tests/fixtures/server/`
- `apps/desktop/reports/lifecycle.md`
- `apps/desktop/tests/server_lifecycle.rs`

No bundling yet, direct SQLite access, service installation or managing an external process.

## Work

1. For standalone mode define an app-owned loopback server lifecycle. Use an explicit external target as supplied. Discover and health-check the packaged backend, configure writable app data and uploads and surface startup errors.
2. Distinguish attached and spawned processes. Bound startup waits, handle port conflicts and crashes and terminate only the owned child on exit. Keep the UI responsive.

## Acceptance

Add the following cases to the `server_lifecycle` integration target. Use a fake child to test reuse, wrong service, timeout, crash, restart, graceful close and preservation of an unrelated listener. Confirm app paths with spaces and data survive restart.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test server_lifecycle
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 11.03 in the tracker and stop.
