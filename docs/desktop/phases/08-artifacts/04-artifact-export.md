# 08.04 · Export artifacts and preview safe SVG

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [08.03](../../phases/08-artifacts/03-chart-views.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [ArtifactCard.tsx](../../../../apps/web/src/components/ArtifactCard.tsx) · [ChartArtifactView.tsx](../../../../apps/web/src/components/ChartArtifactView.tsx) · [artifact-document.ts](../../../../apps/web/src/components/artifact-document.ts)

## Allowed files

- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{artifacts,charts}.rs`
- `apps/desktop/src/export.rs`
- `apps/desktop/src/lib.rs`
- `apps/desktop/tests/artifact_export.rs`

No automatic opening of exported content or executing scripts.

## Work

1. Use a save dialog and worker writes for CSV, chart JSON, SVG and HTML source. Sanitize suggested names and honor export flags. Keep overwrites under the user’s control.
2. Render supported static SVG with bounded input. Reject active or externally referenced content and fall back to source when safe handling is uncertain. Keep copy available.

## Acceptance

Add the following cases to the `artifact_export` integration target. Test cancel, invalid filename, write failure, CSV disabled, exact saved bytes, malformed SVG and external resources. Check a local SVG renders without network traffic. Register `svg` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test artifact_export
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene svg --snap "apps/desktop/target/svg.png" --tree "apps/desktop/target/svg.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 08.04 in the tracker and stop.
