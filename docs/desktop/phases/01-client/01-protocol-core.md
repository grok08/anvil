# 01.01 · Define the shared wire types

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [00.01](../../phases/00-foundation/01-cargo-workspace.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [api.ts](../../../../packages/protocol/src/api.ts) · [route.ts](../../../../packages/protocol/src/route.ts) · [models.ts](../../../../packages/protocol/src/models.ts) · [flags.ts](../../../../packages/protocol/src/flags.ts) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [events.ts](../../../../packages/protocol/src/events.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/Cargo.toml`
- `apps/desktop/Cargo.lock`
- `apps/desktop/crates/anvil-client/src/lib.rs`
- `apps/desktop/crates/anvil-client/src/protocol/{mod,models,route,flags,memory,api}.rs`
- `apps/desktop/crates/anvil-client/tests/protocol_core.rs`

No event parser or I/O.

## Work

1. Add Serde and JSON to the client. Define the request-side parent choice here. Leave references to later item and event types for 01.03. Map model catalog, skills, usage meters, route decisions, flags, memory citations, project and thread summaries. Keep provider model IDs as strings.
2. Map request optionality deliberately. Distinguish omitted, null and explicit parent IDs and use the wire spellings in the protocol guide.

## Acceptance

Add the following cases to the `protocol_core` integration target. Round-trip Auto and a provider ID, all memory modes and the three parent forms. Accept extra response keys. Reject a missing required thread ID.

## Verify from the repository root

```powershell
cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml -p anvil-client
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test protocol_core
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 01.01 in the tracker and stop.
