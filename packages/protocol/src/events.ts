import { z } from "zod";
import { MemoryCitationSchema } from "./memory.ts";
import { RouteDecisionSchema } from "./route.ts";

export const ItemDisplayRoleSchema = z.enum(["bubble", "work", "keep"]);
export type ItemDisplayRole = z.infer<typeof ItemDisplayRoleSchema>;

export const TurnStageSchema = z.enum([
  "routing",
  "curating_memory",
  "searching",
  "reading_sources",
  "running_code",
  "drafting",
  "verifying",
]);
export type TurnStage = z.infer<typeof TurnStageSchema>;

export const TurnItemKindSchema = z.enum([
  "userMessage",
  "agentMessage",
  "reasoningSummary",
  "webSearch",
  "toolCall",
  "codeExecution",
  "artifact",
  "plan",
  "error",
]);
export type TurnItemKind = z.infer<typeof TurnItemKindSchema>;

export const SourceKindSchema = z.enum(["web", "doc", "tool", "file"]);
export type SourceKind = z.infer<typeof SourceKindSchema>;

export const SourceRecordSchema = z.object({
  id: z.number().int().positive(),
  url: z.string().min(1),
  title: z.string().min(1),
  domain: z.string().min(1),
  publishedAt: z.string().min(1).optional(),
  snippet: z.string(),
  extractedChars: z.number().int().nonnegative(),
  kind: SourceKindSchema,
});
export type SourceRecord = z.infer<typeof SourceRecordSchema>;

export const AttemptSubsystemSchema = z.enum([
  "search",
  "fetch",
  "sandbox",
  "skill",
  "model",
  "memory",
  "mcp",
]);
export type AttemptSubsystem = z.infer<typeof AttemptSubsystemSchema>;

export const ToolApprovalDecisionSchema = z.enum([
  "approve",
  "deny",
  "always_allow_session",
]);
export type ToolApprovalDecision = z.infer<typeof ToolApprovalDecisionSchema>;

export const AttemptOutcomeSchema = z.enum(["succeeded", "skipped", "failed"]);
export type AttemptOutcome = z.infer<typeof AttemptOutcomeSchema>;

export const AttemptRecordSchema = z.object({
  subsystem: AttemptSubsystemSchema,
  target: z.string().min(1),
  outcome: AttemptOutcomeSchema,
  reason: z.string().min(1).optional(),
  durationMs: z.number().nonnegative(),
});
export type AttemptRecord = z.infer<typeof AttemptRecordSchema>;

export const TokenUsageSchema = z.object({
  inputTokens: z.number().int().nonnegative(),
  outputTokens: z.number().int().nonnegative(),
  reasoningTokens: z.number().int().nonnegative().optional(),
  cachedInputTokens: z.number().int().nonnegative().optional(),
  totalTokens: z.number().int().nonnegative(),
  costUsd: z.number().nonnegative().optional(),
});
export type TokenUsage = z.infer<typeof TokenUsageSchema>;

export const TurnErrorSchema = z.object({
  code: z.string().min(1),
  message: z.string().min(1),
  retryable: z.boolean(),
});
export type TurnError = z.infer<typeof TurnErrorSchema>;

export const TurnCompletionStatusSchema = z.enum([
  "completed",
  "interrupted",
  "failed",
]);
export type TurnCompletionStatus = z.infer<typeof TurnCompletionStatusSchema>;

const TurnEnvelope = {
  threadId: z.string().min(1),
  turnId: z.string().min(1),
};

const ItemEnvelope = {
  ...TurnEnvelope,
  itemId: z.string().min(1),
};

export const TurnEventSchema = z.discriminatedUnion("type", [
  z.object({
    type: z.literal("turn/started"),
    ...TurnEnvelope,
    clientMessageId: z.string().min(1),
    resolvedModelId: z.string().min(1).optional(),
    escalatedFromModelId: z.string().min(1).optional(),
    route: RouteDecisionSchema,
  }),
  z.object({
    type: z.literal("turn/stage"),
    ...TurnEnvelope,
    stage: TurnStageSchema,
    detail: z.string().optional(),
  }),
  z.object({
    type: z.literal("item/started"),
    ...ItemEnvelope,
    role: ItemDisplayRoleSchema,
    itemKind: TurnItemKindSchema,
  }),
  z.object({
    type: z.literal("item/agentMessage/delta"),
    ...ItemEnvelope,
    delta: z.string(),
  }),
  z.object({
    type: z.literal("item/agentMessage/replace"),
    ...ItemEnvelope,
    text: z.string(),
  }),
  z.object({
    type: z.literal("item/reasoningSummary/delta"),
    ...ItemEnvelope,
    summaryIndex: z.number().int().nonnegative(),
    delta: z.string(),
  }),
  z.object({
    type: z.literal("item/toolOutput/delta"),
    ...ItemEnvelope,
    delta: z.string(),
  }),
  z.object({
    type: z.literal("item/artifact/delta"),
    ...ItemEnvelope,
    artifactId: z.string().min(1),
    mimeType: z.string().min(1),
    title: z.string().min(1),
    delta: z.string(),
  }),
  z.object({
    type: z.literal("item/completed"),
    ...ItemEnvelope,
  }),
  z.object({
    type: z.literal("source/registered"),
    ...TurnEnvelope,
    source: SourceRecordSchema,
  }),
  z.object({
    type: z.literal("memory/applied"),
    ...TurnEnvelope,
    citations: z.array(MemoryCitationSchema),
  }),
  z.object({
    type: z.literal("attempt/recorded"),
    ...TurnEnvelope,
    attempt: AttemptRecordSchema,
  }),
  z.object({
    type: z.literal("turn/followups"),
    ...TurnEnvelope,
    suggestions: z.array(z.string().min(1)),
  }),
  z.object({
    type: z.literal("tool/approvalRequired"),
    ...ItemEnvelope,
    approvalId: z.string().min(1),
    server: z.string().min(1),
    toolName: z.string().min(1),
    argsPreview: z.string(),
    reason: z.string().min(1),
  }),
  z.object({
    type: z.literal("tool/approvalResolved"),
    ...ItemEnvelope,
    approvalId: z.string().min(1),
    decision: ToolApprovalDecisionSchema,
  }),
  z.object({
    type: z.literal("turn/completed"),
    ...TurnEnvelope,
    status: TurnCompletionStatusSchema,
    usage: TokenUsageSchema.optional(),
    error: TurnErrorSchema.optional(),
  }),
]);
export type TurnEvent = z.infer<typeof TurnEventSchema>;

export function parseTurnEvent(raw: unknown): TurnEvent {
  return TurnEventSchema.parse(raw);
}

export function parseTurnEventLine(line: string): TurnEvent {
  return TurnEventSchema.parse(JSON.parse(line));
}

export function serializeTurnEvent(event: TurnEvent): string {
  return JSON.stringify(TurnEventSchema.parse(event));
}
