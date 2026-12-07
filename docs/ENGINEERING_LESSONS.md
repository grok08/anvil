# Anvil engineering lessons

This document records technical pitfalls, wire-protocol facts, and benchmark lessons verified across Milestones 0, 1, 2, and 3. Read it before building Milestone 4 so you do not repeat the same mistakes.

## Model gateway and OpenCode Go wire facts

### Wrap `fetch` to enforce `User-Agent` on Vercel AI SDK calls

Passing `headers: { "User-Agent": "anvil/0.1.0" }` to `createOpenAICompatible` from `@ai-sdk/openai-compatible` is not enough. The Vercel AI SDK overwrites `User-Agent` with its own string (`ai/7.0.184 ai-sdk-provider-utils/5.0.85 bun/1.4.2`) before the request leaves the process.

We caught this by sending real requests to an ephemeral `Bun.serve` test server in `packages/models/test/models.test.ts`. Any provider adapter in `packages/models` must wrap its `fetch` function with `createHeaderEnforcingFetch` from `packages/models/src/providers/fetch-headers.ts` so `User-Agent: anvil/0.1.0` and `x-opencode-session` reach the wire intact.

### Preserve `fetch.preconnect` under Bun types

Bun types `typeof globalThis.fetch` with a required `preconnect` property. A plain `(input, init) => Promise<Response>` wrapper fails `tsc --noEmit` when passed to `@ai-sdk/openai-compatible`. Attach `globalThis.fetch.preconnect.bind(globalThis.fetch)` with `Object.assign`, as done in `packages/models/src/providers/fetch-headers.ts`.

### Use `/systemone/v1/systemone` for Jev decision calls

Live calls against OpenCode Go proved that `jev-1.14` with `{ model, state, questions }` runs on `POST https://opencode.ai/inference/go/systemone/v1/systemone`. The `/openai/v1/decisions` route rejects `state` and `noul` questions with HTTP 400.

Live responses for `noul` questions return a continuous probability in `{ type: "noul", noul: 0.78 }`, not a boolean `value` field. `packages/models/src/providers/opencode-go.ts` normalizes `noul >= 0.5` to `value: boolean` while keeping the raw probability in `score` and `confidence`.

Always omit `x-opencode-session` on decision, embedding, and `/v1/usage` calls. Always require a non-empty `sessionId` on chat calls.

### Use AI SDK v7 top-level `reasoning` and `.text` stream deltas

In `ai@^7.0.184`, `streamText(...).fullStream` emits `{ type: "reasoning-delta", text }` and `{ type: "text-delta", text }` (the field is `text`, not `delta`). Passing top-level `reasoning` (`"low"`, `"medium"`, `"provider-default"`) maps through `@ai-sdk/openai-compatible` to `reasoning_effort`. Mapping `RouteDecision.effort` to `reasoning` in `packages/engine/src/turn-engine.ts` cut `deepseek-v4.1-flash` reasoning tokens by 56.0% (61,287 to 26,970) across the 15 M1 eval cases.

### Budget `maxOutputTokens >= 1024` on JSON helpers calling native-reasoning models

On `deepseek-v4.1-flash`, hidden reasoning tokens count toward `maxOutputTokens`. Setting `maxOutputTokens: 220` in `packages/engine/src/router.ts` (`decomposeQueriesViaChatModel`) clipped JSON mid-object on 4 of 5 live search prompts, silently falling back to an 8-word heuristic that dropped key terms (`TypeScript`, `AI SDK v7`). For any structured JSON `generateText` helper in M3 (`MemoryCurator` / preference extraction) or M4 (`Verifier` critic pass), use `jev-1.14` when classification suffices or set `maxOutputTokens >= 1024` with `reasoning: "low"`.

## Search, extraction, and citation streaming

### Bound concurrency and retry HTTP 429 on zero-config Exa MCP

Live probes showed DuckDuckGo HTML returns HTTP 202 bot challenges after ~3 rapid queries, while Exa's public MCP endpoint (`https://mcp.exa.ai/mcp`) rate-limits at >2–3 simultaneous requests with HTTP 429 (which caused `ce-ecmascript-2026-features` to drop to 0 sources under `--concurrency 2`). `packages/tools/src/search/exa.ts` enforces a `ConcurrencyGate(maxConcurrent = 2)` plus HTTP 429 retry-with-backoff, locked with a real-HTTP test in `packages/tools/test/tools.test.ts`. Keep `maxPerDomain >= 2`, a query-relevance multiplier, and round-robin top-1 selection across query batches in `packages/tools/src/research/ranker.ts` so unrelated recent high-authority pages cannot crowd out relevant sub-queries.

### Strip Markdown reference-link footers and excerpt by query relevance

Head-only truncation (`slice(0, 4500)`) dropped the 2026 rows of TC39's 137 KB `finished-proposals.md` (which puts 2027 rows first) and missed mid-page sections of Vercel's AI SDK 7 migration guide. Once excerpting was added, `[ref-id]: https://...` footer lines containing `"2026"` outscored actual table rows. `packages/tools/src/extract/page-extractor.ts` now strips `^[id]: https://...` reference-link footers and noisy `<sub>...</sub>` HTML inside `cleanMarkdown`, reads up to 80,000 raw chars, and applies `selectRelevantExcerpt` (verified by unit test in `packages/tools/test/tools.test.ts` and lifting `current_events` from 66.7% to 100.0%).

### Keep `[n]` citation filtering and eval scanning code-context-aware

Stripping `[n]` blindly on ungrounded turns (`maxSourceId = 0`) corrupts array indexing (`arr[0]`, `items[1]`) inside coding responses, and naive regex scanning in `packages/evals/src/citations.ts` miscounted `[1]` inside code blocks as 0% citation accuracy on `cd-streaming-citation-chunk-boundary`. Both `CitationStreamFilter` (`packages/engine/src/citation-validator.ts`) and `analyzeCitations` (`packages/evals/src/citations.ts`) skip fenced code blocks, inline backticks, and identifier-attached brackets.

### Gate IPv6 SSRF checks on `:` and re-validate every redirect hop

Checking `lower.startsWith("fc") || lower.startsWith("fd")` without `lower.includes(":")` in `packages/tools/src/url.ts` falsely blocked public domains such as `fdic.gov` and `fc2.com`, while `fetch(..., { redirect: "follow" })` bypassed host checks on 302 redirects to `127.0.0.1`. `isPrivateOrLoopbackHost` now gates IPv6 ULA/link-local/IPv4-mapped checks on `lower.includes(":")` and `createReadabilityPageExtractor` follows up to 5 redirects manually, re-validating every `Location` target (covered by regression tests in `packages/tools/test/tools.test.ts`).

### Decompose explicit requirement lists before retrieval, drafting, and verification

All three M4 `deep_research` misses skipped one explicitly enumerated dimension: `dr-sqlite-vs-postgres-local-ai` omitted float16/int8/halfvec reductions, `dr-bun-sqlite-vs-libsql-vs-pglite-2026` never established libSQL/bun:sqlite vector support, and `dr-ai-sdk-v6-v7-streaming-migration` omitted v7 usage fields and extraction primitives. The old planner treated one imperative sentence as one checklist item, so a comma list counted as "covered" when only one part appeared, and the router's 0–3 broad queries never targeted the missing dimension.

`deriveAtomicRequirements` (`packages/engine/src/planner.ts`) now splits top-level commas/`and`/`or` after list markers (`including`, `include`, `comparing`, `compared`, `compare`, `covering`, `cover`, `addressing`, `address`, `across`, `:`) while respecting backticks and parentheses; `buildRequirementSearchQueries` keeps one broad query and spends the remaining slots on requirement atoms prefixed with a subject hint; `evaluateRequirementCoverage` records `search:requirement_coverage:*` attempts for atoms no retrieved page appears to cover. Keep `with` out of the list markers: it usually introduces context, and splitting on it turns ordinary coding prompts into fragmented checklist noise. The critic already failed missing checklist items, but only at sentence granularity; atomic items make that rule effective.

Two follow-ons were required in practice. First, the adaptive router can label a multi-part research question `grounded` rather than `deep`; gate verification, the checklist, and follow-up retrieval on `route.effort === "deep" || queryRequirements.length >= 3`, or none of them run. Second, one retrieval round still misses facts a broad query never surfaces: after coverage scoring, run at most one follow-up round of ≤3 queries built from the uncovered atoms prefixed with proper nouns from the question (`properNounHint`). Treat digit-bearing tokens (`v7`, `ProviderV4`, `float16`, `1536-dim`) as mandatory coverage terms, match them on whole-token boundaries (`v4` must not match `ipv4`; `int8` must not match `point8`), and require 75% of an atom's terms. A 50% substring check marked `provider/model spec versions` covered by any page mentioning "provider" and "spec", so the follow-up never fired.

With explicit case prompts, a pre-audit 2-repeat × 3-case run moved from 45.6% to **66.7% rubric mean (55.6–77.8)** and from 1/15 to 2/6 case passes. **Audit correction:** that run's AI SDK prompt named `LanguageModelV4`, `ProviderV4`, and the token-detail fields, so the planner's proper-noun hint and coverage scorer were handed the answers. After removing those symbols (the prompt now says only "provider/model spec versions", "v7 token-usage changes", and "decision/extraction primitives"), two repeats scored **0/2 at 50% rubric**. Retrieval did surface the provider CHANGELOG and the `ai-sdk-core/decisions` / `extractions` docs through the coverage follow-up, but the model did not reliably extract the exact spec/token names. Rubrics may quote the field names; prompts must not. The un-leaked gap is the next quality target.

### Do not head-truncate an already-excerpted follow-up source

The `@anvil/tools` research pipeline already runs query-aware `selectRelevantExcerpt` over each fetched page using the follow-up queries' focus terms. `turn-engine.ts` must not then `markdown.slice(0, 6_000)` each follow-up source: relevant text can sit at the tail, and the old cut silently dropped it. Keep each pipeline excerpt intact and budget across sources (`FOLLOW_UP_EVIDENCE_BUDGET = 24_000`). A regression test places a marker at char 6,100 of a follow-up source and asserts it reaches the draft prompt.

## Frontend streaming and UI rules

### Declare Tailwind v4 `@source` and shadcn design tokens for Streamdown v2

Tailwind v4 skips `node_modules` by default. Without explicit `@source "../../node_modules/streamdown/dist/*.js"` (and matching `@source` lines for `@streamdown/code` and `@streamdown/math`) plus `@theme inline` shadcn CSS variables (`--background`, `--card`, `--muted`, `--border`, etc.) in `apps/web/src/styles/index.css`, Streamdown renders unstyled (our built CSS was 20.00 kB without them vs. 76.05 kB with them). Keep `animated={false}` on `<Streamdown />` so `apps/web/src/stream/scheduler.ts` remains the single pacing queue.

### Do not abort the active SSE `fetch` before posting `/steer`

In `apps/server/src/app.ts`, `stream.onAbort` interrupts the active turn on client disconnect. If `apps/web` aborts the active SSE request before calling `POST /api/threads/:id/steer`, the server can clear the active turn before `/steer` checks `expectedTurnId`, returning HTTP 409 `SteerConflictError`. Post `/steer` directly, let `TurnEngine.steerTurn` abort the prior turn cleanly on the server, and discard late events from superseded streams using a monotonic sequence counter. Render a dedicated steer form while streaming because `@assistant-ui/react`'s `ComposerPrimitive.Send` locks when `isRunning` is true.

### Calibrate domain-agnostic `jev-1.14` relevance gating and `qwen3-embedding-8b` timeouts

Live M3 calibration against 16+ noisy distractors per case and unseen out-of-domain queries (Python/`uv`, peanut allergies, Berlin) established three durable rules in `packages/memory/src/relevance.ts`, `packages/memory/src/curator.ts`, and `packages/engine/src/memory-bridge.ts`:

1. **`pinned: true` must only break ties among passing candidates, never bypass the relevance gate.** Restraint evals seed pinned personal facts (`current_project: Anvil`, `company: Austin fintech`) on unrelated geography and math queries; letting `pinned` bypass gating causes immediate creepy leaks.
2. **Use a clean domain-agnostic `jev-1.14` prompt with bucket-specific thresholds (`SAVED_MEMORY >= 0.60`, `GENERAL_MEMORY >= 0.75`, top-4 cap with relative cliff pruning) and `memoryDepth` scoping — never hardcoded keyword clusters.** With a single general question ("Would knowing this stored fact meaningfully change or personalize the best answer..."), `jev-1.14` scored relevant facts at `0.76–0.96` and distractors at `0.02–0.38` on both golden and unseen domains. Skipping fact gating on pure fast-path turns (`isFastPathRoute(route) && route.memoryDepth === "none"`), scoping non-`full_curated` turns to `SAVED_MEMORY` only, and gating `PAST_CONVERSATION` episodes strictly on `full_curated` + cosine `>= 0.78` achieved **100% precision and 100% recall (9/9 passed, 0 distractor leaks across all 144 distractors)** while cutting M3 eval cost by 47% (`$0.00831` → `$0.00443`) and keeping instant math/geography TTFT under `1.9 s`.
3. **Budget >= 25 s timeout for cold `qwen3-embedding-8b` calls.** Live OpenCode Go probes showed `qwen3-embedding-8b` returns 4096-dim vectors with clean episodic separation (`0.80–0.87` matching vs. `0.25–0.30` unrelated), but cold-start requests can take ~21 s; an 8 s timeout silently drops episodic retrieval and writes empty vectors.

### Pass existing active entity keys into `extractFromTurn` for deterministic supersession

When extracting mid-thread updates (such as `"Quick update: I relocated from Chicago to Denver last week"`), supplying the compact list of existing active entity keys (`home_city`, `primary_editor`, `ts_tooling`) to `packages/memory/src/extractor.ts` ensures the extractor reuses the exact normalized entity key so `upsertFactWithSupersession` atomically closes the prior fact (`validTo = now`, `supersededById = newId`) instead of creating a duplicate sibling entity (`location` alongside `home_city`).

## Bun workspaces, TypeScript 7, and Zod v4 rules

### Never import transitive packages across Bun isolated `node_modules`

Bun 1.4 uses isolated `node_modules` per workspace package. Importing `LanguageModelV4` directly from `@ai-sdk/provider` failed `tsc --noEmit` inside `packages/models` because `@ai-sdk/provider` is only a transitive dependency of `ai`. Import `type { LanguageModel } from "ai"` instead.

### Use Zod v4 record APIs

Zod v4 requires two arguments for `z.record(keySchema, valueSchema)`. Calling `.partial()` on a `ZodRecord` throws a runtime `TypeError`. Use `z.partialRecord(enumSchema, valueSchema)` for partial enum-keyed maps, as in `packages/evals/src/types.ts`.

### Verify workspace packages with Bun filters on Windows PowerShell

Run `bun test` at the repository root to execute every workspace test file. Run `bun run typecheck` (which calls `bun run --filter '*' typecheck`) to run `tsc --noEmit` in every package. Use `;` instead of `&&` when separating commands in Windows PowerShell 5.1.

For local dev, run `bun run dev` (`scripts/dev.ts`) rather than `bun run --parallel` with `--filter @anvil/server dev`: running `bun --watch apps/server/src/index.ts` from the repo root avoids 35 out-of-project watch warnings on `packages/*`, and `scripts/dev.ts` binds single-key `q` (plus `Ctrl+C`) to `taskkill /PID <pid> /T /F` on Windows so nested Vite `node` processes never stay orphaned under ConPTY.

## Code sandbox, verifier, and self-hosting (Milestone 4)

### Send SSE heartbeats; Bun closes silent sockets and that interrupts the turn

`Bun.serve` closes sockets idle past `idleTimeout` (default 10 s). In `apps/server/src/app.ts` the SSE `stream.onAbort` then calls `engine.interruptTurn`, so the first compose smoke turn died with `ECONNRESET` during the silent sandbox-codegen phase. `streamTurnEvents` now writes a `: keep-alive` SSE comment every 5 s (clients ignore lines without `data:`), and `apps/server/src/index.ts` sets `idleTimeout: 120`. Any future silent phase (MCP tools, long critics) is covered by the heartbeat, not by raising the timeout.

### Kill the container, not just the `docker` CLI

Killing the local `docker run` process leaves the container running inside the daemon. `DockerCodeSandbox` names every container and runs `docker rm --force <name>` on timeout, abort, output-cap breach, and `onTurnEnded` (retrying once on "no such container" while the create races). A missing `docker` binary surfaces as `SandboxUnavailableError` and cleanup failures never mask the original spawn error. A bun stub CLI (`packages/tools/test/fixtures/docker-stub.ts`) tests this lifecycle deterministically; a real-Docker smoke test runs when a daemon is available.

### An internal DinD network cannot pull images; fetch on egress and run with `--pull never`

`docker:27-dind` on an `internal: true` network can never pull `python:3.13-alpine` / `node:22-alpine`. `compose.yaml` fetches image tarballs with `crane` on a separate egress network, then `docker load`s and retags them into DinD before `app` starts, keeping the daemon egress-free. Runs use `--pull never` so a missing image fails fast instead of hanging; `prepare()` pre-pulls on host Docker for local dev and evals. DinD's generated TLS cert SANs include the service hostname, so the service must be named and hostnamed `docker` and clients use `DOCKER_HOST=tcp://docker:2376` with `DOCKER_TLS_VERIFY=1`.

### Budget helper calls for hidden reasoning, and retry empty or unparseable output once

With a 4,096-token cap, `deepseek-v4.1-flash` returned empty or truncated sandbox scripts (one retry began with a literal unclosed `` ```python `` line) because 4–9k hidden reasoning tokens count against `maxOutputTokens`. `ModelCalibration.helperMaxOutputTokens` (16,384 for deepseek; defaults to 16,384 for native-reasoning profiles and 4,096 otherwise) now sizes critic and codegen calls. Both retry once (the critic with a strict "JSON only" follow-up), and `extractCodeFromModelOutput` strips unclosed fences.

### AI SDK `fullStream` error parts are not always fatal

`streamText().fullStream` emits `{ type: "error" }` parts and keeps streaming. Some are recoverable: a provider chunk with a LaTeX `\(` produced `JSON Parse error: Invalid escape character (` mid-answer. Throwing on every error part failed an otherwise-correct `math_data` turn, while ignoring them all let a dead provider masquerade as an empty answer. `createAiSdkStreamExecutor` throws the error only when the call produced no text.

### Keep the critic from buying hedges

Without an explicit rule, the critic failed a correct `deep_research` draft for "sources are undated; add a caveat", and the repaired answer lost a rubric item to the judge. The critic prompt in `packages/engine/src/verifier.ts` now forbids failing a draft to request hedging, freshness disclaimers, or length; issues must make the answer more correct or complete. Off-deep code turns only pay for the critic when sandbox tests of the draft fail.

### Stream verified drafts provisionally and replace them atomically

Buffering every deep draft until the critic finished caused 70–280 s TTFT. `bufferDraft` is now true only for artifacts. A non-artifact draft streams live; if the critic or draft-code test fails, the repair is buffered and published as `item/agentMessage/replace` (new protocol event), overwriting the previous text instead of appending a correction. The repair pass suppresses reasoning (`emitReasoning = false`) so the provisional agent item stays open and replaceable; otherwise `emitReasoningText` closes it and the repair becomes a second answer. `apps/server/src/app.ts` replaces the persisted item text, and `apps/web` calls `StreamScheduler.discardProse(itemId)` before applying the replacement so paced draft characters cannot land after the swap. `assistantText` always holds only the final text, which is what evals and memory extraction consume. The 2×3 deep repeat recorded a 29.2 s median TTFT (range 23.1–35.3 s) versus 78.5 s in the buffered M4-after runs, though the case prompts also changed. Track the provisional item id (`liveDraftItemId`): interleaved reasoning used to close the open agent item, the next text chunk opened a second bubble, and replacement targeted only the second one, leaving a duplicate. Keep the live draft item open while provisional streaming, target it by id on replacement, and clear any later item if one exists.

### Inject the artifact CSP into the existing `<head>`

Wrapping a full `<!doctype html><html>` artifact inside another document's `<body>` produces nested documents whose own `<head>` escapes the CSP. `apps/web/src/components/artifact-document.ts` inserts the CSP `<meta>` as the first child of the artifact's existing `<head>` (creating one when missing) and wraps only fragments and bare SVG. `navigate-to` was dropped from the spec and browsers warn on it.

### Do not author JS template literals inside PowerShell here-strings

PowerShell treats `` ` `` as its escape character in double-quoted strings and here-strings, which mangles `${...}` template literals in TypeScript written through the shell. Use the edit tool, or a single-quoted `@'...'@` here-string piped to a file, and preserve the repository's CRLF line endings when splicing.

## Eval and benchmark discipline

### Never let a model grade its own baseline

In our first Milestone 0 run, `opencode-go/deepseek-v4.1-flash` graded its own responses and scored 78.8% (26 of 33 passed), with 7 of 11 categories stuck at 100%. That created a ceiling effect that would hide Milestone 1 through Milestone 4 gains.

Switch to an independent cross-family judge (`opencode-go/gpt-6-luna`, at $0.10 per 1M input tokens and $0.50 per 1M output tokens) and pair rubric scores with blind A/B pairwise comparison using randomized slot order. That dropped the honest raw `deepseek-v4.1-flash` baseline to 48.5% (16 of 33 passed, 65.1% rubric, 17.4% forbidden violations).

### Remove cutoff escape hatches from grounding rubrics

Early `current_events` rubrics allowed a pass if the model said it could not verify live releases. Raw `deepseek-v4.1-flash` replied that November 2026 was in the future relative to May 2026 and passed 2 of 3 cases without answering.

Grounding rubrics must require current, cited answers so ungrounded models score 0% and Milestone 2 web search proves real lift. Keep hallucination penalties in `forbiddenBehaviors` so honest hedging still separates cleanly from fabricated claims.

### Test memory layers against a noisy dump, not a vacuous zero-memory run

`baseline-raw` passes `personalization_restraint` vacuously because it never receives `seedProfile` or `seedFacts`. Use `baseline-naive-memory` to establish a real memory baseline.

During Milestone 0, `baseline-naive-memory` passed 9 of 9 personalization cases because the contradiction seed facts contained prose hints such as "Switched primary code editor from VS Code to Zed" and only 2 to 3 facts per case. Before locking Milestone 3, expand `baseline-naive-memory` cases to include 15 to 20 distractor memories and flat timestamp-only contradictions without transition wording.

### Separate reasoning tokens from visible text tokens

AI SDK v7 reports `usage.outputTokenDetails.reasoningTokens` and `usage.outputTokenDetails.textTokens`. Grouping them into one `outputTokens` count hid why `deepseek-v4.1-flash` had a 42.5 second time to first token on a 150-word `quick_fact` prompt.

Track `reasoningTokens`, `textTokens`, `ttftMs` (time to first visible text chunk in `streamText`), `citationAccuracy`, and `costUsd` on every turn.

### Reuse saved reference runs to save quota

Running `reference-frontier` (`opencode-go/qwen4-max`) across 33 cases cost $0.44672, whereas `baseline-raw` (`opencode-go/deepseek-v4.1-flash`) cost $0.08396. Save the reference JSON scorecard once under `evals/runs/` and score future Milestone 1 through Milestone 4 runs against it using `bun run eval -- --compare-candidate <new.json> --compare-reference <saved-ref.json>` with `opencode-go/gpt-6-luna`.

### Aggregate repeats; one favorable run is not a lift

The M4 decision log initially cited a single `m4-after` run at 55.6% `deep_research` rubric. Aggregating every checked-in M4 run (5 after / 2 before, 9-case core) gives **45.6% after vs 44.5% before**, case pass **1/15 vs 1/6**, and overall rubric **78.9% vs 79.6%** — noise or a slight regression, with roughly 2x latency and cost. The `55.6%` was one favorable run; `m4-after` runs ranged 22.2%–61.1% on that category.

Use `--repeat <n>` plus `--aggregate` (`packages/evals/src/aggregate.ts`) to report mean/min/max per group, category, and case. Groups key on arm + model + disabled flags, so before/after ablations never mix. Treat any delta inside the min–max range as noise, keep the `core` case set stable, and never update an ADR from one run. After P1, a 2-repeat deep-research run produced 33.3% case pass in both runs but rubric 55.6% and 77.8% (66.7% mean); the case-stability table showed each case passing 0–1 of 2. That table is how you separate a systemic fix from judge/model variance. (That run predates the audit that removed answer symbols from the AI SDK prompt; the un-leaked AI SDK case is 0/2 at 50% rubric.)

### Make execution necessary before claiming sandbox lift

The original `math_data` (100%) and `coding_debug` (88.9%–100%) cases were at ceiling without the sandbox, so M4's sandbox could not show lift. New cases add a 28-row warehouse ledger, a 12-line multi-currency invoice with per-line discount/tax rounding, a quoted-CSV field parser with six exact examples, and largest-remainder cent splitting with seven exact examples. `math_data` answers are exact to cents; coding prompts include input/output examples so `runDraftCodeCheck` tests real behavior rather than only compilation. If the raw arm still passes, raise data volume or add cases whose answer can only be obtained by executing code — do not tighten the rubric to manufacture a gap.

Volume alone was not enough: the raw arm passed a 321-row ledger tally at 100% rubric and a 30-example `normalizeSku` implementation at 100%. It failed only when the answer required a **non-inferable** computation: the FNV-1a 32-bit fingerprint of every purchase row over the CSV (75% rubric; the model supplied code but explicitly refused to invent the hash). Python independently confirmed the expected `1181440223`. Prefer checksums/rolling hashes or computations whose result cannot be inferred from the prompt; record a Docker-enabled anvil run of `md-large-ledger-scan` before claiming sandbox lift.

## Empirical findings that shape Milestone 3 and Milestone 4

The Milestone 0 baseline (`2026-11-28_18-05-41-735_baseline-raw.json` vs. `2026-11-28_18-11-06-958_reference-frontier.json`), Milestone 1 verification (`2026-11-29_08-14-35-329_anvil-flash.json`), Milestone 2 verification (`2026-11-29_09-17-13-019_anvil-flash.json` + `2026-11-29_09-22-19-555_pairwise.json`), and Milestone 3 verification (`2026-11-29_10-57-51-744_anvil-flash.json` vs. `2026-11-29_10-29-08-065_baseline-naive-memory.json` + `2026-11-29_10-59-12-339_pairwise.json` / `2026-11-29_10-59-23-309_pairwise.json`) established six concrete constraints:

1. **Hidden reasoning latency is controllable via effort routing and live streaming.** In M0, `deepseek-v4.1-flash` burned 86.8% of its output tokens in hidden reasoning (120,880 reasoning vs. 18,308 visible text across 33 cases). Streaming `reasoning-delta` immediately into `item/reasoningSummary/delta` and lowering `reasoning` on `instant`/`grounded` turns cut reasoning tokens by 56.0% (61,287 to 26,970) and total cost by 48.5% ($0.04143 to $0.02134) across the 15 M1 cases.
2. **M2 closed the live-grounding gap and held M1 quality.** Across all 21 M1+M2 cases judged by `opencode-go/gpt-6-luna`, `anvil-flash` reached **18/21 (85.7% case pass, 91.3% rubric pass, 0.0% forbidden violations, 100.0% valid citations)** and won **16W / 5L / 0T (76.2%)** in blind pairwise judging vs. `opencode-go/qwen4-max` at `$0.04170` total (`$0.00199/turn`). On `current_events`, `anvil-flash` jumped from 0/3 (0%, 100% forbidden) in M0 to **3/3 (100%, 3W/0L vs. `qwen4-max`)**. On `deep_research`, it moved from 0/3 to **1/3 strict rubric / 55.6% mean rubric** while winning **2W/1L (66.7%)** pairwise vs. `qwen4-max`.
3. **Calibrate `jev-1.14` `noul` thresholds to avoid false-positive web searches.** Requiring `score >= 0.65` for `needs_web_search` on non-`current_events` queries in `packages/engine/src/router.ts` prevented unnecessary searches on timeless `comparison_decision` prompts while preserving 100% search recall on `current_events` and citation-requiring `deep_research` prompts. Pass registered `SourceRecord`s into `packages/evals/src/judge.ts` and `pairwise.ts` so cross-family judges can audit `[n]` citations against retrieved URLs.
4. **M3 closed personalization recall, restraint, and temporal contradiction against noisy memory dumps without domain hardcoding.** After expanding the 9 personalization cases with 16 noisy distractors and true flat timestamp-only contradictions (`validTo: null`, `supersededById: null`, no transition prose), `baseline-naive-memory` dropped to **7/9 (77.8% case pass, 88.9% rubric; 1/3 = 33.3% on `memory_contradiction`)**. `anvil-flash` with `@anvil/memory` + domain-agnostic `jev-1.14` gating + `memoryDepth` scoping + temporal supersession reached **9/9 (100.0% case pass, 100.0% rubric pass, 0.0% forbidden violations, 0 distractor leaks across all 144 distractors)** at `$0.00443` total (`$0.00044/turn`), winning **6W / 3L / 0T (66.7%)** blindly vs. `baseline-naive-memory` and **8W / 1L / 0T (88.9%)** vs. `reference-frontier` (`qwen4-max`), alongside live `qwen3-embedding-8b` episodic recall verification (`0.80` cosine on matching past thread vs. `0.25–0.30` unrelated).
5. **Remaining gaps map cleanly to M4 (sandbox + selective verifier + artifacts).** The two remaining `deep_research` strict-rubric misses (`dr-sqlite-vs-postgres-local-ai` omitting float16/int8/halfvec reductions, and `dr-ai-sdk-v6-v7-streaming-migration` misstating `LanguageModelV3` instead of `LanguageModelV4` despite citing v7 docs) and `math_data` precision directly motivate M4's code sandbox and draft -> critic selective verifier.
6. **Live tests beat mocked HTTP tests.** Testing against real `Bun.serve` endpoints and live OpenCode Go / Exa MCP routes caught real bugs (`User-Agent` overwrite, `/systemone/v1/systemone` wire shape, Exa MCP 429 rate limits, TC39 Markdown reference-link footers, and `jev-1.14` `GENERAL_MEMORY` vs. `SAVED_MEMORY` relevance calibration) before downstream milestones depended on them.
7. **M4's lift is unproven; the first claim came from one favorable run.** The initial ablation (`--label m4-before --disable-flags codeSandbox,selectiveVerify` vs. `--label m4-after`, 2 runs each, `gpt-6-luna` judge, `evals/runs/2026-12-05_*`) reported `deep_research` mean rubric **44.4% → 55.6%** (1/6 → 2/6). Aggregating every checked-in M4 run instead (5 `m4-after`, 2 `m4-before`, 9-case core; `evals/runs/aggregate_*_m4-recheck.md`) gives `deep_research` **45.6% after vs 44.5% before** (case pass **1/15 vs 1/6**) and overall rubric **78.9% vs 79.6%**, with roughly 2x latency and cost. `m4-after` deep-research rubric swung 22.2%–61.1% across identical configs. `math_data` and `coding_debug` were at ceiling without the sandbox, so they could not show lift. The post-M4 work therefore adds repeatable aggregation, requirement-targeted retrieval, and harder execution-dependent cases; until those are re-run at ≥3 repeats per arm, M4's exit gate is not met. **Post-M4 results (2026-12-05, pre-audit):** deep research over 2 repeats reached **66.7% rubric mean** (33.3% case pass, up from 45.6%/1-of-15), and the FNV-bound `md-large-ledger-scan` fails the raw arm at 75% while a Python reference confirms the expected hash. That deep-research run used an AI SDK prompt that leaked the answer symbols; after removing the leak, the AI SDK case is **0/2 at 50% rubric**, so the honest un-leaked deep-research quality is lower and remains a known gap. A Docker-enabled anvil run of the ledger case and 3 repeats per arm are still needed before claiming sandbox lift.
8. **A critic that rewards hedging is worse than no critic.** With "unsupported by evidence" as a failure reason, the critic made repairs retract correct claims the retrieved pages happened not to mention, which dropped `dr-bun-sqlite-vs-libsql-vs-pglite-2026` from 83.3% to 50.0%. Restricting failures to contradictions and mis-cited `[n]` restored it to 100.0% in both reruns.
