# 11.04 · Produce a local Windows distribution

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [11.03](../../phases/11-release/03-server-lifecycle.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [Repository architecture](../../../../docs/ARCHITECTURE.md) · [package.json](../../../../package.json) · [index.ts](../../../../apps/server/src/index.ts) · [OFL.txt](../../../../apps/web/public/fonts/openmono-1.001/OFL.txt)

## Allowed files

- `apps/desktop/packaging/windows/`
- `apps/desktop/reports/packaging.md`
- `apps/desktop/Cargo.toml`
- `apps/desktop/tests/windows_package.rs`

No publishing, signing with private credentials, changes to backend sources or bundling local data.

## Work

1. Prepare a reproducible local Windows build using a release profile. Bundle the native app, backend runtime or compiled sidecar, required runtime assets, font licenses and notices. Document optional external tools and user configuration.
2. Exercise the actual shipped backend including skill discovery, persistence and uploads in an isolated directory. Produce a local installer with user data separate from application files. Inventory contents for secrets and dev-only files.

## Acceptance

Add the following cases to the `windows_package` integration target. Run the package test and record the actual packaging command, sizes and prerequisites. In a clean Windows environment launch without global Bun or Rust. Confirm the bundled server passes health checks and can create and reopen a thread. Exercise one streamed turn with the desktop pointed at the isolated fixture server.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test windows_package
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 build --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --profile release-quick
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 11.04 in the tracker and stop.
