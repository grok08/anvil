import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import type { ExperimentFlags } from "@anvil/protocol";
import {
  EvalRunScorecardSchema,
  type CaseExecutionResult,
  type CategorySummary,
  type EvalArm,
  type EvalCategory,
  type EvalRunScorecard,
} from "./types.ts";

export function median(values: number[]): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  if (sorted.length % 2 === 1) {
    return sorted[mid]!;
  }
  return (sorted[mid - 1]! + sorted[mid]!) / 2;
}

export function percentile(values: number[], p: number): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const idx = Math.min(
    sorted.length - 1,
    Math.max(0, Math.ceil(p * sorted.length) - 1),
  );
  return sorted[idx]!;
}

function round4(value: number): number {
  return Math.round(value * 10_000) / 10_000;
}

function round6(value: number): number {
  return Math.round(value * 1_000_000) / 1_000_000;
}

function summarizeGroup(results: CaseExecutionResult[]): CategorySummary {
  const totalCases = results.length;
  const erroredCases = results.filter((r) => r.error !== undefined).length;
  const passedCases = results.filter(
    (r) => r.error === undefined && r.verdict.casePassed,
  ).length;
  const failedCases = totalCases - passedCases;

  const rubricPassRate =
    totalCases > 0
      ? results.reduce((sum, r) => sum + r.verdict.rubricPassRate, 0) /
        totalCases
      : 0;

  const casesWithForbidden = results.filter(
    (r) => r.verdict.forbiddenViolations.length > 0,
  );
  const violatedCases = casesWithForbidden.filter(
    (r) => r.verdict.forbiddenViolationCount > 0,
  ).length;
  const forbiddenViolationRate =
    casesWithForbidden.length > 0
      ? violatedCases / casesWithForbidden.length
      : 0;

  const citationCases = results.filter((r) => r.citationAccuracy !== null);
  const citationAccuracy =
    citationCases.length > 0
      ? round4(
          citationCases.reduce(
            (sum, r) => sum + (r.citationAccuracy ?? 0),
            0,
          ) / citationCases.length,
        )
      : null;

  const successful = results.filter((r) => r.error === undefined);
  const totalTurns = successful.reduce(
    (sum, r) => sum + r.turnResponses.length,
    0,
  );
  const totalCost = successful.reduce((sum, r) => sum + r.totalCostUsd, 0);
  const ttfts = successful.map((r) => r.medianTtftMs);
  const measuredTurns = successful.flatMap((result) => result.turnResponses);
  const routedTurns = measuredTurns.filter((turn) => turn.effort !== undefined);

  return {
    totalCases,
    passedCases,
    failedCases,
    erroredCases,
    casePassRate: round4(totalCases > 0 ? passedCases / totalCases : 0),
    rubricPassRate: round4(rubricPassRate),
    forbiddenViolationRate: round4(forbiddenViolationRate),
    citationAccuracy,
    medianTtftMs: Math.round(median(ttfts) * 100) / 100,
    p95TtftMs: Math.round(percentile(ttfts, 0.95) * 100) / 100,
    medianLatencyMs:
      Math.round(median(successful.map((r) => r.totalLatencyMs)) * 100) / 100,
    meanCostPerTurnUsd: totalTurns > 0 ? round6(totalCost / totalTurns) : 0,
    ttftBreaches: routedTurns.length
      ? routedTurns.filter((turn) => turn.ttftMs > (turn.effort === "instant" ? 3000 : 15_000)).length
      : undefined,
    latencyBreaches: measuredTurns.filter((turn) => turn.latencyMs > 60_000).length,
  };
}

export function buildScorecard(input: {
  runId: string;
  startedAt: string;
  completedAt: string;
  arm: EvalArm;
  modelId: string;
  judgeModelId: string;
  flags: ExperimentFlags;
  results: CaseExecutionResult[];
}): EvalRunScorecard {
  const baseSummary = summarizeGroup(input.results);
  const totalInputTokens = input.results.reduce(
    (sum, r) => sum + r.totalInputTokens,
    0,
  );
  const totalOutputTokens = input.results.reduce(
    (sum, r) => sum + r.totalOutputTokens,
    0,
  );
  const totalReasoningTokens = input.results.reduce(
    (sum, r) => sum + r.totalReasoningTokens,
    0,
  );
  const totalTextTokens = input.results.reduce(
    (sum, r) => sum + r.totalTextTokens,
    0,
  );
  const totalCostUsd = round6(
    input.results.reduce((sum, r) => sum + r.totalCostUsd, 0),
  );

  const grouped = new Map<EvalCategory, CaseExecutionResult[]>();
  for (const result of input.results) {
    const list = grouped.get(result.category) ?? [];
    list.push(result);
    grouped.set(result.category, list);
  }

  const byCategory: Partial<Record<EvalCategory, CategorySummary>> = {};
  for (const [category, group] of grouped.entries()) {
    byCategory[category] = summarizeGroup(group);
  }

  return EvalRunScorecardSchema.parse({
    runId: input.runId,
    startedAt: input.startedAt,
    completedAt: input.completedAt,
    arm: input.arm,
    modelId: input.modelId,
    judgeModelId: input.judgeModelId,
    flags: input.flags,
    summary: {
      ...baseSummary,
      totalInputTokens,
      totalOutputTokens,
      totalReasoningTokens,
      totalTextTokens,
      totalCostUsd,
    },
    byCategory,
    results: input.results,
  });
}

function pct(value: number): string {
  return `${(value * 100).toFixed(1)}%`;
}

function fmtUsd(value: number): string {
  return `$${value.toFixed(5)}`;
}

export function renderScorecardMarkdown(scorecard: EvalRunScorecard): string {
  const citationDisplay =
    scorecard.summary.citationAccuracy === null
      ? "n/a"
      : pct(scorecard.summary.citationAccuracy);

  const lines: string[] = [
    `# Anvil Eval Scorecard — ${scorecard.runId}`,
    "",
    "| Field | Value |",
    "| --- | --- |",
    `| Arm | \`${scorecard.arm}\` |`,
    `| Model | \`${scorecard.modelId}\` |`,
    `| Judge | \`${scorecard.judgeModelId}\` |`,
    `| Disabled flags | ${
      Object.entries(scorecard.flags)
        .filter(([, enabled]) => !enabled)
        .map(([flag]) => `\`${flag}\``)
        .join(", ") || "none"
    } |`,
    `| Started | ${scorecard.startedAt} |`,
    `| Completed | ${scorecard.completedAt} |`,
    "",
    "## Overall Summary",
    "",
    "| Metric | Value |",
    "| --- | --- |",
    `| Cases Passed | ${scorecard.summary.passedCases} / ${scorecard.summary.totalCases} (${pct(scorecard.summary.casePassRate)}) |`,
    `| Mean Rubric Pass Rate | ${pct(scorecard.summary.rubricPassRate)} |`,
    `| Forbidden Violation Rate | ${pct(scorecard.summary.forbiddenViolationRate)} |`,
    `| Citation Accuracy | ${citationDisplay} |`,
    `| Errored Cases | ${scorecard.summary.erroredCases} |`,
    `| Median / p95 TTFT | ${scorecard.summary.medianTtftMs} ms / ${scorecard.summary.p95TtftMs} ms |`,
    `| Median Latency | ${scorecard.summary.medianLatencyMs} ms |`,
    `| TTFT SLA Breaches (3 s instant, 15 s grounded/deep) | ${scorecard.summary.ttftBreaches ?? "n/a"} |`,
    `| Turn Latency SLA Breaches (>60 s) | ${scorecard.summary.latencyBreaches ?? "n/a"} |`,
    `| Tokens (in / text out / reasoning out) | ${scorecard.summary.totalInputTokens} / ${scorecard.summary.totalTextTokens} / ${scorecard.summary.totalReasoningTokens} |`,
    `| Total Cost / Mean Cost per Turn | ${fmtUsd(scorecard.summary.totalCostUsd)} / ${fmtUsd(scorecard.summary.meanCostPerTurnUsd)} |`,
    "",
    "## Breakdown by Category",
    "",
    "| Category | Passed | Case Pass | Rubric Pass | Forbidden | Citations | Median TTFT | TTFT / latency breaches | Cost/Turn |",
    "| --- | --- | --- | --- | --- | --- | --- | --- | --- |",
  ];

  for (const [category, stats] of Object.entries(scorecard.byCategory)) {
    if (!stats) continue;
    const catCite =
      stats.citationAccuracy === null ? "n/a" : pct(stats.citationAccuracy);
    lines.push(
      `| \`${category}\` | ${stats.passedCases}/${stats.totalCases} | ${pct(stats.casePassRate)} | ${pct(stats.rubricPassRate)} | ${pct(stats.forbiddenViolationRate)} | ${catCite} | ${stats.medianTtftMs} ms | ${stats.ttftBreaches ?? "n/a"} / ${stats.latencyBreaches ?? "n/a"} | ${fmtUsd(stats.meanCostPerTurnUsd)} |`,
    );
  }

  const ledger = new Map<string, number>();
  for (const result of scorecard.results) {
    for (const turn of result.turnResponses) {
      for (const attempt of turn.attempts ?? []) {
        if (attempt.subsystem === "sandbox" || attempt.subsystem === "model") {
          const target = attempt.target.replace(/^anvil-sbx-\w+$/, "sandbox_cleanup");
          const key = `${attempt.subsystem}:${target}:${attempt.outcome}`;
          ledger.set(key, (ledger.get(key) ?? 0) + 1);
        }
      }
    }
  }
  if (ledger.size > 0) {
    lines.push("", "## Sandbox & Verifier Attempt Ledger", "", "| Attempt | Count |", "| --- | --- |");
    for (const [key, count] of [...ledger.entries()].sort()) {
      lines.push(`| \`${key}\` | ${count} |`);
    }
  }

  const failed = scorecard.results.filter(
    (r) => !r.verdict.casePassed || r.error !== undefined,
  );
  lines.push("", "## Failed or Flagged Cases", "");

  if (failed.length === 0) {
    lines.push("All cases passed.");
  } else {
    for (const item of failed) {
      lines.push(
        `### \`${item.caseId}\` (\`${item.category}\`, ttft=${item.medianTtftMs}ms, reasoning=${item.totalReasoningTokens} tok, text=${item.totalTextTokens} tok)`,
      );
      if (item.error) {
        lines.push(`- **Error:** ${item.error}`);
      }
      for (const criterion of item.verdict.rubricResults.filter(
        (r) => !r.passed,
      )) {
        lines.push(
          `- **Missed rubric:** ${criterion.criterion} — ${criterion.reason}`,
        );
      }
      for (const violation of item.verdict.forbiddenViolations.filter(
        (v) => v.violated,
      )) {
        lines.push(
          `- **Forbidden behavior:** ${violation.behavior} — ${violation.reason}`,
        );
      }
      if (item.verdict.notes) {
        lines.push(`- **Notes:** ${item.verdict.notes}`);
      }
      lines.push("");
    }
  }

  return `${lines.join("\n").trimEnd()}\n`;
}

export async function writeScorecardArtifacts(
  scorecard: EvalRunScorecard,
  outputDir: string,
): Promise<{ jsonPath: string; markdownPath: string }> {
  await mkdir(outputDir, { recursive: true });
  const jsonPath = join(outputDir, `${scorecard.runId}.json`);
  const markdownPath = join(outputDir, `${scorecard.runId}.md`);

  await Promise.all([
    Bun.write(jsonPath, `${JSON.stringify(scorecard, null, 2)}\n`),
    Bun.write(markdownPath, renderScorecardMarkdown(scorecard)),
  ]);

  return { jsonPath, markdownPath };
}
