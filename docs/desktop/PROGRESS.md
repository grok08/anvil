# Desktop progress

This is the only task status register. [Workflow](README.md) · [Master plan](../RUNE_DESKTOP_PLAN.md)

Pick the lowest eligible pending ID in the first unapproved phase. Earlier phase reviews must be approved even when a task lists only direct technical prerequisites. A dash means no dependency or no evidence. The feasibility experiment earns no task credit.

## Tasks

| ID | Task | Depends on | Status | Evidence or blocker |
| --- | --- | --- | --- | --- |
| 00.01 | [Pin the Cargo workspace](phases/00-foundation/01-cargo-workspace.md) | - | done | [2026-12-15 evidence](#0001) — clean build 6m 02s (363.37s), 0 unused patches, `anvil-client` tree isolated, Bun workspaces unchanged |
| 00.02 | [Open a deterministic native window](phases/00-foundation/02-minimal-window.md) | 00.01 | done | [2026-12-15 evidence](#0002) — Rune pin bumped to `aa81e3a` + `[profile.dev.package.rune] opt-level = 2`; `5/5` tests, clippy/fmt, `anvil-client` isolation, `--snap`/`--tree`, and live `"Anvil"` Win32 window open & clean `WM_CLOSE` exit (exit 0) all verified |
| 00.03 | [Load the Anvil palette and OpenMono](phases/00-foundation/03-theme-fonts.md) | 00.02 | done | [Task evidence](#0003) and [final review](#phase-00-approval). OpenMono registration, decoder fallback and theme switching passed all six font tests. |
| 00.04 | [Decide whether the renderer is viable](phases/00-foundation/04-rendering-probe.md) | 00.03 | done | [Task evidence](#0004) and [final review](#phase-00-approval). Seven rendering tests passed, including cold-start math and independent pointer and keyboard input. |
| 01.01 | [Define the shared wire types](phases/01-client/01-protocol-core.md) | 00.01 | pending | - |
| 01.02 | [Decode the complete turn event union](phases/01-client/02-turn-events.md) | 01.01 | pending | - |
| 01.03 | [Validate snapshots against Zod and Rust](phases/01-client/03-snapshot-contracts.md) | 01.02 | pending | - |
| 01.04 | [Frame server-sent events correctly](phases/01-client/04-sse-parser.md) | 01.02 | pending | - |
| 01.05 | [Implement basic REST operations](phases/01-client/05-rest-client.md) | 01.03 | pending | - |
| 01.06 | [Open and control turn streams](phases/01-client/06-turn-transport.md) | 01.04, 01.05 | pending | - |
| 02.01 | [Connect workers to the UI thread](phases/02-shell/01-app-runtime.md) | 00.04, 01.06 | pending | - |
| 02.02 | [Load the local catalog and threads](phases/02-shell/02-startup.md) | 02.01 | pending | - |
| 02.03 | [Group and select conversations](phases/02-shell/03-sidebar.md) | 02.02 | pending | - |
| 02.04 | [Select a model from the catalog](phases/02-shell/04-model-picker.md) | 02.02 | pending | - |
| 02.05 | [Show the selected conversation](phases/02-shell/05-timeline.md) | 02.03, 02.04 | pending | - |
| 03.01 | [Edit and persist scoped drafts](phases/03-chat/01-composer.md) | 02.05 | pending | - |
| 03.02 | [Pace streamed output with one clock](phases/03-chat/02-scheduler.md) | 02.01 | pending | - |
| 03.03 | [Reduce events into live per-thread state](phases/03-chat/03-turn-state.md) | 03.02, 01.06 | pending | - |
| 03.04 | [Stream the first answer into the timeline](phases/03-chat/04-send-turn.md) | 03.01, 03.03 | pending | - |
| 03.05 | [Steer and interrupt a running turn](phases/03-chat/05-steer-stop.md) | 03.04 | pending | - |
| 03.06 | [Resolve tool approvals inside chat](phases/03-chat/06-approvals.md) | 03.04 | pending | - |
| 03.07 | [Prove recovery against the Anvil server](phases/03-chat/07-chat-integration.md) | 03.05, 03.06 | pending | - |
| 04.01 | [Render streaming and saved Markdown](phases/04-answers/01-markdown.md) | 03.07 | pending | - |
| 04.02 | [Convert validated citations to local links](phases/04-answers/02-citation-parser.md) | 01.03, 04.01 | pending | - |
| 04.03 | [Open the correct source from a citation](phases/04-answers/03-sources.md) | 04.02 | pending | - |
| 04.04 | [Summarize and expand the work behind an answer](phases/04-answers/04-work-timeline.md) | 03.07, 04.01 | pending | - |
| 04.05 | [Finish the answer action row](phases/04-answers/05-answer-actions.md) | 04.03, 04.04 | pending | - |
| 05.01 | [Compute branches from the saved thread](phases/05-history/01-dag.md) | 01.03, 02.05 | pending | - |
| 05.02 | [Switch siblings and start a branch](phases/05-history/02-branch-switch.md) | 05.01, 04.05 | pending | - |
| 05.03 | [Fork a conversation into a new thread](phases/05-history/03-fork.md) | 05.02 | pending | - |
| 05.04 | [Rename and delete threads safely](phases/05-history/04-thread-management.md) | 05.03, 02.03 | pending | - |
| 06.01 | [Manage projects and thread membership](phases/06-memory/01-projects.md) | 05.04 | pending | - |
| 06.02 | [Select the active thread’s memory mode](phases/06-memory/02-memory-mode.md) | 06.01 | pending | - |
| 06.03 | [Inspect applied memory in context](phases/06-memory/03-memory-inspector.md) | 06.02, 04.05 | pending | - |
| 06.04 | [Edit the profile and temporal facts](phases/06-memory/04-profile-facts.md) | 06.03 | pending | - |
| 06.05 | [Manage episodes and memory feedback](phases/06-memory/05-memory-feedback.md) | 06.04 | pending | - |
| 07.01 | [Upload and retrieve attachment bytes](phases/07-attachments/01-attachment-transport.md) | 01.06, 06.05 | pending | - |
| 07.02 | [Accept files from the picker and drop target](phases/07-attachments/02-file-input.md) | 07.01 | pending | - |
| 07.03 | [Manage attachment chips and removal](phases/07-attachments/03-staging.md) | 07.02 | pending | - |
| 07.04 | [Send files with a prompt or steer](phases/07-attachments/04-attachment-send.md) | 07.03, 03.05 | pending | - |
| 08.01 | [Normalize chart data and CSV](phases/08-artifacts/01-chart-data.md) | 01.03, 07.04 | pending | - |
| 08.02 | [Present completed artifacts consistently](phases/08-artifacts/02-artifact-cards.md) | 08.01, 04.05 | pending | - |
| 08.03 | [Display native charts and sortable tables](phases/08-artifacts/03-chart-views.md) | 08.02 | pending | - |
| 08.04 | [Export artifacts and preview safe SVG](phases/08-artifacts/04-artifact-export.md) | 08.03 | pending | - |
| 08.05 | [Provide a safe HTML preview path](phases/08-artifacts/05-html-handoff.md) | 08.04 | pending | - |
| 09.01 | [List and reload MCP servers](phases/09-services/01-mcp-status.md) | 08.05, 03.06 | pending | - |
| 09.02 | [Change server availability and trust](phases/09-services/02-mcp-settings.md) | 09.01 | pending | - |
| 09.03 | [Connect and disconnect GitHub Copilot](phases/09-services/03-copilot.md) | 09.01 | pending | - |
| 09.04 | [Show provider usage and resets](phases/09-services/04-quota.md) | 09.03, 02.04 | pending | - |
| 10.01 | [Run a candidate against a saved answer](phases/10-polish/01-comparison.md) | 05.02, 09.04 | pending | - |
| 10.02 | [Restore or adopt a comparison result](phases/10-polish/02-adopt-result.md) | 10.01 | pending | - |
| 10.03 | [Navigate entirely by keyboard](phases/10-polish/03-shortcuts.md) | 10.02 | pending | - |
| 10.04 | [Persist appearance and server selection](phases/10-polish/04-preferences.md) | 10.03 | pending | - |
| 11.01 | [Measure and tune long conversations](phases/11-release/01-performance.md) | 10.04 | pending | - |
| 11.02 | [Verify keyboard and assistive access](phases/11-release/02-accessibility.md) | 11.01 | pending | - |
| 11.03 | [Supervise an optional local server](phases/11-release/03-server-lifecycle.md) | 11.02 | pending | - |
| 11.04 | [Produce a local Windows distribution](phases/11-release/04-windows-package.md) | 11.03 | pending | - |
| 11.05 | [Qualify the Windows build for handoff](phases/11-release/05-release-check.md) | 11.04 | pending | - |

## Phase reviews

Run the [common review checks](README.md#phase-review) and the scenario below. Only a reviewer changes the phase decision. Reopen a failed task by ID.

| Phase | Decision | Scenario | Evidence or blocker |
| --- | --- | --- | --- |
| 00 · Windows foundation | approved | Reproduce the pinned build and headless captures. Review font decoding, live text quality, math fallback and cold versus warm measurements before committing to Rune. | [2026-12-15 approval](#phase-00-approval) — continue with Rune on Windows. Task 01.01 is eligible. |
| 01 · Protocol and transport | pending | Check fixture validation in both languages, unknown events, truncated streams, a rejected steer and the absence of Rune in the client dependency tree. | - |
| 02 · Application shell | pending | Start offline, reconnect to a fixture server and switch A → B → A with delayed responses. Check scoped selection, focus, scrolling and idle wakeups. | - |
| 03 · Streaming chat | pending | Run a scripted local conversation through Anvil. Exercise steering success and conflict, stop, replacement, tool approval and thread switching. Verify the persisted final turn matches the view. | - |
| 04 · Answers and sources | pending | Follow two citations sharing a URL, copy a code block, inspect a work item and replay an unfinished equation. Check the same answer after reload. | - |
| 05 · History and branching | pending | Create sibling branches, switch to their latest leaves, fork and reopen both threads. Confirm the original history and drafts survived. | - |
| 06 · Projects and memory | pending | Switch between two projects and global memory, change mode, edit a fact and submit feedback. Check for stale data after each switch. | - |
| 07 · Attachments | pending | Upload via picker and drop, reject a steer, retry and reopen the committed turn. Confirm only unlinked uploads can be removed. | - |
| 08 · Charts and artifacts | pending | Verify the five chart choices, exported CSV, SVG fallback and untrusted HTML isolation. Match the approved preview behavior in the packaged client. | - |
| 09 · MCP and providers | pending | Use fake services to verify MCP trust changes, Copilot polling, cancellation, disconnect and absent quota. Inspect evidence for secrets. | - |
| 10 · Comparison and preferences | pending | Complete a keyboard-only comparison and adoption, change settings, relaunch and check focus and draft restoration. Review web parity and documented exceptions. | - |
| 11 · Performance and Windows packaging | pending | Review measured regressions and accessibility, then test a clean install on Windows without Bun on PATH. Confirm existing server ownership, offline recovery, upgrade and uninstall safety. | - |

## Evidence log

Append dated entries here when a cell is too short. Use the ID as the heading and link it from the row. Include changed paths, commands and exit codes, test counts, scene observations, remaining gaps and the next safe action. Keep transcripts, secrets and generated images out of Git.

### 00.01

- **Date:** 2026-12-15
- **Changed files:** `.gitignore` (`apps/desktop/target/`), `apps/desktop/rust-toolchain.toml`, `apps/desktop/Cargo.toml`, `apps/desktop/Cargo.lock` (306 `[[package]]` entries; 304 locked), `apps/desktop/src/main.rs`, `apps/desktop/crates/anvil-client/Cargo.toml`, `apps/desktop/crates/anvil-client/src/lib.rs` (`#![forbid(unsafe_code)]`).
- **Toolchain & cache state:** `rustc 1.99.1 (58cf8f9c3 2026-10-13)` (`x86_64-pc-windows-msvc`, LLVM 23.1.1), `cargo 1.99.1 (5f94df478 2026-08-27)`; clean `apps/desktop/target/`; no `RUSTC_WRAPPER`/`sccache` configured; pre-existing `~/.cargo/git/checkouts/rune-c9b805e9ed8a3730/0d8a953` cache present alongside crates.io index update.
- **Commands & results:**
  - Pre-edit baseline: `bun pm ls` (exit 0; 9 `@anvil/*` workspaces, 738 installed), `bun test` (exit 0; 162 pass, 0 fail, 1129 `expect()` calls across 20 files), `bun run typecheck` (exit 0 across all 9 workspaces).
  - `cargo +1.99.1 build --manifest-path apps/desktop/Cargo.toml --workspace` — exit 0 in 6m 02s (363.37s wall), zero unused-patch warnings.
  - `cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (4m 08s).
  - `cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client` — exit 0 (`anvil-client v0.1.0` only; excludes Rune and GPU crates); `--depth 1 -p anvil-desktop` shows `anvil-client`, `rune`, `rune-kit`.
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -- -D warnings` — exit 0 (1.27s).
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (16.43s; 0 tests in scaffold crates).
  - Post-edit Bun & Git checks: `bun pm ls` (exit 0; same 9 workspaces, 738 installed), `bun test` (exit 0; 161 pass, 1 skip [`DockerCodeSandbox lifecycle > runs real Python and TypeScript jobs in Docker with no network`], 0 fail, 1123 `expect()` calls across 20 files), `bun run typecheck` (exit 0 across all 9 workspaces), `git status --untracked-files=all --short apps/desktop` (confirms `apps/desktop/target/` ignored).
- **Remaining gaps & next safe action:** Minimal scaffold contains no window or tests yet. Next eligible task is `00.02`.

### 00.02

- **Date:** 2026-12-15
- **Changed files:**
  - `apps/desktop/src/main.rs`, `apps/desktop/src/lib.rs`, `apps/desktop/src/app.rs`, `apps/desktop/src/scenes.rs`, `apps/desktop/tests/minimal_window.rs`
  - `apps/desktop/Cargo.toml`, `apps/desktop/Cargo.lock` (approved Rune pin bump from `0d8a953d5716d460fbbdbcd8b301b95527eefcb5` to `aa81e3a7c68abbba6043c6735dde63c0686e14ef` and `[profile.dev.package.rune] opt-level = 2`)
- **Commands & results (all passed after final edit under `--locked`):**
  - `cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (`0.62s` warm).
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test minimal_window` — exit 0 (`5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out` in `0.12s`: `empty_scene_is_registered_and_deterministic`, `tree_contains_expected_label_and_bounded_content_region`, `keyboard_activation_changes_state_exactly_once` [Enter & Space], `two_runs_agree_on_semantic_tree`, `window_close_request_closes_cleanly`).
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings` — exit 0 (`1m 02s`).
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client` — exit 0 (prints only `anvil-client v0.1.0`; zero dependency leakage from `anvil-desktop` or `rune`).
  - `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene empty --snap "apps/desktop/target/empty.png" --tree "apps/desktop/target/empty.json" --settle` — exit 0 (`gpu init 152.4 ms`, `first frame 75.64 ms`, `55 instances`, `layout nodes 6`, `glyphs 52`). Inspected `apps/desktop/target/empty.png` and `apps/desktop/target/empty.json` (305 lines, `"title": "Anvil"`, `"viewport": [1024.0, 720.0]`, `"warnings": []`): centered `736.0 x 148.75` card (`role: "region"`, `name: "Anvil Workspace"`) inside `1024 x 720` (`role: "main"`, `name: "Anvil Desktop"`), heading `"Anvil Desktop"`, status `"Shell ready (activations: 0)"`, and focusable `"Verify focus action"` button (`"Activate control"`).
  - `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop` — opened visible, uncloaked, responsive Win32 window titled `"Anvil"` (`HWND=4720578 PID=9392 VISIBLE=True CLOAKED=0 WM_NULL=1`) and exited cleanly on `WM_CLOSE` (`WM_CLOSE_POSTED=True APP_EXITED=True APP_CODE=0 CARGO_EXITED=True CARGO_CODE=0`).
- **Resolution notes:**
  - Bumping the six pinned Rune/patched crate revisions (`rune`, `rune-kit`, `wgpu`, `wgpu-hal`, `naga`, `parley_engine`) from `0d8a953` to `aa81e3a` resolved the Win32 `CreateWindowExW` -> `Win32Window::request_inner_size` mutex self-deadlock cleanly (with zero unused Cargo patches).
  - Live `dev`-profile execution under `aa81e3a` initially hit Windows `STATUS_STACK_OVERFLOW` (`0xc00000fd`) on the default 1 MB main-thread stack during unoptimized (`opt-level = 0`) Rune first-frame setup; adding `[profile.dev.package.rune] opt-level = 2` to `apps/desktop/Cargo.toml` resolved it cleanly while preserving `[profile.dev] debug = 0`.

### 00.03

- **Date:** 2026-12-15
- **Changed files:**
  - `apps/desktop/src/theme.rs`, `apps/desktop/src/app.rs`, `apps/desktop/src/lib.rs`, `apps/desktop/src/scenes.rs`, `apps/desktop/tests/theme_fonts.rs`
  - `apps/desktop/tests/minimal_window.rs` (one-line struct-literal compatibility update `AppState { activations: 7, ..AppState::default() }` for the new `dark: bool` field on `AppState` so `--all-targets` compiles cleanly)
- **Commands & results (all passed after final edits under `--locked`):**
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test theme_fonts` — exit 0 (`5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out` in `0.50s`: `decode_each_bundled_openmono_face_and_license`, `distinct_foreground_and_background_tokens_in_both_modes`, `missing_face_fallback_keeps_sans_and_mono_functional`, `code_non_ascii_and_focus_at_two_display_scales` [scales `1.0` and `2.0`], `theme_dark_scene_is_registered_and_deterministic`).
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test minimal_window` — exit 0 (`5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out` in `0.37s`).
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings` — exit 0 (`0.87s`).
  - `cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (`0.64s`).
  - `cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client` — exit 0 (`anvil-client v0.1.0` only).
  - `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene theme-dark --snap "apps/desktop/target/theme-dark.png" --tree "apps/desktop/target/theme-dark.json" --settle` — exit 0 (`gpu init 98.4 ms`, `first frame 61.01 ms`, `293 instances`, `layout nodes 16`, `glyphs 288`). Inspected `apps/desktop/target/theme-dark.png` and `apps/desktop/target/theme-dark.json` (755 lines, `"title": "Anvil"`, `"viewport": [1024.0, 720.0]`, `"warnings": []`): dark `#000000` canvas, `#0f0f0f` card (`736.0 x 368.25`), `#0d0d0d` code surface, `#262626` borders, `"Segoe UI Variable"` for UI sans/Unicode sample (`"café — naïve · λx → x · αβγ · 日本語 · ✓"`), `"OpenMono"` across `code-sample-regular` (`400`), `code-sample-bold` (`700`), and `code-sample-italic` (`400`, `italic: true`), `"Toggle dark theme (Theme: Dark)"` (`checked`) switch, and SIL OFL 1.1 notice. Also captured and visually compared `apps/desktop/target/empty.png` (light `#ffffff` / `#fafafa` / `#f2f2f2`).
  - `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop` — opened visible, uncloaked, responsive Win32 window at Windows `DPI=144` (1.5x display scale; `HWND=3476076 PID=9264 VISIBLE=True CLOAKED=0 WM_NULL=1`) and exited cleanly on `WM_CLOSE` (`WM_CLOSE_POSTED=True APP_EXITED=True APP_CODE=0 CARGO_EXITED=True CARGO_CODE=0`).
- **Observed nuance:** Shaping `"日本語"` triggers an informational `ICU4X data error: No segmentation model for complex script: Chinese/Japanese` stderr line when `segmenter-dictionaries` is disabled, while fallback glyph shaping and rasterization render Japanese glyphs crisply with zero layout overflow warnings.

### 00.04

- **Date:** 2026-12-15
- **Changed files:**
  - `apps/desktop/src/views/mod.rs`, `apps/desktop/src/views/probe.rs`, `apps/desktop/src/scenes.rs`, `apps/desktop/src/lib.rs`, `apps/desktop/tests/fixtures/rendering/answer.md`, `apps/desktop/tests/fixtures/rendering/charts.spec`, `apps/desktop/tests/rendering_probe.rs`
  - `apps/desktop/src/app.rs` (added `SceneMode`, `clicked_link`, `draft: rune::TextEdit`, `MathClient` wrapper, and `AppSpec::setup`/`poll` hooks so `--scene rendering` routes to `views::probe` and off-thread KaTeX math notifies the UI thread on completion; shell scenes stay on `shell_view`)
- **Platform & build profile:** `Microsoft Windows NT 10.0.26300.0`, `Intel(R) Graphics`, `rustc 1.99.1 (58cf8f9c3 2026-10-13)`, `cargo 1.99.1 (5f94df478 2026-08-27)`, `dev` profile (`debug = 0`, `[profile.dev.package.rune] opt-level = 2`).
- **Measured footprint & timings (verified after final edit under `--locked`):**
  - Incremental text/source rebuild (`cargo +1.99.1 build --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop`): `7.16s` compile (`7.22s` total).
  - Binary size (`apps/desktop/target/debug/anvil-desktop.exe`): `91,972,608` bytes (`87.71 MiB`).
  - Live default window startup & idle working set: `VISIBLE=True CLOAKED=0 STARTUP_MS=852 IDLE_WS_MIB=114 WM_NULL=1 APP_CODE=0 CARGO_CODE=0`.
  - Live `--scene rendering` window startup & idle working set: `VISIBLE=True CLOAKED=0 STARTUP_MS=702 IDLE_WS_MIB=114.32 WM_NULL=1 APP_CODE=0 CARGO_CODE=0`.
- **Commands & results (all passed after final edit):**
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (`14 passed; 0 failed`: `rendering_probe` `4/4` in `0.47s` [`rendering_scene_is_registered_and_renders_answer_and_charts`, `clicking_both_link_forms_returns_expected_destinations`, `composer_accepts_and_retains_input_across_rebuilds`, `first_vs_delayed_frame_records_math_and_fallback`], `minimal_window` `5/5` in `0.69s`, `theme_fonts` `5/5` in `0.51s`).
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --all-targets -- -D warnings` — exit 0 (`1.66s`).
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (`0.75s`).
  - `cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client` — exit 0 (`anvil-client v0.1.0` only).
  - First frame (`cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering --snap "apps/desktop/target/rendering.png" --tree "apps/desktop/target/rendering.json" --settle`) — exit 0 (`gpu init 145.8 ms`, `first frame 130.09 ms`, `690 instances`, `layout nodes 145`, `glyphs 502`). Inspected `rendering.png`: pinned header, `[1](anvil-cite:1)` and `[Anvil Docs](https://anvil.example.com/docs)` links, table, OpenMono Rust/TypeScript syntax blocks, Mermaid flowchart top, and TeX source fallback (`$E = mc^2$`, `\int_0^1 x^2 \, dx = \frac{1}{3}`).
  - Delayed frame (`cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering --at 2 --realtime --snap "apps/desktop/target/rendering-delayed.png" --tree "apps/desktop/target/rendering-delayed.json"`) — exit 0 (`121 frames at 60 fps`, `gpu init 97.5 ms`, `first frame 89.79 ms`, `frame cpu mean 0.407 ms p50 0.206 p95 0.905 p99 10.879 ms`, `0 of 120 over budget`, `637 instances`, `layout nodes 145`, `glyphs 447`). Inspected `rendering-delayed.png` and `rendering-delayed.json` (`"warnings": []`): both inline (`$E = mc^2$`, `$\sum_{i=1}^n x_i$`) and display (`"key": "math"`, `"role": "img"`, `103.5 x 46.0`) equations are crisply KaTeX-typeset after `wasmi` worker notification.
- **Viability decision & items flagged for Phase 00 reviewer:**
  - **Verdict: Viable on Windows** (ready for Phase 00 review before opening Phase 01).
  - **Math fallback dependency:** Frame 0 displays TeX source fallback until `rune_kit::math::Client` is wired into `AppSpec::setup` (`set_waker`) and `AppSpec::poll` (`changed()`); without those hooks equations remain permanently in fallback.
  - **Chart scope gap vs `packages/protocol/src/artifacts.ts`:** `rune_kit` provides `BarChart` and `LineChart` (plus `Markdown` tables), but lacks native `"area"`, `"pie"`, CSV export, or interactive `ChartArtifactSpec` sorting — downstream artifact views (`04.xx`) will need explicit fallbacks as planned in `UI_SPEC.md`. Single-series `LineChart` without hover also omits its series legend row unless `>= 2` series are present.
  - **Headless scroll fold & file scope:** Static `--snap` at `1024x720` captures the upper scrolled viewport (charts and `TextArea` below the fold are verified in `rendering-delayed.json` and interactive tests); `app.rs` was updated alongside `00.04`'s allowed files to dispatch `SceneMode::RenderingProbe` and wire `MathClient`.

### Phase 00 remediation (2026-12-15)

Focused remediation for static-review findings 1–4; Phase 00 decision remains `pending` for independent review. No dependencies, Rune revision, packaging or the deferred `11.04` license-distribution finding were changed.

- **Changed files:** `apps/desktop/src/app.rs`, `apps/desktop/src/scenes.rs`, `apps/desktop/src/theme.rs`, `apps/desktop/tests/rendering_probe.rs`, `apps/desktop/tests/theme_fonts.rs`, `apps/desktop/tests/fixtures/rendering/answer.md`, `docs/desktop/RUNE_REFERENCE.md`, `docs/desktop/PROGRESS.md`.
- **Finding 1 — math regression coverage:** `app_with_scene` seeds the requested scene before `.with_state(...)` and `headless_runtime` runs `setup`; `scenes::empty`, `theme_dark`, and `rendering` preserve the configured `state.math` handle so the installed `math::Client` waker survives scene application. `rendering_probe.rs` now separates:
  - `math_fallback_renders_readable_source_without_worker_or_for_invalid_tex`: unique invalid inline/display/fenced TeX stays readable on frame 0 and after all three worker failures notify via wrapped setup waker and poll counters; no math images are produced.
  - `math_typesets_inline_display_and_fenced_via_wake_and_poll`: unique uncached inline (`\frac{a_{<id>}}{b_{<id>}}`), display, and fenced expressions start as readable TeX fallback on frame 0, then within a bounded `160 x 25 ms` wait produce display/fenced `role="img"` labels plus inline paragraph compaction (`textSize[0]` shrink) with `wake_hits > 0` and `poll_true_hits > 0`; semantic label/rect assertions are separate from visual/geometry checks. It also checks the production `rendering` scene settles both the display equation and the fenced fixture `f(x) = \sum_{k=0}^{n} \binom{n}{k} x^k` (fixture in `tests/fixtures/rendering/answer.md`). Fallback-only or broken wake/poll hookups fail the success test.
- **Finding 2 — font fallback:** removed the test-only `resolve_font_set` / `decode_font_face` resolution path from `src/theme.rs`; production `app_spec()` registers `BUNDLED_FONT_FACES` directly. `theme_fonts.rs` keeps decode coverage for all three real OpenMono faces and the SIL OFL 1.1 license source, and tests corrupt/empty font payloads plus missing lead family names through actual `AppSpec { ..app_spec() }` configuration, plus OpenMono Regular 400 / Bold 700 / Italic 400 and non-ASCII coverage at scales `1.0` and `2.0`.
- **Finding 3 — Rune reference:** updated `docs/desktop/RUNE_REFERENCE.md` for `apps/desktop/Cargo.toml` + `apps/desktop/Cargo.lock` pinned at `aa81e3a7c68abbba6043c6735dde63c0686e14ef` (features, four `[patch.crates-io]` entries, `[profile.dev] debug = 0`, `[profile.dev.package.rune] opt-level = 2`, Windows deadlock + 1 MB main-thread stack rationale, `release-quick`), documented the verified `math::Client` `setup`/`poll` lifecycle and scene-seeding/handle-preservation requirement, and preserved the historical `0d8a953` probe note. Every pinned GitHub source link was checked against the local `aa81e3a...` checkout; all paths and line anchors exist.
- **Finding 4 — composer interaction:** `rendering_probe.rs` pointer test scrolls `probe-scroll` with real wheel input until the composer rect is fully inside the viewport, re-queries bounds, asserts the center click point is inside viewport and window, clicks without forced focus or Tab fallback, verifies textbox focus and draft retention through a pointer theme-toggle rebuild. Separate `keyboard_tab_navigates_to_toggle_and_composer_independently` exercises keyboard-only Tab/Enter toggle and Tab traversal to the composer.
- **Verification (all from repository root after final edits, Rust `1.99.1`, `--locked` where applicable):**
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test rendering_probe` — exit 0; `6 passed; 0 failed` (`1.27s`).
  - Isolated math test `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test rendering_probe math_typesets_inline_display_and_fenced_via_wake_and_poll -- --exact` — exit 0; 4 consecutive runs each `1 passed; 0 failed` (`0.59–0.66s`).
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0; `16 passed; 0 failed` (`rendering_probe` 6, `minimal_window` 5, `theme_fonts` 5; `1.35s` rendering probe).
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -- -D warnings` — exit 0 (`3.17s`).
  - `cargo +1.99.1 check --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (`0.90s`); `cargo +1.99.1 tree --manifest-path apps/desktop/Cargo.toml --locked -p anvil-client` — exit 0 (`anvil-client v0.1.0` only).
  - First-frame capture `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering --snap "apps/desktop/target/rendering.png" --tree "apps/desktop/target/rendering.json" --settle` — exit 0 (`gpu init 127.7 ms`, `first frame 129.55 ms`, `520 instances`, `layout nodes 147`, `glyphs 501`, `"warnings": []`). Inspected `rendering.png`/`rendering.json`: raw TeX fallback remains readable for inline/display/fenced math; inline paragraph `textSize` width `371.18`.
  - Delayed capture `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering --at 2 --realtime --snap "apps/desktop/target/rendering-delayed.png" --tree "apps/desktop/target/rendering-delayed.json"` — exit 0 (`121 frames`, `gpu init 70.1 ms`, `first frame 57.90 ms`, `frame cpu mean 0.412 ms p95 1.274 ms`, `0 of 120 over budget`, `434 instances`, `layout nodes 147`, `glyphs 413`, `"warnings": []`). Inspected `rendering-delayed.png`/`rendering-delayed.json`: inline paragraph width compacted `371.18 -> 281.75`; display img label `\int_0^1 x^2 \, dx = \frac{1}{3}` rect `[460.25, 220.05, 103.5, 46.0]`; fenced fixture img label `f(x) = \sum_{k=0}^{n} \binom{n}{k} x^k` rect `[442.25, 294.05, 139.5, 57.0]`; both inline equations visually typeset.
  - Bun checks: `bun run typecheck` — exit 0 across all 9 workspaces; `bun test` — exit 0; `161 pass, 1 skip, 0 fail` (`DockerCodeSandbox lifecycle > runs real Python and TypeScript jobs in Docker with no network` skipped), `162 tests across 20 files`, `1123 expect()` calls, `13.75s`.
- **Remaining gaps / notes:** no live-Win32-window rerun was part of this remediation pass (relies on existing `00.02`/`00.04` live evidence); the previously flagged Rune chart/prose limitations from `00.04` remain for downstream phases; packaging and the license distribution finding remain deferred to `11.04`. A first `bun test` invocation in this session stalled in the unrelated Pyodide worker test and was terminated after >7 minutes; a clean rerun completed with the results above.

### Phase 00 review fixes (2026-12-15)

Second focused Phase 00 review-fix pass; Phase 00 decision remains `pending` for independent review, and the pinned Rune revision, composer fixes, packaging and `11.04` license-distribution work are untouched.

- **Changed files:** `apps/desktop/tests/rendering_probe.rs`, `apps/desktop/tests/theme_fonts.rs`, `docs/desktop/PROGRESS.md`. No production source or dependency changes.
- **Finding 1 — production math hook exercise:** `rendering_probe.rs` now captures `setup` and `poll` function pointers directly from `app_spec()` (`setup_math_waker` / `poll_math_changes`) and runs them on `AppState` through a shared observed runtime harness used by both math tests. The wrapper only observes: it wraps the runtime waker in a thread-safe Condvar `WakeSignal`, passes that observable waker into the real setup hook, and records the real poll hook's return (`poll_calls`, `poll_true_hits`). Fresh unique uncached inline, display and fenced expressions are rendered in an `AppState` with a thread-local test document; the test waits on the observable wake (4 s bounded deadline) and calls `rt.frame` only after a real worker completion, never on an unattended polling loop. It asserts the wake fires, the real poll reports `MathClient::changed() == true`, display/fenced images materialize with matching labels and valid rects, and inline width compacts. The separate fallback test uses the same production-hook harness with unique invalid inline/display/fenced TeX and verifies readable source after all three failed worker jobs notify. The previous warm-fixture production-scene check was removed from the success test so cached fixture content cannot mask missing hooks; the `rendering` scene/fixture remains covered by the existing scene test and captures.
- **Finding 2 — registered font assets:** `theme_fonts.rs::decode_each_bundled_openmono_face_and_license` now also asserts `app_spec().fonts.contains(&expected)` individually against `theme::OPENMONO_REGULAR_WOFF2`, `theme::OPENMONO_BOLD_WOFF2` and `theme::OPENMONO_ITALIC_WOFF2` (not the `OPENMONO_FACES`/`BUNDLED_FONT_FACES` registration list). Existing decode, style, license, scale, focus and fallback checks remain.
- **Finding 3 — malformed WOFF2 through Rune's decoder:** new `theme_fonts.rs::truncated_woff2_signature_is_rejected_and_falls_back_through_app_spec` embeds the first 64 bytes of the real `OpenMono-Regular.woff2`, asserts it equals `&OPENMONO_REGULAR_WOFF2[..64]` and starts `wOF2`, asserts `rune::text::is_woff2` is `true` for it (while arbitrary `corrupt-woff2-payload` bytes are not WOFF2), and asserts `rune::text::decode_woff2` returns `Err`. It passes that malformed payload alone through `AppSpec { fonts: TRUNCATED_FONTS, ..app_spec() }` and verifies usable fallback layout: bounded positive `code-sample-card` rect, non-`OpenMono` resolved families with positive rects for all three code samples, resolved non-ASCII sans layout, and empty `overflow_warnings`.
- **Sensitivity verification in a disposable copy only (`%TEMP%\opencode\anvil-sensitivity`; working checkout left intact):**
  - `setup: None` — isolated math test failed (`app_spec() must register setup_math_waker`); full `rendering_probe` failed `2` math tests with the same panic, `4 passed; 2 failed`.
  - `setup: Some(|_, _| {})` no-op — isolated math failed after `4.17s` (`worker completion must invoke the observable Waker passed to production setup`); full `rendering_probe` failed `2` tests (`4 passed; 2 failed`), fallback reason `expected failed worker jobs for all three math forms to invoke the production setup Waker, got 0`.
  - `poll: None` — isolated math failed (`app_spec() must register poll_math_changes`); full `rendering_probe` failed `2` math tests with the same panic, `4 passed; 2 failed`.
  - `poll: Some(|_, _, _| false)` no-op — isolated math failed after `4.19s` (`production poll hook must report MathClient::changed() == true, got poll_true_hits=0 wake_events=3 imgs=0`); full `rendering_probe` failed `2` tests (`4 passed; 2 failed`), fallback reason `production poll hook must report failed math completions, got poll_true_hits=0 poll_calls=4`.
  - Omit `OPENMONO_BOLD_WOFF2` from `BUNDLED_FONT_FACES` — `theme_fonts` failed `decode_each_bundled_openmono_face_and_license` with `app_spec().fonts must include the real bundled OpenMono-Bold asset bytes` (`5 passed; 1 failed`).
  - Omit `OPENMONO_ITALIC_WOFF2` from `BUNDLED_FONT_FACES` — same test failed with `app_spec().fonts must include the real bundled OpenMono-Italic asset bytes` (`5 passed; 1 failed`).
  - Malformed WOFF2 check confirmed the real 64-byte `wOF2` prefix is recognized by `is_woff2` and rejected by `decode_woff2`, unlike arbitrary invalid bytes which do not enter the WOFF2 decoder path.
- **Clean verification after final edits (Rust `1.99.1`, `--locked`):**
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -- -D warnings` — exit 0.
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop --test rendering_probe math_typesets_inline_display_and_fenced_via_wake_and_poll -- --exact` — exit 0 (`1 passed; 0 failed` in `0.36s`).
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0 (`17 passed; 0 failed`: `rendering_probe` 6, `theme_fonts` 6, `minimal_window` 5; `rendering_probe` in `1.00s`, `theme_fonts` in `0.44s`).
  - `bun run typecheck` — exit 0 across all 9 workspaces.
  - `bun test` — exit 0 on a clean rerun (`161 pass, 1 skip, 0 fail`; Docker sandbox test skipped; `1123 expect()` calls across `162 tests` and `20 files` in `13.29s`); an earlier attempt in this session stalled in the unrelated Pyodide worker test and was terminated, matching the prior remediation note.
- **Remaining gaps / notes:** Phase 00 remains `pending` for independent review. No production code or Rune dependency changed, so the prior first/delayed rendering captures remain the applicable production evidence; the disposable mutation copy was not committed and no stale mutation remains in the checkout.

### Phase 00 cold-start math fix (2026-12-15)

- **Diagnosis:** A fresh-process baseline run of `math_typesets_inline_display_and_fenced_via_wake_and_poll` failed **7/12** runs with the first inline paragraph width unchanged (`372.45313 -> 372.45313`, etc.), `wake_events=3`, `poll_true_hits=3`, `imgs=2` (display/fenced only), matching the review reproduction. In pinned Rune `aa81e3a`, `rune-kit-core/src/math/sandbox.rs::Sandbox::render_one` starts the 250 ms `WALL_DEADLINE` before `eval_wire`; the first job lazily creates the Wasmi guest instance inside `eval_wire_inner`, and `raster::rasterize` lazily inflates/loads the 20-font KaTeX pack into the process-wide `FONTS` store. `finish_job(key, None)` records a timeout/failure and `MathCache::hit_borrowed` returns `CacheEntry::Failed` permanently with no retry. The worker queue is FIFO, so the first visible formula pays the cold instance + font-store cost inside its own 250 ms budget; later formulas reuse the warm worker and succeed.
- **Timing evidence:** In a temporary diagnostic timing test (removed afterward), the locked dev profile's first `rune_kit::math::eval_wire_for_proof` took **300.38 ms** (> 250 ms) and the second took **4.83 ms**; `release-quick` took **22.91 ms** then **0.37 ms** and its isolated math test passed **12/12** fresh processes. A temporary diagnostic Cargo profile experiment that put `opt-level = 2` on the math path crates (`rune-core`, `rune-kit-core`, `wasmi*`, `skrifa`, `read-fonts`, `font-types`, `tiny-skia*`) dropped dev cold eval to **45.10 ms** and passed **20/20** fresh processes; that profile experiment was reverted so `Cargo.toml`/the Rune pin remain unchanged. The final fix uses a production warmup instead of relying on build-profile tuning.
- **Changed files:** `apps/desktop/src/app.rs`, `apps/desktop/src/views/probe.rs`, `apps/desktop/tests/rendering_probe.rs`, `apps/desktop/tests/fixtures/rendering/answer.md`, `docs/desktop/PROGRESS.md`.
- **Production fix:** `app::prewarm_math_worker(kit)` uses a process-wide `OnceLock` to build and immediately drop a temporary `Markdown::new("Warmup $x$ and $y$")` with two distinct trivial inline formulas. It is called from the production `views::probe::view` before building the real answer document (and from the math test's production-hook view so the cold-start regression exercises the same warmup path). The dropped elements never enter layout, accessibility or tree JSON; two warmup jobs ensure both the one-time guest instance and KaTeX font-store initialization happen off the deadline of the first visible formula even if a cold job times out under load. Warmup runs on Rune's existing background worker with unchanged sandbox limits/fuel/memory caps; notification-driven poll/rebuild behavior and permanent readable fallback for invalid TeX are unchanged.
- **Regression coverage strengthened:** `tests/fixtures/rendering/answer.md` now puts the two inline equations in separate paragraphs (`First inline equation check: $E = mc^2$.` and `Second inline equation check: $\sum_{i=1}^{n} x_i$.`). `rendering_probe.rs` now uses two unique inline formulas in separate paragraphs and records each paragraph's initial raw-TeX width independently, waiting for both widths to shrink from their own baselines plus display/fenced image labels/rects, wake and poll counters; it no longer assumes a single width shrink proves both formulas rendered.
- **Fresh-process verification after the final edits (Rust `1.99.1`, locked dev profile):**
  - Isolated `math_typesets_inline_display_and_fenced_via_wake_and_poll -- --exact`: final 20/20 fresh-process runs passed, 0 failures (earlier fresh-process baseline before the fix: 5 pass / 7 fail; release-quick diagnostic: 12 pass / 0 fail; temporary math-crate opt-level diagnostic: 20 pass / 0 fail).
  - Fresh rendering captures: initial first-frame capture had 0 math images, `"warnings": []`, first inline width `245.41`, second inline width `314.41`. Six independent fresh `--scene rendering --at 2 --realtime` processes all passed: each had `"warnings": []`, both inline paragraphs compacted individually to first `229.77 < 245.41` and second `240.63 < 314.41`, two math images with display label `\int_0^1 x^2 \, dx = \frac{1}{3}` and fenced label `f(x) = \sum_{k=0}^{n} \binom{n}{k} x^k`, 121 frames each and 0/120 frames over budget. Visually inspected `apps/desktop/target/coldfix-rendering-1.png`: both inline equations, display equation and fenced equation are typeset.
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -- -D warnings` — exit 0.
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0; `17 passed; 0 failed` (`minimal_window` 5, `rendering_probe` 6, `theme_fonts` 6).
  - `bun run typecheck` — exit 0 across all 9 workspaces.
  - `bun test` — exit 0; `161 pass, 1 skip, 0 fail`, `1123 expect() calls`, `162 tests across 20 files`, `38.63s`.
- **Remaining limitations:** The warmup runs once per process when the probe math view first builds; Rune's pinned worker hibernates after 30 s idle and can cold-start again for a later uncached equation, so future chat/math views should invoke the same warmup (or a later upstream fix should separate cold initialization from the 250 ms per-formula deadline and/or avoid permanently caching timeout failures). The warmup adds two tiny background math jobs at math-view launch but no visible or accessible nodes; the empty shell does not warm until a math view is shown. Phase 00 remains `pending` for independent review; Phase 01 and packaging are untouched.

### Phase 00 math fix follow-up (2026-12-15)

- **Approach:** replaced the production math prewarm (including its `OnceLock`, `prewarm_math_worker`, production call in `views/probe.rs`, and test-view call) with the selective dev package optimization in `apps/desktop/Cargo.toml`: kept `[profile.dev.package.rune] opt-level = 2` and added `opt-level = 2` for `rune-core`, `rune-kit-core`, `wasmi`, `wasmi_collections`, `wasmi_core`, `wasmi_ir`, `skrifa`, `read-fonts`, `font-types`, `tiny-skia` and `tiny-skia-path`. Dependency pins, sandbox limits and existing hook/font/composer regressions are unchanged. Removed the dummy `$x`/`$y` warmup path that could poison those visible symbols in the shared failed-result cache.
- **Regression coverage:** added `visible_single_letter_math_renders_independently_on_cold_start` covering visible `$x$`, `$y$` and `$z$` paragraphs from a fresh process and checking each paragraph's own width contraction independently. Reworked the invalid-TeX fallback test to queue a distinct valid control equation after its three unique invalid jobs and wait for that control's own rendered label through the real setup/poll hooks, replacing the unrelated three-wake threshold. It asserts only the control image renders and all three invalid forms stay readable.
- **Results (Rust `1.99.1`, locked dev profile):**
  - `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` — exit 0.
  - `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace` — exit 0; `18 passed; 0 failed` (`minimal_window` 5, `rendering_probe` 7, `theme_fonts` 6).
  - `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -- -D warnings` — exit 0.
  - Reused compiled `rendering_probe-33821720194b8a35.exe` for fresh-process runs: visible `$x$`/`$y$`/`$z$` **20/20** pass, main `math_typesets...` **20/20** pass, fallback test **5/5** pass.
  - Temporary negative check (last invalid fenced formula replaced with a valid one, then reverted/rebuilt): fallback test failed as expected with `left: 2, right: 1`; the valid fenced image plus valid control produced two images. Clean test binary rebuilt after restore and rechecked.
  - Actual `rendering` scene: initial `--settle` capture already typeset both inline equations (`229.77`, `240.63`) plus display and fenced images (`warnings: 0`, 2 math images) under the optimized profile. Six independent fresh `--scene rendering --at 2 --realtime` captures all had the same two rendered inline paragraph widths, both display/fenced labels present, `warnings: 0`, 121 frames each; visually inspected `coldopt-rendering-1.png` confirming both inline and block equations render.
- **Skipped checks / notes:** Bun checks were skipped for this focused turn per request. Phase 00 remains `pending` for independent review; stopped before Phase 01.

### Phase 00 approval

**2026-12-15 · Approved for Windows development.** The independent review covered `6bf15cd..cd7f462` with Rust 1.99.1 and Rune `aa81e3a7c68abbba6043c6735dde63c0686e14ef`. Continue with [01.01 · Protocol core](phases/01-client/01-protocol-core.md). The rendering demo uses local fixtures. Server integration and distribution remain future work.

- **Build and isolation.** The locked desktop workspace passed all 18 tests, formatting and Clippy with warnings denied. The client dependency tree contains only `anvil-client`. All nine Bun workspaces passed type checking. The first Bun run stalled in the Pyodide worker. The clean rerun passed 161 tests with zero failures and one Docker integration test skipped.
- **Native UI.** The live Win32 probe opened and responded to input. The light and dark captures showed readable OpenMono regular, bold and italic samples and Japanese glyphs. ICU4X reported a missing Chinese/Japanese segmentation model. Recheck word navigation and selection during accessibility testing. Composer pointer and keyboard tests passed independently.
- **Rendering.** Three fresh optimized captures rendered both inline equations and both blocks. The independent cold-start checks passed 20/20 mixed math runs, 20/20 sequential and 12/12 concurrent single-letter runs, and 5/5 fallback runs. The selective Cargo optimizations retain Rune’s resource limits and avoid caching dummy equations.
- **Measurement scope.** The early clean build took 363.37 s. A later incremental rebuild took 7.16 s, and the live rendering probe opened in 702 ms at about 114 MiB idle. The Rune revision or optimization settings changed between measurements. Treat these as feasibility observations and repeat comparable builds for release profiling.
- **Accepted follow-ups.** The fallback test catches unexpected display and fenced renders. Rune retains inline source text after typesetting, so the test also passed when a valid inline equation replaced the invalid one. Add a visual or layout assertion during [04.01](phases/04-answers/01-markdown.md). Keep chart fallbacks in Phase 08 and license distribution in 11.04.
