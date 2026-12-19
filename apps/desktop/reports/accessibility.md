# Anvil Desktop accessibility report (task 11.02)

**Date:** 2026-12-19
**Task:** [11.02 · Verify keyboard and assistive access](../../../docs/desktop/phases/11-release/02-accessibility.md)
**Scope:** Desktop keyboard and assistive-access verification and local fixes only. No dependency, lockfile, server, web-client, credential, publication or commit changes were made. Existing 11.01 timeline/performance work, tests, docs and generated evidence were preserved.

## Result

The desktop shell was audited for names, roles, focus order/visibility, Escape handling, modal containment, disabled/hidden control skipping, reduced motion, contrast, non-color status and long-chat virtualized accessibility. Two real access defects were fixed locally:

1. **Memory mode menu keyboard focus order** (`apps/desktop/src/views/topbar.rs`): pressing Enter/Space on the memory-mode trigger opened the menu but left focus on the trigger, so the next Tab moved through the rest of the top bar before reaching the menu options. Opening now moves focus to the selected option (matching the model picker pattern), Tab/Shift+Tab traverse the option buttons, and Escape closes the menu and restores focus to the trigger.
2. **Compact 440–519 px top-bar model label** (`apps/desktop/src/views/topbar.rs`): at 480 px the single-row top bar squeezed the model trigger until its title, provider and default badge rendered as unreadable fragments (`D... O. S...`). The 440–519 px band now shows a readable condensed model identity (`Deepseek`) without cutting text while retaining the full model name, provider, request ID and server-default state in the accessible name/description. The existing 480 px single-row top-bar regression contract remains intact.

Audited areas that already behaved correctly were locked down with new integration tests rather than changed: keyboard-only send/steer/approval/export, source drawer navigation and focus restoration, quick-switcher modal trapping/inert background/Escape focus return, disabled and closed-control skipping, visible names, long-chat feed positions/reachability, compact/wide light/dark layout at 100% and 120% zoom, WCAG contrast, reduced-motion keyboard transitions and non-color statuses.

## Fixture, scene and tests

- **Fixtures:** `apps/desktop/tests/fixtures/accessibility/answer.md` (cited saved answer), `artifact.html` (completed inert HTML artifact for export), `README.md` (fixture notes). All data is deterministic and synthetic.
- **Scene:** `accessibility` registered in `scenes::SCENES` and `app_spec().scenes`. It includes a selected conversation, saved answer with citation/source drawer open, exportable HTML artifact, live running turn with partial work/answer and pending approval, enabled steering draft and Stop/Steer composer controls; isolated from network and persistence and preserves runtime/math handles.
- **Integration target:** `apps/desktop/tests/accessibility.rs` (14 tests, all passing; see commands below).

## Scenario results (integration target)

| Area | Result | Evidence |
| --- | --- | --- |
| Scene registration/determinism/isolation | Pass | Registered in both scene lists; zero transport calls; no draft repository; stable `a11y_json()` and `accessibility_json()` across repeat runs; light/dark keys equal; expected labels/roles/keys present. |
| Keyboard-only send | Pass | Tab reaches `Message composer`; empty Send is disabled, unfocusable and skipped by Tab; visible label `Send` and accessible name `Send message`; typing via keyboard enables Send; Enter emits one submit intent with expected prompt/thread/model; startup-suppressed fixture stays offline. |
| Keyboard-only steer | Pass | Streaming fixture exposes `Send steering input` and enabled `Stop generating`; empty Steer is skipped; Tab reaches Stop/Verify; typing and Enter emits one steer intent targeting `turn-keyboard-steer-live` and no submit intent. |
| Keyboard-only approval | Pass | Tab reaches enabled `Approve` with painted focus ring; Enter posts exactly one `ResolveToolApprovalRequest{Approve}`; pending buttons become disabled/unfocusable and are skipped by Tab; named focus moves/remains on a valid visible control; gate release removes the card and clears pending state. |
| Source drawer navigation/focus return | Pass | Closed drawer exposes no panel/Close/Open controls; Tab to citation link, Enter opens drawer; Tab order moves toggle → Close → Open source; Shift+Tab reverses; Escape and Close restore focus to the citation; opening from the toggle restores focus to the toggle; no OS opener call. |
| Keyboard-only export | Pass | Tab reaches `Export .html` with visible focus ring; Enter opens the real Rune save-dialog request; resolving a path with an existing file shows alert `already exists. Overwrite it?`; Tab reaches Cancel/Overwrite; Cancel unmounts confirmation and returns focus to Export; confirming overwrites with exact HTML bytes via worker writer; status role announces exported filename; focus stays on Export; no OS opener or network call. |
| Quick-switcher modal containment | Pass | Ctrl+K from composer opens dialog with focus in Search; background is inert/unfocusable and hidden from the accessibility tree/`a11y_json`; 12 Tab and 12 Shift+Tab presses stay inside the dialog and visit Search/Close only; Down selects option with `Selected conversation` description; Escape/Enter close, remove dialog roles and restore visible focus to `Message composer`; native accessibility tree includes composer after close (Rune's web DOM mirror intentionally omits the actively focused field). |
| Disabled/hidden skipping and names | Pass | 40 consecutive Tab stops in the accessibility scene are all focusable, enabled, non-inert, opacity > 0, non-zero rect, named, keyboard-visible focus; absent reconciliation retry is not a tab stop. Closed overlays/drawers are unmounted; visible names/descriptions/statuses checked for top-bar controls, composer, sources, approval, artifact/HTML handoff. |
| Memory mode keyboard focus (fix) | Pass | Opening via Enter focuses selected `memory-mode-option-full` with visible focus; Tab/Shift+Tab move between option buttons; Escape closes and restores `memory-mode-trigger`; offline. |
| Long-chat virtualized accessibility | Pass | 1,000-turn `long-chat` scene mounts <80 saved rows; feed role `Conversation turns`, `setSize:1000`, mounted `position:1000`, article role; Tab reaches mounted tail `Copy answer` with visible focus/name; deep jump to turn 100 mounts the row and retains `setSize:1000`/`position:100`; zero overflow/duplicate keys. |
| Layouts, focus order and visibility | Pass | 1024×720, 720×640 and 480×720 at 100% and 120% zoom in light and dark (12 combinations): zero overflow/duplicate keys; zoom matches preference; top-bar/composer controls inside logical viewport; 60 Tab stops per layout are enabled/unhidden/named/focus-visible with non-clipped visible rects; light/dark order identical; at 480 px suppressed-sidebar row/actions/New chat never receive focus; compact model title `Deepseek` is un-cut and full model name remains accessible. |
| Reduced motion | Pass | `set_system_reduced_motion(true)`: settled scene has no animations/revealing; 12 frames after keyboard theme toggle and after modal open/close show `animating() == false`, no revealing elements; focus stays visible/restored; offline. CLI `--prefer reduce-motion` capture tree records `reduced_motion: true`, `animating: false`. |
| Contrast | Pass | Token pairs in both themes all ≥4.5:1 for text (minimum light `muted_foreground/muted` 5.04:1; minimum dark `brand_foreground/brand_fill` 5.45:1) and focus ring pairs ≥3:1 (minimum light `ring/surface_sunken` 4.87:1; dark `ring/card` 5.27:1). Rendered composer note and approval heading colors also pass against their card surfaces, and focused button focus rings are painted with theme focus color. |
| Non-color status | Pass | Visible text/labels/descriptions include `Selected`, `Running`, `Awaiting approval`, `Approval required`, `Approve`, `Always allow in thread`, `Deny`, `Completed`, `Complete`, `Responding`, `Turn running…`, `Cited`, `Verify: Off`, `Sources used in this answer`, `Open in Browser is unavailable`, composer streaming status and connection status; status/live roles retained in native tree. |

## Scene capture/tree inspection

Command (repository root, exit `0`):

```powershell
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop -- --scene accessibility --snap "apps/desktop/target/accessibility.png" --tree "apps/desktop/target/accessibility.json" --settle
```

Observed: `1 frames at 60 fps`, gpu init `111.7 ms`, first frame `135.75 ms`, `944 instances`, `196 layout nodes`, `901 glyphs`, `animating frames 0`, `over budget 0 of 0`.

`apps/desktop/target/accessibility.json`: `title: "Anvil"`, viewport `[1024, 720]`, `warnings: []`, `197` elements, native accessibility tree contains 19 distinct roles (including `window`, `region`, `button`, `label`, `status`, `switch`, `navigation`, `heading`, `scroll-view`, `list`, `splitter`, `toolbar`, `main`, `feed`, `article`, `link`, `multiline-text-input`), feed set size/positions and keyed controls for composer, steering, approval card/actions, source drawer toggle/panel/close/open, and artifact export. `timeline-composer-note` remains `role: status` with full prompt text at 1024 width.

Inspected captures:
- `apps/desktop/target/accessibility.png` (198,907 bytes, light 1024×720): top bar model/provider/default, Memory/Memory on/MCP/Copilot/Usage/Connected/Theme: Light; sidebar selected `Accessibility review` with `Anvil · Selected · Running · Awaiting ap…` (existing rail truncation; full status in accessible label); source row 1 with visible `Cited`, title/domain/snippet and `Open source`; completed answer action row; live work/answer and approval card (`Approval required`, reason, literal args, Approve/Always allow in thread/Deny); composer draft, Attach, Verify: Off, streaming hint, Stop/Steer. The saved answer/artifact/export controls are mounted above the bottom-anchored viewport and present in the tree; default capture shows the lower conversation/composer region.
- `apps/desktop/target/accessibility-dark.png` (199,767 bytes; scripted theme toggle at 0.4 s, `Theme: Dark`, 25 frames, `943 instances`, warnings 0): readable dark surfaces/contrast; approval actions and composer controls remain visible; `animating: true` only at the scripted theme-toggle capture moment (transition not settled).
- `apps/desktop/target/accessibility-compact.png` (131,097 bytes, 480×720 light; `192` elements, warnings 0): condensed model trigger visibly reads `Deepseek` un-cut; all top-bar controls remain in one row without overlap/overflow; approval card wraps args; composer/Stop/Steer remain visible. Composer streaming note truncates visually at the end in the narrow row (`Anvil is responding. Type to steer it…`) while its full status text remains in the accessibility tree and the controls keep visible labels.
- `apps/desktop/target/accessibility-compact-dark.png` (130,598 bytes, 480×720 dark with `--prefer reduce-motion`; `192` elements, warnings 0): `Theme: Dark`, `reduced_motion: true`, `animating: false` at settled capture; readable contrast.

## Live Windows UI Automation check

Method: PowerShell 5.1 with `UIAutomationClient` and `UIAutomationTypes` (`AutomationElement.FromHandle` on the `Anvil` window of the isolated `--scene accessibility` process only; no global desktop tree enumeration, no other app interaction, no settings changes, no personal data). Probe script/out come from the ignored target workspace (`apps/desktop/target/accessibility-uia.ps1`, `apps/desktop/target/accessibility-uia.json`).

Result: window found (`title: "Anvil"`, class `RuneWindow`, visible), live UIA tree returned 153 descendants before and after interaction: 36 buttons, 38 text, 10 status bars, 1 edit (`Message composer`, enabled, keyboard-focusable, not offscreen), 1 hyperlink, lists/groups/separators/toolbar. Zero buttons with an empty name. Required names present: full model trigger, Approve/Always allow in thread/Deny (all enabled/keyboard-focusable/not offscreen), Send steering input, Stop generating, Message composer (Edit), 1 source, Close sources, Open source 1: Desktop Accessibility Checklist, Export .html, theme switch, Memory, Memory mode, MCP, Copilot, Usage, Connection: Connected, Turn verification on, Attach files; `Close quick switcher`/modal absent. The theme switch exposed `Toggle` pattern; invoking `Toggle` through UIA changed the live accessible name to `Toggle dark theme (Theme: Dark)` (`theme_toggle_invoked: true`, `theme_dark_name_after_toggle: true`). Posting `WM_CLOSE` to the owned window exited cleanly with code `0`; no `anvil-desktop` process remained.

This confirms the real Windows accessibility provider/tree/action path, not only headless metadata. It is still not a screen-reader speech test.

## Commands and results (repository root)

All Rust commands used `+1.99.1`, `--locked` where applicable and `-j 1`.

| Command | Exit | Result |
| --- | --- | --- |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test accessibility` | 0 | **14 passed, 0 failed, 0 ignored** |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | 0 | Clean |
| `cargo +1.99.1 run ... -- --scene accessibility --snap "apps/desktop/target/accessibility.png" --tree "apps/desktop/target/accessibility.json" --settle` | 0 | Capture/tree inspected (above) |
| `cargo +1.99.1 test ... --locked -j 1 -p anvil-desktop --test performance` | 0 | **9 passed, 0 failed** (long-chat/performance regressions green) |
| `cargo +1.99.1 test ... --locked -j 1 -p anvil-desktop --test memory_mode` | 0 | **8 passed, 0 failed** (after memory-menu focus fix) |
| `cargo +1.99.1 test ... --locked -j 1 -p anvil-desktop --test model_picker` | 0 | **8 passed, 0 failed** |
| `cargo +1.99.1 test ... --locked -j 1 -p anvil-desktop --test copilot` | 0 | **25 passed, 0 failed** (includes 480 px one-row topbar invariant) |
| `cargo +1.99.1 test ... --locked -j 1 -p anvil-desktop --test preferences` | 0 | **14 passed, 0 failed** (layout/zoom regression) |
| `cargo +1.99.1 test ... --locked --workspace -j 1 --no-fail-fast -- --quiet` | 0 | **635 passed, 0 failed, 0 ignored** (`anvil-client` 111 + `anvil-desktop` 524, including `accessibility` 14 and `performance` 9) |
| Live UIA probe (`powershell -NoProfile -ExecutionPolicy Bypass -File apps/desktop/target/accessibility-uia.ps1`) | 0 | 153 live UIA descendants; TogglePattern theme update verified; clean `WM_CLOSE` exit 0 |
| `git diff --check` | 0 | Clean (existing Git LF/CRLF notices only) |

## Manual gaps and limitations for review before packaging

1. **Live screen reader speech is unverified.** No Narrator, NVDA or other screen reader was launched or configured, to avoid disrupting the user's desktop, interacting with other apps, changing system/user settings or exposing unrelated content. The UIA tree/patterns and accessible status/live roles support screen-reader usability, but actual speech output, verbosity, focus announcement and streaming announcement cadence must be manually checked with a screen reader in an isolated session before packaging/release.
2. **Live keyboard injection into the Win32 window was not used.** Keyboard-only flows (send, steer, approval, source drawer, export, Tab/Shift+Tab, Escape, modal containment) were exercised with deterministic Rune key events in the headless runtime; the live window check verified the real Windows UIA tree and a UIA Toggle action. Physical keyboard/drag/drop and real OS save-dialog interaction on a packaged build remain manual checks.
3. **Rune web-mirror nuance (framework behavior, not a defect in Anvil):** `Runtime::a11y_json()` intentionally omits the actively focused text field from the web DOM mirror so the bridge's active field is the sole textbox. The native `Runtime::accessibility_json()`/Windows UIA tree retains `Message composer` before and after modal dismissal; tests assert the correct tree/mirror expectations.
4. **Compact visual truncation:** At 480 px the composer streaming note ends with an ellipsis and the sidebar status line truncates `Awaiting ap…`; full text/status remains in the accessibility name/status node and the action controls remain visible. Top-bar model identity is no longer fragmented after the compact-label fix.
5. **Reduced motion scope:** Rune transitions/modal/theme changes snap under reduced-motion in headless keyboard verification and the reduced-motion capture tree reports `reduced_motion: true`, `animating: false`; Anvil's scheduler still paces streamed answer text as content progress (not decorative animation). No framework patch was made.

## Remaining checks

- Phase 11 remains unapproved; `11.03` was not started.
- Manual screen-reader pass (and packaged-window keyboard/OS-dialog smoke check) should be completed before packaging/release sign-off.
- No release, publication, commits, credentials, external accounts, paid services or user-data access were performed.
