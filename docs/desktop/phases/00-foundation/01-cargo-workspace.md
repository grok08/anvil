# 00.01 · Pin the Cargo workspace

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — None

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [Repository architecture](../../../../docs/ARCHITECTURE.md) · [package.json](../../../../package.json)

## Allowed files

- `apps/desktop/Cargo.toml`
- `apps/desktop/Cargo.lock`
- `apps/desktop/rust-toolchain.toml`
- `apps/desktop/src/main.rs`
- `apps/desktop/crates/anvil-client/Cargo.toml`
- `apps/desktop/crates/anvil-client/src/lib.rs`
- `.gitignore`

No widgets, HTTP logic, machine-specific Cargo paths or Bun manifest.

## Work

1. Capture `bun pm ls`, `bun test` and `bun run typecheck` on the starting tree. Create an isolated 2024 workspace with root package `anvil-desktop` and member `anvil-client`. Give both minimal compilable entry points and forbid unsafe code in the client. Ignore only the desktop target directory.
2. Pin the toolchain, features and four overrides from the Rune reference. Keep GPU dependencies in the root. Configure the dev and release-quick profiles, root path dependency and lockfile. Record a clean target build duration, toolchain and cache state.

## Acceptance

Both packages build with the lockfile. Cargo reports zero unused patches and the client tree excludes Rune and GPU crates. Compare `bun pm ls` before and after. Bun must discover the same workspaces.

## Verify from the repository root

```powershell
cargo +1.99.1 build --manifest-path apps/desktop/Cargo.toml --workspace
cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml --locked --workspace
cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client
bun test
bun run typecheck
```

Record the workspace graph, build timing and baseline results or a blocker for 00.01 in the tracker and stop.
