# 01.05 · Implement basic REST operations

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.03](../../phases/01-client/03-snapshot-contracts.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [app.ts](../../../../apps/server/src/app.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/Cargo.toml`
- `apps/desktop/Cargo.lock`
- `apps/desktop/crates/anvil-client/src/{lib,http,error}.rs`
- `apps/desktop/crates/anvil-client/tests/support/`
- `apps/desktop/crates/anvil-client/tests/rest_client.rs`

No production provider calls, per-feature settings or streams.

## Work

1. Introduce the blocking `Client` and typed errors. Implement health, catalog, project and thread listing, snapshot fetch and thread create, update and delete. Encode each path segment and query value.
2. Build a reusable loopback test server that records requests and serves deterministic responses. Distinguish HTTP, transport and schema failures and bound error bodies.

## Acceptance

Add the following cases to the `rest_client` integration target. Assert request verb, escaped path, exact bodies, response envelopes, null quota, missing thread, 409 JSON, non-JSON failure and connection refusal. A failed write sends one request.

## Verify from the repository root

```powershell
cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml -p anvil-client
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test rest_client
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 01.05 in the tracker and stop.
