# Anvil

**Anvil** is an open-source, model-agnostic **Answer Engine**—the complete system around any LLM that turns raw tokens (even from fast/open models) into grounded, verified, deeply personalized, ChatGPT-class answers.

## Core Philosophy

Most open-source chat UIs stop at chat chrome plus naive vector memory. Anvil focuses on the **last 20–30%** that actually determines answer quality:

1. **Intent & Effort Router** — Classifies each query before token #1 (task type, effort tier, tool/search need, ideal answer shape) and adapts to each model's strengths via a `ModelProfile` registry.
2. **4-Layer Personalization Engine** — Explicit core profile, temporal fact graph (handles changing facts over time), relevance-gated episodic recall, and an implicit preference learner with a transparent Memory Inspector.
3. **Grounding & Tool Orchestrator** — Multi-query web search with full-page extraction, contradiction checks, ephemeral code/math verification sandboxes, and MCP tool integration.
4. **Modular Prompt Compiler & Selective Verification** — Surgical per-turn prompt compilation, on-demand domain skills, real-time citation verification, and conditional draft→critique passes for complex queries.
5. **Unified Streaming Protocol & Rendering Pipeline** — Clean typed SSE event contract powering streaming-safe Markdown, verified inline citation pills, collapsible reasoning/tool timelines, and sandboxed interactive artifacts.
6. **Open Eval Harness** — Reproducible pairwise benchmarks comparing `Raw Model` vs. `Anvil + Model` vs. frontier baselines so every architectural change proves its lift.

## Documentation

- [Technical Architecture Specification](docs/ARCHITECTURE.md) — module boundaries, typed streaming `TurnEvent` protocol, `ModelProfile` calibration, 4-bucket personalization schema, progressive-disclosure skills, citation validation, and Milestone 0–4 plan.
- [Milestone 0 Engineering Lessons](docs/ENGINEERING_LESSONS.md) — verified OpenCode Go wire facts, Bun/TS7/Zod v4 rules, eval benchmark discipline, and empirical `deepseek-v4.1-flash` latency findings for M1–M4.

## Self-hosting with Docker Compose

```powershell
cp .env.example .env   # set OPENCODE_API_KEY
docker compose up --build -d
```

Open http://localhost:3001. The stack runs the Anvil server (SQLite in the `anvil-data` volume) plus a private Docker-in-Docker daemon for the code sandbox. The DinD daemon sits on an internal network with no egress; a one-shot `sandbox-image-fetch` step downloads the Python/Node sandbox images over a separate egress network and `sandbox-images` loads them into DinD before the app starts. Every sandbox run uses `--network none`, `--read-only`, `--cap-drop ALL`, a non-root user, and memory/CPU/PID limits. Stop with `docker compose down`.

## Roadmap

- **Milestone 0:** Eval harness & baseline benchmark (raw fast model vs. ChatGPT)
- **Milestone 1:** Core Answer Engine, model-agnostic gateway, modular prompt compiler, and streaming UI
- **Milestone 2:** Adaptive router, full-page web research, and verified inline citations
- **Milestone 3:** 4-layer personalization engine + Memory Inspector UI
- **Milestone 4:** Selective verification loop, sandboxed execution, and rich artifacts
- **Post-M4 hardening:** repeatable measurement (`core` suite, `--repeat`, `--aggregate`), requirement-targeted retrieval, harder execution-dependent evals, and provisional draft streaming

## Development

```powershell
bun install
bun run dev          # server + web with single-key shutdown
bun test             # all workspace tests
bun run typecheck    # tsc --noEmit in every package
```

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
