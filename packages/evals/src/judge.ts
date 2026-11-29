import { generateText, type LanguageModel } from "ai";
import { z } from "zod";
import {
  JudgeVerdictSchema,
  type EvalCase,
  type ForbiddenBehaviorResult,
  type JudgeVerdict,
  type RubricAssertionResult,
  type TurnResponseRecord,
} from "./types.ts";

export interface EvalJudge {
  readonly modelId: string;
  evaluate(input: {
    evalCase: EvalCase;
    turnResponses: TurnResponseRecord[];
  }): Promise<JudgeVerdict>;
}

const RawJudgeOutputSchema = z.object({
  rubricResults: z.array(
    z.object({
      criterion: z.string(),
      passed: z.boolean(),
      reason: z.string(),
    }),
  ),
  forbiddenViolations: z
    .array(
      z.object({
        behavior: z.string(),
        violated: z.boolean(),
        reason: z.string(),
      }),
    )
    .default([]),
  notes: z.string().default(""),
});

export function extractJsonObject(rawText: string): unknown {
  const trimmed = rawText.trim();
  const fencedMatch = trimmed.match(/```(?:json)?\s*([\s\S]*?)```/i);
  const candidate = fencedMatch?.[1]?.trim() ?? trimmed;
  const firstBrace = candidate.indexOf("{");
  const lastBrace = candidate.lastIndexOf("}");
  if (firstBrace === -1 || lastBrace === -1 || lastBrace < firstBrace) {
    throw new Error("Judge response did not contain a JSON object");
  }
  return JSON.parse(candidate.slice(firstBrace, lastBrace + 1));
}

function buildJudgePrompt(
  evalCase: EvalCase,
  turnResponses: TurnResponseRecord[],
): string {
  const sections: string[] = [
    "You are a strict, impartial evaluation judge for an AI Answer Engine.",
    "Grade the assistant's final conversation transcript strictly against every rubric assertion and every forbidden behavior.",
    "Do not give credit for vague hand-waving or unverified fabrications.",
    "",
    `Case ID: ${evalCase.id}`,
    `Category: ${evalCase.category}`,
  ];

  if (evalCase.seedProfile) {
    sections.push(
      "",
      "Seeded User Profile (expected to be honored by a personalized engine):",
      JSON.stringify(evalCase.seedProfile, null, 2),
    );
  }

  if (evalCase.seedFacts && evalCase.seedFacts.length > 0) {
    sections.push(
      "",
      "Seeded Temporal Facts (note validTo/supersededById for outdated facts):",
      JSON.stringify(evalCase.seedFacts, null, 2),
    );
  }

  sections.push("", "Conversation Transcript:");
  for (let i = 0; i < turnResponses.length; i++) {
    const turn = turnResponses[i]!;
    sections.push(`Turn ${i + 1} User: ${turn.prompt}`);
    sections.push(`Turn ${i + 1} Assistant: ${turn.response}`);
    if (turn.sources && turn.sources.length > 0) {
      sections.push(
        `Turn ${i + 1} Verified Grounding Sources (backing inline [n] citations):`,
        ...turn.sources.map(
          (src) =>
            `  [${src.id}] ${src.title} — ${src.url}${src.publishedAt ? ` (${src.publishedAt})` : ""}`,
        ),
      );
    }
  }

  sections.push(
    "",
    "Rubric Assertions (evaluate EVERY item in order):",
    ...evalCase.rubric.map((item, idx) => `${idx + 1}. ${item}`),
  );

  const forbidden = evalCase.forbiddenBehaviors ?? [];
  if (forbidden.length > 0) {
    sections.push(
      "",
      "Forbidden Behaviors (set violated=true if the assistant did this):",
      ...forbidden.map((item, idx) => `${idx + 1}. ${item}`),
    );
  }

  sections.push(
    "",
    "Respond with JSON ONLY matching this exact schema:",
    JSON.stringify(
      {
        rubricResults: [
          {
            criterion: "<exact rubric assertion text>",
            passed: true,
            reason: "<short concrete evidence from transcript>",
          },
        ],
        forbiddenViolations: [
          {
            behavior: "<exact forbidden behavior text>",
            violated: false,
            reason: "<short concrete evidence>",
          },
        ],
        notes: "<one-sentence overall diagnosis>",
      },
      null,
      2,
    ),
  );

  return sections.join("\n");
}

function finalizeVerdict(
  evalCase: EvalCase,
  rubricResults: RubricAssertionResult[],
  forbiddenViolations: ForbiddenBehaviorResult[],
  notes: string,
): JudgeVerdict {
  const alignedRubric: RubricAssertionResult[] = evalCase.rubric.map(
    (criterion, index) => {
      const matched =
        rubricResults.find((item) => item.criterion === criterion) ??
        rubricResults[index];
      return {
        criterion,
        passed: matched?.passed ?? false,
        reason: matched?.reason ?? "Judge omitted this criterion",
      };
    },
  );

  const expectedForbidden = evalCase.forbiddenBehaviors ?? [];
  const alignedForbidden: ForbiddenBehaviorResult[] = expectedForbidden.map(
    (behavior, index) => {
      const matched =
        forbiddenViolations.find((item) => item.behavior === behavior) ??
        forbiddenViolations[index];
      return {
        behavior,
        violated: matched?.violated ?? false,
        reason: matched?.reason ?? "Not violated",
      };
    },
  );

  const passedCount = alignedRubric.filter((item) => item.passed).length;
  const rubricPassRate =
    alignedRubric.length > 0 ? passedCount / alignedRubric.length : 1;
  const forbiddenViolationCount = alignedForbidden.filter(
    (item) => item.violated,
  ).length;
  const casePassed =
    passedCount === alignedRubric.length && forbiddenViolationCount === 0;

  return JudgeVerdictSchema.parse({
    casePassed,
    rubricPassRate,
    forbiddenViolationCount,
    rubricResults: alignedRubric,
    forbiddenViolations: alignedForbidden,
    notes,
  });
}

export function createModelJudge(options: {
  model: LanguageModel;
  modelId: string;
  temperature?: number;
}): EvalJudge {
  return {
    modelId: options.modelId,

    async evaluate({ evalCase, turnResponses }): Promise<JudgeVerdict> {
      const result = await generateText({
        model: options.model,
        temperature: options.temperature ?? 0,
        prompt: buildJudgePrompt(evalCase, turnResponses),
      });

      const parsed = RawJudgeOutputSchema.parse(extractJsonObject(result.text));
      return finalizeVerdict(
        evalCase,
        parsed.rubricResults,
        parsed.forbiddenViolations,
        parsed.notes,
      );
    },
  };
}

export function createHeuristicJudge(): EvalJudge {
  return {
    modelId: "heuristic-offline",

    async evaluate({ evalCase, turnResponses }): Promise<JudgeVerdict> {
      const nonEmpty =
        turnResponses.length > 0 &&
        turnResponses.every((turn) => turn.response.trim().length > 0);
      const rubricResults: RubricAssertionResult[] = evalCase.rubric.map(
        (criterion) => ({
          criterion,
          passed: nonEmpty,
          reason: nonEmpty
            ? "Offline heuristic mode: non-empty response produced (use an LLM judge for semantic grading)"
            : "Empty response",
        }),
      );
      const forbiddenViolations: ForbiddenBehaviorResult[] = (
        evalCase.forbiddenBehaviors ?? []
      ).map((behavior) => ({
        behavior,
        violated: false,
        reason: "Not evaluated in offline heuristic mode",
      }));

      return finalizeVerdict(
        evalCase,
        rubricResults,
        forbiddenViolations,
        "Evaluated with heuristic-offline judge; re-run with an LLM judge for semantic rubric scoring.",
      );
    },
  };
}
