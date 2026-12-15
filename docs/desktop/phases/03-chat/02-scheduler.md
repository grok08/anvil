# 03.02 · Pace streamed output with one clock

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [02.01](../../phases/02-shell/01-app-runtime.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [scheduler.ts](../../../../apps/web/src/stream/scheduler.ts) · [scheduler.test.ts](../../../../apps/web/test/scheduler.test.ts)

## Allowed files

- `apps/desktop/src/{lib,scheduler}.rs`
- `apps/desktop/tests/scheduler.rs`

No Rune dependencies in scheduler logic or network calls.

## Work

1. Port the bounded prose queue, frame scaling, immediate reasoning and timed tool batches. Use an injected clock in seconds and compute the earliest pending deadline.
2. Add per-item discard, hidden flush and a completion barrier. Flush pending tool output independently of prose. Keep Unicode boundaries intact.

## Acceptance

Add the following cases to the `scheduler` integration target. Test the 20,000 limit, elapsed-frame scaling, a tool-only 50 ms deadline, emoji split boundaries, replacement with pending prose, hidden flush, completion within eight frames and no idle deadline.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test scheduler
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.02 in the tracker and stop.
