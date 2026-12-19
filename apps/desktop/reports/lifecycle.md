# Anvil Desktop optional local server lifecycle (task 11.03)

**Date:** 2026-12-19 (review correction 2026-12-20)
**Task:** [11.03 · Supervise an optional local server](../../../docs/desktop/phases/11-release/03-server-lifecycle.md)
**Scope:** Managed optional local server lifecycle and integration with real startup, retry/reconnect, preferences and exit paths. No bundling, Rust dependency/lockfile changes, backend/web/protocol source edits, service installation, real accounts/data, commits or publication. Existing 11.01 and 11.02 source, tests, fixtures, reports and docs were preserved.

## Result

`apps/desktop/src/server_process.rs` implements an app-owned loopback server lifecycle for packaged builds, while explicit external targets stay attached and external:

1. **Startup precedence** (`worker::resolve_startup_plan` + `app::run`):
   CLI `--server` > `ANVIL_SERVER_URL` > saved preference > managed package when discovered > `http://127.0.0.1:3001` development default. CLI, environment and saved targets never select the managed package. Deterministic `--scene` runs skip package discovery, user settings and managed startup. Unbundled development (no `server/` directory) keeps the existing default/external behaviour.
2. **Declaration and discovery:** the packaged layout is checked without launching anything. A missing `server/` directory means unbundled; a present but incomplete directory fails closed with a discovery error naming the missing relative path.
3. **Ownership and fail-closed checks:** the supervisor only ever manages a child it spawned. Explicit external servers are connected through the existing worker runtime and are never owned or terminated. Before spawn the managed port is claimed with a loopback bind probe; any occupied port fails closed (an Anvil-like healthy listener reports a port conflict, any other listener reports a wrong service) and the listener is never attached or killed. No user-facing request is dispatched until readiness and independent health verification succeed.
4. **Identity and bounded I/O:** the desktop creates writable app data/uploads directories, generates a per-launch token, spawns the bundled launcher with the contract environment below, and requires an exact `ANVIL_SERVER_READY <token> <version>` line plus an independent `GET /api/health` contract match (`200`, `application/json`, expected version). The probe enforces an absolute deadline (including remaining startup budget) shared across connect/write/read, handles a complete `Content-Length`-framed response without waiting for EOF, rejects truncated/oversize/missing-length/chunked responses, and strictly validates the exact compact first-party body `{"ok":true,"version":"<version>"}` (malformed/nested/trailing impostors such as `{"ok":truegarbage,...}` are rejected). Startup/health/shutdown waits are bounded; stdout/stderr are drained and never forwarded into user-facing errors (secret-marker outputs are excluded); the stdout reader forwards only readiness-candidate lines to the controller, and readiness tokens are excluded from diagnostics.
5. **Crash/restart/retry/retirement:** the controller detects process exit by periodic background liveness polling independent of a single stdout-EOF edge, so an early stdout close followed by a delayed crash or a crash while a detached descendant holds inherited pipes still emits `Exited` promptly without auto-spawning. On `Exited`/`Failed`, managed `retry`, and `reset_server_preference` from an external target, the app suspends network dispatch at the `RuntimeState` worker boundary: the old worker handle is disconnected, the generation advances, active requests/streams are retired and scheduled old-generation commands are dropped, while `server_url` stays as the old scope identity for reconnect, draft preservation and same-origin pending-write reconciliation. Stale worker replies and stale generation `Ready`/`Failed`/`Exited` events are rejected. Explicit external switching stays available and reconnects normally. An initially external packaged startup that first creates its managed client during Settings reset inherits the already-installed Rune waker (and retains the previous scope/draft), so the Ready event wakes the UI without polling.
6. **Exit safety:** shutdown writes `shutdown\n` and closes stdin, waits up to the bounded graceful timeout, then force-kills only the owned child with a bounded `try_wait` reap (never an unbounded `Child::wait`), and detaches pipe readers rather than joining them (a descendant can keep inherited pipes open; readers exit when the pipe closes). The controller ack/join wait is bounded and never performs an unbounded join on the GUI exit hook. Rune `on_close`/`on_quit` hooks call the same synchronous shutdown for normal Windows window close, logoff/shutdown and programmatic quit; `Drop` is a fallback. External attached servers and unrelated listeners are untouched.
7. **Responsiveness:** all spawn, readiness, health, monitoring, liveness polling and shutdown work runs on the dedicated `anvil-managed-server` controller thread. The UI only sends commands and drains events woken through `WakerHandle`; there is no UI-thread blocking and no idle timer/polling in `app::poll` (the controller's internal liveness tick does not wake the UI).

## Changed files

- `apps/desktop/src/server_process.rs` — supervisor, discovery/config, absolute-deadline framed strict loopback health probe, token/readiness protocol, background liveness crash detection, bounded shutdown/join/child cleanup with detached pipe readers, secret-safe error messages, lifecycle controller/client; 3 colocated unit tests for framing/strict JSON/trickle deadline.
- `apps/desktop/src/app.rs` — managed attach/events/retry/reconnect/preferences reset/exit hooks, startup integration (`app::run`/`begin_startup`/`setup`/`poll`), worker/stream/gen suspension on managed failure/crash/retry/reset, waker inheritance on reset-created managed clients, stale scheduled-submit guard.
- `apps/desktop/src/worker.rs` — precedence resolution with managed package source, worker spawn when managed connect occurs after `setup`, shared waker copy, `RuntimeState::suspend_network`/`is_network_suspended` request/try_send gate.
- `apps/desktop/src/lib.rs` — module registration and exports.
- `apps/desktop/tests/fixtures/server/fake_server.ts` — controllable fake child launcher for the lifecycle integration target (slow-drip/malformed health, early stdout close/delayed crash, held-pipe/ignore-shutdown modes, secret markers, request/spawn log, data, graceful stdin shutdown).
- `apps/desktop/tests/fixtures/server/pipe_holder.ts` — bounded detached descendant that inherits child pipes and records clean exit.
- `apps/desktop/tests/server_lifecycle.rs` — 22 integration tests covering supervisor behaviour and actual app state transitions.
- `apps/desktop/reports/lifecycle.md` — this report and the 11.04 packaging contract.
- `docs/desktop/PROGRESS.md` — tracker row and evidence.

No changes were made to `apps/desktop/Cargo.toml`, `Cargo.lock`, `crates/anvil-client`, `apps/server`, `apps/web`, `packages/*`, root scripts or dependency tree.

## Packaging contract for 11.04

This is the runnable contract the current `server_process.rs` expects from the local Windows package. 11.04 owns producing these files and the launcher script; 11.03 does not bundle them.

### Installed layout

All paths are relative to the directory containing `anvil-desktop.exe` (the install root, e.g. a local package folder):

```text
anvil-desktop.exe
server/
  runtime/
    bun.exe                 # bundled Bun runtime; no global Bun on PATH required
  app/
    launcher.js             # small launcher wrapper (packaging file; see below)
    index.js                # existing server entry import/bundle (from apps/server/src/index.ts)
  web/
    index.html              # built apps/web dist root and assets
    ...                     # all Vite build output served via ANVIL_WEB_DIST
```

Discovery requires all four files `server/runtime/bun.exe`, `server/app/launcher.js`, `server/app/index.js`, `server/web/index.html`. If the `server/` directory is absent the app uses the unbundled development default (`http://127.0.0.1:3001`). If `server/` exists but any required file is missing, discovery fails closed and the app surfaces an error instead of silently falling back to the development default.

### Spawn command and environment

The desktop starts, on Windows with `CREATE_NO_WINDOW` to avoid a console window:

```text
<install>/server/runtime/bun.exe <install>/server/app/launcher.js
```

with working directory `<install>/server`, piped stdin/stdout/stderr, inherited user environment, and these overrides set by the desktop:

| Variable | Value |
| --- | --- |
| `ANVIL_HOST` | loopback host parsed from the managed origin (`127.0.0.1` by default) |
| `ANVIL_PORT` | port parsed from the managed origin (`3001` by default) |
| `ANVIL_DB_PATH` | `<app_data>/server/anvil.db` |
| `ANVIL_UPLOADS_DIR` | `<app_data>/server/uploads` |
| `ANVIL_WEB_DIST` | `<install>/server/web` |
| `ANVIL_SERVER_TOKEN` | per-launch ownership nonce; required in the readiness line |

`<app_data>` is `rune::dirs::AppDirs::new("com.anvil.desktop").data()` (Windows `%APPDATA%\com.anvil.desktop`, or isolated under `RUNE_DIRS_ROOT/data/com.anvil.desktop`). The desktop creates `<app_data>/server` and `<app_data>/server/uploads` before spawning. UI preferences and drafts stay at `<app_data>/preferences.v1` and `<app_data>/drafts.v1`; server data never lives in the install directory or next to preferences/drafts. The launcher/server inherits other user configuration such as `ANVIL_DEFAULT_MODEL`, provider keys, `ANVIL_SANDBOX_PREPARE`, etc.; the desktop does not rewrite them.

### Launcher wrapper (`server/app/launcher.js`)

The launcher runs under the bundled Bun runtime and must satisfy this private child protocol:

1. Start the existing server entry (`server/app/index.js`) in the **same OS process** (recommended: `await import("./index.js")` after arranging env), or if it spawns a child it must wait for it and tear it down completely before the launcher exits. The desktop owns and can terminate only the launcher process handle, so the launcher must not leave a detached server/descendant process behind. Existing backend source requires no edits.
2. Bind only the given loopback `ANVIL_HOST`/`ANVIL_PORT`. If startup or bind fails (for example a race on the port), exit nonzero promptly without printing ready.
3. After the server answers `GET /api/health` with HTTP 200 `Content-Type: application/json`, a correct `Content-Length` frame, and the exact compact JSON body `{"ok":true,"version":"<expected>"}` (expected version currently `0.1.0`, no extra keys/whitespace/nesting/trailing bytes), print exactly one line to stdout and flush it:

   ```text
   ANVIL_SERVER_READY <ANVIL_SERVER_TOKEN> <version>\n
   ```

   Do not print this line earlier, with a different token/version, or on failure. Keep stdout open for the life of the server; ordinary logs may use stdout/stderr but must not contain the token. The desktop independently probes `/api/health` with an absolute timeout bounded by remaining startup time, uses Content-Length framing to accept a complete response without waiting for EOF, and verifies the exact compact JSON shape, version and exact token before treating the server as ready. Ordinary stdout/stderr are drained and discarded by the desktop (never surfaced in user errors), so packaging diagnostics must go to a launcher-owned log if needed.
4. On receiving `shutdown\n` on stdin **or stdin EOF**, gracefully stop the server (close MCP sessions, stop `Bun.serve` accepting, let SQLite/data close cleanly) and exit 0 within the desktop shutdown budget (default 5 seconds). If the underlying existing server uses its `SIGINT`/`SIGTERM` shutdown handler, the launcher can invoke that handler/self-signal or expose an equivalent in-process shutdown hook in the packaging launcher; 11.04 must prove graceful stop on Windows. Do not ignore stdin EOF in the packaged launcher. Do not leave detached descendant processes behind: the desktop now tolerates inherited pipe handles without hanging, but the launcher must still tear down anything it spawns. The desktop force-kills only the owned launcher if it exceeds the timeout.
5. The bundled runtime and all server/web assets must work with no global Bun, Node, Rust or project checkout on `PATH`. The existing server's `GET /api/health` response (`c.json({ ok: true, version: "0.1.0" })`) must remain the exact compact JSON object with `Content-Type: application/json` and a correct `Content-Length`; any added health fields or pretty-printing must be coordinated with the desktop parser.

### Ownership, readiness and shutdown summary

- Explicit CLI/env/saved origins are **attached** external targets: never spawned, never verified by the managed supervisor, never killed on exit.
- A packaged managed server is **spawned** by the app on the default managed origin (`http://127.0.0.1:3001` unless configured); an existing listener on that port always fails closed rather than being attached.
- Readiness = desktop-owned port preflight + spawn + exact token/version `ANVIL_SERVER_READY` line + bounded independent `/api/health` match. The app attaches the worker runtime and dispatches health/catalog/projects/threads only after readiness.
- Exit = Rune `on_close`/`on_quit` synchronous shutdown -> `shutdown\n` + stdin EOF -> bounded wait -> owned-child kill only if needed; reader and controller threads joined.

## Fixture and tests

`apps/desktop/tests/fixtures/server/fake_server.ts` is a controllable fake child supporting normal, slow-ready, no-ready, hang-start, wrong-ready-token/version, wrong-health-version/payload, malformed-health-payload, slow-drip-health, fail-once, crash-on-request, early-stdout-close/delayed-crash, crash-with-held-pipe, ignore-shutdown, ignore-shutdown-with-held-pipe, secret-marker and crash-on-start modes, a request/spawn log, persistent data file and graceful stdin shutdown. `pipe_holder.ts` is a bounded detached descendant used to hold inherited stdout/stderr pipes and record its clean exit. All test data lives under `apps/desktop/target/test-data/server-lifecycle/` including paths with spaces; external-first reset tests use isolated `RUNE_DIRS_ROOT` under the ignored target tree and restore the process environment on drop. No real user data or accounts were used.

`apps/desktop/tests/server_lifecycle.rs` (22 tests, all passing) plus 3 `server_process` library unit tests cover:

- Packaged layout discovery, unbundled absence, incomplete-package fail-closed.
- Startup precedence CLI > env > saved external > managed package > development default, deterministic scene exclusion, explicit targets staying external, discovery error surfacing, and invalid endpoints.
- Supervisor reuse of a live owned child, paths with spaces, writable configured data/uploads, independent health check, graceful shutdown and port release.
- Fail-closed wrong/unrelated listener handling and preservation of unrelated listeners (including an Anvil-like healthy listener on the managed port not attached or killed).
- Unverified identity (wrong readiness token/version, wrong health version/payload, malformed health JSON, exact compact/nested/truncated/oversize/missing-length framing) rejection and owned-child cleanup with no token leak.
- Bounded startup timeout cleanup and successful retry on the released port; trickling slow-drip health bounded by the health timeout and by remaining startup time; complete framed response accepted without waiting for EOF (unit probe tests).
- Crash detection including early stdout close followed by delayed crash and crash while a detached descendant holds inherited pipes; explicit restart with a new generation/pid, server data survival across restart with space-containing paths, graceful stop logs.
- Graceful shutdown versus bounded forced termination of only the owned child, Drop cleanup, and bounded shutdown/reap with a descendant holding inherited pipes; secret markers in child stdout/stderr excluded from startup/crash user-facing errors and status messages.
- Actual `AppState` + Rune headless integration: shell responsiveness while child is slow-starting, no runtime attachment or user requests before readiness, post-ready dispatch/status, no idle polling, Retry recovery from startup failure and crash with stale-generation event rejection, draft persistence across managed restart, explicit external server attached/not owned and surviving exit, scene isolation, switch-to-external then reset preference returning to the managed package by reusing the owned child, external-first packaged startup reset creating the managed client with inherited Rune waker and no dispatch/stale-reply acceptance on the old external runtime, counting-waker proof that reset-created managed Ready wakes Rune, crash suspending dispatch and failing closed against a replacement listener on the crashed port with only one bounded health preflight probe, and explicit external switching after a managed crash.

## Commands and results (repository root, PowerShell, Rust 1.99.1, `--locked`, `-j 1`)

| Command | Exit | Result |
| --- | --- | --- |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --lib server_process` | 0 | **3 passed, 0 failed** (strict health contract/framing, trickle deadline, complete-frame no-EOF probe) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test server_lifecycle` | 0 | **22 passed, 0 failed, 0 ignored** (15.97s) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test startup` | 0 | **5 passed, 0 failed** (existing startup/reconnect generation regressions) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test app_runtime` | 0 | **13 passed, 0 failed** (precedence, reconnect, stale generation, idle empty poll) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test preferences` | 0 | **14 passed, 0 failed** (precedence, saved/switch/reset, persistence regressions) |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --no-fail-fast -- --quiet` | 0 | **659 passed, 0 failed, 0 ignored** (`anvil-client` 111 + `anvil-desktop` 548) |
| `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | 0 | Clean |
| `git diff --check` | 0 | Clean (existing CRLF notices only) |

Additional full workspace check results are recorded in the tracker evidence row.

## Live Windows GUI isolated smoke (manual observation, initial 11.03 pass)

Built `target/debug/anvil-desktop.exe`, copied it into an isolated target install containing the fake packaged layout and `server/runtime/bun.exe`, set `RUNE_DIRS_ROOT` and `FAKE_SERVER_LOG` under `apps/desktop/target/live-managed/`, and launched the actual GUI binary with no explicit server target:

- Log observed: `spawn pid=... port=3001 db=...\data-root\data\com.anvil.desktop\server\anvil.db uploads=...`, then `ready pid=...`, then app requests `GET /api/health`, `GET /api/models`, `GET /api/projects`, `GET /api/threads`.
- `WM_CLOSE` was posted to the visible `Anvil` window; process exited with code `0`.
- Log then contained `shutdown` and `stopped`; the child PID was no longer alive and nothing listened on loopback port `3001`.
- This confirms the actual binary's discovery, managed spawn, readiness gating, GUI exit hook and owned-child graceful cleanup without touching user app data. This smoke was not rerun for the remediation pass; the remediation behavior is covered by the headless app/runtime integration tests above.

## Review correction 2026-12-20: fail-closed packaged-installation discovery

**Context:** [Phase 11 review](../../../docs/desktop/PROGRESS.md#phase-11-review-2026-12-20) reproduced the corrected issue in the actual `0.1.0` executable: a clean profile copy beside an empty `server/` and an independent listener on `127.0.0.1:3001` reported the missing runtime with zero requests at startup, but clicking Provider usage and settings → Reset server sent requests for projects, models, health and threads to the unrelated listener. `app::run` stored `managed_lookup.as_ref().ok().cloned().flatten()` and lost discovery failures, and `reset_server_preference` reconnected to the development default `DEFAULT_SERVER_URL`.

**Correction implemented (11.03 allowed files only):**

- `apps/desktop/src/server_process.rs` — `discover_managed_server` now distinguishes an unmarked development directory (`Ok(None)`) from a known installed package or uninspectable layout (fail-closed `Discovery` error). It inspects `.anvil-install` marker metadata and `server/` metadata: a marked installation missing the entire `server` folder, a non-directory `server` path, a non-file marker, missing/non-file required files and metadata inspection errors all fail closed with a clear message. Added `INSTALL_MARKER_FILE` and the public three-state `ManagedServerInstallation::{Unbundled, Installed(package), DiscoveryFailed(error)}` with `from_lookup`/`package`/`discovery_error`.
- `apps/desktop/src/app.rs` — `AppState::managed_installation` replaces the lossy optional package field. `configure_startup_server` records all three states from the original discovery lookup before applying the startup plan, preserving `Installed` or `DiscoveryFailed` even when CLI `--server`, `ANVIL_SERVER_URL` or saved preference selects an explicit external target. `reset_server_preference` returns `false` with a clear `server_switch_error` displayed in Settings before any draft, persistence, suspension or reconnect mutation when discovery failed, leaving runtime transport/generation/origin/health, the existing external connection, saved preferences, server input and settings state untouched. `retry` returns the stored discovery failure without reconnecting when no explicit external target is active; an explicit external target still retries as itself, and intentional `switch_server` remains available while retaining the failed installation state. No new waits are performed on the UI thread; discovery remains filesystem metadata inspection only.
- `apps/desktop/src/lib.rs` — exports `INSTALL_MARKER_FILE` and `ManagedServerInstallation`.
- `apps/desktop/tests/server_lifecycle.rs` — 6 new behavioral regression tests (below) and existing test construction updated for the typed installation state.
- `apps/desktop/reports/lifecycle.md`, `docs/desktop/PROGRESS.md` — this correction record and tracker row/evidence.

No changes were made to packaging, `apps/desktop/Cargo.toml`, `Cargo.lock`, `apps/server`, `apps/web`, `packages/*`, root scripts, 11.04 or 11.05 sources. No commits, publication, system settings, real profiles/credentials/personal data, external services or paid calls. All fixture data is under ignored `apps/desktop/target/`; new tests use dynamic ports or injected transports and do not bind port 3001.

### Behavioral regression coverage (`server_lifecycle` 28/28 = 22 preserved + 6 new)

The tests assert behavioral state, transport, dispatch and generation invariants rather than source strings:

1. `managed_startup_discovery_failure_reset_and_retry_fail_closed_without_fallback` — discovers an empty `server/` failure, builds the startup plan, configures managed startup, and verifies the error surface with no transport, no server URL, generation 0 and zero requests. Reset returns false with a Settings alert while preserving preferences, input, settings, error, managed generation and failed status; Retry returns false with all of those invariants unchanged.
2. `explicit_cli_env_and_saved_startups_with_broken_package_reset_fail_closed` — loops CLI, environment and saved explicit external origins with a marked broken package and injected counting transport. The explicit target connects as external, `DiscoveryFailed` is preserved, Reset leaves generation/origin/transport call count/health/preferences/input unchanged without managed attach or network suspension, and no dispatch or request is triggered.
3. `external_startup_with_broken_package_reset_preserves_connection_and_allows_switch` — uses real scripted external servers on dynamic ports with CLI startup and a broken package. Reset fails closed preserving the external connection with zero additional requests; intentional `switch_server` to a second external succeeds and persists the preference; a later Reset still fails closed on the broken package while preserving the second external connection and its zero-extra-request invariant.
4. `discovery_fails_closed_for_marked_installations_with_missing_or_invalid_server_layout` — covers a marked installation missing the entire `server` folder, a non-directory `server` path, an invalid marker and an incomplete marked runtime; all return `ManagedServerErrorKind::Discovery`.
5. `unbundled_development_default_reset_reconnects_through_runtime_transport` — unmarked directory without `server/` remains `Unbundled`/`DevelopmentDefault`; Reset succeeds, increments the connection generation and dispatches startup through the injected runtime transport without touching real port 3001.
6. `valid_installed_package_discovery_and_managed_reset_succeed_on_dynamic_origin` — a complete marked layout discovers `Installed`; managed startup connects on a dynamic fixture origin; Reset reuses the live owned child (spawn count 1), keeps managed active/ready on the dynamic origin and releases the port on close.

### Commands and results (repository root, PowerShell, Rust `+1.99.1`, `--locked`, `-j 1`)

| Command | Exit | Result |
| --- | --- | --- |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --lib server_process` | 0 | **3 passed, 0 failed** |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test server_lifecycle` | 0 | **28 passed, 0 failed, 0 ignored** (new 6 + preserved 22) |
| `cargo +1.99.1 test ... --test startup` / `--test preferences` / `--test app_runtime` | 0 | **5/5**, **14/14**, **13/13** |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --no-fail-fast -- --quiet` | 0 | **673 passed, 0 failed, 14 ignored** (`anvil-client` 111 + `anvil-desktop` 562; preserves 11.04/11.05 default suites) |
| `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | 0 | Clean |
| `git diff --check` | 0 | Clean (existing CRLF notices only) |

### Remaining gaps and next action

- No packaging rebuild, installer build or installed-app GUI/installer re-qualification was performed here; those belong to `11.04`/`11.05` and are out of scope for this correction. The pre-correction `0.1.0` installer remains withdrawn.
- Phase 11 decision remains `changes_requested`; `11.04` and `11.05` remain `pending`. Next action: `11.04` rebuild the installer/payload from the corrected tree and refresh artifact identity/checksums, then `11.05` repeat installed-app qualification including the isolated broken-install Reset server scenario (empty `server/` beside an independent listener) confirming zero requests to any unrelated listener.

## Remaining gaps and limits

- **11.04 bundling intentionally not done:** the real packaged `server/runtime/bun.exe`, generated `server/app/index.js`, `server/web` build and the `server/app/launcher.js` wrapper are produced by 11.04. Automated lifecycle tests use the deterministic Bun fake child; the live smoke uses a temporary fake package under `target/`. The launcher contract above is the acceptance boundary for 11.04.
- **Managed launcher readiness/stop on the real server:** must be proven against the actual bundled server in 11.04, including graceful stdin EOF shutdown, no detached descendants, and health-verified readiness with the existing `apps/server/src/index.ts` (no backend source changes planned). The health response must stay the exact compact JSON object with `application/json` and correct `Content-Length`.
- **Token strength:** `ANVIL_SERVER_TOKEN` is a per-launch ownership nonce generated from process/time/counter (no new dependency); it is treated as internal and omitted from diagnostics except the private stdout handshake. It is not an authentication layer for loopback; the loopback client validation remains the boundary.
- **Explicit external servers:** kept attached/external as required; the supervisor does not health-check or own them. Switching away from managed to an explicit external target leaves the idle owned child alive for the session and still terminates it on exit; resetting the preference returns to the managed package (reusing the child when one exists, or creating a managed client with inherited Rune waker in external-first packaged startup).
- **Detached descendants:** the desktop detaches pipe readers instead of joining them so a descendant holding inherited pipes cannot hang the UI or controller; packaging must still ensure the launcher never leaves detached descendants behind.
- **Child diagnostics:** child stdout/stderr are intentionally not shown in user-facing errors to avoid leaking secrets; 11.04 launcher should write its own non-secret diagnostics to a log file if needed.
- **Inherited 11.02 manual gap:** the live screen-reader speech pass documented in `reports/accessibility.md` remains open for review before packaging.
- Phase 11 remains unapproved; at the initial 11.03 pass `11.04` was not started. Packaged artifacts, 11.05 qualification and the 2026-12-20 review correction are recorded above; `11.04`/`11.05` remain pending rebuild/re-qualification after this correction. No release, signing, publishing, service, credentials, real accounts/data or commits were performed.
