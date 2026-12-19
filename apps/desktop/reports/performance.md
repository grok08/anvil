# Anvil Desktop performance report (task 11.01)

**Date:** 2026-12-19
**Task:** [11.01 · Measure and tune long conversations](../../../docs/desktop/phases/11-release/01-performance.md)
**Scope:** Desktop long-conversation performance only. No dependency, lockfile, server, web-client, credential, publication or commit changes were made.

## Result

The 1,000-turn fixture and deterministic `long-chat` scene are implemented and measured before and after tuning. The measured bottleneck was rebuilding every saved turn on every app commit. The saved timeline now renders through Rune's pinned `El::virtual_rows` with a memoized transcript structure and memoized mounted saved rows; the live streaming tail stays outside the saved memo so deltas update independently. The transcript structure memo is never disabled by history content: it uses a lightweight structure version, while each mounted row computes its version from fresh current app state and its own current turn/live content. Individual rows that render thread-local work-panel or artifact-card UI bypass only their own row memo, so offscreen work/artifact history keeps draft typing at 0 transcript/row rebuilds while visible interactive toggles stay usable. All required checks pass, the full Rust workspace is green, and the optimized `release-quick` profile stays well below a 60 fps frame budget on the fixture's draft-typing and burst cases.

## Hardware and toolchain

| Item | Recorded value |
| --- | --- |
| CPU | Intel(R) Core(TM) Ultra 7 155H, 16 cores / 22 logical processors, reported max clock 1400 MHz |
| GPU | Intel(R) Graphics, driver 32.0.101.8991 |
| System memory | 16,619,384,832 bytes (15.48 GiB) |
| Machine / OS | LENOVO 21M7S0T300; Microsoft Windows 11 Pro, 10.0.26300, build 26300 |
| Shell | Windows PowerShell 5.1.26100.10248 |
| Rust / Cargo | rustc 1.99.1 (58cf8f9c3 2026-10-13), cargo 1.99.1 (5f94df478 2026-08-27) |
| Rune pin | `aa81e3a7c68abbba6043c6735dde63c0686e14ef` |
| Profiles measured | `dev` (`debug = 0` with the existing `opt-level = 2` package overrides for Rune packages and font/raster crates) and `release-quick` (`inherits = "release"`, `lto = false`, `codegen-units = 16`) |
| Headless viewport | 1024 x 720 logical points, light theme unless stated; dark/compact semantic-tree checks run by the performance test |

## Fixture and scene

- Fixture: `apps/desktop/tests/fixtures/perf/long_chat.txt` (2,418 bytes, 37 lines, parsed by `scenes::long_chat_fixture()`).
- Content: 1,000 varied saved turns on one parent-linked active path, cycling 8 answer variants (plain prose, bullet list, ordered list, Rust code fence, Markdown table, validated citation with one source, heading + blockquote, link/emphasis/inline-code). Every turn has a user item and an agent answer item; every 8th turn from 6 carries a source record. Deterministic timestamps, IDs, titles and model.
- Streaming tail: `thread-perf-long` / `turn-perf-live` / `item-perf-live`; initial visible delta plus 120 burst chunks (`Segment {n} keeps its exact order and text after the burst.`). Expected final tail text is 7,174 bytes/chars.
- `long-chat` is registered in `scenes::SCENES` and `app_spec().scenes`. The scene preserves configured runtime/math handles, suppresses startup/network, and makes zero requests.

## Before and after measurements

The earlier baseline observations were taken on the same fixture and scene code before timeline tuning; raw evidence is in `apps/desktop/target/perf-before-long-chat.{png,json}` and local probe logs under `apps/desktop/target/` (generated outputs are ignored by Git). For a directly comparable `release-quick` before/after sample, the exact 40-key draft-typing sequence and the exact 120-delta + completion burst were replayed with the original `HEAD` `timeline.rs` temporarily substituted (exact current backup restored afterward; hashes matched `77631BEE360519353776631E4231B8DAEC38C547AE4D1138DA72243276675617`) and identical probe/test inputs. Logs and the baseline probe are preserved under `apps/desktop/target/11.01-baseline/` (`before-release-quick.log`, `after-release-quick.log`, `after-dev.log`, `timeline.head.rs`, `timeline.after.rs`, `perf_baseline_probe.rs`).

| Measurement | Before (untuned timeline) | After (`dev`) | After (`release-quick`) |
| --- | --- | --- | --- |
| Headless `long-chat` first frame | 2,841.06 ms debug baseline (`gpu init 159.5 ms`, 1,087 instances, 25,123 layout nodes, 1,009 glyphs) | 116.19 ms final run (range 116.19-270.10 ms observed; `gpu init 78.0 ms`, 1,046 instances, 447 layout nodes, 970 glyphs) | Live window launch only; Rune `tooling` disabled so `--snap/--tree` unavailable (see gaps) |
| Mounted saved/live turn articles | 1,001 (`25,358` total elements in probe; tree JSON `25,373` elements) | 13 mounted saved rows (indices 988-1000) + live tail (`451` elements in tree JSON) | Same virtualization; release test mounts 20 rows during initial overscan/fill accounting, steady tree window 13 |
| Scene tree JSON size | 55,106,448 bytes | 976,712 bytes | n/a (tooling disabled) |
| Scene PNG size | 217,797 bytes | 213,278 bytes | n/a |
| Scene warnings | 0 | 0 | 0 (semantic-tree checks) |
| Composer draft typing (40 chars, real key events, `dev`) | 8 edits: mean 328.8 ms, max 365.9 ms (earlier debug probe) | mean 5.382 ms, max 6.399 ms final run (range ~5.4-8.0 ms mean across runs) | see identical replay row below |
| Composer draft typing (40 chars, identical replay, `release-quick`) | **mean 110.439 ms, max 131.580 ms** (restored `HEAD` timeline) | n/a | **mean 0.988 ms, max 1.607 ms** |
| Draft-only edit saved transcript/row rebuilds | Every commit rebuilt the full eager transcript | 0 saved transcript builds, 0 saved row builds across 40 chars; also 0/0 with mixed 1,000-turn history carrying offscreen work + artifact rows | 0 / 0 (the same assertions pass in release-quick) |
| Idle app-driven frames | 0 commits over probe; 1,001 articles still present | 0 commits / 0 rebuilds over 180 frames; `next_deadline = None`, wake `None` | 0 commits / 0 rebuilds over 180 frames |
| Scroll anchoring while detached | Not separately measured; all rows were eagerly mounted | 13 mounted saved rows; after streaming tail growth offset delta **0.000 pt**, anchor row delta **0.000 pt** (assertion <= 1.5 pt) | Same assertion passes (offset/anchor drift 0.000 pt) |
| Streaming burst (identical 120 deltas + completion replay, `release-quick`) | 8 drain frames; queue 0.112 ms, frame mean 234.779 ms, max 352.529 ms; exact 7,174 chars | n/a | 8 drain frames; queue 0.051 ms, frame mean 3.305 ms, max 4.902 ms; exact 7,174 chars |
| Streaming burst (120 deltas + completion, `dev`) | Earlier exploratory probe queued 120 chunks **without completion**; 260 frames still incomplete (5,802 of 7,174 chars), frame mean 159.3 ms, max 440.8 ms. This is not comparable to an 8-frame completion drain and is superseded by the identical replay above | 8 drain frames; exact 7,174 chars intact; queue 0.402 ms, frame mean 23.265 ms, max 37.117 ms | 8 drain frames; exact 7,174 chars; queue 0.051 ms, frame mean 3.305 ms, max 4.902 ms |
| Live visible-window startup to `Anvil` handle | Not captured before tuning | 266.8 ms first launch, 202.3 ms relaunch (earlier task probe) | 171.7 ms first launch, 72.4 ms relaunch (earlier task probe) |
| Live idle CPU (5 s after settle) | Not captured before tuning | 0.0 ms CPU delta, 0.000% of one core; working set 129.5 MiB, private 93.6-96.5 MiB (earlier task probe) | 0.0 ms CPU delta, 0.000% of one core; working set 112.4 MiB, private 94.6-95.7 MiB (earlier task probe) |
| Incremental build after touching timeline source | n/a | 9.62 s cargo / 9.83 s wall (`dev`, earlier task probe) | 61.65 s wall (`release-quick`, earlier task probe) |
| Executable size | debug 96,803,328 bytes (92.32 MiB, measured with fixture/scene before tuning) | debug 97,070,592 bytes (92.57 MiB) | release-quick 60,362,752 bytes (57.57 MiB) |

Notes:
- "First launch" vs "relaunch" are sequential process launches; OS filesystem cache was not flushed (no admin cache-drop), so these are application cold/warm launch observations rather than a cleared-OS-cache measurement. Headless scene first-frame includes GPU/shader cold work.
- Live window idle sampling used the real Win32 window with `--scene long-chat`, waited 1.2 s after window appearance, sampled `TotalProcessorTime`/working set over 5 s, then posted `WM_CLOSE` in the earlier task probe. Both `dev` and `release-quick` windows closed cleanly with exit code 0 and no leftover processes.
- Debug burst frame times can exceed 16.67 ms in this environment; the optimized `release-quick` measurements are the release-profile frame-budget result. Debug structural assertions (exact text, bounded drain, zero idle commits, zero timeline rebuilds, scroll drift <= 1.5 pt) pass.
- The before `release-quick` probe used the same checked-in fixture, fixture builder, state setup, 40-key messages and 120-delta + completion event sequence as the after test; only `timeline.rs` was swapped to `git show HEAD`. The temporary probe and restored `timeline.rs` hash are under `apps/desktop/target/11.01-baseline/`.

## Optimization applied

`apps/desktop/src/views/timeline.rs`:
- Saved turns render in `El::virtual_rows` (`role="feed"`, label "Conversation turns", estimated row height 160 pt, `virtual_fill(VirtualFill::Eager)`, `virtual_overscan(4.0, 3.0)`, `virtual_row_set_pos` supplying 1-based positions and set size). Eager overscan avoids follow-up idle-fill frames while keeping existing 10-18 turn timeline tests fully mounted; 1,000-turn conversations mount only the visible window.
- Stable row keys stay `timeline-turn-{turn_id}`; saved rows keep `answer::view`/`answer::live_view` action rows, copy buttons, branch/fork/compare actions and source/link wiring.
- The saved transcript structure is always wrapped in `memo` keyed by a lightweight structure version (scope, thread id/title, active-path order, snapshot turn identities, archived identities, live/pending identity, theme/text scale/server and empty-state project scope). It does not hash turn prose, Markdown, sources, item payloads or other full history on a draft keystroke. Archived-turn Running flags are included only when archived rows exist.
- Each mounted saved row is individually memoized under its row key with a version computed at row build from fresh current state plus that turn's current content and branch sibling info. Same-ID snapshot content edits refresh only the affected mounted row while the transcript structure memo and sibling rows stay cached. Archived live rows use the memoized current live state plus app env. The memo environment includes `state.math_generation` so completed/failed off-thread KaTeX renders invalidate rows.
- Only individual dynamic rows bypass row memoization: saved turns with Running status, non-empty work items or artifact items, and archived live turns with artifacts (whose card source/expand UI lives in out-of-scope thread-local `work.rs`/`artifacts.rs` state). Their siblings, transcript structure, offscreen history and live tail stay memoized/independent, and the dynamic rows rebuild from fresh current state so work/source/expand toggles update immediately. Saved work/artifact rows that are offscreen are never mounted and cause zero row rebuilds on draft typing.
- Active-path/archived filtering is shared through one `resolve_saved_path`/`archived_terminal_turns` implementation; `resolve_active_path` delegates to the single index resolver. The live streaming turn and pending turn render outside the saved memo in the same timeline column, preserving live updates, scroll anchoring and answer actions.

`apps/desktop/src/app.rs`:
- Added `math_generation`, incremented when `poll` observes `MathClient::changed()`. This is hashed into row memo environments so completed/failed off-thread KaTeX renders invalidate memoized Markdown rows (verified by the existing `markdown` math tests).

`apps/desktop/src/scenes.rs`:
- Added the line-oriented fixture parser, public `LongChatFixture` helpers, live-tail event seeding, and `long_chat` scene registration.

`apps/desktop/tests/performance.rs`:
- Nine acceptance tests covering fixture determinism/variety, registered `long-chat` scene isolation/light-dark render, virtual rows/keys/actions/scroll reach/accessibility, draft-only reuse with real composer typing, mixed 1,000-turn history with offscreen work + artifact rows and visible work/source/expand toggles, archived live artifact toggles plus draft reuse, same-ID snapshot content refresh without a transcript rebuild, 180-frame idle check, and 120-chunk completion burst with exact text and 8-frame drain barrier. Tests use a process-local mutex to protect global build counters under parallel test execution.

## Acceptance assertions verified

- **No app-driven idle frames:** After settling, 180 headless frames produce zero commit delta, zero rebuild delta, `turn_state` and `runtime` deadlines are `None`, and `next_wake()` is `None`. Live window sampling shows 0.0 ms CPU delta over 5 s in both profiles (earlier task probe).
- **No timeline rebuild from a draft-only edit:** 40 real composer key presses change the scoped draft while saved transcript build delta and saved row build delta both remain 0; the tail saved row and live row stay mounted; layout node count is unchanged. The mixed offscreen work + artifact 1,000-turn regression repeats the 0/0 assertion and then mounts each dynamic row on demand and proves work collapse/expand, artifact source toggle and artifact expand/collapse all update visibly.
- **Archived live artifact freshness:** A completed archived live turn carrying an artifact mounts at the saved-history tail; source and expand toggles plus collapse removal update immediately and draft typing still produces 0 saved transcript builds.
- **Same-ID snapshot edits:** Changing the last saved turn's answer text under the same turn/item IDs keeps the saved transcript structure build count at 1 and rebuilds the mounted row to render the edited text.
- **Intact text after a burst:** 120 deltas applied in one update followed by completion drain in exactly 8 frames produce the exact 7,174-char expected concatenation, no loss/reordering, observed prefix while pacing, and completed turn status; the last saved row and live row remain mounted.
- **Scroll anchoring:** Jumping to row 99 mounts it on demand and detaches bottom-follow; returning to tail re-engages follow; wheeling away then applying streaming growth keeps offset and anchored row motion at 0.000 pt (<=1.5 pt assertion).
- **Stable keys/actions/accessibility:** Mounted saved tail row exposes `timeline-turn-...-1000`, user/item keys, answer action row and copy key; AccessKit JSON exposes `role="feed"`, `setSize=1000`, `position` 988-1000, and `role="article"`; `duplicate_keys` and overflow warnings are empty.
- **Scene capture/tree inspection:** `apps/desktop/target/long-chat.png` and `apps/desktop/target/long-chat.json` were generated by the required dev command. The capture shows the 1,000-turn title, saved turns 999/1000 with action rows, live streaming tail, work progress line, anchored composer, and no visible clipping. The tree has 451 elements, 0 warnings, feed set size 1000, mounted positions 988-1000, title and tail text present.

## Commands run (repository root)

All commands used Rust `+1.99.1`, `--locked` where applicable and `-j 1`.

| Command | Exit | Result |
| --- | --- | --- |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test performance` | 0 | 9 passed, 0 failed, 0 ignored |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test performance -- --nocapture --test-threads=1` | 0 | 9 passed; dev draft mean 5.382 ms / max 6.399 ms, burst queue 0.402 ms / 8 frames mean 23.265 ms max 37.117 ms, idle 0 commits, scroll drift 0.000 pt |
| `cargo +1.99.1 test --profile release-quick --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test performance -- --nocapture --test-threads=1` | 0 | 9 passed; draft mean 0.988 ms / max 1.607 ms, burst queue 0.051 ms / 8 frames mean 3.305 ms max 4.902 ms |
| Baseline replay with restored `HEAD` `timeline.rs` (temporary probe under `apps/desktop/target/11.01-baseline/`) in `release-quick` | 0 | 2 passed; before draft mean 110.439 ms / max 131.580 ms, before burst 8 frames mean 234.779 ms max 352.529 ms exact 7,174 chars; `timeline.rs` restored hash verified |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test work_timeline --test artifact_cards --test artifact_export --test chart_views --test timeline --test answer_actions --test sources --test markdown --test branch_switch --test comparison --test attachment_send` | 0 | All targeted work/artifact/timeline/markdown/sources/branch/comparison suites passed (99 tests) |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | 0 | Clean |
| `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop -- --scene long-chat --snap "apps/desktop/target/long-chat.png" --tree "apps/desktop/target/long-chat.json" --settle` | 0 | `gpu init 78.0 ms`, first frame 116.19 ms, 1,046 instances, 447 layout nodes, 970 glyphs; capture/tree inspected (0 warnings, 451 elements) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace -j 1 --no-fail-fast` | 0 | **621 passed, 0 failed**, including 9 performance tests and all existing timeline/work/artifact/markdown/math tests |
| Live window probe (`apps/desktop/target/perf-live-probe.ps1`) for `dev` and `release-quick` (earlier task probe) | 0 | Startup, idle CPU/WS, clean `WM_CLOSE` exit 0, no leftover processes |

## Outstanding checks and limitations for review

- `release-quick` `--snap/--tree` is not available because this workspace's locked Rune dependency enables tooling flags only through the debug `json`/tooling path; enabling Rune's `tooling` feature would require a manifest/dependency change outside 11.01 scope. Optimized verification therefore uses the `release-quick` performance target and previously recorded live Win32 window probes; the acceptance capture/tree was generated with the required dev command.
- The before-tuning release-quick replay covers the identical 40-key draft-typing and 120-delta + completion burst inputs requested by review; other earlier baseline observations (headless scene first frame/tree/elements) were captured in debug only. Before-tuning scroll-anchor drift, live startup, idle CPU/working set and WER/soak behavior were not separately captured. Start-up measurements are sequential process launches without an OS filesystem-cache flush; idle CPU/working set are a 5 s window on the fixture scene, not a long-duration leak qualification.
- Visible dynamic rows (saved work/artifact/running or archived live artifact cards) rebuild individually whenever the timeline commits because their toggle state lives in out-of-scope thread-local modules; their siblings and the saved transcript structure stay memoized, and offscreen dynamic rows are not mounted. Adding explicit generation hooks in `views/work.rs` and `views/artifacts.rs` would be a separately scoped change.
- The earlier exploratory before probe that queued 120 chunks without a completion event (260 frames incomplete) is intentionally not used for the burst before/after claim; the comparable replay uses the same completion-bearing input and 8-frame drain as the after test.
- Phase 11 review remains pending. No release, publication, credential use, external service call or commit was performed.
