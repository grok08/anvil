# Anvil Desktop Windows release qualification (task 11.05)

**Date:** 2026-12-20
**Task:** [11.05 · Qualify the Windows build for handoff](../../../docs/desktop/phases/11-release/05-release-check.md)
**Version:** `0.1.0`
**Qualified artifact revision:** base commit `45d500af98a0b4b45e67a5cbe81e12495da4c634` plus the current uncommitted working tree containing tasks `00.01`–`11.04` (after the 2026-12-20 11.03 review correction) and this `11.05` release qualification target/fixtures/report. The exact installer was produced by the 11.04 rebuild and was **not rebuilt** for 11.05. The earlier `d6ca4033…` installer was withdrawn after the Phase 11 review and its qualification evidence is historical only.
**Scope:** Local release qualification only. No publication, signing, commits, OS feature/settings changes, real credentials/`.env`, personal chats/data, live provider calls or real user profile installs. Every install, shortcut, app-data, temp, log and screenshot path lives under fresh exclusive directories in ignored `apps/desktop/target/` with process-only whitelisted environment overrides. All fixture content and provider key sentinels are synthetic. The packaged installer/payload was not rebuilt during this task.

## Result

The exact local unsigned Windows installer and payload rebuilt by 11.04 were re-verified by SHA-256 and exercised as an installed per-user application in a fresh disposable environment on this Windows host:

- Installer/payload hashes and sizes, footer hash, stage inventory and manifest, all ten `SHA256SUMS.txt` entries, bundled skills, licenses and no-secret hygiene passed (`release_artifacts_match_qualified_identity_checksums_and_manifest_opt_in`).
- Clean install, upgrade, rollback, uninstall, isolated shortcut creation/removal and preservation of isolated user data passed (`installed_release_lifecycle_upgrade_rollback_uninstall_preserves_data_opt_in`).
- The installed `release-quick` GUI launched with only a whitelisted isolated environment (`PATH` limited to `%SystemRoot%\System32;%SystemRoot`, no global Bun/Rust/repository paths), started its packaged managed server on loopback `3001`, served the packaged web client, persisted project/memory/file/thread data across a real desktop restart and left no orphaned process or open port after `WM_CLOSE` (`installed_release_gui_managed_server_memory_files_restart_no_orphan_opt_in`).
- The installed GUI opened offline against an explicit dead server address, reconnected through the real settings `Switch server` action after a scripted local fixture started, preserved the explicit external server across desktop exit, and failed closed without adopting or killing a healthy listener already occupying managed port `3001` (`installed_release_gui_offline_reconnect_survival_and_port_conflict_opt_in`).
- **New regression:** a verified copy of the released executable beside an incomplete empty `server/` directory, with an exclusive unrelated loopback listener bound by the test on port `3001`, reported the discovery error at startup, opened Settings through Windows UI Automation, displayed the visible Reset server failure message, and produced **zero** connections to the unrelated listener before or after Reset server (including the health observation window). `WM_CLOSE` exited 0 with no orphan process (`installed_release_gui_broken_install_reset_fails_closed_zero_unrelated_connections_opt_in`).
- The installed GUI rendered the explicit web-parity outcomes from an isolated scripted fixture: valid inline/display/fenced math and native bar/line charts plus labeled Area/Pie table fallbacks, inert HTML source (no rendered heading/execution) with `Export .html`, SVG preview, a 1000-turn saved thread tail, and a 120-segment comparison candidate stream with an approval card and explicit `Adopt candidate` branch switch (`installed_release_gui_web_parity_and_comparison_opt_in`). A real `PrintWindow` screenshot of the installed window was inspected; it shows the inert highlighted HTML source, unavailable-browser guidance, validated source count, answer actions including Compare, and the real sidebar threads.

## Release recommendation

Local handoff qualification for this exact unsigned `0.1.0` build is **PASS with documented manual/blocked gaps** for local restricted distribution/handoff only. Do **not** treat this as approval to publish externally or as a pristine-host/signing/live-provider/screen-reader sign-off. Task 11.05 does not approve Phase 11; the independent phase review decision remains separate in the tracker.

## Build identity and checksums

| Item | Value |
| --- | --- |
| App/package version | `0.1.0` (`package.json`, `apps/server/package.json`, `apps/web/package.json`, `apps/desktop/Cargo.toml` all agree) |
| Build profile | `release-quick` (`lto = false`, `codegen-units = 16`) |
| Rust toolchain | `rustc 1.99.1 (58cf8f9c3 2026-10-13)` / `cargo 1.99.1 (5f94df478 2026-08-27)` |
| Bundled Bun | `1.4.2` |
| Base revision | `45d500af98a0b4b45e67a5cbe81e12495da4c634` |
| Working tree | Dirty/uncommitted: existing Phase 00.01–11.04 work after the 11.03 review correction plus this task’s release check files; not committed |
| Installer | `apps/desktop/target/windows-package/Anvil-Desktop-Setup-0.1.0.exe` — `76,431,341` bytes, SHA-256 `69594e844b3e0c308ace6ad771a21ce6574ec6e245aeb980e9ec27d4f5264234` |
| Payload ZIP | `apps/desktop/target/windows-package/Anvil-Desktop-Payload-0.1.0.zip` — `76,317,621` bytes, SHA-256 `60780316f33494639a6c5c1b168dfb578687ecb92a82fc4b6ac76a1e27ff8b40` |
| Installed desktop exe | `stage/anvil-desktop.exe` — `60,557,824` bytes, SHA-256 `ff0b90f3cfe6a4542fd18f744787990ffa0e718675f7adaccd543bc8130e4421` |
| Bundled Bun runtime | `stage/server/runtime/bun.exe` — `86,096,984` bytes, SHA-256 `15277c59ccd6c6c20f8dc9716c2b59c1776320d606b6a8658f70be8799519ca4` |
| Bundled server entry | `stage/server/app/index.js` — `7,801,523` bytes, SHA-256 `23d04b309a8dd15ae4c17d808a10b0f014f757d412a5f47f9061bcbeeebcca1e` |
| Launcher | `stage/server/app/launcher.js` — `5,738` bytes, SHA-256 `3eb64eab04ddc994e5c7f025306dc6289d2f95000b6f320403da2f8681990372` |
| Pyodide worker | `stage/server/app/pyodide-worker.ts` — `28,091` bytes, SHA-256 `2d23fa09f980379c9cf1908e2f40c4013b6d023654b34a34db2c5d5280edb27e` |
| Web index | `stage/server/web/index.html` — `865` bytes, SHA-256 `82afbe41286a9d5977b5dc9866ffc726871a4227c38682cd3757bb37ae548935` |
| Uninstaller | `stage/Uninstall.exe` — `107,520` bytes, SHA-256 `252a7846c5b53916d8fbe07185008eea6f690cdaa84a6a23cdeeb4a4441828db` |
| Manifest | `stage/manifest.json` — `102,282` bytes, SHA-256 `7d248adffad95fc61712abcb03237c541e229e4d1aa6481bc9d1ca6007ad0167`; `395` hashed payload files (`181,375,859` manifest-listed payload bytes), `396` stage files, `181,478,141` stage bytes, `5` bundled skills |
| Installer footer | `ANVILPKG` footer offset + payload length + 56 equals installer length; embedded 32-byte footer hash equals payload SHA-256 |

Identity is recorded once in `apps/desktop/tests/fixtures/release/build_identity.txt` (including every artifact byte count, hash, uninstaller and manifest size/hash, payload/stage counts and bundled skill count). Default `release_check` validates that pinned record’s formats/relationships and workspace version agreement on a clean checkout; the opt-in artifact tests independently compute actual file sizes and SHA-256 values and verify every artifact and every `SHA256SUMS.txt` line against those pins. The old `d6ca4033…` report was superseded and is kept only as historical evidence in the tracker/review log.

## Scenario results

Test functions live in `apps/desktop/tests/release_check.rs`; scenario ownership/evidence matrix is `apps/desktop/tests/fixtures/release/scenarios.tsv`.

| Scenario | Result | Evidence kind | Observed result |
| --- | --- | --- | --- |
| Exact artifact checksums/manifest/hygiene | Pass | Installed artifact | Independently computed SHA-256 and sizes match every pinned identity field; footer hash/bounds and manifest `395` files match; all 10 `SHA256SUMS.txt` lines match actual artifacts; no synthetic sentinel in stage; licenses match repository |
| Clean install | Pass | Installed installer | Copied installer installed exact desktop binary into fresh exclusive path with spaces in clean isolated env; `.anvil-install` present; packaged README restored |
| Clean host/no global Bun or Rust | Pass with limits | Installed GUI/installer | All installed desktop/installer runs used `env_clear` + whitelist, PATH only `System32;Windows`, isolated profile/app-data/temp/shell; no pristine Windows VM/Sandbox available |
| Upgrade | Pass | Installed installer | Reinstall restored packaged README, retained marked previous build in `.anvil-backup`, left isolated user data byte-identical |
| Rollback | Pass | Installed installer | Restored marked previous build, rotated replaced build into backup, left isolated user data byte-identical |
| Uninstall | Pass | Installed installer | Owned package files and backup removed, modified README preserved, isolated user data byte-identical; owned Start Menu/desktop shortcuts removed in isolated shell folders |
| Preserved data | Pass | Installed installer/server | Installer lifecycle data hashes unchanged; installed managed server DB, uploads, project, profile, temporal fact and thread persisted across real desktop restart |
| Offline start | Pass | Installed GUI | Installed desktop with explicit dead `--server=http://127.0.0.1:<freeport>` opened visible window, showed `Connection: Error — GET /api/health failed: connection refused` and settings trigger; no managed Bun spawned |
| Reconnect | Pass | Installed GUI | After scripted fixture started on that port, opening settings and invoking `Switch server` reached `Connection: Connected` and loaded catalog/projects/threads (`Parity answer review` visible) |
| External server survives | Pass | Installed GUI | Closing installed desktop exited 0 with no process under install dir; explicit fixture stayed alive and answered exact health before clean fixture shutdown |
| Managed port conflict preserves unrelated listener | Pass | Installed GUI | Healthy fixture on `3001` stayed alive and served health after installed desktop opened with `Connection: Error`; no catalog/threads requests from desktop, no orphan process under install dir |
| Broken install Reset server isolation | Pass | Installed GUI | Verified released exe copied beside empty incomplete `server/` directory; startup UIA showed `Connection: Error` discovery failure (`missing server/runtime/bun.exe`) without spawning Bun; Settings `Reset server` via UIA showed `Could not reset server:` alert; exclusive nonblocking loopback listener on `3001` observed zero connections before and for 1.2 s after reset (including health); clean `WM_CLOSE` exit 0 and no orphan process |
| No orphan owned server | Pass | Installed GUI | After managed desktop `WM_CLOSE` and code 0, port `3001` closed and no process image ran from the isolated install directory (Toolhelp32 + full image path check) |
| Memory | Pass | Installed server | Installed bundled server accepted profile update and temporal fact; `GET /api/memory` returned them; present after restart in isolated app data |
| Files | Pass | Installed server | Multipart binary upload linked to thread downloaded byte-exact before and after restart; bytes stored under isolated app data uploads, never install dir |
| Long turn | Pass | Installed GUI + headless fixture | Installed desktop loaded 1000-turn saved thread tail; comparison candidate streamed 120 ordered segments plus final completion through approval; existing `release-quick` 120-delta performance/burst exact text and frame budget checks pass |
| Approval | Pass | Installed GUI + headless fixture | Installed compare dialog exposed `Approve`/`Always allow in thread`/`Deny`; invoking `Approve` sent `{"decision":"approve"}` for `apr-release-turn-compare-candidate-1` and candidate completed |
| Comparison/adopt | Pass | Installed GUI + headless fixture | Installed split view posted one candidate with explicit `"parentTurnId":null`, `"modelId":"opencode-go/glm-5"`, `"readOnlyMemory":true`; after completion restored original branch via `{"toTurnId":"turn-compare-1"}`, then `Adopt candidate` sent `{"toTurnId":"turn-compare-candidate-1"}` and UI showed candidate branch active |
| Export | Pass with manual OS-dialog gap | Headless fixture + installed GUI | Installed HTML card showed inert source and `Export .html`; headless `html_handoff`/`artifact_export` verify exact exported HTML/chart/CSV/SVG/source bytes through fake save-dialog/writer seam; real OS Save dialog interaction was not automated |
| Web parity math | Pass | Installed GUI + headless fixture | Installed UIA tree contains answer text, display math label `\int_0^1 x^2 \, dx = \frac{1}{3}` and source; previous headless tests verify valid inline/display/fenced typesetting and readable invalid-TeX fallback |
| Web parity charts | Pass | Installed GUI + headless fixture | Installed UIA tree contains `Chart preview: Latency by release train`, `Chart preview: Cached response trend`, `Requested chart type: Area`, `Requested chart type: Pie`; headless tests verify native bar/line series, sortable tables and Area/Pie labeled table fallbacks |
| Web parity HTML | Pass (OS dialog manual) | Installed GUI + headless fixture | Installed UIA tree contains `HTML source preview: Release Checklist` and `Export .html` but no rendered `Heading\tRelease Checklist`; screenshot visually shows inert syntax-highlighted source with `<script>` text unexecuted and browser-unavailable note; headless tests verify no execution/network and exact export bytes |

Non-installed evidence used to qualify behaviors that cannot be exercised against the real provider-backed server without credentials/paid calls:
- `apps/desktop/tests/chat_integration.rs`, `comparison.rs`, `adopt_result.rs`, `html_handoff.rs`, `artifact_export.rs`, `markdown.rs`, `rendering_probe.rs`, `chart_views.rs`, `performance.rs`, `accessibility.rs` and the independent phase review suites.
- `windows_package` explicit suite (12 tests) re-run for this task covers packaging regressions (unowned paths, tamper/reparse/data-root rejection, locked recovery, unrelated files/shortcuts, launcher EOF, Pyodide worker and headless fixture turn).
- Installed-app evidence and headless/fixture evidence are distinguished above; no installed provider-backed live answer or live account is claimed.

## Web parity verification

`apps/desktop/tests/fixtures/release/web_parity.tsv` records the Phase 01–10 web parity areas and installed/headless evidence. Default `release_check` asserts all areas are present and explicitly requires installed evidence plus outcome wording for math, native bar/line charts, Area/Pie fallback tables and HTML inert source/export.

Explicit outcomes for the installed build:
- **Math:** inline `$E = mc^2$`, display `\int_0^1 x^2 \, dx = \frac{1}{3}` and fenced math source rendered in the installed parity answer; UIA exposes the typeset display label and answer text. Invalid TeX fallback remains readable source per headless `markdown` tests (the installed live fixture did not include invalid TeX to avoid a misleading permanent failure cache; prior headless coverage is cited).
- **Charts:** installed UIA asserts native `BarChart` preview for `Latency by release train` by series and native line preview for `Cached response trend`; Area `Storage growth`, Pie `Share split` and mixed table artifacts render labeled fallback/table previews. Headless `chart_views` verifies sorting/series toggles/table fallbacks/CSV.
- **HTML:** installed GUI keeps the model-provided HTML inert (`HTML source preview: Release Checklist`; no rendered heading control) with unavailable-browser guidance and `Export .html`. Headless `html_handoff` verifies scripts/links never execute or fetch and exact bytes export; real OS save dialog remains manual.

## Phase evidence audit

`apps/desktop/tests/fixtures/release/phase_evidence.tsv` is a **pre-review qualification snapshot** for task 11.05: it records Phases 00–10 as `approved`, the audited evidence and gaps, and Phase 11 as `pre_review_qualification` with the phase decision explicitly deferred to the independent Phase 11 review/tracker. It is not a perpetual phase-decision assertion; the eventual Phase 11 decision lives only in the tracker review.

| Phase | Review status in 11.05 fixture | Audited evidence | Documented gaps / notes |
| --- | --- | --- | --- |
| 00 Windows foundation | Approved | `PROGRESS.md#phase-00-approval`, rendering/theme/minimal tests | Rune feasibility accepted; ICU CJK segmentation note, fallback limits |
| 01 Protocol/transport | Approved | `PROGRESS.md#phase-01-approval`, 66 client tests, validator | Bun runner stall in unrelated Pyodide/Docker test; isolated/fixture runs used |
| 02 Shell | Approved | `PROGRESS.md#phase-02-approval`, startup/sidebar/picker/timeline tests | Deterministic/loopback evidence only |
| 03 Streaming chat | Approved | `PROGRESS.md#phase-03-approval`, chat integration/approval/steer tests | Scripted local provider fixture; no live accounts |
| 04 Answers/sources | Approved | `PROGRESS.md#phase-04-approval`, markdown/source/work/action tests | Invalid math fallback; Rune bidi/Unicode notes |
| 05 History/branching | Approved | `PROGRESS.md#phase-05-approval`, history integration/branch/fork/thread tests | Loopback repository fixture |
| 06 Projects/memory | Approved | `PROGRESS.md#phase-06-approval`, project/memory tests; installed server memory API | Provider extraction remains fixture/manual |
| 07 Attachments | Approved | `PROGRESS.md#phase-07-approval`, attachment tests; installed server upload/download restart | Physical Explorer drag/drop manual; picker opened/cancelled once |
| 08 Charts/artifacts | Approved | `PROGRESS.md#phase-08-approval`, chart/svg/html/export tests; installed parity GUI | Area/Pie table fallbacks; HTML always inert source; real OS save dialog manual |
| 09 MCP/providers | Approved | `PROGRESS.md#phase-09-approval`, MCP/Copilot/quota tests | Fake services only; no live credentials or paid calls |
| 10 Comparison/preferences | Approved | `PROGRESS.md#phase-10-approval`, comparison/adopt/shortcuts/preferences tests; installed comparison GUI | No 48-hour real daily-use soak; accessibility live speech manual |
| 11 Performance/accessibility/lifecycle/packaging/release | **Pre-review qualification snapshot; decision deferred to independent review** | `performance.md`, `accessibility.md`, `lifecycle.md`, `packaging.md`, this `release.md`; 11.01–11.05 tests | Pristine VM/Sandbox absent; live screen-reader speech, real OS save dialog, interactive installer GUI, unsigned SmartScreen/signing and live-provider turns manual; phase decision deferred |

## Commands and results

All commands run from the repository root in Windows PowerShell 5.1 with Rust `+1.99.1`, `--locked`, `-j 1` where appropriate. Exact counts/timings are refreshed from this 2026-12-20 re-qualification run.

| Command | Exit | Result |
| --- | ---: | --- |
| `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | 0 | Clean |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --no-fail-fast -- --quiet` | 0 | **673 passed, 0 failed, 15 ignored** across all workspace suites/doc-test groups in 191.91 s (`anvil-client` 111 + `anvil-desktop` 562 including `release_check` default 4 passed/6 ignored and `windows_package` default 3 passed/9 ignored; all prior 11.01–11.04 and `server_lifecycle` 28/28 tests preserved) |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check` | 0 | **4 passed, 0 failed, 6 ignored** in 0.02 s (artifact-free default tests on clean checkout; single pinned identity fixture, scenario/web-parity/phase-evidence matrices, fixture outcomes, SHA-256 vectors, isolated environment whitelist) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1` | 0 | **10 passed, 0 failed, 0 ignored** in 93.49 s (exact pinned artifact verification, installer lifecycle, managed server/restart, offline/reconnect/port-conflict, broken-install Reset isolation, web-parity/comparison installed GUI) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package` | 0 | **3 passed, 0 failed, 9 ignored** in 0.01 s (artifact-free packaging contracts) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1` | 0 | **12 passed, 0 failed, 0 ignored** in 55.20 s (full real 11.04 packaging regression suite repeated for the rebuilt exact build) |
| `bun run typecheck` | 0 | All 9 workspaces (`@anvil/protocol`, `skills`, `memory`, `models`, `tools`, `web`, `engine`, `evals`, `server`) exited 0 |
| `bun test --no-env-file` (bounded 60 s) | 0 | **161 passed, 1 skipped, 0 failed**, 162 tests across 20 files, 1123 `expect()` calls in 25.75 s (skip: Docker sandbox integration); standard runner completed this run, known Pyodide/engine runner stall caveat retained below |
| `bun test --isolate --no-env-file` (bounded 60 s) | 124 (timeout) | Timed out at the 60 s bound after starting (known Windows `LocalWasmSandbox`/engine runner path); process tree terminated, no Bun process remained |
| `bun test --isolate --no-env-file --test-name-pattern "^(?!.*LocalWasmSandbox)"` (bounded 60 s) | 0 | **158 passed, 1 skipped, 0 failed**, 1091 `expect()` calls, 159 tests across 20 files in 5.61 s (remaining tests after excluding `LocalWasmSandbox`) |
| `bun apps/desktop/crates/anvil-client/tests/validate-fixtures.ts` | 0 | `Validated 104 fixture files across 16 live event tags, 22 requests and 12 schema collections.` |
| `git diff --check` | 0 | Clean (pre-existing Git LF/CRLF notices only for tracked files) |

## Limitations and manual gaps

- **Not a pristine Windows host/VM/Sandbox:** Windows Sandbox/VM tooling was unavailable; no optional Windows features or OS settings were changed. Qualification ran in a fresh disposable environment on the current Windows host (not a pristine OS image) with a whitelisted isolated `env_clear` environment, PATH `System32;Windows`, isolated profile/app-data/temp/shell directories and copied installer. This proves no repository/global Bun/Rust resolution in installed runs, but not factory-pristine OS behavior, missing runtime components, Defender/SmartScreen reputation, or first-run OS setup.
- **Unsigned local build:** No code signing, timestamping or publication. SmartScreen/AV prompts and signed-installer behavior are unverified.
- **Live screen-reader speech unverified:** Windows UIA tree/patterns are real and were used to drive installed buttons/settings/reset/approval/compare/adoption, but Narrator/NVDA speech output and streaming announcement cadence remain a manual check (inherited from `accessibility.md`).
- **Real OS dialogs and interactive installer:** Real OS save dialog for `Export .html`/chart/SVG export, interactive installer click-through GUI, Explorer double-click shortcut launch, physical drag/drop and Windows logoff/shutdown hooks remain manual. Headless tests cover the save-dialog flow with a fake writer and filesystem seam; silent installer/lifecycle and isolated shortcut creation/removal are automated.
- **Real provider-backed turns and live accounts:** No live API keys, paid calls, real `.env` reads, accounts or provider integrations were used. Installed bundled server tests exercise health, packaged web client, projects, memory profile/facts, attachments, threads and restart persistence; turns/approval/comparison were exercised against an isolated scripted local fixture server (in the installed GUI for approval/comparison) and existing loopback fixtures. Live provider answer quality and live MCP/Copilot/quota integrations remain manual.
- **Fixture source of web-parity answer:** Installed GUI web-parity rendering uses deterministic synthetic Markdown/artifacts served by the isolated fixture server, matching real server snapshot shapes; it does not claim a live model produced those artifacts.
- **Bun test runner:** Bounded `bun test --no-env-file` (60 s) completed this run with **161 passed, 1 skipped, 0 failed** (Docker sandbox skip) in 25.75 s; earlier host runs stalled in the unrelated Pyodide/engine path, so the known Windows Bun runner caveat remains recorded. Unfiltered `bun test --isolate --no-env-file` timed out at the 60 s bound and its process tree was terminated; the requested exclusion fallback `bun test --isolate --no-env-file --test-name-pattern "^(?!.*LocalWasmSandbox)"` passed **158 passed, 1 skipped, 0 failed** in 5.61 s. This does not affect Rust packaging/installed-app evidence. No Bun process remained after the timeout (verified).
- **Uninstaller temp copy:** As documented in 11.04, `Uninstall.exe` retains its temporary copy under the isolated per-user temp folder for normal temp cleanup rather than spawning a shell; test temp folders remain under the disposable test root.
- **Task scope:** Task 11.05 adds release qualification tests/fixtures/report and tracker evidence; it does not approve Phase 11 or authorize distribution.

## Blockers and next actions

No blocker prevents local handoff of this exact unsigned build under the documented limits. Before external distribution or a Phase 11 approval decision:
1. The separate Phase 11 reviewer must record the phase decision (`approved`/`changes_requested`) in the tracker; task 11.05 does not approve the phase.
2. Complete a manual pass on a pristine Windows VM/host (no dev tools/global Bun/Rust) including SmartScreen/AV behavior; if external distribution is desired, decide on code signing and sign the installer.
3. Manually verify live screen-reader speech, real OS save-dialog export interaction, interactive installer GUI, Explorer shortcut launch, physical drag/drop and Windows logoff/shutdown behavior.
4. If live provider behavior is in scope, verify a real provider-backed turn/stream/approval/comparison using user-supplied credentials outside this synthetic qualification run.
5. Re-run `release_check --include-ignored --test-threads=1` and the phase review suite after any package rebuild; update `apps/desktop/tests/fixtures/release/build_identity.txt` only for an intentionally new build.

## Changed files (11.05 re-qualification)

This 2026-12-20 retry changed:

- `apps/desktop/tests/release_check.rs`
- `apps/desktop/tests/fixtures/release/build_identity.txt`
- `apps/desktop/tests/fixtures/release/scenarios.tsv`
- `apps/desktop/tests/fixtures/release/phase_evidence.tsv`
- `apps/desktop/reports/release.md` (this report)
- `docs/desktop/PROGRESS.md` (11.05 row + evidence; Phase 11 decision untouched)

Existing `11.05` fixture assets from the earlier qualification were preserved unchanged: `web_parity.tsv`, `answer.md`, `chart_bar.json`, `chart_line.json`, `chart_area.json`, `chart_pie.json`, `chart_table.json`, `artifact_svg.svg`, `artifact_html.html`, `release_fixture.ts`, and `uia_probe.ps1`.
