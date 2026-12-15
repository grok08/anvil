# 01.04 · Frame server-sent events correctly

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.02](../../phases/01-client/02-turn-events.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [events.ts](../../../../packages/protocol/src/events.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [client-stream.test.ts](../../../../apps/web/test/client-stream.test.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/lib.rs`
- `apps/desktop/crates/anvil-client/src/sse.rs`
- `apps/desktop/crates/anvil-client/tests/fixtures/sse/`
- `apps/desktop/crates/anvil-client/tests/sse_parser.rs`

No socket setup, retry policy or UI.

## Work

1. Implement the protocol guide’s reader over buffered bytes. Parse complete SSE records, join data lines, ignore comments and retain a final unterminated record.
2. Emit events in order. Check completion separately from item completion. Associate parse errors with the record and propagate read errors.

## Acceptance

Add the following cases to the `sse_parser` integration target. Test LF, CRLF, mixed chunks, a split UTF-8 scalar, multiple events per read, comments, multiline data, unknown events, invalid JSON, final data without a blank line and premature EOF.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test sse_parser
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 01.04 in the tracker and stop.
