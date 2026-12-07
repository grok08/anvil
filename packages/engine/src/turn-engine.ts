import type { MemoryCurator } from "@anvil/memory";
import {
  DEFAULT_CHAT_MODEL,
  createModelGateway,
  type ModelGateway,
} from "@anvil/models";
import {
  DEFAULT_EXPERIMENT_FLAGS,
  isFastPathRoute,
  type AttemptRecord,
  type EffortTier,
  type ExperimentFlags,
  type MemoryCitation,
  type MemoryProposal,
  type ModelProfile,
  type RouteDecision,
  type SourceRecord,
  type ThreadMemoryMode,
  type TokenUsage,
  type TurnCompletionStatus,
  type TurnError,
  type TurnEvent,
  type TurnResourceHandle,
} from "@anvil/protocol";
import { SkillRegistry, type LoadedSkill } from "@anvil/skills";
import { streamText, type ModelMessage } from "ai";
import { MAX_ARTIFACT_BYTES, parseArtifact } from "./artifact.ts";
import { AsyncEventQueue } from "./async-queue.ts";
import { CitationStreamFilter } from "./citation-validator.ts";
import {
  elapsedMs,
  errorMessage,
  isAbortError,
  mergeUsage,
} from "./model-calls.ts";
import {
  buildCoverageFollowUpQueries,
  buildRequirementSearchQueries,
  deriveAnswerChecklist,
  deriveAtomicRequirements,
  evaluateRequirementCoverage,
} from "./planner.ts";
import { compileTurnPrompt } from "./prompt-compiler.ts";
import { createHeuristicRouter } from "./router.ts";
import {
  isCodeTask,
  runComputationStep,
  runDraftCodeCheck,
  type SandboxEvidence,
  type SandboxStepContext,
} from "./sandbox-runner.ts";
import {
  ActiveTurnError,
  SteerConflictError,
  type ConversationMessage,
  type ModelStreamChunk,
  type ModelStreamExecutor,
  type ModelStreamRequest,
  type ModelStreamResult,
  type ModelStreamUsage,
  type ReasoningEffortLevel,
  type RunTurnInput,
  type SteerTurnInput,
  type TurnCodeSandbox,
  type TurnCritic,
  type TurnExecutionHandle,
  type TurnExecutionResult,
  type TurnResearcher,
  type TurnRouter,
} from "./types.ts";
import { buildRepairRequest, runModelCritic } from "./verifier.ts";

/** Total evidence budget for one coverage follow-up round, across all sources. */
const FOLLOW_UP_EVIDENCE_BUDGET = 24_000;

export interface TurnEngineOptions {
  gateway?: ModelGateway;
  skills?: SkillRegistry;
  router?: TurnRouter;
  researcher?: TurnResearcher;
  memory?: MemoryCurator;
  sandbox?: TurnCodeSandbox;
  /** Overrides the model-backed critic (tests, custom verifiers). */
  critic?: TurnCritic;
  defaultModelId?: string;
  defaultFlags?: ExperimentFlags;
  streamExecutor?: ModelStreamExecutor;
  idGenerator?: (prefix: string) => string;
}

interface ActiveTurnRecord {
  threadId: string;
  userId: string;
  memoryMode: ThreadMemoryMode;
  turnId: string;
  userInput: string;
  history: readonly ConversationMessage[];
  modelId: string;
  flags: ExperimentFlags;
  abortController: AbortController;
  stopReason: "interrupted" | "steered" | null;
  resources: TurnResourceHandle[];
  done: Promise<TurnExecutionResult>;
}

function defaultIdGenerator(prefix: string): string {
  return `${prefix}_${crypto.randomUUID().replace(/-/g, "").slice(0, 16)}`;
}

function resolveReasoningEffort(
  profile: ModelProfile,
  effort: EffortTier,
): ReasoningEffortLevel | undefined {
  if (!profile.capabilities.nativeReasoning) {
    return undefined;
  }
  if (effort === "instant") {
    return "low";
  }
  if (effort === "grounded") {
    return "medium";
  }
  return "provider-default";
}

export function createAiSdkStreamExecutor(): ModelStreamExecutor {
  return (request: ModelStreamRequest): ModelStreamResult => {
    const messages: ModelMessage[] = request.messages.map((msg) => ({
      role: msg.role,
      content: msg.content,
    }));

    const result = streamText({
      model: request.model,
      system: request.system,
      messages,
      temperature: request.temperature,
      reasoning: request.reasoning,
      maxOutputTokens: request.maxOutputTokens,
      abortSignal: request.abortSignal,
    });

    async function* iterateChunks(): AsyncIterable<ModelStreamChunk> {
      // fullStream reports provider failures as parts. Some are recoverable (e.g. one
      // unparseable SSE chunk), so only surface them when the call produced no text at all.
      let streamError: unknown;
      let sawText = false;
      for await (const part of result.fullStream) {
        if (part.type === "reasoning-delta" && part.text.length > 0) {
          yield { type: "reasoning-delta", text: part.text };
        } else if (part.type === "text-delta" && part.text.length > 0) {
          sawText = true;
          yield { type: "text-delta", text: part.text };
        } else if (part.type === "error") {
          streamError = part.error;
        }
      }
      if (!sawText && streamError !== undefined) {
        throw streamError instanceof Error ? streamError : new Error(String(streamError));
      }
    }

    return {
      chunks: iterateChunks(),
      async getUsage(): Promise<ModelStreamUsage | undefined> {
        try {
          const usage = await result.usage;
          const inputTokens = usage.inputTokens ?? 0;
          const outputTokens = usage.outputTokens ?? 0;
          const reasoningTokens = usage.outputTokenDetails?.reasoningTokens ?? 0;
          const cachedInputTokens = usage.inputTokenDetails?.cacheReadTokens ?? 0;
          const totalTokens = usage.totalTokens ?? inputTokens + outputTokens;
          return {
            inputTokens,
            outputTokens,
            reasoningTokens,
            cachedInputTokens,
            totalTokens,
          };
        } catch {
          return undefined;
        }
      },
    };
  };
}

function toTurnError(error: unknown): TurnError {
  if (error && typeof error === "object") {
    const maybe = error as {
      name?: unknown;
      message?: unknown;
      retryable?: unknown;
      errorType?: unknown;
    };
    const code =
      typeof maybe.errorType === "string" && maybe.errorType.length > 0
        ? maybe.errorType
        : typeof maybe.name === "string" && maybe.name.length > 0
          ? maybe.name
          : "TurnExecutionError";
    const message =
      typeof maybe.message === "string" && maybe.message.length > 0
        ? maybe.message
        : String(error);
    const retryable =
      typeof maybe.retryable === "boolean" ? maybe.retryable : false;
    return { code, message, retryable };
  }
  return {
    code: "TurnExecutionError",
    message: String(error),
    retryable: false,
  };
}

export class TurnEngine {
  private readonly gateway: ModelGateway;
  private readonly skills: SkillRegistry;
  private readonly router: TurnRouter;
  private readonly researcher?: TurnResearcher;
  private readonly memory?: MemoryCurator;
  private readonly defaultModelId: string;
  private readonly defaultFlags: ExperimentFlags;
  private readonly streamExecutor: ModelStreamExecutor;
  private readonly sandbox?: TurnCodeSandbox;
  private readonly critic?: TurnCritic;
  private readonly nextId: (prefix: string) => string;
  private readonly activeTurns = new Map<string, ActiveTurnRecord>();

  constructor(options: TurnEngineOptions = {}) {
    this.gateway = options.gateway ?? createModelGateway();
    this.skills = options.skills ?? new SkillRegistry();
    this.router = options.router ?? createHeuristicRouter();
    this.researcher = options.researcher;
    this.memory = options.memory;
    this.sandbox = options.sandbox;
    this.critic = options.critic;
    this.defaultModelId = options.defaultModelId ?? DEFAULT_CHAT_MODEL;
    this.defaultFlags = options.defaultFlags ?? { ...DEFAULT_EXPERIMENT_FLAGS };
    this.streamExecutor =
      options.streamExecutor ?? createAiSdkStreamExecutor();
    this.nextId = options.idGenerator ?? defaultIdGenerator;
  }

  getActiveTurnId(threadId: string): string | null {
    return this.activeTurns.get(threadId)?.turnId ?? null;
  }

  isTurnActive(threadId: string): boolean {
    return this.activeTurns.has(threadId);
  }

  registerResource(
    threadId: string,
    turnId: string,
    handle: TurnResourceHandle,
  ): void {
    const active = this.activeTurns.get(threadId);
    if (!active || active.turnId !== turnId) {
      throw new Error(
        `Cannot register resource "${handle.id}": turn "${turnId}" is not active on thread "${threadId}"`,
      );
    }
    active.resources.push(handle);
  }

  async interruptTurn(
    threadId: string,
    expectedTurnId?: string,
  ): Promise<boolean> {
    const active = this.activeTurns.get(threadId);
    if (!active) {
      return false;
    }
    if (expectedTurnId && active.turnId !== expectedTurnId) {
      return false;
    }
    active.stopReason = active.stopReason ?? "interrupted";
    if (!active.abortController.signal.aborted) {
      active.abortController.abort(new DOMException("Turn interrupted", "AbortError"));
    }
    await active.done;
    return true;
  }

  async steerTurn(input: SteerTurnInput): Promise<TurnExecutionHandle> {
    const active = this.activeTurns.get(input.threadId);
    if (!active || active.turnId !== input.expectedTurnId) {
      throw new SteerConflictError({
        threadId: input.threadId,
        expectedTurnId: input.expectedTurnId,
        activeTurnId: active?.turnId ?? null,
      });
    }

    active.stopReason = "steered";
    if (!active.abortController.signal.aborted) {
      active.abortController.abort(new DOMException("Turn steered", "AbortError"));
    }

    const interrupted = await active.done;

    const baseHistory: ConversationMessage[] = input.history
      ? [...input.history]
      : [...active.history, { role: "user", content: active.userInput }];

    if (!input.history && interrupted.assistantText.trim().length > 0) {
      baseHistory.push({
        role: "assistant",
        content: interrupted.assistantText,
      });
    }

    return this.runTurn({
      threadId: input.threadId,
      userId: input.userId ?? active.userId,
      memoryMode: input.memoryMode ?? active.memoryMode,
      lastPassiveContextHash: input.lastPassiveContextHash,
      memoryTokenBudget: input.memoryTokenBudget,
      awaitMemoryExtraction: input.awaitMemoryExtraction,
      turnId: input.turnId,
      clientMessageId: input.clientMessageId,
      input: input.input,
      history: baseHistory,
      modelId: input.modelId ?? active.modelId,
      flags: input.flags ?? active.flags,
      memoryPromptBlock: input.memoryPromptBlock,
      evidencePromptBlock: input.evidencePromptBlock,
      resources: input.resources,
      abortSignal: input.abortSignal,
    });
  }

  runTurn(input: RunTurnInput): TurnExecutionHandle {
    const existing = this.activeTurns.get(input.threadId);
    if (existing) {
      throw new ActiveTurnError(input.threadId, existing.turnId);
    }

    const threadId = input.threadId;
    const userId = input.userId ?? "local";
    const memoryMode: ThreadMemoryMode = input.memoryMode ?? "full";
    const turnId = input.turnId ?? this.nextId("trn");
    const clientMessageId = input.clientMessageId ?? this.nextId("msg");
    const modelId = input.modelId ?? this.defaultModelId;
    const flags: ExperimentFlags = {
      ...this.defaultFlags,
      ...input.flags,
    };
    const history: readonly ConversationMessage[] = input.history ?? [];
    const queue = new AsyncEventQueue<TurnEvent>();
    const abortController = new AbortController();

    const onExternalAbort = (): void => {
      if (!abortController.signal.aborted) {
        abortController.abort(input.abortSignal?.reason);
      }
    };

    if (input.abortSignal) {
      if (input.abortSignal.aborted) {
        abortController.abort(input.abortSignal.reason);
      } else {
        input.abortSignal.addEventListener("abort", onExternalAbort, {
          once: true,
        });
      }
    }

    let resolveDone!: (result: TurnExecutionResult) => void;
    const done = new Promise<TurnExecutionResult>((resolve) => {
      resolveDone = resolve;
    });

    const activeRecord: ActiveTurnRecord = {
      threadId,
      userId,
      memoryMode,
      turnId,
      userInput: input.input,
      history,
      modelId,
      flags,
      abortController,
      stopReason: null,
      resources: [...(input.resources ?? [])],
      done,
    };
    this.activeTurns.set(threadId, activeRecord);

    void this.executeTurn(
      activeRecord,
      input,
      queue,
      onExternalAbort,
      resolveDone,
    );

    return {
      threadId,
      turnId,
      clientMessageId,
      events: queue,
      done,
    };
  }

  private async executeTurn(
    active: ActiveTurnRecord,
    input: RunTurnInput,
    queue: AsyncEventQueue<TurnEvent>,
    onExternalAbort: () => void,
    resolveDone: (result: TurnExecutionResult) => void,
  ): Promise<void> {
    const { threadId, turnId, modelId, flags, abortController } = active;
    const clientMessageId = input.clientMessageId ?? this.nextId("msg");
    const startedAt = performance.now();

    let route: RouteDecision = {
      taskType: "general",
      effort: "grounded",
      answerShape: "concise_direct",
      needsWebSearch: false,
      searchQueries: [],
      needsCodeSandbox: false,
      memoryDepth: "none",
      candidateSkillNames: [],
      shouldClarify: false,
    };
    let matchedSkill: LoadedSkill | undefined;
    let reasoningText = "";
    let assistantText = "";
    const registeredSources: SourceRecord[] = [];
    const appliedMemoryCitations: MemoryCitation[] = [];
    let passiveContextHash: string | undefined;
    let passiveContextUnchanged = false;
    let memoryExtractionPromise: Promise<MemoryProposal[]> | undefined;
    const recordedAttempts: AttemptRecord[] = [];
    let ttftMs: number | null = null;
    let status: TurnCompletionStatus = "completed";
    let usage: TokenUsage | undefined;
    let error: TurnError | undefined;

    let openReasoningItemId: string | null = null;
    let reasoningSummaryIndex = 0;
    let openAgentItemId: string | null = null;
    /** The item that holds the live (provisional) draft, even if it gets closed. */
    let liveDraftItemId: string | null = null;
    let openSearchItemId: string | null = null;

    const recordAttempt = (attempt: AttemptRecord): void => {
      recordedAttempts.push(attempt);
      queue.push({
        type: "attempt/recorded",
        threadId,
        turnId,
        attempt,
      });
    };

    const emitAgentText = (delta: string): void => {
      if (delta.length === 0) {
        return;
      }
      if (openReasoningItemId) {
        queue.push({
          type: "item/completed",
          threadId,
          turnId,
          itemId: openReasoningItemId,
        });
        openReasoningItemId = null;
        reasoningSummaryIndex += 1;
      }
      if (!openAgentItemId) {
        openAgentItemId = this.nextId("itm");
        queue.push({
          type: "item/started",
          threadId,
          turnId,
          itemId: openAgentItemId,
          role: "bubble",
          itemKind: "agentMessage",
        });
      }
      if (ttftMs === null) {
        ttftMs = Math.round((performance.now() - startedAt) * 100) / 100;
      }
      assistantText += delta;
      queue.push({
        type: "item/agentMessage/delta",
        threadId,
        turnId,
        itemId: openAgentItemId,
        delta,
      });
    };

    const emitReasoningText = (text: string): void => {
      if (text.length === 0) {
        return;
      }
      if (openAgentItemId && openAgentItemId !== liveDraftItemId) {
        queue.push({ type: "item/completed", threadId, turnId, itemId: openAgentItemId });
        openAgentItemId = null;
      }
      if (!openReasoningItemId) {
        openReasoningItemId = this.nextId("itm");
        queue.push({
          type: "item/started",
          threadId,
          turnId,
          itemId: openReasoningItemId,
          role: "work",
          itemKind: "reasoningSummary",
        });
      }
      reasoningText += text;
      queue.push({
        type: "item/reasoningSummary/delta",
        threadId,
        turnId,
        itemId: openReasoningItemId,
        summaryIndex: reasoningSummaryIndex,
        delta: text,
      });
    };

    /**
     * Replaces the provisional draft in place after verification/repair. The
     * draft was streamed live to cut TTFT; this keeps the final answer atomic
     * instead of appending a correction to the old text.
     */
    const replaceAgentText = (text: string): void => {
      if (text.length === 0) {
        return;
      }
      const targetItemId = liveDraftItemId ?? openAgentItemId;
      if (!targetItemId) {
        emitAgentText(text);
        return;
      }
      if (openAgentItemId && openAgentItemId !== targetItemId) {
        // A later item opened after the provisional one; clear it so the final
        // answer is never duplicated.
        queue.push({
          type: "item/agentMessage/replace",
          threadId,
          turnId,
          itemId: openAgentItemId,
          text: "",
        });
        queue.push({
          type: "item/completed",
          threadId,
          turnId,
          itemId: openAgentItemId,
        });
        openAgentItemId = null;
      }
      if (openReasoningItemId) {
        queue.push({
          type: "item/completed",
          threadId,
          turnId,
          itemId: openReasoningItemId,
        });
        openReasoningItemId = null;
        reasoningSummaryIndex += 1;
      }
      assistantText = text;
      if (ttftMs === null) {
        ttftMs = Math.round((performance.now() - startedAt) * 100) / 100;
      }
      queue.push({
        type: "item/agentMessage/replace",
        threadId,
        turnId,
        itemId: targetItemId,
        text,
      });
    };

    const emitPlan = (checklist: readonly string[]): void => {
      const planItemId = this.nextId("itm");
      const text = checklist.map((item) => `- ${item}`).join("\n");
      queue.push({
        type: "item/started",
        threadId,
        turnId,
        itemId: planItemId,
        role: "work",
        itemKind: "plan",
      });
      queue.push({
        type: "item/reasoningSummary/delta",
        threadId,
        turnId,
        itemId: planItemId,
        summaryIndex: reasoningSummaryIndex++,
        delta: `${text}\n`,
      });
      queue.push({ type: "item/completed", threadId, turnId, itemId: planItemId });
    };

    /** Publishes a buffered artifact-shaped answer as an artifact item, or as prose if none is found. */
    const publishArtifactAnswer = (answer: string): void => {
      const parsed = parseArtifact(answer);
      if (!parsed || Buffer.byteLength(parsed.content, "utf8") > MAX_ARTIFACT_BYTES) {
        recordAttempt({
          subsystem: "model",
          target: "artifact_generation",
          outcome: parsed ? "failed" : "skipped",
          reason: parsed
            ? `Artifact exceeded the ${MAX_ARTIFACT_BYTES}-byte limit; returned as text`
            : "Model answer contained no HTML or SVG artifact; returned as text",
          durationMs: 0,
        });
        emitAgentText(answer);
        return;
      }
      const artifactItemId = this.nextId("itm");
      const artifactId = this.nextId("art");
      queue.push({
        type: "item/started",
        threadId,
        turnId,
        itemId: artifactItemId,
        role: "keep",
        itemKind: "artifact",
      });
      for (let offset = 0; offset < parsed.content.length; offset += 8_000) {
        queue.push({
          type: "item/artifact/delta",
          threadId,
          turnId,
          itemId: artifactItemId,
          artifactId,
          mimeType: parsed.mimeType,
          title: parsed.title,
          delta: parsed.content.slice(offset, offset + 8_000),
        });
      }
      queue.push({ type: "item/completed", threadId, turnId, itemId: artifactItemId });
      recordAttempt({
        subsystem: "model",
        target: "artifact_generation",
        outcome: "succeeded",
        durationMs: 0,
      });
      if (ttftMs === null) {
        ttftMs = elapsedMs(startedAt);
      }
      emitAgentText(parsed.prose);
      // Keep the source in history so follow-up turns can revise the artifact.
      const fence = parsed.mimeType === "image/svg+xml" ? "svg" : "html";
      assistantText = `${assistantText ? `${assistantText}\n\n` : ""}\`\`\`${fence}\n${parsed.content}\n\`\`\``;
    };

    const sandboxEvents: SandboxStepContext["events"] = {
      stage: (detail) =>
        queue.push({ type: "turn/stage", threadId, turnId, stage: "running_code", detail }),
      openCodeItem: () => {
        const itemId = this.nextId("itm");
        queue.push({
          type: "item/started",
          threadId,
          turnId,
          itemId,
          role: "work",
          itemKind: "codeExecution",
        });
        return itemId;
      },
      appendCodeOutput: (itemId, delta) =>
        queue.push({ type: "item/toolOutput/delta", threadId, turnId, itemId, delta }),
      closeCodeItem: (itemId) =>
        queue.push({ type: "item/completed", threadId, turnId, itemId }),
    };

    const closeOpenItems = (): void => {
      if (openSearchItemId) {
        queue.push({
          type: "item/completed",
          threadId,
          turnId,
          itemId: openSearchItemId,
        });
        openSearchItemId = null;
      }
      if (openReasoningItemId) {
        queue.push({
          type: "item/completed",
          threadId,
          turnId,
          itemId: openReasoningItemId,
        });
        openReasoningItemId = null;
      }
      if (openAgentItemId) {
        queue.push({
          type: "item/completed",
          threadId,
          turnId,
          itemId: openAgentItemId,
        });
        openAgentItemId = null;
      }
    };

    try {
      queue.push({
        type: "turn/stage",
        threadId,
        turnId,
        stage: "routing",
      });

      const availableSkills = this.skills.listSummaries();
      route = await this.router.route({
        query: input.input,
        history: active.history,
        availableSkills,
        flags,
        modelId,
        abortSignal: abortController.signal,
      });

      queue.push({
        type: "turn/started",
        threadId,
        turnId,
        clientMessageId,
        route,
      });

      if (abortController.signal.aborted) {
        status = "interrupted";
        return;
      }

      if (flags.progressiveSkills && route.candidateSkillNames.length > 0) {
        const candidateName = route.candidateSkillNames[0]!;
        const skillStart = performance.now();
        matchedSkill = await this.skills.loadSkill(candidateName);
        recordAttempt({
          subsystem: "skill",
          target: candidateName,
          outcome: matchedSkill ? "succeeded" : "skipped",
          reason: matchedSkill ? undefined : "Skill not found in registry",
          durationMs: Math.round((performance.now() - skillStart) * 100) / 100,
        });
      }

      let combinedEvidenceBlock = input.evidencePromptBlock?.trim() ?? "";

      // Explicit requirement atoms drive retrieval, not just the checklist: a
      // query that asks for four dimensions should search for each dimension
      // rather than hoping one broad page mentions all four.
      const queryRequirements =
        route.needsWebSearch && route.effort !== "instant"
          ? deriveAtomicRequirements(input.input)
          : [];

      // The router sometimes labels a multi-part research question "grounded"
      // rather than "deep". A long explicit requirement list is itself a signal
      // that the checklist, coverage follow-up, and critic are worth paying for.
      const verificationEligible =
        route.effort === "deep" ||
        (route.effort === "grounded" && queryRequirements.length >= 3);

      if (
        !isFastPathRoute(route) &&
        flags.fullPageSearch &&
        route.needsWebSearch
      ) {
        if (this.researcher) {
          const queries = buildRequirementSearchQueries({
            query: input.input,
            baseQueries: route.searchQueries,
            requirements: queryRequirements,
            maxQueries: route.effort === "deep" ? 6 : 4,
          });

          openSearchItemId = this.nextId("itm");
          queue.push({
            type: "item/started",
            threadId,
            turnId,
            itemId: openSearchItemId,
            role: "work",
            itemKind: "webSearch",
          });
          queue.push({
            type: "item/toolOutput/delta",
            threadId,
            turnId,
            itemId: openSearchItemId,
            delta: `Searching (${this.researcher.providerName}):\n${queries.map((q) => `- ${q}`).join("\n")}\n`,
          });

          const researchResult = await this.researcher.research({
            queries,
            maxQueries: queries.length,
            recencyDays: route.taskType === "current_events" ? 365 : undefined,
            signal: abortController.signal,
            onStage: (stage, detail) => {
              queue.push({
                type: "turn/stage",
                threadId,
                turnId,
                stage,
                detail,
              });
            },
          });

          for (const attempt of researchResult.attempts) {
            recordAttempt(attempt);
          }

          for (const entry of researchResult.sources) {
            registeredSources.push(entry.source);
            queue.push({
              type: "source/registered",
              threadId,
              turnId,
              source: entry.source,
            });
          }

          if (researchResult.evidencePromptBlock.trim().length > 0) {
            combinedEvidenceBlock = combinedEvidenceBlock
              ? `${combinedEvidenceBlock}\n\n${researchResult.evidencePromptBlock}`
              : researchResult.evidencePromptBlock;
          }

          if (queryRequirements.length > 0 && researchResult.sources.length > 0) {
            const sourceText = (
              entries: readonly { source: SourceRecord; markdown: string }[],
            ): string =>
              entries
                .map(
                  (entry) =>
                    `${entry.source.title}\n${entry.source.url}\n${entry.source.snippet}\n${entry.markdown}`,
                )
                .join("\n")
                .slice(0, 160_000);

            let combinedSourceText = sourceText(researchResult.sources);
            let coverage = evaluateRequirementCoverage(
              queryRequirements,
              combinedSourceText,
            );
            let uncovered = coverage
              .filter((entry) => !entry.covered)
              .map((entry) => entry.requirement);

            // One coverage-driven follow-up round. This is what finds facts the
            // broad query and its top pages missed (e.g. an installed provider
            // spec name that the official migration guide never mentions).
            if (uncovered.length > 0 && verificationEligible) {
              const followUpQueries = buildCoverageFollowUpQueries({
                query: input.input,
                requirements: uncovered,
                maxQueries: 3,
              });
              if (followUpQueries.length > 0) {
                if (openSearchItemId) {
                  queue.push({
                    type: "item/toolOutput/delta",
                    threadId,
                    turnId,
                    itemId: openSearchItemId,
                    delta: `\nCoverage follow-up (${uncovered.length} uncovered requirement${uncovered.length === 1 ? "" : "s"}):\n${followUpQueries
                      .map((query) => `- ${query}`)
                      .join("\n")}\n`,
                  });
                }
                const followUpStartedAt = performance.now();
                let followUp:
                  | Awaited<ReturnType<TurnResearcher["research"]>>
                  | undefined;
                try {
                  followUp = await this.researcher.research({
                    queries: followUpQueries,
                    maxQueries: followUpQueries.length,
                    recencyDays:
                      route.taskType === "current_events" ? 365 : undefined,
                    signal: abortController.signal,
                    onStage: (stage, detail) => {
                      queue.push({
                        type: "turn/stage",
                        threadId,
                        turnId,
                        stage,
                        detail,
                      });
                    },
                  });
                } catch (followUpError) {
                  if (
                    abortController.signal.aborted ||
                    isAbortError(followUpError)
                  ) {
                    throw followUpError;
                  }
                  recordAttempt({
                    subsystem: "search",
                    target: "coverage_follow_up",
                    outcome: "failed",
                    reason: errorMessage(followUpError),
                    durationMs: elapsedMs(followUpStartedAt),
                  });
                }

                if (followUp) {
                  for (const attempt of followUp.attempts) {
                    recordAttempt(attempt);
                  }

                  const seenUrls = new Set(
                    registeredSources.map((source) => source.url),
                  );
                  const fresh = followUp.sources.filter(
                    (entry) => !seenUrls.has(entry.source.url),
                  );
                  const offset = registeredSources.length;
                  const followSources = fresh.map((entry, index) => ({
                    source: {
                      ...entry.source,
                      id: offset + index + 1,
                    },
                    markdown: entry.markdown,
                  }));

                  for (const entry of followSources) {
                    registeredSources.push(entry.source);
                    queue.push({
                      type: "source/registered",
                      threadId,
                      turnId,
                      source: entry.source,
                    });
                  }

                  if (followSources.length > 0) {
                    // The research pipeline already applied query-aware section
                    // excerpting, so keep each excerpt intact and budget across
                    // sources instead of head-truncating every source at 6k.
                    let remaining = FOLLOW_UP_EVIDENCE_BUDGET;
                    const sections: string[] = [];
                    for (const entry of followSources) {
                      const header = `[${entry.source.id}] ${entry.source.title} | URL: ${entry.source.url}`;
                      const bodyBudget = remaining - header.length - 1;
                      if (bodyBudget <= 0) {
                        break;
                      }
                      const body =
                        entry.markdown.length <= bodyBudget
                          ? entry.markdown
                          : entry.markdown.slice(0, bodyBudget);
                      sections.push(`${header}\n${body}`);
                      remaining -= header.length + body.length + 2;
                    }
                    const block = sections.join("\n\n");
                    combinedEvidenceBlock = combinedEvidenceBlock
                      ? `${combinedEvidenceBlock}\n\n${block}`
                      : block;
                    combinedSourceText = `${combinedSourceText}\n\n${sourceText(followUp.sources)}`;
                    coverage = evaluateRequirementCoverage(
                      queryRequirements,
                      combinedSourceText,
                    );
                    uncovered = coverage
                      .filter((entry) => !entry.covered)
                      .map((entry) => entry.requirement);
                  }
                }
              }
            }

            for (const entry of coverage) {
              if (entry.covered) {
                continue;
              }
              recordAttempt({
                subsystem: "search",
                target: `requirement_coverage:${entry.requirement}`.slice(0, 160),
                outcome: "skipped",
                reason: `No retrieved source covered this explicit requirement (matched ${entry.matchedTerms}/${entry.totalTerms} terms)`,
                durationMs: 0,
              });
            }
          }

          if (openSearchItemId) {
            const summaryLine =
              registeredSources.length > 0
                ? `\nSources (${registeredSources.length}):\n${registeredSources
                    .map((source) => `[${source.id}] ${source.title} (${source.domain})`)
                    .join("\n")}`
                : "\nNo grounded web sources extracted.";
            queue.push({
              type: "item/toolOutput/delta",
              threadId,
              turnId,
              itemId: openSearchItemId,
              delta: summaryLine,
            });
            queue.push({
              type: "item/completed",
              threadId,
              turnId,
              itemId: openSearchItemId,
            });
            openSearchItemId = null;
          }
        } else {
          recordAttempt({
            subsystem: "search",
            target: "web_search",
            outcome: "skipped",
            reason: "No search researcher configured on TurnEngine",
            durationMs: 0,
          });
        }
      }

      let combinedMemoryBlock = input.memoryPromptBlock?.trim() ?? "";

      if (
        flags.memoryCuration &&
        this.memory &&
        active.memoryMode !== "incognito"
      ) {
        const memStart = performance.now();
        const skipFactGating =
          isFastPathRoute(route) && route.memoryDepth === "none";
        if (!skipFactGating) {
          queue.push({
            type: "turn/stage",
            threadId,
            turnId,
            stage: "curating_memory",
          });
        }

        try {
          const curated = await this.memory.curate({
            userId: active.userId,
            threadId,
            query: input.input,
            mode: active.memoryMode,
            depth: route.memoryDepth,
            skipFactGating,
            tokenBudget: input.memoryTokenBudget,
            lastPassiveContextHash: input.lastPassiveContextHash,
            abortSignal: abortController.signal,
          });
          passiveContextHash = curated.passiveContextHash;
          passiveContextUnchanged = curated.passiveContextUnchanged;
          if (curated.promptBlock.trim().length > 0) {
            combinedMemoryBlock = combinedMemoryBlock
              ? `${curated.promptBlock.trim()}\n\n${combinedMemoryBlock}`
              : curated.promptBlock.trim();
          }
          if (curated.citations.length > 0) {
            appliedMemoryCitations.push(...curated.citations);
            queue.push({
              type: "memory/applied",
              threadId,
              turnId,
              citations: curated.citations,
            });
          }
        } catch (memErr) {
          if (abortController.signal.aborted || isAbortError(memErr)) {
            throw memErr;
          }
          recordAttempt({
            subsystem: "memory",
            target: "memory_curator",
            outcome: "failed",
            reason: memErr instanceof Error ? memErr.message : String(memErr),
            durationMs: Math.round((performance.now() - memStart) * 100) / 100,
          });
        }
      }

      if (abortController.signal.aborted) {
        status = "interrupted";
        return;
      }

      const resolved = this.gateway.resolveChatModel(modelId, {
        sessionId: threadId,
      });

      const sandboxEnabled =
        flags.codeSandbox && route.needsCodeSandbox && !isFastPathRoute(route);
      const codeTask = isCodeTask(route);
      const sandboxContext: SandboxStepContext = {
        sandbox: this.sandbox,
        streamExecutor: this.streamExecutor,
        model: resolved.model,
        modelId,
        profile: resolved.profile,
        abortSignal: abortController.signal,
        events: sandboxEvents,
        recordAttempt,
        registerResource: (handle) => this.registerResource(threadId, turnId, handle),
      };

      let computation: SandboxEvidence | undefined;
      if (sandboxEnabled && !codeTask) {
        const outcome = await runComputationStep(sandboxContext, { query: input.input });
        usage = mergeUsage(usage, outcome.usage);
        computation = outcome.evidence;
      }

      if (abortController.signal.aborted) {
        status = "interrupted";
        return;
      }

      const shouldVerifyDraft =
        verificationEligible &&
        flags.selectiveVerify &&
        resolved.profile.calibration.needsCriticOnDeep;
      // Code turns are tested in the sandbox at any effort; the critic + repair pass only
      // runs off-deep when that execution evidence shows a failure.
      const testDraftCode = sandboxEnabled && codeTask && flags.selectiveVerify;
      const checklist =
        verificationEligible && flags.selectiveVerify
          ? deriveAnswerChecklist(
              input.input,
              {
                sourceCount: registeredSources.length,
                hasSandboxResult: Boolean(computation),
              },
              queryRequirements,
            )
          : [];
      if (checklist.length > 0) {
        emitPlan(checklist);
      }

      const compiled = compileTurnPrompt({
        route,
        profile: resolved.profile,
        flags,
        skill: matchedSkill,
        memoryPromptBlock: combinedMemoryBlock || undefined,
        evidencePromptBlock: combinedEvidenceBlock || undefined,
        sandboxPromptBlock: computation?.promptBlock,
        checklist,
      });

      queue.push({
        type: "turn/stage",
        threadId,
        turnId,
        stage: "drafting",
      });

      const messages: ConversationMessage[] = [
        ...active.history,
        { role: "user", content: input.input },
      ];
      const isArtifact = route.answerShape === "artifact";
      // Verified prose streams provisionally so TTFT is the model's first token;
      // a failed verification atomically replaces it. Artifacts stay buffered
      // because partial HTML/JS must not be rendered.
      const bufferDraft = isArtifact;

      // Streams one model pass; buffered passes return text instead of emitting it.
      const runPass = async (
        request: Pick<ModelStreamRequest, "system" | "messages">,
        buffered: boolean,
        progress: { emitted: boolean } = { emitted: false },
        emitReasoning = true,
      ): Promise<string> => {
        const stream = this.streamExecutor({
          model: resolved.model,
          modelId,
          profile: resolved.profile,
          system: request.system,
          messages: request.messages,
          temperature: resolved.profile.calibration.recommendedTemperature,
          reasoning: resolveReasoningEffort(resolved.profile, route.effort),
          abortSignal: abortController.signal,
        });
        // Artifact markup is not prose: [n] stripping would corrupt HTML/JS such as arr[0].
        const filter =
          flags.citationValidation && !isArtifact
            ? new CitationStreamFilter(registeredSources.length)
            : null;
        let text = "";
        const sink = (delta: string): void => {
          if (delta.length === 0) {
            return;
          }
          text += delta;
          if (!buffered) {
            progress.emitted = true;
            emitAgentText(delta);
            if (!liveDraftItemId && openAgentItemId) {
              liveDraftItemId = openAgentItemId;
            }
          }
        };
        for await (const chunk of stream.chunks) {
          if (abortController.signal.aborted) {
            break;
          }
          if (chunk.type === "reasoning-delta") {
            if (emitReasoning) {
              emitReasoningText(chunk.text);
            }
          } else {
            sink(filter ? filter.push(chunk.text) : chunk.text);
          }
        }
        if (!abortController.signal.aborted) {
          if (filter) {
            sink(filter.flush());
          }
          usage = mergeUsage(usage, await stream.getUsage());
        }
        return text;
      };

      const publishBuffered = (answer: string): void => {
        if (isArtifact) {
          publishArtifactAnswer(answer);
        } else {
          emitAgentText(answer);
        }
      };

      const draft = await runPass({ system: compiled.system, messages }, bufferDraft);
      const ensureDraftPublished = (): void => {
        // Live-streamed drafts are already on screen; only artifacts are buffered.
        if (bufferDraft) {
          publishBuffered(draft);
        }
      };
      if (abortController.signal.aborted) {
        status = "interrupted";
        return;
      }

      if (!shouldVerifyDraft && !testDraftCode) {
        if (sandboxEnabled && codeTask) {
          recordAttempt({
            subsystem: "sandbox",
            target: "draft_code_test",
            outcome: "skipped",
            reason: "Draft code testing requires the selectiveVerify flag",
            durationMs: 0,
          });
        }
        ensureDraftPublished();
        return;
      }

      let codeCheck: SandboxEvidence | undefined;
      if (testDraftCode) {
        const outcome = await runDraftCodeCheck(sandboxContext, {
          query: input.input,
          draft: draft,
        });
        usage = mergeUsage(usage, outcome.usage);
        codeCheck = outcome.evidence;
      }
      if (abortController.signal.aborted) {
        status = "interrupted";
        return;
      }
      if (!shouldVerifyDraft && (!codeCheck || codeCheck.result.exitCode === 0)) {
        ensureDraftPublished();
        return;
      }
      const sandboxEvidence = [computation?.promptBlock, codeCheck?.promptBlock]
        .filter(Boolean)
        .join("\n\n");

      queue.push({ type: "turn/stage", threadId, turnId, stage: "verifying" });
      const verifyStartedAt = performance.now();
      let verdict: { pass: boolean; feedback: string };
      try {
        const criticInput = {
          query: input.input,
          checklist,
          draft: draft,
          evidence: combinedEvidenceBlock,
          sandboxEvidence,
          model: resolved.model,
          modelId,
          profile: resolved.profile,
          abortSignal: abortController.signal,
        };
        const result = this.critic
          ? await this.critic(criticInput)
          : await runModelCritic(this.streamExecutor, criticInput);
        usage = mergeUsage(usage, result.usage);
        verdict = result;
        recordAttempt({
          subsystem: "model",
          target: "selective_verifier",
          outcome: "succeeded",
          reason: result.pass ? "Draft passed verification" : `Repair requested:\n${result.feedback}`,
          durationMs: elapsedMs(verifyStartedAt),
        });
      } catch (criticError) {
        if (abortController.signal.aborted || isAbortError(criticError)) {
          throw criticError;
        }
        recordAttempt({
          subsystem: "model",
          target: "selective_verifier",
          outcome: "failed",
          reason: `${errorMessage(criticError)}; kept the provisional draft`,
          durationMs: elapsedMs(verifyStartedAt),
        });
        ensureDraftPublished();
        return;
      }

      if (verdict.pass) {
        ensureDraftPublished();
        return;
      }

      const repairStartedAt = performance.now();
      const repairProgress = { emitted: false };
      let repaired = "";
      try {
        repaired = await runPass(
          buildRepairRequest({
            system: compiled.system,
            messages,
            draft,
            feedback: verdict.feedback,
            sandboxEvidence: codeCheck?.promptBlock ?? "",
          }),
          true,
          repairProgress,
          false,
        );
      } catch (repairError) {
        if (
          abortController.signal.aborted ||
          isAbortError(repairError) ||
          repairProgress.emitted
        ) {
          throw repairError;
        }
        recordAttempt({
          subsystem: "model",
          target: "verifier_repair",
          outcome: "failed",
          reason: `${errorMessage(repairError)}; kept the provisional draft`,
          durationMs: elapsedMs(repairStartedAt),
        });
        ensureDraftPublished();
        return;
      }
      if (abortController.signal.aborted) {
        status = "interrupted";
        return;
      }
      if (repaired.trim().length === 0) {
        recordAttempt({
          subsystem: "model",
          target: "verifier_repair",
          outcome: "failed",
          reason: "Repair pass returned an empty answer; kept the provisional draft",
          durationMs: elapsedMs(repairStartedAt),
        });
        ensureDraftPublished();
        return;
      }
      recordAttempt({
        subsystem: "model",
        target: "verifier_repair",
        outcome: "succeeded",
        durationMs: elapsedMs(repairStartedAt),
      });
      if (isArtifact) {
        publishArtifactAnswer(repaired);
      } else {
        replaceAgentText(repaired);
      }
    } catch (caught) {
      if (abortController.signal.aborted || isAbortError(caught)) {
        status = "interrupted";
      } else {
        status = "failed";
        error = toTurnError(caught);
      }
    } finally {
      if (input.abortSignal) {
        input.abortSignal.removeEventListener("abort", onExternalAbort);
      }

      closeOpenItems();

      const cleanupResults = await Promise.allSettled(
        active.resources.map((resource) => resource.onTurnEnded(status)),
      );
      cleanupResults.forEach((result, index) => {
        if (result.status === "rejected") {
          recordAttempt({
            subsystem: "sandbox",
            target: active.resources[index]!.id,
            outcome: "failed",
            reason: `Resource cleanup failed: ${errorMessage(result.reason)}`,
            durationMs: 0,
          });
        }
      });

      if (this.activeTurns.get(threadId)?.turnId === turnId) {
        this.activeTurns.delete(threadId);
      }

      queue.push({
        type: "turn/completed",
        threadId,
        turnId,
        status,
        usage,
        error,
      });
      queue.close();

      if (
        status === "completed" &&
        flags.memoryCuration &&
        this.memory &&
        active.memoryMode === "full"
      ) {
        memoryExtractionPromise = this.memory
          .extractFromTurn({
            userId: active.userId,
            threadId,
            turnId,
            userText: input.input,
            assistantText,
            memoryMode: active.memoryMode,
          })
          .catch(() => []);
        if (input.awaitMemoryExtraction) {
          await memoryExtractionPromise;
        }
      }

      resolveDone({
        threadId,
        turnId,
        clientMessageId,
        modelId,
        route,
        matchedSkillName: matchedSkill?.summary.name ?? null,
        status,
        reasoningText,
        assistantText,
        sources: registeredSources,
        memoryCitations: appliedMemoryCitations,
        passiveContextHash,
        passiveContextUnchanged,
        memoryExtractionPromise,
        attempts: recordedAttempts,
        usage,
        error,
        ttftMs,
        latencyMs: Math.round((performance.now() - startedAt) * 100) / 100,
      });
    }
  }
}
