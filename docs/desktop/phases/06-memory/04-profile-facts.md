# 06.04 · Edit the profile and temporal facts

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [06.03](../../phases/06-memory/03-memory-inspector.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [MemoryInspector.tsx](../../../../apps/web/src/components/MemoryInspector.tsx) · [api.ts](../../../../packages/protocol/src/api.ts) · [memory.ts](../../../../packages/protocol/src/memory.ts) · [client.ts](../../../../apps/web/src/api/client.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/http.rs`
- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{memory,facts}.rs`
- `apps/desktop/tests/profile_facts.rs`

No episode deletion or changes to server curation.

## Work

1. Implement profile updates and fact creation, editing, pinning, archiving and confirmed deletion. Keep read-only system fields out of patches and send project context on creation.
2. Expose validation errors without discarding form input. Re-fetch the matching scope on success. Preserve unrelated style and expertise fields on partial edits.

## Acceptance

Add the following cases to the `profile_facts` integration target. Verify exact PUT, POST, PATCH and DELETE payloads, archive versus delete, invalid lengths, save failure and a project switch mid-save. Check pinned state after reload. Register `facts` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test profile_facts
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene facts --snap "apps/desktop/target/facts.png" --tree "apps/desktop/target/facts.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 06.04 in the tracker and stop.
