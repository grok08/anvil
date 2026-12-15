# 10.02 · Restore or adopt a comparison result

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [10.01](../../phases/10-polish/01-comparison.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [Desktop architecture](../../ARCHITECTURE.md) · [ModelComparison.tsx](../../../../apps/web/src/components/ModelComparison.tsx) · [dag.ts](../../../../apps/web/src/state/dag.ts) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,turn,scenes}.rs`
- `apps/desktop/src/views/dialogs/compare.rs`
- `apps/desktop/tests/adopt_result.rs`

No deleting losing candidates or reverting a newer unrelated selection.

## Work

1. Reconcile the saved snapshot after candidate completion. Restore the original active leaf unless the user adopts a successful candidate. Use revert and preserve both branches.
2. Handle close during a stream with targeted interruption. Wait for reconciliation before allowing a conflicting action. Reject stale replies after switching threads.

## Acceptance

Add the following cases to the `adopt_result` integration target. Test keep, adopt, failed restore, close, retry and thread switch during completion. Reopen and confirm the chosen branch and original are both available. Register `adopt` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test adopt_result
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene adopt --snap "apps/desktop/target/adopt.png" --tree "apps/desktop/target/adopt.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 10.02 in the tracker and stop.
