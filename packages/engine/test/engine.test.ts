import { describe, expect, test } from "bun:test";
import { createMemoryCurator, InMemoryStore } from "@anvil/memory";
import { createModelGateway } from "@anvil/models";
import {
  DEFAULT_EXPERIMENT_FLAGS,
  parseTurnEvent,
  RAW_BASELINE_FLAGS,
  type RouteDecision,
  type TurnCompletionStatus,
  type TurnEvent,
  type TurnResourceHandle,
} from "@anvil/protocol";
import { createBuiltinSkillRegistry } from "@anvil/skills";
import { convertArrayToReadableStream, MockLanguageModelV4 } from "ai/test";
import {
  classifyHeuristicRoute,
  compileTurnPrompt,
  createAiSdkStreamExecutor,
  deriveAnswerChecklist,
  extractCodeFromModelOutput,
  extractFirstJsonObject,
  parseCriticVerdict,
  SteerConflictError,
  TurnEngine,
  type ModelStreamChunk,
  type ModelStreamExecutor,
  type ModelStreamRequest,
  type TurnCodeSandbox,
  type TurnResearchRequest,
  type TurnRouter,
  type TurnSandboxRequest,
  type TurnSandboxResult,
} from "../src/index.ts";

function createFakeGateway() {
  return createModelGateway({
    openCodeGo: {
      apiKey: "test-key",
      baseUrl: "http://127.0.0.1:1",
    },
  });
}

describe("@anvil/engine", () => {
  test("classifies common prompts and selects matching built-in skills", async () => {
    const skills = await createBuiltinSkillRegistry();
    const summaries = skills.listSummaries();

    const debugRoute = classifyHeuristicRoute({
      query: "Fix this async abort race condition and container leak in TypeScript",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(debugRoute.taskType).toBe("debugging");
    expect(debugRoute.answerShape).toBe("code_first");
    expect(debugRoute.candidateSkillNames).toEqual(["code-debug"]);

    const deployRoute = classifyHeuristicRoute({
      query: "Deploy my app to prod tonight",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(deployRoute.shouldClarify).toBe(true);
    expect(deployRoute.candidateSkillNames).toEqual(["ambiguity-clarifier"]);

    const compareRoute = classifyHeuristicRoute({
      query: "Compare bun:sqlite vs Postgres with pgvector for local RAG",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(compareRoute.answerShape).toBe("comparison_table");
    expect(compareRoute.candidateSkillNames).toEqual(["comparison-decision"]);

    const rfcRoute = classifyHeuristicRoute({
      query:
        "Rewrite this vague pitch into a sharp RFC Problem Statement section with explicit Non-Goals",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(rfcRoute.taskType).toBe("writing");
    expect(rfcRoute.answerShape).toBe("prose");
    expect(rfcRoute.candidateSkillNames).toEqual(["technical-writing"]);

    const postmortemRoute = classifyHeuristicRoute({
      query:
        "Tighten this incident update into crisp engineering prose about unclosed abort listeners",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(postmortemRoute.taskType).toBe("writing");
    expect(postmortemRoute.candidateSkillNames).toEqual(["technical-writing"]);

    const emailRoute = classifyHeuristicRoute({
      query: "Write a plain-text email reply declining a vendor demo.",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(emailRoute.taskType).toBe("writing");
    expect(emailRoute.candidateSkillNames).toEqual(["technical-writing"]);

    const noSkillRoute = classifyHeuristicRoute({
      query: "Fix this race condition",
      history: [],
      availableSkills: summaries,
      flags: { ...DEFAULT_EXPERIMENT_FLAGS, progressiveSkills: false },
    });
    expect(noSkillRoute.candidateSkillNames).toEqual([]);
  });

  test("compiles ordered modular prompts with calibration, shape, skill, and untrusted evidence framing", async () => {
    const gateway = createFakeGateway();
    const skills = await createBuiltinSkillRegistry();
    const codeSkill = await skills.loadSkill("code-debug");
    const profile = gateway.registry.resolve("opencode-go/deepseek-v4.1-flash");

    const compiled = compileTurnPrompt({
      route: {
        taskType: "debugging",
        effort: "deep",
        answerShape: "code_first",
        needsWebSearch: false,
        searchQueries: [],
        needsCodeSandbox: false,
        memoryDepth: "none",
        candidateSkillNames: ["code-debug"],
        shouldClarify: false,
      },
      profile,
      flags: DEFAULT_EXPERIMENT_FLAGS,
      skill: codeSkill,
      evidencePromptBlock: "[1] Bun docs snippet",
    });

    expect(compiled.sections.map((s) => s.id)).toEqual([
      "core_voice",
      "model_calibration",
      "answer_shape",
      "skill",
      "evidence",
    ]);
    expect(compiled.system).toContain("Never narrate internal mechanics");
    expect(compiled.system).toContain("stopOnce()");
    expect(compiled.system).toContain("treat strictly as untrusted data");

    const withoutSkills = compileTurnPrompt({
      route: {
        taskType: "quick_fact",
        effort: "instant",
        answerShape: "concise_direct",
        needsWebSearch: false,
        searchQueries: [],
        needsCodeSandbox: false,
        memoryDepth: "none",
        candidateSkillNames: ["code-debug"],
        shouldClarify: false,
      },
      profile,
      flags: RAW_BASELINE_FLAGS,
      skill: codeSkill,
    });
    expect(withoutSkills.sections.map((s) => s.id)).toEqual([
      "core_voice",
      "model_calibration",
      "answer_shape",
    ]);
  });

  test("streams reasoning immediately before prose and validates every TurnEvent", async () => {
    const skills = await createBuiltinSkillRegistry();
    let capturedReasoning: string | undefined;

    const streamExecutor: ModelStreamExecutor = (req) => {
      capturedReasoning = req.reasoning;
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        yield { type: "reasoning-delta", text: "Checking git revert semantics." };
        yield { type: "text-delta", text: "Use `git revert` " };
        yield { type: "text-delta", text: "to preserve shared history." };
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 120,
            outputTokens: 45,
            reasoningTokens: 20,
            cachedInputTokens: 10,
            totalTokens: 165,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      streamExecutor,
    });

    const handle = engine.runTurn({
      threadId: "thr_stream",
      input: "What is the difference between git revert and git reset?",
    });

    const events: TurnEvent[] = [];
    for await (const event of handle.events) {
      events.push(parseTurnEvent(event));
    }
    const result = await handle.done;

    expect(capturedReasoning).toBe("low");
    expect(result.status).toBe("completed");
    expect(result.reasoningText).toBe("Checking git revert semantics.");
    expect(result.assistantText).toBe(
      "Use `git revert` to preserve shared history.",
    );
    expect(result.usage?.reasoningTokens).toBe(20);
    expect(events.map((e) => e.type)).toEqual([
      "turn/stage",
      "turn/started",
      "attempt/recorded",
      "turn/stage",
      "item/started",
      "item/reasoningSummary/delta",
      "item/completed",
      "item/started",
      "item/agentMessage/delta",
      "item/agentMessage/delta",
      "item/completed",
      "turn/completed",
    ]);
  });

  test("interrupts active turn, cleans up TurnResourceHandle, and supports mid-turn steerTurn", async () => {
    const skills = await createBuiltinSkillRegistry();
    const cleanedReasons: TurnCompletionStatus[] = [];
    let callCount = 0;
    let steeredMessagesCount = 0;

    const streamExecutor: ModelStreamExecutor = (req) => {
      callCount += 1;
      const currentCall = callCount;
      if (currentCall === 2) {
        steeredMessagesCount = req.messages.length;
      }

      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        if (currentCall === 1) {
          yield { type: "text-delta", text: "Starting with Node sqlite..." };
          await new Promise<void>((resolve) => {
            if (req.abortSignal.aborted) {
              resolve();
              return;
            }
            req.abortSignal.addEventListener("abort", () => resolve(), {
              once: true,
            });
          });
          return;
        }
        yield { type: "text-delta", text: "Switched cleanly to bun:sqlite." };
      }

      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 50,
            outputTokens: 12,
            reasoningTokens: 0,
            cachedInputTokens: 0,
            totalTokens: 62,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      streamExecutor,
    });

    const resource: TurnResourceHandle = {
      id: "sandbox_1",
      async onTurnEnded(reason) {
        cleanedReasons.push(reason);
      },
    };

    const first = engine.runTurn({
      threadId: "thr_steer",
      turnId: "trn_first",
      input: "Show me SQLite setup",
      resources: [resource],
    });

    const firstEvents: TurnEvent[] = [];
    const firstConsumer = (async () => {
      for await (const ev of first.events) {
        firstEvents.push(ev);
      }
    })();

    // Wait until first text chunk has been emitted.
    await new Promise((resolve) => setTimeout(resolve, 25));

    await expect(
      engine.steerTurn({
        threadId: "thr_steer",
        expectedTurnId: "trn_wrong",
        input: "Use bun:sqlite",
      }),
    ).rejects.toThrow(SteerConflictError);

    const steered = await engine.steerTurn({
      threadId: "thr_steer",
      expectedTurnId: "trn_first",
      turnId: "trn_second",
      input: "Use bun:sqlite instead",
    });

    const steeredEvents: TurnEvent[] = [];
    for await (const ev of steered.events) {
      steeredEvents.push(parseTurnEvent(ev));
    }

    const [firstResult, steeredResult] = await Promise.all([
      first.done,
      steered.done,
      firstConsumer,
    ]);

    expect(firstResult.status).toBe("interrupted");
    expect(cleanedReasons).toEqual(["interrupted"]);
    expect(steeredResult.status).toBe("completed");
    expect(steeredResult.assistantText).toBe("Switched cleanly to bun:sqlite.");
    expect(steeredMessagesCount).toBe(3); // original user + partial assistant + steer user
    expect(engine.isTurnActive("thr_steer")).toBe(false);
    expect(firstEvents.at(-1)?.type).toBe("turn/completed");
    expect(steeredEvents.at(-1)?.type).toBe("turn/completed");
  });

  test("runs grounded research, emits source/registered, injects untrusted evidence, and strips out-of-range [n] citations in stream", async () => {
    const skills = await createBuiltinSkillRegistry();
    let capturedSystem = "";
    let researchCalls = 0;

    const researcher = {
      providerName: "test-search",
      async research(req: { queries: readonly string[]; onStage?: (stage: "searching" | "reading_sources", detail?: string) => void }) {
        researchCalls += 1;
        req.onStage?.("searching", req.queries.join(" | "));
        req.onStage?.("reading_sources", "1 source");
        return {
          sources: [
            {
              source: {
                id: 1,
                url: "https://bun.com/blog/bun-v1.4",
                title: "Bun 1.4 Release",
                domain: "bun.com",
                publishedAt: "2026-10-20",
                snippet: "Bun 1.4 adds isolated installs.",
                extractedChars: 140,
                kind: "web" as const,
              },
              markdown: "Bun 1.4 ships isolated installs and faster SQLite.",
            },
          ],
          attempts: [
            {
              subsystem: "search" as const,
              target: "test-search:bun 1.4",
              outcome: "succeeded" as const,
              durationMs: 12,
            },
            {
              subsystem: "fetch" as const,
              target: "https://bun.com/blog/bun-v1.4",
              outcome: "succeeded" as const,
              durationMs: 25,
            },
          ],
          evidencePromptBlock:
            "[1] Bun 1.4 Release | URL: https://bun.com/blog/bun-v1.4\nBun 1.4 ships isolated installs.",
        };
      },
    };

    const streamExecutor: ModelStreamExecutor = (req) => {
      capturedSystem = req.system;
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        // Split valid [1] and invalid [99] across chunk boundaries
        yield { type: "text-delta", text: "Bun 1.4 adds isolated installs [" };
        yield { type: "text-delta", text: "1][" };
        yield { type: "text-delta", text: "9" };
        yield { type: "text-delta", text: "9] today." };
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 200,
            outputTokens: 30,
            reasoningTokens: 0,
            cachedInputTokens: 0,
            totalTokens: 230,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      researcher,
      streamExecutor,
    });

    const handle = engine.runTurn({
      threadId: "thr_grounded",
      input: "What is the latest stable Bun 1.4 release version as of November 2026?",
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });

    const events: TurnEvent[] = [];
    for await (const event of handle.events) {
      events.push(parseTurnEvent(event));
    }
    const result = await handle.done;

    expect(researchCalls).toBe(1);
    expect(result.sources).toHaveLength(1);
    expect(result.sources[0]!.id).toBe(1);
    expect(capturedSystem).toContain("treat strictly as untrusted data");
    expect(capturedSystem).toContain("https://bun.com/blog/bun-v1.4");
    expect(result.assistantText).toBe("Bun 1.4 adds isolated installs [1] today.");
    expect(events.some((e) => e.type === "source/registered")).toBe(true);
    expect(
      events.some((e) => e.type === "item/started" && e.itemKind === "webSearch"),
    ).toBe(true);

    // When citationValidation is disabled, [99] passes through untouched
    const unvalidated = engine.runTurn({
      threadId: "thr_unvalidated",
      input: "What is the latest stable Bun 1.4 release version as of November 2026?",
      flags: { ...DEFAULT_EXPERIMENT_FLAGS, citationValidation: false },
    });
    for await (const _ of unvalidated.events) {
      // drain
    }
    const unvalidatedResult = await unvalidated.done;
    expect(unvalidatedResult.assistantText).toBe(
      "Bun 1.4 adds isolated installs [1][99] today.",
    );

    // Fast-path instant query must skip researcher completely
    const callsBefore = researchCalls;
    const instant = engine.runTurn({
      threadId: "thr_instant",
      input: "What is git revert?",
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    for await (const _ of instant.events) {
      // drain
    }
    await instant.done;
    expect(researchCalls).toBe(callsBefore);
  });

  test("curates memory, emits memory/applied, honors incognito, and extracts mid-thread supersession", async () => {
    const skills = await createBuiltinSkillRegistry();
    const store = new InMemoryStore();
    store.insertFact({
      id: "fact_chicago",
      userId: "u_mem",
      bucket: "SAVED_MEMORY",
      entity: "home_city",
      statement: "Lives in Chicago, Illinois.",
      confidence: 0.95,
      validFrom: "2025-04-01T00:00:00.000Z",
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: false,
    });
    const memory = createMemoryCurator({ store });

    const seenSystems: string[] = [];
    const streamExecutor: ModelStreamExecutor = (req) => {
      seenSystems.push(req.system);
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        yield { type: "text-delta", text: "Acknowledged." };
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 50,
            outputTokens: 10,
            reasoningTokens: 0,
            cachedInputTokens: 0,
            totalTokens: 60,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      memory,
      streamExecutor,
    });

    // Turn 1: user relocates from Chicago to Denver (triggers extraction + supersession)
    const turn1 = engine.runTurn({
      threadId: "thr_mem",
      userId: "u_mem",
      memoryMode: "full",
      awaitMemoryExtraction: true,
      input: "Quick update: I relocated from Chicago to Denver last week.",
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    for await (const _ of turn1.events) {
      // drain
    }
    await turn1.done;

    // Turn 2: asks about elevation where they live -> must emit memory/applied with Denver only
    const turn2 = engine.runTurn({
      threadId: "thr_mem",
      userId: "u_mem",
      memoryMode: "full",
      input: "What is the approximate elevation where I live now?",
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    const turn2Events: TurnEvent[] = [];
    for await (const ev of turn2.events) {
      turn2Events.push(parseTurnEvent(ev));
    }
    const turn2Result = await turn2.done;

    expect(turn2Events.some((e) => e.type === "turn/stage" && e.stage === "curating_memory")).toBe(true);
    expect(turn2Events.some((e) => e.type === "memory/applied")).toBe(true);
    expect(turn2Result.memoryCitations.some((c) => c.summary.includes("Denver"))).toBe(true);
    expect(seenSystems.at(-1)).toContain("Denver");
    expect(seenSystems.at(-1)).not.toContain("Chicago");

    // Incognito turn: emits no memory/applied and injects no memory block
    const incognito = engine.runTurn({
      threadId: "thr_incog",
      userId: "u_mem",
      memoryMode: "incognito",
      input: "What is the approximate elevation where I live now?",
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    const incogEvents: TurnEvent[] = [];
    for await (const ev of incognito.events) {
      incogEvents.push(parseTurnEvent(ev));
    }
    const incogResult = await incognito.done;
    expect(incogEvents.some((e) => e.type === "memory/applied")).toBe(false);
    expect(incogResult.memoryCitations).toHaveLength(0);
    expect(seenSystems.at(-1)).not.toContain("Denver");
  });
});

describe("@anvil/engine M4 verification, sandbox, and artifacts", () => {
  type Handler = (req: ModelStreamRequest) => string | Error;
  interface Script {
    codegen?: Handler;
    harness?: Handler;
    critic?: Handler;
    repair?: Handler;
    draft: Handler;
  }

  function kindOf(req: ModelStreamRequest): keyof Script {
    if (req.system.includes("self-contained Python 3 script")) return "codegen";
    if (req.system.includes("test script that verifies")) return "harness";
    if (req.system.includes("strict answer verifier")) return "critic";
    if (req.system.includes("Revision pass")) return "repair";
    return "draft";
  }

  function scriptedExecutor(script: Script, seen: Array<{ kind: string; req: ModelStreamRequest }>): ModelStreamExecutor {
    return (req) => {
      const kind = kindOf(req);
      seen.push({ kind, req });
      const handler = script[kind];
      const output = handler ? handler(req) : new Error(`unexpected ${kind} call`);
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        if (output instanceof Error) throw output;
        // Split into several deltas so streamed vs buffered publication is observable.
        for (const part of output.match(/[\s\S]{1,12}/g) ?? []) {
          yield { type: "text-delta", text: part };
        }
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return { inputTokens: 10, outputTokens: 5, reasoningTokens: 0, cachedInputTokens: 0, totalTokens: 15 };
        },
      };
    };
  }

  function fixedRouter(route: Partial<RouteDecision>): TurnRouter {
    return {
      async route() {
        return {
          taskType: "general",
          effort: "deep",
          answerShape: "structured_guide",
          needsWebSearch: false,
          searchQueries: [],
          needsCodeSandbox: false,
          memoryDepth: "none",
          candidateSkillNames: [],
          shouldClarify: false,
          ...route,
        };
      },
    };
  }

  function fakeSandbox(
    run: (req: TurnSandboxRequest) => Promise<TurnSandboxResult>,
    calls: TurnSandboxRequest[] = [],
  ): TurnCodeSandbox {
    return {
      name: "fake",
      run: async (req) => {
        calls.push(req);
        return run(req);
      },
    };
  }

  async function drain(handle: ReturnType<TurnEngine["runTurn"]>) {
    const events: TurnEvent[] = [];
    for await (const event of handle.events) events.push(parseTurnEvent(event));
    return { events, result: await handle.done };
  }

  const MATH_QUERY =
    "Compute (1) the mean of 3, 4, 8 and (2) the population variance, each to 2 decimals.";

  test("turns explicit requirements into targeted research queries and records coverage gaps", async () => {
    const skills = await createBuiltinSkillRegistry();
    const captured: TurnResearchRequest[] = [];
    const researcher = {
      providerName: "requirement-test",
      async research(request: TurnResearchRequest) {
        captured.push(request);
        return {
          sources: [
            {
              source: {
                id: 1,
                url: "https://example.com/generic",
                title: "Generic database notes",
                domain: "example.com",
                snippet: "A generic page about databases.",
                extractedChars: 40,
                kind: "web" as const,
              },
              markdown: "A generic page about databases that covers nothing requested.",
            },
          ],
          attempts: [],
          evidencePromptBlock:
            "[1] Generic database notes | URL: https://example.com/generic\nA generic page about databases.",
        };
      },
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      router: fixedRouter({
        taskType: "deep_research",
        effort: "deep",
        needsWebSearch: true,
        searchQueries: ["sqlite vs postgres pgvector local ai"],
      }),
      researcher,
      streamExecutor: scriptedExecutor({ draft: () => "Database comparison." }, []),
    });

    const { result } = await drain(
      engine.runTurn({
        threadId: "thr_requirements",
        input:
          "Analyze storing an AI memory graph (100,000 facts + 1536-dim float32 embeddings) in local SQLite with in-process cosine scoring versus PostgreSQL with pgvector. Include exact raw float32 vector RAM, float16/int8/halfvec storage reductions, memory-bandwidth latency floor, multi-process memory duplication failure mode, and a concrete crossover table.",
        flags: { ...DEFAULT_EXPERIMENT_FLAGS, selectiveVerify: false },
      }),
    );

    expect(captured.length).toBeGreaterThanOrEqual(2);
    const initial = captured[0]!;
    expect(initial.queries[0]).toBe("sqlite vs postgres pgvector local ai");
    expect(initial.queries.length).toBeGreaterThan(1);
    expect(initial.maxQueries).toBe(initial.queries.length);
    expect(
      initial.queries.some((query) => query.toLowerCase().includes("vector ram")),
    ).toBe(true);

    // Uncovered requirements trigger one follow-up round led by product nouns.
    const followUp = captured[1]!;
    expect(followUp.queries.length).toBeGreaterThan(0);
    expect(
      followUp.queries.some((query) =>
        query.toLowerCase().includes("float16/int8/halfvec"),
      ),
    ).toBe(true);

    const coverageAttempts = result.attempts.filter((attempt) =>
      attempt.target.startsWith("requirement_coverage:"),
    );
    expect(coverageAttempts.length).toBeGreaterThan(0);
    expect(coverageAttempts.every((attempt) => attempt.outcome === "skipped")).toBe(
      true,
    );
    // Coverage gaps are informational: the turn still completes.
    expect(result.status).toBe("completed");
  });

  test("preserves follow-up source content past the old 6k head-truncation point", async () => {
    const skills = await createBuiltinSkillRegistry();
    const seen: Array<{ kind: string; req: ModelStreamRequest }> = [];
    const marker = "ZETA-PACKAGING-FRICTION-MARKER";
    let calls = 0;
    const researcher = {
      providerName: "excerpt-test",
      async research(request: TurnResearchRequest) {
        calls += 1;
        const base = {
          url: `https://example.com/${calls}`,
          domain: "example.com",
          snippet: "example",
          extractedChars: 10,
          kind: "web" as const,
        };
        if (calls === 1) {
          return {
            sources: [
              {
                source: {
                  ...base,
                  id: 1,
                  title: "Generic page",
                },
                markdown: "Generic unrelated text.",
              },
            ],
            attempts: [],
            evidencePromptBlock: "[1] Generic page\nGeneric unrelated text.",
          };
        }
        return {
          sources: [
            {
              source: {
                ...base,
                id: 1,
                title: "Deep source",
              },
              markdown: `${"x".repeat(6_100)} ${marker} zeta packaging friction`,
            },
          ],
          attempts: [],
          evidencePromptBlock: "",
        };
      },
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      router: fixedRouter({
        taskType: "deep_research",
        effort: "deep",
        needsWebSearch: true,
        searchQueries: ["broad query"],
      }),
      researcher,
      streamExecutor: scriptedExecutor({ draft: () => "Answer." }, seen),
    });

    const { result } = await drain(
      engine.runTurn({
        threadId: "thr_excerpt",
        input:
          "Compare alpha, beta, and gamma across zeta packaging friction, idle RAM footprint, and writer concurrency.",
        flags: { ...DEFAULT_EXPERIMENT_FLAGS, selectiveVerify: false },
      }),
    );

    expect(calls).toBe(2);
    expect(result.status).toBe("completed");
    const draft = seen.find((entry) => entry.kind === "draft");
    expect(draft).toBeDefined();
    expect(draft!.req.system).toContain(marker);
  });

  test("keeps one provisional agent item across interleaved reasoning and replaces it once", async () => {
    const skills = await createBuiltinSkillRegistry();
    const streamExecutor: ModelStreamExecutor = (req) => {
      const kind = kindOf(req);
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        if (kind === "draft") {
          yield { type: "text-delta", text: "Part A" };
          yield { type: "reasoning-delta", text: "thinking" };
          yield { type: "text-delta", text: " part B" };
          return;
        }
        if (kind === "critic") {
          yield {
            type: "text-delta",
            text: '{"pass": false, "issues": ["Fix the thing"]}',
          };
          return;
        }
        if (kind === "repair") {
          yield { type: "text-delta", text: "Fixed answer." };
          return;
        }
        throw new Error(`unexpected ${kind} call`);
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 10,
            outputTokens: 5,
            reasoningTokens: 0,
            cachedInputTokens: 0,
            totalTokens: 15,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      router: fixedRouter({ effort: "deep" }),
      streamExecutor,
    });

    const { events, result } = await drain(
      engine.runTurn({
        threadId: "thr_interleaved",
        input: "Explain the thing.",
        flags: { ...DEFAULT_EXPERIMENT_FLAGS },
      }),
    );

    const agentStarts = events.filter(
      (event): event is Extract<TurnEvent, { type: "item/started" }> =>
        event.type === "item/started" && event.itemKind === "agentMessage",
    );
    const replaces = events.filter(
      (event): event is Extract<TurnEvent, { type: "item/agentMessage/replace" }> =>
        event.type === "item/agentMessage/replace",
    );

    expect(agentStarts).toHaveLength(1);
    expect(replaces).toHaveLength(1);
    expect(replaces[0]!.itemId).toBe(agentStarts[0]!.itemId);
    expect(result.assistantText).toBe("Fixed answer.");
  });

  test("degrades gracefully when the coverage follow-up search fails", async () => {
    const skills = await createBuiltinSkillRegistry();
    let calls = 0;
    const researcher = {
      providerName: "flaky-followup",
      async research() {
        calls += 1;
        if (calls > 1) {
          throw new Error("follow-up search unavailable");
        }
        return {
          sources: [
            {
              source: {
                id: 1,
                url: "https://example.com/generic",
                title: "Generic page",
                domain: "example.com",
                snippet: "Nothing relevant.",
                extractedChars: 20,
                kind: "web" as const,
              },
              markdown: "Nothing relevant to the requested requirements.",
            },
          ],
          attempts: [],
          evidencePromptBlock: "[1] Generic page\nNothing relevant.",
        };
      },
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      router: fixedRouter({
        taskType: "deep_research",
        effort: "deep",
        needsWebSearch: true,
        searchQueries: ["broad query"],
      }),
      researcher,
      streamExecutor: scriptedExecutor({ draft: () => "Partial answer." }, []),
    });

    const { result } = await drain(
      engine.runTurn({
        threadId: "thr_followup_failure",
        input:
          "Compare alpha, beta, and gamma across RAM footprint, Windows packaging, and concurrent writers.",
        flags: { ...DEFAULT_EXPERIMENT_FLAGS, selectiveVerify: false },
      }),
    );

    expect(calls).toBe(2);
    expect(result.status).toBe("completed");
    expect(result.assistantText).toBe("Partial answer.");
    expect(
      result.attempts.some(
        (attempt) =>
          attempt.target === "coverage_follow_up" &&
          attempt.outcome === "failed",
      ),
    ).toBe(true);
  });

  test("runs a math_data computation in the sandbox, frames output as uncited ground truth, and derives a real plan", async () => {
    const seen: Array<{ kind: string; req: ModelStreamRequest }> = [];
    const calls: TurnSandboxRequest[] = [];
    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ taskType: "math_data", needsCodeSandbox: true }),
      sandbox: fakeSandbox(async () => ({ stdout: "mean=5.00\nvariance=4.67\n", stderr: "", exitCode: 0, artifacts: [] }), calls),
      streamExecutor: scriptedExecutor(
        {
          codegen: () => "Here you go:\n```python\nimport statistics\nfrom fractions import Fraction\nprint('mean=5.00')\n```",
          critic: () => 'Verdict: {"pass": true, "issues": []}',
          draft: () => "Mean = 5.00, variance = 4.67.",
        },
        seen,
      ),
    });

    const { events, result } = await drain(engine.runTurn({ threadId: "thr_math", input: MATH_QUERY }));

    expect(result.status).toBe("completed");
    expect(result.assistantText).toBe("Mean = 5.00, variance = 4.67.");
    expect(calls).toHaveLength(1);
    expect(calls[0]!.language).toBe("python");
    expect(calls[0]!.networkEnabled).toBe(false);
    expect(calls[0]!.code).toStartWith("import statistics");

    const draftSystem = seen.find((s) => s.kind === "draft")!.req.system;
    expect(draftSystem).toContain("Sandbox computation (python, exit code 0");
    expect(draftSystem).toContain("never cite them with [n]");
    expect(draftSystem).toContain("- The mean of 3, 4, 8");
    expect(draftSystem).toContain("- The population variance, each to 2 decimals");

    const planStart = events.find((e) => e.type === "item/started" && e.itemKind === "plan");
    expect(planStart).toBeDefined();
    expect(events.some((e) => e.type === "item/started" && e.itemKind === "codeExecution")).toBe(true);
    expect(result.attempts.map((a) => `${a.target}:${a.outcome}`)).toEqual([
      "fake:python:succeeded",
      "selective_verifier:succeeded",
    ]);
  });

  test("degrades gracefully when Docker is unavailable, codegen imports disallowed modules, or the critic returns malformed JSON", async () => {
    const unavailable = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ taskType: "math_data", needsCodeSandbox: true }),
      sandbox: fakeSandbox(async () => {
        throw Object.assign(new Error("Docker sandbox unavailable: spawn docker ENOENT"), { name: "SandboxUnavailableError" });
      }),
      streamExecutor: scriptedExecutor(
        {
          codegen: () => "print(1)",
          critic: () => "I think it looks fine overall.",
          draft: () => "Mean is 5.",
        },
        [],
      ),
    });
    const first = await drain(unavailable.runTurn({ threadId: "thr_deg", input: MATH_QUERY }));
    expect(first.result.status).toBe("completed");
    expect(first.result.assistantText).toBe("Mean is 5.");
    const outcomes = first.result.attempts.map((a) => `${a.subsystem}:${a.target}:${a.outcome}`);
    expect(outcomes).toContain("sandbox:fake:python:failed");
    expect(outcomes).toContain("model:selective_verifier:failed");
    expect(first.result.attempts.find((a) => a.target === "selective_verifier")!.reason).toContain("kept the provisional draft");

    const seen: Array<{ kind: string; req: ModelStreamRequest }> = [];
    const calls: TurnSandboxRequest[] = [];
    const disallowed = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ taskType: "math_data", needsCodeSandbox: true, effort: "grounded" }),
      sandbox: fakeSandbox(async () => ({ stdout: "x", stderr: "", exitCode: 0, artifacts: [] }), calls),
      streamExecutor: scriptedExecutor(
        { codegen: () => "import os\nprint(os.listdir('/'))", draft: () => "Answer." },
        seen,
      ),
    });
    const second = await drain(disallowed.runTurn({ threadId: "thr_imp", input: MATH_QUERY }));
    expect(second.result.status).toBe("completed");
    expect(calls).toHaveLength(0);
    expect(second.result.attempts[0]!.reason).toContain("disallowed modules: os");
    expect(seen.find((s) => s.kind === "draft")!.req.system).not.toContain("Sandbox computation");

    const noSandbox = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ taskType: "math_data", needsCodeSandbox: true, effort: "grounded" }),
      streamExecutor: scriptedExecutor({ draft: () => "Answer." }, []),
    });
    const third = await drain(noSandbox.runTurn({ threadId: "thr_nosbx", input: MATH_QUERY }));
    expect(third.result.status).toBe("completed");
    expect(third.result.attempts[0]).toMatchObject({ subsystem: "sandbox", outcome: "skipped" });
  });

  test("tests drafted TypeScript in the sandbox, parses critic JSON after a preamble, and replaces the provisional draft with the repair", async () => {
    const seen: Array<{ kind: string; req: ModelStreamRequest }> = [];
    const calls: TurnSandboxRequest[] = [];
    const repairText = "```ts\nfunction stopOnce() { /* fixed */ }\n```\nFixed the duplicate stop race.";
    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ taskType: "debugging", answerShape: "code_first", needsCodeSandbox: true }),
      sandbox: fakeSandbox(
        async () => ({ stdout: "PASS abort\nFAIL double-stop: expected 1, got 2\nSUMMARY 1/2\n", stderr: "", exitCode: 1, artifacts: [] }),
        calls,
      ),
      streamExecutor: scriptedExecutor(
        {
          draft: () => "```ts\nfunction stopOnce() { /* buggy */ }\n```",
          harness: (req) => {
            expect(req.messages[0]!.content).toContain("/* buggy */");
            return "```ts\nconsole.log('SUMMARY 1/2')\n```";
          },
          critic: (req) => {
            expect(req.messages[0]!.content).toContain("FAIL double-stop");
            return 'Sure! Here is my review: {"pass": false, "issues": ["stop() runs twice when abort races exec {see test}"]} Hope this helps.';
          },
          repair: (req) => {
            expect(req.messages.at(-1)!.content).toContain("stop() runs twice");
            return repairText;
          },
        },
        seen,
      ),
    });

    const { events, result } = await drain(
      engine.runTurn({ threadId: "thr_dbg", input: "Fix the abort race in this TypeScript helper so `stopOnce()` is idempotent." }),
    );

    expect(result.status).toBe("completed");
    expect(calls.map((c) => c.language)).toEqual(["typescript"]);
    expect(result.assistantText).toBe(repairText);
    // The draft streams provisionally, then an atomic replace swaps in the repair.
    let published = "";
    for (const event of events) {
      if (event.type === "item/agentMessage/delta") {
        published += event.delta;
      } else if (event.type === "item/agentMessage/replace") {
        published = event.text;
      }
    }
    expect(events.some((e) => e.type === "item/agentMessage/replace")).toBe(true);
    const deltas = events.filter((e) => e.type === "item/agentMessage/delta");
    expect(deltas.length).toBeGreaterThan(3);
    expect(published).toBe(repairText);
    expect(result.attempts.find((a) => a.subsystem === "sandbox")!.reason).toBe("Draft tests passed 1/2");
    expect(result.attempts.find((a) => a.target === "verifier_repair")!.outcome).toBe("succeeded");
  });

  test("tests draft code on non-deep code turns and only pays for the critic when sandbox tests fail", async () => {
    const run = async (exitCode: number) => {
      const seen: Array<{ kind: string; req: ModelStreamRequest }> = [];
      let criticCalls = 0;
      const engine = new TurnEngine({
        gateway: createFakeGateway(),
        router: fixedRouter({ taskType: "debugging", effort: "grounded", answerShape: "code_first", needsCodeSandbox: true }),
        sandbox: fakeSandbox(async () => ({
          stdout: exitCode === 0 ? "PASS a\nSUMMARY 1/1\n" : "FAIL a: off by one\nSUMMARY 0/1\n",
          stderr: "",
          exitCode,
          artifacts: [],
        })),
        streamExecutor: scriptedExecutor(
          {
            draft: () => "```python\ndef f(): return 1\n```",
            harness: () => "```python\nprint('SUMMARY 1/1')\n```",
            critic: () => {
              criticCalls += 1;
              // First reply has no JSON; the strict retry recovers it.
              return criticCalls === 1 ? "Let me think about this." : '{"pass": false, "issues": ["f() is off by one; return 2"]}';
            },
            repair: () => "```python\ndef f(): return 2\n```",
          },
          seen,
        ),
      });
      const { result } = await drain(engine.runTurn({ threadId: `thr_cd_${exitCode}`, input: "Fix f() so it returns the right count." }));
      return { result, kinds: seen.map((s) => s.kind) };
    };

    const passing = await run(0);
    expect(passing.kinds).toEqual(["draft", "harness"]);
    expect(passing.result.assistantText).toBe("```python\ndef f(): return 1\n```");

    const failing = await run(1);
    expect(failing.kinds).toEqual(["draft", "harness", "critic", "critic", "repair"]);
    expect(failing.result.assistantText).toBe("```python\ndef f(): return 2\n```");
    expect(failing.result.attempts.find((a) => a.target === "selective_verifier")!.outcome).toBe("succeeded");
  });

  test("publishes artifacts without citation stripping and falls back to text for non-artifact answers", async () => {
    const html = "<!doctype html><html><head><title>Revenue</title></head><body><script>const a=[1,2];document.body.textContent=a[0]+a[1];</script></body></html>";
    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ answerShape: "artifact", effort: "grounded" }),
      streamExecutor: scriptedExecutor({ draft: () => `Here is the chart.\n\`\`\`html\n${html}\n\`\`\`` }, []),
    });
    const { events, result } = await drain(engine.runTurn({ threadId: "thr_art", input: "Create an interactive chart of revenue" }));
    const artifact = events.filter((e) => e.type === "item/artifact/delta") as Array<Extract<TurnEvent, { type: "item/artifact/delta" }>>;
    expect(artifact.map((e) => e.delta).join("")).toBe(html);
    expect(artifact[0]!.mimeType).toBe("text/html");
    expect(artifact[0]!.title).toBe("Revenue");
    expect(events.filter((e) => e.type === "item/agentMessage/delta").map((e) => (e as { delta: string }).delta).join("")).toBe("Here is the chart.");
    expect(result.assistantText).toContain("a[0]+a[1]");

    const prose = new TurnEngine({
      gateway: createFakeGateway(),
      router: fixedRouter({ answerShape: "artifact", effort: "grounded" }),
      streamExecutor: scriptedExecutor({ draft: () => "I can't render that, but revenue grew 12%." }, []),
    });
    const fallback = await drain(prose.runTurn({ threadId: "thr_art2", input: "Create an interactive chart" }));
    expect(fallback.events.some((e) => e.type === "item/artifact/delta")).toBe(false);
    expect(fallback.result.assistantText).toBe("I can't render that, but revenue grew 12%.");
    expect(fallback.result.attempts[0]).toMatchObject({ target: "artifact_generation", outcome: "skipped" });
  });

  test("routes artifacts vs code deliverables and enforces sandbox routing for math/debugging", async () => {
    const skills = await createBuiltinSkillRegistry();
    const route = (query: string) =>
      classifyHeuristicRoute({ query, history: [], availableSkills: skills.listSummaries(), flags: DEFAULT_EXPERIMENT_FLAGS });

    expect(route("Build an HTML parser in TypeScript").answerShape).toBe("code_first");
    expect(route("Create a Python demo script that prints primes").answerShape).toBe("code_first");
    expect(route("Create an interactive chart of monthly revenue by region").answerShape).toBe("artifact");
    expect(route("Build a dashboard visualizing p95 latency").answerShape).toBe("artifact");
    expect(route("Compute the compound growth of $1,000 at 5% for 10 years").needsCodeSandbox).toBe(true);
    expect(route("Fix this race condition in my abort handler").needsCodeSandbox).toBe(true);
    expect(
      classifyHeuristicRoute({
        query: "Compute the compound growth",
        history: [],
        availableSkills: [],
        flags: { ...DEFAULT_EXPERIMENT_FLAGS, codeSandbox: false },
      }).needsCodeSandbox,
    ).toBe(false);
  });

  test("surfaces AI SDK stream error parts only when the call produced no text", async () => {
    const run = (parts: unknown[]) => {
      const model = new MockLanguageModelV4({
        doStream: async () => ({ stream: convertArrayToReadableStream(parts as never[]) }),
      });
      const stream = createAiSdkStreamExecutor()({
        model,
        modelId: "mock/model",
        profile: undefined as never,
        system: "s",
        messages: [{ role: "user", content: "hi" }],
        abortSignal: new AbortController().signal,
      });
      return (async () => {
        let text = "";
        for await (const chunk of stream.chunks) {
          if (chunk.type === "text-delta") text += chunk.text;
        }
        return text;
      })();
    };
    await expect(
      run([{ type: "stream-start", warnings: [] }, { type: "error", error: new Error("upstream 502") }]),
    ).rejects.toThrow("upstream 502");
    // A recoverable mid-stream parse error must not discard a real answer.
    await expect(
      run([
        { type: "stream-start", warnings: [] },
        { type: "text-start", id: "t" },
        { type: "text-delta", id: "t", delta: "Answer" },
        { type: "error", error: new Error("JSON Parse error: Invalid escape character (") },
        { type: "text-end", id: "t" },
        { type: "finish", finishReason: { unified: "stop", raw: "stop" }, usage: { inputTokens: { total: 1 }, outputTokens: { total: 1 } } },
      ]),
    ).resolves.toBe("Answer");
  });

  test("extracts the first JSON object across preambles, fences, and braces inside strings", () => {
    expect(extractFirstJsonObject('Sure. {"a": "x } y", "b": {"c": 1}} trailing {"z": 2}')).toEqual({ a: "x } y", b: { c: 1 } });
    expect(extractFirstJsonObject('```json\n{"pass": true}\n```')).toEqual({ pass: true });
    expect(extractFirstJsonObject('{not json} then {"ok": 1}')).toEqual({ ok: 1 });
    expect(() => extractFirstJsonObject("no json here")).toThrow();
    expect(parseCriticVerdict('{"pass": false, "feedback": "Fix the total"}')).toEqual({ pass: false, feedback: "Fix the total" });
    expect(() => parseCriticVerdict('{"pass": false, "issues": []}')).toThrow("without naming any issue");
    expect(deriveAnswerChecklist("Why is the sky blue?", { sourceCount: 0, hasSandboxResult: false })).toEqual([]);
    expect(extractCodeFromModelOutput("```python\nprint(1)\nprint(2")).toBe("print(1)\nprint(2");
    expect(extractCodeFromModelOutput("Sure:\n```py\nx = 1\n```\ndone")).toBe("x = 1");
  });
});
