import { z } from "zod";

export const TaskTypeSchema = z.enum([
  "quick_fact",
  "current_events",
  "deep_research",
  "coding",
  "debugging",
  "comparison",
  "writing",
  "math_data",
  "decision",
  "general",
]);
export type TaskType = z.infer<typeof TaskTypeSchema>;

export const EffortTierSchema = z.enum(["instant", "grounded", "deep"]);
export type EffortTier = z.infer<typeof EffortTierSchema>;

export const AnswerShapeSchema = z.enum([
  "concise_direct",
  "structured_guide",
  "comparison_table",
  "code_first",
  "artifact",
  "prose",
]);
export type AnswerShape = z.infer<typeof AnswerShapeSchema>;

export const MemoryDepthSchema = z.enum([
  "none",
  "profile_only",
  "full_curated",
]);
export type MemoryDepth = z.infer<typeof MemoryDepthSchema>;

export const RouteDecisionSchema = z.object({
  taskType: TaskTypeSchema,
  effort: EffortTierSchema,
  answerShape: AnswerShapeSchema,
  needsWebSearch: z.boolean(),
  searchQueries: z.array(z.string().min(1)).max(4),
  needsCodeSandbox: z.boolean(),
  memoryDepth: MemoryDepthSchema,
  candidateSkillNames: z.array(z.string().min(1)),
  shouldClarify: z.boolean(),
});
export type RouteDecision = z.infer<typeof RouteDecisionSchema>;

export function isFastPathRoute(route: RouteDecision): boolean {
  return (
    route.effort === "instant" &&
    !route.needsWebSearch &&
    !route.needsCodeSandbox
  );
}
