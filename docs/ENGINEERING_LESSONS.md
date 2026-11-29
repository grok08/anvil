# Anvil engineering lessons

This document records technical pitfalls, wire-protocol facts, and benchmark lessons verified across Milestones 0 and 1. Read it before building Milestone 2 through Milestone 4 so you do not repeat the same mistakes.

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

## Frontend streaming and UI rules

### Declare Tailwind v4 `@source` and shadcn design tokens for Streamdown v2

Tailwind v4 skips `node_modules` by default. Without explicit `@source "../../node_modules/streamdown/dist/*.js"` (and matching `@source` lines for `@streamdown/code` and `@streamdown/math`) plus `@theme inline` shadcn CSS variables (`--background`, `--card`, `--muted`, `--border`, etc.) in `apps/web/src/styles/index.css`, Streamdown renders unstyled (our built CSS was 20.00 kB without them vs. 76.05 kB with them). Keep `animated={false}` on `<Streamdown />` so `apps/web/src/stream/scheduler.ts` remains the single pacing queue.

### Do not abort the active SSE `fetch` before posting `/steer`

In `apps/server/src/app.ts`, `stream.onAbort` interrupts the active turn on client disconnect. If `apps/web` aborts the active SSE request before calling `POST /api/threads/:id/steer`, the server can clear the active turn before `/steer` checks `expectedTurnId`, returning HTTP 409 `SteerConflictError`. Post `/steer` directly, let `TurnEngine.steerTurn` abort the prior turn cleanly on the server, and discard late events from superseded streams using a monotonic sequence counter. Render a dedicated steer form while streaming because `@assistant-ui/react`'s `ComposerPrimitive.Send` locks when `isRunning` is true.

## Bun workspaces, TypeScript 7, and Zod v4 rules

### Never import transitive packages across Bun isolated `node_modules`

Bun 1.4 uses isolated `node_modules` per workspace package. Importing `LanguageModelV4` directly from `@ai-sdk/provider` failed `tsc --noEmit` inside `packages/models` because `@ai-sdk/provider` is only a transitive dependency of `ai`. Import `type { LanguageModel } from "ai"` instead.

### Use Zod v4 record APIs

Zod v4 requires two arguments for `z.record(keySchema, valueSchema)`. Calling `.partial()` on a `ZodRecord` throws a runtime `TypeError`. Use `z.partialRecord(enumSchema, valueSchema)` for partial enum-keyed maps, as in `packages/evals/src/types.ts`.

### Verify workspace packages with Bun filters on Windows PowerShell

Run `bun test` at the repository root to execute every workspace test file. Run `bun run typecheck` (which calls `bun run --filter '*' typecheck`) to run `tsc --noEmit` in every package. Use `;` instead of `&&` when separating commands in Windows PowerShell 5.1.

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

## Empirical findings that shape Milestone 1 through Milestone 4

The Milestone 0 baseline (`2026-11-28_18-05-41-735_baseline-raw.json` vs. `2026-11-28_18-11-06-958_reference-frontier.json`) and Milestone 1 verification (`2026-11-29_08-14-35-329_anvil-flash.json` + `2026-11-29_08-17-21-328_pairwise.json`) established five concrete constraints:

1. **Hidden reasoning latency is controllable via effort routing and live streaming.** In M0, `deepseek-v4.1-flash` burned 86.8% of its output tokens in hidden reasoning (120,880 reasoning vs. 18,308 visible text across 33 cases). In M1, streaming `reasoning-delta` immediately into `item/reasoningSummary/delta` and lowering `reasoning` on `instant`/`grounded` turns cut reasoning tokens by 56.0% (61,287 to 26,970), median TTFT by 36.3% (8,546 ms to 5,445 ms), and total cost by 48.5% ($0.04143 to $0.02134) across the 15 M1 cases.
2. **M1 lifted `deepseek-v4.1-flash` past `qwen4-max` on non-web/non-memory categories.** Across the 15 M1-targeted cases (`quick_fact`, `coding_debug`, `comparison_decision`, `writing_polish`, `ambiguous`) graded by `opencode-go/gpt-6-luna`, `anvil-flash` reached 15/15 (100.0% case pass, 100.0% rubric pass, 0.0% forbidden violations) vs. 10/15 (66.7%) raw and 12/15 (80.0%) for `qwen4-max`, winning 13W / 2L / 0T (86.7%) in blind A/B pairwise judging at 9.8x lower cost ($0.02134 vs. $0.20828).
3. **Remaining accuracy gaps sit in grounding and personalization (M2 and M3).** Raw `deepseek-v4.1-flash` scored 0% on `current_events`, 0% on `deep_research`, 0% on `personalization_recall`, and 33.3% on `memory_contradiction`.
4. **Heuristic router rules break easily on overlapping prose keywords.** Broad substrings (`rewrite this`, `write a `, `abort`) in `packages/engine/src/router.ts` misrouted all three `writing_polish` cases into `code-debug` until fixed and locked with regression tests in `packages/engine/test/engine.test.ts`. Milestone 2's `jev-1.14` classifier should replace brittle regexes while keeping regression tests on overlapping prompts.
5. **Live tests beat mocked HTTP tests.** Testing against real `Bun.serve` endpoints and live OpenCode Go routes caught real bugs (`User-Agent` overwrite, `/systemone/v1/systemone` wire shape, and `apps/server/src/index.ts` working-directory resolution) before downstream milestones depended on them.
