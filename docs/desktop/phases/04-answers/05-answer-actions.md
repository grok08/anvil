# 04.05 · Finish the answer action row

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [04.03](../../phases/04-answers/03-sources.md), [04.04](../../phases/04-answers/04-work-timeline.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [PROTOCOL.md](../../PROTOCOL.md) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [App.tsx](../../../../apps/web/src/App.tsx) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/src/{app,turn,scenes}.rs`
- `apps/desktop/src/views/{answer,timeline,composer}.rs`
- `apps/desktop/tests/answer_actions.rs`

Leave branching and model comparison controls to their dedicated tasks.

## Work

1. Add copy, model and token details, completion and interruption states, retry intent and follow-up suggestions. Use recorded escalation information when present.
2. Send follow-ups through the normal composer path. Keep unavailable optional data hidden. Use existing approval, work and source components on the appropriate items.

## Acceptance

Add the following cases to the `answer_actions` integration target. Test absent usage, provider escalation, interrupted and failed turns, copy after correction and a follow-up during another active turn. Assert one action per activation and no duplicate content after reload. Register `answer` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test answer_actions
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene answer --snap "apps/desktop/target/answer.png" --tree "apps/desktop/target/answer.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 04.05 in the tracker and stop.
