import { z } from "zod";
import {
  ItemDisplayRoleSchema,
  SourceRecordSchema,
  TokenUsageSchema,
  TurnCompletionStatusSchema,
  TurnErrorSchema,
  TurnItemKindSchema,
  type TurnCompletionStatus,
} from "./events.ts";
import { ExperimentFlagsSchema } from "./flags.ts";
import {
  EpisodicSummaryMetaSchema,
  ExpertiseLevelSchema,
  FactBucketSchema,
  MemoryCitationSchema,
  MemoryFeedbackSchema,
  MemoryFeedbackVerdictSchema,
  StylePreferencesSchema,
  TemporalFactSchema,
  ThreadMemoryModeSchema,
  UserProfileSchema,
} from "./memory.ts";
import { RouteDecisionSchema } from "./route.ts";

export const SkillSummarySchema = z.object({
  name: z
    .string()
    .min(1)
    .regex(
      /^[a-z0-9]+(?:-[a-z0-9]+)*$/,
      "Skill name must be lowercase kebab-case",
    ),
  description: z.string().min(1),
});
export type SkillSummary = z.infer<typeof SkillSummarySchema>;

export interface TurnResourceHandle {
  id: string;
  onTurnEnded(reason: TurnCompletionStatus): Promise<void>;
}

export const TurnStatusSchema = z.enum([
  "running",
  "completed",
  "interrupted",
  "failed",
]);
export type TurnStatus = z.infer<typeof TurnStatusSchema>;

export const ThreadSummarySchema = z.object({
  id: z.string().min(1),
  userId: z.string().min(1),
  title: z.string().min(1),
  memoryMode: ThreadMemoryModeSchema,
  activeLeafTurnId: z.string().min(1).nullable(),
  createdAt: z.string().min(1),
  updatedAt: z.string().min(1),
});
export type ThreadSummary = z.infer<typeof ThreadSummarySchema>;

export const TurnItemContentSchema = z.object({
  text: z.string(),
  summaryIndex: z.number().int().nonnegative().optional(),
  artifactId: z.string().min(1).optional(),
  mimeType: z.string().min(1).optional(),
  title: z.string().min(1).optional(),
});
export type TurnItemContent = z.infer<typeof TurnItemContentSchema>;

export const TurnItemRecordSchema = z.object({
  id: z.string().min(1),
  turnId: z.string().min(1),
  seq: z.number().int().nonnegative(),
  role: ItemDisplayRoleSchema,
  kind: TurnItemKindSchema,
  content: TurnItemContentSchema,
  createdAt: z.string().min(1),
});
export type TurnItemRecord = z.infer<typeof TurnItemRecordSchema>;

export const TurnRecordSchema = z.object({
  id: z.string().min(1),
  threadId: z.string().min(1),
  parentTurnId: z.string().min(1).nullable(),
  clientMessageId: z.string().min(1),
  userText: z.string(),
  status: TurnStatusSchema,
  route: RouteDecisionSchema.nullable(),
  modelId: z.string().min(1),
  usage: TokenUsageSchema.nullable(),
  error: TurnErrorSchema.nullable(),
  createdAt: z.string().min(1),
  completedAt: z.string().min(1).nullable(),
  items: z.array(TurnItemRecordSchema),
  sources: z.array(SourceRecordSchema),
  memoryCitations: z.array(MemoryCitationSchema).default([]),
});
export type TurnRecord = z.infer<typeof TurnRecordSchema>;

export const ThreadSnapshotSchema = z.object({
  thread: ThreadSummarySchema,
  turns: z.array(TurnRecordSchema),
  activePathTurnIds: z.array(z.string().min(1)),
});
export type ThreadSnapshot = z.infer<typeof ThreadSnapshotSchema>;

export const CreateThreadRequestSchema = z.object({
  title: z.string().trim().min(1).max(160).optional(),
  memoryMode: ThreadMemoryModeSchema.optional(),
});
export type CreateThreadRequest = z.infer<typeof CreateThreadRequestSchema>;

export const StartTurnRequestSchema = z.object({
  input: z.string().trim().min(1),
  parentTurnId: z.string().min(1).nullable().optional(),
  clientMessageId: z.string().min(1).optional(),
  modelId: z.string().min(1).optional(),
  flags: ExperimentFlagsSchema.partial().optional(),
});
export type StartTurnRequest = z.infer<typeof StartTurnRequestSchema>;

export const SteerTurnRequestSchema = z.object({
  expectedTurnId: z.string().min(1),
  input: z.string().trim().min(1),
  clientMessageId: z.string().min(1).optional(),
  modelId: z.string().min(1).optional(),
  flags: ExperimentFlagsSchema.partial().optional(),
});
export type SteerTurnRequest = z.infer<typeof SteerTurnRequestSchema>;

export const InterruptTurnRequestSchema = z.object({
  turnId: z.string().min(1).optional(),
});
export type InterruptTurnRequest = z.infer<typeof InterruptTurnRequestSchema>;

export const ForkThreadRequestSchema = z.object({
  fromTurnId: z.string().min(1).nullable(),
  title: z.string().trim().min(1).max(160).optional(),
});
export type ForkThreadRequest = z.infer<typeof ForkThreadRequestSchema>;

export const RevertThreadRequestSchema = z.object({
  toTurnId: z.string().min(1).nullable(),
});
export type RevertThreadRequest = z.infer<typeof RevertThreadRequestSchema>;

export const ProviderUsageMeterSchema = z.object({
  status: z.enum(["ok", "rate-limited"]),
  percent: z.number().min(0).max(100),
  resetsAt: z.string().min(1),
});
export type ProviderUsageMeter = z.infer<typeof ProviderUsageMeterSchema>;

export const ProviderQuotaSummarySchema = z.object({
  provider: z.string().min(1),
  rolling: ProviderUsageMeterSchema,
  weekly: ProviderUsageMeterSchema,
  monthly: ProviderUsageMeterSchema,
});
export type ProviderQuotaSummary = z.infer<typeof ProviderQuotaSummarySchema>;

export const UpdateThreadMemoryModeRequestSchema = z.object({
  memoryMode: ThreadMemoryModeSchema,
});
export type UpdateThreadMemoryModeRequest = z.infer<
  typeof UpdateThreadMemoryModeRequestSchema
>;

export const UpdateUserProfileRequestSchema = z.object({
  customInstructions: z.string().max(4_000).optional(),
  expertiseMap: z.record(z.string(), ExpertiseLevelSchema).optional(),
  stylePreferences: StylePreferencesSchema.partial().optional(),
});
export type UpdateUserProfileRequest = z.infer<
  typeof UpdateUserProfileRequestSchema
>;

export const CreateTemporalFactRequestSchema = z.object({
  bucket: FactBucketSchema.default("SAVED_MEMORY"),
  entity: z.string().trim().min(1).max(120),
  statement: z.string().trim().min(1).max(1_000),
  confidence: z.number().min(0).max(1).default(0.95),
  pinned: z.boolean().default(false),
});
export type CreateTemporalFactRequest = z.infer<
  typeof CreateTemporalFactRequestSchema
>;

export const UpdateTemporalFactRequestSchema = z.object({
  bucket: FactBucketSchema.optional(),
  entity: z.string().trim().min(1).max(120).optional(),
  statement: z.string().trim().min(1).max(1_000).optional(),
  confidence: z.number().min(0).max(1).optional(),
  pinned: z.boolean().optional(),
  archived: z.boolean().optional(),
});
export type UpdateTemporalFactRequest = z.infer<
  typeof UpdateTemporalFactRequestSchema
>;

export const CreateMemoryFeedbackRequestSchema = z.object({
  memoryId: z.string().min(1),
  turnId: z.string().min(1).nullable().optional(),
  verdict: MemoryFeedbackVerdictSchema,
  note: z.string().trim().max(500).nullable().optional(),
});
export type CreateMemoryFeedbackRequest = z.infer<
  typeof CreateMemoryFeedbackRequestSchema
>;

export const MemoryInspectorSnapshotSchema = z.object({
  profile: UserProfileSchema,
  facts: z.array(TemporalFactSchema),
  episodes: z.array(EpisodicSummaryMetaSchema),
  feedback: z.array(MemoryFeedbackSchema),
});
export type MemoryInspectorSnapshot = z.infer<
  typeof MemoryInspectorSnapshotSchema
>;

export { TurnCompletionStatusSchema };
