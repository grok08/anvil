import type { LanguageModel } from "ai";
import type { ModelProfile } from "@anvil/protocol";
import { ANVIL_USER_AGENT, OPENCODE_GO_BASE_URL } from "./constants.ts";
import type { FetchLike } from "./providers/fetch-headers.ts";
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

export interface ModelGateway {
  readonly registry: ModelProfileRegistry;
  getOpenCodeGo(): OpenCodeGoAdapter | undefined;
  resolveChatModel(
    modelId: string,
    options: { sessionId: string },
  ): ResolvedChatModel;
}

export function createModelGateway(config: ModelGatewayConfig = {}): ModelGateway {
  const env = config.env ?? process.env;
  const registry = config.registry ?? defaultModelRegistry;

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

  return {
    registry,

    getOpenCodeGo() {
      return openCodeGo;
    },

    resolveChatModel(
      modelId: string,
      options: { sessionId: string },
    ): ResolvedChatModel {
      const { provider, model } = splitModelId(modelId);
      const profile = registry.resolve(modelId);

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
