# 08.01 · Normalize chart data and CSV

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [01.03](../../phases/01-client/03-snapshot-contracts.md), [07.04](../../phases/07-attachments/04-attachment-send.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [artifacts.ts](../../../../packages/protocol/src/artifacts.ts) · [ChartArtifactView.tsx](../../../../apps/web/src/components/ChartArtifactView.tsx) · [artifact.test.ts](../../../../apps/web/test/artifact.test.ts)

## Allowed files

- `apps/desktop/crates/anvil-client/src/{lib,charts}.rs`
- `apps/desktop/crates/anvil-client/tests/fixtures/charts/`
- `apps/desktop/crates/anvil-client/tests/validate-fixtures.ts`
- `apps/desktop/crates/anvil-client/tests/chart_data.rs`

No GPU dependencies or filesystem writes.

## Work

1. Normalize data or rows, string and object columns, series, xKey and display flags. Preserve raw row data, booleans, nulls and stable column order.
2. Implement deterministic typed sorting and CSV serialization following web behavior. Extend the fixture validator with representative chart inputs.

## Acceptance

Add the following cases to the `chart_data` integration target. Compare both row forms, mixed values, currency and percent cells, disabled sorting, quotes, commas, newlines and malformed or empty data. Check CSV bytes and header order.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --test chart_data
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client --all-targets -- -D warnings
bun apps/desktop/crates/anvil-client/tests/validate-fixtures.ts
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 08.01 in the tracker and stop.
