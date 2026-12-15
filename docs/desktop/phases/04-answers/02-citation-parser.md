# 04.02 · Convert validated citations to local links

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.03](../../phases/01-client/03-snapshot-contracts.md), [04.01](../../phases/04-answers/01-markdown.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [citations.ts](../../../../apps/web/src/components/citations.ts) · [citations.test.ts](../../../../apps/web/test/citations.test.ts) · [events.ts](../../../../packages/protocol/src/events.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/{lib,citations}.rs`
- `apps/desktop/crates/anvil-client/tests/citation_parser.rs`

No browser launches, UI state or server-side validation changes.

## Work

1. Transform complete validated markers into desktop link destinations using the turn’s source map. Preserve the original answer string for copy and replay. Handle markers split across incoming chunks.
2. Parse only canonical positive numeric source IDs. Leave identifiers, code, existing links and invalid markers unchanged. Never infer identity from a URL.

## Acceptance

Add the following cases to the `citation_parser` integration target. Cover adjacent citations, duplicate URLs with distinct IDs, an unknown ID, array indexing, fenced and inline code, a partial marker and a pre-existing Markdown link. Check the source map again at click time.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test citation_parser
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 04.02 in the tracker and stop.
