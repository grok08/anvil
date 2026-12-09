import type {
  AttachmentKind,
  AttemptRecord,
  ExperimentFlags,
  MemoryCitation,
  MemoryProposal,
  ModelProfile,
  RouteDecision,
  SkillSummary,
  SourceRecord,
  ThreadMemoryMode,
  TokenUsage,
  ToolApprovalDecision,
  TurnCompletionStatus,
  TurnError,
  TurnEvent,
  TurnResourceHandle,
} from "@anvil/protocol";
import type { LanguageModel, ToolSet } from "ai";

export interface ConversationMessage {
  role: "user" | "assistant";
  content: string;
}

export type UserContentPart =
  | { type: "text"; text: string }
  | { type: "file"; mediaType: string; data: Uint8Array; filename?: string };

export type ModelStreamMessage =
  | { role: "user"; content: string | readonly UserContentPart[] }
  | { role: "assistant"; content: string };

export interface TurnAttachment {
  id: string;
  filename: string;
  mimeType: string;
  kind: AttachmentKind;
  data: Uint8Array;
  extractedText?: string;
}

export interface TurnRouter {
  route(input: {
    query: string;
    history: readonly ConversationMessage[];
    availableSkills: readonly SkillSummary[];
    flags: ExperimentFlags;
    modelId?: string;
    abortSignal?: AbortSignal;
  }): Promise<RouteDecision>;
}

export interface TurnResearchRequest {
  queries: readonly string[];
  maxQueries?: number;
  maxResultsPerQuery?: number;
  maxPages?: number;
  recencyDays?: number;
  pageTimeoutMs?: number;
  maxCharsPerPage?: number;
  maxTotalEvidenceChars?: number;
  signal?: AbortSignal;
  onStage?: (stage: "searching" | "reading_sources", detail?: string) => void;
}

export interface TurnGroundedSource {
  source: SourceRecord;
  markdown: string;
}

export interface TurnResearchResult {
  sources: TurnGroundedSource[];
  attempts: AttemptRecord[];
  evidencePromptBlock: string;
}

export interface TurnResearcher {
  readonly providerName: string;
  research(request: TurnResearchRequest): Promise<TurnResearchResult>;
  fetchPage?(
    url: string,
    focusQuery?: string,
    signal?: AbortSignal,
  ): Promise<TurnGroundedSource>;
}

export interface TurnPageExtractor {
  extract(
    url: string,
    opts: { timeoutMs: number; maxChars: number; signal?: AbortSignal },
  ): Promise<{
    url: string;
    title: string;
    domain: string;
    markdown: string;
    snippet: string;
    extractedChars: number;
    publishedAt?: string;
  }>;
}

export type ReasoningEffortLevel = "low" | "medium" | "high" | "provider-default";

export type ModelStreamChunk =
  | { type: "reasoning-delta"; text: string }
  | { type: "text-delta"; text: string };

export interface ModelStreamUsage {
  inputTokens: number;
  outputTokens: number;
  reasoningTokens: number;
  cachedInputTokens: number;
  totalTokens: number;
  costUsd?: number;
}

export interface ModelStreamRequest {
  model: LanguageModel;
  modelId: string;
  profile: ModelProfile;
  system: string;
  messages: readonly ModelStreamMessage[];
  temperature?: number;
  reasoning?: ReasoningEffortLevel;
  maxOutputTokens?: number;
  tools?: ToolSet;
  maxSteps?: number;
  abortSignal: AbortSignal;
}

export interface ModelStreamResult {
  chunks: AsyncIterable<ModelStreamChunk>;
  getUsage(): Promise<ModelStreamUsage | undefined>;
}

export type ModelStreamExecutor = (
  request: ModelStreamRequest,
) => ModelStreamResult;

export type SandboxLanguage = "python" | "javascript" | "typescript";

export interface TurnSandboxRequest {
  language: SandboxLanguage;
  code: string;
  files?: Record<string, string | Uint8Array>;
  timeoutMs: number;
  maxOutputBytes: number;
  networkEnabled: false;
  signal?: AbortSignal;
  onResource?: (resource: TurnResourceHandle) => void;
}

export interface TurnSandboxResult {
  stdout: string;
  stderr: string;
  exitCode: number;
  durationMs?: number;
  artifacts: Array<{ path: string; mimeType: string; content: string }>;
}

/** Structural twin of `@anvil/tools` CodeSandbox so the engine stays decoupled from tool drivers. */
export interface TurnCodeSandbox {
  readonly name: string;
  run(request: TurnSandboxRequest): Promise<TurnSandboxResult>;
}

export interface TurnMcpTool {
  name: string;
  server: string;
  toolName: string;
  description: string;
  inputSchema: Record<string, unknown>;
  readOnly: boolean;
  trust: "ask" | "auto";
}

export interface TurnMcpClient {
  listTools(): readonly TurnMcpTool[];
  callTool(req: {
    server: string;
    toolName: string;
    args: Record<string, unknown>;
    timeoutMs?: number;
    maxOutputBytes?: number;
    signal?: AbortSignal;
    onResource?: (handle: TurnResourceHandle) => void;
  }): Promise<{ text: string; isError: boolean }>;
}

export interface ToolApprovalRequest {
  itemId: string;
  server: string;
  toolName: string;
  toolKey: string;
  argsPreview: string;
  reason: string;
}

export type RequestToolApproval = (
  request: ToolApprovalRequest,
) => Promise<ToolApprovalDecision>;

export interface TurnCriticInput {
  query: string;
  checklist: readonly string[];
  draft: string;
  evidence: string;
  sandboxEvidence: string;
  model: LanguageModel;
  modelId: string;
  profile: ModelProfile;
  abortSignal: AbortSignal;
}

export interface TurnCriticResult {
  pass: boolean;
  feedback: string;
  usage?: ModelStreamUsage;
}

export type TurnCritic = (input: TurnCriticInput) => Promise<TurnCriticResult>;

export interface RunTurnInput {
  threadId: string;
  userId?: string;
  projectId?: string | null;
  projectCustomInstructions?: string;
  memoryMode?: ThreadMemoryMode;
  lastPassiveContextHash?: string;
  memoryTokenBudget?: number;
  awaitMemoryExtraction?: boolean;
  turnId?: string;
  clientMessageId?: string;
  input: string;
  history?: readonly ConversationMessage[];
  attachments?: readonly TurnAttachment[];
  modelId?: string;
  flags?: Partial<ExperimentFlags>;
  memoryPromptBlock?: string;
  evidencePromptBlock?: string;
  resources?: readonly TurnResourceHandle[];
  abortSignal?: AbortSignal;
}

export interface SteerTurnInput {
  threadId: string;
  userId?: string;
  projectId?: string | null;
  projectCustomInstructions?: string;
  memoryMode?: ThreadMemoryMode;
  lastPassiveContextHash?: string;
  memoryTokenBudget?: number;
  awaitMemoryExtraction?: boolean;
  expectedTurnId: string;
  turnId?: string;
  clientMessageId?: string;
  input: string;
  history?: readonly ConversationMessage[];
  attachments?: readonly TurnAttachment[];
  modelId?: string;
  flags?: Partial<ExperimentFlags>;
  memoryPromptBlock?: string;
  evidencePromptBlock?: string;
  resources?: readonly TurnResourceHandle[];
  abortSignal?: AbortSignal;
}

export interface TurnExecutionResult {
  threadId: string;
  turnId: string;
  clientMessageId: string;
  modelId: string;
  route: RouteDecision;
  matchedSkillName: string | null;
  status: TurnCompletionStatus;
  reasoningText: string;
  assistantText: string;
  sources: readonly SourceRecord[];
  memoryCitations: readonly MemoryCitation[];
  passiveContextHash?: string;
  passiveContextUnchanged?: boolean;
  memoryExtractionPromise?: Promise<MemoryProposal[]>;
  attempts: readonly AttemptRecord[];
  usage?: TokenUsage;
  error?: TurnError;
  ttftMs: number | null;
  latencyMs: number;
}

export interface TurnExecutionHandle {
  readonly threadId: string;
  readonly turnId: string;
  readonly clientMessageId: string;
  readonly events: AsyncIterable<TurnEvent>;
  readonly done: Promise<TurnExecutionResult>;
}

export class SteerConflictError extends Error {
  readonly threadId: string;
  readonly expectedTurnId: string;
  readonly activeTurnId: string | null;

  constructor(opts: {
    threadId: string;
    expectedTurnId: string;
    activeTurnId: string | null;
  }) {
    super(
      `Cannot steer thread "${opts.threadId}": expected active turn "${opts.expectedTurnId}", found "${opts.activeTurnId ?? "none"}"`,
    );
    this.name = "SteerConflictError";
    this.threadId = opts.threadId;
    this.expectedTurnId = opts.expectedTurnId;
    this.activeTurnId = opts.activeTurnId;
  }
}

export class ActiveTurnError extends Error {
  readonly threadId: string;
  readonly activeTurnId: string;

  constructor(threadId: string, activeTurnId: string) {
    super(
      `Thread "${threadId}" already has an active turn ("${activeTurnId}"). Interrupt or steer it first.`,
    );
    this.name = "ActiveTurnError";
    this.threadId = threadId;
    this.activeTurnId = activeTurnId;
  }
}
