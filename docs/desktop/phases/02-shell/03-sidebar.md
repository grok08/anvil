# 02.03 · Group and select conversations

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [02.02](../../phases/02-shell/02-startup.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [Desktop architecture](../../ARCHITECTURE.md) · [Sidebar.tsx](../../../../apps/web/src/components/Sidebar.tsx) · [thread-groups.ts](../../../../apps/web/src/lib/thread-groups.ts) · [thread-groups.test.ts](../../../../apps/web/test/thread-groups.test.ts) · [App.tsx](../../../../apps/web/src/App.tsx)

## Allowed files

- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{mod,sidebar}.rs`
- `apps/desktop/tests/sidebar.rs`

No project mutations, rename or branch controls.

## Work

1. Render the collapsible rail with the web recency groups, project filter, selection and per-thread running indicator. Use stable thread IDs and an injected local date. Isolate timestamp parsing and local calendar conversion in a small helper.
2. Fetch a snapshot on selection and keep a local empty chat until first send. Keep the current project and draft identity consistent when switching.

## Acceptance

Add the following cases to the `sidebar` integration target. Test drafts first, day boundaries, invalid updated time, empty filter, collapse and delayed A after selecting B. The highlighted row and visible data both belong to B. Register `sidebar` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test sidebar
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene sidebar --snap "apps/desktop/target/sidebar.png" --tree "apps/desktop/target/sidebar.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 02.03 in the tracker and stop.
