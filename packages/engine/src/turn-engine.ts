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
import { AsyncEventQueue } from "./async-queue.ts";
import { CitationStreamFilter } from "./citation-validator.ts";
import { compileTurnPrompt } from "./prompt-compiler.ts";
import { createHeuristicRouter } from "./router.ts";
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
  type TurnExecutionHandle,
  type TurnExecutionResult,
  type TurnResearcher,
  type TurnRouter,
} from "./types.ts";

export interface TurnEngineOptions {
  gateway?: ModelGateway;
  skills?: SkillRegistry;
  router?: TurnRouter;
  researcher?: TurnResearcher;
  memory?: MemoryCurator;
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

function isAbortError(error: unknown): boolean {
  if (error instanceof DOMException && error.name === "AbortError") {
    return true;
  }
  if (error instanceof Error && error.name === "AbortError") {
    return true;
  }
  return false;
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
      abortSignal: request.abortSignal,
    });

    async function* iterateChunks(): AsyncIterable<ModelStreamChunk> {
      for await (const part of result.fullStream) {
        if (part.type === "reasoning-delta" && part.text.length > 0) {
          yield { type: "reasoning-delta", text: part.text };
        } else if (part.type === "text-delta" && part.text.length > 0) {
          yield { type: "text-delta", text: part.text };
        }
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
  private readonly nextId: (prefix: string) => string;
  private readonly activeTurns = new Map<string, ActiveTurnRecord>();

  constructor(options: TurnEngineOptions = {}) {
    this.gateway = options.gateway ?? createModelGateway();
    this.skills = options.skills ?? new SkillRegistry();
    this.router = options.router ?? createHeuristicRouter();
    this.researcher = options.researcher;
    this.memory = options.memory;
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

      if (
        !isFastPathRoute(route) &&
        flags.fullPageSearch &&
        route.needsWebSearch
      ) {
        if (this.researcher) {
          const queries =
            route.searchQueries.length > 0 ? route.searchQueries : [input.input];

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

          if (openSearchItemId) {
            const summaryLine =
              researchResult.sources.length > 0
                ? `\nSources (${researchResult.sources.length}):\n${researchResult.sources
                    .map((s) => `[${s.source.id}] ${s.source.title} (${s.source.domain})`)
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

          if (researchResult.evidencePromptBlock.trim().length > 0) {
            combinedEvidenceBlock = combinedEvidenceBlock
              ? `${combinedEvidenceBlock}\n\n${researchResult.evidencePromptBlock}`
              : researchResult.evidencePromptBlock;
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

      const compiled = compileTurnPrompt({
        route,
        profile: resolved.profile,
        flags,
        skill: matchedSkill,
        memoryPromptBlock: combinedMemoryBlock || undefined,
        evidencePromptBlock: combinedEvidenceBlock || undefined,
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

      const streamResult = this.streamExecutor({
        model: resolved.model,
        modelId,
        profile: resolved.profile,
        system: compiled.system,
        messages,
        temperature: resolved.profile.calibration.recommendedTemperature,
        reasoning: resolveReasoningEffort(resolved.profile, route.effort),
        abortSignal: abortController.signal,
      });

      const citationFilter = flags.citationValidation
        ? new CitationStreamFilter(registeredSources.length)
        : null;

      for await (const chunk of streamResult.chunks) {
        if (abortController.signal.aborted) {
          status = "interrupted";
          break;
        }

        if (chunk.type === "reasoning-delta") {
          if (openAgentItemId) {
            queue.push({
              type: "item/completed",
              threadId,
              turnId,
              itemId: openAgentItemId,
            });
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
          reasoningText += chunk.text;
          queue.push({
            type: "item/reasoningSummary/delta",
            threadId,
            turnId,
            itemId: openReasoningItemId,
            summaryIndex: reasoningSummaryIndex,
            delta: chunk.text,
          });
        } else if (chunk.type === "text-delta") {
          const filtered = citationFilter
            ? citationFilter.push(chunk.text)
            : chunk.text;
          emitAgentText(filtered);
        }
      }

      if (citationFilter && !abortController.signal.aborted) {
        const tail = citationFilter.flush();
        emitAgentText(tail);
      }

      if (abortController.signal.aborted) {
        status = "interrupted";
      } else {
        const streamUsage = await streamResult.getUsage();
        if (streamUsage) {
          usage = {
            inputTokens: streamUsage.inputTokens,
            outputTokens: streamUsage.outputTokens,
            reasoningTokens: streamUsage.reasoningTokens,
            cachedInputTokens: streamUsage.cachedInputTokens,
            totalTokens: streamUsage.totalTokens,
            costUsd: streamUsage.costUsd,
          };
        }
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

      await Promise.allSettled(
        active.resources.map((resource) => resource.onTurnEnded(status)),
      );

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
