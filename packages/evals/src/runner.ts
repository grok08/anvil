import {
  createAdaptiveRouter,
  createModelBackedMemoryCurator,
  TurnEngine,
  type ConversationMessage,
  type TurnCodeSandbox,
  type TurnResearcher,
  type TurnRouter,
} from "@anvil/engine";
import { InMemoryStore } from "@anvil/memory";
import {
  DEFAULT_CHAT_MODEL,
  createModelGateway,
  type ModelGateway,
} from "@anvil/models";
import {
  createDefaultUserProfile,
  DEFAULT_EXPERIMENT_FLAGS,
  RAW_BASELINE_FLAGS,
  type ExperimentFlags,
  type MemoryCitation,
  type SourceRecord,
} from "@anvil/protocol";
import {
  createBuiltinSkillRegistry,
  type SkillRegistry,
} from "@anvil/skills";
import {
  createDefaultCodeSandbox,
  createReadabilityPageExtractor,
  createResearchPipelineFromEnv,
} from "@anvil/tools";
import { streamText, type LanguageModel, type ModelMessage } from "ai";
import { analyzeCitations, computeCaseCitationAccuracy } from "./citations.ts";
import { createHeuristicJudge, createModelJudge, type EvalJudge } from "./judge.ts";
import { estimateTurnCostUsd } from "./pricing.ts";
import { buildScorecard, median } from "./scorecard.ts";
import { GOLDEN_EVAL_SUITE } from "./suite/golden.ts";
import { selectSuiteCases } from "./suites.ts";
import type {
  CaseExecutionResult,
  EvalArm,
  EvalCase,
  EvalCategory,
  EvalRunScorecard,
  EvalSuiteName,
  TurnResponseRecord,
} from "./types.ts";

export const DEFAULT_CROSS_FAMILY_JUDGE_MODEL = "opencode-go/gpt-6-luna";

export interface ArmExecutionInput {
  evalCase: EvalCase;
  arm: EvalArm;
  modelId: string;
  flags: ExperimentFlags;
  sessionId: string;
}

export type ArmExecutor = (
  input: ArmExecutionInput,
) => Promise<TurnResponseRecord[]>;

export interface EvalRunOptions {
  arm?: EvalArm;
  modelId?: string;
  judgeModelId?: string;
  judge?: EvalJudge;
  flags?: ExperimentFlags;
  cases?: readonly EvalCase[];
  suite?: EvalSuiteName;
  categories?: readonly EvalCategory[];
  caseIds?: readonly string[];
  limit?: number;
  concurrency?: number;
  gateway?: ModelGateway;
  executor?: ArmExecutor;
  runId?: string;
  onCaseFinished?: (
    result: CaseExecutionResult,
    index: number,
    total: number,
  ) => void;
}

export function buildNaiveMemorySystemPrompt(
  evalCase: EvalCase,
): string | undefined {
  const parts: string[] = [];
  if (evalCase.seedProfile) {
    parts.push("User Profile:", JSON.stringify(evalCase.seedProfile, null, 2));
  }
  if (evalCase.seedFacts && evalCase.seedFacts.length > 0) {
    parts.push(
      "Stored User Memories:",
      ...evalCase.seedFacts.map(
        (fact) => `- [${fact.bucket}] (${fact.entity}): ${fact.statement}`,
      ),
    );
  }
  if (parts.length === 0) return undefined;
  return [
    "You have access to the following stored user profile and memory notes. Use them to personalize your answer:",
    ...parts,
  ].join("\n");
}

export function createRawModelExecutor(
  resolveModel: (modelId: string, sessionId: string) => LanguageModel,
): ArmExecutor {
  return async ({ evalCase, arm, modelId, sessionId }) => {
    const model = resolveModel(modelId, sessionId);
    const messages: ModelMessage[] = [];
    const responses: TurnResponseRecord[] = [];
    const systemPrompt =
      arm === "baseline-naive-memory"
        ? buildNaiveMemorySystemPrompt(evalCase)
        : undefined;

    for (const prompt of evalCase.turns) {
      messages.push({ role: "user", content: prompt });
      const started = performance.now();
      let ttftMs: number | null = null;
      let text = "";

      const stream = streamText({
        model,
        system: systemPrompt,
        messages,
      });

      for await (const delta of stream.textStream) {
        if (ttftMs === null && delta.length > 0) {
          ttftMs = performance.now() - started;
        }
        text += delta;
      }

      const latencyMs = performance.now() - started;
      const usage = await stream.usage;
      const inputTokens = usage.inputTokens ?? 0;
      const cachedInputTokens = usage.inputTokenDetails?.cacheReadTokens ?? 0;
      const outputTokens = usage.outputTokens ?? 0;
      const reasoningTokens = usage.outputTokenDetails?.reasoningTokens ?? 0;
      const textTokens =
        usage.outputTokenDetails?.textTokens ??
        Math.max(0, outputTokens - reasoningTokens);
      const costUsd = estimateTurnCostUsd({
        modelId,
        inputTokens,
        cachedInputTokens,
        outputTokens,
        rawUsage: usage.raw,
      });

      messages.push({ role: "assistant", content: text });
      responses.push({
        prompt,
        response: text,
        ttftMs: Math.round((ttftMs ?? latencyMs) * 100) / 100,
        latencyMs: Math.round(latencyMs * 100) / 100,
        inputTokens,
        cachedInputTokens,
        outputTokens,
        reasoningTokens,
        textTokens,
        costUsd,
        citationStats: analyzeCitations(text, 0),
      });
    }

    return responses;
  };
}

function seedEvalMemoryStore(evalCase: EvalCase, userId: string): InMemoryStore {
  const store = new InMemoryStore();
  if (evalCase.seedProfile) {
    const base = createDefaultUserProfile(userId);
    store.upsertUserProfile({
      userId,
      customInstructions:
        evalCase.seedProfile.customInstructions ?? base.customInstructions,
      expertiseMap: {
        ...base.expertiseMap,
        ...(evalCase.seedProfile.expertiseMap ?? {}),
      },
      stylePreferences: {
        ...base.stylePreferences,
        ...(evalCase.seedProfile.stylePreferences ?? {}),
      },
      updatedAt: evalCase.seedProfile.updatedAt ?? base.updatedAt,
    });
  }

  if (evalCase.seedFacts) {
    evalCase.seedFacts.forEach((fact, index) => {
      store.insertFact({
        id: `seed_${evalCase.id}_${index + 1}`,
        userId,
        ...fact,
      });
    });
  }

  return store;
}

export function createAnvilEngineExecutor(options: {
  gateway: ModelGateway;
  skills: SkillRegistry;
  router?: TurnRouter;
  researcher?: TurnResearcher;
  /** Code sandbox for codeSandbox/selectiveVerify turns; null disables it. Defaults to LocalWasmSandbox (or Docker via ANVIL_SANDBOX). */
  sandbox?: TurnCodeSandbox | null;
}): ArmExecutor {
  const router =
    options.router ?? createAdaptiveRouter({ gateway: options.gateway });
  const researcher =
    options.researcher !== undefined
      ? options.researcher
      : createResearchPipelineFromEnv();
  const pageExtractor = createReadabilityPageExtractor();
  const sandbox =
    options.sandbox === null
      ? undefined
      : (options.sandbox ?? createDefaultCodeSandbox());

  return async ({ evalCase, modelId, flags, sessionId }) => {
    const userId = `eval_user_${evalCase.id}`;
    const store = seedEvalMemoryStore(evalCase, userId);
    const memory = createModelBackedMemoryCurator({
      store,
      gateway: options.gateway,
      extractorModelId: modelId === "auto" ? DEFAULT_CHAT_MODEL : modelId,
    });

    const engine = new TurnEngine({
      gateway: options.gateway,
      skills: options.skills,
      router,
      researcher,
      pageExtractor,
      sandbox,
      memory,
    });

    const history: ConversationMessage[] = [];
    const responses: TurnResponseRecord[] = [];

    for (const prompt of evalCase.turns) {
      const handle = engine.runTurn({
        threadId: sessionId,
        userId,
        projectId: evalCase.projectId ?? null,
        projectCustomInstructions: evalCase.projectCustomInstructions,
        memoryMode: "full",
        awaitMemoryExtraction: true,
        input: prompt,
        history,
        modelId,
        flags,
      });

      const registeredSources: SourceRecord[] = [];
      const memoryCitations: MemoryCitation[] = [];
      for await (const event of handle.events) {
        if (event.type === "source/registered") {
          registeredSources.push(event.source);
        } else if (event.type === "memory/applied") {
          memoryCitations.push(...event.citations);
        }
      }

      const result = await handle.done;
      if (result.status === "failed") {
        throw new Error(result.error?.message ?? "Turn execution failed");
      }

      const inputTokens = result.usage?.inputTokens ?? 0;
      const cachedInputTokens = result.usage?.cachedInputTokens ?? 0;
      const outputTokens = result.usage?.outputTokens ?? 0;
      const reasoningTokens = result.usage?.reasoningTokens ?? 0;
      const textTokens = Math.max(0, outputTokens - reasoningTokens);
      const costUsd = estimateTurnCostUsd({
        modelId: result.modelId,
        inputTokens,
        cachedInputTokens,
        outputTokens,
      });

      history.push({ role: "user", content: prompt });
      history.push({ role: "assistant", content: result.assistantText });

      responses.push({
        prompt,
        effort: result.route.effort,
        resolvedModelId: result.modelId,
        response: result.assistantText,
        ttftMs: result.ttftMs ?? result.latencyMs,
        latencyMs: result.latencyMs,
        inputTokens,
        cachedInputTokens,
        outputTokens,
        reasoningTokens,
        textTokens,
        costUsd,
        citationStats: analyzeCitations(
          result.assistantText,
          registeredSources.length,
        ),
        sources: registeredSources.length > 0 ? registeredSources : undefined,
        memoryCitations: memoryCitations.length > 0 ? memoryCitations : undefined,
        attempts: result.attempts.length > 0 ? [...result.attempts] : undefined,
      });
    }

    return responses;
  };
}

export function selectEvalCases(options: {
  cases?: readonly EvalCase[];
  suite?: EvalSuiteName;
  categories?: readonly EvalCategory[];
  caseIds?: readonly string[];
  limit?: number;
}): EvalCase[] {
  let selected = selectSuiteCases(
    options.suite ?? "full",
    options.cases ?? GOLDEN_EVAL_SUITE,
  );

  if (options.categories && options.categories.length > 0) {
    const allowed = new Set(options.categories);
    selected = selected.filter((c) => allowed.has(c.category));
  }

  if (options.caseIds && options.caseIds.length > 0) {
    const wanted = new Set(options.caseIds);
    selected = selected.filter((c) => wanted.has(c.id));
  }

  if (options.limit !== undefined && options.limit >= 0) {
    selected = selected.slice(0, options.limit);
  }

  return selected;
}

export function defaultFlagsForArm(arm: EvalArm): ExperimentFlags {
  return arm === "anvil-flash"
    ? { ...DEFAULT_EXPERIMENT_FLAGS }
    : { ...RAW_BASELINE_FLAGS };
}

export function createRunId(arm: EvalArm, label?: string): string {
  const stamp = new Date()
    .toISOString()
    .replace(/[:.]/g, "-")
    .replace("T", "_")
    .replace("Z", "");
  return label ? `${stamp}_${arm}-${label}` : `${stamp}_${arm}`;
}

export async function runEvalSuite(
  options: EvalRunOptions = {},
): Promise<EvalRunScorecard> {
  const arm: EvalArm = options.arm ?? "baseline-raw";
  const modelId = options.modelId ?? DEFAULT_CHAT_MODEL;
  const flags = options.flags ?? defaultFlagsForArm(arm);
  const runId = options.runId ?? createRunId(arm);
  const startedAt = new Date().toISOString();
  const cases = selectEvalCases({
    cases: options.cases,
    suite: options.suite,
    categories: options.categories,
    caseIds: options.caseIds,
    limit: options.limit,
  });

  if (cases.length === 0) {
    throw new Error("No eval cases matched the provided filters");
  }

  const gateway = options.gateway ?? createModelGateway();
  const ownedSandbox =
    !options.executor && arm === "anvil-flash"
      ? createDefaultCodeSandbox()
      : undefined;
  const executor: ArmExecutor =
    options.executor ??
    (arm === "anvil-flash"
      ? createAnvilEngineExecutor({
          gateway,
          skills: await createBuiltinSkillRegistry(),
          sandbox: ownedSandbox ?? null,
        })
      : createRawModelExecutor(
          (id, sessionId) => gateway.resolveChatModel(id, { sessionId }).model,
        ));

  const resolvedJudgeModelId =
    options.judgeModelId ?? DEFAULT_CROSS_FAMILY_JUDGE_MODEL;
  const judge: EvalJudge =
    options.judge ??
    (resolvedJudgeModelId === "heuristic" || resolvedJudgeModelId === "none"
      ? createHeuristicJudge()
      : createModelJudge({
          model: gateway.resolveChatModel(resolvedJudgeModelId, {
            sessionId: `eval-judge-${runId}`,
          }).model,
          modelId: resolvedJudgeModelId,
        }));

  const concurrency = Math.max(
    1,
    Math.min(options.concurrency ?? 3, cases.length),
  );
  const results: CaseExecutionResult[] = new Array(cases.length);
  let cursor = 0;
  let completedCount = 0;

  async function worker(): Promise<void> {
    while (true) {
      const index = cursor++;
      if (index >= cases.length) {
        return;
      }

      const evalCase = cases[index]!;
      const sessionId = `eval-${runId}-${evalCase.id}`;
      const requiresCitations = evalCase.requiresCitations ?? false;

      try {
        const turnResponses = await executor({
          evalCase,
          arm,
          modelId,
          flags,
          sessionId,
        });
        const verdict = await judge.evaluate({ evalCase, turnResponses });
        const totalLatencyMs = turnResponses.reduce(
          (sum, t) => sum + t.latencyMs,
          0,
        );
        const totalInputTokens = turnResponses.reduce(
          (sum, t) => sum + t.inputTokens,
          0,
        );
        const totalOutputTokens = turnResponses.reduce(
          (sum, t) => sum + t.outputTokens,
          0,
        );
        const totalReasoningTokens = turnResponses.reduce(
          (sum, t) => sum + t.reasoningTokens,
          0,
        );
        const totalTextTokens = turnResponses.reduce(
          (sum, t) => sum + t.textTokens,
          0,
        );
        const totalCostUsd =
          Math.round(
            turnResponses.reduce((sum, t) => sum + t.costUsd, 0) * 1_000_000,
          ) / 1_000_000;
        const citationAccuracy = turnResponses.some((turn) => turn.citationValidationUnavailable)
          ? null : computeCaseCitationAccuracy(
          turnResponses.map((t) => t.citationStats),
          requiresCitations,
        );

        results[index] = {
          caseId: evalCase.id,
          category: evalCase.category,
          arm,
          modelId,
          requiresCitations,
          turnResponses,
          totalLatencyMs: Math.round(totalLatencyMs * 100) / 100,
          medianTtftMs:
            Math.round(median(turnResponses.map((t) => t.ttftMs)) * 100) / 100,
          totalInputTokens,
          totalOutputTokens,
          totalReasoningTokens,
          totalTextTokens,
          totalCostUsd,
          citationAccuracy,
          verdict,
        };
      } catch (error) {
        const message =
          error instanceof Error ? error.message : String(error);
        results[index] = {
          caseId: evalCase.id,
          category: evalCase.category,
          arm,
          modelId,
          requiresCitations,
          turnResponses: [],
          totalLatencyMs: 0,
          medianTtftMs: 0,
          totalInputTokens: 0,
          totalOutputTokens: 0,
          totalReasoningTokens: 0,
          totalTextTokens: 0,
          totalCostUsd: 0,
          citationAccuracy: requiresCitations ? 0 : null,
          verdict: {
            casePassed: false,
            rubricPassRate: 0,
            forbiddenViolationCount: 0,
            rubricResults: evalCase.rubric.map((criterion) => ({
              criterion,
              passed: false,
              reason: `Execution error: ${message}`,
            })),
            forbiddenViolations: (evalCase.forbiddenBehaviors ?? []).map(
              (behavior) => ({
                behavior,
                violated: false,
                reason: "Skipped due to execution error",
              }),
            ),
            notes: `Case errored: ${message}`,
          },
          error: message,
        };
      }

      completedCount += 1;
      options.onCaseFinished?.(results[index]!, completedCount, cases.length);
    }
  }

  try {
    await Promise.all(Array.from({ length: concurrency }, () => worker()));
  } finally {
    if (
      ownedSandbox &&
      "dispose" in ownedSandbox &&
      typeof ownedSandbox.dispose === "function"
    ) {
      ownedSandbox.dispose();
    }
  }

  return buildScorecard({
    runId,
    startedAt,
    completedAt: new Date().toISOString(),
    arm,
    modelId,
    judgeModelId: judge.modelId,
    flags,
    results,
  });
}
