import type { LanguageModel } from "ai";
import type { ModelProfile } from "@anvil/protocol";
import {
  ANVIL_USER_AGENT,
  DEFAULT_EMBEDDING_MODEL,
  OPENCODE_GO_BASE_URL,
} from "./constants.ts";
import type { FetchLike } from "./providers/fetch-headers.ts";
import { createGitHubCopilotAdapter, type GitHubCopilotAdapter } from "./providers/github-copilot.ts";
import {
  createOpenAICompatibleAdapter,
  type OpenAICompatibleAdapter,
  type OpenAICompatibleAdapterConfig,
} from "./providers/openai-compatible.ts";
import {
  createOpenCodeGoAdapter,
  type OpenCodeGoAdapter,
  type OpenCodeGoConfig,
} from "./providers/opencode-go.ts";
import {
  defaultModelRegistry,
  ModelProfileRegistry,
  splitModelId,
} from "./registry.ts";

export interface ResolvedChatModel {
  model: LanguageModel;
  profile: ModelProfile;
  provider: string;
  modelName: string;
}

export interface ModelGatewayConfig {
  openCodeGo?: OpenCodeGoConfig;
  providers?: Record<string, OpenAICompatibleAdapterConfig>;
  registry?: ModelProfileRegistry;
  env?: Record<string, string | undefined>;
  fetch?: FetchLike;
}

export interface GatewayEmbedRequest {
  model?: string;
  input: string | string[];
  dimensions?: number;
  signal?: AbortSignal;
}

export interface GatewayEmbedResponse {
  provider: string;
  model: string;
  embeddings: Float32Array[];
  usage?: {
    inputTokens: number;
    totalTokens: number;
    costUsd?: number;
  };
}

export interface ModelGateway {
  readonly registry: ModelProfileRegistry;
  getOpenCodeGo(): OpenCodeGoAdapter | undefined;
  getGitHubCopilot?(): GitHubCopilotAdapter;
  hasEmbedder(modelId?: string): boolean;
  embed(request: GatewayEmbedRequest): Promise<GatewayEmbedResponse>;
  resolveChatModel(
    modelId: string,
    options: { sessionId: string },
  ): ResolvedChatModel;
}

export function createModelGateway(config: ModelGatewayConfig = {}): ModelGateway {
  const env = config.env ?? process.env;
  const registry = config.registry ?? defaultModelRegistry;
  const copilot = createGitHubCopilotAdapter({
    clientId: env.ANVIL_COPILOT_CLIENT_ID?.trim() || undefined,
    authFile: env.ANVIL_AUTH_FILE?.trim() || undefined,
    token: env.GITHUB_COPILOT_TOKEN?.trim() || undefined,
    fetch: config.fetch,
  });

  let openCodeGo: OpenCodeGoAdapter | undefined;
  if (config.openCodeGo) {
    openCodeGo = createOpenCodeGoAdapter({
      fetch: config.fetch,
      ...config.openCodeGo,
    });
  } else if (env.OPENCODE_API_KEY?.trim()) {
    openCodeGo = createOpenCodeGoAdapter({
      apiKey: env.OPENCODE_API_KEY.trim(),
      baseUrl: env.OPENCODE_GO_BASE_URL?.trim() || OPENCODE_GO_BASE_URL,
      defaultDecisionModel: env.ANVIL_DECISION_MODEL?.trim() || undefined,
      defaultEmbeddingModel: env.ANVIL_EMBEDDING_MODEL?.trim() || undefined,
      fetch: config.fetch,
    });
  }

  const compatibleProviders = new Map<string, OpenAICompatibleAdapter>();

  if (env.OPENAI_COMPATIBLE_BASE_URL?.trim()) {
    const providerName =
      env.OPENAI_COMPATIBLE_PROVIDER_NAME?.trim() || "openai-compatible";
    compatibleProviders.set(
      providerName,
      createOpenAICompatibleAdapter({
        name: providerName,
        baseUrl: env.OPENAI_COMPATIBLE_BASE_URL.trim(),
        apiKey: env.OPENAI_COMPATIBLE_API_KEY?.trim() || undefined,
        userAgent: ANVIL_USER_AGENT,
        fetch: config.fetch,
      }),
    );
  }

  if (env.OPENAI_API_KEY?.trim()) {
    compatibleProviders.set(
      "openai",
      createOpenAICompatibleAdapter({
        name: "openai",
        baseUrl: "https://api.openai.com/v1",
        apiKey: env.OPENAI_API_KEY.trim(),
        userAgent: ANVIL_USER_AGENT,
        fetch: config.fetch,
      }),
    );
  }

  if (env.OPENROUTER_API_KEY?.trim()) {
    compatibleProviders.set(
      "openrouter",
      createOpenAICompatibleAdapter({
        name: "openrouter",
        baseUrl: "https://openrouter.ai/api/v1",
        apiKey: env.OPENROUTER_API_KEY.trim(),
        userAgent: ANVIL_USER_AGENT,
        fetch: config.fetch,
      }),
    );
  }

  if (env.OLLAMA_BASE_URL?.trim()) {
    const rawOllama = env.OLLAMA_BASE_URL.trim().replace(/\/+$/, "");
    const ollamaV1 = rawOllama.endsWith("/v1") ? rawOllama : `${rawOllama}/v1`;
    compatibleProviders.set(
      "ollama",
      createOpenAICompatibleAdapter({
        name: "ollama",
        baseUrl: ollamaV1,
        userAgent: ANVIL_USER_AGENT,
        fetch: config.fetch,
      }),
    );
  }

  if (config.providers) {
    for (const [name, providerConfig] of Object.entries(config.providers)) {
      compatibleProviders.set(
        name,
        createOpenAICompatibleAdapter({
          fetch: config.fetch,
          ...providerConfig,
          name: providerConfig.name ?? name,
        }),
      );
    }
  }

  const defaultEnvEmbeddingModel = env.ANVIL_EMBEDDING_MODEL?.trim() || undefined;

  function pickFallbackCompatibleProvider(): OpenAICompatibleAdapter | undefined {
    return (
      compatibleProviders.get("openai") ??
      compatibleProviders.get("ollama") ??
      compatibleProviders.get("openai-compatible") ??
      compatibleProviders.values().next().value
    );
  }

  function resolveEmbedTarget(modelId?: string):
    | { kind: "opencode-go"; model: string }
    | { kind: "compatible"; adapter: OpenAICompatibleAdapter; model: string }
    | null {
    const requested = modelId?.trim() || defaultEnvEmbeddingModel;
    if (requested && requested.includes("/")) {
      const { provider, model } = splitModelId(requested);
      if (provider === "opencode-go") {
        return openCodeGo ? { kind: "opencode-go", model } : null;
      }
      const adapter =
        compatibleProviders.get(provider) ??
        compatibleProviders.get("openai-compatible");
      return adapter ? { kind: "compatible", adapter, model } : null;
    }

    if (openCodeGo) {
      return {
        kind: "opencode-go",
        model: requested || DEFAULT_EMBEDDING_MODEL,
      };
    }

    const fallback = pickFallbackCompatibleProvider();
    if (!fallback) {
      return null;
    }

    const fallbackDefaultModel =
      fallback.name === "ollama"
        ? "nomic-embed-text"
        : "text-embedding-3-small";
    return {
      kind: "compatible",
      adapter: fallback,
      model: requested || fallbackDefaultModel,
    };
  }

  return {
    registry,
    getGitHubCopilot: () => copilot,

    getOpenCodeGo() {
      return openCodeGo;
    },

    hasEmbedder(modelId?: string): boolean {
      return resolveEmbedTarget(modelId) !== null;
    },

    async embed(request: GatewayEmbedRequest): Promise<GatewayEmbedResponse> {
      const target = resolveEmbedTarget(request.model);
      if (!target) {
        throw new Error(
          `No embedding provider configured${request.model ? ` for "${request.model}"` : ""}. Set OPENCODE_API_KEY, OPENAI_API_KEY, OLLAMA_BASE_URL, or OPENAI_COMPATIBLE_BASE_URL.`,
        );
      }
      if (target.kind === "opencode-go") {
        const res = await openCodeGo!.embed({
          model: target.model,
          input: request.input,
          dimensions: request.dimensions,
          signal: request.signal,
        });
        return {
          provider: "opencode-go",
          model: res.model,
          embeddings: res.embeddings,
          usage: res.usage,
        };
      }
      const res = await target.adapter.embed({
        model: target.model,
        input: request.input,
        dimensions: request.dimensions,
        signal: request.signal,
      });
      return {
        provider: target.adapter.name,
        model: res.model,
        embeddings: res.embeddings,
        usage: res.usage,
      };
    },

    resolveChatModel(
      modelId: string,
      options: { sessionId: string },
    ): ResolvedChatModel {
      const { provider, model } = splitModelId(modelId);
      const profile = registry.resolve(modelId);

      if (provider === "github-copilot") {
        return { model: copilot.chatModel(model), profile, provider, modelName: model };
      }

      if (provider === "opencode-go") {
        if (!openCodeGo) {
          throw new Error(
            `Model "${modelId}" requires OPENCODE_API_KEY (or explicit openCodeGo config)`,
          );
        }
        return {
          model: openCodeGo.chatModel(model, { sessionId: options.sessionId }),
          profile,
          provider,
          modelName: model,
        };
      }

      const adapter =
        compatibleProviders.get(provider) ??
        compatibleProviders.get("openai-compatible");
      if (!adapter) {
        throw new Error(
          `No provider configured for "${provider}" (model "${modelId}"). Set OPENCODE_API_KEY, OPENAI_COMPATIBLE_BASE_URL, OPENAI_API_KEY, or OPENROUTER_API_KEY.`,
        );
      }

      return {
        model: adapter.chatModel(model),
        profile,
        provider,
        modelName: model,
      };
    },
  };
}
