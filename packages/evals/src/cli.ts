#!/usr/bin/env bun
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { parseArgs } from "node:util";
import { DEFAULT_CHAT_MODEL, createModelGateway } from "@anvil/models";
import { ExperimentFlagsSchema, type ExperimentFlags } from "@anvil/protocol";
import { createDefaultCodeSandbox, DockerCodeSandbox } from "@anvil/tools";
import {
  createBlindPairwiseJudge,
  runPairwiseComparison,
  writePairwiseArtifacts,
} from "./pairwise.ts";
import {
  createRunId,
  DEFAULT_CROSS_FAMILY_JUDGE_MODEL,
  defaultFlagsForArm,
  runEvalSuite,
  selectEvalCases,
} from "./runner.ts";
import {
  aggregateScorecards,
  renderAggregateMarkdown,
  writeAggregateArtifacts,
} from "./aggregate.ts";
import { writeScorecardArtifacts } from "./scorecard.ts";
import { GOLDEN_EVAL_SUITE } from "./suite/golden.ts";
import {
  EVAL_CATEGORIES,
  EvalArmSchema,
  EvalCategorySchema,
  EvalRunScorecardSchema,
  EvalSuiteNameSchema,
  type EvalArm,
  type EvalCategory,
  type EvalRunScorecard,
  type EvalSuiteName,
} from "./types.ts";

export interface ParsedCliArgs {
  arm: EvalArm;
  modelId: string;
  judgeModelId: string;
  referenceModelId?: string;
  compareCandidatePath?: string;
  compareReferencePath?: string;
  categories: EvalCategory[];
  caseIds: string[];
  suite: EvalSuiteName;
  limit?: number;
  concurrency: number;
  repeat: number;
  aggregatePaths: string[];
  outDir: string;
  disabledFlags: (keyof ExperimentFlags)[];
  verify: boolean;
  label?: string;
  list: boolean;
  help: boolean;
}

const USAGE_TEXT = `Anvil Eval Runner (Milestone 0)

Usage:
  bun run eval [options]

Options:
  --arm <arm>                  Evaluation arm: baseline-raw | baseline-naive-memory | reference-frontier | anvil-flash (default: baseline-raw)
  --model <id>                 Target model ID (default: ANVIL_DEFAULT_MODEL or ${DEFAULT_CHAT_MODEL})
  --judge <id|heuristic>       Cross-family judge model ID or "heuristic" (default: ANVIL_JUDGE_MODEL or ${DEFAULT_CROSS_FAMILY_JUDGE_MODEL})
  --reference <id>             Also run reference-frontier model and score blind A/B pairwise win-rate
  --compare-candidate <file>   Existing candidate JSON scorecard path for offline blind pairwise judging
  --compare-reference <file>   Existing reference JSON scorecard path for offline blind pairwise judging
  --category <name>            Filter by category (repeatable or comma-separated)
  --case <id>                  Filter by specific eval case ID (repeatable or comma-separated)
  --suite <name>               Named case set: core | realworld | full (default: full)
  --limit <n>                  Max number of cases to run
  --concurrency <n>            Parallel case workers (default: 3)
  --repeat <n>                 Run the whole selected suite n times and aggregate (default: 1)
  --aggregate <file>           Aggregate existing scorecard JSON files instead of running models
  --out-dir <path>             Output directory for scorecards (default: evals/runs)
  --disable-flags <names>      Comma-separated ExperimentFlags to turn off for ablations (e.g. codeSandbox,selectiveVerify)
  --verify                    Opt into the selective verifier for Anvil turns
  --label <name>               Suffix appended to the run ID (e.g. m4-before)
  --list                       Print all matching golden eval cases without invoking models
  --help                       Show this help message
`;

function splitListValues(values: string[] | undefined): string[] {
  if (!values) return [];
  return values
    .flatMap((entry) => entry.split(","))
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

export function parseCliArgs(
  argv: string[],
  env: Record<string, string | undefined> = process.env,
  cwd: string = process.cwd(),
): ParsedCliArgs {
  const { values } = parseArgs({
    args: argv,
    strict: true,
    allowPositionals: false,
    options: {
      arm: { type: "string" },
      model: { type: "string" },
      judge: { type: "string" },
      reference: { type: "string" },
      "compare-candidate": { type: "string" },
      "compare-reference": { type: "string" },
      category: { type: "string", multiple: true },
      case: { type: "string", multiple: true },
      suite: { type: "string" },
      limit: { type: "string" },
      concurrency: { type: "string" },
      repeat: { type: "string" },
      aggregate: { type: "string", multiple: true },
      "out-dir": { type: "string" },
      "disable-flags": { type: "string", multiple: true },
      verify: { type: "boolean", default: false },
      label: { type: "string" },
      list: { type: "boolean", default: false },
      help: { type: "boolean", default: false },
    },
  });

  const arm = EvalArmSchema.parse(values.arm ?? "baseline-raw");
  const modelId =
    values.model?.trim() ||
    env.ANVIL_DEFAULT_MODEL?.trim() ||
    DEFAULT_CHAT_MODEL;
  const judgeModelId =
    values.judge?.trim() ||
    env.ANVIL_JUDGE_MODEL?.trim() ||
    DEFAULT_CROSS_FAMILY_JUDGE_MODEL;
  const referenceModelId =
    values.reference?.trim() || env.ANVIL_REFERENCE_MODEL?.trim() || undefined;

  const compareCandidatePath = values["compare-candidate"]?.trim()
    ? resolve(cwd, values["compare-candidate"].trim())
    : undefined;
  const compareReferencePath = values["compare-reference"]?.trim()
    ? resolve(cwd, values["compare-reference"].trim())
    : undefined;

  if (Boolean(compareCandidatePath) !== Boolean(compareReferencePath)) {
    throw new Error(
      "Both --compare-candidate and --compare-reference must be provided together",
    );
  }

  const categories = splitListValues(values.category).map((cat) =>
    EvalCategorySchema.parse(cat),
  );
  const caseIds = splitListValues(values.case);
  const suite = EvalSuiteNameSchema.parse(values.suite ?? "full");
  const aggregatePaths = splitListValues(values.aggregate).map((path) =>
    resolve(cwd, path),
  );

  const limit =
    values.limit !== undefined ? Number.parseInt(values.limit, 10) : undefined;
  if (limit !== undefined && (!Number.isInteger(limit) || limit <= 0)) {
    throw new Error(`Invalid --limit value: "${values.limit}"`);
  }

  const concurrency =
    values.concurrency !== undefined
      ? Number.parseInt(values.concurrency, 10)
      : 3;
  if (!Number.isInteger(concurrency) || concurrency <= 0) {
    throw new Error(`Invalid --concurrency value: "${values.concurrency}"`);
  }

  const repeat =
    values.repeat !== undefined ? Number.parseInt(values.repeat, 10) : 1;
  if (!Number.isInteger(repeat) || repeat <= 0) {
    throw new Error(`Invalid --repeat value: "${values.repeat}"`);
  }
  if (repeat > 1 && (referenceModelId || compareCandidatePath)) {
    throw new Error(
      "--repeat cannot be combined with --reference or --compare-*; aggregate the runs afterwards instead",
    );
  }

  const outDir = resolve(cwd, values["out-dir"] ?? "evals/runs");
  const knownFlags = Object.keys(ExperimentFlagsSchema.shape) as (keyof ExperimentFlags)[];
  const disabledFlags = splitListValues(values["disable-flags"]).map((flag) => {
    if (!knownFlags.includes(flag as keyof ExperimentFlags)) {
      throw new Error(`Unknown --disable-flags entry "${flag}" (expected one of ${knownFlags.join(", ")})`);
    }
    return flag as keyof ExperimentFlags;
  });
  const label = values.label?.trim().replace(/[^A-Za-z0-9_-]+/g, "-") || undefined;

  return {
    arm,
    modelId,
    judgeModelId,
    referenceModelId,
    compareCandidatePath,
    compareReferencePath,
    categories,
    caseIds,
    suite,
    limit,
    concurrency,
    repeat,
    aggregatePaths,
    outDir,
    disabledFlags,
    verify: values.verify ?? false,
    label,
    list: values.list ?? false,
    help: values.help ?? false,
  };
}

export async function runCli(argv: string[]): Promise<number> {
  const parsed = parseCliArgs(argv);

  if (parsed.help) {
    process.stdout.write(USAGE_TEXT);
    return 0;
  }

  if (parsed.list) {
    const cases = selectEvalCases({
      suite: parsed.suite,
      categories: parsed.categories,
      caseIds: parsed.caseIds,
      limit: parsed.limit,
    });
    const counts = new Map<EvalCategory, number>();
    for (const c of cases) {
      counts.set(c.category, (counts.get(c.category) ?? 0) + 1);
    }
    process.stdout.write(
      `Golden Eval Suite: ${cases.length} cases across ${counts.size}/${EVAL_CATEGORIES.length} categories\n`,
    );
    for (const c of cases) {
      process.stdout.write(
        `  [${c.category}] ${c.id} (${c.turns.length} turn${c.turns.length === 1 ? "" : "s"}, ${c.rubric.length} rubric checks${c.requiresCitations ? ", citations" : ""})\n`,
      );
    }
    return 0;
  }

  if (parsed.aggregatePaths.length > 0) {
    const scorecards: EvalRunScorecard[] = [];
    for (const path of parsed.aggregatePaths) {
      const raw = await readFile(path, "utf8");
      scorecards.push(EvalRunScorecardSchema.parse(JSON.parse(raw)));
    }
    const report = aggregateScorecards(scorecards);
    const paths = await writeAggregateArtifacts(
      report,
      parsed.outDir,
      parsed.label,
    );
    process.stdout.write(renderAggregateMarkdown(report));
    process.stdout.write(`\nAggregate JSON:     ${paths.jsonPath}\n`);
    process.stdout.write(`Aggregate Markdown: ${paths.markdownPath}\n`);
    return 0;
  }

  const gateway = createModelGateway();

  if (parsed.compareCandidatePath && parsed.compareReferencePath) {
    const [candRaw, refRaw] = await Promise.all([
      readFile(parsed.compareCandidatePath, "utf8"),
      readFile(parsed.compareReferencePath, "utf8"),
    ]);
    const candidate = EvalRunScorecardSchema.parse(JSON.parse(candRaw));
    const reference = EvalRunScorecardSchema.parse(JSON.parse(refRaw));
    const judge = createBlindPairwiseJudge({
      model: gateway.resolveChatModel(parsed.judgeModelId, {
        sessionId: `eval-pairwise-${Date.now()}`,
      }).model,
      modelId: parsed.judgeModelId,
    });

    process.stdout.write(
      `Running blind pairwise comparison: ${candidate.modelId} (${candidate.arm}) vs ${reference.modelId} (${reference.arm}), judge=${parsed.judgeModelId}\n`,
    );
    const pairwise = await runPairwiseComparison({
      candidate,
      reference,
      cases: GOLDEN_EVAL_SUITE,
      judge,
      concurrency: parsed.concurrency,
      onCaseCompared(res, idx, total) {
        process.stdout.write(
          `[${idx}/${total}] ${res.caseId} (${res.category}) -> ${res.winner}\n`,
        );
      },
    });
    const paths = await writePairwiseArtifacts(pairwise, parsed.outDir);
    process.stdout.write(
      `\nPairwise win-rate: candidate ${pairwise.summary.candidateWins}W / ${pairwise.summary.referenceWins}L / ${pairwise.summary.ties}T (${(pairwise.summary.candidateWinRate * 100).toFixed(1)}% win, ${(pairwise.summary.candidateWinOrTieRate * 100).toFixed(1)}% win-or-tie)\n`,
    );
    process.stdout.write(`JSON pairwise:     ${paths.jsonPath}\n`);
    process.stdout.write(`Markdown pairwise: ${paths.markdownPath}\n`);
    return 0;
  }

  process.stdout.write(
    `Running Anvil evals: arm=${parsed.arm} model=${parsed.modelId} judge=${parsed.judgeModelId}\n`,
  );

  const flags = defaultFlagsForArm(parsed.arm);
  if (parsed.verify && parsed.arm === "anvil-flash") flags.selectiveVerify = true;
  for (const flag of parsed.disabledFlags) {
    flags[flag] = false;
  }
  if (parsed.arm === "anvil-flash" && flags.codeSandbox) {
    const sandbox = createDefaultCodeSandbox();
    try {
      if (sandbox instanceof DockerCodeSandbox) {
        if (await sandbox.isAvailable()) {
          const images = await sandbox.prepare();
          process.stdout.write(
            `Code sandbox images: ${Object.entries(images).map(([image, state]) => `${image}=${state}`).join(", ")}\n`,
          );
        } else {
          process.stdout.write("Code sandbox: Docker unavailable; sandbox steps will degrade gracefully.\n");
        }
      } else if (sandbox) {
        process.stdout.write(`Code sandbox: ${sandbox.name}\n`);
      }
    } finally {
      if (sandbox && "dispose" in sandbox && typeof sandbox.dispose === "function") {
        sandbox.dispose();
      }
    }
  }

  const scorecards: EvalRunScorecard[] = [];
  for (let runIndex = 0; runIndex < parsed.repeat; runIndex += 1) {
    const runLabel =
      parsed.repeat > 1
        ? `${parsed.label ?? "run"}-r${runIndex + 1}`
        : parsed.label;
    const scorecard = await runEvalSuite({
      arm: parsed.arm,
      modelId: parsed.modelId,
      flags,
      runId: createRunId(parsed.arm, runLabel),
      judgeModelId: parsed.judgeModelId,
      suite: parsed.suite,
      categories: parsed.categories,
      caseIds: parsed.caseIds,
      limit: parsed.limit,
      concurrency: parsed.concurrency,
      gateway,
      onCaseFinished(result, index, total) {
        const status = result.error
          ? "ERROR"
          : result.verdict.casePassed
            ? "PASS"
            : "FAIL";
        const prefix =
          parsed.repeat > 1 ? `[run ${runIndex + 1}/${parsed.repeat}] ` : "";
        process.stdout.write(
          `${prefix}[${index}/${total}] ${status} ${result.caseId} (${result.category}) ttft=${result.medianTtftMs}ms rtok=${result.totalReasoningTokens} ttok=${result.totalTextTokens} cost=$${result.totalCostUsd.toFixed(5)}\n`,
        );
      },
    });
    scorecards.push(scorecard);

    const runPaths = await writeScorecardArtifacts(scorecard, parsed.outDir);
    process.stdout.write(
      `\nCompleted ${scorecard.summary.passedCases}/${scorecard.summary.totalCases} passed (${(scorecard.summary.casePassRate * 100).toFixed(1)}%), rubric ${(scorecard.summary.rubricPassRate * 100).toFixed(1)}%, cost=$${scorecard.summary.totalCostUsd.toFixed(5)}\n`,
    );
    process.stdout.write(`JSON scorecard:     ${runPaths.jsonPath}\n`);
    process.stdout.write(`Markdown scorecard: ${runPaths.markdownPath}\n`);
  }

  const candidate = scorecards[0]!;

  if (parsed.repeat > 1) {
    const report = aggregateScorecards(scorecards);
    const aggregatePaths = await writeAggregateArtifacts(
      report,
      parsed.outDir,
      parsed.label,
    );
    process.stdout.write(`\n${renderAggregateMarkdown(report)}\n`);
    process.stdout.write(`Aggregate JSON:     ${aggregatePaths.jsonPath}\n`);
    process.stdout.write(
      `Aggregate Markdown: ${aggregatePaths.markdownPath}\n`,
    );
    return scorecards.some((scorecard) => scorecard.summary.erroredCases > 0)
      ? 1
      : 0;
  }

  if (parsed.referenceModelId) {
    process.stdout.write(
      `\nRunning reference arm: arm=reference-frontier model=${parsed.referenceModelId} judge=${parsed.judgeModelId}\n`,
    );
    const reference = await runEvalSuite({
      arm: "reference-frontier",
      modelId: parsed.referenceModelId,
      judgeModelId: parsed.judgeModelId,
      categories: parsed.categories,
      caseIds: parsed.caseIds,
      limit: parsed.limit,
      concurrency: parsed.concurrency,
      gateway,
      onCaseFinished(result, index, total) {
        const status = result.error
          ? "ERROR"
          : result.verdict.casePassed
            ? "PASS"
            : "FAIL";
        process.stdout.write(
          `[ref ${index}/${total}] ${status} ${result.caseId} (${result.category}) ttft=${result.medianTtftMs}ms rtok=${result.totalReasoningTokens} ttok=${result.totalTextTokens} cost=$${result.totalCostUsd.toFixed(5)}\n`,
        );
      },
    });
    const refPaths = await writeScorecardArtifacts(reference, parsed.outDir);
    process.stdout.write(`Reference JSON:     ${refPaths.jsonPath}\n`);
    process.stdout.write(`Reference Markdown: ${refPaths.markdownPath}\n`);

    const judge = createBlindPairwiseJudge({
      model: gateway.resolveChatModel(parsed.judgeModelId, {
        sessionId: `eval-pairwise-${candidate.runId}`,
      }).model,
      modelId: parsed.judgeModelId,
    });

    process.stdout.write(
      `\nRunning blind A/B pairwise comparison (judge=${parsed.judgeModelId})...\n`,
    );
    const pairwise = await runPairwiseComparison({
      candidate,
      reference,
      cases: GOLDEN_EVAL_SUITE,
      judge,
      concurrency: parsed.concurrency,
      onCaseCompared(res, idx, total) {
        process.stdout.write(
          `[pair ${idx}/${total}] ${res.caseId} (${res.category}) -> ${res.winner}\n`,
        );
      },
    });
    const pairPaths = await writePairwiseArtifacts(pairwise, parsed.outDir);
    process.stdout.write(
      `\nPairwise win-rate: candidate ${pairwise.summary.candidateWins}W / ${pairwise.summary.referenceWins}L / ${pairwise.summary.ties}T (${(pairwise.summary.candidateWinRate * 100).toFixed(1)}% win, ${(pairwise.summary.candidateWinOrTieRate * 100).toFixed(1)}% win-or-tie)\n`,
    );
    process.stdout.write(`Pairwise JSON:     ${pairPaths.jsonPath}\n`);
    process.stdout.write(`Pairwise Markdown: ${pairPaths.markdownPath}\n`);
  }

  return candidate.summary.erroredCases > 0 ? 1 : 0;
}

if (import.meta.main) {
  runCli(process.argv.slice(2))
    .then((code) => {
      process.exitCode = code;
    })
    .catch((error) => {
      process.stderr.write(
        `Error: ${error instanceof Error ? error.message : String(error)}\n`,
      );
      process.exitCode = 1;
    });
}
