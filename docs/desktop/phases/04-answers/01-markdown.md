# 04.01 · Render streaming and saved Markdown

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [03.07](../../phases/03-chat/07-chat-integration.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [Desktop architecture](../../ARCHITECTURE.md) · [AssistantAnswer.tsx](../../../../apps/web/src/components/AssistantAnswer.tsx) · [index.css](../../../../apps/web/src/styles/index.css)

## Allowed files

- `apps/desktop/src/{app,scenes}.rs`
- `apps/desktop/src/views/{answer,markdown}.rs`
- `apps/desktop/tests/markdown.rs`

No embedded browser or second text scheduler.

## Work

1. Share the same Markdown path across saved and live answers. Use incremental parsing with streaming motion disabled and stable per-item identity. Preserve raw answer text for copying.
2. Handle incomplete fences, tables, Mermaid and math. Inspect delayed results and keep readable source on failure. Implement code copy without modifying stored content.

## Acceptance

Add the following cases to the `markdown` integration target. Feed a partial link, a growing table, an unclosed fence and a verified replacement. Check syntax colors, copy fidelity, no second reveal delay and the documented math behavior in both themes. Register `markdown` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test markdown
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene markdown --snap "apps/desktop/target/markdown.png" --tree "apps/desktop/target/markdown.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 04.01 in the tracker and stop.
