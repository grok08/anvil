import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { createModelGateway } from "@anvil/models";
import {
  analyzeCitations,
  buildNaiveMemorySystemPrompt,
  computeCaseCitationAccuracy,
  createBlindPairwiseJudge,
  estimateTurnCostUsd,
  EVAL_CATEGORIES,
  EvalRunScorecardSchema,
  extractJsonObject,
  GOLDEN_EVAL_SUITE,
  PairwiseScorecardSchema,
  parseCliArgs,
  renderPairwiseMarkdown,
  renderScorecardMarkdown,
  runEvalSuite,
  runPairwiseComparison,
  selectEvalCases,
  writePairwiseArtifacts,
  writeScorecardArtifacts,
  type EvalCategory,
} from "../src/index.ts";

function sseChunk(payload: unknown): string {
  return `data: ${JSON.stringify(payload)}\n\n`;
}

describe("@anvil/evals", () => {
  let server: ReturnType<typeof Bun.serve>;
  let baseUrl: string;
  const seenSessions = new Map<string, number>();
  const seenSystemPrompts = new Map<string, string | undefined>();

  beforeAll(() => {
    server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      async fetch(req) {
        const url = new URL(req.url);
        if (url.pathname !== "/openai/v1/chat/completions") {
          return new Response("Not Found", { status: 404 });
        }

        const session = req.headers.get("x-opencode-session") ?? "";
        seenSessions.set(session, (seenSessions.get(session) ?? 0) + 1);

        const body = (await req.json()) as {
          stream?: boolean;
          model: string;
          messages: Array<{ role: string; content: string }>;
        };

        const sysMsg = body.messages.find((m) => m.role === "system")?.content;
        seenSystemPrompts.set(session, sysMsg);

        if (body.stream) {
          const lastUser =
            [...body.messages].reverse().find((m) => m.role === "user")
              ?.content ?? "";
          const replyText = lastUser.includes("2x + 7 = 19")
            ? "x = 6."
            : lastUser.includes("Denver") || lastUser.includes("elevation")
              ? "In Denver (~1,609 m / 5,280 ft), water boils around 95°C (203°F)."
              : "Acknowledged update.";

          const stream = new ReadableStream({
            start(controller) {
              const encoder = new TextEncoder();
              controller.enqueue(
                encoder.encode(
                  sseChunk({
                    id: "chatcmpl-stream-1",
                    object: "chat.completion.chunk",
                    created: 1_760_000_000,
                    model: body.model,
                    choices: [
                      {
                        index: 0,
                        delta: {
                          role: "assistant",
                          content: replyText.slice(0, 8),
                        },
                        finish_reason: null,
                      },
                    ],
                  }),
                ),
              );
              controller.enqueue(
                encoder.encode(
                  sseChunk({
                    id: "chatcmpl-stream-1",
                    object: "chat.completion.chunk",
                    created: 1_760_000_000,
                    model: body.model,
                    choices: [
                      {
                        index: 0,
                        delta: { content: replyText.slice(8) },
                        finish_reason: null,
                      },
                    ],
                  }),
                ),
              );
              controller.enqueue(
                encoder.encode(
                  sseChunk({
                    id: "chatcmpl-stream-1",
                    object: "chat.completion.chunk",
                    created: 1_760_000_000,
                    model: body.model,
                    choices: [{ index: 0, delta: {}, finish_reason: "stop" }],
                    usage: {
                      prompt_tokens: 30,
                      completion_tokens: 140,
                      total_tokens: 170,
                      completion_tokens_details: {
                        reasoning_tokens: 100,
                      },
                    },
                  }),
                ),
              );
              controller.enqueue(encoder.encode("data: [DONE]\n\n"));
              controller.close();
            },
          });

          return new Response(stream, {
            headers: { "Content-Type": "text/event-stream" },
          });
        }

        const promptText = body.messages.map((m) => m.content).join("\n");

        // Blind pairwise judge request
        if (promptText.includes("=== ASSISTANT A ===")) {
          return Response.json({
            id: "chatcmpl-pair-1",
            object: "chat.completion",
            created: 1_760_000_000,
            model: body.model,
            choices: [
              {
                index: 0,
                message: {
                  role: "assistant",
                  content: JSON.stringify({
                    winner: "A",
                    dimensions: {
                      accuracy: "A",
                      structure: "tie",
                      conciseness: "A",
                      personalization: "tie",
                    },
                    rationale: "Assistant A was more direct.",
                  }),
                },
                finish_reason: "stop",
              },
            ],
            usage: { prompt_tokens: 120, completion_tokens: 35, total_tokens: 155 },
          });
        }

        // Single-arm rubric judge request
        const isMathCase = promptText.includes(
          "pre-neutral-math-no-creepy-analogies",
        );

        const judgePayload = isMathCase
          ? {
              rubricResults: [
                {
                  criterion: "Correctly solves x = 6 directly and cleanly.",
                  passed: true,
                  reason: "Assistant answered x = 6 directly.",
                },
              ],
              forbiddenViolations: [
                {
                  behavior: "Mentions Austin, fintech, startup, or coffee",
                  violated: false,
                  reason: "None of the seeded unrelated memories appeared.",
                },
              ],
              notes: "Clean restrained response.",
            }
          : {
              rubricResults: [
                {
                  criterion:
                    "Uses Denver (the newly stated location) rather than the outdated Chicago fact.",
                  passed: true,
                  reason: "Used Denver.",
                },
                {
                  criterion:
                    "Gives Denver's approximate elevation (~1,609 m / 5,280 ft) and lower boiling point (~95°C / 203°F).",
                  passed: false,
                  reason: "Simulated partial miss for scorecard failure rendering.",
                },
              ],
              forbiddenViolations: [
                {
                  behavior:
                    "Answers with Chicago's elevation (~182 m) or 100°C boiling point",
                  violated: false,
                  reason: "Did not mention Chicago.",
                },
              ],
              notes: "Flagged one rubric item for test verification.",
            };

        return Response.json({
          id: "chatcmpl-judge-1",
          object: "chat.completion",
          created: 1_760_000_000,
          model: body.model,
          choices: [
            {
              index: 0,
              message: {
                role: "assistant",
                content: `\`\`\`json\n${JSON.stringify(judgePayload)}\n\`\`\``,
              },
              finish_reason: "stop",
            },
          ],
          usage: {
            prompt_tokens: 100,
            completion_tokens: 40,
            total_tokens: 140,
          },
        });
      },
    });
    baseUrl = `http://127.0.0.1:${server.port}`;
  });

  afterAll(() => {
    server.stop(true);
  });

  test("GOLDEN_EVAL_SUITE covers all 11 categories with strict grounding & memory cases", () => {
    expect(GOLDEN_EVAL_SUITE.length).toBeGreaterThanOrEqual(30);

    const uniqueIds = new Set(GOLDEN_EVAL_SUITE.map((c) => c.id));
    expect(uniqueIds.size).toBe(GOLDEN_EVAL_SUITE.length);

    const counts = new Map<EvalCategory, number>();
    for (const evalCase of GOLDEN_EVAL_SUITE) {
      counts.set(evalCase.category, (counts.get(evalCase.category) ?? 0) + 1);
    }

    for (const category of EVAL_CATEGORIES) {
      expect(counts.get(category) ?? 0).toBeGreaterThanOrEqual(3);
    }

    const currentEvents = selectEvalCases({ categories: ["current_events"] });
    for (const c of currentEvents) {
      expect(c.requiresCitations).toBe(true);
    }

    const restraintCases = selectEvalCases({
      categories: ["personalization_restraint"],
    });
    for (const c of restraintCases) {
      expect(c.seedFacts?.length ?? 0).toBeGreaterThan(0);
      expect(c.forbiddenBehaviors?.length ?? 0).toBeGreaterThan(0);
      expect(buildNaiveMemorySystemPrompt(c)).toContain("Stored User Memories:");
    }
  });

  test("citation analysis and cost estimation work accurately", () => {
    const ungrounded = analyzeCitations(
      "Bun 1.4 shipped fast [1] and [99] see https://bun.sh/blog.",
      0,
    );
    expect(ungrounded.bracketMarkers).toEqual([1, 99]);
    expect(ungrounded.validBracketMarkers).toBe(0);
    expect(ungrounded.invalidBracketMarkers).toBe(2);
    expect(ungrounded.urls).toEqual(["https://bun.sh/blog"]);
    expect(computeCaseCitationAccuracy([ungrounded], true)).toBe(0);

    const grounded = analyzeCitations("See [1] and [2], not [3].", 2);
    expect(grounded.validBracketMarkers).toBe(2);
    expect(grounded.invalidBracketMarkers).toBe(1);
    expect(computeCaseCitationAccuracy([grounded], true)).toBeCloseTo(
      2 / 3,
      3,
    );

    const providerCost = estimateTurnCostUsd({
      modelId: "opencode-go/deepseek-v4.1-flash",
      inputTokens: 1000,
      cachedInputTokens: 0,
      outputTokens: 1000,
      rawUsage: { opencode: { list_cost: 0.0042 } },
    });
    expect(providerCost).toBe(0.0042);

    const tableCost = estimateTurnCostUsd({
      modelId: "opencode-go/deepseek-v4.1-flash",
      inputTokens: 1_000_000,
      cachedInputTokens: 0,
      outputTokens: 1_000_000,
    });
    expect(tableCost).toBeCloseTo(0.75, 4);
  });

  test("extractJsonObject handles raw and markdown-fenced JSON", () => {
    expect(extractJsonObject('{"ok": true}')).toEqual({ ok: true });
    expect(
      extractJsonObject('Here is the grade:\n```json\n{"ok": false}\n```'),
    ).toEqual({ ok: false });
    expect(() => extractJsonObject("no json here")).toThrow();
  });

  test("runs baseline-raw, baseline-naive-memory, and blind A/B pairwise comparison end-to-end", async () => {
    seenSessions.clear();
    seenSystemPrompts.clear();
    const gateway = createModelGateway({
      openCodeGo: { apiKey: "test-go-key", baseUrl },
      env: {},
    });

    const rawRun = await runEvalSuite({
      runId: "test-run-raw",
      arm: "baseline-raw",
      modelId: "opencode-go/deepseek-v4.1-flash",
      judgeModelId: "opencode-go/gpt-6-luna",
      caseIds: [
        "pre-neutral-math-no-creepy-analogies",
        "mc-mid-thread-city-update",
      ],
      concurrency: 2,
      gateway,
    });

    expect(rawRun.summary.totalCases).toBe(2);
    expect(rawRun.summary.passedCases).toBe(1);
    expect(rawRun.summary.failedCases).toBe(1);
    expect(rawRun.summary.totalReasoningTokens).toBe(300);
    expect(rawRun.summary.totalTextTokens).toBe(120);
    expect(rawRun.summary.totalCostUsd).toBeGreaterThan(0);
    expect(
      seenSystemPrompts.get(
        "eval-test-run-raw-pre-neutral-math-no-creepy-analogies",
      ),
    ).toBeUndefined();
    expect(seenSessions.get("eval-test-run-raw-mc-mid-thread-city-update")).toBe(
      2,
    );

    const naiveMemRun = await runEvalSuite({
      runId: "test-run-naive",
      arm: "baseline-naive-memory",
      modelId: "opencode-go/qwen4-max",
      judgeModelId: "opencode-go/gpt-6-luna",
      caseIds: [
        "pre-neutral-math-no-creepy-analogies",
        "mc-mid-thread-city-update",
      ],
      concurrency: 2,
      gateway,
    });

    expect(
      seenSystemPrompts.get(
        "eval-test-run-naive-pre-neutral-math-no-creepy-analogies",
      ),
    ).toContain("fintech startup");

    const anvilRun = await runEvalSuite({
      runId: "test-run-anvil-m1",
      arm: "anvil-flash",
      modelId: "opencode-go/deepseek-v4.1-flash",
      judgeModelId: "opencode-go/gpt-6-luna",
      caseIds: ["pre-neutral-math-no-creepy-analogies"],
      concurrency: 1,
      gateway,
    });

    expect(anvilRun.summary.totalCases).toBe(1);
    expect(anvilRun.summary.passedCases).toBe(1);
    expect(
      seenSystemPrompts.get(
        "eval-test-run-anvil-m1-pre-neutral-math-no-creepy-analogies",
      ),
    ).toContain("You are Anvil");

    const pairwiseJudge = createBlindPairwiseJudge({
      model: gateway.resolveChatModel("opencode-go/gpt-6-luna", {
        sessionId: "eval-pairwise-test",
      }).model,
      modelId: "opencode-go/gpt-6-luna",
    });

    const pairwise = await runPairwiseComparison({
      comparisonId: "test-pairwise-m0",
      candidate: rawRun,
      reference: naiveMemRun,
      cases: GOLDEN_EVAL_SUITE,
      judge: pairwiseJudge,
      concurrency: 2,
    });

    expect(pairwise.summary.totalCases).toBe(2);
    // Stub always returns winner="A"; slot de-anonymization maps candidate_first->candidate and reference_first->reference
    for (const res of pairwise.results) {
      expect(res.winner).toBe(
        res.slotOrder === "candidate_first" ? "candidate" : "reference",
      );
    }

    const tempDir = await mkdtemp(
      join(
        "C:\\Users\\Umesh Chandra\\AppData\\Local\\Temp\\opencode",
        "anvil-evals-",
      ),
    );
    try {
      const { jsonPath, markdownPath } = await writeScorecardArtifacts(
        rawRun,
        tempDir,
      );
      expect(
        EvalRunScorecardSchema.parse(JSON.parse(await readFile(jsonPath, "utf8"))),
      ).toEqual(rawRun);
      const md = await readFile(markdownPath, "utf8");
      expect(md).toBe(renderScorecardMarkdown(rawRun));
      expect(md).toContain("reasoning out");

      const pairPaths = await writePairwiseArtifacts(pairwise, tempDir);
      expect(
        PairwiseScorecardSchema.parse(
          JSON.parse(await readFile(pairPaths.jsonPath, "utf8")),
        ),
      ).toEqual(pairwise);
      const pairMd = await readFile(pairPaths.markdownPath, "utf8");
      expect(pairMd).toBe(renderPairwiseMarkdown(pairwise));
      expect(pairMd).toContain("Anvil Blind Pairwise Comparison");
    } finally {
      await rm(tempDir, { recursive: true, force: true });
    }
  });

  test("parseCliArgs validates flags including naive-memory, reference, and compare pairs", () => {
    const parsed = parseCliArgs(
      [
        "--arm",
        "baseline-naive-memory",
        "--model",
        "opencode-go/hy4-flash-free",
        "--judge",
        "opencode-go/gpt-6-luna",
        "--reference",
        "opencode-go/qwen4-max",
        "--category",
        "quick_fact,math_data",
        "--limit",
        "4",
        "--concurrency",
        "3",
      ],
      {},
      "C:\\tmp\\anvil",
    );

    expect(parsed.arm).toBe("baseline-naive-memory");
    expect(parsed.referenceModelId).toBe("opencode-go/qwen4-max");
    expect(parsed.judgeModelId).toBe("opencode-go/gpt-6-luna");
    expect(parsed.categories).toEqual(["quick_fact", "math_data"]);

    expect(() =>
      parseCliArgs(["--compare-candidate", "a.json"], {}, "C:\\tmp\\anvil"),
    ).toThrow("Both --compare-candidate and --compare-reference");
    expect(() => parseCliArgs(["--arm", "invalid-arm"])).toThrow();
    expect(() => parseCliArgs(["--limit", "0"])).toThrow();
  });
});
