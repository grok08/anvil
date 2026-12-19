Anvil Desktop 0.1.0 - Local Windows Package
==========================================

Anvil Desktop is a per-user Windows application. The normal installer does not require
administrator rights and creates Start Menu and desktop shortcuts that launch
anvil-desktop.exe. The bundled local server runs on loopback only
(http://127.0.0.1:3001 by default) using the bundled Bun runtime in server/runtime/bun.exe.
No global Bun, Node or Rust installation is required at runtime.

Installed files
---------------
anvil-desktop.exe              Native desktop application
server/runtime/bun.exe         Bundled Bun runtime
server/app/launcher.js         Packaged launcher wrapper (startup, health, shutdown)
server/app/index.js            Bundled Anvil server entry
server/app/pyodide-worker.ts   Bundled local Python sandbox worker
server/app/pyodide*.{mjs,wasm} Local Pyodide runtime assets
server/app/python_stdlib.zip   Local Pyodide standard library
server/skills/                 Built-in skills (SKILL.md files)
server/web/                    Built web client, fonts and font license
Uninstall.exe                  Per-user uninstaller (keeps user data)
LICENSE                        Anvil MIT license
THIRD_PARTY_NOTICES.txt        Third-party notices and license references
licenses/OpenMono-OFL.txt      SIL Open Font License 1.1 for OpenMono
manifest.json                  Package inventory, sizes and SHA-256 hashes

User data is kept separately from the install folder
----------------------------------------------------
Conversations, uploads, preferences and drafts live in the per-user application data folder
com.anvil.desktop under %APPDATA%. The local server database and uploads live under that
folder's server subdirectory. Upgrading, rolling back or uninstalling the application never
removes this user data folder and never writes the server database into the install folder.

The managed server and its boundary
-----------------------------------
The managed local server listens on unauthenticated loopback HTTP (http://127.0.0.1:3001 by
default). Loopback is not an authentication boundary: while the server is running, any other
local program or local user session that can connect to loopback on this machine can call the
same API. The per-launch readiness token is only a private startup handshake between the
desktop and the launcher it spawned; it is not an API credential. Before attaching, the desktop
checks that the managed port is free, spawns the bundled launcher, requires the exact readiness
line and an independent /api/health response with the expected package version and compact
JSON contract, and never adopts or terminates an existing listener. Those checks detect port
conflicts and wrong services at startup; they do not prevent other local clients from using
the loopback server once it is running.

Install and uninstall file ownership
------------------------------------
Application files are listed with sizes and SHA-256 hashes in manifest.json, and the
ownership marker .anvil-install binds that manifest to the install folder. Uninstall, upgrade
backup rotation and rollback remove only verified package files listed in that manifest.
Unrelated files you add to the install folder (including nested files), and package files you
modify, are preserved and can prevent the folder from being removed. An upgrade refuses before
changing the working install if an existing backup contains unrelated or modified files, and
unrelated same-name shortcuts are never overwritten or deleted.

Managing the installation
-------------------------
- Normal install: run Anvil-Desktop-Setup-0.1.0.exe and choose Install. Shortcuts launch
  Anvil Desktop; the installer can also launch it after installation.
- Uninstall: use Start Menu > Anvil Desktop > Uninstall Anvil Desktop, or run
  Uninstall.exe inside the install folder. Your conversations, uploads and settings are kept.
- Upgrades preserve the previous working version in a sibling folder ending in
  .anvil-backup. If staging or verification fails, the previous working installation is
  left in place.
- Installer switches (for scripted or isolated installs):
    /InstallDir=<absolute path>   Choose the per-user install folder
    /S or /Silent                 Install without the installer window
    /NoShellIntegration           Do not create Start Menu or desktop shortcuts
    /NoLaunch                     Do not launch the app after installation
    /Launch                       Launch after a silent installation
    /Rollback                     Restore the previous version kept by the last upgrade
    /Uninstall                    Remove app files; user data is preserved
    /LogFile=<path>               Append installer diagnostics to a file
  Test-only environment overrides ANVIL_INSTALLER_PROGRAMS_DIR and
  ANVIL_INSTALLER_DESKTOP_DIR redirect shortcut creation to isolated folders.

Configuration
-------------
The local server inherits the desktop process environment. It also loads operating-system
per-user configuration from your profile (for example MCP server configuration under
%USERPROFILE%\.anvil\mcp.json and provider auth files referenced by ANVIL_AUTH_FILE). The
package does not embed API keys, tokens, passwords or a .env file. Configure providers on
the machine where you run Anvil, for example with these environment variables (names only;
values are yours to supply):

  OPENCODE_API_KEY                OpenCode Go chat/decision/embedding provider key
  OPENCODE_GO_BASE_URL            Optional OpenCode Go base URL override
  OPENAI_COMPATIBLE_BASE_URL      Generic OpenAI-compatible provider base URL
  OPENAI_COMPATIBLE_API_KEY       Optional generic provider key
  OPENAI_COMPATIBLE_PROVIDER_NAME Optional generic provider name
  OPENAI_COMPATIBLE_MODEL         Optional generic provider model
  OPENAI_API_KEY                  Optional OpenAI key
  OPENROUTER_API_KEY              Optional OpenRouter key
  ANVIL_DEFAULT_MODEL             Default model ID (default: auto)
  ANVIL_DECISION_MODEL            Optional fast router/decision model ID
  ANVIL_EMBEDDING_MODEL           Optional embedding model ID
  ANVIL_SERVER_URL                Explicit external server origin (stays attached/external)
  ANVIL_MCP_CONFIG                Optional MCP configuration file path
  ANVIL_AUTH_FILE                 Optional provider auth file path
  ANVIL_SEARCH_PROVIDER           Search provider selection; set none to disable search
  ANVIL_SANDBOX                   local/auto/docker/off local code sandbox selection
  ANVIL_SANDBOX_PREPARE           Set off to skip Docker sandbox image preparation

The desktop also accepts --server <origin> on the command line. Explicit CLI, environment
and saved server targets are treated as external attached servers; the bundled managed server
is used only when no explicit target is supplied and the packaged server/ directory is
present. A listener already using port 3001 is never adopted or terminated.

Troubleshooting
---------------
- If startup reports that the local server port is occupied, close the other service on
  port 3001 (or configure an external server explicitly) and retry.
- The launcher writes startup diagnostics to its own stdout/stderr; the desktop drains and
  discards ordinary child output and never puts readiness tokens into user-visible errors.
- The uninstaller copies itself into %TEMP% and waits for the original process to exit before
  removing files. The temporary copy is retained for normal per-user temp cleanup; no shell
  command is spawned to delete it.
- On exit the desktop sends "shutdown" on the launcher's stdin and closes it. The launcher
  invokes the existing server shutdown path (close MCP sessions, stop accepting, close the
  SQLite database) and exits. If it does not exit within the bounded timeout, the desktop
  terminates only the child it spawned.

Licenses and notices are in LICENSE, THIRD_PARTY_NOTICES.txt and licenses/.
