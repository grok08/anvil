# Anvil

**Anvil** is an open-source, model-agnostic **Answer Engine**—the complete system around any LLM that turns raw tokens (even from fast/open models) into grounded, verified, deeply personalized, ChatGPT-class answers.

## Anvil Desktop demo

[![Anvil Desktop demo](docs/media/anvil-desktop-demo.gif)](docs/media/anvil-desktop-demo.mp4)

**Watch the full 29-second demo:** [docs/media/anvil-desktop-demo.mp4](docs/media/anvil-desktop-demo.mp4) (1920×1296). The GIF above is a 12-second preview.

The tour is rendered from Anvil Desktop's deterministic scenes with sample data only: rich answers and actions, grounded citations, live streaming and steering, tool approvals, the work timeline, memory inspection, charts and artifacts, model comparison, keyboard-first navigation, and persisted preferences.

## Anvil Desktop

Anvil includes a native Windows desktop client in [`apps/desktop`](apps/desktop), built with **Rust + Rune** and connecting to the same local Anvil server over HTTP and SSE. It is a native GPU-rendered app (no embedded browser, no console window) with:

- **Streaming chat** with Markdown, syntax-highlighted code, KaTeX math, Mermaid diagrams, stop/steer, tool approvals, and completion reconciliation against saved snapshots.
- **Grounded answers** with inline citation pills, a source drawer, collapsible thought/tool timelines, model and usage metadata, copy/retry/follow-up actions, and answer actions for branching, forking, and comparison.
- **History and structure** with projects, thread rename/delete, sibling branches, fork from any turn, scoped drafts, and fast keyboard navigation (`Ctrl/Cmd+N`, `Ctrl/Cmd+B`, `Ctrl/Cmd+K` quick switcher).
- **Personalization** with full/read-only/incognito memory modes, a Memory Inspector, temporal facts, profile editing, episodic recall, and feedback.
- **Attachments and artifacts** with upload/download, retry/removal, native charts and sortable tables, safe SVG previews, CSV/SVG/HTML export, and inert HTML source handoff.
- **Services** with MCP status and trust controls, GitHub Copilot device-flow auth, and provider usage/quota views.
- **Model comparison** that runs a candidate beside the saved answer and supports restoring the original branch or adopting the candidate.
- **Persisted preferences** for explicit Light/Dark theme, 80–120% text scale, and saved server selection, with validated idle-only server switching and off-thread draft persistence.

**Status:** Desktop plan Phases 00–10 are approved and implemented. Phase 11 (performance and accessibility pass, optional managed local server, Windows packaging, and release qualification) is still pending, so there is no packaged distribution yet; run the server and desktop app from the checkout as shown below. Full task evidence lives in [`docs/desktop/PROGRESS.md`](docs/desktop/PROGRESS.md).

### Run the desktop app locally

Prerequisites: **Bun 1.4+**, **Rust 1.99.1** with Cargo, and Windows (the desktop client is currently Windows-first).

```powershell
bun install
Copy-Item .env.example .env   # set OPENCODE_API_KEY (and optional provider/search settings)
bun run dev:server            # Anvil server on http://127.0.0.1:3001
```

In another terminal:

```powershell
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --server http://127.0.0.1:3001
```

Server precedence for the desktop app is `--server` > `ANVIL_SERVER_URL` > saved preference > `http://127.0.0.1:3001`. The saved preference is managed in the app's Settings dialog and is not overwritten by `--server` or environment overrides.

To explore the UI without a server, use deterministic scenes:

```powershell
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering
cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --list-scenes
```

### Desktop development checks

```powershell
cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace -j 1
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -j 1 -- -D warnings
bun apps/desktop/crates/anvil-client/tests/validate-fixtures.ts
```

Rust desktop/client checks use `-j 1` on Windows to avoid known parallel linker/clippy host limits. The `anvil-client` crate stays Rune-free and testable on its own.

## Core Philosophy

Most open-source chat UIs stop at chat chrome plus naive vector memory. Anvil focuses on the **last 20–30%** that actually determines answer quality:

1. **Intent & Effort Router** — Classifies each query before token #1 (task type, effort tier, tool/search need, ideal answer shape) and adapts to each model's strengths via a `ModelProfile` registry.
2. **4-Layer Personalization Engine** — Explicit core profile, temporal fact graph (handles changing facts over time), relevance-gated episodic recall, and an implicit preference learner with a transparent Memory Inspector.
3. **Grounding & Tool Orchestrator** — Multi-query web search with full-page extraction, contradiction checks, ephemeral code/math verification sandboxes, and MCP tool integration.
4. **Modular Prompt Compiler & Selective Verification** — Surgical per-turn prompt compilation, on-demand domain skills, real-time citation verification, and conditional draft→critique passes for complex queries.
5. **Unified Streaming Protocol & Rendering Pipeline** — Clean typed SSE event contract powering streaming-safe Markdown, verified inline citation pills, collapsible reasoning/tool timelines, and sandboxed interactive artifacts.
6. **Open Eval Harness** — Reproducible pairwise benchmarks comparing `Raw Model` vs. `Anvil + Model` vs. frontier baselines so every architectural change proves its lift.

## Documentation

- [Anvil Desktop demo and guide](docs/desktop/README.md) — desktop workflow, task cards, checks and scene conventions.
- [Desktop progress and evidence](docs/desktop/PROGRESS.md) — task tracker, phase review decisions, test counts, and accepted tradeoffs.
- [Desktop architecture](docs/desktop/ARCHITECTURE.md) and [protocol notes](docs/desktop/PROTOCOL.md) — Rune UI architecture and wire contract.
- [Rune reference](docs/desktop/RUNE_REFERENCE.md) — pinned Rune revision, Windows notes, and tooling flags.
- [Desktop UI spec](docs/desktop/UI_SPEC.md) and [Rune desktop plan](docs/RUNE_DESKTOP_PLAN.md) — design and delivery plan.
- [Technical Architecture Specification](docs/ARCHITECTURE.md) — module boundaries, typed streaming `TurnEvent` protocol, `ModelProfile` calibration, 4-bucket personalization schema, progressive-disclosure skills, citation validation, and Milestone 0–4 plan.
- [Milestone 0 Engineering Lessons](docs/ENGINEERING_LESSONS.md) — verified OpenCode Go wire facts, Bun/TS7/Zod v4 rules, eval benchmark discipline, and empirical `deepseek-v4.1-flash` latency findings for M1–M4.
- [Desktop engineering lessons](docs/desktop/LESSONS.md) — Rune, Windows, layout, and testing pitfalls verified during desktop delivery.

## Self-hosting with Docker Compose

```powershell
cp .env.example .env   # set OPENCODE_API_KEY
docker compose up --build -d
```

Open http://localhost:3001. The stack runs the Anvil server (SQLite in the `anvil-data` volume) plus a private Docker-in-Docker daemon for the code sandbox. The DinD daemon sits on an internal network with no egress; a one-shot `sandbox-image-fetch` step downloads the Python/Node sandbox images over a separate egress network and `sandbox-images` loads them into DinD before the app starts. Every sandbox run uses `--network none`, `--read-only`, `--cap-drop ALL`, a non-root user, and memory/CPU/PID limits. Stop with `docker compose down`.

## Roadmap

- **Milestones 0–4:** Core Answer Engine, streaming web/desktop UI, adaptive routing, full-page research with citations, 4-layer personalization and Memory Inspector, verification sandboxes, and rich artifacts are implemented across the workspace.
- **Anvil Desktop:** Phases 00–10 are approved (foundation through comparison, shortcuts, and preferences); Phase 11 covers performance/accessibility verification, optional managed local server lifecycle, Windows packaging, and release qualification.
- **Post-M4 hardening:** repeatable measurement (`core` suite, `--repeat`, `--aggregate`), requirement-targeted retrieval, harder execution-dependent evals, and provisional draft streaming.

## Development

```powershell
bun install
bun run dev          # server + web with single-key shutdown
bun test --isolate   # all workspace tests (isolated files for the known Pyodide worker host issue)
bun run typecheck    # tsc --noEmit in every package
```

Useful variants:

```powershell
bun run dev:server   # Bun Anvil server only
bun run dev:web      # Vite web client only
bun run build:web    # production web bundle
```

The server stores local data under `.anvil/` (`anvil.db` plus uploads by default). `.env` is loaded from the repository root.

### Evals

```powershell
# Fast iterative loop: 15 core cases, 3 repeats, aggregate mean/min/max.
bun run eval -- --arm anvil-flash --suite core --repeat 3 --label core-check

# Aggregate existing scorecards offline (no model calls).
bun run eval -- --aggregate "evals/runs/run-a.json,evals/runs/run-b.json" --label recheck
```

The full 39-case suite remains the milestone gate (`--suite full`, the default). A single run is noisy: compare means and min–max ranges across at least three repeats, and add harder cases instead of re-reading a favorable run.

### Compose smoke test

```powershell
docker compose up --build -d
bun run smoke:compose
docker compose down
```

`smoke:compose` waits for `/api/health` and the static shell without spending model tokens.
