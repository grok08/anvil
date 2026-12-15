# 03.04 · Stream the first answer into the timeline

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.01](../../phases/03-chat/01-composer.md), [03.03](../../phases/03-chat/03-turn-state.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [App.tsx](../../../../apps/web/src/App.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,turn,scenes}.rs`
- `apps/desktop/src/views/{composer,timeline,answer,sidebar}.rs`
- `apps/desktop/tests/send_turn.rs`

No steer or stop behavior in this card.

## Work

1. Create a thread on the first nonempty send. Open a turn on a dedicated reader, forward acceptance before packets and commit the matching draft only after acceptance. Set Verify exactly as the web client does.
2. Route messages through the reducer and schedule prose and tool deadlines. Update background threads while the user navigates. Refresh the saved snapshot after completion without rendering duplicate bubbles.

## Acceptance

Add the following cases to the `send_turn` integration target. Test first send, failed create, refused open, text typed during the open, background delivery, stream replacement and a delayed snapshot. The answer is visible before the final chunk and appears once after reload. Register `streaming` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test send_turn
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene streaming --snap "apps/desktop/target/streaming.png" --tree "apps/desktop/target/streaming.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.04 in the tracker and stop.
