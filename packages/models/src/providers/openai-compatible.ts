import { createOpenAICompatible } from "@ai-sdk/openai-compatible";
import type { LanguageModel } from "ai";
import { z } from "zod";
import { ANVIL_USER_AGENT } from "../constants.ts";
import { createHeaderEnforcingFetch, type FetchLike } from "./fetch-headers.ts";

export interface OpenAICompatibleAdapterConfig {
  name?: string;
  baseUrl: string;
  apiKey?: string;
  userAgent?: string;
  headers?: Record<string, string>;
  fetch?: FetchLike;
}

export interface GenericEmbedRequest {
  model: string;
  input: string | string[];
  dimensions?: number;
  signal?: AbortSignal;
}

export interface GenericEmbedResponse {
  model: string;
  embeddings: Float32Array[];
  usage?: {
    inputTokens: number;
    totalTokens: number;
  };
}

const EmbeddingResponseSchema = z.object({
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
    })
    .optional(),
});

export interface OpenAICompatibleAdapter {
  readonly name: string;
  readonly baseUrl: string;
  chatModel(modelId: string): LanguageModel;
  embed(request: GenericEmbedRequest): Promise<GenericEmbedResponse>;
}

export function createOpenAICompatibleAdapter(
  config: OpenAICompatibleAdapterConfig,
): OpenAICompatibleAdapter {
  const name = config.name?.trim() || "openai-compatible";
  const baseUrl = config.baseUrl.replace(/\/+$/, "");
  const userAgent = config.userAgent?.trim() || ANVIL_USER_AGENT;
  const fetchFn = config.fetch ?? globalThis.fetch;

  const baseHeaders: Record<string, string> = {
    "User-Agent": userAgent,
    ...config.headers,
  };

  const provider = createOpenAICompatible({
    name,
    baseURL: baseUrl,
    apiKey: config.apiKey,
    includeUsage: true,
    fetch: createHeaderEnforcingFetch(fetchFn, { "User-Agent": userAgent }),
    headers: baseHeaders,
  });

  function stripNamedPrefix(modelId: string): string {
    const prefix = `${name}/`;
    return modelId.startsWith(prefix) ? modelId.slice(prefix.length) : modelId;
  }

  return {
    name,
    baseUrl,

    chatModel(modelId: string): LanguageModel {
      return provider.chatModel(stripNamedPrefix(modelId));
    },

    async embed(request: GenericEmbedRequest): Promise<GenericEmbedResponse> {
      const inputs = Array.isArray(request.input)
        ? request.input
        : [request.input];
      if (inputs.length === 0) {
        throw new Error("Embedding request requires at least one input string");
      }

      const headers: Record<string, string> = {
        ...baseHeaders,
        "Content-Type": "application/json",
      };
      if (config.apiKey) {
        headers.Authorization = `Bearer ${config.apiKey}`;
      }

      const body: Record<string, unknown> = {
        model: stripNamedPrefix(request.model),
        input: inputs,
      };
      if (request.dimensions !== undefined) {
        body.dimensions = request.dimensions;
      }

      const response = await fetchFn(`${baseUrl}/embeddings`, {
        method: "POST",
        headers,
        body: JSON.stringify(body),
        signal: request.signal,
      });

      if (!response.ok) {
        throw new Error(
          `${name} embedding request failed with HTTP ${response.status}`,
        );
      }

      const parsed = EmbeddingResponseSchema.parse(await response.json());
      const sorted = [...parsed.data].sort((a, b) => a.index - b.index);

      return {
        model: parsed.model,
        embeddings: sorted.map((entry) => new Float32Array(entry.embedding)),
        usage: parsed.usage
          ? {
              inputTokens: parsed.usage.prompt_tokens,
              totalTokens: parsed.usage.total_tokens,
            }
          : undefined,
      };
    },
  };
}
