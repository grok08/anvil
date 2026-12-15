# 08.02 · Present completed artifacts consistently

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [08.01](../../phases/08-artifacts/01-chart-data.md), [04.05](../../phases/04-answers/05-answer-actions.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [ArtifactCard.tsx](../../../../apps/web/src/components/ArtifactCard.tsx) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [events.ts](../../../../packages/protocol/src/events.ts) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/src/{turn,app,scenes}.rs`
- `apps/desktop/src/views/{answer,artifacts,mod}.rs`
- `apps/desktop/tests/artifact_cards.rs`

No chart rendering or active HTML execution.

## Work

1. Group deltas by turn and artifact ID. Reconstruct saved artifacts from item content. Dispatch by MIME type and show a compact placeholder until successful completion.
2. Add source, copy and expand controls. Keep partial or unknown content inert and label missing metadata. Give child renderers completed data only.

## Acceptance

Add the following cases to the `artifact_cards` integration target. Interleave two artifact IDs, abort midway and reload a completed turn. Assert exact copy text, stable ordering, safe fallback and zero preview invocations before completion. Register `artifacts` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test artifact_cards
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene artifacts --snap "apps/desktop/target/artifacts.png" --tree "apps/desktop/target/artifacts.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 08.02 in the tracker and stop.
