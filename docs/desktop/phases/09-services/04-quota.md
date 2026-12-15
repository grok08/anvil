# 09.04 · Show provider usage and resets

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [09.03](../../phases/09-services/03-copilot.md), [02.04](../../phases/02-shell/04-model-picker.md)

## Read first

[PROTOCOL.md](../../PROTOCOL.md) · [UI_SPEC.md](../../UI_SPEC.md) · [TopBar.tsx](../../../../apps/web/src/components/TopBar.tsx) · [client.ts](../../../../apps/web/src/api/client.ts) · [app.ts](../../../../apps/server/src/app.ts)

## Allowed files

- `apps/desktop/src/{app,worker,scenes}.rs`
- `apps/desktop/src/views/{topbar,dialogs/mod,dialogs/settings}.rs`
- `apps/desktop/tests/quota.rs`

No direct provider requests, invented meters or recurring quota jobs.

## Work

1. Request quota through the existing models endpoint when settings need it. Show rolling, weekly and monthly usage, rate limits and reset times. Keep normal startup independent of provider usage.
2. Render missing quota as unavailable. Refresh intentionally after provider changes and preserve valid model selection. Expose a non-color indication of the limit.

## Acceptance

Add the following cases to the `quota` integration target. Test null, 0 and 100 percent, rate-limited, stale response, invalid time and refresh error. Check settings never issues an idle polling loop. Register `quota` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test quota
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene quota --snap "apps/desktop/target/quota.png" --tree "apps/desktop/target/quota.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 09.04 in the tracker and stop.
