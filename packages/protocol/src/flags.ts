import { z } from "zod";

export const RequestPrioritySchema = z.enum([
  "critical",
  "interactive",
  "background",
]);
export type RequestPriority = z.infer<typeof RequestPrioritySchema>;

export const ExperimentFlagsSchema = z.object({
  intentRouter: z.boolean(),
  fullPageSearch: z.boolean(),
  memoryCuration: z.boolean(),
  progressiveSkills: z.boolean(),
  codeSandbox: z.boolean(),
  selectiveVerify: z.boolean(),
  citationValidation: z.boolean(),
});
export type ExperimentFlags = z.infer<typeof ExperimentFlagsSchema>;

export const DEFAULT_EXPERIMENT_FLAGS: ExperimentFlags = {
  intentRouter: true,
  fullPageSearch: true,
  memoryCuration: true,
  progressiveSkills: true,
  codeSandbox: true,
  selectiveVerify: true,
  citationValidation: true,
};

export const RAW_BASELINE_FLAGS: ExperimentFlags = {
  intentRouter: false,
  fullPageSearch: false,
  memoryCuration: false,
  progressiveSkills: false,
  codeSandbox: false,
  selectiveVerify: false,
  citationValidation: false,
};
