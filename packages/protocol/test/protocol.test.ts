import { describe, expect, test } from "bun:test";
import {
  AttemptRecordSchema,
  createDefaultUserProfile,
  CreateMemoryFeedbackRequestSchema,
  CreateTemporalFactRequestSchema,
  DEFAULT_EXPERIMENT_FLAGS,
  ExperimentFlagsSchema,
  isFastPathRoute,
  MemoryCitationSchema,
  MemoryInspectorSnapshotSchema,
  MemoryProposalSchema,
  ModelProfileSchema,
  parseTurnEvent,
  parseTurnEventLine,
  RAW_BASELINE_FLAGS,
  RouteDecisionSchema,
  serializeTurnEvent,
  SkillSummarySchema,
  SourceRecordSchema,
  StartTurnRequestSchema,
  SteerTurnRequestSchema,
  UpdateThreadMemoryModeRequestSchema,
  type RouteDecision,
  type TurnEvent,
} from "../src/index.ts";

const sampleRoute: RouteDecision = {
  taskType: "deep_research",
  effort: "deep",
  answerShape: "structured_guide",
  needsWebSearch: true,
  searchQueries: ["bun sqlite performance 2026", "drizzle bun sqlite benchmark"],
  needsCodeSandbox: false,
  memoryDepth: "full_curated",
  candidateSkillNames: ["deep-research"],
  shouldClarify: false,
};

describe("@anvil/protocol", () => {
  test("round-trips every TurnEvent variant through NDJSON serialization", () => {
    const events: TurnEvent[] = [
      {
        type: "turn/started",
        threadId: "thr_1",
        turnId: "trn_1",
        clientMessageId: "msg_1",
        route: sampleRoute,
      },
      {
        type: "turn/stage",
        threadId: "thr_1",
        turnId: "trn_1",
        stage: "searching",
        detail: "Running 2 queries",
      },
      {
        type: "item/started",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_1",
        role: "work",
        itemKind: "webSearch",
      },
      {
        type: "item/agentMessage/delta",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_2",
        delta: "Bun uses native SQLite [1].",
      },
      {
        type: "item/agentMessage/replace",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_2",
        text: "Bun uses native SQLite [1] with WAL enabled.",
      },
      {
        type: "item/reasoningSummary/delta",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_3",
        summaryIndex: 0,
        delta: "Comparing read throughput",
      },
      {
        type: "item/toolOutput/delta",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_4",
        delta: "exit 0",
      },
      {
        type: "item/artifact/delta",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_5",
        artifactId: "art_1",
        mimeType: "text/html",
        title: "Benchmark Chart",
        delta: "<div>chart</div>",
      },
      {
        type: "item/completed",
        threadId: "thr_1",
        turnId: "trn_1",
        itemId: "itm_2",
      },
      {
        type: "source/registered",
        threadId: "thr_1",
        turnId: "trn_1",
        source: {
          id: 1,
          url: "https://bun.sh/docs/api/sqlite",
          title: "SQLite — Bun Docs",
          domain: "bun.sh",
          snippet: "High-performance built-in SQLite3 driver.",
          extractedChars: 4200,
          kind: "web",
        },
      },
      {
        type: "memory/applied",
        threadId: "thr_1",
        turnId: "trn_1",
        citations: [
          {
            memoryId: "mem_1",
            bucket: "SAVED_MEMORY",
            summary: "User prefers Bun on Windows without native C++ addons",
            confidence: 0.94,
          },
        ],
      },
      {
        type: "attempt/recorded",
        threadId: "thr_1",
        turnId: "trn_1",
        attempt: {
          subsystem: "fetch",
          target: "https://example.com/paywalled",
          outcome: "skipped",
          reason: "HTTP 403 paywall",
          durationMs: 142,
        },
      },
      {
        type: "turn/followups",
        threadId: "thr_1",
        turnId: "trn_1",
        suggestions: ["Compare WAL mode settings", "Show Drizzle migration setup"],
      },
      {
        type: "turn/completed",
        threadId: "thr_1",
        turnId: "trn_1",
        status: "completed",
        usage: {
          inputTokens: 1200,
          outputTokens: 450,
          cachedInputTokens: 600,
          totalTokens: 1650,
          costUsd: 0.0004,
        },
      },
    ];

    for (const event of events) {
      const line = serializeTurnEvent(event);
      expect(parseTurnEventLine(line)).toEqual(event);
    }
  });

  test("rejects illegal boundary inputs", () => {
    expect(() =>
      SourceRecordSchema.parse({
        id: 0,
        url: "https://example.com",
        title: "Zero-based id must fail",
        domain: "example.com",
        snippet: "",
        extractedChars: 10,
        kind: "web",
      }),
    ).toThrow();

    expect(() =>
      MemoryCitationSchema.parse({
        memoryId: "mem_1",
        bucket: "SAVED_MEMORY",
        summary: "Too confident",
        confidence: 1.5,
      }),
    ).toThrow();

    expect(() =>
      RouteDecisionSchema.parse({
        ...sampleRoute,
        searchQueries: ["q1", "q2", "q3", "q4", "q5"],
      }),
    ).toThrow();

    expect(() =>
      ModelProfileSchema.parse({
        id: "test/invalid",
        provider: "test",
        contextWindow: 32_000,
        effectiveContextBudget: 64_000,
        capabilities: {
          nativeReasoning: false,
          strictJsonSchema: false,
          parallelToolCalls: false,
          vision: false,
        },
        calibration: {
          verbosityBias: "balanced",
          needsExplicitOutlineOnDeep: true,
          needsCriticOnDeep: true,
          recommendedTemperature: 0.3,
          maxToolSchemaDepth: 3,
        },
      }),
    ).toThrow();

    expect(() =>
      AttemptRecordSchema.parse({
        subsystem: "search",
        target: "searxng",
        outcome: "failed",
        durationMs: -5,
      }),
    ).toThrow();

    expect(() =>
      parseTurnEvent({
        type: "turn/unknown",
        threadId: "thr_1",
        turnId: "trn_1",
      }),
    ).toThrow();
  });

  test("evaluates fast-path route invariant and flag presets", () => {
    expect(isFastPathRoute(sampleRoute)).toBe(false);
    expect(
      isFastPathRoute({
        ...sampleRoute,
        effort: "instant",
        needsWebSearch: false,
        searchQueries: [],
        needsCodeSandbox: false,
      }),
    ).toBe(true);
    expect(
      isFastPathRoute({
        ...sampleRoute,
        effort: "instant",
        needsWebSearch: true,
        needsCodeSandbox: false,
      }),
    ).toBe(false);

    expect(ExperimentFlagsSchema.parse(DEFAULT_EXPERIMENT_FLAGS)).toEqual(
      DEFAULT_EXPERIMENT_FLAGS,
    );
    expect(Object.values(RAW_BASELINE_FLAGS).every((v) => v === false)).toBe(
      true,
    );
  });

  test("validates M1 API and skill boundary schemas", () => {
    expect(
      SkillSummarySchema.parse({
        name: "code-debug",
        description: "Fix code bugs. Do not use for prose.",
      }),
    ).toEqual({
      name: "code-debug",
      description: "Fix code bugs. Do not use for prose.",
    });

    expect(
      StartTurnRequestSchema.parse({
        input: "  Explain WAL mode  ",
      }).input,
    ).toBe("Explain WAL mode");

    expect(() =>
      StartTurnRequestSchema.parse({
        input: "   ",
      }),
    ).toThrow();

    expect(
      SteerTurnRequestSchema.parse({
        expectedTurnId: "trn_1",
        input: "Use bun:sqlite instead",
      }).expectedTurnId,
    ).toBe("trn_1");
  });

  test("validates M3 memory proposals and Memory Inspector schemas", () => {
    const profile = createDefaultUserProfile("local", "2026-11-29T00:00:00.000Z");
    expect(profile.stylePreferences.units).toBe("auto");

    const factReq = CreateTemporalFactRequestSchema.parse({
      entity: "primary_editor",
      statement: "Primary code editor is Zed.",
    });
    expect(factReq.bucket).toBe("SAVED_MEMORY");
    expect(factReq.confidence).toBe(0.95);

    const proposal = MemoryProposalSchema.parse({
      kind: "upsert_fact",
      bucket: "SAVED_MEMORY",
      entity: "home_city",
      statement: "Lives in Denver, Colorado.",
      confidence: 0.94,
    });
    expect(proposal.kind).toBe("upsert_fact");

    expect(
      UpdateThreadMemoryModeRequestSchema.parse({ memoryMode: "incognito" })
        .memoryMode,
    ).toBe("incognito");

    expect(
      CreateMemoryFeedbackRequestSchema.parse({
        memoryId: "fact_1",
        verdict: "creepy",
      }).verdict,
    ).toBe("creepy");

    const snapshot = MemoryInspectorSnapshotSchema.parse({
      profile,
      facts: [],
      episodes: [],
      feedback: [],
    });
    expect(snapshot.profile.userId).toBe("local");
  });
});
