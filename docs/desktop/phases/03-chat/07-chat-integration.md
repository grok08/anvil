# 03.07 · Prove recovery against the Anvil server

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.05](../../phases/03-chat/05-steer-stop.md), [03.06](../../phases/03-chat/06-approvals.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [App.tsx](../../../../apps/web/src/App.tsx) · [server.test.ts](../../../../apps/server/test/server.test.ts) · [client-stream.test.ts](../../../../apps/web/test/client-stream.test.ts) · [ENGINEERING_LESSONS.md](../../../../docs/ENGINEERING_LESSONS.md)

## Allowed files

- `apps/desktop/src/{app,worker,turn,scheduler,scenes}.rs`
- `apps/desktop/src/views/{answer,composer}.rs`
- `apps/desktop/tests/support/`
- `apps/desktop/tests/fixtures/chat/`
- `apps/desktop/tests/chat_integration.rs`

No external providers, real user database, changes to Bun packages or new server routes.

## Work

1. Add an isolated Bun fixture under desktop tests using the existing app factory, in-memory repository, scripted executor, temporary uploads and an ephemeral loopback port. Start and stop it within the integration test.
2. Drive real client requests and headless UI through success, steer refusal and success, stop and approval. Add one deliberately truncated response via the loopback test double. Surface an actionable error and reload saved state.

## Acceptance

Add the following cases to the `chat_integration` integration target. Assert visible deltas before completion, matching saved branch, no lost newer draft and an unlocked composer after EOF. Verify no leaked processes. Run the four existing server checks too. Register `chat-recovery` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test chat_integration
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
bun test apps/server/test/server.test.ts -t "streams SSE|mid-turn steer|keep-alive|live SSE approval"
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene chat-recovery --snap "apps/desktop/target/chat-recovery.png" --tree "apps/desktop/target/chat-recovery.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.07 in the tracker and stop.
