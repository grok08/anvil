import {
  createMemoryCurator,
  type MemoryCurator,
  type MemoryEmbedder,
  type MemoryExtractionGenerator,
  type MemoryRelevanceDecider,
  type MemoryStore,
} from "@anvil/memory";
import {
  DEFAULT_CHAT_MODEL,
  DEFAULT_DECISION_MODEL,
  type DecisionQuestion,
  type ModelGateway,
} from "@anvil/models";
import { generateText } from "ai";

export interface ModelBackedMemoryCuratorOptions {
  store: MemoryStore;
  gateway: ModelGateway;
  decisionModel?: string;
  embeddingModel?: string;
  extractorModelId?: string;
  enableDecider?: boolean;
  enableEmbedder?: boolean;
  enableExtractor?: boolean;
  defaultTokenBudget?: number;
  minFactConfidence?: number;
  episodeSimilarityThreshold?: number;
}

export function createModelBackedMemoryCurator(
  options: ModelBackedMemoryCuratorOptions,
): MemoryCurator {
  const { store, gateway } = options;
  const openCodeGo = gateway.getOpenCodeGo();
  const decisionModel = options.decisionModel ?? DEFAULT_DECISION_MODEL;
  const embeddingModel = options.embeddingModel;
  const extractorModelId = options.extractorModelId ?? DEFAULT_CHAT_MODEL;

  const decider: MemoryRelevanceDecider | undefined =
    openCodeGo && options.enableDecider !== false
      ? async ({ query, candidates, signal }) => {
          const questions: Record<string, DecisionQuestion> = {};
          for (const candidate of candidates) {
            questions[candidate.id] = {
              type: "noul",
              instructions: `Would knowing this stored fact about the user (${candidate.entity}: "${candidate.statement}") meaningfully change or personalize the best answer to the user's current request? Answer YES only if it directly applies to the user's question, environment, preferences, or constraints. Answer NO if it is unrelated background trivia.`,
            };
          }

          const timeoutSignal = AbortSignal.timeout(10_000);
          const combinedSignal = signal
            ? AbortSignal.any([signal, timeoutSignal])
            : timeoutSignal;

          const response = await openCodeGo.decide({
            model: decisionModel,
            state: `User query: ${query}`,
            questions,
            signal: combinedSignal,
          });

          const scores: Record<string, number> = {};
          for (const candidate of candidates) {
            const ans = response.answers[candidate.id];
            if (!ans) {
              scores[candidate.id] = 0;
            } else if (typeof ans.score === "number") {
              scores[candidate.id] = ans.score;
            } else {
              scores[candidate.id] = ans.value ? 1 : 0;
            }
          }
          return scores;
        }
      : undefined;

  const embedder: MemoryEmbedder | undefined =
    options.enableEmbedder !== false && gateway.hasEmbedder(embeddingModel)
      ? async (texts, opts) => {
          const timeoutSignal = AbortSignal.timeout(25_000);
          const combinedSignal = opts?.signal
            ? AbortSignal.any([opts.signal, timeoutSignal])
            : timeoutSignal;
          const res = await gateway.embed({
            model: embeddingModel,
            input: [...texts],
            signal: combinedSignal,
          });
          return res.embeddings;
        }
      : undefined;

  const extractor: MemoryExtractionGenerator | undefined =
    options.enableExtractor !== false
      ? async ({ system, prompt, signal }) => {
          const resolved = gateway.resolveChatModel(extractorModelId, {
            sessionId: "anvil-memory-extractor",
          });
          const timeoutSignal = AbortSignal.timeout(15_000);
          const combinedSignal = signal
            ? AbortSignal.any([signal, timeoutSignal])
            : timeoutSignal;

          const result = await generateText({
            model: resolved.model,
            temperature: 0,
            reasoning: resolved.profile.capabilities.nativeReasoning
              ? "low"
              : undefined,
            maxOutputTokens: 1_200,
            abortSignal: combinedSignal,
            system,
            prompt,
          });
          return result.text;
        }
      : undefined;

  return createMemoryCurator({
    store,
    decider,
    embedder,
    extractor,
    defaultTokenBudget: options.defaultTokenBudget,
    minFactConfidence: options.minFactConfidence,
    episodeSimilarityThreshold: options.episodeSimilarityThreshold,
  });
}
