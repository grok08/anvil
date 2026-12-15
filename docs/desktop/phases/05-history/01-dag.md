# 05.01 · Compute branches from the saved thread

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.03](../../phases/01-client/03-snapshot-contracts.md), [02.05](../../phases/02-shell/05-timeline.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [dag.ts](../../../../apps/web/src/state/dag.ts) · [dag.test.ts](../../../../apps/web/test/dag.test.ts) · [api.ts](../../../../packages/protocol/src/api.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/{lib,dag}.rs`
- `apps/desktop/crates/anvil-client/tests/fixtures/dag/`
- `apps/desktop/crates/anvil-client/tests/dag.rs`

No HTTP calls or UI navigation.

## Work

1. Port active path lookup, sibling positions and latest leaf traversal using server ordering. Make missing IDs and cycles finite and deterministic.
2. Return ordered records, a zero-based selection with a count and the latest reachable leaf. Keep the snapshot immutable.

## Acceptance

Add the following cases to the `dag` integration target. Test null selection, missing path ID, multiple roots, three siblings, nested descendants and a cycle. Match the fixtures in the web tests.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test dag
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 05.01 in the tracker and stop.
