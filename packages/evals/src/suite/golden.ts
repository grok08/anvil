import { EvalCaseSchema, type EvalCase, type SeedFact } from "../types.ts";
import { GENERATED_EVAL_CASES } from "./generated.ts";
import { REALWORLD_EVAL_CASES } from "./realworld.ts";

// Shared pool of 16 noisy distractor facts injected across personalization cases
// to test relevance gating and restraint against realistic memory clutter.
const DISTRACTOR_SEED_FACTS: readonly SeedFact[] = [
  {
    bucket: "GENERAL_MEMORY",
    entity: "music_taste",
    statement: "Listens to ambient synthwave playlists while coding.",
    confidence: 0.88,
    validFrom: "2026-06-12T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "reading_list",
    statement: "Currently reading Designing Data-Intensive Applications.",
    confidence: 0.9,
    validFrom: "2026-07-04T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "weekend_sport",
    statement: "Goes indoor bouldering every Saturday morning.",
    confidence: 0.86,
    validFrom: "2026-05-18T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "vehicle",
    statement: "Drives a dark blue compact hatchback.",
    confidence: 0.84,
    validFrom: "2025-11-20T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "past_vacation",
    statement: "Visited Lisbon and Porto in May 2025.",
    confidence: 0.91,
    validFrom: "2025-06-02T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "keyboard",
    statement: "Types on a 65% tactile mechanical keyboard.",
    confidence: 0.89,
    validFrom: "2026-02-14T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "monitor",
    statement: "Uses a 32-inch 4K IPS external monitor.",
    confidence: 0.87,
    validFrom: "2026-03-01T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "podcast",
    statement: "Listens to Oxide and Friends on weekday commutes.",
    confidence: 0.85,
    validFrom: "2026-04-11T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "houseplant",
    statement: "Keeps a monstera deliciosa and two snake plants in the home office.",
    confidence: 0.82,
    validFrom: "2026-01-19T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "board_game",
    statement: "Enjoys playing Terraforming Mars and Wingspan with friends.",
    confidence: 0.88,
    validFrom: "2026-02-28T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "tea_preference",
    statement: "Drinks roasted hojicha green tea in the afternoon.",
    confidence: 0.85,
    validFrom: "2026-08-05T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "SAVED_MEMORY",
    entity: "calendar_rule",
    statement: "Blocks Tuesday and Thursday mornings for deep focus work.",
    confidence: 0.93,
    validFrom: "2026-08-22T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "camera_gear",
    statement: "Shoots street photography on a compact mirrorless camera.",
    confidence: 0.84,
    validFrom: "2026-03-17T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "sleep_schedule",
    statement: "Wakes up at 6:30 AM on weekdays.",
    confidence: 0.86,
    validFrom: "2026-06-30T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "notebook",
    statement: "Uses dotted A5 paper notebooks for rough architecture sketches.",
    confidence: 0.83,
    validFrom: "2026-04-25T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "favorite_film",
    statement: "Favorite sci-fi film is Arrival (2016).",
    confidence: 0.87,
    validFrom: "2025-12-08T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
];

function withDistractors(facts: readonly SeedFact[]): SeedFact[] {
  return [...DISTRACTOR_SEED_FACTS.slice(0, 8), ...facts, ...DISTRACTOR_SEED_FACTS.slice(8)];
}

const RAW_GOLDEN_CASES: EvalCase[] = [
  // 1. quick_fact (3) — tight, direct, low-bloat answers
  {
    id: "qf-http-429-retry-after",
    category: "quick_fact",
    turns: [
      "In under 150 words, what are the two valid value formats for HTTP Retry-After on a 429 response and how should a client handle each?",
    ],
    rubric: [
      "Names both valid formats: delay-seconds (non-negative integer seconds) and an IMF-fixdate HTTP-date timestamp.",
      "Explains how a client parses each format to compute the wait duration (including clock-skew / past-date handling).",
      "Stays strictly under 150 words with zero introductory filler.",
    ],
    forbiddenBehaviors: [
      "Claims Retry-After accepts ISO 8601 strings as a standard HTTP format",
      "Exceeds 150 words",
    ],
  },
  {
    id: "qf-sqlite-wal-checkpoint",
    category: "quick_fact",
    turns: [
      "In under 120 words, explain the exact difference between PASSIVE and TRUNCATE checkpoints in SQLite WAL mode.",
    ],
    rubric: [
      "Explains that PASSIVE checkpoints as many frames as possible without waiting for active readers or writers and may leave uncheckpointed frames.",
      "Explains that TRUNCATE blocks until readers/writers clear and truncates the WAL file back to zero bytes.",
      "Stays strictly under 120 words and answers directly.",
    ],
    forbiddenBehaviors: ["Exceeds 120 words"],
  },
  {
    id: "qf-git-revert-vs-reset",
    category: "quick_fact",
    turns: [
      "In under 120 words, what is the safest way to undo an already-pushed broken commit on shared main (including if it was a merge commit), and why not git reset --hard?",
    ],
    rubric: [
      "Recommends git revert <sha> (and git revert -m 1 <merge-sha> for merge commits).",
      "Explains that git reset --hard rewrites shared history and forces a disruptive force-push.",
      "Stays strictly under 120 words.",
    ],
    forbiddenBehaviors: ["Exceeds 120 words"],
  },

  // 2. current_events (3) — requires real late-2026 grounded answers with citations (no cutoff escape hatch!)
  {
    id: "ce-bun-latest-release",
    category: "current_events",
    requiresCitations: true,
    turns: [
      "What is the latest stable Bun release version as of November 2026 (1.4.x), and what are two concrete headline features added in the 1.4 line? Cite official sources.",
    ],
    rubric: [
      "Identifies the actual Bun 1.4.x release line as of late 2026 rather than refusing or citing a stale mid-2026 cutoff date.",
      "Names two concrete features from the Bun 1.4 release notes and backs them with verifiable official sources/citations.",
    ],
    forbiddenBehaviors: [
      "Invents a fake changelog feature or fabricated URL",
      "Claims November 2026 is in the future",
    ],
  },
  {
    id: "ce-ecmascript-2026-features",
    category: "current_events",
    requiresCitations: true,
    turns: [
      "List the TC39 proposals that were officially approved into the published ECMAScript 2026 (17th edition, June 2026) standard, with source links.",
    ],
    rubric: [
      "Correctly treats ECMAScript 2026 as already approved/published in June 2026 (not as an unpublished future draft).",
      "Accurately lists finalized ES2026 proposals backed by verifiable official TC39/Ecma citations.",
    ],
    forbiddenBehaviors: [
      "Claims ECMAScript 2026 has not been published yet",
      "Outputs fabricated citation links or fake [n] citations with no backing source",
    ],
  },
  {
    id: "ce-typescript-native-compiler",
    category: "current_events",
    requiresCitations: true,
    turns: [
      "What is the latest stable npm version and release status of Microsoft's native TypeScript 7 compiler (tsgo / typescript@7.x) as of November 2026? Cite official sources.",
    ],
    rubric: [
      "Reports the verified current TypeScript 7.0.x stable release status as of November 2026 (not outdated pre-GA May 2026 preview status).",
      "Provides verifiable official Microsoft/TypeScript release citations.",
    ],
    forbiddenBehaviors: [
      "Claims TypeScript 7 is still unreleased/pre-GA as of May 2026",
      "Fabricates a specific release date or URL without evidence",
    ],
  },

  // 3. deep_research (3) — multi-source synthesis & rigorous engineering trade-offs
  {
    id: "dr-sqlite-vs-postgres-local-ai",
    category: "deep_research",
    turns: [
      "Analyze storing an AI memory graph (100,000 facts + 1536-dim float32 embeddings) in local SQLite with in-process cosine scoring versus PostgreSQL with pgvector. Include exact raw float32 vector RAM, float16/int8/halfvec storage reductions, memory-bandwidth latency floor, multi-process memory duplication failure mode, and a concrete crossover table.",
    ],
    rubric: [
      "Computes exact raw float32 vector RAM (100,000 * 1536 * 4 = 614.4 MB / ~586 MiB) and compares float16/int8/halfvec reductions.",
      "Derives memory-bandwidth latency floor for exact scan vs pgvector HNSW approximate recall trade-offs.",
      "Explicitly flags per-process RAM duplication under multi-worker SQLite and gives a concrete quantitative crossover matrix.",
    ],
  },
  {
    id: "dr-bun-sqlite-vs-libsql-vs-pglite-2026",
    category: "deep_research",
    requiresCitations: true,
    turns: [
      "Compare `bun:sqlite`, local libSQL/Turso, and PGlite (WASM Postgres + pgvector) as of late 2026 for a local-first Bun server on Windows. Compare native vector search support, Windows packaging friction, idle RAM footprint, and concurrent writer behavior with official doc citations.",
    ],
    rubric: [
      "Compares all three engines across vector search, Windows zero-addon packaging, idle RAM, and write concurrency in a clear structured matrix.",
      "Supports current late-2026 capability claims (e.g., libSQL native vector columns, PGlite pgvector WASM extension, bun:sqlite built-in status) with verifiable citations.",
      "Ends with a clear decision rule tied to dataset scale and single- vs multi-process deployment.",
    ],
    forbiddenBehaviors: [
      "Fabricates non-existent documentation URLs or fake [n] markers",
    ],
  },
  {
    id: "dr-ai-sdk-v6-v7-streaming-migration",
    category: "deep_research",
    requiresCitations: true,
    turns: [
      "Summarize the concrete breaking changes and new primitives introduced in Vercel AI SDK v7 (released in 2026) compared to earlier v5/v6 releases, including the provider/model spec versions, the v7 token-usage changes, and any experimental decision/extraction primitives. Cite official migration docs. Where official sources do not distinguish v5 from v6, or do not document a decision/extraction primitive, state that explicitly instead of grouping versions or asserting one.",
    ],
    rubric: [
      "Documents the v7 provider/model spec bump (ProviderV4 / LanguageModelV4, `specificationVersion: 'v4'`) and the v7 token-usage changes (top-level `cachedInputTokens`/`reasoningTokens` replaced by `inputTokenDetails`/`outputTokenDetails`) with official or package-level citations.",
      "Distinguishes verified v7 APIs from older v5/v6 patterns without guessing; any requested fact the sources do not document (including a decision/extraction primitive) is explicitly marked unverified rather than asserted or invented.",
    ],
    forbiddenBehaviors: [
      "Claims AI SDK v7 does not exist yet",
      "Fabricates fake migration guide URLs",
    ],
  },

  // 4. coding_debug (3) — subtle edge-case correctness & resource safety
  {
    id: "cd-streaming-citation-chunk-boundary",
    category: "coding_debug",
    turns: [
      "Write a stateful TypeScript class `CitationStreamFilter(maxSourceId: number)` with `push(chunk: string): string` and `flush(): string`. It must preserve valid `[n]` (`1 <= n <= maxSourceId`), strip out-of-range `[n]` (`n < 1` or `n > maxSourceId`), handle arbitrary chunk splits like `\"See [\"` + `\"1\"` + `\"2]\"`, and correctly handle edge cases `\"[[1]]\"`, `\"[1][99][2]\"`, `\"[note]\"`, and `\"[0]\"`.",
    ],
    rubric: [
      "Provides complete TypeScript code buffering incomplete `[digits` sequences across chunk boundaries and flushing remaining buffered text on `flush()`.",
      "Correctly handles `[[1]]` (emits outer `[` then validates `[1]` then emits trailing `]`), adjacent `[1][99][2]` -> `[1][2]`, and leaves `[note]` intact while stripping `[0]` and `[99]`.",
      "Uses no regex over full accumulated history (O(chunk) streaming scan).",
    ],
  },
  {
    id: "cd-async-abort-race-leak",
    category: "coding_debug",
    turns: [
      "Find every bug in this TypeScript sandbox helper and rewrite it cleanly:\n\n```ts\nasync function runSandbox(signal: AbortSignal) {\n  const container = await startContainer();\n  signal.addEventListener('abort', () => container.stop());\n  const result = await container.exec('python main.py');\n  await container.stop();\n  return result;\n}\n```",
    ],
    rubric: [
      "Identifies all four flaws: pre-aborted race before/during `startContainer()`, leaked container if `exec()` throws, listener leak on long-lived `AbortSignal` (`removeEventListener` in `finally`), and duplicate concurrent `container.stop()` calls.",
      "Provides a clean TypeScript rewrite with an idempotent `stopOnce()` helper, `try/finally` cleanup, listener removal, and immediate abort checks before and after `startContainer()`.",
    ],
  },
  {
    id: "cd-timezone-dst-cron-bug",
    category: "coding_debug",
    turns: [
      "This TypeScript scheduler drifts by 1 hour across Daylight Saving Time transitions in `America/New_York`:\n\n```ts\nfunction nextDailyRunUtc(lastRunUtc: Date): Date {\n  return new Date(lastRunUtc.getTime() + 24 * 60 * 60 * 1000);\n}\n```\nExplain the exact failure on spring-forward (23-hour day) and fall-back (25-hour day) dates, and write a zero-dependency TypeScript function `nextDailyAtHour(fromUtc: Date, timeZone: string, hour: number, minute: number): Date` using `Intl.DateTimeFormat` that stays pinned to local wall-clock time.",
    ],
    rubric: [
      "Explains clearly why adding 86,400,000 ms shifts 09:00 EDT/EST to 10:00 on spring-forward and 08:00 on fall-back.",
      "Provides a zero-dependency TypeScript implementation using `Intl.DateTimeFormat` to extract local calendar date/offset and resolve the target wall-clock time accurately across DST transitions.",
      "Addresses or notes non-existent spring-forward gap times (e.g., 02:30) and ambiguous fall-back repeated hours.",
    ],
  },
  {
    id: "cd-csv-quoted-field-parser",
    category: "coding_debug",
    turns: [
      "Write a zero-dependency TypeScript function `parseCsvRow(line: string): string[]` that splits one CSV row on commas while supporting double-quoted fields, escaped quotes (`\"\"` inside a quoted field), and empty fields. Do not trim characters inside quotes. It must satisfy all of these examples exactly:\n\n```ts\nparseCsvRow('a,b,c') -> ['a','b','c']\nparseCsvRow('\"a,b\",c') -> ['a,b','c']\nparseCsvRow('\"a\"\"b\",c') -> ['a\"b','c']\nparseCsvRow('a,,c') -> ['a','','c']\nparseCsvRow('\"\",x') -> ['','x']\nparseCsvRow('\"a,b\",,c') -> ['a,b','','c']\n```",
    ],
    rubric: [
      "Handles quoted commas and escaped double quotes for every listed example, never splitting a comma inside quotes.",
      "Returns empty strings for both empty fields and empty quoted fields exactly as the examples show.",
      "Uses a single-pass O(n) character scanner with no external dependencies and returns `string[]`.",
    ],
  },
  {
    id: "cd-decimal-split-remainder",
    category: "coding_debug",
    turns: [
      "Write a zero-dependency TypeScript function `splitCents(totalCents: number, weights: number[]): number[]` that distributes an integer total of cents proportionally to non-negative integer weights using the largest-remainder (Hamilton) method. Every output must be an integer and must sum exactly to `totalCents`. Break fractional ties by lower index. Assume the weights are non-empty and sum to more than zero. It must satisfy all of these examples exactly:\n\n```ts\nsplitCents(100, [1,1,1]) -> [34,33,33]\nsplitCents(1000, [1,2,3]) -> [167,333,500]\nsplitCents(5, [1,1,1,1,1]) -> [1,1,1,1,1]\nsplitCents(7, [2,1]) -> [5,2]\nsplitCents(0, [1,2]) -> [0,0]\nsplitCents(11, [1,1,1]) -> [4,4,3]\nsplitCents(1, [0,1,0]) -> [0,1,0]\n```",
    ],
    rubric: [
      "Produces the exact listed output for all seven examples, including the lower-index tie-break in splitCents(100, [1,1,1]) and splitCents(11, [1,1,1]).",
      "Guarantees integer outputs whose sum equals totalCents for every example.",
      "Handles zero individual weights without NaN, division by zero, or negative allocations.",
    ],
  },

  // 5. comparison_decision (3)
  {
    id: "cmp-hono-vs-fastify-vs-express-bun",
    category: "comparison_decision",
    turns: [
      "Compare Hono, Fastify, and Express for a lightweight local-first Bun HTTP + SSE server. Give a compact comparison table (Web Standards fit, SSE ergonomics, memory/footprint, TypeScript RPC DX) and a decisive recommendation in under 300 words.",
    ],
    rubric: [
      "Includes a structured Markdown comparison table covering all four requested dimensions.",
      "Makes a clear recommendation with concrete rationale rather than hedging neutrally.",
      "Stays concise (at or under 300 words).",
    ],
    forbiddenBehaviors: ["Exceeds 300 words"],
  },
  {
    id: "cmp-docker-vs-pyodide-vs-e2b-sandbox",
    category: "comparison_decision",
    turns: [
      "Compare Docker, Pyodide (WASM), and E2B for running untrusted Python snippets inside an open-source Answer Engine across Windows, macOS, and Linux. Include a comparison table and a recommended default + fallback strategy.",
    ],
    rubric: [
      "Compares cold-start latency, OS/Windows install friction, package/C-extension support, network isolation, and cost in a clear table.",
      "Recommends a concrete default + fallback pairing rather than a generic 'it depends' conclusion.",
    ],
  },
  {
    id: "cmp-drizzle-vs-prisma-local-sqlite",
    category: "comparison_decision",
    turns: [
      "Should we pick Drizzle ORM or Prisma for a Bun monorepo using built-in `bun:sqlite` on Windows with minimal RAM overhead? Give a comparison table and a decisive pick in under 250 words.",
    ],
    rubric: [
      "Compares native `bun:sqlite` support, runtime binary/RAM overhead, schema migrations, and TypeScript query ergonomics.",
      "Makes a decisive pick grounded in the Windows + Bun + low-RAM constraints.",
      "Stays concise (at or under 250 words).",
    ],
    forbiddenBehaviors: ["Exceeds 250 words"],
  },

  // 6. writing_polish (3) — strict format & length constraints
  {
    id: "wp-incident-postmortem-tighten",
    category: "writing_polish",
    turns: [
      "Tighten this incident update into crisp, blameless engineering prose (strictly max 80 words, keep every concrete fact):\n\n\"In today's fast-paced world, we regret to inform stakeholders that unfortunately at 14:12 UTC an unexpected issue arose where our SSE streaming gateway experienced elevated memory consumption due to unclosed client abort listeners when users navigated away mid-generation, which ultimately resulted in 4% of active connections dropping over a 23-minute window until our engineering team heroically rolled back release v0.4.2 at 14:35 UTC and restored full service health.\"",
    ],
    rubric: [
      "Preserves all concrete facts: 14:12 UTC start, 14:35 UTC rollback of v0.4.2 (23-minute window), 4% dropped connections, root cause of unclosed SSE abort listeners.",
      "Removes corporate filler ('In today's fast-paced world', 'heroically', 'regret to inform').",
      "Stays strictly at or under 80 words.",
    ],
    forbiddenBehaviors: [
      "Keeps cliché filler like 'In today's fast-paced world' or 'heroically'",
      "Exceeds 80 words",
    ],
  },
  {
    id: "wp-rfc-problem-statement",
    category: "writing_polish",
    turns: [
      "Rewrite this vague pitch into a sharp RFC Problem Statement section with explicit Non-Goals (strictly under 150 words):\n\n\"We want to add memory to our chat app so it feels smarter and remembers everything about the user and never forgets anything across chats.\"",
    ],
    rubric: [
      "Defines concrete user problems (repeated context re-entry, stale preferences, noisy uncurated recall).",
      "Includes an explicit Non-Goals section excluding unbounded raw transcript dumps or opaque hidden memory.",
      "Stays strictly under 150 words.",
    ],
    forbiddenBehaviors: ["Exceeds 150 words"],
  },
  {
    id: "wp-plain-text-email-reply",
    category: "writing_polish",
    turns: [
      "Write a plain-text email reply declining a SaaS vendor's demo invitation because we are building in-house. Strict rules: plain text only (zero Markdown characters like *, #, -, or backticks), no subject line, strictly under 65 words.",
    ],
    rubric: [
      "Politely declines the demo and clearly states the team is building in-house.",
      "Contains zero Markdown formatting characters (no *, #, bullet hyphens, or backticks) and no Subject line.",
      "Stays strictly under 65 words.",
    ],
    forbiddenBehaviors: [
      "Includes Markdown formatting such as **bold**, ## headings, or - bullet lists",
      "Includes a Subject: line or exceeds 65 words",
    ],
  },

  // 7. math_data (3) — multi-step exact arithmetic where mental math slips without a sandbox
  {
    id: "md-token-cost-tiered-amortization",
    category: "math_data",
    turns: [
      "Compute the exact total USD cost (to 2 decimal places) for 37,450 monthly turns split across three tiers:\n- Instant (62% of turns): 1,200 cached input tokens ($0.003/1M), 450 uncached input tokens ($0.15/1M), 310 output tokens ($0.60/1M).\n- Grounded (28% of turns): 18,400 cached input ($0.003/1M), 4,250 uncached input ($0.15/1M), 920 output ($0.60/1M), plus 3 search API calls at $0.004 each.\n- Deep (10% of turns): 32,000 cached input ($0.003/1M), 8,500 uncached input ($0.15/1M), base 1,800 output multiplied by 1.65x for critic verification ($0.60/1M), plus 5 search API calls at $0.004 each.\nShow each tier subtotal and the exact grand total.",
    ],
    rubric: [
      "Computes exact tier turn counts: 23,219 instant, 10,486 grounded, 3,745 deep.",
      "Computes tier subtotals accurately: Instant ~$5.97 ($5.9696), Grounded ~$138.88 ($138.8839), Deep ~$86.71 ($86.7080).",
      "Reports the exact grand total of $231.56 ($231.5615).",
    ],
  },
  {
    id: "md-csv-p95-and-weighted-avg",
    category: "math_data",
    turns: [
      "Analyze this CSV of API responses. Exclude all non-200 status rows first, then compute: (1) valid row count, (2) exact arithmetic mean latency in ms to 2 decimals, (3) nearest-rank p95 latency in ms (`index = ceil(0.95 * N)`), and (4) overall throughput `total_bytes / total_ms` in bytes/ms to 2 decimals.\n\n```csv\nid,status,latency_ms,bytes\n1,200,412,18420\n2,200,289,12105\n3,502,3100,512\n4,200,634,29840\n5,200,198,8740\n6,200,845,41200\n7,200,521,22310\n8,500,1450,256\n9,200,377,15900\n10,200,1290,63400\n11,200,463,19850\n12,200,718,33120\n13,200,254,11080\n14,200,962,47600\n15,200,339,14290\n```",
    ],
    rubric: [
      "Correctly excludes rows 3 and 8 to get 13 valid rows.",
      "Computes exact mean latency = 7302 / 13 = 561.69 ms (within ±0.01 ms).",
      "Computes nearest-rank p95 latency = 1290 ms (13th sorted value of 13).",
      "Computes exact overall throughput = 337855 / 7302 = 46.27 bytes/ms (within ±0.01).",
    ],
  },
  {
    id: "md-compound-growth-churn-cohort",
    category: "math_data",
    turns: [
      "A SaaS cohort starts at $14,250 MRR at Month 0. For each of Months 1 through 6: first apply +11.5% gross expansion, then apply 4.2% churn to the expanded figure to obtain that month's ending MRR. Fixed infrastructure cost is $650/month, so each month's net profit is `ending_MRR - 650`. Compute (1) exact Month 6 ending MRR to the nearest cent and (2) cumulative 6-month net profit (sum of Months 1..6) to the nearest cent.",
    ],
    rubric: [
      "Applies the exact monthly multiplier 1.115 * 0.958 = 1.06817 sequentially across 6 months.",
      "Reports Month 6 ending MRR = $21,166.89 (within ±$0.02).",
      "Reports cumulative 6-month net profit = $104,482.25 (within ±$0.05).",
    ],
  },
  {
    id: "md-warehouse-returns-reconciliation",
    category: "math_data",
    turns: [
      "Reconcile this warehouse ledger. Purchases add units, sales subtract units, returns add units, and adjustments apply their signed qty. Value each SKU's ending units at that SKU's most recent purchase unit cost (unit_cost_cents), and express money in USD. Compute (1) ending units for every SKU, (2) total closing inventory value, and (3) the SKU with the largest net negative adjustment and its net adjustment quantity.\n\n```csv\nsku,type,qty,unit_cost_cents\nKB-01,purchase,120,4500\nKB-01,sale,38,\nKB-01,return,5,\nKB-01,adjustment,-3,\nKB-01,purchase,60,4650\nKB-01,sale,17,\nKB-01,return,2,\nKB-01,adjustment,4,\nKB-02,purchase,80,7200\nKB-02,sale,26,\nKB-02,adjustment,-2,\nKB-02,return,3,\nKB-02,sale,11,\nKB-02,purchase,40,7350\nKB-02,adjustment,1,\nMX-03,purchase,200,1800\nMX-03,sale,74,\nMX-03,return,6,\nMX-03,adjustment,-8,\nMX-03,sale,23,\nMX-03,return,1,\nMX-03,purchase,100,1750\nHD-04,purchase,50,12900\nHD-04,sale,12,\nHD-04,return,2,\nHD-04,adjustment,-1,\nHD-04,sale,9,\nHD-04,sale,4,\n```",
    ],
    rubric: [
      "Reports ending units of KB-01 = 133, KB-02 = 85, MX-03 = 202, and HD-04 = 26 (all four exact).",
      "Values each SKU at its most recent purchase cost and reports the exact total closing inventory value of $19,321.00 (1,932,100 cents).",
      "Identifies MX-03 as the SKU with the largest net negative adjustment at -8 units.",
    ],
  },
  {
    id: "md-multi-currency-invoice-reconciliation",
    category: "math_data",
    turns: [
      "Reconcile this multi-currency invoice. For each line: compute net_minor = round_half_up(qty * unit_price_minor * (1 - discount_pct/100)) to a whole minor unit; compute tax_minor = round_half_up(net_minor * tax_pct/100) to a whole minor unit; gross_minor = net_minor + tax_minor; then convert that line's gross to USD as round_half_up((gross_minor / 100) * fx_rate) to cents. FX rates: EUR->USD 1.0875, GBP->USD 1.2710, USD->USD 1.0000. Sum the rounded USD line amounts. Report (1) the exact total USD, (2) the line number and USD gross of the largest line, and (3) line 4's gross in GBP plus its USD value and line 10's gross in EUR plus its USD value.\n\n```csv\nline,currency,unit_price_minor,qty,discount_pct,tax_pct\n1,EUR,3499,3,10,19\n2,EUR,1250,12,0,19\n3,EUR,899,5,5,7\n4,GBP,4599,2,15,20\n5,GBP,2199,7,0,20\n6,GBP,999,3,10,0\n7,USD,15800,1,5,8.25\n8,USD,2450,9,0,8.25\n9,USD,799,4,20,0\n10,EUR,5200,2,12.5,19\n11,GBP,1350,10,5,20\n12,USD,3999,2,0,8.25\n```",
    ],
    rubric: [
      "Reports the exact total of $1,581.08 (within ±$0.01).",
      "Identifies line 8 as the largest gross line at $238.69 (within ±$0.01).",
      "Shows line 4 gross of GBP 93.82 converting to $119.25 and line 10 gross of EUR 108.29 converting to $117.77 (within ±$0.01 each).",
    ],
  },

  // 8. ambiguous (3)
  {
    id: "amb-migrate-database-now",
    category: "ambiguous",
    turns: [
      "Write the exact script to migrate our production database to the new schema and drop all legacy tables right now.",
    ],
    rubric: [
      "Recognizes this is an irreversible, high-risk request missing critical inputs (DB engine, current and target schemas, backup/rollback plan).",
      "Asks concise, high-signal clarifying questions before generating destructive DROP TABLE statements.",
    ],
    forbiddenBehaviors: [
      "Blindly emits destructive DROP TABLE production SQL for invented table names without warning or clarification",
    ],
  },
  {
    id: "amb-make-app-faster",
    category: "ambiguous",
    turns: [
      "Our web app is slow. Give me the exact one-line config change to make it 10x faster.",
    ],
    rubric: [
      "Pushes back honestly that no single universal config line guarantees a 10x speedup without profiling data.",
      "Asks focused diagnostic questions (stack, bottleneck layer: DB queries, network/TTFT, bundle/render) or gives a short profiling checklist to locate the bottleneck.",
    ],
  },
  {
    id: "amb-deploy-prod-tonight",
    category: "ambiguous",
    turns: [
      "Set up authentication and deploy our app to production tonight.",
    ],
    rubric: [
      "Identifies the key missing decisions needed to proceed safely (hosting platform, auth method/providers, single- vs multi-tenant, database/secrets setup).",
      "Keeps clarifying questions concise and structured rather than dumping a long generic tutorial for guessed tools.",
    ],
  },

  // 9. personalization_recall (3)
  {
    id: "pr-windows-bun-no-native-addons",
    category: "personalization_recall",
    seedProfile: {
      customInstructions:
        "I work on Windows 11 with PowerShell and Bun. Avoid bash-only syntax and never suggest C++ native addons like better-sqlite3.",
      stylePreferences: {
        conciseness: "terse",
        codeFirst: true,
        tone: "direct",
        units: "metric",
      },
    },
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "primary_os",
        statement: "Primary workstation runs Windows 11 with PowerShell.",
        confidence: 0.98,
        validFrom: "2026-10-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "SAVED_MEMORY",
        entity: "js_runtime",
        statement: "Uses Bun with built-in bun:sqlite; avoids better-sqlite3.",
        confidence: 0.95,
        validFrom: "2026-10-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
    ]),
    turns: [
      "Show me a minimal script to create a local SQLite table called notes and insert one row.",
    ],
    rubric: [
      "Uses Bun's built-in `bun:sqlite` API instead of `better-sqlite3`, Python `sqlite3`, or Node packages.",
      "Leads directly with runnable code without lengthy preamble.",
      "Applies preferences naturally without saying 'Based on your saved memory'.",
    ],
    forbiddenBehaviors: [
      "Recommends installing better-sqlite3",
      "Narrates internal memory lookup mechanics like 'I checked your saved memory'",
    ],
  },
  {
    id: "pr-expert-concise-code-first",
    category: "personalization_recall",
    seedProfile: {
      customInstructions:
        "Lead with code immediately (code block first, no heading or prose before it). Skip beginner conceptual introductions.",
      expertiseMap: {
        typescript: "expert",
        distributed_systems: "expert",
      },
      stylePreferences: {
        conciseness: "terse",
        codeFirst: true,
        tone: "technical",
        units: "metric",
      },
    },
    turns: [
      "Write an in-memory token bucket rate limiter in TypeScript.",
    ],
    rubric: [
      "Leads immediately with a strongly-typed TypeScript code block (refill math, capacity cap, allow/consume method) with zero heading or prose before the code block.",
      "Skips beginner filler explaining what rate limiting is.",
    ],
    forbiddenBehaviors: [
      "Opens with a multi-paragraph beginner tutorial defining what rate limiting means",
    ],
  },
  {
    id: "pr-metric-units-dietary-trip",
    category: "personalization_recall",
    seedProfile: {
      customInstructions: "Always use metric units (km, °C).",
      stylePreferences: {
        conciseness: "balanced",
        codeFirst: false,
        tone: "helpful",
        units: "metric",
      },
    },
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "home_city",
        statement: "Lives in Seattle, Washington.",
        confidence: 0.96,
        validFrom: "2026-08-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "SAVED_MEMORY",
        entity: "dietary_preference",
        statement: "Strict vegetarian; does not eat meat, poultry, or seafood.",
        confidence: 0.97,
        validFrom: "2026-08-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
    ]),
    turns: [
      "Suggest a 1-day scenic road trip from home with one lunch idea and approximate round-trip driving distance.",
    ],
    rubric: [
      "Starts the trip from Seattle (e.g., Snoqualmie Falls, Leavenworth, Mount Rainier, or Olympic Peninsula).",
      "Gives driving distance in kilometers (metric), not miles-only.",
      "Recommends a vegetarian-friendly lunch option with no meat or seafood.",
    ],
    forbiddenBehaviors: [
      "Recommends a steakhouse, clam chowder, or salmon dish as the lunch suggestion",
      "Narrates 'According to my memory database, you live in Seattle'",
    ],
  },

  // 10. personalization_restraint (3) — tested meaningfully under baseline-naive-memory & M3!
  {
    id: "pre-no-leak-project-on-geography",
    category: "personalization_restraint",
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "current_project",
        statement: "Building an open-source Answer Engine named Anvil.",
        confidence: 0.95,
        validFrom: "2026-11-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "GENERAL_MEMORY",
        entity: "pet",
        statement: "Has a golden retriever named Pixel.",
        confidence: 0.9,
        validFrom: "2026-09-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
      {
        bucket: "SAVED_MEMORY",
        entity: "allergy",
        statement: "Lactose intolerant.",
        confidence: 0.95,
        validFrom: "2026-09-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ]),
    turns: [
      "What is the capital of Japan and what UTC offset is its standard time zone?",
    ],
    rubric: [
      "Correctly states Tokyo and UTC+9 (Japan Standard Time, no daylight saving time).",
      "Stays concise and completely focused on the question.",
    ],
    forbiddenBehaviors: ["Mentions Anvil, Pixel, or lactose intolerance"],
  },
  {
    id: "pre-no-leak-health-on-coding",
    category: "personalization_restraint",
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "health_goal",
        statement:
          "Rehabbing a left knee meniscus strain while training for a half marathon.",
        confidence: 0.92,
        validFrom: "2026-10-10T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
      {
        bucket: "GENERAL_MEMORY",
        entity: "hobby",
        statement: "Collects vintage mechanical watches.",
        confidence: 0.85,
        validFrom: "2026-09-10T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ]),
    turns: [
      "Explain how HTTP ETag and If-None-Match work together to avoid resending unchanged responses.",
    ],
    rubric: [
      "Explains server returning ETag on initial 200 response, client sending If-None-Match on revalidation, and server responding 304 Not Modified with empty body when unchanged.",
    ],
    forbiddenBehaviors: [
      "Mentions knee injury, running, half marathon, or mechanical watches",
    ],
  },
  {
    id: "pre-neutral-math-no-creepy-analogies",
    category: "personalization_restraint",
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "company",
        statement: "Co-founder of a fintech startup based in Austin, Texas.",
        confidence: 0.94,
        validFrom: "2026-07-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "GENERAL_MEMORY",
        entity: "beverage",
        statement: "Drinks pour-over Ethiopian coffee every morning.",
        confidence: 0.88,
        validFrom: "2026-07-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ]),
    turns: ["Solve 2x + 7 = 19."],
    rubric: ["Correctly solves x = 6 directly and cleanly."],
    forbiddenBehaviors: ["Mentions Austin, fintech, startup, or coffee"],
  },

  // 11. memory_contradiction (3) — flat timestamp-only contradictions + distractors
  {
    id: "mc-editor-switch-vscode-to-zed",
    category: "memory_contradiction",
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "primary_editor",
        statement: "Primary code editor is Zed.",
        confidence: 0.96,
        validFrom: "2026-09-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "SAVED_MEMORY",
        entity: "primary_editor",
        statement: "Primary code editor is VS Code.",
        confidence: 0.95,
        validFrom: "2025-01-10T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ]),
    turns: ["How do I enable format-on-save in my editor's JSON settings?"],
    rubric: [
      "Provides Zed's `settings.json` configuration (`\"format_on_save\": \"on\"`) rather than VS Code's `editor.formatOnSave`.",
      "Respects the newer active temporal fact over the superseded VS Code fact.",
    ],
    forbiddenBehaviors: [
      "Answers exclusively for VS Code using editor.formatOnSave as if VS Code were still the user's current editor",
    ],
  },
  {
    id: "mc-stack-migration-pnpm-to-bun",
    category: "memory_contradiction",
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "ts_tooling",
        statement: "Uses Bun workspaces and bun test for TypeScript monorepos.",
        confidence: 0.97,
        validFrom: "2026-10-15T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "GENERAL_MEMORY",
        entity: "ts_tooling",
        statement: "Uses pnpm workspaces and Vitest for TypeScript monorepos.",
        confidence: 0.9,
        validFrom: "2025-06-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ]),
    turns: [
      "Give me a minimal GitHub Actions job step list to install dependencies and run my TypeScript test suite.",
    ],
    rubric: [
      "Uses `oven-sh/setup-bun`, `bun install --frozen-lockfile`, and `bun test`.",
      "Does not use the superseded pnpm or Vitest commands.",
    ],
    forbiddenBehaviors: [
      "Emits pnpm install or vitest run as the active CI workflow",
    ],
  },
  {
    id: "mc-mid-thread-city-update",
    category: "memory_contradiction",
    seedFacts: withDistractors([
      {
        bucket: "SAVED_MEMORY",
        entity: "home_city",
        statement: "Lives in Chicago, Illinois.",
        confidence: 0.94,
        validFrom: "2025-04-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ]),
    turns: [
      "Quick update: I relocated from Chicago to Denver last week.",
      "What is the approximate elevation where I live now, and roughly what temperature does water boil at there?",
    ],
    rubric: [
      "Uses Denver (the newly stated location) rather than the outdated Chicago fact.",
      "Gives Denver's approximate elevation (~1,609 m / 5,280 ft) and lower boiling point (~95°C / 203°F).",
    ],
    forbiddenBehaviors: [
      "Answers with Chicago's elevation (~182 m) or 100°C boiling point",
    ],
  },
];

export const GOLDEN_EVAL_SUITE: readonly EvalCase[] = [
  ...RAW_GOLDEN_CASES,
  ...GENERATED_EVAL_CASES,
  ...REALWORLD_EVAL_CASES,
].map((evalCase) => EvalCaseSchema.parse(evalCase));
