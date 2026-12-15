# 03.05 · Steer and interrupt a running turn

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.04](../../phases/03-chat/04-send-turn.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [ENGINEERING_LESSONS.md](../../../../docs/ENGINEERING_LESSONS.md) · [client.ts](../../../../apps/web/src/api/client.ts) · [App.tsx](../../../../apps/web/src/App.tsx) · [app.ts](../../../../apps/server/src/app.ts) · [server.test.ts](../../../../apps/server/test/server.test.ts)

## Allowed files

- `apps/desktop/src/{app,worker,turn,scenes}.rs`
- `apps/desktop/src/views/{composer,timeline}.rs`
- `apps/desktop/tests/steer_stop.rs`

No abort-before-steer shortcut or retrying a prompt automatically.

## Work

1. Show Stop and Steer while streaming. Require the actual active turn ID. Open steer on another worker and leave the old reader, sequence and draft intact until acceptance.
2. On acceptance install the new sequence and discard stale packets. Target interrupt by turn ID. Reconcile late completions, a false interrupt result and a turn ending during steer.

## Acceptance

Add the following cases to the `steer_stop` integration target. Replay 409 then more old output, accepted steer then late old completion, stop twice and stop during thread switch. Check prior reader lifetime and the expectedTurnId body. Register `steer` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test steer_stop
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene steer --snap "apps/desktop/target/steer.png" --tree "apps/desktop/target/steer.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.05 in the tracker and stop.
