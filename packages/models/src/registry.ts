import { ModelProfileSchema, type ModelProfile } from "@anvil/protocol";

export const GENERIC_FALLBACK_PROFILE: ModelProfile = ModelProfileSchema.parse({
  id: "openai-compatible/default",
  provider: "openai-compatible",
  contextWindow: 64_000,
  effectiveContextBudget: 32_000,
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
});

const RAW_BUILTIN_PROFILES: ModelProfile[] = [
  {
    id: "opencode-go/deepseek-v4.1-flash",
    provider: "opencode-go",
    tier: "fast",
    contextWindow: 128_000,
    effectiveContextBudget: 48_000,
    capabilities: {
      nativeReasoning: true,
      strictJsonSchema: false,
      parallelToolCalls: true,
      vision: false,
    },
    calibration: {
      verbosityBias: "verbose",
      needsExplicitOutlineOnDeep: true,
      // M4 evals: the critic caught real numeric/unsupported-claim defects on deep research
      // and repairs never regressed a rubric item, so keep the critic on.
      needsCriticOnDeep: true,
      recommendedTemperature: 0.3,
      maxToolSchemaDepth: 3,
      // M4 evals: 4k caps let 4–9k hidden reasoning tokens empty or truncate sandbox scripts.
      helperMaxOutputTokens: 16_384,
    },
  },
  {
    id: "opencode-go/hy4-flash-free",
    provider: "opencode-go",
    contextWindow: 128_000,
    effectiveContextBudget: 32_000,
    capabilities: {
      nativeReasoning: false,
      strictJsonSchema: false,
      parallelToolCalls: true,
      vision: false,
    },
    calibration: {
      verbosityBias: "verbose",
      needsExplicitOutlineOnDeep: true,
      needsCriticOnDeep: true,
      recommendedTemperature: 0.2,
      maxToolSchemaDepth: 2,
    },
  },
  {
    id: "opencode-go/glm-5.3",
    provider: "opencode-go",
    contextWindow: 128_000,
    effectiveContextBudget: 64_000,
    capabilities: {
      nativeReasoning: true,
      strictJsonSchema: true,
      parallelToolCalls: true,
      vision: false,
    },
    calibration: {
      verbosityBias: "balanced",
      needsExplicitOutlineOnDeep: true,
      needsCriticOnDeep: true,
      recommendedTemperature: 0.3,
      maxToolSchemaDepth: 4,
    },
  },
  {
    id: "opencode-go/kimi-k3.1-pro",
    provider: "opencode-go",
    contextWindow: 256_000,
    effectiveContextBudget: 96_000,
    capabilities: {
      nativeReasoning: true,
      strictJsonSchema: true,
      parallelToolCalls: true,
      vision: true,
    },
    calibration: {
      verbosityBias: "balanced",
      needsExplicitOutlineOnDeep: false,
      needsCriticOnDeep: true,
      recommendedTemperature: 0.3,
      maxToolSchemaDepth: 5,
    },
  },
  ...["gpt-6.1-terra", "gpt-6.2-sol", "claude-sonnet-5.5", "gemini-4-neon", "gpt-6-luna"].map(
    (model): ModelProfile => ({
      ...GENERIC_FALLBACK_PROFILE,
      id: "github-copilot/" + model,
      provider: "github-copilot",
      tier: "frontier",
      contextWindow: 128_000,
      effectiveContextBudget: 64_000,
      capabilities: {
        nativeReasoning: true,
        strictJsonSchema: true,
        parallelToolCalls: true,
        vision: true,
      },
      calibration: { ...GENERIC_FALLBACK_PROFILE.calibration, needsCriticOnDeep: false },
    }),
  ),
  GENERIC_FALLBACK_PROFILE,
];

export const BUILTIN_MODEL_PROFILES: readonly ModelProfile[] =
  RAW_BUILTIN_PROFILES.map((profile) => ModelProfileSchema.parse(profile));

export function splitModelId(modelId: string): {
  provider: string;
  model: string;
} {
  const slashIndex = modelId.indexOf("/");
  if (slashIndex <= 0 || slashIndex === modelId.length - 1) {
    return { provider: "openai-compatible", model: modelId };
  }
  return {
    provider: modelId.slice(0, slashIndex),
    model: modelId.slice(slashIndex + 1),
  };
}

export class ModelProfileRegistry {
  private readonly profiles = new Map<string, ModelProfile>();

  constructor(initialProfiles: readonly ModelProfile[] = BUILTIN_MODEL_PROFILES) {
    for (const profile of initialProfiles) {
      this.register(profile);
    }
  }

  register(profile: ModelProfile): void {
    const validated = ModelProfileSchema.parse(profile);
    this.profiles.set(validated.id, validated);
  }

  get(modelId: string): ModelProfile | undefined {
    return this.profiles.get(modelId);
  }

  resolve(modelId: string): ModelProfile {
    const exact = this.profiles.get(modelId);
    if (exact) {
      return exact;
    }

    const { provider, model } = splitModelId(modelId);
    for (const candidate of this.profiles.values()) {
      const candidateParts = splitModelId(candidate.id);
      if (candidateParts.model === model) {
        return {
          ...candidate,
          id: modelId,
          provider,
        };
      }
    }

    return {
      ...GENERIC_FALLBACK_PROFILE,
      id: modelId,
      provider,
    };
  }

  list(): ModelProfile[] {
    return Array.from(this.profiles.values());
  }
}

export const defaultModelRegistry = new ModelProfileRegistry();

export function getModelProfile(modelId: string): ModelProfile | undefined {
  return defaultModelRegistry.get(modelId);
}

export function resolveModelProfile(modelId: string): ModelProfile {
  return defaultModelRegistry.resolve(modelId);
}

export function listModelProfiles(): ModelProfile[] {
  return defaultModelRegistry.list();
}
