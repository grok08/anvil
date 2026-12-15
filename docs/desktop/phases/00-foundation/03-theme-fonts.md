# 00.03 · Load the Anvil palette and OpenMono

[Workflow](../../README.md) · [Status and reviews](../../PROGRESS.md) · Direct dependencies — [00.02](../../phases/00-foundation/02-minimal-window.md)

## Read first

[RUNE_REFERENCE.md](../../RUNE_REFERENCE.md) · [UI_SPEC.md](../../UI_SPEC.md) · [index.css](../../../../apps/web/src/styles/index.css) · [OFL.txt](../../../../apps/web/public/fonts/openmono-1.001/OFL.txt)

## Allowed files

- `apps/desktop/src/theme.rs`
- `apps/desktop/src/app.rs`
- `apps/desktop/src/lib.rs`
- `apps/desktop/src/scenes.rs`
- `apps/desktop/tests/theme_fonts.rs`

No font downloads, asset edits or preferences storage.

## Work

1. Define a single AnvilKit mapping for both palettes. Use system sans and the bundled regular, bold and italic WOFF2 faces with their license. Keep a fallback for missing faces.
2. Add a reversible theme toggle, a labeled code sample and a `theme-dark` scene. Compare glyph coverage and scale in a live window.

## Acceptance

Add the following cases to the `theme_fonts` integration target. Decode each face, verify distinct foreground and background tokens in both modes and test fallback. Check code, non-ASCII text and focus at two display scales. Register `theme-dark` in the scene list and inspect its capture and tree against these cases.

## Verify from the repository root

```powershell
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test theme_fonts
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene theme-dark --snap "apps/desktop/target/theme-dark.png" --tree "apps/desktop/target/theme-dark.json" --settle
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop
```

Require a nonzero test count. Mark unverified required checks as blocked. Record evidence or a blocker for 00.03 in the tracker and stop.
