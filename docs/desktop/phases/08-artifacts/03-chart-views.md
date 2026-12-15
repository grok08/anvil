# 08.03 · Display native charts and sortable tables

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [08.02](../../phases/08-artifacts/02-artifact-cards.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [artifacts.ts](../../../../packages/protocol/src/artifacts.ts) · [ChartArtifactView.tsx](../../../../apps/web/src/components/ChartArtifactView.tsx)

## Allowed files

- `apps/desktop/src/{app,scenes}.rs`
- `apps/desktop/src/views/{artifacts,charts}.rs`
- `apps/desktop/tests/chart_views.rs`

No silent type substitution or custom chart engine.

## Work

1. Render bar, line and table views from normalized data. Map unsupported area or pie to a clearly labeled table while preserving the requested type. Honor series labels and visibility flags.
2. Support type switching, allowed sorting, accessible values and a readable failure state. Preserve data and selection during resize and theme changes.

## Acceptance

Add the following cases to the `chart_views` integration target. Exercise all five chart types, negative and missing values, two series, long labels, disabled sorting and invalid JSON. Confirm fallback labels and table order against fixtures. Register `charts` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test chart_views
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene charts --snap "apps/desktop/target/charts.png" --tree "apps/desktop/target/charts.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 08.03 in the tracker and stop.
