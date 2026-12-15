# 01.06 · Open and control turn streams

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.04](../../phases/01-client/04-sse-parser.md), [01.05](../../phases/01-client/05-rest-client.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [Desktop architecture](../../ARCHITECTURE.md) · [app.ts](../../../../apps/server/src/app.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [api.ts](../../../../packages/protocol/src/api.ts) · [server.test.ts](../../../../apps/server/test/server.test.ts) · [ENGINEERING_LESSONS.md](../../../../docs/ENGINEERING_LESSONS.md)

## Allowed files

- `apps/desktop/crates/anvil-client/src/{lib,http,sse,error}.rs`
- `apps/desktop/crates/anvil-client/tests/support/`
- `apps/desktop/crates/anvil-client/tests/fixtures/requests/`
- `apps/desktop/crates/anvil-client/tests/validate-fixtures.ts`
- `apps/desktop/crates/anvil-client/tests/turn_transport.rs`

No UI sequence changes or automatic retries.

## Work

1. Expose start and steer as separate open operations returning an accepted reader. Add interrupt and approval resolution with exact request bodies. Preserve the original stream on a refused open.
2. Exercise the reader over real loopback HTTP with chunked delivery, comments and a second request while the first stays open. Validate serialized requests with the existing fixture validator.

## Acceptance

Add the following cases to the `turn_transport` integration target. A refused steer yields typed 409 while the first reader still produces events. A valid steer yields a new reader. Test interrupt with a specific turn, approval expiry and truncation. Confirm the client tree excludes Rune.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test turn_transport
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
bun apps/desktop/crates/anvil-client/tests/validate-fixtures.ts
cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 01.06 in the tracker and stop.
