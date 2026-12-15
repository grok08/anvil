# 09.02 · Change server availability and trust

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [09.01](../../phases/09-services/01-mcp-status.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [McpSettingsModal.tsx](../../../../apps/web/src/components/McpSettingsModal.tsx) · [api.ts](../../../../packages/protocol/src/api.ts) · [app.ts](../../../../apps/server/src/app.ts) · [server.test.ts](../../../../apps/server/test/server.test.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/dialogs/mcp.rs`
- `apps/desktop/tests/mcp_settings.rs`

No implicit allow decisions or editing MCP configuration files.

## Work

1. Patch only the selected enabled or trust field using an encoded server name. Explain the effect of ask and auto and require an intentional choice.
2. Track pending updates per server. Apply returned server lists without losing a more recent edit. Roll back rejected changes and keep approvals independent.

## Acceptance

Add the following cases to the `mcp_settings` integration target. Test names needing encoding, ask to auto and back, failed disable, double click and a simultaneous thread approval. Check request bodies with a fake service. Register `mcp-settings` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test mcp_settings
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene mcp-settings --snap "apps/desktop/target/mcp-settings.png" --tree "apps/desktop/target/mcp-settings.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 09.02 in the tracker and stop.
