import { z } from "zod";

export const VerbosityBiasSchema = z.enum(["terse", "balanced", "verbose"]);
export type VerbosityBias = z.infer<typeof VerbosityBiasSchema>;

export const ModelCapabilitiesSchema = z.object({
  nativeReasoning: z.boolean(),
  strictJsonSchema: z.boolean(),
  parallelToolCalls: z.boolean(),
  vision: z.boolean(),
});
export type ModelCapabilities = z.infer<typeof ModelCapabilitiesSchema>;

export const ModelCalibrationSchema = z.object({
  verbosityBias: VerbosityBiasSchema,
  needsExplicitOutlineOnDeep: z.boolean(),
  needsCriticOnDeep: z.boolean(),
  recommendedTemperature: z.number().min(0).max(2),
  maxToolSchemaDepth: z.number().int().positive(),
  /**
   * Output-token cap for non-streamed helper calls (critic, sandbox codegen). Reasoning
   * tokens count against it, so native-reasoning models need far more than the visible text.
   */
  helperMaxOutputTokens: z.number().int().positive().optional(),
});
export type ModelCalibration = z.infer<typeof ModelCalibrationSchema>;

export const ModelProfileSchema = z
  .object({
    id: z.string().min(1),
    provider: z.string().min(1),
    tier: z.enum(["fast", "balanced", "frontier"]).optional(),
    contextWindow: z.number().int().positive(),
    effectiveContextBudget: z.number().int().positive(),
    capabilities: ModelCapabilitiesSchema,
    calibration: ModelCalibrationSchema,
  })
  .refine(
    (profile) => profile.effectiveContextBudget <= profile.contextWindow,
    {
      message: "effectiveContextBudget cannot exceed contextWindow",
      path: ["effectiveContextBudget"],
    },
  );
export type ModelProfile = z.infer<typeof ModelProfileSchema>;
