# 01.02 · Decode the complete turn event union

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.01](../../phases/01-client/01-protocol-core.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [events.ts](../../../../packages/protocol/src/events.ts) · [route.ts](../../../../packages/protocol/src/route.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/protocol/{mod,events}.rs`
- `apps/desktop/crates/anvil-client/tests/fixtures/events/`
- `apps/desktop/crates/anvil-client/tests/turn_events.rs`

No SSE framing, scheduling or UI.

## Work

1. Define `TurnEvent` tagged by `type`. Group shared envelope, item, error, source, attempt and usage fields without renaming their JSON keys.
2. Create one valid sample per current tag. Preserve an unknown tag as an explicit fallback. Distinguish invalid known payloads from unrecognized events.

## Acceptance

Add the following cases to the `turn_events` integration target. Decode all 16 known tags. Check camelCase IDs, replacement text, approval decisions, optional usage and an unknown event between two valid deltas. A malformed known event must fail.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test turn_events
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 01.02 in the tracker and stop.
