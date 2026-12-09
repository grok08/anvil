import { z } from "zod";

export const MemoryBucketSchema = z.enum([
  "SAVED_MEMORY",
  "GENERAL_MEMORY",
  "PAST_CONVERSATION",
  "CUSTOM_INSTRUCTIONS",
]);
export type MemoryBucket = z.infer<typeof MemoryBucketSchema>;

export const FactBucketSchema = z.enum(["SAVED_MEMORY", "GENERAL_MEMORY"]);
export type FactBucket = z.infer<typeof FactBucketSchema>;

export const ThreadMemoryModeSchema = z.enum([
  "full",
  "read_only",
  "incognito",
]);
export type ThreadMemoryMode = z.infer<typeof ThreadMemoryModeSchema>;

export const MemoryCitationSchema = z.object({
  memoryId: z.string().min(1),
  bucket: MemoryBucketSchema,
  summary: z.string().min(1),
  confidence: z.number().min(0).max(1),
});
export type MemoryCitation = z.infer<typeof MemoryCitationSchema>;

export const ExpertiseLevelSchema = z.enum([
  "beginner",
  "intermediate",
  "expert",
]);
export type ExpertiseLevel = z.infer<typeof ExpertiseLevelSchema>;

export const StylePreferencesSchema = z.object({
  conciseness: z.enum(["terse", "balanced", "detailed"]),
  codeFirst: z.boolean(),
  tone: z.string(),
  units: z.enum(["metric", "imperial", "auto"]),
});
export type StylePreferences = z.infer<typeof StylePreferencesSchema>;

export const UserProfileSchema = z.object({
  userId: z.string().min(1),
  customInstructions: z.string(),
  expertiseMap: z.record(z.string(), ExpertiseLevelSchema),
  stylePreferences: StylePreferencesSchema,
  updatedAt: z.string().min(1),
});
export type UserProfile = z.infer<typeof UserProfileSchema>;

export const ProjectSchema = z.object({
  id: z.string().min(1),
  userId: z.string().min(1),
  name: z.string().min(1),
  description: z.string(),
  customInstructions: z.string(),
  createdAt: z.string().min(1),
  updatedAt: z.string().min(1),
});
export type Project = z.infer<typeof ProjectSchema>;

export const TemporalFactSchema = z.object({
  id: z.string().min(1),
  userId: z.string().min(1),
  projectId: z.string().min(1).nullable().optional(),
  bucket: FactBucketSchema,
  entity: z.string().min(1),
  statement: z.string().min(1),
  confidence: z.number().min(0).max(1),
  validFrom: z.string().min(1),
  validTo: z.string().min(1).nullable(),
  supersededById: z.string().min(1).nullable(),
  sourceTurnId: z.string().min(1).nullable(),
  pinned: z.boolean(),
});
export type TemporalFact = z.infer<typeof TemporalFactSchema>;

export const EpisodicSummaryMetaSchema = z.object({
  id: z.string().min(1),
  userId: z.string().min(1),
  projectId: z.string().min(1).nullable().optional(),
  threadId: z.string().min(1),
  topicTags: z.array(z.string().min(1)),
  summary: z.string().min(1),
  createdAt: z.string().min(1),
});
export type EpisodicSummaryMeta = z.infer<typeof EpisodicSummaryMetaSchema>;

export interface EpisodicSummary extends EpisodicSummaryMeta {
  embedding: Float32Array;
}

export const MemoryFeedbackVerdictSchema = z.enum([
  "helpful",
  "unhelpful",
  "wrong",
  "creepy",
]);
export type MemoryFeedbackVerdict = z.infer<typeof MemoryFeedbackVerdictSchema>;

export const MemoryFeedbackSchema = z.object({
  id: z.string().min(1),
  userId: z.string().min(1),
  memoryId: z.string().min(1),
  turnId: z.string().min(1).nullable(),
  verdict: MemoryFeedbackVerdictSchema,
  note: z.string().nullable(),
  createdAt: z.string().min(1),
});
export type MemoryFeedback = z.infer<typeof MemoryFeedbackSchema>;

export const MemoryProposalSchema = z.discriminatedUnion("kind", [
  z.object({
    kind: z.literal("upsert_fact"),
    bucket: FactBucketSchema,
    entity: z.string().min(1),
    statement: z.string().min(1),
    confidence: z.number().min(0).max(1),
    pinned: z.boolean().optional(),
  }),
  z.object({
    kind: z.literal("update_profile"),
    customInstructions: z.string().optional(),
    expertiseMap: z.record(z.string(), ExpertiseLevelSchema).optional(),
    stylePreferences: StylePreferencesSchema.partial().optional(),
  }),
  z.object({
    kind: z.literal("create_episode"),
    topicTags: z.array(z.string().min(1)).min(1),
    summary: z.string().min(1),
  }),
]);
export type MemoryProposal = z.infer<typeof MemoryProposalSchema>;

export const DEFAULT_STYLE_PREFERENCES: StylePreferences = {
  conciseness: "balanced",
  codeFirst: false,
  tone: "neutral",
  units: "auto",
};

export function createDefaultUserProfile(
  userId: string = "local",
  now: string = new Date().toISOString(),
): UserProfile {
  return {
    userId,
    customInstructions: "",
    expertiseMap: {},
    stylePreferences: { ...DEFAULT_STYLE_PREFERENCES },
    updatedAt: now,
  };
}

