import { describe, expect, test } from "bun:test";
import {
  buildCoverageFollowUpQueries,
  buildRequirementSearchQueries,
  deriveAnswerChecklist,
  deriveAtomicRequirements,
  evaluateRequirementCoverage,
  splitTopLevelList,
} from "../src/planner.ts";

describe("@anvil/engine planner requirements", () => {
  test("splits comma lists only at top level", () => {
    expect(
      splitTopLevelList(
        "`bun:sqlite`, local libSQL/Turso, and PGlite (WASM Postgres + pgvector) as of late 2026",
      ),
    ).toEqual([
      "`bun:sqlite`",
      "local libSQL/Turso",
      "PGlite (WASM Postgres + pgvector) as of late 2026",
    ]);

    expect(
      splitTopLevelList("provider spec versions, token usage fields, and decision/extraction models"),
    ).toEqual([
      "provider spec versions",
      "token usage fields",
      "decision/extraction models",
    ]);
  });

  test("extracts atomic requirements from the M4 deep-research misses", () => {
    const sqlite = deriveAtomicRequirements(
      "Analyze storing an AI memory graph (100,000 facts + 1536-dim float32 embeddings) in local SQLite with in-process cosine scoring versus PostgreSQL with pgvector. Include exact raw float32 vector RAM, float16/int8/halfvec storage reductions, memory-bandwidth latency floor, multi-process memory duplication failure mode, and a concrete crossover table.",
    );
    expect(sqlite).toContain("Exact raw float32 vector RAM");
    expect(sqlite).toContain("Float16/int8/halfvec storage reductions");
    expect(sqlite).toContain("Memory-bandwidth latency floor");
    expect(sqlite).toContain("Multi-process memory duplication failure mode");
    expect(sqlite).toContain("A concrete crossover table");

    const libsql = deriveAtomicRequirements(
      "Compare `bun:sqlite`, local libSQL/Turso, and PGlite (WASM Postgres + pgvector) as of late 2026 for a local-first Bun server on Windows. Compare native vector search support, Windows packaging friction, idle RAM footprint, and concurrent writer behavior with official doc citations.",
    );
    expect(libsql).toContain("Native vector search support");
    expect(libsql).toContain("Windows packaging friction");
    expect(libsql).toContain("Idle RAM footprint");
    expect(libsql).toContain(
      "Concurrent writer behavior with official doc citations",
    );

    const aiSdk = deriveAtomicRequirements(
      "Summarize the concrete breaking changes and new primitives introduced in Vercel AI SDK v7 (released in 2026) compared to earlier v5/v6 releases, including the provider/model spec versions, the v7 token-usage changes, and any experimental decision/extraction primitives. Cite official migration docs.",
    );
    expect(aiSdk).toContain("The provider/model spec versions");
    expect(aiSdk).toContain("The v7 token-usage changes");
    expect(aiSdk).toContain("Any experimental decision/extraction primitives");
    expect(aiSdk.some((item) => item.startsWith("Summarize the concrete breaking changes"))).toBe(true);
  });

  test("keeps coding prompts as one requirement instead of fragmenting on 'with'", () => {
    const requirements = deriveAtomicRequirements(
      "Write a stateful TypeScript class `CitationStreamFilter(maxSourceId: number)` with `push(chunk: string): string` and `flush(): string`. It must preserve valid `[n]`, handle arbitrary chunk splits like `\"See [\"` + `\"1\"` + `\"2]\"`, and flush remaining buffered text.",
    );
    expect(
      requirements.some((item) => item.startsWith("Write a stateful TypeScript class")),
    ).toBe(true);
    // The `with` list must not become four tiny checklist items.
    expect(requirements).not.toContain("Push(chunk: string): string");
  });

  test("builds requirement-targeted search queries while keeping one broad query", () => {
    const query =
      "Analyze storing an AI memory graph (100,000 facts + 1536-dim float32 embeddings) in local SQLite with in-process cosine scoring versus PostgreSQL with pgvector. Include exact raw float32 vector RAM, float16/int8/halfvec storage reductions, memory-bandwidth latency floor, multi-process memory duplication failure mode, and a concrete crossover table.";
    const requirements = deriveAtomicRequirements(query);
    const queries = buildRequirementSearchQueries({
      query,
      baseQueries: ["sqlite vs postgres pgvector local ai"],
      requirements,
      maxQueries: 6,
    });

    expect(queries).toHaveLength(6);
    expect(queries[0]).toBe("sqlite vs postgres pgvector local ai");
    expect(queries.some((entry) => entry.toLowerCase().includes("vector ram"))).toBe(true);
    expect(queries.some((entry) => entry.toLowerCase().includes("crossover table"))).toBe(true);
    // Every requirement query carries a subject hint, not just the fragment.
    expect(queries.slice(1).every((entry) => entry.startsWith("storing ai memory graph"))).toBe(true);
  });

  test("falls back to the original query when no requirements exist", () => {
    expect(
      buildRequirementSearchQueries({
        query: "What is the latest Bun release?",
        baseQueries: [],
        requirements: [],
        maxQueries: 4,
      }),
    ).toEqual(["What is the latest Bun release?"]);
  });

  test("builds coverage follow-up queries led by product and spec nouns", () => {
    const queries = buildCoverageFollowUpQueries({
      query:
        "Summarize the concrete breaking changes and new primitives introduced in Vercel AI SDK v7 (released in 2026) compared to earlier v5/v6 releases, including the provider/model spec versions, the v7 token-usage changes, and any experimental decision/extraction primitives.",
      requirements: [
        "The provider/model spec versions",
        "Any experimental decision/extraction primitives",
      ],
    });

    expect(queries).toHaveLength(2);
    expect(queries[0]).toContain("Vercel AI SDK v7");
    expect(queries[0]).toContain("provider/model spec versions");
    expect(queries[1]).toContain("decision/extraction primitives");
    // The prompt no longer contains the answer symbols, and retrieval hints
    // must not synthesize them.
    expect(queries.join(" ")).not.toContain("LanguageModelV4");
    expect(queries.join(" ")).not.toContain("ProviderV4");
  });

  test("records lexical requirement coverage without blocking the turn", () => {
    const coverage = evaluateRequirementCoverage(
      [
        "Float16 and int8 reductions",
        "LibSQL native vector columns",
        "Crossover table",
      ],
      "This page describes float16 and int8 reductions and ends with a crossover table.",
    );
    expect(coverage[0]!.covered).toBe(true);
    expect(coverage[1]!.covered).toBe(false);
    expect(coverage[2]!.covered).toBe(true);
    expect(coverage[1]!.matchedTerms).toBeLessThan(coverage[1]!.totalTerms);
  });

  test("coverage matching respects token boundaries", () => {
    const falsePositives = evaluateRequirementCoverage(
      ["v4", "int8"],
      "This page discusses ipv4 and point8, which are unrelated.",
    );
    expect(falsePositives[0]!.matchedTerms).toBe(0);
    expect(falsePositives[1]!.matchedTerms).toBe(0);
    expect(falsePositives[0]!.covered).toBe(false);
    expect(falsePositives[1]!.covered).toBe(false);

    const exact = evaluateRequirementCoverage(
      ["v4", "int8", "float16/int8/halfvec"],
      "The v4 spec, int8 storage, and float16/int8/halfvec variants are covered.",
    );
    expect(exact.every((entry) => entry.covered)).toBe(true);
  });

  test("keeps content-bearing verb-led requirements searchable but drops meta instructions", () => {
    const queries = buildRequirementSearchQueries({
      query: "Compare alpha and beta.",
      baseQueries: [],
      requirements: [
        "Explain the zeta packaging friction",
        "Describe the writer concurrency behavior",
        "Report the exact hash of the rows",
        "State the idle RAM footprint",
        "Use the exact signature `foo()`",
        "Cite official documentation",
        "Do not guess",
      ],
      maxQueries: 10,
    });
    const joined = queries.join("\n").toLowerCase();
    expect(joined).toContain("zeta packaging friction");
    expect(joined).toContain("writer concurrency behavior");
    expect(joined).toContain("exact hash");
    expect(joined).toContain("idle ram footprint");
    expect(joined).not.toContain("exact signature");
    expect(joined).not.toContain("official documentation");
    expect(joined).not.toContain("do not guess");
  });

  test("checklist accepts precomputed atomic requirements", () => {
    const checklist = deriveAnswerChecklist(
      "Compare SQLite and Postgres.",
      { sourceCount: 2, hasSandboxResult: false },
      ["Exact RAM math", "Crossover table"],
    );
    expect(checklist.slice(0, 2)).toEqual(["Exact RAM math", "Crossover table"]);
    expect(checklist.at(-1)).toContain("inline citations [1]–[2]");
  });
});
