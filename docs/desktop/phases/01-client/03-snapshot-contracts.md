# 01.03 · Validate snapshots against Zod and Rust

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.02](../../phases/01-client/02-turn-events.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [api.ts](../../../../packages/protocol/src/api.ts) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [artifacts.ts](../../../../packages/protocol/src/artifacts.ts) · [index.ts](../../../../packages/protocol/src/index.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/protocol/{mod,api,memory,artifacts}.rs`
- `apps/desktop/crates/anvil-client/tests/fixtures/`
- `apps/desktop/crates/anvil-client/tests/validate-fixtures.ts`
- `apps/desktop/crates/anvil-client/tests/snapshot_contracts.rs`

No generated copies of engine code or Bun workspace changes.

## Work

1. Complete the request and response DTOs for snapshots, thread items, projects, attachments, memory, MCP, provider auth and charts. Include a multi-branch thread and nullable fields.
2. Add a Bun validator importing the repository protocol source by relative path. Run each shared success fixture through its actual Zod schema and Rust type. Keep unknown and negative fixtures separate.

## Acceptance

Add the following cases to the `snapshot_contracts` integration target. Fail on missing event coverage or invalid chart data. Accept a null route and missing default arrays. Verify item sequence survives the round trip. Check request JSON for wire names and omitted fields. Validate only schema-backed data with Zod.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test snapshot_contracts
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
bun apps/desktop/crates/anvil-client/tests/validate-fixtures.ts
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 01.03 in the tracker and stop.
