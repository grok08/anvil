import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { createModelGateway } from "@anvil/models";
import {
  DEFAULT_EXPERIMENT_FLAGS,
  isFastPathRoute,
} from "@anvil/protocol";
import { createBuiltinSkillRegistry } from "@anvil/skills";
import {
  createAdaptiveRouter,
  decomposeSearchQueriesHeuristic,
} from "../src/index.ts";

describe("Adaptive IntentRouter", () => {
  let server: ReturnType<typeof Bun.serve>;
  let baseUrl: string;
  let decisionCalls = 0;
  let chatCalls = 0;

  beforeAll(() => {
    server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      async fetch(req) {
        const url = new URL(req.url);

        if (url.pathname === "/systemone/v1/systemone") {
          decisionCalls += 1;
          const body = (await req.json()) as { state: string };
          const state = body.state;

          if (state.includes("Bun release version")) {
            return Response.json({
              model: "jev-1.14",
              answers: {
                task_type: { type: "choice", choice: "current_events", confidence: 0.98 },
                effort: { type: "choice", choice: "instant", confidence: 0.6 }, // test instant -> grounded promotion
                answer_shape: { type: "choice", choice: "concise_direct", confidence: 0.9 },
                needs_web_search: { type: "noul", noul: 0.96 },
                needs_code_sandbox: { type: "noul", noul: 0.04 },
                should_clarify: { type: "noul", noul: 0.02 },
                memory_depth: { type: "choice", choice: "none", confidence: 0.95 },
                skill: { type: "choice", choice: "structured-explainer", confidence: 0.85 },
              },
            });
          }

          return Response.json({
            model: "jev-1.14",
            answers: {
              task_type: { type: "choice", choice: "quick_fact", confidence: 0.97 },
              effort: { type: "choice", choice: "instant", confidence: 0.95 },
              answer_shape: { type: "choice", choice: "concise_direct", confidence: 0.96 },
              needs_web_search: { type: "noul", noul: 0.08 },
              needs_code_sandbox: { type: "noul", noul: 0.02 },
              should_clarify: { type: "noul", noul: 0.01 },
              memory_depth: { type: "choice", choice: "none", confidence: 0.99 },
              skill: { type: "choice", choice: "none", confidence: 0.8 },
            },
          });
        }

        if (url.pathname === "/v1/chat/completions" || url.pathname === "/openai/v1/chat/completions") {
          chatCalls += 1;
          const body = (await req.json()) as {
            messages: Array<{ role: string; content: string }>;
          };
          const systemText = body.messages.find((m) => m.role === "system")?.content ?? "";

          if (systemText.includes('"queries"')) {
            return Response.json({
              id: "chatcmpl-decomp",
              object: "chat.completion",
              created: 1_760_000_000,
              model: "stub",
              choices: [
                {
                  index: 0,
                  message: {
                    role: "assistant",
                    content: JSON.stringify({
                      queries: [
                        "Bun 1.4 latest stable release November 2026",
                        "Bun 1.4 release notes headline features",
                      ],
                    }),
                  },
                  finish_reason: "stop",
                },
              ],
            });
          }

          return Response.json({
            id: "chatcmpl-router-fallback",
            object: "chat.completion",
            created: 1_760_000_000,
            model: "stub",
            choices: [
              {
                index: 0,
                message: {
                  role: "assistant",
                  content: JSON.stringify({
                    taskType: "deep_research",
                    effort: "deep",
                    answerShape: "comparison_table",
                    needsWebSearch: true,
                    searchQueries: [
                      "bun:sqlite Windows vector search 2026",
                      "libSQL PGlite pgvector comparison",
                    ],
                    needsCodeSandbox: false,
                    memoryDepth: "none",
                    candidateSkillNames: ["comparison-decision"],
                    shouldClarify: false,
                  }),
                },
                finish_reason: "stop",
              },
            ],
          });
        }

        return new Response("Not Found", { status: 404 });
      },
    });
    baseUrl = `http://127.0.0.1:${server.port}`;
  });

  afterAll(() => {
    server.stop(true);
  });

  test("routes via OpenCode Go jev-1.14 /systemone/v1/systemone and enforces instant fast-path & flag invariants", async () => {
    decisionCalls = 0;
    chatCalls = 0;
    const skills = await createBuiltinSkillRegistry();
    const summaries = skills.listSummaries();
    const gateway = createModelGateway({
      openCodeGo: { apiKey: "test-go-key", baseUrl },
      env: {},
    });
    const router = createAdaptiveRouter({ gateway });

    // 1. Instant fast-path query: uses Jev ONLY, zero chat model calls
    const fastRoute = await router.route({
      query: "What is HTTP 429 Retry-After?",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(fastRoute.taskType).toBe("quick_fact");
    expect(fastRoute.effort).toBe("instant");
    expect(isFastPathRoute(fastRoute)).toBe(true);
    expect(fastRoute.searchQueries).toEqual([]);
    expect(decisionCalls).toBe(1);
    expect(chatCalls).toBe(0);

    // 2. Current events query: promotes instant->grounded because needsWebSearch=true and decomposes queries
    const searchRoute = await router.route({
      query: "What is the latest stable Bun release version as of November 2026?",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(searchRoute.taskType).toBe("current_events");
    expect(searchRoute.effort).toBe("grounded");
    expect(searchRoute.needsWebSearch).toBe(true);
    expect(searchRoute.searchQueries).toEqual([
      "Bun 1.4 latest stable release November 2026",
      "Bun 1.4 release notes headline features",
    ]);
    expect(isFastPathRoute(searchRoute)).toBe(false);

    // 3. Respects ExperimentFlags.intentRouter === false (zero remote calls)
    const callsBefore = decisionCalls;
    const disabledRoute = await router.route({
      query: "What is the latest stable Bun release version?",
      history: [],
      availableSkills: summaries,
      flags: { ...DEFAULT_EXPERIMENT_FLAGS, intentRouter: false },
    });
    expect(decisionCalls).toBe(callsBefore);
    expect(disabledRoute.taskType).toBe("general");
    expect(disabledRoute.needsWebSearch).toBe(false);

    // 4. Respects ExperimentFlags.fullPageSearch === false
    const noSearchRoute = await router.route({
      query: "What is the latest stable Bun release version as of November 2026?",
      history: [],
      availableSkills: summaries,
      flags: { ...DEFAULT_EXPERIMENT_FLAGS, fullPageSearch: false },
    });
    expect(noSearchRoute.needsWebSearch).toBe(false);
    expect(noSearchRoute.searchQueries).toEqual([]);
  });

  test("falls back automatically to structured chat-model routing when OpenCode Go is not configured", async () => {
    chatCalls = 0;
    const skills = await createBuiltinSkillRegistry();
    const summaries = skills.listSummaries();
    const gateway = createModelGateway({
      providers: {
        local: {
          name: "local",
          baseUrl: `${baseUrl}/v1`,
          apiKey: "local-key",
        },
      },
      env: {},
    });
    expect(gateway.getOpenCodeGo()).toBeUndefined();

    const router = createAdaptiveRouter({
      gateway,
      fallbackModelId: "local/fast-model",
    });

    const route = await router.route({
      query: "Compare bun:sqlite, libSQL, and PGlite for Windows Bun server",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
      modelId: "local/fast-model",
    });

    expect(chatCalls).toBe(1);
    expect(route.taskType).toBe("deep_research");
    expect(route.needsWebSearch).toBe(true);
    expect(route.searchQueries).toHaveLength(2);
    expect(route.candidateSkillNames).toEqual(["comparison-decision"]);
  });

  test("heuristic query decomposer splits multi-tool comparisons cleanly", () => {
    const queries = decomposeSearchQueriesHeuristic(
      "Compare bun:sqlite, local libSQL/Turso, and PGlite as of late 2026 for a local-first Bun server. Cite official sources.",
    );
    expect(queries.length).toBeGreaterThanOrEqual(2);
    expect(queries.some((q) => q.includes("bun:sqlite"))).toBe(true);
    expect(queries.some((q) => q.includes("PGlite"))).toBe(true);
  });
});
