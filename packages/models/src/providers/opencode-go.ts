import { createOpenAICompatible } from "@ai-sdk/openai-compatible";
import type { LanguageModel } from "ai";
import { z } from "zod";
import {
  ANVIL_USER_AGENT,
  DEFAULT_DECISION_MODEL,
  DEFAULT_EMBEDDING_MODEL,
  OPENCODE_GO_BASE_URL,
} from "../constants.ts";
import { createHeaderEnforcingFetch, type FetchLike } from "./fetch-headers.ts";

export class OpenCodeGoError extends Error {
  readonly status: number;
  readonly errorType: string;
  readonly retryable: boolean;

  constructor(opts: {
    status: number;
    errorType: string;
    message: string;
    retryable: boolean;
  }) {
    super(opts.message);
    this.name = "OpenCodeGoError";
    this.status = opts.status;
    this.errorType = opts.errorType;
    this.retryable = opts.retryable;
  }
}

const OpenCodeGoErrorEnvelopeSchema = z.union([
  z.object({
    type: z.literal("error"),
    error: z.object({
      type: z.string(),
      message: z.string(),
    }),
  }),
  z.object({
    error: z.object({
      type: z.string().optional(),
      message: z.string(),
    }),
  }),
]);

export const UsageMeterSchema = z.object({
  status: z.enum(["ok", "rate-limited"]),
  percent: z.number().min(0).max(100),
  resetsAt: z.string().min(1),
});
export type UsageMeter = z.infer<typeof UsageMeterSchema>;

export const OpenCodeGoUsageSchema = z.object({
  usage: z.object({
    rolling: UsageMeterSchema,
    weekly: UsageMeterSchema,
    monthly: UsageMeterSchema,
  }),
});
export type OpenCodeGoUsage = z.infer<typeof OpenCodeGoUsageSchema>["usage"];

export const DecisionQuestionSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("noul"),
    instructions: z.string().min(1),
  }),
  z.object({
    type: z.literal("choice"),
    instructions: z.string().min(1),
    criteria: z.record(z.string(), z.string().min(1)),
  }),
  z.object({
    type: z.literal("score"),
    instructions: z.string().min(1),
    criteria: z.array(z.string().min(1)).min(2),
  }),
]);
export type DecisionQuestion = z.infer<typeof DecisionQuestionSchema>;

export interface DecisionRequest {
  model?: string;
  state: string | Array<Record<string, unknown>>;
  questions: Record<string, DecisionQuestion>;
  endpoint?: "openai" | "systemone";
  signal?: AbortSignal;
}

const DecisionAnswerValueSchema = z.union([z.boolean(), z.string(), z.number()]);

const DecisionAnswerObjectSchema = z.object({
  type: z.string().optional(),
  noul: z.number().min(0).max(1).optional(),
  value: DecisionAnswerValueSchema.optional(),
  answer: DecisionAnswerValueSchema.optional(),
  choice: z.string().optional(),
  score: z.number().optional(),
  probability: z.number().min(0).max(1).optional(),
  confidence: z.number().min(0).max(1).optional(),
  probabilities: z.record(z.string(), z.number().min(0).max(1)).optional(),
});

export interface DecisionAnswer {
  value: boolean | string | number;
  confidence?: number;
  score?: number;
  probabilities?: Record<string, number>;
}

export interface DecisionResponse {
  model: string;
  answers: Record<string, DecisionAnswer>;
  usage?: {
    inputTokens: number;
    outputTokens: number;
    costUsd?: number;
  };
}

const RawDecisionResponseSchema = z.object({
  model: z.string().optional(),
  answers: z
    .record(z.string(), z.union([DecisionAnswerValueSchema, DecisionAnswerObjectSchema]))
    .optional(),
  decisions: z
    .record(z.string(), z.union([DecisionAnswerValueSchema, DecisionAnswerObjectSchema]))
    .optional(),
  results: z
    .record(z.string(), z.union([DecisionAnswerValueSchema, DecisionAnswerObjectSchema]))
    .optional(),
  usage: z
    .object({
      prompt_tokens: z.number().int().nonnegative().optional(),
      input_tokens: z.number().int().nonnegative().optional(),
      completion_tokens: z.number().int().nonnegative().optional(),
      output_tokens: z.number().int().nonnegative().optional(),
      cost: z.number().nonnegative().optional(),
    })
    .optional(),
});

export interface EmbedRequest {
  model?: string;
  input: string | string[];
  dimensions?: number;
  signal?: AbortSignal;
}

export interface EmbedResponse {
  model: string;
  embeddings: Float32Array[];
  usage?: {
    inputTokens: number;
    totalTokens: number;
    costUsd?: number;
  };
}

const RawEmbeddingResponseSchema = z.object({
  model: z.string(),
  data: z.array(
    z.object({
      index: z.number().int().nonnegative(),
      embedding: z.array(z.number()),
    }),
  ),
  usage: z
    .object({
      prompt_tokens: z.number().int().nonnegative(),
      total_tokens: z.number().int().nonnegative(),
      cost: z.number().nonnegative().optional(),
    })
    .optional(),
});

export interface OpenCodeGoConfig {
  apiKey: string;
  baseUrl?: string;
  userAgent?: string;
  defaultDecisionModel?: string;
  defaultEmbeddingModel?: string;
  fetch?: FetchLike;
}

export interface OpenCodeGoAdapter {
  readonly baseUrl: string;
  readonly userAgent: string;
  chatModel(modelId: string, options: { sessionId: string }): LanguageModel;
  decide(request: DecisionRequest): Promise<DecisionResponse>;
  embed(request: EmbedRequest): Promise<EmbedResponse>;
  getProviderUsage(options?: { signal?: AbortSignal }): Promise<OpenCodeGoUsage>;
}

function stripProviderPrefix(modelId: string): string {
  return modelId.startsWith("opencode-go/")
    ? modelId.slice("opencode-go/".length)
    : modelId;
}

function normalizeDecisionAnswer(
  questionId: string,
  raw: z.infer<typeof DecisionAnswerValueSchema> | z.infer<typeof DecisionAnswerObjectSchema>,
): DecisionAnswer {
  if (typeof raw !== "object") {
    return { value: raw };
  }
  if (raw.noul !== undefined) {
    return {
      value: raw.noul >= 0.5,
      confidence: raw.confidence ?? raw.noul,
      score: raw.noul,
      probabilities: raw.probabilities,
    };
  }
  const value = raw.value ?? raw.answer ?? raw.choice ?? raw.score;
  if (value === undefined) {
    throw new OpenCodeGoError({
      status: 502,
      errorType: "InvalidResponseError",
      message: `Decision response for "${questionId}" is missing a value`,
      retryable: false,
    });
  }
  return {
    value,
    confidence: raw.confidence ?? raw.probability,
    score: raw.score,
    probabilities: raw.probabilities,
  };
}

async function parseErrorResponse(response: Response): Promise<OpenCodeGoError> {
  const retryable = response.status === 429 || response.status >= 500;
  let errorType = "HttpError";
  let message = `OpenCode Go request failed with HTTP ${response.status}`;

  try {
    const body = await response.json();
    const parsed = OpenCodeGoErrorEnvelopeSchema.safeParse(body);
    if (parsed.success) {
      errorType = parsed.data.error.type ?? errorType;
      message = parsed.data.error.message;
    }
  } catch {
    // Fall back to default HTTP message when body is not JSON.
  }

  return new OpenCodeGoError({
    status: response.status,
    errorType,
    message,
    retryable,
  });
}

export function createOpenCodeGoAdapter(
  config: OpenCodeGoConfig,
): OpenCodeGoAdapter {
  const apiKey = config.apiKey.trim();
  if (!apiKey) {
    throw new Error("OpenCode Go adapter requires a non-empty apiKey");
  }

  const baseUrl = (config.baseUrl ?? OPENCODE_GO_BASE_URL).replace(/\/+$/, "");
  const userAgent = config.userAgent?.trim() || ANVIL_USER_AGENT;
  const defaultDecisionModel =
    config.defaultDecisionModel ?? DEFAULT_DECISION_MODEL;
  const defaultEmbeddingModel =
    config.defaultEmbeddingModel ?? DEFAULT_EMBEDDING_MODEL;
  const fetchFn = config.fetch ?? globalThis.fetch;

  function nonSessionHeaders(json: boolean): Record<string, string> {
    const headers: Record<string, string> = {
      Authorization: `Bearer ${apiKey}`,
      "User-Agent": userAgent,
    };
    if (json) {
      headers["Content-Type"] = "application/json";
    }
    return headers;
  }

  return {
    baseUrl,
    userAgent,

    chatModel(modelId: string, options: { sessionId: string }): LanguageModel {
      const sessionId = options.sessionId.trim();
      if (!sessionId) {
        throw new Error(
          "OpenCode Go chat requests require a non-empty sessionId for x-opencode-session",
        );
      }

      const chatHeaders = {
        "User-Agent": userAgent,
        "x-opencode-session": sessionId,
      };

      const provider = createOpenAICompatible({
        name: "opencode-go",
        baseURL: `${baseUrl}/openai/v1`,
        apiKey,
        includeUsage: true,
        fetch: createHeaderEnforcingFetch(fetchFn, chatHeaders),
        headers: chatHeaders,
      });

      return provider.chatModel(stripProviderPrefix(modelId));
    },

    async decide(request: DecisionRequest): Promise<DecisionResponse> {
      const validatedQuestions: Record<string, DecisionQuestion> = {};
      for (const [id, question] of Object.entries(request.questions)) {
        validatedQuestions[id] = DecisionQuestionSchema.parse(question);
      }

      const model = stripProviderPrefix(request.model ?? defaultDecisionModel);
      const path =
        request.endpoint === "openai"
          ? "/openai/v1/decisions"
          : "/systemone/v1/systemone";

      const response = await fetchFn(`${baseUrl}${path}`, {
        method: "POST",
        headers: nonSessionHeaders(true),
        body: JSON.stringify({
          model,
          state: request.state,
          questions: validatedQuestions,
        }),
        signal: request.signal,
      });

      if (!response.ok) {
        throw await parseErrorResponse(response);
      }

      const parsed = RawDecisionResponseSchema.parse(await response.json());
      const rawMap = parsed.answers ?? parsed.decisions ?? parsed.results;
      if (!rawMap) {
        throw new OpenCodeGoError({
          status: 502,
          errorType: "InvalidResponseError",
          message: "Decision response did not contain answers, decisions, or results",
          retryable: false,
        });
      }

      const answers: Record<string, DecisionAnswer> = {};
      for (const [questionId, rawValue] of Object.entries(rawMap)) {
        answers[questionId] = normalizeDecisionAnswer(questionId, rawValue);
      }

      return {
        model: parsed.model ?? model,
        answers,
        usage: parsed.usage
          ? {
              inputTokens:
                parsed.usage.input_tokens ?? parsed.usage.prompt_tokens ?? 0,
              outputTokens:
                parsed.usage.output_tokens ?? parsed.usage.completion_tokens ?? 0,
              costUsd: parsed.usage.cost,
            }
          : undefined,
      };
    },

    async embed(request: EmbedRequest): Promise<EmbedResponse> {
      const model = stripProviderPrefix(request.model ?? defaultEmbeddingModel);
      const inputs = Array.isArray(request.input)
        ? request.input
        : [request.input];
      if (inputs.length === 0) {
        throw new Error("Embedding request requires at least one input string");
      }

      const body: Record<string, unknown> = {
        model,
        input: inputs,
      };
      if (request.dimensions !== undefined) {
        body.dimensions = request.dimensions;
      }

      const response = await fetchFn(`${baseUrl}/openai/v1/embeddings`, {
        method: "POST",
        headers: nonSessionHeaders(true),
        body: JSON.stringify(body),
        signal: request.signal,
      });

      if (!response.ok) {
        throw await parseErrorResponse(response);
      }

      const parsed = RawEmbeddingResponseSchema.parse(await response.json());
      const sorted = [...parsed.data].sort((a, b) => a.index - b.index);

      return {
        model: parsed.model,
        embeddings: sorted.map((entry) => new Float32Array(entry.embedding)),
        usage: parsed.usage
          ? {
              inputTokens: parsed.usage.prompt_tokens,
              totalTokens: parsed.usage.total_tokens,
              costUsd: parsed.usage.cost,
            }
          : undefined,
      };
    },

    async getProviderUsage(options?: {
      signal?: AbortSignal;
    }): Promise<OpenCodeGoUsage> {
      const response = await fetchFn(`${baseUrl}/v1/usage`, {
        method: "GET",
        headers: nonSessionHeaders(false),
        signal: options?.signal,
      });

      if (!response.ok) {
        throw await parseErrorResponse(response);
      }

      const parsed = OpenCodeGoUsageSchema.parse(await response.json());
      return parsed.usage;
    },
  };
}
