import { z } from "zod";

export const SkillOutputContractSchema = z.object({
  requiredHeadings: z.array(z.string().min(1)).optional(),
  forbiddenPhrases: z.array(z.string().min(1)).optional(),
  requireCodeFenceFirst: z.boolean().optional(),
  maxWords: z.number().int().positive().optional(),
});
export type SkillOutputContract = z.infer<typeof SkillOutputContractSchema>;

export interface ContractValidationResult {
  passed: boolean;
  violations: string[];
}

export function validateSkillOutput(
  output: string,
  contract: SkillOutputContract,
): ContractValidationResult {
  const violations: string[] = [];
  const trimmed = output.trim();

  if (contract.requireCodeFenceFirst && !trimmed.startsWith("```")) {
    violations.push("Output must begin immediately with a fenced code block");
  }

  if (contract.requiredHeadings) {
    const lower = trimmed.toLowerCase();
    for (const heading of contract.requiredHeadings) {
      if (!lower.includes(heading.toLowerCase())) {
        violations.push(`Missing required section or heading: "${heading}"`);
      }
    }
  }

  if (contract.forbiddenPhrases) {
    const lower = trimmed.toLowerCase();
    for (const phrase of contract.forbiddenPhrases) {
      if (lower.includes(phrase.toLowerCase())) {
        violations.push(`Contains forbidden phrase: "${phrase}"`);
      }
    }
  }

  if (contract.maxWords !== undefined) {
    const words = trimmed.split(/\s+/).filter(Boolean).length;
    if (words > contract.maxWords) {
      violations.push(
        `Word count ${words} exceeds maxWords limit of ${contract.maxWords}`,
      );
    }
  }

  return {
    passed: violations.length === 0,
    violations,
  };
}
