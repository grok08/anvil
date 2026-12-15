# Anvil Desktop implementation plan

**Proposed · Windows first · 12 phases · 58 tasks**

Build a native Rust desktop client using [Rune and rune-kit](https://github.com/anomalyco/rune) beside the React web client. Keep Anvil’s existing Bun/Hono server as the owner of conversations, providers, tools and memory. This plan describes future work. The feasibility probe ran outside this repository.

**Start with the [handoff guide](desktop/README.md)** for copyable implementation and review prompts. Use the [progress tracker](desktop/PROGRESS.md) for eligibility, status and phase reviews. The first assignment is [00.01 · Pin the Cargo workspace](desktop/phases/00-foundation/01-cargo-workspace.md).

## Roadmap

Each phase link opens its first task. The tracker links every task individually. Each task defines its own reading, allowed files, checks and stopping point.

| Phase | Tasks | Deliverable |
| --- | --- | --- |
| [00 · Windows foundation](desktop/phases/00-foundation/01-cargo-workspace.md) | 00.01–00.04 | Reproducible Windows build, native window, fonts, theme, charts and rendering decision |
| [01 · Protocol and transport](desktop/phases/01-client/01-protocol-core.md) | 01.01–01.06 | Rust types, shared Zod fixtures, SSE framing, HTTP operations and turn controls |
| [02 · Application shell](desktop/phases/02-shell/01-app-runtime.md) | 02.01–02.05 | Background workers, connection recovery, sidebar, model picker and saved timeline |
| [03 · Streaming chat](desktop/phases/03-chat/01-composer.md) | 03.01–03.07 | Drafts, one pacing layer, turn reducer, send, steer, stop, approvals and integration test |
| [04 · Answers and sources](desktop/phases/04-answers/01-markdown.md) | 04.01–04.05 | Streaming Markdown, validated citation links, sources, work timeline and answer actions |
| [05 · History and branching](desktop/phases/05-history/01-dag.md) | 05.01–05.04 | DAG traversal, sibling selection, branching, fork, rename and delete |
| [06 · Projects and memory](desktop/phases/06-memory/01-projects.md) | 06.01–06.05 | Project management, memory modes, inspector, profile, facts, episodes and feedback |
| [07 · Attachments](desktop/phases/07-attachments/01-attachment-transport.md) | 07.01–07.04 | Multipart transfer, native picker, drag and drop, staging, send and reload |
| [08 · Charts and artifacts](desktop/phases/08-artifacts/01-chart-data.md) | 08.01–08.05 | Chart normalization, CSV, native charts, SVG, source export and isolated HTML handoff |
| [09 · MCP and providers](desktop/phases/09-services/01-mcp-status.md) | 09.01–09.04 | MCP status, trust controls, Copilot device flow and OpenCode Go quota |
| [10 · Comparison and preferences](desktop/phases/10-polish/01-comparison.md) | 10.01–10.04 | Model comparison and adoption, shortcuts, appearance and server preferences |
| [11 · Performance and Windows packaging](desktop/phases/11-release/01-performance.md) | 11.01–11.05 | Measured performance, accessibility, managed local server, installer and release checks |

## Decisions and scope

- **After 00**, review the measured build and window, available fonts and math fallback. Decide whether to continue before investing in the second client.
- **After 03**, a prototype must complete a conversation against an isolated Anvil server. An approval can pause the engine, so users need a decision or interruption path in the first usable chat. Steering must preserve the prior reader until the server accepts the replacement.
- **After 04**, evaluate answer quality in the desktop UI. Require a stable streaming transcript, source navigation and documented equation behavior. Continue using web access for features that rely on browser isolation.
- **After 10**, assess feature gaps and daily use before the packaging milestone. Phase 11 includes an explicit standalone Windows deliverable. Distribution outside the local test environment is a separate decision.

## Reference map

| When implementing | Read |
| --- | --- |
| Workspace, ownership and worker interfaces | [Desktop architecture](desktop/ARCHITECTURE.md) and [repository architecture](ARCHITECTURE.md) |
| Cargo, Rune APIs, examples and headless tooling | [Pinned Rune reference](desktop/RUNE_REFERENCE.md) |
| Requests, wire types, steering and scheduler | [Protocol](desktop/PROTOCOL.md) and [engineering lessons](ENGINEERING_LESSONS.md) |
| Components, styling, interaction and fallback behavior | [UI specification](desktop/UI_SPEC.md) |
| Prototype evidence, known issues and retest conditions | [Desktop lessons](desktop/LESSONS.md) |

## What changed from the original outline

Spike 0 becomes phase 00. The thin chat MVP is divided across 01–04, with project editing in 06. Signature features span 04–09. Settings and polish span 09–10. Standalone lifecycle and packaging move into 11. The desktop talks only to the current HTTP and SSE endpoints for all planned phases. Keep `apps/web`, `apps/server`, `packages/*` and root Bun scripts unchanged.

## Deferred extensions

Cross-client live broadcast, a new isolated artifact preview endpoint, embedded browser engines, remote server authentication, native window materials, a root desktop convenience script and macOS or Linux packaging remain separate proposals. Sharing server data already allows snapshot refresh. A turn started in the browser does not automatically stream into the desktop client.
