import type { ModelProfile, TokenUsage } from "@anvil/protocol";
import type {
  ModelStreamExecutor,
  ModelStreamRequest,
  ModelStreamUsage,
} from "./types.ts";

export function isAbortError(error: unknown): boolean {
  return (
    (error instanceof DOMException && error.name === "AbortError") ||
    (error instanceof Error && error.name === "AbortError")
  );
}

export function elapsedMs(startedAt: number): number {
  return Math.round((performance.now() - startedAt) * 100) / 100;
}

export function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function mergeUsage(
  current: TokenUsage | undefined,
  next: ModelStreamUsage | TokenUsage | undefined,
): TokenUsage | undefined {
  if (!next) {
    return current;
  }
  if (!current) {
    return {
      inputTokens: next.inputTokens,
      outputTokens: next.outputTokens,
      reasoningTokens: next.reasoningTokens ?? 0,
      cachedInputTokens: next.cachedInputTokens ?? 0,
      totalTokens: next.totalTokens,
      costUsd: next.costUsd,
    };
  }
  return {
    inputTokens: current.inputTokens + next.inputTokens,
    outputTokens: current.outputTokens + next.outputTokens,
    reasoningTokens: (current.reasoningTokens ?? 0) + (next.reasoningTokens ?? 0),
    cachedInputTokens:
      (current.cachedInputTokens ?? 0) + (next.cachedInputTokens ?? 0),
    totalTokens: current.totalTokens + next.totalTokens,
    costUsd:
      current.costUsd === undefined || next.costUsd === undefined
        ? undefined
        : current.costUsd + next.costUsd,
  };
}

/** Output-token cap for non-streamed helper calls (critic, sandbox codegen). */
export function helperOutputTokenBudget(profile: ModelProfile): number {
  return (
    profile.calibration.helperMaxOutputTokens ??
    (profile.capabilities.nativeReasoning ? 16_384 : 4_096)
  );
}

/** Runs a non-streamed helper call (critic, codegen) and returns its visible text. */
export async function collectModelText(
  executor: ModelStreamExecutor,
  request: ModelStreamRequest,
): Promise<{ text: string; usage?: ModelStreamUsage }> {
  const stream = executor(request);
  let text = "";
  for await (const chunk of stream.chunks) {
    if (chunk.type === "text-delta") {
      text += chunk.text;
    }
  }
  return { text, usage: await stream.getUsage() };
}
