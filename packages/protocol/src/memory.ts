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

export const TemporalFactSchema = z.object({
  id: z.string().min(1),
  userId: z.string().min(1),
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
