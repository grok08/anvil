# 02.05 · Show the selected conversation

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [02.03](../../phases/02-shell/03-sidebar.md), [02.04](../../phases/02-shell/04-model-picker.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [Desktop architecture](../../ARCHITECTURE.md) · [dag.ts](../../../../apps/web/src/state/dag.ts) · [EmptyState.tsx](../../../../apps/web/src/components/EmptyState.tsx) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/src/{app,scenes}.rs`
- `apps/desktop/src/views/{mod,timeline,answer,composer}.rs`
- `apps/desktop/tests/timeline.rs`

No sending, branch traversal algorithms or rich answer formatting.

## Work

1. Render the ordered active path with user text and a basic answer. Keep an anchored composer slot and support starter prompts that set the draft and focus intent.
2. Add follow-at-bottom, manual scrollback and jump-to-latest behavior. Keep independent scroll positions and bound the viewport at compact sizes.

## Acceptance

Add the following cases to the `timeline` integration target. Test empty, loading and long conversations, a missing path ID and a user scrolled away from the tail. A new item cannot yank the user down. Jump restores following. Register `timeline` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test timeline
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene timeline --snap "apps/desktop/target/timeline.png" --tree "apps/desktop/target/timeline.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 02.05 in the tracker and stop.
