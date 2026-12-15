# 07.01 · Upload and retrieve attachment bytes

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.06](../../phases/01-client/06-turn-transport.md), [06.05](../../phases/06-memory/05-memory-feedback.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [api.ts](../../../../packages/protocol/src/api.ts) · [app.ts](../../../../apps/server/src/app.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [server.test.ts](../../../../apps/server/test/server.test.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/{lib,http,attachments}.rs`
- `apps/desktop/crates/anvil-client/tests/support/`
- `apps/desktop/crates/anvil-client/tests/fixtures/uploads/`
- `apps/desktop/crates/anvil-client/tests/attachment_transport.rs`

No native file dialogs or OS launch.

## Work

1. Implement multipart upload with a file and optional thread ID. Return validated metadata. Support binary GET and DELETE for staged files only.
2. Bound file reads, escape filenames correctly and surface the server’s size, unsupported content, missing file and linked-file errors. Preserve original bytes and MIME type.

## Acceptance

Add the following cases to the `attachment_transport` integration target. Test a binary fixture, non-ASCII filename, unsafe header characters, omitted thread, 20 MiB boundary, 404 and 409. Verify multipart fields and byte-for-byte download with the loopback harness.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test attachment_transport
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 07.01 in the tracker and stop.
