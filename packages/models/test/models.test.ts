import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { generateText } from "ai";
import {
  ANVIL_USER_AGENT,
  createModelGateway,
  createOpenAICompatibleAdapter,
  createOpenCodeGoAdapter,
  ModelProfileRegistry,
  OpenCodeGoError,
  resolveModelProfile,
} from "../src/index.ts";

interface CapturedRequest {
  method: string;
  path: string;
  headers: Record<string, string>;
  body: unknown;
}

describe("@anvil/models", () => {
  const captured: CapturedRequest[] = [];
  let server: ReturnType<typeof Bun.serve>;
  let baseUrl: string;

  beforeAll(() => {
    server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      async fetch(req) {
        const url = new URL(req.url);
        const headers: Record<string, string> = {};
        req.headers.forEach((value, key) => {
          headers[key.toLowerCase()] = value;
        });
        const body =
          req.method === "POST" ? await req.json().catch(() => null) : null;
        captured.push({
          method: req.method,
          path: url.pathname,
          headers,
          body,
        });

        if (url.pathname === "/openai/v1/chat/completions") {
          return Response.json({
            id: "chatcmpl-test",
            object: "chat.completion",
            created: 1_760_000_000,
            model: "deepseek-v4.1-flash",
            choices: [
              {
                index: 0,
                message: { role: "assistant", content: "Hello from Anvil." },
                finish_reason: "stop",
              },
            ],
            usage: {
              prompt_tokens: 12,
              completion_tokens: 5,
              total_tokens: 17,
            },
          });
        }

        if (
          url.pathname === "/openai/v1/decisions" ||
          url.pathname === "/systemone/v1/systemone"
        ) {
          return Response.json({
            model: "jev-1.14",
            answers: {
              needs_search: { type: "noul", noul: 0.93 },
              effort: {
                type: "choice",
                choice: "grounded",
                confidence: 0.85,
                probabilities: { instant: 0.05, grounded: 0.85, deep: 0.1 },
              },
            },
            usage: {
              input_tokens: 44,
              output_tokens: 0,
              cost: 0.000002,
            },
          });
        }

        if (
          url.pathname === "/openai/v1/embeddings" ||
          url.pathname === "/byok/v1/embeddings"
        ) {
          return Response.json({
            object: "list",
            model: "qwen3-embedding-8b",
            data: [
              { object: "embedding", index: 1, embedding: [0.5, 0.25] },
              { object: "embedding", index: 0, embedding: [0.1, 0.9] },
            ],
            usage: {
              prompt_tokens: 8,
              total_tokens: 8,
              cost: 0.0000001,
            },
          });
        }

        if (url.pathname === "/v1/usage") {
          if (headers.authorization === "Bearer forbidden-key") {
            return Response.json(
              {
                type: "error",
                error: {
                  type: "EntitlementError",
                  message: "OpenCode Go subscription required.",
                },
              },
              { status: 403 },
            );
          }

          return Response.json({
            usage: {
              rolling: {
                status: "ok",
                percent: 25,
                resetsAt: "2026-11-28T20:00:00.000Z",
              },
              weekly: {
                status: "ok",
                percent: 40,
                resetsAt: "2026-11-30T00:00:00.000Z",
              },
              monthly: {
                status: "ok",
                percent: 15,
                resetsAt: "2026-12-01T00:00:00.000Z",
              },
            },
          });
        }

        if (url.pathname === "/byok/v1/chat/completions") {
          return Response.json({
            id: "chatcmpl-byok",
            object: "chat.completion",
            created: 1_760_000_000,
            model: "custom-local-model",
            choices: [
              {
                index: 0,
                message: { role: "assistant", content: "BYOK reply" },
                finish_reason: "stop",
              },
            ],
            usage: {
              prompt_tokens: 6,
              completion_tokens: 2,
              total_tokens: 8,
            },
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

  test("ModelProfileRegistry resolves calibrated models and BYOK fallback", () => {
    const flash = resolveModelProfile("opencode-go/deepseek-v4.1-flash");
    expect(flash.provider).toBe("opencode-go");
    expect(flash.calibration.needsExplicitOutlineOnDeep).toBe(true);
    expect(flash.calibration.needsCriticOnDeep).toBe(true);

    const hy4 = resolveModelProfile("opencode-go/hy4-flash-free");
    expect(hy4.capabilities.nativeReasoning).toBe(false);

    const suffixMatched = resolveModelProfile("openrouter/deepseek-v4.1-flash");
    expect(suffixMatched.provider).toBe("openrouter");
    expect(suffixMatched.effectiveContextBudget).toBe(
      flash.effectiveContextBudget,
    );

    const unknown = resolveModelProfile("ollama/llama-3.3-70b");
    expect(unknown.id).toBe("ollama/llama-3.3-70b");
    expect(unknown.provider).toBe("ollama");
    expect(unknown.effectiveContextBudget).toBeLessThanOrEqual(
      unknown.contextWindow,
    );

    const customRegistry = new ModelProfileRegistry();
    customRegistry.register({
      id: "local/fast-test",
      provider: "local",
      contextWindow: 16_000,
      effectiveContextBudget: 8_000,
      capabilities: {
        nativeReasoning: false,
        strictJsonSchema: true,
        parallelToolCalls: false,
        vision: false,
      },
      calibration: {
        verbosityBias: "terse",
        needsExplicitOutlineOnDeep: false,
        needsCriticOnDeep: false,
        recommendedTemperature: 0,
        maxToolSchemaDepth: 2,
      },
    });
    expect(customRegistry.get("local/fast-test")?.calibration.verbosityBias).toBe(
      "terse",
    );
  });

  test("OpenCode Go chat sends User-Agent and stable x-opencode-session header", async () => {
    captured.length = 0;
    const adapter = createOpenCodeGoAdapter({
      apiKey: "test-go-key",
      baseUrl,
    });

    const result = await generateText({
      model: adapter.chatModel("opencode-go/deepseek-v4.1-flash", {
        sessionId: "thr_session_42",
      }),
      prompt: "Say hello.",
    });

    expect(result.text).toBe("Hello from Anvil.");
    expect(captured).toHaveLength(1);
    const req = captured[0]!;
    expect(req.path).toBe("/openai/v1/chat/completions");
    expect(req.headers.authorization).toBe("Bearer test-go-key");
    expect(req.headers["user-agent"]).toBe(ANVIL_USER_AGENT);
    expect(req.headers["x-opencode-session"]).toBe("thr_session_42");
    expect((req.body as { model: string }).model).toBe("deepseek-v4.1-flash");

    expect(() =>
      adapter.chatModel("deepseek-v4.1-flash", { sessionId: "   " }),
    ).toThrow("x-opencode-session");
  });

  test("OpenCode Go decide, embed, and getProviderUsage omit x-opencode-session and parse responses", async () => {
    captured.length = 0;
    const adapter = createOpenCodeGoAdapter({
      apiKey: "test-go-key",
      baseUrl,
    });

    const decision = await adapter.decide({
      state: "Who won the 2026 Nobel Prize in Physics?",
      questions: {
        needs_search: {
          type: "noul",
          instructions: "Does this query require live web search?",
        },
        effort: {
          type: "choice",
          instructions: "Pick effort tier",
          criteria: {
            instant: "Simple static fact",
            grounded: "Current fact needing search",
            deep: "Multi-step synthesis",
          },
        },
      },
    });
    expect(decision.model).toBe("jev-1.14");
    expect(decision.answers.needs_search?.value).toBe(true);
    expect(decision.answers.needs_search?.confidence).toBeCloseTo(0.93);
    expect(decision.answers.needs_search?.score).toBeCloseTo(0.93);
    expect(decision.answers.effort?.value).toBe("grounded");
    expect(captured[0]!.path).toBe("/systemone/v1/systemone");
    expect(captured[0]!.headers["user-agent"]).toBe(ANVIL_USER_AGENT);
    expect(captured[0]!.headers["x-opencode-session"]).toBeUndefined();

    const embedded = await adapter.embed({
      input: ["first", "second"],
    });
    expect(embedded.model).toBe("qwen3-embedding-8b");
    expect(embedded.embeddings).toHaveLength(2);
    expect(Array.from(embedded.embeddings[0]!)).toEqual([
      Math.fround(0.1),
      Math.fround(0.9),
    ]);
    expect(Array.from(embedded.embeddings[1]!)).toEqual([
      Math.fround(0.5),
      Math.fround(0.25),
    ]);
    expect(captured[1]!.path).toBe("/openai/v1/embeddings");
    expect(captured[1]!.headers["x-opencode-session"]).toBeUndefined();

    const usage = await adapter.getProviderUsage();
    expect(usage.rolling.percent).toBe(25);
    expect(usage.weekly.status).toBe("ok");
    expect(usage.monthly.percent).toBe(15);
    expect(captured[2]!.path).toBe("/v1/usage");
    expect(captured[2]!.headers["user-agent"]).toBe(ANVIL_USER_AGENT);
    expect(captured[2]!.headers["x-opencode-session"]).toBeUndefined();
  });

  test("OpenCode Go surfaces typed EntitlementError on HTTP 403", async () => {
    const adapter = createOpenCodeGoAdapter({
      apiKey: "forbidden-key",
      baseUrl,
    });

    try {
      await adapter.getProviderUsage();
      throw new Error("Expected getProviderUsage to throw");
    } catch (error) {
      expect(error).toBeInstanceOf(OpenCodeGoError);
      const goError = error as OpenCodeGoError;
      expect(goError.status).toBe(403);
      expect(goError.errorType).toBe("EntitlementError");
      expect(goError.retryable).toBe(false);
    }
  });

  test("ModelGateway resolves OpenCode Go and generic BYOK providers", async () => {
    const gateway = createModelGateway({
      openCodeGo: { apiKey: "test-go-key", baseUrl },
      providers: {
        local: {
          baseUrl: `${baseUrl}/byok/v1`,
          apiKey: "byok-key",
        },
      },
      env: {},
    });

    const goResolved = gateway.resolveChatModel(
      "opencode-go/deepseek-v4.1-flash",
      { sessionId: "thr_gw" },
    );
    expect(goResolved.provider).toBe("opencode-go");
    expect(goResolved.profile.id).toBe("opencode-go/deepseek-v4.1-flash");

    captured.length = 0;
    const byokResolved = gateway.resolveChatModel("local/custom-local-model", {
      sessionId: "thr_gw",
    });
    const byokReply = await generateText({
      model: byokResolved.model,
      prompt: "Ping",
    });
    expect(byokReply.text).toBe("BYOK reply");
    expect(captured[0]!.headers["user-agent"]).toBe(ANVIL_USER_AGENT);

    const unconfiguredGateway = createModelGateway({ env: {} });
    expect(() =>
      unconfiguredGateway.resolveChatModel("opencode-go/deepseek-v4.1-flash", {
        sessionId: "thr_missing",
      }),
    ).toThrow("OPENCODE_API_KEY");

    const directByok = createOpenAICompatibleAdapter({
      name: "local",
      baseUrl: `${baseUrl}/byok/v1`,
      apiKey: "byok-key",
    });
    const embedResult = await directByok.embed({
      model: "local/qwen3-embedding-8b",
      input: "test",
    });
    expect(embedResult.embeddings).toHaveLength(2);

    // ModelGateway.embed falls back to configured OpenAI-compatible/Ollama provider when OpenCode Go is absent
    const byokOnlyGateway = createModelGateway({
      providers: {
        local: {
          baseUrl: `${baseUrl}/byok/v1`,
          apiKey: "byok-key",
        },
      },
      env: {},
    });
    expect(byokOnlyGateway.hasEmbedder()).toBe(true);
    const gwEmbed = await byokOnlyGateway.embed({ input: ["hello", "world"] });
    expect(gwEmbed.provider).toBe("local");
    expect(gwEmbed.embeddings).toHaveLength(2);

    expect(unconfiguredGateway.hasEmbedder()).toBe(false);
  });
});
