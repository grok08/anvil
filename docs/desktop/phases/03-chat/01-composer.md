# 03.01 · Edit and persist scoped drafts

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [02.05](../../phases/02-shell/05-timeline.md)

## Read first

[Desktop architecture](../../ARCHITECTURE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [Composer.tsx](../../../../apps/web/src/components/Composer.tsx) · [composer.ts](../../../../apps/web/src/lib/composer.ts) · [drafts.ts](../../../../apps/web/src/lib/drafts.ts) · [drafts.test.ts](../../../../apps/web/test/drafts.test.ts) · [composer.test.ts](../../../../apps/web/test/composer.test.ts)

## Allowed files

- `apps/desktop/src/{app,worker,lib,drafts,scenes}.rs`
- `apps/desktop/src/views/{composer,timeline}.rs`
- `apps/desktop/tests/composer.rs`

No HTTP send, attachments or secrets in storage.

## Work

1. Mount TextArea, Verify and submit intent. Respect preedit, plain Enter, Shift+Enter and empty input. Honor starter focus. Key draft storage by server and conversation or new-chat project.
2. Save local drafts off-thread in the app data directory. Remove empty entries, handle corrupt files and preserve newer edits made during submission. Keep incognito drafts in memory.

## Acceptance

Add the following cases to the `composer` integration target. Test keyboard and IME paths, a multiline draft, relaunch, two projects, per-thread isolation, incognito and stale acknowledgements. Submit emits a single intent with the selected settings. Register `composer` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test composer
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene composer --snap "apps/desktop/target/composer.png" --tree "apps/desktop/target/composer.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 03.01 in the tracker and stop.
