# 04.03 · Open the correct source from a citation

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [04.02](../../phases/04-answers/02-citation-parser.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [PROTOCOL.md](../../PROTOCOL.md) · [SourcesDrawer.tsx](../../../../apps/web/src/components/SourcesDrawer.tsx) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx)

## Allowed files

- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{mod,markdown,answer,sources}.rs`
- `apps/desktop/tests/sources.rs`

No fetches for link previews or arbitrary protocol launching.

## Work

1. Route Markdown link presses to the current turn’s source index. Open a numbered drawer and highlight the cited row. Show title, domain and snippet and support explicit external navigation.
2. Keep unknown schemes internal and inert. Validate external HTTP or HTTPS targets before invoking the platform opener. Restore focus and clear stale highlights on dismissal or turn change.

## Acceptance

Add the following cases to the `sources` integration target. Click identical URLs from different source IDs and the same ID on two turns. Assert the highlighted row, keyboard activation and no OS call for a forged ID or unsafe scheme using a fake opener. Register `sources` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test sources
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene sources --snap "apps/desktop/target/sources.png" --tree "apps/desktop/target/sources.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 04.03 in the tracker and stop.
