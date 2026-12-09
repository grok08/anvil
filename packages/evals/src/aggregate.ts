import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import type {
  EvalArm,
  EvalCategory,
  EvalRunScorecard,
  PairwiseScorecard,
} from "./types.ts";

/**
 * Multi-run aggregation. A single eval run is noisy (see ENGINEERING_LESSONS),
 * so milestone decisions must be made on means and ranges across repeats.
 */
export interface MetricRange {
  mean: number;
  min: number;
  max: number;
}

export interface AggregateStats {
  runs: number;
  totalCases: number;
  passedCases: number;
  casePassRate: MetricRange;
  rubricPassRate: MetricRange;
  forbiddenViolationRate: MetricRange;
  citationAccuracy: MetricRange | null;
  medianTtftMs: MetricRange;
  p95TtftMs: MetricRange;
  medianLatencyMs: MetricRange;
  meanCostPerTurnUsd: MetricRange;
  ttftBreaches: number | null;
  latencyBreaches: number;
  totalCostUsd: number;
}

export interface AggregateCaseStats {
  caseId: string;
  category: EvalCategory;
  runs: number;
  passedRuns: number;
  casePassRate: number;
  rubricPassRate: MetricRange;
}

export interface AggregateGroup {
  /** Stable grouping key: arm + model + disabled flags. */
  key: string;
  arm: EvalArm;
  modelId: string;
  judgeModelId: string;
  disabledFlags: string[];
  runIds: string[];
  /** True when grouped runs cover different case sets; compare per-case rows. */
  mixedCaseSets: boolean;
  stats: AggregateStats;
  byCategory: Partial<Record<EvalCategory, AggregateStats>>;
  cases: AggregateCaseStats[];
}

export interface AggregateReport {
  createdAt: string;
  groups: AggregateGroup[];
}

function round(value: number, digits: number): number {
  const factor = 10 ** digits;
  return Math.round(value * factor) / factor;
}

function range(values: readonly number[], digits = 4): MetricRange {
  if (values.length === 0) {
    return { mean: 0, min: 0, max: 0 };
  }
  const sum = values.reduce((total, value) => total + value, 0);
  return {
    mean: round(sum / values.length, digits),
    min: round(Math.min(...values), digits),
    max: round(Math.max(...values), digits),
  };
}

interface SummaryLike {
  totalCases: number;
  passedCases: number;
  casePassRate: number;
  rubricPassRate: number;
  forbiddenViolationRate: number;
  citationAccuracy: number | null;
  medianTtftMs: number;
  p95TtftMs: number;
  medianLatencyMs: number;
  meanCostPerTurnUsd: number;
  ttftBreaches?: number;
  latencyBreaches?: number;
}

function statsFromSummaries(
  summaries: readonly SummaryLike[],
  totalCostUsd: number,
): AggregateStats {
  const citationValues = summaries
    .map((summary) => summary.citationAccuracy)
    .filter((value): value is number => value !== null);
  const ttftBreachValues = summaries
    .map((summary) => summary.ttftBreaches)
    .filter((value): value is number => value !== undefined);

  return {
    runs: summaries.length,
    totalCases: summaries.reduce((sum, summary) => sum + summary.totalCases, 0),
    passedCases: summaries.reduce((sum, summary) => sum + summary.passedCases, 0),
    casePassRate: range(summaries.map((summary) => summary.casePassRate)),
    rubricPassRate: range(summaries.map((summary) => summary.rubricPassRate)),
    forbiddenViolationRate: range(
      summaries.map((summary) => summary.forbiddenViolationRate),
    ),
    citationAccuracy:
      citationValues.length > 0 ? range(citationValues) : null,
    medianTtftMs: range(
      summaries.map((summary) => summary.medianTtftMs),
      2,
    ),
    p95TtftMs: range(
      summaries.map((summary) => summary.p95TtftMs),
      2,
    ),
    medianLatencyMs: range(
      summaries.map((summary) => summary.medianLatencyMs),
      2,
    ),
    meanCostPerTurnUsd: range(
      summaries.map((summary) => summary.meanCostPerTurnUsd),
      6,
    ),
    ttftBreaches:
      ttftBreachValues.length > 0
        ? ttftBreachValues.reduce((sum, value) => sum + value, 0)
        : null,
    latencyBreaches: summaries.reduce(
      (sum, summary) => sum + (summary.latencyBreaches ?? 0),
      0,
    ),
    totalCostUsd: round(totalCostUsd, 6),
  };
}

function disabledFlagsOf(scorecard: EvalRunScorecard): string[] {
  return Object.entries(scorecard.flags)
    .filter(([, enabled]) => !enabled)
    .map(([flag]) => flag)
    .sort();
}

function groupKeyOf(scorecard: EvalRunScorecard): string {
  return [
    scorecard.arm,
    scorecard.modelId,
    scorecard.judgeModelId,
    disabledFlagsOf(scorecard).join(","),
  ].join("|");
}

export function buildAggregateGroup(
  scorecards: readonly EvalRunScorecard[],
): AggregateGroup {
  const first = scorecards[0];
  if (!first) {
    throw new Error("Cannot aggregate an empty scorecard group");
  }
  const disabledFlags = disabledFlagsOf(first);

  const byCategoryValues = new Map<EvalCategory, SummaryLike[]>();
  const caseMap = new Map<
    string,
    {
      caseId: string;
      category: EvalCategory;
      runs: number;
      passedRuns: number;
      rubricRates: number[];
    }
  >();

  for (const scorecard of scorecards) {
    for (const [category, summary] of Object.entries(scorecard.byCategory)) {
      if (!summary) continue;
      const list = byCategoryValues.get(category as EvalCategory) ?? [];
      list.push(summary);
      byCategoryValues.set(category as EvalCategory, list);
    }

    for (const result of scorecard.results) {
      const entry = caseMap.get(result.caseId) ?? {
        caseId: result.caseId,
        category: result.category,
        runs: 0,
        passedRuns: 0,
        rubricRates: [],
      };
      entry.runs += 1;
      if (!result.error && result.verdict.casePassed) {
        entry.passedRuns += 1;
      }
      entry.rubricRates.push(result.verdict.rubricPassRate);
      caseMap.set(result.caseId, entry);
    }
  }

  const byCategory: Partial<Record<EvalCategory, AggregateStats>> = {};
  for (const [category, summaries] of byCategoryValues.entries()) {
    byCategory[category] = statsFromSummaries(
      summaries,
      scorecards.reduce(
        (sum, scorecard) =>
          sum +
          scorecard.results
            .filter((result) => result.category === category)
            .reduce((cost, result) => cost + result.totalCostUsd, 0),
        0,
      ),
    );
  }

  const cases: AggregateCaseStats[] = [...caseMap.values()]
    .map((entry) => ({
      caseId: entry.caseId,
      category: entry.category,
      runs: entry.runs,
      passedRuns: entry.passedRuns,
      casePassRate:
        entry.runs > 0 ? round(entry.passedRuns / entry.runs, 4) : 0,
      rubricPassRate: range(entry.rubricRates),
    }))
    .sort((a, b) =>
      a.category === b.category
        ? a.caseId.localeCompare(b.caseId)
        : a.category.localeCompare(b.category),
    );

  return {
    key: groupKeyOf(first),
    arm: first.arm,
    modelId: first.modelId,
    judgeModelId: first.judgeModelId,
    disabledFlags,
    runIds: scorecards.map((scorecard) => scorecard.runId),
    mixedCaseSets:
      new Set(
        scorecards.map((scorecard) =>
          scorecard.results
            .map((result) => result.caseId)
            .sort()
            .join("|"),
        ),
      ).size > 1,
    stats: statsFromSummaries(
      scorecards.map((scorecard) => scorecard.summary),
      scorecards.reduce(
        (sum, scorecard) => sum + scorecard.summary.totalCostUsd,
        0,
      ),
    ),
    byCategory,
    cases,
  };
}

export function aggregateScorecards(
  scorecards: readonly EvalRunScorecard[],
): AggregateReport {
  if (scorecards.length === 0) {
    throw new Error("No scorecards to aggregate");
  }
  const groups = new Map<string, EvalRunScorecard[]>();
  for (const scorecard of scorecards) {
    const key = groupKeyOf(scorecard);
    const list = groups.get(key) ?? [];
    list.push(scorecard);
    groups.set(key, list);
  }

  return {
    createdAt: new Date().toISOString(),
    groups: [...groups.values()]
      .sort((a, b) => groupKeyOf(a[0]!).localeCompare(groupKeyOf(b[0]!)))
      .map((group) => buildAggregateGroup(group)),
  };
}

function pct(value: number): string {
  return `${(value * 100).toFixed(1)}%`;
}

function fmtUsd(value: number): string {
  return `$${value.toFixed(6)}`;
}

function groupTitle(group: AggregateGroup): string {
  const flags =
    group.disabledFlags.length > 0
      ? ` — flags off: ${group.disabledFlags.join(", ")}`
      : "";
  return `${group.arm} · ${group.modelId}${flags}`;
}

export function renderAggregateMarkdown(report: AggregateReport): string {
  const lines: string[] = [
    "# Anvil Eval Aggregate",
    "",
    `Generated: ${report.createdAt}`,
    "",
    "Means, minima, and maxima are per-run rates across the grouped scorecards.",
    "A single-run difference inside the min–max range is noise, not lift.",
    "",
  ];

  for (const group of report.groups) {
    lines.push(
      `## ${groupTitle(group)}`,
      "",
      `Runs: ${group.stats.runs} (${group.runIds.join(", ")})`,
      `Judge: \`${group.judgeModelId}\``,
      group.mixedCaseSets
        ? "**Warning:** grouped runs cover different case sets; read the per-case stability table rather than the headline rate."
        : "",
      "",
      "| Metric | Mean | Min | Max |",
      "| --- | --- | --- | --- |",
      `| Case pass | ${pct(group.stats.casePassRate.mean)} | ${pct(group.stats.casePassRate.min)} | ${pct(group.stats.casePassRate.max)} |`,
      `| Rubric pass | ${pct(group.stats.rubricPassRate.mean)} | ${pct(group.stats.rubricPassRate.min)} | ${pct(group.stats.rubricPassRate.max)} |`,
      `| Forbidden violation | ${pct(group.stats.forbiddenViolationRate.mean)} | ${pct(group.stats.forbiddenViolationRate.min)} | ${pct(group.stats.forbiddenViolationRate.max)} |`,
      group.stats.citationAccuracy
        ? `| Citation accuracy | ${pct(group.stats.citationAccuracy.mean)} | ${pct(group.stats.citationAccuracy.min)} | ${pct(group.stats.citationAccuracy.max)} |`
        : "| Citation accuracy | n/a | n/a | n/a |",
      `| Median TTFT (ms) | ${group.stats.medianTtftMs.mean} | ${group.stats.medianTtftMs.min} | ${group.stats.medianTtftMs.max} |`,
      `| p95 TTFT (ms) | ${group.stats.p95TtftMs.mean} | ${group.stats.p95TtftMs.min} | ${group.stats.p95TtftMs.max} |`,
      `| TTFT SLA breaches (3 s instant, 15 s grounded/deep) | ${group.stats.ttftBreaches === null ? "n/a" : group.stats.ttftBreaches} | — | — |`,
      `| Turn latency SLA breaches (>60 s) | ${group.stats.latencyBreaches} | — | — |`,
      `| Cost/turn | ${fmtUsd(group.stats.meanCostPerTurnUsd.mean)} | ${fmtUsd(group.stats.meanCostPerTurnUsd.min)} | ${fmtUsd(group.stats.meanCostPerTurnUsd.max)} |`,
      `| Total cost across runs | ${fmtUsd(group.stats.totalCostUsd)} | — | — |`,
      "",
      "### By category",
      "",
      "| Category | Runs | Passed / Total | Case pass (mean) | Rubric mean (min–max) | Median TTFT mean | TTFT / latency breaches | Cost/turn mean |",
      "| --- | --- | --- | --- | --- | --- | --- | --- |",
    );

    for (const [category, stats] of Object.entries(group.byCategory)) {
      if (!stats) continue;
      lines.push(
        `| \`${category}\` | ${stats.runs} | ${stats.passedCases}/${stats.totalCases} | ${pct(stats.casePassRate.mean)} | ${pct(stats.rubricPassRate.mean)} (${pct(stats.rubricPassRate.min)}–${pct(stats.rubricPassRate.max)}) | ${stats.medianTtftMs.mean} ms | ${stats.ttftBreaches === null ? "n/a" : stats.ttftBreaches} / ${stats.latencyBreaches} | ${fmtUsd(stats.meanCostPerTurnUsd.mean)} |`,
      );
    }

    lines.push(
      "",
      "### Case stability",
      "",
      "| Case | Category | Passed runs | Case pass | Rubric mean (min–max) |",
      "| --- | --- | --- | --- | --- |",
    );
    for (const entry of group.cases) {
      lines.push(
        `| \`${entry.caseId}\` | \`${entry.category}\` | ${entry.passedRuns}/${entry.runs} | ${pct(entry.casePassRate)} | ${pct(entry.rubricPassRate.mean)} (${pct(entry.rubricPassRate.min)}–${pct(entry.rubricPassRate.max)}) |`,
      );
    }
    lines.push("");
  }

  return `${lines.join("\n").trimEnd()}\n`;
}

export async function writeAggregateArtifacts(
  report: AggregateReport,
  outputDir: string,
  label?: string,
): Promise<{ jsonPath: string; markdownPath: string }> {
  await mkdir(outputDir, { recursive: true });
  const stamp = report.createdAt
    .replace(/[:.]/g, "-")
    .replace("T", "_")
    .replace("Z", "");
  const suffix = label ? `_${label}` : "";
  const jsonPath = join(outputDir, `aggregate_${stamp}${suffix}.json`);
  const markdownPath = join(outputDir, `aggregate_${stamp}${suffix}.md`);

  await Promise.all([
    Bun.write(jsonPath, `${JSON.stringify(report, null, 2)}\n`),
    Bun.write(markdownPath, renderAggregateMarkdown(report)),
  ]);

  return { jsonPath, markdownPath };
}

export interface PairwiseAggregateGroup {
  key: string;
  candidateArm: EvalArm;
  referenceArm: EvalArm;
  candidateModelId: string;
  referenceModelId: string;
  judgeModelId: string;
  runs: number;
  comparisonIds: string[];
  candidateWinRate: MetricRange;
  accuracyWinRate: MetricRange;
  concisenessWinRate: MetricRange;
  candidateWinOrTieRate: MetricRange;
}

export interface PairwiseAggregateReport {
  createdAt: string;
  groups: PairwiseAggregateGroup[];
}

export function aggregatePairwiseScorecards(
  scorecards: readonly PairwiseScorecard[],
): PairwiseAggregateReport {
  if (scorecards.length === 0) {
    throw new Error("No pairwise scorecards to aggregate");
  }
  const grouped = new Map<string, PairwiseScorecard[]>();
  for (const sc of scorecards) {
    const key = [
      sc.candidateArm,
      sc.candidateModelId,
      sc.referenceArm,
      sc.referenceModelId,
      sc.judgeModelId,
    ].join("|");
    const list = grouped.get(key) ?? [];
    list.push(sc);
    grouped.set(key, list);
  }

  const groups: PairwiseAggregateGroup[] = [...grouped.entries()]
    .sort(([a], [b]) => a.localeCompare(b))
    .map(([key, items]) => {
      const first = items[0]!;
      const accRates = items.map((item) => {
        if (item.summary.accuracyWinRate !== undefined) {
          return item.summary.accuracyWinRate;
        }
        const total = item.results.length;
        return total > 0
          ? round(
              item.results.filter((r) => r.dimensions.accuracy === "candidate").length / total,
              4,
            )
          : 0;
      });
      const conciseRates = items.map((item) => {
        if (item.summary.concisenessWinRate !== undefined) {
          return item.summary.concisenessWinRate;
        }
        const total = item.results.length;
        return total > 0
          ? round(
              item.results.filter((r) => r.dimensions.conciseness === "candidate").length / total,
              4,
            )
          : 0;
      });
      return {
        key,
        candidateArm: first.candidateArm,
        referenceArm: first.referenceArm,
        candidateModelId: first.candidateModelId,
        referenceModelId: first.referenceModelId,
        judgeModelId: first.judgeModelId,
        runs: items.length,
        comparisonIds: items.map((i) => i.comparisonId),
        candidateWinRate: range(items.map((i) => i.summary.candidateWinRate)),
        accuracyWinRate: range(accRates),
        concisenessWinRate: range(conciseRates),
        candidateWinOrTieRate: range(items.map((i) => i.summary.candidateWinOrTieRate)),
      };
    });

  return {
    createdAt: new Date().toISOString(),
    groups,
  };
}

export function renderPairwiseAggregateMarkdown(
  report: PairwiseAggregateReport,
): string {
  const lines: string[] = [
    "# Anvil Pairwise Aggregate",
    "",
    `Generated: ${report.createdAt}`,
    "",
  ];
  for (const group of report.groups) {
    lines.push(
      `## ${group.candidateArm} (${group.candidateModelId}) vs ${group.referenceArm} (${group.referenceModelId})`,
      "",
      `Runs: ${group.runs} (${group.comparisonIds.join(", ")})`,
      `Judge: \`${group.judgeModelId}\``,
      "",
      "| Metric | Mean | Min | Max |",
      "| --- | --- | --- | --- |",
      `| Overall candidate win rate | ${pct(group.candidateWinRate.mean)} | ${pct(group.candidateWinRate.min)} | ${pct(group.candidateWinRate.max)} |`,
      `| Accuracy win rate | ${pct(group.accuracyWinRate.mean)} | ${pct(group.accuracyWinRate.min)} | ${pct(group.accuracyWinRate.max)} |`,
      `| Conciseness win rate | ${pct(group.concisenessWinRate.mean)} | ${pct(group.concisenessWinRate.min)} | ${pct(group.concisenessWinRate.max)} |`,
      `| Candidate win-or-tie rate | ${pct(group.candidateWinOrTieRate.mean)} | ${pct(group.candidateWinOrTieRate.min)} | ${pct(group.candidateWinOrTieRate.max)} |`,
      "",
    );
  }
  return `${lines.join("\n").trimEnd()}\n`;
}
