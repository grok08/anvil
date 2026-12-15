# 11.02 · Verify keyboard and assistive access

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [11.01](../../phases/11-release/01-performance.md)

## Read first

[UI_SPEC.md](../../UI_SPEC.md) · [RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_AUDIT_AND_DESIGN_PLAN.md](../../../../docs/UI_AUDIT_AND_DESIGN_PLAN.md)

## Allowed files

- `apps/desktop/src/{app,theme,shortcuts,scenes}.rs`
- `apps/desktop/src/views/`
- `apps/desktop/tests/fixtures/accessibility/`
- `apps/desktop/reports/accessibility.md`
- `apps/desktop/tests/accessibility.rs`

No broad redesign, new features or modifications to web.

## Work

1. Audit names, roles, focus order, escape, modal trapping, reduced motion, contrast and non-color states. Exercise keyboard-only send, steer, approval, source navigation and export.
2. Fix identified access defects locally. Verify compact and wide layouts at default and enlarged text scale and check the live Windows accessibility tree and screen reader behavior.

## Acceptance

Add the following cases to the `accessibility` integration target. Record each scenario and result. Assert focus return, visible labels, keyboard actions and no hidden controls receiving focus. Document any manual gap for review before packaging. Register `accessibility` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test accessibility
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene accessibility --snap "apps/desktop/target/accessibility.png" --tree "apps/desktop/target/accessibility.json" --settle
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 11.02 in the tracker and stop.
