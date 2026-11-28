import { splitModelId } from "@anvil/models";

export interface ModelTokenPricing {
  inputPerMillionUsd: number;
  cachedInputPerMillionUsd: number;
  outputPerMillionUsd: number;
}

// List prices per 1M tokens synced from OpenCode Go /v1/models (2026-11-28)
const MODEL_PRICING_PER_MILLION: Record<string, ModelTokenPricing> = {
  "deepseek-v4.1-flash": {
    inputPerMillionUsd: 0.15,
    cachedInputPerMillionUsd: 0.003,
    outputPerMillionUsd: 0.6,
  },
  "deepseek-v4-pro": {
    inputPerMillionUsd: 0.66,
    cachedInputPerMillionUsd: 0.022,
    outputPerMillionUsd: 1.98,
  },
  "hy4-flash-free": {
    inputPerMillionUsd: 0,
    cachedInputPerMillionUsd: 0,
    outputPerMillionUsd: 0,
  },
  "gpt-6-luna": {
    inputPerMillionUsd: 0.1,
    cachedInputPerMillionUsd: 0.01,
    outputPerMillionUsd: 0.5,
  },
  "claude-haiku-5-5": {
    inputPerMillionUsd: 0.1,
    cachedInputPerMillionUsd: 0.01,
    outputPerMillionUsd: 0.5,
  },
  "glm-5.3": {
    inputPerMillionUsd: 1.4,
    cachedInputPerMillionUsd: 0.26,
    outputPerMillionUsd: 4.4,
  },
  "glm-5.3-flash": {
    inputPerMillionUsd: 0.15,
    cachedInputPerMillionUsd: 0.03,
    outputPerMillionUsd: 0.5,
  },
  "qwen4-max": {
    inputPerMillionUsd: 1.5,
    cachedInputPerMillionUsd: 0.075,
    outputPerMillionUsd: 4.5,
  },
  "grok-4.7": {
    inputPerMillionUsd: 2.0,
    cachedInputPerMillionUsd: 0.5,
    outputPerMillionUsd: 6.0,
  },
  "kimi-k3.1-pro": {
    inputPerMillionUsd: 2.0,
    cachedInputPerMillionUsd: 0.2,
    outputPerMillionUsd: 10.0,
  },
  "gemini-4-argon": {
    inputPerMillionUsd: 2.0,
    cachedInputPerMillionUsd: 0.1,
    outputPerMillionUsd: 10.0,
  },
};

export function lookupModelPricing(
  modelId: string,
): ModelTokenPricing | undefined {
  const { model } = splitModelId(modelId);
  return MODEL_PRICING_PER_MILLION[model] ?? MODEL_PRICING_PER_MILLION[modelId];
}

export function extractProviderListCostUsd(rawUsage: unknown): number | undefined {
  if (!rawUsage || typeof rawUsage !== "object") return undefined;
  const record = rawUsage as Record<string, unknown>;
  const opencode = record.opencode;
  if (opencode && typeof opencode === "object") {
    const listCost = (opencode as Record<string, unknown>).list_cost;
    if (typeof listCost === "number" && Number.isFinite(listCost) && listCost >= 0) {
      return listCost;
    }
  }
  const directCost = record.cost;
  if (
    typeof directCost === "number" &&
    Number.isFinite(directCost) &&
    directCost > 0
  ) {
    return directCost;
  }
  return undefined;
}

export function estimateTurnCostUsd(input: {
  modelId: string;
  inputTokens: number;
  cachedInputTokens: number;
  outputTokens: number;
  rawUsage?: unknown;
}): number {
  const providerCost = extractProviderListCostUsd(input.rawUsage);
  if (providerCost !== undefined) {
    return Math.round(providerCost * 1_000_000) / 1_000_000;
  }

  const pricing = lookupModelPricing(input.modelId);
  if (!pricing) return 0;

  const cached = Math.min(input.cachedInputTokens, input.inputTokens);
  const uncached = Math.max(0, input.inputTokens - cached);
  const usd =
    (uncached * pricing.inputPerMillionUsd +
      cached * pricing.cachedInputPerMillionUsd +
      input.outputTokens * pricing.outputPerMillionUsd) /
    1_000_000;

  return Math.round(usd * 1_000_000) / 1_000_000;
}
