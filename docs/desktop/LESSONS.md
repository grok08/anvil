# Desktop implementation lessons

[Workflow](README.md) · [Rune reference](RUNE_REFERENCE.md)

Append a lesson only after reproducing it. Include date, task, exact revision, symptom, evidence, decision and retest condition. Keep active blockers and progress in [the tracker](PROGRESS.md).

## 2026-12-15 · Pre-plan Windows experiment

The temporary prototype ran outside this repository on Windows MSVC with Rust 1.99.1 and [Rune 0d8a953](https://github.com/anomalyco/rune/blob/0d8a953d5716d460fbbdbcd8b301b95527eefcb5/Cargo.toml). No workspace, product implementation or acceptance result carries over. Reproduce the findings in phase 00.

| Observation | Consequence |
| --- | --- |
| Five upstream overrides produced an unused winit warning. Four built without that warning | Reuse the four-entry Windows graph in the Rune reference. Check the actual lockfile on a version change |
| The headless runtime showed five successive text updates from an in-memory Anvil server with a scripted model. The reader ignored 11 keep-alives and observed completion | The current server boundary is sufficient for a local chat prototype. The probe did not exercise the full Rust scheduler, real model, steer or approval UI |
| Four existing Bun server tests passed for streaming, branching, steer conflict, heartbeat and approval behavior | Rerun them in 03.07 along with desktop integration tests |
| Clicking a web-style link returned the URL. Clicking a custom destination returned `anvil-cite:2` | Resolve the latter against the active turn’s source map. Do not use URL equality to recover a citation number |
| A table, syntax highlighting, Mermaid, bar and line charts and a composer appeared. Regular OpenMono WOFF2 decoded | Check bold, italic and actual font selection separately. Live window accessibility and crispness remain unverified |
| Inline and fenced equations still showed source in both the initial and two-second captures | Keep readable source and require a documented math decision. A feature flag alone is insufficient evidence |
| One text-only warm rebuild took 12.55 s, with an unoptimized executable of 103,152,128 bytes | These are single probe observations. Dependency downloads, a restarted build and lock waiting invalidate a clean cold-build estimate. Measure the actual workspace and release profile separately |

## 2026-12-16 · `02.03` · Rune `aa81e3a` · Narrow `SplitView` suppression and accessible state assertions

- **Reproduction & observed result:**
  1. `SplitView::main_min_width` with a 264 px sidebar and `main_min_width(360)` suppresses the rail to a zero-width/a11y-hidden slot on a 480 px window while `PaneState::is_open()` stays `true` (non-destructive suppression). Asserting `state.sidebar_pane.is_open() == false` for narrow windows fails; tests must check the effective `sidebar-pane` rect width (`<= 0.5`) and the toggle's `expanded == Some(false)` / `"Show sidebar"` label.
  2. Rune `ElementInfo` exposes `expanded`, `description` and `label` but has no `checked` field in this revision; button toggle/selection state is verifiable through `description` (`Selected filter`, `Selected conversation`), `expanded` and `a11y_json()`.
  3. `SplitView`'s built-in toggle is keyed `sidebar-toggle` and its sidebar slot is `sidebar-pane` with role region label `Sidebar`; clicking it updates `PaneState` and rebuilds the rail when open state changes.
- **Verified fix or explicit limitation:**
  1. Sidebar view builds an empty hidden placeholder when `sidebar_pane.is_open()` is false and relies on `SplitView` width suppression for narrow windows; tests assert rect width and expanded labels, not destructively mutating `PaneState`.
  2. Stable row keys `thread-row-{id}` and explicit visible/label/description text (`Selected`, `Running`, `Awaiting approval`, `Empty`) communicate state without color and test the actual button elements.
- **Affected reference, regression test & recheck:** [UI conventions](UI_SPEC.md), [02.03](phases/02-shell/03-sidebar.md), `apps/desktop/src/views/sidebar.rs`, and `apps/desktop/tests/sidebar.rs`.

## Future entry format

- Date, task ID and pin
- Reproduction and observed result
- Verified fix or explicit limitation
- Affected reference, regression test and when to recheck

## 2026-12-15 · `00.02` · Rune `0d8a953d5716d460fbbdbcd8b301b95527eefcb5` -> `aa81e3a7c68abbba6043c6735dde63c0686e14ef`

- **Reproduction & observed result:**
  1. Under pinned Rune `0d8a953d5716d460fbbdbcd8b301b95527eefcb5`, launching `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop` on Windows MSVC (`1.99.1`) hung the UI thread inside `CreateWindowExW` (`STYLE=0x06CF0000`, `IsWindowVisible == false`, `CLOAKED == 0`, `SendMessageTimeoutW(..., WM_NULL, SMTO_ABORTIFHUNG, 1000)` returned `ERROR_TIMEOUT` `1460`, `WM_CLOSE` never processed). `Win32Window::request_inner_size` (`crates/rune-window/src/win32/window.rs:291`) held `MutexGuard<WindowState>` across `SetWindowPos`, deadlocking on synchronous `WM_WINDOWPOSCHANGING`/`WM_NCCALCSIZE`.
  2. After bumping the pin to `aa81e3a7c68abbba6043c6735dde63c0686e14ef` (which fixes the Win32 `request_inner_size` lock drop), unoptimized (`opt-level = 0`) `dev` builds hit `STATUS_STACK_OVERFLOW` (`0xc00000fd`) on Windows' default 1 MB main-thread stack during first-frame setup, while `--profile release-quick` succeeded.
  3. In headless `--tree` JSON (`apps/desktop/target/empty.json`), Rune `ElementInfo.rect` is `[x, y, width, height]` (`rect[2] == 736.0` for a 736 px max-width region centered at `x = 144.0` inside `1024.0`), not `[x0, y0, x1, y1]`.
- **Verified fix or explicit limitation:**
  1. Bumped all six pinned/patched Rune entries in `apps/desktop/Cargo.toml` + `apps/desktop/Cargo.lock` to `aa81e3a7c68abbba6043c6735dde63c0686e14ef` (approved change; zero unused patches).
  2. Added `[profile.dev.package.rune] opt-level = 2` to `apps/desktop/Cargo.toml` (avoiding `opt-level = 1` miscompile caveats on rustc `1.99.1` noted upstream while preserving `[profile.dev] debug = 0`), resolving the Windows main-thread `dev` stack overflow so `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop` opens cleanly and exits with code 0 on `WM_CLOSE`.
  3. Updated `apps/desktop/tests/minimal_window.rs` to assert `region.rect[2]` as width (`<= 736.0`).
- **Affected reference, regression test & recheck:** [Rune reference](RUNE_REFERENCE.md) (originally documented `0d8a953`; `apps/desktop/Cargo.toml` & `apps/desktop/Cargo.lock` now pin `aa81e3a7c68abbba6043c6735dde63c0686e14ef` with `[profile.dev.package.rune] opt-level = 2`); `apps/desktop/tests/minimal_window.rs` + live `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop` verified passing.

## 2026-12-15 · `00.03` · Theme transitions, font magic validation, and extensible `AppState` in tests

- **Reproduction & observed result:**
  1. Toggling `state.dark` via `Key::Enter` / `Key::Text(" ")` on `theme-toggle` requires calling `rt.settle_all()` and stepping a frame before reading `"shell".fill` in headless tests, because Rune does not finalize surface fill updates until the post-press frame/settle pass.
  2. Accepting non-WOFF2 font slices without validating the 4-byte SFNT header (`0x00010000`, `OTTO`, `true`, `ttcf`) lets arbitrary corrupt bytes pass `decode_font_face`, breaking missing-face fallback detection.
  3. Exhaustive struct literals on `AppState` (e.g. `AppState { activations: 7 }`) in integration tests fail to compile once downstream tasks add fields like `pub dark: bool`.
- **Verified fix or explicit limitation:**
  1. Validated SFNT header tags inside `theme::decode_font_face` so corrupt payloads trigger fallback to `FALLBACK_MONO_FAMILY_STACK`.
  2. Used `rt.settle_all(); rt.frame(1.0 / 60.0);` in `apps/desktop/tests/theme_fonts.rs` after toggling the theme switch, and exposed `"Theme: Dark"`/`"Theme: Light"` in both visible text and the `switch` accessible name.
  3. Updated `apps/desktop/tests/minimal_window.rs` to use `..AppState::default()` so future `AppState` fields stay non-breaking.
- **Affected reference, regression test & recheck:** [UI conventions](UI_SPEC.md), [00.03](phases/00-foundation/03-theme-fonts.md), `apps/desktop/tests/theme_fonts.rs`, and `apps/desktop/tests/minimal_window.rs`.

## 2026-12-15 · `00.04` · Math worker waking, Link targets, Scroll viewport, and LineChart legend

- **Reproduction & observed result:**
  1. Even with `rune-kit`'s `math` feature enabled, `--at 2 --realtime` kept inline and `$$` equations as raw TeX fallback (`0` math `role="img"` nodes) until `math::Client` was stored in `AppState` and wired to `AppSpec::setup` (`set_waker`) and `AppSpec::poll` (`changed()`).
  2. Custom citation destinations like `[1](anvil-cite:1)` require `.link_targets(|u| ...)` filtering on `Markdown` if mixed with untrusted schemes, and `.on_link` delivers the exact destination string.
  3. Vertical scroll containers use `.scroll(rune::ScrollSpec::default())` (there is no `.scroll_y()` on `El`) and require `.min_h(0.0).shrink()` inside a full-height parent; scrolling shifts prior pointer coordinates for elements inside the viewport.
  4. `LineChart` suppresses its series legend header when `series.len() == 1` and `hovered` is `None`.
- **Verified fix or explicit limitation:**
  1. Added `MathClient(Arc<math::Client>)` in `apps/desktop/src/app.rs` wired into `AppSpec::setup` and `AppSpec::poll`, enabling KaTeX rasterization on delayed frames while retaining first-frame TeX fallback.
  2. Configured `.link_targets(allows_probe_link)` (`anvil-cite:`, `https://`, `http://`) and pinned `probe-header` above the scrollable viewport in `apps/desktop/src/views/probe.rs`.
  3. Added a second series (`Target`) to `apps/desktop/tests/fixtures/rendering/charts.spec` so both series labels appear in `LineChart`'s legend.
- **Affected reference, regression test & recheck:** [Rune reference](RUNE_REFERENCE.md), [00.04](phases/00-foundation/04-rendering-probe.md), `apps/desktop/src/views/probe.rs`, `apps/desktop/tests/rendering_probe.rs`, and `apps/desktop/target/rendering-delayed.json`.

## 2026-12-16 · `02.05` · Rune `aa81e3a` · Scoped timeline scroll restore and composer key placement

- **Reproduction & observed result:**
  1. In pinned Rune `aa81e3a`, `El::on_scroll_offset` takes only `Fn(ScrollPos) + 'static` (no state access), while `El::on_at_bottom` and `El::on_mount` take `&mut S`; only `on_mount` also receives `&mut Tx`. Switching scope keys remounts the transcript scroll container, so a saved per-scope offset needs a shared `Arc<Mutex<HashMap<...>>>` for the view observer and an `on_mount` handler on the ready content root to issue `tx.scroll_to_y` or `tx.scroll_to_bottom_instant`.
  2. On the first layout of a freshly mounted scope's small loading view, Rune reports `on_at_bottom(true)` and `on_scroll_offset(0)`; without guarding those reports with `restore_pending`, they overwrite a saved detached offset/follow state before the ready snapshot mounts. Guarded restore passed independent A/B offset tests within 2 pt, and detached append tests kept the offset within 1.5 pt.
  3. `rune_kit::TextArea` exposes no builder `.key(...)`; key the built `El` (`TextArea::new(...).build(kit).key(KEY)`) and request focus on that key so the inner textbox receives focus.
- **Verified fix or explicit limitation:**
  1. Stored per-scope scroll state in `TimelineScrollStore` in `apps/desktop/src/app.rs`; attached `on_scroll_offset` through an `Arc` clone, `on_at_bottom` state updates with `restore_pending` suppression, and `on_mount` restore on `timeline-ready-{scope}` content roots.
  2. Keyed scroll viewport `timeline-scroll-{sanitized scope}` and used `ScrollSpec { stick_bottom: follow_bottom }`; detached scrolling keeps new turns from yanking the view and `Jump to latest` calls `tx.scroll_to_bottom_instant` after restoring follow intent.
- **Affected reference, regression test & recheck:** [UI conventions](UI_SPEC.md), [02.05](phases/02-shell/05-timeline.md), `apps/desktop/src/views/timeline.rs`, `apps/desktop/src/views/composer.rs`, and `apps/desktop/tests/timeline.rs`.

## 2026-12-16 · `03.01` · Rune `aa81e3a` · Composer Enter/IME semantics and off-thread draft acks

- **Reproduction & observed result:**
  1. A multiline `TextArea` with default `return_inserts_newline(false)` fires `on_submit` on plain Enter, inserts `\n` on `Shift+Enter`, and suppresses both during an active IME preedit (`rt.ime(Ime::Preedit(..))` then Enter leaves text/composing state unchanged); `Ime::Commit` updates text and fires `on_change`.
  2. `on_change` fires only after user content-revision changes; programmatic `TextEdit::replace_text` (starter prompts, scope transitions, accept clears) does not fire it, so those paths must explicitly record/schedule draft persistence.
  3. `rune::dirs::AppDirs::rooted(root, APP_DIR_ID)` places the drafts file at `<root>/data/<id>/drafts.v1` (and `AppDirs::new` honors `RUNE_DIRS_ROOT`), letting tests exercise real file relaunch without touching user app data.
- **Verified fix or explicit limitation:**
  1. Kept the default chat-composer `TextArea` semantics and guarded `submit_composer` on `draft.is_composing()` and trimmed non-empty text; `acknowledge_submission` clears only a matching pending submission's unchanged draft so newer edits and stale acks are preserved.
  2. `DraftStore` uses a dedicated writer thread plus monotonic revisions, applied acks in `app::poll` after wiring the draft waker in `app::setup`; stale/duplicate acks and superseded failures are ignored, and incognito scopes are excluded before queueing.
- **Affected reference, regression test & recheck:** [UI conventions](UI_SPEC.md), [03.01](phases/03-chat/01-composer.md), `apps/desktop/src/drafts.rs`, `apps/desktop/src/app.rs`, `apps/desktop/src/views/composer.rs`, and `apps/desktop/tests/composer.rs`.

## 2026-12-17 · `04.01` · Rune `aa81e3a` · Markdown bidi isolates, trailing whitespace and clipboard requests

- **Reproduction & observed result:**
  1. `rune_kit::Markdown` applies `rune::text::ltr_units` + `El::isolate`, so `ElementInfo.text` for ASCII symbol words (`{"output":...}`, `approved-by-desktop`) contains U+2066/U+2069 LRI/PDI markers. Raw saved-answer substring assertions fail if those prose items are rendered by Markdown; a selectable plain `text` node inside the same shared renderer keeps the exact raw text while Markdown constructs use `Markdown`. Treating any two underscores as Markdown misclassified snake_case identifiers (`active_path_turn_ids`); CommonMark only forms underscore emphasis at non-intraword boundaries, so `has_emphasis_underscore` ignores intraword runs.
  2. Markdown trims trailing horizontal whitespace from paragraphs, so a streaming delta ending in a space loses that space in the drawn text. Appending a zero-width non-joiner to the render-only source when it ends in space/tab preserves the trailing space without modifying stored answer text (plain prose does not need it).
  3. `rune_kit::CopyButton::new(payload).bind(&state, |s| s.markdown_copy_state(&key))` writes through `Tx::copy`, observable in headless tests via `Runtime::take_copy_request()`; bound confirmation reverts only when `CopyButtonState::poll(t)` is called from `app::poll`. `.selectable(true).copy_source(true)` plus `tx.select_all_text(key)` and Cmd/Ctrl+C copies raw Markdown source via Rune's clipboard path; `PaintCommand::Text` runs expose actual syntax span colours for tests.
- **Verified fix or explicit limitation:** added `apps/desktop/src/views/markdown.rs` with scoped item/block/code/copy keys, plain-prose fast path, per-block copy state in `AppState`, and `apps/desktop/tests/markdown.rs` coverage for streaming partial constructs, replacement, syntax colours, copy fidelity and math in both themes.
- **Affected reference, regression test & recheck:** [UI conventions](UI_SPEC.md), [Rune reference](RUNE_REFERENCE.md), [04.01](phases/04-answers/01-markdown.md), `apps/desktop/src/views/markdown.rs`, `apps/desktop/tests/markdown.rs`; recheck after any Rune pin bump, especially Markdown bidi, whitespace trimming, `CodeFrame` and `CopyButton` APIs.

## 2026-12-17 · `04.03` · Rune `aa81e3a` · Citation input transforms, link focus scope and scripted dark captures

- **Reproduction & observed result:**
  1. `rune_kit::Markdown::input_transform(InputTransform)` applies raw-byte insertion edits before parsing while `copy_source(true)` still copies the original raw source verbatim. Rewriting the source string directly with `linkify_valid_citations` would put `(anvil-cite:n)` into copied Markdown; converting the parser's insertions at the parsed slice (keyed by source IDs) keeps raw copy fidelity and streaming tail transforms correct.
  2. `Tx::focus_in(item_key, link_destination, true)` restores keyboard focus to an inline Markdown link inside its scoped text root; `Tx::focus` by link destination alone is ambiguous when two turns share `anvil-cite:1`.
  3. A `--script` file must be a JSON array (or `{"events":[...]}`). A bare single event object ran without toggling the theme; wrapping `{"t":0.10,"type":"tap","key":"theme-toggle"}` in an array produced the expected `Theme: Dark` capture.
- **Verified fix or explicit limitation:** `apps/desktop/src/views/markdown.rs` uses `InputTransform` built from `linkify_valid_citations`; `apps/desktop/src/views/sources.rs` stores item-scoped focus triggers and uses `focus_in` on dismissal; `apps/desktop/src/worker.rs` provides the injected `ExternalOpener` seam with `RecordingOpener` for tests.
- **Affected reference, regression test & recheck:** [04.03](phases/04-answers/03-sources.md), `apps/desktop/src/views/markdown.rs`, `apps/desktop/src/views/sources.rs`, `apps/desktop/tests/sources.rs`; recheck after any Rune pin bump affecting Markdown transforms, link callbacks or focus APIs.

## 2026-12-17 · `04.04` · Rune `aa81e3a` · Saved work summaries, live auto-collapse and scoped toggles

- **Reproduction & observed result:**
  1. Default-collapsing saved completed work hid persisted `ReasoningSummary` items: `chat_integration` (`desktop_steer_conflict_reconciles_then_replaces_branch_and_thread_switch_keeps_both_saved`) and the existing `timeline` failed-turn check expect every persisted non-user item's text in the rendered transcript after reload. Live completion auto-collapse is a transition, not a saved-turn default.
  2. In pinned `aa81e3a`, a Rune `on_press` handler that mutates only a scoped thread-local keyed UI map (without mutating `AppState`) still rebuilds the view on the next frame, so saved work toggles stayed stable in headless tests with a scoped map keyed by server/thread/turn.
  3. An already-terminal live turn seeded by a deterministic scene triggers `maybe_dispatch_completion_refreshes` -> snapshot request on render unless the scene marks `completed_refresh_turns` for that thread/turn, which would break zero-network scene assertions.
- **Verified fix or explicit limitation:**
  1. `apps/desktop/src/views/work.rs` renders saved turn work expanded by default (users can collapse with a persistent scoped toggle); live turns start expanded while active and `LiveTurn.work_panel` (`turn.rs`) auto-collapses once on terminal completion, with user re-expansion preserved thereafter.
  2. Live UI state lives on `LiveTurn`; saved toggle overrides use a scoped keyed map keyed by the shared Markdown server/thread/turn scope, not a global timeline model.
  3. `scenes::work` seeds `completed_refresh_turns` for its failed live turn so the scene stays zero-network while visibly rendering expanded details and error.
- **Affected reference, regression test & recheck:** [04.04](phases/04-answers/04-work-timeline.md), `apps/desktop/src/views/work.rs`, `apps/desktop/src/turn.rs`, `apps/desktop/tests/work_timeline.rs`; recheck after any Rune input/rebuild or turn-finalization change.

## 2026-12-17 · `06.02` · Rune `aa81e3a` · Per-thread write serialization for memory-mode PATCH updates

- **Reproduction & observed result:**
  1. `WorkerHandle::spawn_with_registry` starts `WORKER_CONCURRENCY = 8` worker threads sharing the command receiver. Holding the first `PATCH /threads/:id/memory-mode` in a gated test transport still let a second mode selection dispatch another PATCH on a different worker thread; the transport recorded both calls while the first gate was blocked, creating nondeterministic server write ordering and stale snapshot metadata order risk.
  2. When the first mode request was still blocked, a queued latest selection could be acknowledged before the earlier request if both were dispatched concurrently; pending/error status must reflect the latest user choice and only acknowledged replies may change the active label.
- **Verified fix or explicit limitation:**
  1. `AppState::queued_memory_modes` holds one latest desired mode per thread whenever `pending_memory_modes` already has an in-flight request for that thread; only one `UpdateThreadMemoryMode` command is dispatched per thread. `apply_memory_mode_reply` applies the acknowledged summary at reply-time metadata order to the target scope, clears errors, then dispatches any queued latest mode.
  2. Switching back to the in-flight mode removes the queued override. Selecting another conversation or new chat hides the pending status for the inactive thread; its late acknowledgement updates only that thread's scope/summary. Reconnect and thread deletion clear pending/queued memory-mode state, and rejection preserves the current mode/draft and stores a scoped error.
- **Affected reference, regression test & recheck:** [06.02](phases/06-memory/02-memory-mode.md), `apps/desktop/src/app.rs`, `apps/desktop/tests/memory_mode.rs` (`switching_modes_during_inflight_request_applies_latest_acknowledged_mode`, `inactive_thread_memory_mode_response_cannot_alter_current_label`); recheck after any worker concurrency, mode-route request, or reply-ordering change.

## 2026-12-17 — `06.03` — Rune `aa81e3a` — Scope + generation guards for memory inspector snapshots

- **Reproduction & observed result:**
  1. A memory snapshot reply can arrive after `select_project` changes scope or after a newer explicit refresh for the same scope. Tracking only the request ID is insufficient once the UI lets an old request stay in flight; storing `scope_key` and a monotonic `request_generation` beside `status_scope_key`/`loaded_scope_key` and rejecting mismatches in `apply_memory_snapshot_reply` discards both delayed global replies after a project switch and older same-scope refresh replies.
  2. `Cx::window_size()` lets the workspace view size the inline right drawer (`304` px normally, `216` px under `900` px window width) while keeping bounded scroll and zero overflow warnings at `720x640`; the drawer uses `on_key_preview` Escape plus `Tx::focus_in(trigger_scope, trigger_key)` to restore focus to the scoped pill or top-bar trigger.
  3. GET `/api/memory` requires explicit `projectId=global` for the no-project scope and percent-encoded project IDs; `wait=1` is appropriate only on an explicit refresh, not on open/scope/retry fetches.
- **Verified fix or explicit limitation:** `apps/desktop/src/views/memory.rs` renders read-only profile/facts/episodes/turn citations and four-bucket turn pills; `apps/desktop/src/app.rs` guards replies by scope and generation; `apps/desktop/crates/anvil-client/src/http.rs` adds the scoped GET; `apps/desktop/tests/memory_inspector.rs` covers all acceptance cases and the deterministic zero-network scene.
- **Affected reference, regression test & recheck:** [06.03](phases/06-memory/03-memory-inspector.md), `apps/desktop/src/views/memory.rs`, `apps/desktop/src/app.rs`, `apps/desktop/tests/memory_inspector.rs`; recheck after any memory snapshot scope, worker concurrency, drawer layout or focus-restoration change.

## 2026-12-17 — `07.01` — Bun 1.4 multipart filenames: no `filename*`, raw UTF-8 works

- **Reproduction & observed result:** Probing Bun 1.4 `Request.formData()` (the parser behind Hono `parseBody` on the Anvil server) extreme multipart filename forms: a raw UTF-8 `filename="café.bin"` round-trips exactly; `filename="caf_.bin"; filename*=UTF-8''caf%C3%A9.bin` yields the ASCII `filename` (`filename*` is ignored when both are present); a lone `filename*=...` part is parsed as a plain text field, not a `File` at all; and `\"` inside the quoted name is retained literally rather than unescaped. RFC 5987 `filename*`, the usual fix for non-ASCII names, therefore breaks uploads against this server.
- **Verified fix or explicit limitation:** `apps/desktop/crates/anvil-client/src/attachments.rs` sends one quoted `filename="..."` with non-ASCII passed through as UTF-8 and only control characters (CR/LF included), `"`, and `\` replaced with `_`, which cannot inject part headers. Download parsing still accepts a lone `filename*` from other servers. Covered by `apps/desktop/crates/anvil-client/tests/attachment_transport.rs` (`non_ascii_filename_is_sent_as_raw_utf8_and_thread_part_omitted`, `unsafe_filename_characters_cannot_inject_part_headers`).
- **Affected reference, regression test & recheck:** [07.01](phases/07-attachments/01-attachment-transport.md), `apps/server/src/app.ts` (`sanitizeAttachmentFilename` independently strips controls/basenames); recheck after a Bun/Hono upgrade before changing the filename encoding.

## 2026-12-17 · `07.02` · Windows host · Parallel clippy crashes; serialize with `-j 1`

- **Reproduction & observed result:** The card's parallel `cargo +1.99.1 clippy ... --all-targets -- -D warnings` crashed multiple unrelated test targets (`answer_actions`, `composer`, `app_runtime`, `steer_stop`, `profile_facts`) with clippy-driver `STATUS_STACK_BUFFER_OVERRUN` (`0xc0000409`, exit 101) on this Windows host, although the same targets compile under `cargo test`. The identical command with `-j 1` finished exit 0 in ~22 s. This matches the serialized `-j 1` Cargo caveat already noted at the Phase 06 review.
- **Verified fix or explicit limitation:** No code change; run clippy (and other heavy `--all-targets` checks) with `-j 1` on this host and record both the parallel crash and the serialized pass rather than treating the driver crash as a lint failure.
- **Affected reference, regression test & recheck:** [07.02](phases/07-attachments/02-file-input.md) verification; recheck after a Rust/clippy upgrade or on a different host before dropping the serialization.

## 2026-12-17 · `07.03` · Rune `aa81e3a` · `.flex_wrap()` exists and wraps chip rows

- **Reproduction & observed result:** The `07.02` evidence recorded that Rune (`aa81e3a`) has no flex-wrap container and that six staged chips overflowed a single-row bar. Adding per-chip Retry/Remove buttons in `07.03` reproduced the overflow on the deterministic `staging`/`upload` scenes (`composer-attachment-local-att-4` 483 pt past its parent). Appending `.flex_wrap()` to the chip bar row made the same four chips wrap onto a second row inside the 736 pt content column with zero overflow warnings.
- **Verified fix or explicit limitation:** Use `.flex_wrap()` on wrapping chip/button rows instead of accepting single-row overflow; keep long status text inside chips truncating. Verified by `apps/desktop/tests/staging.rs::staging_scene_is_registered_with_all_chip_states` and the `upload` scene overflow assertion in `tests/file_input.rs`, plus inspected `staging` capture/tree.
- **Affected reference, regression test & recheck:** [07.03](phases/07-attachments/03-staging.md), `apps/desktop/src/views/attachments.rs`; recheck after a Rune revision bump before relying on single-row chip geometry.

## 2026-12-17 · `07.04` · Rune `aa81e3a` · A builder variable that is never returned drops the whole subtree

- **Reproduction & observed result:** The stored-attachment row in `views/attachments.rs` built filename/size/status into a `row` variable but the function returned only the separately built Download `button`. The capture/tree showed the button but no row key and no filename text, and rustc warned `value assigned to row is never read` for each conditional `row = row.child(...)` — the warning was the only signal that the built subtree was being dropped.
- **Verified fix or explicit limitation:** Return the container (`row.child(button)`) and treat any `unused_assignments` warning on an `El` builder variable as a dropped-subtree bug, not noise. Covered by `apps/desktop/tests/attachment_send.rs` element-key counts for saved attachment rows.
- **Affected reference, regression test & recheck:** [07.04](phases/07-attachments/04-attachment-send.md), `apps/desktop/src/views/attachments.rs`; recheck whenever a view helper builds a container in a local and returns a different expression.

## 2026-12-18 · `08.01` · Chart row map order and deterministic typed sorting

- **Reproduction & observed result:**
  1. Protocol `ChartRow` is `BTreeMap<String, ChartRowValue>`, so decoded rows lose JSON object key insertion order. The web view derives implicit `columns` from first-seen `Object.keys` order; deriving from the Rust map yields stable lexicographic key order instead. Fixtures without explicit `columns` keep row keys already in sorted order (`pie-data`, `area-data`, `columns-empty`, `data-takes-precedence`) so web and Rust normalization match; explicit columns always preserve declared order.
  2. Web table sorting uses numeric `asNumber` when both cells parse after stripping `$`, `,` and `%`, otherwise `localeCompare`. Rust mirrors the typed numeric/string fallback and stable sort, but uses Unicode scalar string comparison instead of locale-dependent `localeCompare`; null/missing stringify as `""`, booleans as `"true"`/`"false"`, and numbers use JavaScript-style integer formatting.
  3. `apps/desktop/crates/anvil-client/tests/validate-fixtures.ts` imports `parseChartArtifact` and `chartSpecToCsv` from `apps/web/src/components/ChartArtifactView.tsx` directly under Bun, so representative chart fixtures share exact normalized metadata and CSV byte expectations between the validator and Rust `chart_data` tests.
- **Verified fix or explicit limitation:** `apps/desktop/crates/anvil-client/src/charts.rs` normalizes via the protocol DTO with stable sorted implicit columns, typed stable sorting gated by `sortable`, and web-equivalent CSV escaping; `tests/chart_data.rs` and the validator cover paired `data`/`rows`, mixed/currency/percent cells, disabled sorting, malformed/empty input and all success/invalid chart fixtures. Recheck if protocol `ChartRow` stops using `BTreeMap` or a locale-aware collation is required.
- **Affected reference, regression test & recheck:** [08.01](phases/08-artifacts/01-chart-data.md), [PROGRESS](PROGRESS.md#0801), `apps/desktop/crates/anvil-client/src/charts.rs`, `apps/desktop/crates/anvil-client/tests/chart_data.rs`, `apps/desktop/crates/anvil-client/tests/validate-fixtures.ts`.

## 2026-12-18 · `08.02` · Rune `aa81e3a` · Nested wrapping toolbar rows overlap controls

- **Reproduction & observed result:** Building a card toolbar as `row().flex_wrap()` with a growing metadata text followed by a nested `row().flex_wrap()` of Source/Expand/Copy buttons caused the nested controls to overlap in Rune `aa81e3a`: in the `artifact_cards` headless test, the Expand rect `[844.55, 182.25, 52, 20]` intersected the Copy rect `[870, 180.25, 118, 24]`, so a pointer click on Expand hit Copy instead and did not toggle expansion. Layout overflow warnings stayed empty, so only element-rect assertions caught it.
- **Verified fix or explicit limitation:** Put the metadata text and controls in separate full-width rows inside a `col()` toolbar (controls `row().w_full().min_w(0).flex_wrap()` with no growing nested sibling). Added rect-order assertions in `apps/desktop/tests/artifact_cards.rs` proving Source < Expand < Copy without overlap; headless repeated clicks also reset hover before clicking reflowed controls.
- **Affected reference, regression test & recheck:** [08.02](phases/08-artifacts/02-artifact-cards.md), [PROGRESS](PROGRESS.md#0802), `apps/desktop/src/views/artifacts.rs`, `apps/desktop/tests/artifact_cards.rs`; recheck after any Rune layout/flex revision or when nesting wrapping rows inside a growing row.

## 2026-12-18 · `08.03` · Rune `aa81e3a` · Native chart label overflow, internal duplicate keys and `TableState`

- **Reproduction & observed result:**
  1. `rune_kit::LineChart` and `BarChart` render x-axis labels as single-line text in equal `w_frac(1/n)` band slots. Full 31–37 character category labels overflowed at the compact `720x640` test window (`LineChart` x-axis label escaped its parent by `66.35 pt`); truncating only `BarChart` labels was not enough. Mirroring the web tick truncation (`> 12` chars -> first 11 + `…`) for both native charts and rendering the full category names in a separate wrapping legend (`chart_categories_key`) removed the overflow while keeping 6/6 chart tests warning-free.
  2. Native chart internals reuse unprefixed keys (`frame`, `grid`, `marks`, `bands`, `x-axis`, `y-axis`, `y-N`), so two charts in one scene appear in `Runtime::duplicate_keys()` even though all Anvil-scoped card keys are unique. `charts` scene assertions check uniqueness only for keys prefixed by each scoped card instead of asserting an empty global list.
  3. `rune_kit::Table` requires `TableState` refs from the app state via `Fn(&S) -> &TableState` / `Fn(&mut S) -> &mut TableState`, but `TableState` is neither `Clone`, `Debug`, nor `PartialEq`; storing it directly in `AppState` (which derives those) would require a derive removal/impl rewrite. The 08.03 table therefore renders native Rune `col`/`row`/`text` with `table`/`row`/`rowgroup`/`columnheader`/`cell` roles and scoped sort state in `AppState::chart_views`.
- **Verified fix or explicit limitation:** `apps/desktop/src/views/charts.rs` stores chart type, hidden series and sort state per scoped card in `AppState::chart_views`, uses `BarChart`/`LineChart` for native bar/line views, maps Area/Pie to clearly labeled tables while preserving the requested type, prevents hiding the last series, and truncates display ticks with full labels retained in a category legend/table. `apps/desktop/tests/chart_views.rs` (6/6 passed) covers all five types, negative/missing values, two series, long labels, sorting/disabled sorting, invalid JSON, gating, theme and compact resize persistence. Under the approved note scope extension, `apps/desktop/tests/artifact_cards.rs` (5/5 passed) was updated at the three former `"Chart preview placeholder"` assertions to verify the native 08.03 chart type button, native bar/line keys and accessible band labels, shown table cells, and absence of the old placeholder while preserving all SVG/HTML placeholder, copy/source/expand, gating and preview-log checks.
- **Affected reference, regression test & recheck:** [08.03](phases/08-artifacts/03-chart-views.md), [PROGRESS](PROGRESS.md#0803), `apps/desktop/src/views/charts.rs`, `apps/desktop/src/app.rs`, `apps/desktop/src/scenes.rs`, `apps/desktop/tests/chart_views.rs`, `apps/desktop/tests/artifact_cards.rs`; recheck after any Rune chart/layout revision or if `TableState` gains clone/debug traits.

## 2026-12-18 · `08.04` · Rune `aa81e3a` · Safe SVG preflight, worker write seams and bounded preview caches

- **Reproduction & observed result:**
  1. `rune::svg_rgba_with_options` (locked `svg` feature only; vector-only `resvg` with no `svg-text`/`svg-raster`) renders local static vector SVG synchronously to straight RGBA with no network/filesystem access, and `rune::Pixels::from_rgba` + `El::pixels_fit` displays it (`role="img"`, 320×120 source rendered 512×192 at max side 512). Rune's `sanitize_svg` is icon-only (rejects `<defs>`/gradients/text), so the preview uses a separate fail-closed XML-ish preflight that rejects active/external content before rasterizing; unknown/unsupported elements including `<text>` fall back to inert source instead of rendering incompletely.
  2. Rune's `Tx::save_file` callback runs as a later-frame action; in headless tests `Runtime::resolve_file_dialog(Some(path)/None)` drives it. Worker file writes need a test seam (`RuntimeState::with_export_writer`) so exact path/bytes/overwrite/thread can be asserted without touching disk. On Windows, `PathBuf::from(r"C:\exports\")` still yields `file_name() == Some("exports")`; validating raw trailing separators explicitly is required to reject directory-style save paths.
  3. Thread-local SVG preview results and diagnostics grow without bound if keyed only by card content across scenes/threads. Cache 24 entries / diagnostics 64 entries with overwrite per scoped card and explicit reset/drain helpers kept repeated renders and 100 synthetic cards bounded.
- **Verified fix or explicit limitation:** `export.rs` provides slug-sanitized suggested names, filename/path validation, exclusive-create production writer with explicit overwrite confirmation, exact CSV bytes gated by `exportCsv`, and bounded SVG preflight/render/cache; `worker.rs` adds `Command::WriteExport`/`ExportWritten`/`ExportConflict`; `app.rs` routes save-dialog results, worker replies, overwrite confirm/cancel and reconnect cleanup. `apps/desktop/tests/artifact_export.rs` (13/13 passed) covers cancel/invalid filename/write failure/CSV disabled/exact bytes/malformed+external SVG/local render with zero network, dark/compact scene and bounds. Under the approved note scope extension, `apps/desktop/tests/artifact_cards.rs` (5/5 passed) updated only its two stale `"SVG preview placeholder"` assertions to assert the rendered SVG image and absence of the old placeholder.
- **Affected reference, regression test & recheck:** [08.04](phases/08-artifacts/04-artifact-export.md), [PROGRESS](PROGRESS.md#0804), `apps/desktop/src/export.rs`, `apps/desktop/src/worker.rs`, `apps/desktop/src/app.rs`, `apps/desktop/src/views/artifacts.rs`, `apps/desktop/src/views/charts.rs`, `apps/desktop/tests/artifact_export.rs`, `apps/desktop/tests/artifact_cards.rs`; recheck after any Rune pin/feature change (`svg-text`, SVG budget/cache behavior) or export/dialog contract change.

## 2026-12-18 · `08.05` · Rune `aa81e3a` · Inert highlighted HTML handoff and no per-artifact browser target

- **Reproduction & observed result:**
  1. The existing web client's sandboxed preview (`apps/web/src/components/ArtifactCard.tsx` + `artifact-document.ts`) builds an `iframe sandbox="allow-scripts"` `srcDoc={buildArtifactSrcDoc(artifact)}` inline from the thread data already loaded by `apps/web/src/App.tsx`; the client has no router/query route or per-artifact identity that a browser URL could use to open one saved artifact. Adding a new server route is outside scope, and opening raw temporary/exported files would break the isolation rule, so an Open in Browser action cannot be made reliable without a dead/unsafe path.
  2. Rune/rune-kit's built-in syntax highlighter supports `"html"` (`Highlighter::builtin().highlight(Some("html"), content)`), and `SyntaxTheme::from_kit(kit).spans(&highlights, 0)` passed into `rune::text(content).spans(spans)` paints real theme syntax-color runs while keeping `ElementInfo.text`, `selectable(true)`, copy requests and export bytes exactly equal to the raw HTML source. `.wrap_anywhere()` kept the long benign fixtures warning-free at the compact `720x640` window.
  3. Once completed HTML renders its raw source as inert text, the old 08.02 scene assertion that the whole tree must not contain `<div class="dashboard">` becomes stale because that literal markup now appears in the selectable source node (it is still not active/embedded markup). It was replaced under the pre-approved stale-assertion scope with an assertion that `html_source_key` holds the exact raw text and no iframe/webview descendants exist; the old `HTML preview placeholder` text assertion was likewise updated to the new inert-source surface.
- **Verified fix or explicit limitation:** `apps/desktop/src/views/artifacts.rs::render_html_preview` renders completed HTML only as inert highlighted source plus an explicit `Open in Browser is unavailable ... use Export .html` note; no Open in Browser control exists, no embedded web engine/iframe is created, and Copy/Export remain exact raw content without auto-opening. `apps/desktop/src/scenes.rs::html` registers the deterministic scene with inline-script, malformed-head, external-reference and failed-incomplete cases. `apps/desktop/tests/html_handoff.rs` (5/5) covers the isolation, exact copy/export, offline fallback, completion gate, no dead action and light/dark/compact scene assertions.
- **Affected reference, regression test & recheck:** [08.05](phases/08-artifacts/05-html-handoff.md), [PROGRESS](PROGRESS.md#0805), `apps/desktop/src/views/artifacts.rs`, `apps/desktop/src/scenes.rs`, `apps/desktop/tests/html_handoff.rs`, `apps/desktop/tests/artifact_cards.rs`; recheck if the web client later gains a documented per-artifact sandboxed preview route/identity that could safely replace the inert handoff, or after a Rune syntax/highlighter API change.

## 2026-12-18 · `09.03` · Concurrent worker replies make fixed-order loopback responses flaky

- **Reproduction & observed result:** After Copilot `authorized` (or confirmed disconnect), the app dispatches the provider-auth refresh and catalog refresh on separate worker threads. A loopback `TestServer` scripted with a fixed `Vec<CannedResponse>` popped whichever request arrived first; one `copilot` run received the catalog JSON on `GET /api/providers/auth` and failed schema decoding (column 89), while an earlier run passed by luck.
- **Verified fix or explicit limitation:** Routes requests by method/path (and an atomic counter where the same path has different successive answers) through `TestResponse::handler` + `support::send_response` instead of relying on cross-endpoint response order. Repeat runs (default threads and `--test-threads=4`) passed 24/24.
- **Affected reference, regression test & recheck:** [09.03](phases/09-services/03-copilot.md), [PROGRESS](PROGRESS.md#0903), `apps/desktop/tests/copilot.rs` (`route_copilot_loopback`, `secrets_are_redacted_from_debug_ui_a11y_commands_and_no_persistence_writes`); recheck when adding loopback tests that trigger more than one concurrent worker command.
