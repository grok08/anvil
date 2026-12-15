# 09.03 · Connect and disconnect GitHub Copilot

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [09.01](../../phases/09-services/01-mcp-status.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [CopilotConnection.tsx](../../../../apps/web/src/components/CopilotConnection.tsx) · [api.ts](../../../../packages/protocol/src/api.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{topbar,dialogs/mod,dialogs/copilot}.rs`
- `apps/desktop/tests/copilot.rs`

No real account mutations in tests or provider tokens in the client.

## Work

1. Fetch auth status, start the device flow, display userCode and verificationUri and poll with deviceCode. Respect interval, slow_down, cancellation, expiry and denial. Keep device secrets out of logs and persistence.
2. Refresh auth and catalog after success or confirmed disconnect. Ignore a closed dialog’s stale poll result. Use mock endpoints and a fake clock for tests.

## Acceptance

Add the following cases to the `copilot` integration target. Verify pending, slowdown, success, denied, expired, timeout, close and disconnect. Assert no further polls after terminal state and no credential strings in evidence. Register `copilot` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test copilot
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene copilot --snap "apps/desktop/target/copilot.png" --tree "apps/desktop/target/copilot.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 09.03 in the tracker and stop.
