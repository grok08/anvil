import { GOLDEN_EVAL_SUITE } from "./suite/golden.ts";
import { REALWORLD_EVAL_CASES } from "./suite/realworld.ts";
import type { EvalCase, EvalSuiteName } from "./types.ts";

/**
 * Deep research + code execution + exact arithmetic: the three categories M4's
 * sandbox/verifier and M5's requirement coverage are judged on.
 */
export const CORE_EVAL_CASE_IDS: readonly string[] = [
  "dr-sqlite-vs-postgres-local-ai",
  "dr-bun-sqlite-vs-libsql-vs-pglite-2026",
  "dr-ai-sdk-v6-v7-streaming-migration",
  "cd-streaming-citation-chunk-boundary",
  "cd-async-abort-race-leak",
  "cd-timezone-dst-cron-bug",
  "cd-csv-quoted-field-parser",
  "cd-decimal-split-remainder",
  "md-token-cost-tiered-amortization",
  "md-csv-p95-and-weighted-avg",
  "md-compound-growth-churn-cohort",
  "md-warehouse-returns-reconciliation",
  "md-multi-currency-invoice-reconciliation",
  "md-large-ledger-scan",
  "cd-sku-normalizer-many-examples",
];

export const REALWORLD_EVAL_CASE_IDS: readonly string[] = REALWORLD_EVAL_CASES.map(
  (evalCase) => evalCase.id,
);

export function selectSuiteCases(
  suite: EvalSuiteName,
  cases: readonly EvalCase[] = GOLDEN_EVAL_SUITE,
): EvalCase[] {
  if (suite === "full") {
    return [...cases];
  }
  if (suite === "realworld") {
    const rw = new Set(REALWORLD_EVAL_CASE_IDS);
    return cases.filter((evalCase) => rw.has(evalCase.id));
  }
  const core = new Set(CORE_EVAL_CASE_IDS);
  return cases.filter((evalCase) => core.has(evalCase.id));
}
