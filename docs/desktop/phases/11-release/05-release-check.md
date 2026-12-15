# 11.05 · Qualify the Windows build for handoff

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [11.04](../../phases/11-release/04-windows-package.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [PROTOCOL.md](../../PROTOCOL.md) · [UI_AUDIT_AND_DESIGN_PLAN.md](../../../../docs/UI_AUDIT_AND_DESIGN_PLAN.md) · [PRODUCT_ROADMAP_V2.md](../../../../docs/PRODUCT_ROADMAP_V2.md)

## Allowed files

- `apps/desktop/packaging/windows/`
- `apps/desktop/reports/release.md`
- `apps/desktop/tests/fixtures/release/`
- `apps/desktop/tests/release_check.rs`

No publication, deployment or removal of user data.

## Work

1. Run the full phase review suite and exercise clean install, upgrade, offline start, reconnect, long turn, approval, memory, files, comparison, export and uninstall in a disposable Windows environment.
2. Record package version, revision, checksums, observed limitations and reproduction steps. Verify data preservation, no orphan child, external server survival and working rollback. Return failures to the owning task.

## Acceptance

Add the following cases to the `release_check` integration target. Check the installed app against the web parity list, with explicit math, chart and HTML outcomes. Review evidence for every phase and require a release decision before distribution.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test release_check
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 11.05 in the tracker and stop.
