# 02.01 · Connect workers to the UI thread

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [00.04](../../phases/00-foundation/04-rendering-probe.md), [01.06](../../phases/01-client/06-turn-transport.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md)

## Allowed files

- `apps/desktop/src/{app,lib,main,worker,scenes}.rs`
- `apps/desktop/tests/support/`
- `apps/desktop/tests/app_runtime.rs`

No endpoint-specific views or managed server.

## Work

1. Introduce the state, command and message boundary in the desktop architecture. Initialize a worker channel and Rune waker. Isolate fake services from normal startup and implement CLI, environment and default server selection. Reserve the preference override for 10.04.
2. Drain messages in `poll`, check connection generation and request IDs and schedule only due work. Make a fake clock and an injectable transport available to UI tests.

## Acceptance

Add the following cases to the `app_runtime` integration target. Test option precedence, malformed URL, a burst of replies, stale generations, dropped receivers and an empty inbox. Idle poll returns false and schedules nothing. Existing scenes still work.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test app_runtime
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 02.01 in the tracker and stop.
