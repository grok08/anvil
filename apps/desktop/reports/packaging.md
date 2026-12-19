# Anvil Desktop Windows package (task 11.04)

**Date:** 2026-12-20
**Task:** [11.04 · Produce a local Windows distribution](../../../docs/desktop/phases/11-release/04-windows-package.md)
**Version:** `0.1.0` (`package.json`, `apps/server/package.json` and `apps/desktop/Cargo.toml` agree)
**Scope:** Local-only, reproducible Windows package and installer build plus the 2026-12-19 code-review corrections. No publication, code signing with credentials, commits, system changes, backend/web/protocol edits, dependency or lockfile edits, real accounts, live providers, paid services, Windows Sandbox/VM/feature changes, or real profile installs. Existing 11.01–11.03 source, tests, fixtures, reports and docs were preserved. Every live install, shortcut, app-data and temporary-path operation ran only in fresh exclusive test roots under ignored `apps/desktop/target/` with process-only environment overrides.

## Rebuild after the 11.03 review correction

On 2026-12-20 the full packaging script rebuilt the optimized application from the corrected working tree on 45d500af. The installer below supersedes the withdrawn build with hash prefix d6ca4033. All ten entries in `SHA256SUMS.txt` matched independently calculated hashes. The staged application matched the release binary byte for byte by SHA-256.

With a disposable profile, I copied the staged executable beside an empty `server` directory and bound a separate test listener on loopback port 3001. The application reported the missing runtime. Windows UI Automation opened Settings and invoked **Reset server**. The listener received no connections before or after reset. The previous build sent five requests in this scenario. The debug build also passed with the entire directory missing and an installation marker present. All 28 lifecycle tests passed independently.

## Result

A real installable Windows distribution was produced under the ignored `apps/desktop/target/` tree:

- **Installer:** `apps/desktop/target/windows-package/Anvil-Desktop-Setup-0.1.0.exe` — `76,431,341` bytes, SHA-256 `69594e844b3e0c308ace6ad771a21ce6574ec6e245aeb980e9ec27d4f5264234`
- **Embedded payload ZIP:** `apps/desktop/target/windows-package/Anvil-Desktop-Payload-0.1.0.zip` — `76,317,621` bytes, SHA-256 `60780316f33494639a6c5c1b168dfb578687ecb92a82fc4b6ac76a1e27ff8b40`
- **Stage directory:** `apps/desktop/target/windows-package/stage/` — `396` files, `181,478,141` bytes
- **Inventory/checksums:** `apps/desktop/target/windows-package/build-info.json`, `SHA256SUMS.txt`, and `stage/manifest.json` (`395` hashed payload files; manifest itself excluded)
- **Release binary:** `apps/desktop/target/release-quick/anvil-desktop.exe` — `60,557,824` bytes, SHA-256 `ff0b90f3cfe6a4542fd18f744787990ffa0e718675f7adaccd543bc8130e4421` (identical copy at `stage/anvil-desktop.exe`)

The package is a single as-invoker (`requestedExecutionLevel=asInvoker`) C# Windows executable compiled with the available MS .NET Framework 4 `csc.exe`. The installer embeds the payload ZIP after the PE bytes with an `ANVILPKG` footer (offset, length, SHA-256); extraction verifies the SHA-256 before touching the install directory. Normal launch shows a small WinForms installer with an install-folder picker, one-click Install, shortcut options and launch-after-install; normal install creates per-user Start Menu and desktop `.lnk` shortcuts plus an uninstall shortcut, without administrator rights. An `Uninstall.exe` is included in the install root.

### Reproducible build command

Run from the repository root in Windows PowerShell 5.1:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File apps/desktop/packaging/windows/build.ps1
```

Prerequisites verified on this host:

- Windows PowerShell 5.1
- Rust `1.99.1` (`cargo +1.99.1`, `--locked`, `-j 1`) and the existing MSVC toolchain / Windows SDK resource compiler
- Bun `1.4.2` (used only at build time; bundled into the package as `server/runtime/bun.exe`)
- Existing workspace `node_modules` with Vite `6.4.6` (`apps/web/node_modules/vite/bin/vite.js`) and the web app's installed dependencies
- MS .NET Framework 4 C# compiler `C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe`
- No NSIS, Inno Setup, WiX or admin rights are used. `-SkipReleaseBuild` is supported only for iterative rebuilds after `release-quick` was built.

The script cross-checks the three version files, runs Vite into the stage, bundles `apps/server/src/index.ts` and `packages/tools/src/sandbox/pyodide-worker.ts` with Bun (1390 and 2 modules respectively at the recorded build), builds `release-quick` with `--locked -j 1`, copies skills/assets/licenses, compiles the installer/uninstaller, writes a deterministic manifest and ZIP with fixed timestamps, and appends the installer footer. The script's recursive cleanup removes only the known disposable staging/build-temp paths under `apps/desktop/target/` and rejects reparse points in the path chain or inside a tree before deleting it; direct output-file deletion also rejects reparse points.

### Packaged contents and inventory

The installed root matches the 11.03 packaging contract in [lifecycle.md](lifecycle.md):

```text
anvil-desktop.exe              release-quick native app (60,557,824 bytes)
server/
  runtime/bun.exe              bundled Bun 1.4.2 runtime (86,096,984 bytes)
  app/
    launcher.js                packaging launcher wrapper (version substituted at build)
    index.js                   bundled existing server entry (7,801,523 bytes)
    pyodide-worker.ts          bundled local Python sandbox worker
    pyodide.asm.mjs            Pyodide runtime assets resolved from this folder
    pyodide.asm.wasm
    python_stdlib.zip
    pyodide-lock.json
  skills/                      all 5 real built-in skills (SKILL.md files)
  web/                         built web client (376 files), bundled fonts and OFL
licenses/OpenMono-OFL.txt      SIL OFL 1.1 text
LICENSE                        Anvil MIT license (identical to repository root)
THIRD_PARTY_NOTICES.txt        third-party notices and license references
README.txt                     user instructions, configuration, switches, data paths
Uninstall.exe                  per-user uninstaller (107,520 bytes)
manifest.json                  payload inventory: path, bytes, SHA-256 for 395 files
.anvil-install                 created at install time by installer (ownership marker)
```

Selected inventory hashes (full list is in `stage/manifest.json` and `SHA256SUMS.txt`):

| File | Bytes | SHA-256 |
| --- | ---: | --- |
| `Anvil-Desktop-Setup-0.1.0.exe` | 76,431,341 | `69594e844b3e0c308ace6ad771a21ce6574ec6e245aeb980e9ec27d4f5264234` |
| `Anvil-Desktop-Payload-0.1.0.zip` | 76,317,621 | `60780316f33494639a6c5c1b168dfb578687ecb92a82fc4b6ac76a1e27ff8b40` |
| `anvil-desktop.exe` | 60,557,824 | `ff0b90f3cfe6a4542fd18f744787990ffa0e718675f7adaccd543bc8130e4421` |
| `server/runtime/bun.exe` | 86,096,984 | `15277c59ccd6c6c20f8dc9716c2b59c1776320d606b6a8658f70be8799519ca4` |
| `server/app/index.js` | 7,801,523 | `23d04b309a8dd15ae4c17d808a10b0f014f757d412a5f47f9061bcbeeebcca1e` |
| `server/app/launcher.js` | 5,738 | `3eb64eab04ddc994e5c7f025306dc6289d2f95000b6f320403da2f8681990372` |
| `server/app/pyodide-worker.ts` | 28,091 | `2d23fa09f980379c9cf1908e2f40c4013b6d023654b34a34db2c5d5280edb27e` |
| `server/web/index.html` | 865 | `82afbe41286a9d5977b5dc9866ffc726871a4227c38682cd3757bb37ae548935` |
| `Uninstall.exe` | 107,520 | `252a7846c5b53916d8fbe07185008eea6f690cdaa84a6a23cdeeb4a4441828db` |
| `manifest.json` | 102,282 | `7d248adffad95fc61712abcb03237c541e229e4d1aa6481bc9d1ca6007ad0167` |
| `README.txt` | 7,968 | `aa8b7e4d1b29cba458b85e03862a776232c7106f91af39a29cd7d39ae3e65e08` |

Bundled server notes:

- `server/app/index.js` is a self-contained Bun bundle of the existing `apps/server/src/index.ts` dependency graph (Hono, Zod, Drizzle, AI SDK/provider adapters, MCP SDK, tools/engine/skills/memory) and requires no repository checkout or `node_modules` at runtime.
- `resolveBuiltinSkillsDir()` resolves `../skills` relative to the bundled `server/app/index.js` module URL, so all 5 real skill directories are staged at `server/skills/`; `GET /api/models` against the installed server lists them.
- `LocalWasmSandbox` resolves `./pyodide-worker.ts` relative to `server/app/index.js`; the bundled worker and local Pyodide assets are staged beside it at `server/app/`. The installed worker successfully executed `print(1+1)` with no repository resolution.
- `launcher.js` is a staging copy of `apps/desktop/packaging/windows/launcher.js` with `__ANVIL_VERSION__` replaced by `0.1.0`. It imports `./index.js` in the same Bun process, binds only loopback, verifies HTTP 200 / `application/json` / correct `Content-Length` / exact compact `{"ok":true,"version":"0.1.0"}` body, prints exactly one `ANVIL_SERVER_READY <token> 0.1.0` line only after health passes, and on stdin `shutdown` or EOF invokes the existing server SIGINT shutdown handler (`mcp.closeAll`, `server.stop(true)`, exit 0) with a bounded fallback. It never spawns a detached server child.
- Font license `apps/web/public/fonts/openmono-1.001/OFL.txt` is in `server/web/fonts/openmono-1.001/OFL.txt` and copied as `licenses/OpenMono-OFL.txt`; root `LICENSE` matches the repository; `THIRD_PARTY_NOTICES.txt` identifies OpenMono/SIL OFL, Bun, Pyodide MPL-2.0, Rune and bundled JS dependencies. No private `.env`, `node_modules`, `.git`, build maps or repository source trees are staged.
- Tests do **not** read the real repository `.env` or any real credentials. Spawned processes use `env_clear()` plus a fixed whitelist of isolated user/data/temp/shell folders, `ANVIL_INSTALLER_PROGRAMS_DIR`, `ANVIL_INSTALLER_DESKTOP_DIR` and synthetic provider-key sentinels (`anvil-synthetic-sentinel-...`); inventory tests assert the stage has no forbidden development/secret paths and no synthetic sentinel text. This is an inventory/hygiene check, not a claim that a live provider or real credentials were exercised.

### Installer behavior and safety (after review corrections)

Supported switches:

```text
/InstallDir=<absolute path>   per-user install target (default %LOCALAPPDATA%\Programs\Anvil Desktop)
/S, /Silent, /Quiet           no UI
/NoShellIntegration           no shortcuts
/NoLaunch                     do not launch after install
/Launch                       launch after silent install
/Rollback                     restore previous working version kept by last upgrade
/Uninstall                    remove owned app files; never user data
/LogFile=<path>               diagnostic log
```

Explicit empty `/InstallDir=` (including whitespace/quoted empty) is rejected; it never silently falls back to the default install directory. Test-only environment overrides redirect shortcuts for isolated tests: `ANVIL_INSTALLER_PROGRAMS_DIR` and `ANVIL_INSTALLER_DESKTOP_DIR`. Normal operation uses the real per-user shell folders and never writes the registry.

Safety properties implemented and exercised by tests:

- **Manifest-bound ownership:** `manifest.json` is the per-file allowlist (relative path, byte length, SHA-256 for every packaged file; `.anvil-install` is package metadata). The installer writes `manifest_sha256` into `.anvil-install`; ownership validation verifies the marker app/install-dir/version and the manifest SHA-256 before using the allowlist. Missing or tampered marker/manifest fails closed with a useful reason before mutation.
- **Selective deletion:** uninstall, backup cleanup and rotation remove only files whose manifest path, size and SHA-256 still match verified package content, plus the verified `manifest.json`/`.anvil-install` metadata, then remove only empty owned directories. Unrelated files (top-level and nested), unrelated directories and user-modified package files are preserved and logged; a directory containing such leftovers is not removed.
- **Recovery-safe upgrade/rollback:** upgrades move the old install to a sibling temporary path before replacing it and rotating the backup. A failure at any point after target replacement restores the previous working install and prior backup; if restoration itself fails, recovery copies are retained with paths in the error, never deleted. Rollback never unconditionally deletes `currentTemp`; failed swap/rotation attempts restore the previous target/backup when possible and retain the recovery directory otherwise.
- **Backup protection:** an existing backup must be an owned manifest-valid install containing only verified package files before rotation; unrelated or modified backup content causes a fail-closed refusal before any mutation. Uninstall removes verified backup files while preserving unrelated backup content and logs preserved items.
- **Path/reparse/data-root safety:** install, backup, disposable staging/temp paths and recursive tree walks reject directory/file reparse points before mutation. Install and backup paths are rejected if they overlap the real or overridden Anvil data roots (`%APPDATA%\com.anvil.desktop`, env `APPDATA` override, or `%RUNE_DIRS_ROOT%\data\com.anvil.desktop`). Relative paths, drive roots, Windows/system directories, Program Files/ProgramData, UNC paths, special user-folder roots, existing non-owned directories/backups and standalone/foreign uninstallers are rejected.
- **In-use uninstall safety:** before deleting anything, uninstall builds and verifies deletion plans for the target and any backup and opens every file scheduled for deletion with no sharing. A locked/in-use package file (for example the installed app executable) fails the uninstall before mutation; unlocking allows a clean retry.
- **Shortcut safety:** existing same-name `.lnk` files are inspected before install; unrelated targets (or unrecognized/unreadable shortcuts) cause fail-closed refusal before file mutation. Uninstall deletes only shortcuts whose `.lnk` target matches the installed exe/uninstaller; unrelated same-name shortcuts and unrelated Start Menu content are left untouched, and the Start Menu folder is removed only when empty.
- **Shell-free uninstaller handoff:** `Uninstall.exe` copies itself to `%TEMP%`, waits for the original process, and runs `/ApplyUninstall` from the copy. The string-built `cmd.exe`/`ping` delayed self-delete was removed; the temporary copy is retained for normal per-user temp cleanup (with an attempted direct delete) instead of spawning a shell.
- **Data preservation:** user data remains separate at `%APPDATA%\com.anvil.desktop` (or `RUNE_DIRS_ROOT/data/com.anvil.desktop`); server SQLite DB and uploads live in `<app_data>\server`, never in the install directory. Install, upgrade, rollback and uninstall never modify user data; validated file deletion also protects user files placed inside the install folder.
- **Accurate network boundary:** `README.txt` now states that the managed server listens on unauthenticated loopback HTTP, that loopback is not an authentication boundary (other local programs/local user sessions that can connect to loopback can call the same API), that the per-launch readiness token is only a private desktop↔launcher startup handshake and not an API credential, and that startup checks (free-port preflight, exact readiness line, independent strict `/api/health` contract, never adopting/killing an existing listener) detect port conflicts/wrong services but do not prevent other local clients once the server is running.

## Commands and results

All checks ran from the repository root with Windows PowerShell 5.1 unless noted; Rust commands used `--locked -j 1`.

| Command | Exit | Result |
| --- | ---: | --- |
| `powershell -NoProfile -ExecutionPolicy Bypass -File apps/desktop/packaging/windows/build.ps1` | 0 | Final rebuild produced installer/payload/stage/manifest/build-info/SHA256SUMS with hashes above; Vite 376 web files, Bun bundles 1390 modules + 2 worker modules, Cargo `release-quick` built incrementally |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package` | 0 | **3 passed, 0 failed, 9 ignored** in 0.01s (default artifact-free tests) |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1` | 0 | **12 passed, 0 failed, 0 ignored** in 66.24s (full real packaging suite; mandatory for release qualification) |
| `cargo +1.99.1 test ... --test windows_package -- --include-ignored --test-threads=1 failed_upgrade_rotation_and_rollback_preserve_working_install_and_backup` | 0 | On 2026-12-19, two additional targeted recovery-suite repeats passed (10.28s, 11.51s) |
| `cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --all-targets -- -D warnings` | 0 | Clean |
| `cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check` | 0 | Clean |
| `cargo +1.99.1 build --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --profile release-quick` | 0 | `release-quick` built; binary hash matches stage copy |
| `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 --workspace --no-fail-fast -- --quiet` | 0 | Historical 2026-12-19 run, **663 passed, 0 failed, 9 ignored** (`anvil-client` 111 + `anvil-desktop` 552 passed + 9 ignored packaging tests) |
| `git diff --check` | 0 | Clean (existing CRLF notices only) |

### `windows_package` integration target (12 tests: 3 default + 9 opt-in ignored)

Default tests (no built artifacts, no GUI, no port 3001, no real `.env` read):

1. **`test_roots_are_fresh_exclusive_under_ignored_target_without_recursive_removal`** — fresh unique exclusive roots under ignored `apps/desktop/target/test-data/windows-package`; allocating another root does not recursively remove an existing root/sentinel.
2. **`isolated_environment_is_clean_and_uses_synthetic_sentinel_without_real_credentials`** — isolated env whitelist contains `USERPROFILE`, `HOME`, `APPDATA`, `LOCALAPPDATA`, `RUNE_DIRS_ROOT`, `TEMP`, `TMP`, `ANVIL_INSTALLER_PROGRAMS_DIR`, `ANVIL_INSTALLER_DESKTOP_DIR` under the fresh root, synthetic provider-key sentinels, no unrelated inherited keys; `Command::get_envs()` matches.
3. **`packaged_documentation_and_installer_sources_keep_accuracy_and_safety_contracts`** — README documents accurate unauthenticated loopback/startup identity/data/manifest/shortcut behavior and excludes the false exclusivity claim; installer/uninstaller/core/build sources retain manifest verification, reparse/data-root/shortcut safety, shell-free retained temp handoff, explicit-empty `/InstallDir` rejection, and reparse-guarded build cleanup.

Opt-in real packaging tests (all marked `#[ignore]`; require locally built artifacts from `build.ps1` and must be run explicitly with `--include-ignored --test-threads=1`):

4. **`package_layout_inventory_manifest_and_secret_hygiene`** — required layout files non-empty; all 5 skill files match source bytes; web fonts/OFL and root LICENSE match source; README documents accurate boundary/data/config/switches; notices name OpenMono/Bun/Pyodide; manifest has 395 SHA-256 entries covering every staged file except itself; installer footer magic/bounds match payload size; no `.env`, `node_modules`, `.git`, `.github`, repository source trees; stage contains no synthetic sentinel text (no real `.env`/credentials read).
5. **`installer_isolated_upgrade_rollback_uninstall_shortcuts_and_path_safety`** — rejects unowned existing dir, drive root, relative path, unowned backup collision, unowned uninstall, standalone uninstaller; installs to path with spaces and verifies staged files/marker plus no app data/shortcut creation with `/NoShellIntegration`; upgrade restores packaged README and preserves prior build marker in `.anvil-backup`; rollback restores modified README and rotates backup; rollback without backup fails preserving install; shell integration creates 3 real `.lnk` shortcuts with verified targets; uninstall removes owned install/backup/shortcuts, preserves sibling/user data, and preserves the user-modified README with log report instead of deleting it.
6. **`uninstall_preserves_unrelated_files_and_fails_closed_on_invalid_metadata_data_overlap_and_reparse`** — actual installer regression: install `/S /NoLaunch /NoShellIntegration /InstallDir=...`, add top-level and nested unrelated files, run `/Uninstall` with same flags; verified package files/metadata removed and unrelated files byte-preserved; tampered `manifest.json` fails before mutation; junction inside install tree fails before mutation without touching junction target; explicit empty `/InstallDir=` forms rejected without default install; install path and backup path overlapping real/overridden Anvil data roots rejected; reparse-point install target rejected untouched.
7. **`unrelated_same_name_shortcuts_are_not_overwritten_or_deleted`** — pre-existing unrelated `Anvil Desktop.lnk` makes shell-integration install fail before file mutation and keeps shortcut target; uninstall removes owned Start Menu shortcuts while leaving an unrelated same-name desktop shortcut and unrelated Start Menu file/directory intact.
8. **`failed_upgrade_rotation_and_rollback_preserve_working_install_and_backup`** — backup directory locked (share-delete denied) makes upgrade rotation fail after target replacement and restores the marked working install/backup with no temp leftovers; backup containing unrelated file refuses upgrade before mutation; locked backup makes rollback swap fail and restores current installation/backup; unlocked rollback succeeds and rotates versions; simulated final rollback rotation failure (watcher occupies vacated backup path) preserves the recovery `.anvil-rollback-*` directory holding the replaced current installation and never deletes it.
9. **`in_use_uninstall_fails_safely_before_mutation`** — exclusive lock on installed `anvil-desktop.exe` makes uninstall fail before deleting/modifying any package or unrelated file; release lock and retry succeeds preserving unrelated file.
10. **`installed_release_desktop_managed_server_health_skills_uploads_and_restart_persistence`** — copied installer in fresh directory; clean isolated env/PATH (no global Bun/Rust), launches installed release-quick GUI with real `WM_CLOSE`; verifies exact raw health contract on loopback 3001; `/api/models` contains all 5 built-in skills; creates thread, uploads binary payload, downloads exact bytes; verifies DB/uploads under isolated `RUNE_DIRS_ROOT/data/com.anvil.desktop/server` and not install dir; `WM_CLOSE` exits 0 and port closes; relaunch verifies thread/snapshot/attachment persistence; scan of isolated app data finds no synthetic sentinel.
11. **`installed_launcher_eof_shutdown_occupied_port_and_pyodide_worker_assets`** — direct installed launcher prints exactly one token/version readiness line after health, stdin EOF graceful exit 0 with no token leak and port release; occupied loopback port fails nonzero without readiness; installed `pyodide-worker.ts` connects via IPC, resolves local WASM/stdlib, runs `print(1+1)` -> stdout `2\n` exit 0 offline.
12. **`desktop_streams_a_turn_against_an_isolated_scripted_fixture_server`** — headless Rune desktop (`AppState` + real `HttpTransport` worker) against isolated scripted chat fixture launched with packaged Bun from isolated cwd; sends `SUCCESS_TURN ...`, observes first streaming delta while running, continues fixture, reconciles completed saved snapshot with exact full answer and clean fixture shutdown.

No manual GUI interaction, VM, signing, publication or live-provider checks were newly performed for this remediation; the automated isolated tests above are the evidence.

## Limitations and what remains unverified

- **No pristine Windows environment/VM/Sandbox:** Windows Sandbox/VM tooling was not available and no Windows optional features were changed. The clean-env smoke ran on this host with a whitelisted environment, minimal `PATH` (`System32;Windows` only), isolated user/data/temp/shell directories and a copied installer, which proves no repository/global-tool resolution in that environment, but not a factory-pristine Windows install. A truly fresh Windows VM/host (including .NET Framework 4 runtime presence, SmartScreen/Defender reaction to the unsigned installer/DLL tamper reputation and any missing OS media/runtime component) remains unverified.
- **Unsigned local build:** No code signing, timestamping or publication was performed. SmartScreen/AV prompts and signed-installer behavior remain unverified.
- **Interaction surface not automated:** Interactive installer GUI click-through, Explorer double-click shortcut launch, Windows logoff/shutdown hooks and real live-screen-reader speech remain manual/unverified items; silent install/uninstall, isolated shortcut creation and WScript.Shell shortcut targets are tested.
- **Packaged backend with a real provider:** No live provider/accounts/credentials were used and no real streamed turn was sent through the packaged backend server. The packaged server was exercised for health, skills, thread/attachment persistence and restart; the streamed-turn-through-desktop check uses the existing isolated scripted fixture server. Provider-backed turns remain for manual/user verification.
- **Explicit loopback exposure:** The managed server is unauthenticated loopback HTTP so any local program/session able to connect to loopback can use its API while running. The readiness token/health checks and free-port preflight are startup/process-identity checks only, not an authentication or authorization boundary. Ownership checks protect against unrelated files/modified content/reparse points during package operations, but they are preflight filesystem checks and not an ACL defense against another process running as the same user racing paths between check and mutation.
- **Uninstaller temp copy:** `Uninstall.exe` intentionally leaves its temporary `/ApplyUninstall` copy in the per-user temp folder for normal temp cleanup rather than spawning a shell for delayed self-deletion; the retained copy is not automatically removed by the uninstaller.
- **Opt-in packaging suite:** The 9 real packaging tests are ignored in ordinary `cargo test`/workspace runs because they require locally built artifacts under ignored `apps/desktop/target/windows-package` (and the managed desktop/port-3001 test requires port 3001 free). Full release qualification must run `--include-ignored --test-threads=1` explicitly; default tests alone are not packaging qualification.
- **Inherited 11.02 manual screen-reader gap** remains documented in [accessibility.md](accessibility.md) and open for review before packaging/handoff.

## 11.05 handoff

- Reuse `apps/desktop/packaging/windows/build.ps1` (full build; `-SkipReleaseBuild` only after a fresh release build) and the artifacts under `apps/desktop/target/windows-package/` (ignored, local only). The installer is self-contained; copy it to a fresh directory for clean-host smoke tests.
- Mandatory real packaging qualification command (PowerShell, repository root):
  `cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1`
  then default tests and phase review fmt/clippy/workspace/Bun checks. The default `cargo test` command runs only the 3 artifact-free tests; do not treat it as full packaging qualification.
- For isolated tests/runs, pass `/InstallDir=<unique absolute path>` with `/S /NoShellIntegration /NoLaunch /LogFile=<path>` (or shell integration only with isolated `ANVIL_INSTALLER_PROGRAMS_DIR`/`ANVIL_INSTALLER_DESKTOP_DIR`) and isolate `USERPROFILE`, `HOME`, `APPDATA`, `LOCALAPPDATA`, `RUNE_DIRS_ROOT`, `TEMP`, `TMP`, `ANVIL_MCP_CONFIG`, `ANVIL_AUTH_FILE`, `PATH` under fresh disposable roots. Never read real `.env`/credentials; use synthetic sentinels. Free loopback port `3001` before launching the installed desktop without an explicit external server (the desktop managed origin is fixed at `http://127.0.0.1:3001`).
- Re-run the new regressions (unrelated-file/nested preservation, data-root/backup overlap, explicit empty `/InstallDir`, tampered manifest, reparse rejection, shortcut collisions, locked-backup upgrade/rollback recovery, watcher final-rotation retention, in-use uninstall failure) in 11.05. Do not mark pristine-host, signing, interactive GUI, live provider, logoff/shutdown or screen-reader items passed without evidence.
- Repeat 11.05 against the rebuilt installer before a release decision. The earlier qualification applies only to the withdrawn build.

## Changed files (task 11.04, including review corrections)

- `apps/desktop/packaging/windows/build.ps1`
- `apps/desktop/packaging/windows/launcher.js`
- `apps/desktop/packaging/windows/README.txt`
- `apps/desktop/packaging/windows/THIRD_PARTY_NOTICES.txt`
- `apps/desktop/packaging/windows/installer/Installer.cs`
- `apps/desktop/packaging/windows/installer/InstallerCore.cs`
- `apps/desktop/packaging/windows/installer/Uninstaller.cs`
- `apps/desktop/tests/windows_package.rs`
- `apps/desktop/reports/packaging.md` (this report)
- `docs/desktop/PROGRESS.md` (11.04 row + evidence)

No changes were made to `apps/desktop/Cargo.toml`, `Cargo.lock`, `bun.lock`, backend/web/protocol sources, root scripts, or existing 11.01–11.03 files. Generated outputs are under the ignored `apps/desktop/target/` tree.
