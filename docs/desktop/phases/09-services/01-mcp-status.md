# 09.01 · List and reload MCP servers

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [08.05](../../phases/08-artifacts/05-html-handoff.md), [03.06](../../phases/03-chat/06-approvals.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [McpSettingsModal.tsx](../../../../apps/web/src/components/McpSettingsModal.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{mod,topbar,dialogs/mod,dialogs/mcp}.rs`
- `apps/desktop/tests/mcp_status.rs`

No trust or enabled-state mutation yet.

## Work

1. Add list and reload operations. Show transport, enabled and connection states, trust, tool count, names and errors. Load on demand and isolate settings failures from chat.
2. Prevent concurrent reloads, refresh the entire list from the response and retain the last usable view on failure. Support keyboard close and focus return.

## Acceptance

Add the following cases to the `mcp_status` integration target. Test none configured, disconnected, connected, a failed reload, stale list arrival and a live approval while settings are open. Assert no invisible blocking overlay. Register `mcp` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test mcp_status
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene mcp --snap "apps/desktop/target/mcp.png" --tree "apps/desktop/target/mcp.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 09.01 in the tracker and stop.
