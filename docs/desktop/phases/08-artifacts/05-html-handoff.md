# 08.05 · Provide a safe HTML preview path

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [08.04](../../phases/08-artifacts/04-artifact-export.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [ArtifactCard.tsx](../../../../apps/web/src/components/ArtifactCard.tsx) · [artifact-document.ts](../../../../apps/web/src/components/artifact-document.ts) · [artifact.test.ts](../../../../apps/web/test/artifact.test.ts)

## Allowed files

- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/artifacts.rs`
- `apps/desktop/src/export.rs`
- `apps/desktop/tests/html_handoff.rs`

No embedded web engine, new server route or unsandboxed preview.

## Work

1. Offer inert highlighted source and explicit HTML export. For Open in Browser use the existing web client’s sandboxed preview only if it can target the saved artifact reliably. Otherwise expose the source and export fallback with a clear explanation.
2. Document the available outcome in review evidence. Reuse the web isolation policy for any approved preview. Keep model HTML out of the Anvil origin and avoid launching raw temporary files.

## Acceptance

Add the following cases to the `html_handoff` integration target. Use benign fixtures with inline scripts, malformed heads and external references. Verify no script runs in desktop, no unrequested browser or network activity and no enabled dead action. Confirm the fallback works offline. Register `html` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test html_handoff
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene html --snap "apps/desktop/target/html.png" --tree "apps/desktop/target/html.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 08.05 in the tracker and stop.
