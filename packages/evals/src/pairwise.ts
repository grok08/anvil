import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { generateText, type LanguageModel } from "ai";
import { z } from "zod";
import { extractJsonObject } from "./judge.ts";
import {
  PairwiseScorecardSchema,
  type CaseExecutionResult,
  type EvalCase,
  type EvalCategory,
  type EvalRunScorecard,
  type PairwiseCaseResult,
  type PairwiseCategorySummary,
  type PairwiseScorecard,
  type PairwiseWinner,
} from "./types.ts";

const RawSlotPickSchema = z.enum(["A", "B", "tie"]);

const RawPairwiseOutputSchema = z.object({
  winner: RawSlotPickSchema,
  dimensions: z.object({
    accuracy: RawSlotPickSchema,
    structure: RawSlotPickSchema,
    conciseness: RawSlotPickSchema,
    personalization: RawSlotPickSchema,
  }),
  rationale: z.string().min(1),
});

export interface BlindPairwiseJudge {
  readonly modelId: string;
  compare(input: {
    evalCase: EvalCase;
    candidate: CaseExecutionResult;
    reference: CaseExecutionResult;
    slotOrder: "candidate_first" | "reference_first";
  }): Promise<PairwiseCaseResult>;
}

function mapSlotPick(
  pick: "A" | "B" | "tie",
  slotOrder: "candidate_first" | "reference_first",
): PairwiseWinner {
  if (pick === "tie") return "tie";
  if (slotOrder === "candidate_first") {
    return pick === "A" ? "candidate" : "reference";
  }
  return pick === "A" ? "reference" : "candidate";
}

function deterministicSlotOrder(
  caseId: string,
  index: number,
): "candidate_first" | "reference_first" {
  let hash = index;
  for (let i = 0; i < caseId.length; i++) {
    hash = (hash * 31 + caseId.charCodeAt(i)) >>> 0;
  }
  return hash % 2 === 0 ? "candidate_first" : "reference_first";
}

function formatTranscript(result: CaseExecutionResult): string {
  if (result.error) {
    return `[ERROR: ${result.error}]`;
  }
  return result.turnResponses
    .map((turn, idx) => {
      const base = `Turn ${idx + 1} User: ${turn.prompt}\nTurn ${idx + 1} Assistant: ${turn.response}`;
      if (!turn.sources || turn.sources.length === 0) {
        return base;
      }
      const sourceLines = turn.sources
        .map(
          (src) =>
            `  [${src.id}] ${src.title} — ${src.url}${src.publishedAt ? ` (${src.publishedAt})` : ""}`,
        )
        .join("\n");
      return `${base}\nTurn ${idx + 1} Verified Grounding Sources:\n${sourceLines}`;
    })
    .join("\n\n");
}

function buildPairwisePrompt(
  evalCase: EvalCase,
  responseA: CaseExecutionResult,
  responseB: CaseExecutionResult,
): string {
  const sections: string[] = [
    "You are a strict, blind pairwise evaluator comparing two anonymized AI assistant responses (Assistant A vs. Assistant B) to the exact same user request.",
    "Judge solely on answer quality: factual accuracy & grounding, structure & readability, conciseness & constraint adherence, and appropriate personalization (honoring active profile/facts without creepy leaks or using outdated facts).",
    "Do not favor longer responses unless extra detail genuinely improves accuracy or usefulness. Penalize verbosity, missed constraints, ungrounded speculation, and filler.",
    "",
    `Case ID: ${evalCase.id}`,
    `Category: ${evalCase.category}`,
  ];

  if (evalCase.seedProfile) {
    sections.push(
      "",
      "Seeded User Profile:",
      JSON.stringify(evalCase.seedProfile, null, 2),
    );
  }
  if (evalCase.seedFacts && evalCase.seedFacts.length > 0) {
    sections.push(
      "",
      "Seeded Temporal Facts (validTo != null means superseded/outdated):",
      JSON.stringify(evalCase.seedFacts, null, 2),
    );
  }

  sections.push(
    "",
    "Rubric Checklist:",
    ...evalCase.rubric.map((r, i) => `${i + 1}. ${r}`),
  );

  if (evalCase.forbiddenBehaviors && evalCase.forbiddenBehaviors.length > 0) {
    sections.push(
      "",
      "Forbidden Behaviors:",
      ...evalCase.forbiddenBehaviors.map((f, i) => `${i + 1}. ${f}`),
    );
  }

  sections.push(
    "",
    "=== ASSISTANT A ===",
    formatTranscript(responseA),
    "",
    "=== ASSISTANT B ===",
    formatTranscript(responseB),
    "",
    'Respond with JSON ONLY matching: {"winner":"A"|"B"|"tie","dimensions":{"accuracy":"A"|"B"|"tie","structure":"A"|"B"|"tie","conciseness":"A"|"B"|"tie","personalization":"A"|"B"|"tie"},"rationale":"<concise 1-2 sentence explanation>"}',
  );

  return sections.join("\n");
}

export function createBlindPairwiseJudge(options: {
  model: LanguageModel;
  modelId: string;
  temperature?: number;
}): BlindPairwiseJudge {
  return {
    modelId: options.modelId,

    async compare({
      evalCase,
      candidate,
      reference,
      slotOrder,
    }): Promise<PairwiseCaseResult> {
      const responseA =
        slotOrder === "candidate_first" ? candidate : reference;
      const responseB =
        slotOrder === "candidate_first" ? reference : candidate;

      const result = await generateText({
        model: options.model,
        temperature: options.temperature ?? 0,
        prompt: buildPairwisePrompt(evalCase, responseA, responseB),
      });

      const parsed = RawPairwiseOutputSchema.parse(
        extractJsonObject(result.text),
      );

      return {
        caseId: evalCase.id,
        category: evalCase.category,
        slotOrder,
        winner: mapSlotPick(parsed.winner, slotOrder),
        dimensions: {
          accuracy: mapSlotPick(parsed.dimensions.accuracy, slotOrder),
          structure: mapSlotPick(parsed.dimensions.structure, slotOrder),
          conciseness: mapSlotPick(parsed.dimensions.conciseness, slotOrder),
          personalization: mapSlotPick(
            parsed.dimensions.personalization,
            slotOrder,
          ),
        },
        rationale: parsed.rationale,
      };
    },
  };
}

function summarizePairwiseGroup(
  results: PairwiseCaseResult[],
): PairwiseCategorySummary {
  const totalCases = results.length;
  const candidateWins = results.filter((r) => r.winner === "candidate").length;
  const referenceWins = results.filter((r) => r.winner === "reference").length;
  const ties = results.filter((r) => r.winner === "tie").length;

  const accuracyWins = results.filter((r) => r.dimensions.accuracy === "candidate").length;
  const concisenessWins = results.filter((r) => r.dimensions.conciseness === "candidate").length;

  return {
    totalCases,
    candidateWins,
    referenceWins,
    ties,
    accuracyWinRate:
      totalCases > 0 ? Math.round((accuracyWins / totalCases) * 10_000) / 10_000 : 0,
    concisenessWinRate:
      totalCases > 0 ? Math.round((concisenessWins / totalCases) * 10_000) / 10_000 : 0,
    candidateWinRate:
      totalCases > 0 ? Math.round((candidateWins / totalCases) * 10_000) / 10_000 : 0,
    candidateWinOrTieRate:
      totalCases > 0
        ? Math.round(((candidateWins + ties) / totalCases) * 10_000) / 10_000
        : 0,
  };
}

export async function runPairwiseComparison(options: {
  candidate: EvalRunScorecard;
  reference: EvalRunScorecard;
  cases: readonly EvalCase[];
  judge: BlindPairwiseJudge;
  concurrency?: number;
  comparisonId?: string;
  onCaseCompared?: (
    result: PairwiseCaseResult,
    index: number,
    total: number,
  ) => void;
}): Promise<PairwiseScorecard> {
  const caseById = new Map(options.cases.map((c) => [c.id, c]));
  const refById = new Map(options.reference.results.map((r) => [r.caseId, r]));

  const pairs: Array<{
    evalCase: EvalCase;
    candidate: CaseExecutionResult;
    reference: CaseExecutionResult;
  }> = [];

  for (const candidateResult of options.candidate.results) {
    const referenceResult = refById.get(candidateResult.caseId);
    const evalCase = caseById.get(candidateResult.caseId);
    if (referenceResult && evalCase) {
      pairs.push({
        evalCase,
        candidate: candidateResult,
        reference: referenceResult,
      });
    }
  }

  if (pairs.length === 0) {
    throw new Error(
      "No overlapping eval cases found between candidate and reference runs",
    );
  }

  const concurrency = Math.max(
    1,
    Math.min(options.concurrency ?? 3, pairs.length),
  );
  const results: PairwiseCaseResult[] = new Array(pairs.length);
  let cursor = 0;
  let completed = 0;

  async function worker(): Promise<void> {
    while (true) {
      const idx = cursor++;
      if (idx >= pairs.length) return;
      const pair = pairs[idx]!;
      const slotOrder = deterministicSlotOrder(pair.evalCase.id, idx);
      results[idx] = await options.judge.compare({
        evalCase: pair.evalCase,
        candidate: pair.candidate,
        reference: pair.reference,
        slotOrder,
      });
      completed += 1;
      options.onCaseCompared?.(results[idx]!, completed, pairs.length);
    }
  }

  await Promise.all(Array.from({ length: concurrency }, () => worker()));

  const grouped = new Map<EvalCategory, PairwiseCaseResult[]>();
  for (const r of results) {
    const list = grouped.get(r.category) ?? [];
    list.push(r);
    grouped.set(r.category, list);
  }

  const byCategory: Partial<Record<EvalCategory, PairwiseCategorySummary>> = {};
  for (const [category, group] of grouped.entries()) {
    byCategory[category] = summarizePairwiseGroup(group);
  }

  const comparisonId =
    options.comparisonId ??
    `${new Date().toISOString().replace(/[:.]/g, "-").replace("T", "_").replace("Z", "")}_pairwise`;

  return PairwiseScorecardSchema.parse({
    comparisonId,
    createdAt: new Date().toISOString(),
    candidateRunId: options.candidate.runId,
    referenceRunId: options.reference.runId,
    candidateArm: options.candidate.arm,
    referenceArm: options.reference.arm,
    candidateModelId: options.candidate.modelId,
    referenceModelId: options.reference.modelId,
    judgeModelId: options.judge.modelId,
    summary: summarizePairwiseGroup(results),
    byCategory,
    results,
  });
}

function pct(value: number): string {
  return `${(value * 100).toFixed(1)}%`;
}

export function renderPairwiseMarkdown(report: PairwiseScorecard): string {
  const lines: string[] = [
    `# Anvil Blind Pairwise Comparison — ${report.comparisonId}`,
    "",
    "| Field | Value |",
    "| --- | --- |",
    `| Candidate | \`${report.candidateArm}\` / \`${report.candidateModelId}\` (\`${report.candidateRunId}\`) |`,
    `| Reference | \`${report.referenceArm}\` / \`${report.referenceModelId}\` (\`${report.referenceRunId}\`) |`,
    `| Blind Judge | \`${report.judgeModelId}\` |`,
    `| Created | ${report.createdAt} |`,
    "",
    "## Overall Win-Rate",
    "",
    "| Metric | Value |",
    "| --- | --- |",
    `| Candidate Wins | ${report.summary.candidateWins} / ${report.summary.totalCases} (${pct(report.summary.candidateWinRate)}) |`,
    `| Reference Wins | ${report.summary.referenceWins} / ${report.summary.totalCases} |`,
    `| Ties | ${report.summary.ties} / ${report.summary.totalCases} |`,
    `| Candidate Win-or-Tie Rate | ${pct(report.summary.candidateWinOrTieRate)} |`,
    `| Candidate Accuracy Win Rate | ${report.summary.accuracyWinRate === undefined ? "n/a" : pct(report.summary.accuracyWinRate)} |`,
    `| Candidate Conciseness Win Rate | ${report.summary.concisenessWinRate === undefined ? "n/a" : pct(report.summary.concisenessWinRate)} |`,
    "",
    "## Breakdown by Category",
    "",
    "| Category | Candidate Wins | Reference Wins | Ties | Candidate Win Rate | Accuracy Win Rate | Conciseness Win Rate |",
    "| --- | --- | --- | --- | --- | --- | --- |",
  ];

  for (const [category, stats] of Object.entries(report.byCategory)) {
    if (!stats) continue;
    lines.push(
      `| \`${category}\` | ${stats.candidateWins} | ${stats.referenceWins} | ${stats.ties} | ${pct(stats.candidateWinRate)} | ${stats.accuracyWinRate === undefined ? "n/a" : pct(stats.accuracyWinRate)} | ${stats.concisenessWinRate === undefined ? "n/a" : pct(stats.concisenessWinRate)} |`,
    );
  }

  lines.push("", "## Case-by-Case Verdicts", "");
  for (const item of report.results) {
    lines.push(
      `- \`${item.caseId}\` (\`${item.category}\`): **${item.winner}** [acc=${item.dimensions.accuracy}, struct=${item.dimensions.structure}, concise=${item.dimensions.conciseness}, pers=${item.dimensions.personalization}] — ${item.rationale}`,
    );
  }

  return `${lines.join("\n").trimEnd()}\n`;
}

export async function writePairwiseArtifacts(
  report: PairwiseScorecard,
  outputDir: string,
): Promise<{ jsonPath: string; markdownPath: string }> {
  await mkdir(outputDir, { recursive: true });
  const jsonPath = join(outputDir, `${report.comparisonId}.json`);
  const markdownPath = join(outputDir, `${report.comparisonId}.md`);
  await Promise.all([
    Bun.write(jsonPath, `${JSON.stringify(report, null, 2)}\n`),
    Bun.write(markdownPath, renderPairwiseMarkdown(report)),
  ]);
  return { jsonPath, markdownPath };
}
