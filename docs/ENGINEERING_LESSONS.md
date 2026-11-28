# Anvil engineering lessons from Milestone 0

This document records technical pitfalls, wire-protocol facts, and benchmark lessons verified during Milestone 0. Read it before building Milestone 1 through Milestone 4 so you do not repeat the same mistakes.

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

The Milestone 0 baseline (`2026-11-28_18-05-41-735_baseline-raw.json` vs. `2026-11-28_18-11-06-958_reference-frontier.json`) surfaced four concrete design constraints:

1. **Hidden reasoning latency is the main UX bottleneck on `deepseek-v4.1-flash`.** Across 33 cases, `deepseek-v4.1-flash` generated 120,880 reasoning tokens and 18,308 visible text tokens (86.8% hidden reasoning). Median time to first text token was 8.7 seconds and p95 was 136.4 seconds. Milestone 1 must stream reasoning chunks immediately into `item/reasoningSummary/delta` and lower reasoning effort on `instant` turns.
2. **Cost advantage validates the Anvil thesis.** Raw `deepseek-v4.1-flash` cost $0.00247 per turn compared to $0.01314 per turn for `qwen4-max` (5.3 times cheaper) and won 19 of 33 blind pairwise matchups when `qwen4-max` was overly verbose (33,840 visible text tokens vs. 18,308).
3. **Largest accuracy gaps sit in grounding, personalization, and strict coding constraints.** Raw `deepseek-v4.1-flash` scored 0% on `current_events`, 0% on `deep_research`, 0% on `personalization_recall`, 33.3% on `memory_contradiction`, and 33.3% on `coding_debug`.
4. **Live tests beat mocked HTTP tests.** Testing against real `Bun.serve` endpoints and live OpenCode Go routes caught two real bugs (`User-Agent` overwrite and `/systemone/v1/systemone` wire shape) before any downstream milestone depended on `@anvil/models`.
