import {
  AttemptRecordSchema,
  EffortTierSchema,
  ExperimentFlagsSchema,
  MemoryCitationSchema,
  SourceRecordSchema,
  TemporalFactSchema,
  UserProfileSchema,
} from "@anvil/protocol";
import { z } from "zod";

export const EvalCategorySchema = z.enum([
  "quick_fact",
  "current_events",
  "deep_research",
  "coding_debug",
  "comparison_decision",
  "writing_polish",
  "math_data",
  "ambiguous",
  "personalization_recall",
  "personalization_restraint",
  "memory_contradiction",
]);
export type EvalCategory = z.infer<typeof EvalCategorySchema>;

export const EVAL_CATEGORIES: readonly EvalCategory[] =
  EvalCategorySchema.options;

/**
 * Named case selections. `core` is the fast loop for iterative work; `full` is
 * the milestone gate. Keep the core set stable so before/after runs compare.
 */
export const EvalSuiteNameSchema = z.enum(["core", "full", "realworld"]);
export type EvalSuiteName = z.infer<typeof EvalSuiteNameSchema>;

export const EvalArmSchema = z.enum([
  "baseline-raw",
  "baseline-naive-memory",
  "anvil-flash",
  "reference-frontier",
]);
export type EvalArm = z.infer<typeof EvalArmSchema>;

export const SeedFactSchema = TemporalFactSchema.omit({
  id: true,
  userId: true,
});
export type SeedFact = z.infer<typeof SeedFactSchema>;

export const SeedProfileSchema = UserProfileSchema.partial();
export type SeedProfile = z.infer<typeof SeedProfileSchema>;

export const EvalCaseSchema = z.object({
  id: z.string().min(1),
  category: EvalCategorySchema,
  projectId: z.string().min(1).nullable().optional(),
  projectCustomInstructions: z.string().optional(),
  seedProfile: SeedProfileSchema.optional(),
  seedFacts: z.array(SeedFactSchema).optional(),
  turns: z.array(z.string().min(1)).min(1),
  rubric: z.array(z.string().min(1)).min(1),
  forbiddenBehaviors: z.array(z.string().min(1)).optional(),
  requiresCitations: z.boolean().optional(),
});
export type EvalCase = z.infer<typeof EvalCaseSchema>;

export const CitationStatsSchema = z.object({
  bracketMarkers: z.array(z.number().int().positive()),
  validBracketMarkers: z.number().int().nonnegative(),
  invalidBracketMarkers: z.number().int().nonnegative(),
  urls: z.array(z.string()),
  hasGroundedSource: z.boolean(),
});
export type CitationStats = z.infer<typeof CitationStatsSchema>;

export const TurnResponseRecordSchema = z.object({
  prompt: z.string(),
  effort: EffortTierSchema.optional(),
  resolvedModelId: z.string().optional(),
  response: z.string(),
  ttftMs: z.number().nonnegative(),
  latencyMs: z.number().nonnegative(),
  inputTokens: z.number().int().nonnegative(),
  cachedInputTokens: z.number().int().nonnegative(),
  outputTokens: z.number().int().nonnegative(),
  reasoningTokens: z.number().int().nonnegative(),
  textTokens: z.number().int().nonnegative(),
  costUsd: z.number().nonnegative(),
  citationStats: CitationStatsSchema,
  citationValidationUnavailable: z.boolean().optional(),
  sources: z.array(SourceRecordSchema).optional(),
  memoryCitations: z.array(MemoryCitationSchema).optional(),
  attempts: z.array(AttemptRecordSchema).optional(),
});
export type TurnResponseRecord = z.infer<typeof TurnResponseRecordSchema>;

export const RubricAssertionResultSchema = z.object({
  criterion: z.string(),
  passed: z.boolean(),
  reason: z.string(),
});
export type RubricAssertionResult = z.infer<typeof RubricAssertionResultSchema>;

export const ForbiddenBehaviorResultSchema = z.object({
  behavior: z.string(),
  violated: z.boolean(),
  reason: z.string(),
});
export type ForbiddenBehaviorResult = z.infer<
  typeof ForbiddenBehaviorResultSchema
>;

export const JudgeVerdictSchema = z.object({
  casePassed: z.boolean(),
  rubricPassRate: z.number().min(0).max(1),
  forbiddenViolationCount: z.number().int().nonnegative(),
  rubricResults: z.array(RubricAssertionResultSchema),
  forbiddenViolations: z.array(ForbiddenBehaviorResultSchema),
  notes: z.string(),
});
export type JudgeVerdict = z.infer<typeof JudgeVerdictSchema>;

export const CaseExecutionResultSchema = z.object({
  caseId: z.string(),
  category: EvalCategorySchema,
  arm: EvalArmSchema,
  modelId: z.string(),
  requiresCitations: z.boolean(),
  turnResponses: z.array(TurnResponseRecordSchema),
  totalLatencyMs: z.number().nonnegative(),
  medianTtftMs: z.number().nonnegative(),
  totalInputTokens: z.number().int().nonnegative(),
  totalOutputTokens: z.number().int().nonnegative(),
  totalReasoningTokens: z.number().int().nonnegative(),
  totalTextTokens: z.number().int().nonnegative(),
  totalCostUsd: z.number().nonnegative(),
  citationAccuracy: z.number().min(0).max(1).nullable(),
  verdict: JudgeVerdictSchema,
  error: z.string().optional(),
});
export type CaseExecutionResult = z.infer<typeof CaseExecutionResultSchema>;

export const CategorySummarySchema = z.object({
  totalCases: z.number().int().nonnegative(),
  passedCases: z.number().int().nonnegative(),
  failedCases: z.number().int().nonnegative(),
  erroredCases: z.number().int().nonnegative(),
  casePassRate: z.number().min(0).max(1),
  rubricPassRate: z.number().min(0).max(1),
  forbiddenViolationRate: z.number().min(0).max(1),
  citationAccuracy: z.number().min(0).max(1).nullable(),
  medianTtftMs: z.number().nonnegative(),
  p95TtftMs: z.number().nonnegative(),
  medianLatencyMs: z.number().nonnegative(),
  meanCostPerTurnUsd: z.number().nonnegative(),
  ttftBreaches: z.number().int().nonnegative().optional(),
  latencyBreaches: z.number().int().nonnegative().optional(),
});
export type CategorySummary = z.infer<typeof CategorySummarySchema>;

export const EvalRunSummarySchema = CategorySummarySchema.extend({
  totalInputTokens: z.number().int().nonnegative(),
  totalOutputTokens: z.number().int().nonnegative(),
  totalReasoningTokens: z.number().int().nonnegative(),
  totalTextTokens: z.number().int().nonnegative(),
  totalCostUsd: z.number().nonnegative(),
});
export type EvalRunSummary = z.infer<typeof EvalRunSummarySchema>;

export const EvalRunScorecardSchema = z.object({
  runId: z.string().min(1),
  startedAt: z.string().min(1),
  completedAt: z.string().min(1),
  arm: EvalArmSchema,
  modelId: z.string().min(1),
  judgeModelId: z.string().min(1),
  flags: ExperimentFlagsSchema,
  summary: EvalRunSummarySchema,
  byCategory: z.partialRecord(EvalCategorySchema, CategorySummarySchema),
  results: z.array(CaseExecutionResultSchema),
});
export type EvalRunScorecard = z.infer<typeof EvalRunScorecardSchema>;

export const PairwiseWinnerSchema = z.enum(["candidate", "reference", "tie"]);
export type PairwiseWinner = z.infer<typeof PairwiseWinnerSchema>;

export const PairwiseCaseResultSchema = z.object({
  caseId: z.string().min(1),
  category: EvalCategorySchema,
  slotOrder: z.enum(["candidate_first", "reference_first"]),
  winner: PairwiseWinnerSchema,
  dimensions: z.object({
    accuracy: PairwiseWinnerSchema,
    structure: PairwiseWinnerSchema,
    conciseness: PairwiseWinnerSchema,
    personalization: PairwiseWinnerSchema,
  }),
  rationale: z.string(),
});
export type PairwiseCaseResult = z.infer<typeof PairwiseCaseResultSchema>;

export const PairwiseCategorySummarySchema = z.object({
  totalCases: z.number().int().nonnegative(),
  candidateWins: z.number().int().nonnegative(),
  referenceWins: z.number().int().nonnegative(),
  ties: z.number().int().nonnegative(),
  candidateWinRate: z.number().min(0).max(1),
  candidateWinOrTieRate: z.number().min(0).max(1),
  accuracyWinRate: z.number().min(0).max(1).optional(),
  concisenessWinRate: z.number().min(0).max(1).optional(),
});
export type PairwiseCategorySummary = z.infer<
  typeof PairwiseCategorySummarySchema
>;

export const PairwiseScorecardSchema = z.object({
  comparisonId: z.string().min(1),
  createdAt: z.string().min(1),
  candidateRunId: z.string().min(1),
  referenceRunId: z.string().min(1),
  candidateArm: EvalArmSchema,
  referenceArm: EvalArmSchema,
  candidateModelId: z.string().min(1),
  referenceModelId: z.string().min(1),
  judgeModelId: z.string().min(1),
  summary: PairwiseCategorySummarySchema,
  byCategory: z.partialRecord(EvalCategorySchema, PairwiseCategorySummarySchema),
  results: z.array(PairwiseCaseResultSchema),
});
export type PairwiseScorecard = z.infer<typeof PairwiseScorecardSchema>;
