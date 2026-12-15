# 03.03 · Reduce events into live per-thread state

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.02](../../phases/03-chat/02-scheduler.md), [01.06](../../phases/01-client/06-turn-transport.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [App.tsx](../../../../apps/web/src/App.tsx) · [events.ts](../../../../packages/protocol/src/events.ts) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/src/{lib,app,turn,scheduler}.rs`
- `apps/desktop/tests/fixtures/turns/`
- `apps/desktop/tests/turn_state.rs`

No widget layout or request creation.

## Work

1. Map all known events into a per-thread live turn keyed by stream sequence and server turn. Index items, summaries, sources, approvals and artifacts by their wire IDs. Retain stage, route, usage, attempts and follow-ups.
2. Feed only scheduled content through the queue. Replace text atomically, ignore obsolete packets and apply exactly one final status after drain. Track pending approvals even when their thread is hidden.

## Acceptance

Add the following cases to the `turn_state` integration target. Replay interleaved threads, correction, duplicate source, unknown event, failure, interruption, resolution and completion. No discarded draft reappears and the live state belongs to the correct thread.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test turn_state
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.03 in the tracker and stop.
