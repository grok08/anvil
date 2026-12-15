# 04.04 · Summarize and expand the work behind an answer

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.07](../../phases/03-chat/07-chat-integration.md), [04.01](../../phases/04-answers/01-markdown.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [WorkTimeline.tsx](../../../../apps/web/src/components/WorkTimeline.tsx) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [events.ts](../../../../packages/protocol/src/events.ts)

## Allowed files

- `apps/desktop/src/{turn,scenes}.rs`
- `apps/desktop/src/views/{answer,work}.rs`
- `apps/desktop/tests/work_timeline.rs`

No fabricated chain-of-thought, duplicated answer or global timeline state.

## Work

1. Group work items separately from the main bubble. Render stage detail, effort, skill, reasoning summaries and tool output with a compact expandable header. Preserve visible failures.
2. Show progress while active and collapse completed work once. Keep user toggles stable across unrelated updates. Distinguish running, skipped and failed attempts.

## Acceptance

Add the following cases to the `work_timeline` integration target. Test stage changes without prose, multiple summaries, rapid tool output, completion, user re-expansion and error text. Compare live and saved fields only where persisted. Register `work` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test work_timeline
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene work --snap "apps/desktop/target/work.png" --tree "apps/desktop/target/work.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 04.04 in the tracker and stop.
