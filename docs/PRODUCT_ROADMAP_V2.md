# Anvil V2 Product Roadmap — From Eval Harness to First-Class Workbench

**Status:** Active Plan (Created 2026-12-08)
**Product Positioning:** **Local-first, inspectable AI research & engineering workbench** for technical power users—combining user-owned temporal memory, hybrid multi-provider model routing (OpenCode Go + GitHub Copilot + BYOK), zero-daemon code execution, native agentic tools, and MCP integrations.
**Core Strategy Shift:** Stop trying to make a fast reasoning model (`deepseek-v4.1-flash`) beat frontier models via slow multi-pass critic/repair loops. Instead, combine **fast/cheap models for routing, memory gating, and instant turns** with **native tool calling and automatic escalation to `github-copilot/gpt-6.1-terra`** for deep research, synthesis, and vision turns—while shipping the daily-driver workbench features that make Anvil genuinely preferable to ChatGPT web.

---

## 1. Diagnosis & Empirical Baseline (Why We Are Pivoting)

The 2026-12-08 comparison against `chatgpt-plus-high` (`evals/runs/2026-12-08_06-15-40-719_reference-frontier-chatgpt-plus-high.md` vs. `evals/runs/2026-12-08_04-56-00-351_anvil-flash-vs-chatgpt.md`) exposed four hard realities:

1. **Latency is currently unusable for a daily-driver product:** Anvil ran at **49.3 s median TTFT**, **174.3 s p95 TTFT**, and **105.0 s median latency** vs. ChatGPT Plus High at **11.1 s median TTFT** and **28.5 s median latency**.
2. **Multi-pass critic/repair on `deepseek-v4.1-flash` is net negative:** Across 15 cases, Anvil burned **238,874 hidden reasoning tokens** to emit **50,419 visible text tokens** (4.7:1 hidden tax). Aggregated M4 runs already proved `selectiveVerify` lift is within run-to-run noise (`78.9%` after vs. `79.6%` before) while doubling cost and latency.
3. **Host Docker Desktop as the default sandbox is fragile:** On `md-large-ledger-scan`, Docker Desktop was not running (`dockerDesktopLinuxEngine` pipe missing), causing **10 Python sandbox failures + 17 cleanup failures**. Worse, the failed run surfaced as exit code 1 and triggered a **6.3-minute (377 s) verifier repair pass** (14.9 min total turn) that still failed to compute `1181440223`.
4. **Daily-driver table stakes are missing:** `apps/web` is still a text-only chat box—no image/vision upload, no PDF/CSV/code attachments, no MCP tools wired into the turn loop, no project-scoped workspaces, and no side-by-side model comparison.

### What We Keep (Existing Strengths)
- **M3 4-bucket temporal memory + `jev-1.14` relevance gate** (`packages/memory`): 100% recall, 0/144 distractor leaks, atomic temporal supersession, transparent Memory Inspector pills.
- **Pure event-sourced `@anvil/engine` + `@anvil/protocol` + Drizzle SQLite DAG** (`fork`/`revert`/`steer`) + single-layer `StreamScheduler` (`drainBefore()`).
- **Code-context-safe `CitationStreamFilter`** and query-aware full-page Markdown extraction (`@anvil/tools`).

---

## 2. Target Hybrid Model Architecture

Anvil leverages both active subscriptions cleanly behind `@anvil/models`:

| Role | Default Model | Provider | Target SLA / Behavior |
| --- | --- | --- | --- |
| **Intent routing & memory gating** | `opencode-go/jev-1.14` | OpenCode Go | <150 ms, System One `/systemone/v1/systemone` |
| **Episodic embeddings** | `opencode-go/qwen3-embedding-8b` | OpenCode Go | 4096-dim, >=25 s cold timeout |
| **Fast / routine / instant turns** | `opencode-go/deepseek-v4.1-flash` | OpenCode Go | `reasoning: "low"`, 0 tools on `instant`, **<2 s TTFT** |
| **Deep / complex / vision turns & manual frontier pick** | `github-copilot/gpt-6.1-terra` | GitHub Copilot | Native multi-step tool loop, vision-enabled, **<8 s TTFT** |
| **Optional frontier picks** | `github-copilot/claude-sonnet-5.5`, `github-copilot/gemini-4-neon`, `github-copilot/gpt-6.2-sol`, `github-copilot/gpt-6-luna`, `opencode-go/kimi-k3.1-pro` | GitHub Copilot / OpenCode Go | User-selectable in TopBar and via Compare-Model fork |

### Non-Negotiable Architecture & UX Invariants
1. **Strict workspace boundaries stay intact:** `protocol` imports nothing internal; `models`, `memory`, `skills`, `tools` import only `protocol`; `engine` stays DB-free; `apps/web` imports only `protocol`.
2. **Copilot premium-request hygiene:** Every GitHub Copilot request MUST set `X-Initiator: user` on the initial user-prompted step and `X-Initiator: agent` on every subsequent tool-result continuation step within the same turn, so a multi-step agentic turn consumes **1** user request, not N.
3. **Zero-daemon default:** Fresh `bun run dev` executes Python, JS, and TS code with **zero Docker dependency**.
4. **Hard UX latency targets:**
   - Instant turns: **<2 s TTFT**
   - Grounded / tool turns: **<8 s TTFT**
   - p95 TTFT across core suite: **<25 s**

---

## 3. Detailed Build Sequence

---

### Build 1 — Native GitHub Copilot Provider (`@anvil/models`, `apps/server`, `apps/web`)

**Goal:** First-class GitHub Copilot integration with Device-Code OAuth, automatic token refresh, proper Copilot headers, built-in model profiles starting with `github-copilot/gpt-6.1-terra`, and UI connect/switch flow.

#### Scope & Files
1. **Protocol (`packages/protocol/src/api.ts`, `packages/protocol/src/models.ts`):**
   - Add `ProviderAuthStatusSchema` (`provider`, `connected`, `accountLabel?`, `expiresAt?`, `error?`).
   - Add Device-Code OAuth response schemas: `CopilotDeviceFlowStartSchema` (`deviceCode`, `userCode`, `verificationUri`, `expiresIn`, `interval`) and `CopilotDeviceFlowPollSchema` (`status: "pending" | "slow_down" | "authorized" | "expired" | "denied"`, `accountLabel?`).
   - Optional `tier?: "fast" | "balanced" | "frontier"` on `ModelProfileSchema` to drive Auto-Route escalation cleanly.
2. **Credential store & Copilot adapter (`packages/models/src/providers/github-copilot.ts`, `packages/models/src/auth-store.ts`):**
   - Persist GitHub OAuth refresh token in `~/.anvil/auth.json` (mode `0600` on POSIX; overrideable via `ANVIL_AUTH_FILE` or `GITHUB_COPILOT_TOKEN` env var).
   - Implement GitHub Device Flow:
     - `POST https://github.com/login/device/code` -> returns `user_code`, `verification_uri`, `device_code`, `interval`.
     - Poll `POST https://github.com/login/oauth/access_token` -> saves long-lived GitHub OAuth token.
   - Implement Copilot short-lived token exchange & caching:
     - `GET https://api.github.com/copilot_internal/v2/token` -> caches bearer token + `endpoints.api` (`https://api.githubcopilot.com`) with 60 s pre-expiry refresh buffer.
   - Wrap `fetch` with `createHeaderEnforcingFetch` (preserving `fetch.preconnect` per `ENGINEERING_LESSONS.md`) to enforce:
     - `Authorization: Bearer <copilot_session_token>`
     - `User-Agent: anvil/0.1.0`
     - `Editor-Version` / `Editor-Plugin-Version` / `Copilot-Integration-Id` headers required by Copilot API
     - `Openai-Intent: conversation-panel`
     - **`X-Initiator: user` vs `agent`** determined dynamically per request (inspect request messages: if the last message is a `tool` / `function_call_output` result or caller passes `initiator: "agent"`, send `agent`; otherwise `user`).
     - `Copilot-Vision-Request: true` automatically when any message contains an image part.
   - Wire chat/reasoning/tools through `@ai-sdk/openai-compatible` (or `@ai-sdk/openai` responses endpoint where required by `gpt-6.1-terra` — verify live against Copilot API with a real probe test before locking wire shape).
3. **Model Registry & Gateway (`packages/models/src/registry.ts`, `packages/models/src/gateway.ts`):**
   - Register built-in profiles:
     - `github-copilot/gpt-6.1-terra` (`tier: "frontier"`, `nativeReasoning: true`, `strictJsonSchema: true`, `parallelToolCalls: true`, `vision: true`, `needsCriticOnDeep: false`)
     - `github-copilot/gpt-6.2-sol`, `github-copilot/claude-sonnet-5.5`, `github-copilot/gemini-4-neon`, `github-copilot/gpt-6-luna`
   - Expose `gateway.getGitHubCopilot()` and update `resolveChatModel()` to route `github-copilot/*` IDs transparently.
4. **Server & Web UI (`apps/server/src/app.ts`, `apps/web/src/api/client.ts`, `apps/web/src/components/TopBar.tsx`):**
   - Endpoints:
     - `GET /api/providers/auth` -> connected status for OpenCode Go & GitHub Copilot
     - `POST /api/providers/github-copilot/device/start` -> begins device OAuth flow
     - `POST /api/providers/github-copilot/device/poll` -> polls & persists token
     - `DELETE /api/providers/github-copilot/auth` -> disconnect/logout
   - UI: "Connect GitHub Copilot" modal showing the one-time `user_code`, direct link to `verification_uri`, automatic polling, and live connected badge; group models in the TopBar dropdown by provider (`Auto`, `GitHub Copilot`, `OpenCode Go`).

#### Verification Gate (Build 1)
- Unit tests with ephemeral `Bun.serve` proving: device flow state transitions, token refresh before expiry, `X-Initiator: user` on step 1 vs `X-Initiator: agent` on tool continuation, and `Copilot-Vision-Request: true` on image payloads.
- Live probe test against `github-copilot/gpt-6.1-terra`: streaming prose + reasoning deltas + tool call + token usage succeed end-to-end in `apps/server` and `packages/evals`.

---

### Build 2 — Zero-Daemon Default Sandbox (`@anvil/tools`, `@anvil/engine`)

**Goal:** Reliable, sub-second Python/JS/TS code execution out of the box on Windows/macOS/Linux without Docker Desktop, plus clean error classification when Docker is explicitly selected and unavailable.

#### Scope & Files
1. **Pyodide + Isolated Bun JS/TS Sandbox (`packages/tools/src/sandbox/local-wasm.ts`):**
   - Implements existing `CodeSandbox` interface (`name: "local-wasm"`).
   - **Python backend:** Pyodide (`pyodide` npm package, WASM Python 3.12+ in-process or isolated Bun `Worker` so infinite loops / timeouts can be terminated cleanly via `worker.terminate()`!).
     - Mounts virtual `/work` directory in Pyodide's MEMFS (ready for Build 4 file attachments!).
     - Default-deny network (Pyodide inside worker has no `fetch`/`WebSocket` globals exposed).
     - Enforces `timeoutMs` via hard `worker.terminate()`, `maxOutputBytes` cap on captured stdout/stderr, and registers a `TurnResourceHandle` that terminates any running worker on `onTurnEnded()`.
     - Keeps a warm idle worker pool (1 warm worker) so subsequent runs execute in **<150 ms** instead of paying WASM init every turn.
   - **JS/TS backend:** Isolated `Bun.spawn(["bun", "run", tempScript])` (or isolated `Worker`) with:
     - Stripped `env` (no `OPENCODE_API_KEY`, no `GITHUB_COPILOT_TOKEN`, no user secrets)
     - Temp working directory cleaned up in `onTurnEnded()`
     - Hard `timeoutMs` kill + `maxOutputBytes` cap.
2. **Sandbox Factory (`packages/tools/src/sandbox/factory.ts`):**
   - `createDefaultCodeSandbox(env)`:
     - Defaults to `LocalWasmSandbox` (`ANVIL_SANDBOX=local`, default).
     - Uses `DockerCodeSandbox` only when `ANVIL_SANDBOX=docker`.
     - Optional `auto` mode tries Docker only if daemon ping succeeds in <200 ms, else falls back cleanly to `LocalWasmSandbox`.
3. **Fix Docker Daemon-Dead Classification (`packages/tools/src/sandbox/docker.ts`, `packages/engine/src/sandbox-runner.ts`):**
   - Detect daemon connection errors (`dockerDesktopLinuxEngine`, `Cannot connect to the Docker daemon`, `Is the docker daemon running`, exit code 125/127 with daemon stderr) and throw `SandboxUnavailableError` immediately—**never** return `{ exitCode: 1 }` as if the user's code failed a test, and **never** attempt `docker rm --force` cleanup when container creation never connected to a daemon.

#### Verification Gate (Build 2)
- `bun test` passes new `LocalWasmSandbox` tests: Python FNV-1a calculation, CSV parsing in `/work`, TypeScript execution, infinite-loop timeout kill, output-cap enforcement, and env-secret isolation (asserting `process.env` / `os.environ` cannot read host API keys).
- With Docker Desktop **stopped**, running `md-large-ledger-scan` executes Python in `LocalWasmSandbox`, produces exact hash `1181440223`, and completes in **<15 s total**.

---

### Build 3 — Native Agentic Tool Loop, Model Escalation & Critic Tax Removal (`@anvil/engine`, `@anvil/models`, `@anvil/protocol`)

**Goal:** Replace the slow, brittle linear pipeline (`pre-search → regex follow-up → draft → critic → repair`) with a clean AI SDK v7 multi-step tool loop + automatic `Flash → GPT-6.1 Terra` model escalation.

#### Scope & Files
1. **Protocol Updates (`packages/protocol/src/flags.ts`, `packages/protocol/src/events.ts`, `packages/protocol/src/api.ts`):**
   - Set `DEFAULT_EXPERIMENT_FLAGS.selectiveVerify = false` (keep flag available for explicit "Verify" opt-in).
   - Add `agenticTools: boolean` (default `true`) and `autoModelEscalation: boolean` (default `true`) to `ExperimentFlagsSchema`.
   - Add optional `resolvedModelId` and `escalatedFromModelId?` on `turn/started` event so the UI transparently displays when `Auto` escalated a turn from `deepseek-v4.1-flash` to `github-copilot/gpt-6.1-terra`.
   - Add structured tool call metadata on `TurnItemContentSchema` (`toolName?`, `toolCallId?`, `toolArgs?`, `toolStatus?: "running" | "succeeded" | "failed" | "awaiting_approval"`).
2. **Native Tool Suite (`packages/engine/src/agent-tools.ts`):**
   - Define AI SDK v7 `tool(...)` definitions bound per turn:
     - `web_search`: `{ queries: string[], recencyDays?: number }` -> runs parallel search via `@anvil/tools`, returns ranked hits + snippets, emits `webSearch` work item.
     - `fetch_page`: `{ url: string, focusQuery?: string }` -> runs Readability + query-aware excerpting, registers `[N]` `SourceRecord` via `source/registered`, returns `[N] <title>\n<excerpt>`.
     - `run_code`: `{ language: "python" | "javascript" | "typescript", code: string }` -> runs in `TurnCodeSandbox` (default `LocalWasmSandbox`), streams `codeExecution` item live, returns stdout/stderr/exitCode.
     - `search_memory`: `{ query: string }` -> queries `@anvil/memory` episodic summaries & archived facts on demand, emits `memory/applied` when used.
   - Enforce per-turn step budget (`stepCountIs(6)` on `deep`, `stepCountIs(4)` on `grounded`, 0 tools on `instant`) and abort propagation across every tool call.
3. **Engine & Stream Executor (`packages/engine/src/turn-engine.ts`, `packages/engine/src/model-calls.ts`):**
   - Extend `ModelStreamExecutor` to accept `tools`, `stopWhen`, and yield `tool-call` / `tool-result` stream chunks alongside `reasoning-delta` and `text-delta`.
   - **Auto-Escalation Policy (`resolveTurnModel`):**
     - When user selects `"auto"` (default) or `autoModelEscalation` is enabled on a fast model:
       - `effort === "instant"` -> `opencode-go/deepseek-v4.1-flash` with `reasoning: "low"` and **no tools** (<2 s TTFT).
       - `effort === "grounded"` -> `opencode-go/deepseek-v4.1-flash` with `reasoning: "low"` + native tools (or `gpt-6.1-terra` if coding/research requires high precision).
       - `effort === "deep"` OR `hasImageAttachments` -> escalate to `github-copilot/gpt-6.1-terra` (fallback: `opencode-go/kimi-k3.1-pro` if Copilot isn't connected).
     - Explicit manual model selection always overrides Auto (except clear warning/auto-switch on vision if needed).
   - Remove `needsCriticOnDeep: true` from builtin profiles in `packages/models/src/registry.ts`; only run `verifier.ts` when `flags.selectiveVerify === true`.
   - Keep `CitationStreamFilter` active on final assistant prose so `[n]` citations stay 100% validated against registered `SourceRecord`s.
4. **UI Work Timeline (`apps/web/src/components/WorkTimeline.tsx`, `apps/web/src/components/TopBar.tsx`):**
   - Render live tool calls (`web_search`, `fetch_page`, `run_code`, `search_memory`) cleanly inside the collapsible Work Timeline with inputs, outputs, and duration.
   - Show subtle model badge on each turn (e.g. `Flash` vs `GPT-6.1 Terra · escalated`) and an optional "Verify" toggle in the composer.

#### Verification Gate (Build 3)
- Re-run the 15-case core eval suite with `Auto (Flash -> GPT-6.1 Terra)` + native tools:
  - **Median TTFT < 8 s** (down from 49.3 s)
  - **p95 TTFT < 25 s** (down from 174.3 s)
  - **Case pass rate >= 13/15 (86.7%+)**, including passing `md-large-ledger-scan` (`1181440223`) AND un-leaked `dr-ai-sdk-v6-v7-streaming-migration`.
  - Verify `X-Initiator: agent` fires on all tool-continuation steps (1 user-initiated request per turn).

---

### Build 4 — File/Image Attachments, Vision & File-to-Sandbox (`@anvil/protocol`, `apps/server`, `apps/web`, `@anvil/engine`)

**Goal:** Make Anvil capable of real daily work with screenshots, PDFs, CSVs, JSON logs, and source files.

#### Scope & Files
1. **Protocol & DB (`packages/protocol/src/api.ts`, `apps/server/src/db/schema.ts`, `apps/server/src/db/repository.ts`):**
   - Add `AttachmentRecordSchema` (`id`, `turnId?`, `filename`, `mimeType`, `sizeBytes`, `kind: "image" | "text" | "csv" | "pdf" | "binary"`, `storagePath`, `sha256`, `createdAt`).
   - Add `attachments` SQLite table + local blob storage under `~/.anvil/uploads/<threadId>/<id>_<safeName>` (with size cap, e.g., 20 MB per file, sanitized filename).
   - Extend `StartTurnRequestSchema` with `attachmentIds?: string[]`.
2. **Server Upload & Extraction (`apps/server/src/app.ts`, `packages/tools/src/extract/pdf-extractor.ts`):**
   - `POST /api/attachments` (multipart upload) + `GET /api/attachments/:id` (serve thumbnails/files).
   - Text/code/JSON/CSV files: expose compact preview (first 40 lines + schema/row count) in prompt AND pass full file bytes into `TurnEngine` so `run_code` mounts them at `/work/<filename>` in the Pyodide/JS sandbox!
   - PDF files: extract clean text/pages server-side and register as a `kind: "file"` `SourceRecord` (`[1]`) so answers cite page numbers cleanly.
   - Images (`png`, `jpeg`, `webp`, `gif`): attach as native AI SDK `image` content parts in `ModelMessage` and auto-route to a `vision: true` model (`github-copilot/gpt-6.1-terra`) if the active model lacks vision.
3. **Web Composer UI (`apps/web/src/App.tsx`, `apps/web/src/components/AttachmentBar.tsx`):**
   - Drag-and-drop onto thread, clipboard image paste (`Ctrl+V`), and file picker button.
   - Preview chips above composer (image thumbnails, file size, remove button) + attachment chips rendered inside persisted user turns.

#### Verification Gate (Build 4)
- End-to-end test + live UI check:
  1. Paste a screenshot -> routed automatically to `github-copilot/gpt-6.1-terra` with `Copilot-Vision-Request: true` and accurately described.
  2. Drop a 500-row CSV -> model calls `run_code("python", ...)` reading `/work/data.csv` and returns exact aggregated stats in <10 s.

---

### Build 5 — Real MCP Client + Tool Approval UX (`@anvil/tools`, `@anvil/engine`, `apps/server`, `apps/web`)

**Goal:** Fulfill the `@modelcontextprotocol/sdk` contract in `ARCHITECTURE.md` so Anvil connects to local and remote developer tools (filesystem, GitHub, Postgres, Linear, custom servers).

#### Scope & Files
1. **MCP Manager (`packages/tools/src/mcp/manager.ts`, `packages/tools/src/mcp/types.ts`):**
   - Add `@modelcontextprotocol/sdk` to `packages/tools/package.json`.
   - Support both `stdio` (local subprocesses with clean shutdown) and `http` (Streamable HTTP / SSE) servers loaded from `~/.anvil/mcp.json` (plus `ANVIL_MCP_CONFIG` env override).
   - Discover tools (`listTools`), namespace them as `mcp__<server>__<tool>`, enforce per-call timeouts and output truncation, and classify each tool by annotation (`readOnlyHint` -> auto-run; mutating/destructive -> require user approval unless server is marked `trust: "auto"`).
   - Register cleanup hooks via `TurnResourceHandle` so interrupted turns abort in-flight MCP calls cleanly.
2. **Protocol & Approval Handshake (`packages/protocol/src/events.ts`, `packages/protocol/src/api.ts`, `apps/server/src/app.ts`):**
   - Add `tool/approvalRequired` event (`turnId`, `itemId`, `approvalId`, `server`, `toolName`, `argsPreview`, `reason`) and `POST /api/threads/:id/approvals/:approvalId` (`{ decision: "approve" | "deny" | "always_allow_session" }`).
   - Pause the specific tool execution promise inside `TurnEngine` until approved, denied, or turn interrupted (keeping SSE heartbeat alive).
3. **Web UI (`apps/web/src/components/McpSettingsModal.tsx`, `apps/web/src/components/WorkTimeline.tsx`):**
   - Settings drawer showing configured MCP servers, connection status, discovered tool count, enable/disable toggle, and reload button.
   - Inline Approve / Deny card inside the Work Timeline when a mutating MCP tool requests permission.

#### Verification Gate (Build 5)
- Integration test against a real local stdio MCP server: tool discovery, auto-approved read call, paused write call resolved via `POST /approvals/:id` (both approve and deny paths), and clean subprocess teardown on interrupt.

---

### Build 6 — Project-Scoped Memory, Model-Compare Branching & Upgraded Artifacts (`@anvil/memory`, `apps/server`, `apps/web`)

**Goal:** Turn Anvil's two unique architectural advantages (M3 temporal memory + SQLite conversation DAG) into visible daily-driver superpowers, and close the visual polish gap with ChatGPT.

#### Scope & Files
1. **Projects / Workspaces (`packages/protocol/src/memory.ts`, `packages/memory/src/curator.ts`, `apps/server/src/db/schema.ts`, `apps/web/src/components/Sidebar.tsx`):**
   - Add `projects` table (`id`, `name`, `description`, `customInstructions`, `createdAt`, `updatedAt`) and optional `projectId` on `threads` and `temporal_facts` (`projectId = null` means global).
   - Update `MemoryCurator.curate()` to merge `global` + active `projectId` facts and custom instructions while keeping the same `jev-1.14` relevance gate and 0-leak restraint.
   - Sidebar groups threads by Project with a project settings panel (custom instructions + pinned project reference files).
2. **One-Click "Compare Model" DAG Fork (`apps/web/src/App.tsx`, `apps/web/src/components/AssistantAnswer.tsx`):**
   - Add a **"Compare with..."** button on any assistant turn (e.g., forked from `deepseek-v4.1-flash` to `github-copilot/gpt-6.1-terra`, or vice versa) that calls existing `POST /api/threads/:id/fork` (or creates a sibling branch under the same `parentTurnId`) and renders a clean **side-by-side split view** of both sibling turns with latency/token badges and a "Keep this branch" button.
3. **Interactive Artifacts Upgrade (`apps/web/src/components/ArtifactCard.tsx`, `apps/web/src/components/artifact-document.ts`, `packages/engine/src/artifact.ts`):**
   - Support structured chart/widget artifacts (`application/vnd.anvil.chart+json` rendered with a lightweight bundled chart/table component or safe sandboxed HTML/SVG/JS calculator with bundled Tailwind/Chart helper) alongside existing sandboxed HTML/SVG artifacts.
   - Add full-screen expand, code/preview toggle, and copy/download actions.

#### Verification Gate (Build 6)
- Memory isolation test: project A facts never leak into project B threads, while global facts apply to both with 0 distractor leaks.
- UI verification: fork a turn to compare `deepseek-v4.1-flash` vs `github-copilot/gpt-6.1-terra` side-by-side and switch active DAG leaf cleanly.
- Interactive chart/calculator artifact renders cleanly inside CSP-protected sandbox with zero console warnings.

---

### Build 7 — Honest Eval Calibration & Daily-Driver Dogfooding (`@anvil/evals`)

**Goal:** Make the benchmark suite trustworthy so future changes never chase illusions.

#### Scope & Files
1. **Hard Latency/TTFT Gates (`packages/evals/src/types.ts`, `packages/evals/src/runner.ts`, `packages/evals/src/report.ts`):**
   - Track and flag SLA breaches per category (instant TTFT > 3 s, grounded/deep TTFT > 15 s, total turn latency > 60 s).
   - Separate **Accuracy Win Rate** from **Style/Conciseness Win Rate** in pairwise reports so `acc=tie` conciseness wins never masquerade as capability wins.
2. **Fair External Reference Capture:**
   - Never grade stripped DOM text lacking `href` URLs as 0% citations; compare either against official APIs with search/code tools or a Markdown+URL extractor that preserves links and LaTeX cleanly.
3. **Real-World Non-Anvil Case Pack (`packages/evals/src/cases/`):**
   - Add 10–15 real non-Anvil tasks: messy uploaded CSV analysis, multi-turn debugging follow-ups, real external library research, ambiguous product specs, and cross-turn project-memory recall.
4. **Dogfood Gate:**
   - Run Anvil as the primary daily workbench for 48 hours of real non-coding-agent work; log every urge to switch back to ChatGPT/Claude as a P0/P1 issue and fix the top friction points before adding new features.

---

## 4. Explicit Non-Goals (Do Not Build Until Builds 1–7 Pass)

- **No Electron / Tauri desktop shell** until the web workbench passes daily-driver dogfooding.
- **No multi-tenant SaaS auth / billing / cloud hosting** (personal OpenCode Go and GitHub Copilot subscriptions are local single-user).
- **No regex micro-tuning for individual golden eval prompts** (`deriveAtomicRequirements` hacks, symbol-specific rules). Fix capability gaps through real tools and model escalation, never prompt-specific patches.
- **No voice mode or mobile app** during V2.

---

## 5. Architecture Decision Summary

| Decision | Choice | Reason |
| --- | --- | --- |
| Primary frontier provider | Native **GitHub Copilot** (`github-copilot/gpt-6.1-terra`) | Zero extra per-token bill on existing sub; unlocks frontier reasoning, native tool calling, and vision. |
| Copilot multi-step billing | `X-Initiator: user` on step 1, `agent` on tool continuations | Prevents multi-step tool loops from burning N premium requests per turn. |
| Default code sandbox | **Pyodide (WASM Python) + isolated Bun worker** (`Docker` opt-in) | <300 ms startup, zero daemon dependency on Windows, eliminates Docker-down failures. |
| Turn orchestration | **Native AI SDK v7 multi-step tool loop**; `selectiveVerify` off by default | Cuts TTFT from 49 s -> <8 s, lets the model self-correct retrieval/code directly instead of brittle pre-search + critic/repair passes. |
| Model routing | **`Auto` cascade:** `jev-1.14` router -> `deepseek-v4.1-flash` (`instant`) / `gpt-6.1-terra` (`deep` + `vision`) | Matches answer quality to task difficulty without wasting latency or reasoning tokens. |
