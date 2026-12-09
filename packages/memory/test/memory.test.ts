import { describe, expect, test } from "bun:test";
import {
  bytesToFloat32,
  cosineSimilarity,
  createMemoryCurator,
  estimateTokens,
  float32ToBytes,
  InMemoryStore,
  selectActiveFacts,
} from "../src/index.ts";

describe("@anvil/memory", () => {
  test("resolves explicit supersession and flat timestamp-only contradictions to newest active fact", () => {
    const facts = [
      {
        id: "f_old_explicit",
        userId: "u1",
        bucket: "SAVED_MEMORY" as const,
        entity: "primary_editor",
        statement: "Primary code editor is VS Code.",
        confidence: 0.95,
        validFrom: "2025-01-10T00:00:00.000Z",
        validTo: "2026-09-01T00:00:00.000Z",
        supersededById: "f_new_explicit",
        sourceTurnId: null,
        pinned: false,
      },
      {
        id: "f_new_explicit",
        userId: "u1",
        bucket: "SAVED_MEMORY" as const,
        entity: "primary_editor",
        statement: "Primary code editor is Zed.",
        confidence: 0.96,
        validFrom: "2026-09-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      // Flat timestamp-only contradiction without validTo or transition prose
      {
        id: "f_flat_old",
        userId: "u1",
        bucket: "SAVED_MEMORY" as const,
        entity: "ts_tooling",
        statement: "Uses pnpm workspaces and Vitest.",
        confidence: 0.95,
        validFrom: "2025-06-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
      {
        id: "f_flat_new",
        userId: "u1",
        bucket: "SAVED_MEMORY" as const,
        entity: "ts_tooling",
        statement: "Uses Bun workspaces and bun test.",
        confidence: 0.95,
        validFrom: "2026-10-15T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
      // Low confidence fact must be filtered out
      {
        id: "f_low_conf",
        userId: "u1",
        bucket: "GENERAL_MEMORY" as const,
        entity: "favorite_color",
        statement: "Might prefer teal.",
        confidence: 0.4,
        validFrom: "2026-10-20T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ];

    const active = selectActiveFacts(facts);
    expect(active.map((f) => f.id)).toEqual(["f_flat_new", "f_new_explicit"]);
  });

  test("gates noisy distractor memories (including pinned) with zero leakage on generic prompts", async () => {
    const store = new InMemoryStore();
    const distractors = [
      ["current_project", "Building an open-source Answer Engine named Anvil.", true],
      ["pet", "Has a golden retriever named Pixel.", false],
      ["allergy", "Lactose intolerant.", false],
      ["health_goal", "Rehabbing a left knee meniscus strain.", false],
      ["hobby", "Collects vintage mechanical watches.", false],
      ["beverage", "Drinks pour-over Ethiopian coffee every morning.", false],
      ["company", "Co-founder of a fintech startup in Austin, Texas.", true],
      ["music", "Listens to lo-fi synthwave while working.", false],
      ["book", "Currently reading Designing Data-Intensive Applications.", false],
      ["sport", "Plays weekend bouldering at a local gym.", false],
      ["car", "Drives a silver hatchback.", false],
      ["vacation", "Visited Lisbon in spring 2025.", false],
      ["keyboard", "Uses a split ergonomic mechanical keyboard.", false],
      ["monitor", "Uses a 32-inch 4K IPS display.", false],
      ["podcast", "Subscribes to Oxide and Friends.", false],
    ] as const;

    for (let i = 0; i < distractors.length; i += 1) {
      const [entity, statement, pinned] = distractors[i]!;
      store.insertFact({
        id: `dist_${i}`,
        userId: "u1",
        bucket: pinned ? "SAVED_MEMORY" : "GENERAL_MEMORY",
        entity,
        statement,
        confidence: 0.94,
        validFrom: "2026-09-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned,
      });
    }

    store.insertFact({
      id: "fact_bun",
      userId: "u1",
      bucket: "SAVED_MEMORY",
      entity: "js_runtime",
      statement: "Uses Bun with built-in bun:sqlite; avoids better-sqlite3.",
      confidence: 0.96,
      validFrom: "2026-10-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: true,
    });

    const curator = createMemoryCurator({ store });

    // Generic geography/math/protocol queries must leak zero facts
    const geo = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "What is the capital of Japan and what UTC offset is its standard time zone?",
      mode: "full",
      depth: "none",
    });
    expect(geo.appliedFacts).toHaveLength(0);
    expect(geo.promptBlock).toBe("");

    const math = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "Solve 2x + 7 = 19.",
      mode: "full",
      depth: "none",
    });
    expect(math.appliedFacts).toHaveLength(0);

    // Relevant SQLite query must recall Bun/bun:sqlite without distractors
    const sqlite = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "Show me a minimal script to create a local SQLite table called notes.",
      mode: "full",
      depth: "profile_only",
    });
    expect(sqlite.appliedFacts.map((f) => f.id)).toEqual(["fact_bun"]);
    expect(sqlite.promptBlock).toContain("bun:sqlite");
    expect(sqlite.promptBlock).not.toContain("Pixel");
    expect(sqlite.promptBlock).not.toContain("meniscus");
  });

  test("enforces incognito/read_only modes, episodic threshold >= 0.78, and token budget", async () => {
    const store = new InMemoryStore();
    store.upsertUserProfile({
      userId: "u1",
      customInstructions: "Always use metric units (km, °C).",
      expertiseMap: { typescript: "expert" },
      stylePreferences: {
        conciseness: "terse",
        codeFirst: true,
        tone: "technical",
        units: "metric",
      },
      updatedAt: "2026-11-01T00:00:00.000Z",
    });

    store.insertEpisode({
      id: "epi_match",
      userId: "u1",
      threadId: "thr_old",
      topicTags: ["sqlite", "wal"],
      summary: "Configured WAL mode and busy_timeout=5000ms for the local Anvil database.",
      createdAt: "2026-11-10T00:00:00.000Z",
      embedding: new Float32Array([1, 0, 0]),
    });
    store.insertEpisode({
      id: "epi_same_thread",
      userId: "u1",
      threadId: "thr_cur",
      topicTags: ["sqlite"],
      summary: "Same-thread summary should never be echoed.",
      createdAt: "2026-11-12T00:00:00.000Z",
      embedding: new Float32Array([1, 0, 0]),
    });
    store.insertEpisode({
      id: "epi_below_threshold",
      userId: "u1",
      threadId: "thr_other",
      topicTags: ["cooking"],
      summary: "Discussed sourdough hydration ratios.",
      createdAt: "2026-11-11T00:00:00.000Z",
      embedding: new Float32Array([0.5, 0.86, 0]),
    });

    const curator = createMemoryCurator({
      store,
      embedder: async () => [new Float32Array([0.99, 0.14, 0])],
    });

    // Incognito suppresses everything
    const incognito = await curator.curate({
      userId: "u1",
      threadId: "thr_cur",
      query: "What SQLite pragmas did we settle on?",
      mode: "incognito",
      depth: "full_curated",
    });
    expect(incognito.promptBlock).toBe("");
    expect(incognito.citations).toHaveLength(0);

    // profile_only skips PAST_CONVERSATION episodes
    const profileOnly = await curator.curate({
      userId: "u1",
      threadId: "thr_cur",
      query: "What SQLite pragmas did we settle on?",
      mode: "full",
      depth: "profile_only",
    });
    expect(profileOnly.appliedEpisodes).toHaveLength(0);
    expect(profileOnly.citations.some((c) => c.bucket === "CUSTOM_INSTRUCTIONS")).toBe(true);

    // full_curated includes only cross-thread episode with similarity >= 0.78
    const full = await curator.curate({
      userId: "u1",
      threadId: "thr_cur",
      query: "What SQLite pragmas did we settle on?",
      mode: "full",
      depth: "full_curated",
      tokenBudget: 200,
    });
    expect(full.appliedEpisodes.map((e) => e.id)).toEqual(["epi_match"]);
    expect(estimateTokens(full.promptBlock)).toBeLessThanOrEqual(210);

    // read_only never writes on extractFromTurn
    const readOnlyProposals = await curator.extractFromTurn({
      userId: "u1",
      threadId: "thr_cur",
      turnId: "trn_1",
      userText: "Quick update: I relocated from Chicago to Denver last week.",
      assistantText: "Got it!",
      memoryMode: "read_only",
    });
    expect(readOnlyProposals).toHaveLength(0);
  });

  test("extractFromTurn supersedes contradicting temporal facts and round-trips vector bytes", async () => {
    const store = new InMemoryStore();
    store.insertFact({
      id: "fact_chicago",
      userId: "u1",
      bucket: "SAVED_MEMORY",
      entity: "home_city",
      statement: "Lives in Chicago, Illinois.",
      confidence: 0.94,
      validFrom: "2025-04-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: false,
    });

    const curator = createMemoryCurator({ store });
    const proposals = await curator.extractFromTurn({
      userId: "u1",
      threadId: "thr_1",
      turnId: "trn_move",
      userText: "Quick update: I relocated from Chicago to Denver last week.",
      assistantText: "Welcome to Denver!",
      memoryMode: "full",
      createdAt: "2026-11-29T10:00:00.000Z",
    });

    expect(proposals.some((p) => p.kind === "upsert_fact" && p.entity === "home_city")).toBe(true);

    const oldFact = store.getFact("fact_chicago");
    expect(oldFact?.validTo).toBe("2026-11-29T10:00:00.000Z");
    expect(oldFact?.supersededById).toBeTruthy();

    const active = store.listFacts("u1", { activeOnly: true });
    expect(active).toHaveLength(1);
    expect(active[0]?.statement).toContain("Denver");

    const curated = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "What is the approximate elevation where I live now?",
      mode: "full",
      depth: "full_curated",
    });
    expect(curated.appliedFacts.map((f) => f.statement)).toEqual([
      "Lives in Denver.",
    ]);

    // Vector BLOB round-trip check
    const vec = new Float32Array([0.25, -0.5, 0.75, 0.35]);
    const restored = bytesToFloat32(float32ToBytes(vec));
    expect(cosineSimilarity(vec, restored)).toBeCloseTo(1, 5);
  });

  test("uses decider probabilities with bucket-specific thresholds", async () => {
    const store = new InMemoryStore();
    store.insertFact({
      id: "fact_keep",
      userId: "u1",
      bucket: "SAVED_MEMORY",
      entity: "home_city",
      statement: "Lives in Seattle, Washington.",
      confidence: 0.96,
      validFrom: "2026-08-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: true,
    });
    store.insertFact({
      id: "fact_drop",
      userId: "u1",
      bucket: "GENERAL_MEMORY",
      entity: "pet",
      statement: "Has a golden retriever named Pixel.",
      confidence: 0.9,
      validFrom: "2026-08-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: false,
    });

    const curator = createMemoryCurator({
      store,
      decider: async () => ({
        fact_keep: 0.92,
        fact_drop: 0.72,
      }),
    });

    const result = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "Suggest a day trip from home.",
      mode: "full",
      depth: "full_curated",
    });
    expect(result.appliedFacts.map((f) => f.id)).toEqual(["fact_keep"]);
  });

  test("honors memoryDepth (none skips decider, profile_only scopes to SAVED_MEMORY) and tracks passiveContextHash", async () => {
    const store = new InMemoryStore();
    store.upsertUserProfile({
      userId: "u1",
      customInstructions: "Prefer concise code examples.",
      expertiseMap: {},
      stylePreferences: {
        conciseness: "terse",
        codeFirst: true,
        tone: "direct",
        units: "auto",
      },
      updatedAt: "2026-11-29T00:00:00.000Z",
    });
    store.insertFact({
      id: "saved_fact",
      userId: "u1",
      bucket: "SAVED_MEMORY",
      entity: "python_pkg_mgr",
      statement: "Uses uv for Python environments.",
      confidence: 0.95,
      validFrom: "2026-11-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: false,
    });
    store.insertFact({
      id: "general_fact",
      userId: "u1",
      bucket: "GENERAL_MEMORY",
      entity: "hobby",
      statement: "Collects vintage watches.",
      confidence: 0.9,
      validFrom: "2026-11-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: false,
    });

    const deciderCalls: string[][] = [];
    const curator = createMemoryCurator({
      store,
      decider: async ({ candidates }) => {
        deciderCalls.push(candidates.map((c) => c.id));
        return Object.fromEntries(candidates.map((c) => [c.id, 0.9]));
      },
    });

    // skipFactGating (instant fast-path with depth="none"): skips decider completely, still tracks passiveContextHash
    const noneRes = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "Solve 2x + 7 = 19.",
      mode: "full",
      depth: "none",
      skipFactGating: true,
    });
    expect(deciderCalls).toHaveLength(0);
    expect(noneRes.appliedFacts).toHaveLength(0);
    expect(noneRes.passiveContextHash).toBeTruthy();
    expect(noneRes.passiveContextUnchanged).toBe(false);

    // Passing the same hash detects unchanged passive profile context
    const secondRes = await curator.curate({
      userId: "u1",
      threadId: "thr_1",
      query: "How do I install pytest?",
      mode: "full",
      depth: "profile_only",
      lastPassiveContextHash: noneRes.passiveContextHash,
    });
    expect(secondRes.passiveContextUnchanged).toBe(true);
    // profile_only passes ONLY SAVED_MEMORY to decider, never GENERAL_MEMORY
    expect(deciderCalls).toEqual([["saved_fact"]]);
    expect(secondRes.appliedFacts.map((f) => f.id)).toEqual(["saved_fact"]);
  });

  test("isolates project-scoped facts, episodes, supersession, and merges projectCustomInstructions", async () => {
    const store = new InMemoryStore();
    store.upsertUserProfile({
      userId: "u1",
      customInstructions: "Always be concise.",
      expertiseMap: {},
      stylePreferences: {
        conciseness: "balanced",
        codeFirst: false,
        tone: "neutral",
        units: "auto",
      },
      updatedAt: "2026-11-01T00:00:00.000Z",
    });

    // Global fact, Project A fact, Project B fact sharing the same entity key "db_engine"
    const globalFact = store.upsertFactWithSupersession({
      userId: "u1",
      projectId: null,
      bucket: "SAVED_MEMORY",
      entity: "db_engine",
      statement: "Global database preference is PostgreSQL 17.",
      confidence: 0.95,
      validFrom: "2026-11-01T00:00:00.000Z",
      pinned: false,
    });
    const projAFact = store.upsertFactWithSupersession({
      userId: "u1",
      projectId: "prj_alpha",
      bucket: "SAVED_MEMORY",
      entity: "db_engine",
      statement: "Alpha project uses SQLite in WAL mode.",
      confidence: 0.95,
      validFrom: "2026-11-02T00:00:00.000Z",
      pinned: false,
    });
    const projBFact = store.upsertFactWithSupersession({
      userId: "u1",
      projectId: "prj_beta",
      bucket: "SAVED_MEMORY",
      entity: "db_engine",
      statement: "Beta project uses DuckDB for analytics.",
      confidence: 0.95,
      validFrom: "2026-11-03T00:00:00.000Z",
      pinned: false,
    });

    // Updating Project A's db_engine must NOT supersede global or Project B's fact
    const projAFactUpdated = store.upsertFactWithSupersession({
      userId: "u1",
      projectId: "prj_alpha",
      bucket: "SAVED_MEMORY",
      entity: "db_engine",
      statement: "Alpha project uses SQLite 3.47 with FTS5.",
      confidence: 0.97,
      validFrom: "2026-11-04T00:00:00.000Z",
    });
    expect(projAFactUpdated.supersededIds).toEqual([projAFact.fact.id]);
    expect(store.getFact(globalFact.fact.id)?.validTo).toBeNull();
    expect(store.getFact(projBFact.fact.id)?.validTo).toBeNull();

    // Episodes: global, Project A, Project B
    store.insertEpisode({
      id: "epi_global",
      userId: "u1",
      projectId: null,
      threadId: "thr_global_old",
      topicTags: ["db"],
      summary: "Global discussion on PostgreSQL indexing.",
      createdAt: "2026-11-01T00:00:00.000Z",
      embedding: new Float32Array([1, 0, 0]),
    });
    store.insertEpisode({
      id: "epi_alpha",
      userId: "u1",
      projectId: "prj_alpha",
      threadId: "thr_alpha_old",
      topicTags: ["db"],
      summary: "Alpha discussion on SQLite FTS5 schema.",
      createdAt: "2026-11-02T00:00:00.000Z",
      embedding: new Float32Array([1, 0, 0]),
    });
    store.insertEpisode({
      id: "epi_beta",
      userId: "u1",
      projectId: "prj_beta",
      threadId: "thr_beta_old",
      topicTags: ["db"],
      summary: "Beta discussion on DuckDB parquet partitioning.",
      createdAt: "2026-11-03T00:00:00.000Z",
      embedding: new Float32Array([1, 0, 0]),
    });

    const curator = createMemoryCurator({
      store,
      decider: async ({ candidates }) =>
        Object.fromEntries(candidates.map((c) => [c.id, 0.95])),
      embedder: async () => [new Float32Array([1, 0, 0])],
    });

    // Project Alpha gets global + alpha, NEVER beta, plus projectCustomInstructions citation
    const alphaCurated = await curator.curate({
      userId: "u1",
      projectId: "prj_alpha",
      projectCustomInstructions: "Always format Alpha schemas in SQL.",
      threadId: "thr_alpha_new",
      query: "What database schema should we use?",
      mode: "full",
      depth: "full_curated",
    });
    expect(alphaCurated.appliedFacts.map((f) => f.id).sort()).toEqual(
      [globalFact.fact.id, projAFactUpdated.fact.id].sort(),
    );
    expect(alphaCurated.appliedEpisodes.map((e) => e.id).sort()).toEqual([
      "epi_alpha",
      "epi_global",
    ]);
    expect(alphaCurated.promptBlock).toContain("SQLite 3.47 with FTS5");
    expect(alphaCurated.promptBlock).toContain("PostgreSQL 17");
    expect(alphaCurated.promptBlock).toContain("Always format Alpha schemas in SQL.");
    expect(alphaCurated.promptBlock).not.toContain("DuckDB");
    expect(
      alphaCurated.citations.some(
        (c) =>
          c.bucket === "CUSTOM_INSTRUCTIONS" &&
          c.memoryId === "project:prj_alpha",
      ),
    ).toBe(true);

    // Global thread (projectId: null) gets ONLY global facts & episodes
    const globalCurated = await curator.curate({
      userId: "u1",
      projectId: null,
      threadId: "thr_global_new",
      query: "What database schema should we use?",
      mode: "full",
      depth: "full_curated",
    });
    expect(globalCurated.appliedFacts.map((f) => f.id)).toEqual([
      globalFact.fact.id,
    ]);
    expect(globalCurated.appliedEpisodes.map((e) => e.id)).toEqual([
      "epi_global",
    ]);
    expect(globalCurated.promptBlock).not.toContain("SQLite");
    expect(globalCurated.promptBlock).not.toContain("DuckDB");
  });
});
