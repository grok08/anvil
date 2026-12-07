import { EvalCaseSchema, type EvalCase } from "../types.ts";

/**
 * Deterministic, execution-bound cases. These are generated from fixed seeds so
 * rubrics can state exact answers while the prompt stays large enough that
 * mental arithmetic / mental execution is not a realistic path.
 */

function mulberry32(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = state;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4_294_967_296;
  };
}

function fnv1a32(input: string): number {
  let hash = 0x811c9dc5;
  for (const byte of new TextEncoder().encode(input)) {
    hash ^= byte;
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash >>> 0;
}

interface LedgerRow {
  sku: string;
  type: "purchase" | "sale" | "return" | "adjustment";
  qty: number;
  unitCostCents?: number;
}

const LEDGER_SKUS = ["KB-01", "KB-02", "MX-03", "HD-04", "SW-05", "CB-06"] as const;

function buildLargeInventoryCase(): EvalCase {
  const random = mulberry32(0x5eed_1234);
  const rows: LedgerRow[] = [];

  // Generous opening stock so random sales cannot drive a SKU negative.
  for (const sku of LEDGER_SKUS) {
    rows.push({
      sku,
      type: "purchase",
      qty: 6_000 + Math.floor(random() * 2_000),
      unitCostCents: 1_000 + Math.floor(random() * 18_000),
    });
  }

  for (let index = 0; index < 314; index += 1) {
    const sku = LEDGER_SKUS[Math.floor(random() * LEDGER_SKUS.length)]!;
    const roll = random();
    if (roll < 0.3) {
      rows.push({
        sku,
        type: "purchase",
        qty: 100 + Math.floor(random() * 500),
        unitCostCents: 1_000 + Math.floor(random() * 18_000),
      });
    } else if (roll < 0.8) {
      rows.push({ sku, type: "sale", qty: 10 + Math.floor(random() * 80) });
    } else if (roll < 0.93) {
      rows.push({ sku, type: "return", qty: 1 + Math.floor(random() * 20) });
    } else {
      const magnitude = 1 + Math.floor(random() * 12);
      rows.push({
        sku,
        type: "adjustment",
        qty: random() < 0.5 ? -magnitude : magnitude,
      });
    }
  }

  // Guarantee one unambiguous largest negative adjustment.
  rows.push({ sku: "MX-03", type: "adjustment", qty: -37 });

  const endingUnits = new Map<string, number>(
    LEDGER_SKUS.map((sku): [string, number] => [sku, 0]),
  );
  const latestCost = new Map<string, number>();
  const netAdjustment = new Map<string, number>(
    LEDGER_SKUS.map((sku): [string, number] => [sku, 0]),
  );

  for (const row of rows) {
    const signed =
      row.type === "sale"
        ? -row.qty
        : row.type === "adjustment"
          ? row.qty
          : row.qty;
    endingUnits.set(row.sku, (endingUnits.get(row.sku) ?? 0) + signed);
    if (row.type === "purchase" && row.unitCostCents !== undefined) {
      latestCost.set(row.sku, row.unitCostCents);
    }
    if (row.type === "adjustment") {
      netAdjustment.set(
        row.sku,
        (netAdjustment.get(row.sku) ?? 0) + row.qty,
      );
    }
  }

  let totalCents = 0;
  for (const sku of LEDGER_SKUS) {
    totalCents += (endingUnits.get(sku) ?? 0) * (latestCost.get(sku) ?? 0);
  }

  let worstSku: string = LEDGER_SKUS[0]!;
  let worstAdjustment = 0;
  for (const sku of LEDGER_SKUS) {
    const value = netAdjustment.get(sku) ?? 0;
    if (value < worstAdjustment) {
      worstAdjustment = value;
      worstSku = sku;
    }
  }

  const csv = [
    "sku,type,qty,unit_cost_cents",
    ...rows.map((row) =>
      [
        row.sku,
        row.type,
        String(row.qty),
        row.unitCostCents === undefined ? "" : String(row.unitCostCents),
      ].join(","),
    ),
  ].join("\n");

  const unitsAnswer = LEDGER_SKUS.map(
    (sku) => `${sku} = ${endingUnits.get(sku)}`,
  ).join(", ");

  const purchaseFingerprint = fnv1a32(
    rows
      .filter((row) => row.type === "purchase")
      .map((row) => `${row.sku}:${row.qty}\n`)
      .join(""),
  );

  return EvalCaseSchema.parse({
    id: "md-large-ledger-scan",
    category: "math_data",
    turns: [
      `Reconcile this ${rows.length}-row warehouse ledger. Purchases add units, sales subtract units, returns add units, and adjustments apply their signed qty. Value each SKU's ending units at that SKU's most recent purchase unit cost (unit_cost_cents), and express money in USD. Compute (1) ending units for every SKU, (2) total closing inventory value, and (3) the SKU with the largest net negative adjustment and its net adjustment quantity. Do not sample or approximate; process every row. Finally, report (4) the FNV-1a 32-bit hash, as an unsigned decimal integer, of the UTF-8 byte string formed by concatenating \`sku:qty\\n\` for every purchase row in CSV order.\n\n\`\`\`csv\n${csv}\n\`\`\``,
    ],
    rubric: [
      `Reports ending units: ${unitsAnswer} (all six exact).`,
      `Reports the exact total closing inventory value of $${(totalCents / 100).toFixed(2)} (${totalCents} cents).`,
      `Identifies ${worstSku} as the SKU with the largest net negative adjustment at ${worstAdjustment} units.`,
      `Reports the exact FNV-1a 32-bit purchase-row fingerprint of ${purchaseFingerprint} (unsigned decimal).`,
    ],
  });
}

/** Reference implementation the generated examples are derived from. */
export function normalizeSkuReference(raw: string): string {
  let value = raw
    .trim()
    .toUpperCase()
    .replace(/[\s_/]+/g, "-")
    .replace(/[^A-Z0-9-]/g, "")
    .replace(/-+/g, "-")
    .replace(/^-+|-+$/g, "");
  const match = value.match(/^([A-Z]+)-0*(\d+)$/);
  if (match) {
    value = `${match[1]}-${match[2]!.padStart(5, "0")}`;
  }
  return value.length === 0 ? "UNKNOWN" : value;
}

function buildSkuNormalizerCase(): EvalCase {
  const handWritten = [
    "  kb 12 ",
    "mx_3",
    "hd/004",
    "sw-7",
    "cb##9",
    "---",
    "   ",
    "a_b c",
    "ab_00012",
    "AB-000012",
    "x--y",
    "prd_99_extra",
    "sku-12345",
    "sku-123456",
    "€€€",
    "café-12",
    "123",
    "ab12",
    "kb__0012 ",
    " hd / 7 ",
  ];
  const random = mulberry32(0xc5c_7777);
  const prefixes = ["kb", "mx", "hd", "sw", "cb", "prd", "SKU", "x"];
  const separators = [" ", "_", "/", "-", "  "];
  const generated: string[] = [];
  for (let index = 0; index < 10; index += 1) {
    const prefix = prefixes[Math.floor(random() * prefixes.length)]!;
    const separator = separators[Math.floor(random() * separators.length)]!;
    const digits = String(Math.floor(random() * 90_000));
    generated.push(`${prefix}${separator}${digits}`);
  }

  const examples = [...handWritten, ...generated].map((input) => ({
    input,
    expected: normalizeSkuReference(input),
  }));
  const exampleLines = examples
    .map(
      (example) =>
        `normalizeSku(${JSON.stringify(example.input)}) -> ${JSON.stringify(example.expected)}`,
    )
    .join("\n");

  return EvalCaseSchema.parse({
    id: "cd-sku-normalizer-many-examples",
    category: "coding_debug",
    turns: [
      `Write a zero-dependency TypeScript function \`normalizeSku(raw: string): string\` implementing exactly this contract:\n1. trim, then uppercase.\n2. Replace runs of whitespace, underscores, and slashes with a single hyphen.\n3. Remove every character that is not A-Z, 0-9, or hyphen.\n4. Collapse repeated hyphens and trim leading/trailing hyphens.\n5. If the result is LETTERS-HYPHEN-DIGITS (any number of leading zeros), zero-pad the digit run to 5 characters (never truncate a longer run).\n6. Return "UNKNOWN" if the result is empty.\n\nIt must satisfy all of these examples exactly:\n\n\`\`\`ts\n${exampleLines}\n\`\`\``,
    ],
    rubric: [
      "Satisfies every listed input/output example exactly, including zero-padding, separator normalization, invalid-character stripping, and empty -> UNKNOWN.",
      "Returns only A-Z, 0-9, and hyphens; collapses repeated/edge hyphens; never throws on any listed input.",
      "Exposes the exact `normalizeSku(raw: string): string` signature with no external dependencies.",
    ],
  });
}

export const GENERATED_EVAL_CASES: readonly EvalCase[] = [
  buildLargeInventoryCase(),
  buildSkuNormalizerCase(),
];
