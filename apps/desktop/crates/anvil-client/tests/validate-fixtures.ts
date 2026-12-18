import { existsSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import {
  AttachmentRecordSchema,
  ChartArtifactSpecSchema,
  CopilotDeviceFlowPollSchema,
  CopilotDeviceFlowStartSchema,
  CreateMemoryFeedbackRequestSchema,
  CreateProjectRequestSchema,
  CreateTemporalFactRequestSchema,
  CreateThreadRequestSchema,
  ForkThreadRequestSchema,
  InterruptTurnRequestSchema,
  McpServerStatusSchema,
  MemoryInspectorSnapshotSchema,
  MemoryProposalSchema,
  ProjectSchema,
  ProviderAuthStatusSchema,
  ResolveToolApprovalRequestSchema,
  RevertThreadRequestSchema,
  StartTurnRequestSchema,
  SteerTurnRequestSchema,
  ThreadSnapshotSchema,
  TurnEventSchema,
  UpdateMcpServerRequestSchema,
  UpdateProjectRequestSchema,
  UpdateTemporalFactRequestSchema,
  UpdateThreadMemoryModeRequestSchema,
  UpdateThreadRequestSchema,
  UpdateUserProfileRequestSchema,
} from "../../../../../packages/protocol/src/index.ts";
import {
  chartSpecToCsv,
  parseChartArtifact,
} from "../../../../../apps/web/src/components/ChartArtifactView.tsx";

const here = dirname(fileURLToPath(import.meta.url));
const fixturesRoot = join(here, "fixtures");
const failures: string[] = [];
const consumed = new Set<string>();
let checked = 0;

function fail(message: string): void {
  failures.push(message);
}

function listJsonFiles(dir: string): string[] {
  const absolute = join(fixturesRoot, dir);
  if (!existsSync(absolute)) {
    fail(`missing fixture directory: ${dir}`);
    return [];
  }
  const files: string[] = [];
  for (const entry of readdirSync(absolute, { withFileTypes: true })) {
    const child = dir ? `${dir}/${entry.name}` : entry.name;
    if (entry.isDirectory()) {
      files.push(...listJsonFiles(child));
    } else if (entry.isFile() && entry.name.endsWith(".json")) {
      files.push(child);
    }
  }
  return files.sort();
}

function readJson(rel: string): unknown {
  consumed.add(rel);
  const path = join(fixturesRoot, rel);
  let text: string;
  try {
    text = readFileSync(path, "utf8");
  } catch (error) {
    fail(`${rel}: cannot read fixture (${String(error)})`);
    return undefined;
  }
  try {
    return JSON.parse(text) as unknown;
  } catch (error) {
    fail(`${rel}: invalid JSON (${String(error)})`);
    return undefined;
  }
}

function assertParses(rel: string, schema: { safeParse(value: unknown): { success: boolean; error?: unknown } }): void {
  const value = readJson(rel);
  if (value === undefined) {
    return;
  }
  const result = schema.safeParse(value);
  checked += 1;
  if (!result.success) {
    fail(`${rel}: rejected by schema (${String(result.error)})`);
  }
}

function assertFails(rel: string, schema: { safeParse(value: unknown): { success: boolean } }): void {
  const value = readJson(rel);
  if (value === undefined) {
    return;
  }
  const result = schema.safeParse(value);
  checked += 1;
  if (result.success) {
    fail(`${rel}: unexpectedly accepted by schema`);
  }
}

// Event coverage comes from the live Zod discriminated union, so adding an
// upstream tag fails until a matching success fixture exists.
const eventTags: string[] = TurnEventSchema.options.map(
  (variant) => variant.shape.type.value,
);
if (eventTags.length === 0 || new Set(eventTags).size !== eventTags.length) {
  fail("TurnEventSchema did not expose a unique live tag set");
}
const expectedEventFiles = new Set(
  eventTags.map((tag) => `${tag.replaceAll("/", "-")}.json`),
);
const actualEventFiles = new Set(
  listJsonFiles("events/success").map((rel) => rel.slice("events/success/".length)),
);
for (const expected of expectedEventFiles) {
  if (!actualEventFiles.has(expected)) {
    fail(`events/success/${expected}: missing success fixture for live schema tag`);
  }
}
for (const actual of actualEventFiles) {
  if (!expectedEventFiles.has(actual)) {
    fail(`events/success/${actual}: fixture does not match any live schema tag`);
  }
}
for (const tag of eventTags) {
  const rel = `events/success/${tag.replaceAll("/", "-")}.json`;
  if (!actualEventFiles.has(rel.slice("events/success/".length))) {
    continue;
  }
  const value = readJson(rel);
  if (value === undefined) {
    continue;
  }
  const parsed = TurnEventSchema.safeParse(value);
  checked += 1;
  if (!parsed.success) {
    fail(`${rel}: rejected by TurnEventSchema (${String(parsed.error)})`);
  } else if (parsed.data.type !== tag) {
    fail(`${rel}: schema tag ${parsed.data.type} does not match ${tag}`);
  }
}

for (const rel of listJsonFiles("events/unknown")) {
  const value = readJson(rel);
  if (value === undefined) {
    continue;
  }
  const type =
    value && typeof value === "object" && "type" in value
      ? (value as { type?: unknown }).type
      : undefined;
  checked += 1;
  if (typeof type !== "string" || eventTags.includes(type)) {
    fail(`${rel}: unknown fixture must contain an unrecognized string tag`);
  }
  const parsed = TurnEventSchema.safeParse(value);
  if (parsed.success) {
    fail(`${rel}: unknown tag unexpectedly accepted as a known event`);
  }
}

for (const rel of listJsonFiles("events/invalid")) {
  const value = readJson(rel);
  if (value === undefined) {
    continue;
  }
  const type =
    value && typeof value === "object" && "type" in value
      ? (value as { type?: unknown }).type
      : undefined;
  if (typeof type !== "string" || !eventTags.includes(type)) {
    fail(`${rel}: invalid fixture must target a live known tag`);
  }
  assertFails(rel, TurnEventSchema);
}

const successCollections = [
  { dir: "snapshots/success", schema: ThreadSnapshotSchema },
  { dir: "projects/success", schema: ProjectSchema },
  { dir: "attachments/success", schema: AttachmentRecordSchema },
  { dir: "memory/inspector/success", schema: MemoryInspectorSnapshotSchema },
  { dir: "memory/proposals/success", schema: MemoryProposalSchema },
  { dir: "mcp/success", schema: McpServerStatusSchema },
  { dir: "providers/auth/success", schema: ProviderAuthStatusSchema },
  { dir: "providers/device-start/success", schema: CopilotDeviceFlowStartSchema },
  { dir: "providers/device-poll/success", schema: CopilotDeviceFlowPollSchema },
  { dir: "charts/success", schema: ChartArtifactSpecSchema },
] as const;

for (const collection of successCollections) {
  const files = listJsonFiles(collection.dir);
  if (files.length === 0) {
    fail(`${collection.dir}: expected at least one schema-backed fixture`);
  }
  for (const rel of files) {
    assertParses(rel, collection.schema);
  }
}

const invalidCollections = [
  { dir: "snapshots/invalid", schema: ThreadSnapshotSchema },
  { dir: "charts/invalid", schema: ChartArtifactSpecSchema },
] as const;

for (const collection of invalidCollections) {
  const files = listJsonFiles(collection.dir);
  if (files.length === 0) {
    fail(`${collection.dir}: expected at least one negative fixture`);
  }
  for (const rel of files) {
    assertFails(rel, collection.schema);
  }
}

// Representative chart inputs are checked against the web parser and CSV
// export so Rust normalization tests and browser behavior share expectations.
interface ChartExpectation {
  csv: string;
  type: string;
  title: string;
  xKey: string;
  columns: string[];
  series: string[];
  sortable: boolean;
  showTable: boolean;
  exportCsv: boolean;
}

const defaultChartFlags = {
  sortable: true,
  showTable: true,
  exportCsv: true,
} as const;

const chartExpectations: Record<string, ChartExpectation> = {
  "charts/success/area-data.json": {
    csv: "day,used\nMon,12\nTue,18",
    type: "area",
    title: "Storage",
    xKey: "day",
    columns: ["day", "used"],
    series: ["used"],
    ...defaultChartFlags,
  },
  "charts/success/bar-data.json": {
    csv: "quarter,Compute,Growth\nQ1,1200,0.12\nQ2,1450.5,0.2",
    type: "bar",
    title: "Quarterly Spend",
    xKey: "quarter",
    columns: ["quarter", "Compute", "Growth"],
    series: ["compute", "growth"],
    ...defaultChartFlags,
  },
  "charts/success/columns-empty.json": {
    csv: "label,value\nA,1\nB,2",
    type: "bar",
    title: "Empty columns",
    xKey: "label",
    columns: ["label", "value"],
    series: ["value"],
    ...defaultChartFlags,
  },
  "charts/success/currency-percent-cells.json": {
    csv:
      'Item,"Cost, USD",Rate,Note\nAlpha,1200,0.125,\n"Beta, Inc.","$1,450.50",12.5%,true\n"Gamma ""quoted""",0,n/a,"line1\nline2"',
    type: "table",
    title: "Mixed cells",
    xKey: "item",
    columns: ["Item", "Cost, USD", "Rate", "Note"],
    series: ["cost", "rate"],
    sortable: false,
    showTable: true,
    exportCsv: true,
  },
  "charts/success/data-takes-precedence.json": {
    csv: "x,y\nkept,1",
    type: "line",
    title: "Data wins",
    xKey: "x",
    columns: ["x", "y"],
    series: ["y"],
    ...defaultChartFlags,
  },
  "charts/success/equivalent-data.json": {
    csv: "quarter,Compute,Growth\nQ1,1200,0.12\nQ2,1450,0.2",
    type: "bar",
    title: "Quarterly Spend",
    xKey: "quarter",
    columns: ["quarter", "Compute", "Growth"],
    series: ["compute", "growth"],
    ...defaultChartFlags,
  },
  "charts/success/equivalent-rows.json": {
    csv: "quarter,Compute,Growth\nQ1,1200,0.12\nQ2,1450,0.2",
    type: "bar",
    title: "Quarterly Spend",
    xKey: "quarter",
    columns: ["quarter", "Compute", "Growth"],
    series: ["compute", "growth"],
    ...defaultChartFlags,
  },
  "charts/success/line-rows.json": {
    csv: "month,Latency\n2026-01,120.5\n2026-02,98",
    type: "line",
    title: "Latency",
    xKey: "month",
    columns: ["month", "Latency"],
    series: ["latency"],
    sortable: false,
    showTable: false,
    exportCsv: false,
  },
  "charts/success/mixed-values.json": {
    csv: 'Label,Amount,Flag\nTen,"$1,000",true\nTwo,10%,false\nNone,,\nAlpha,apple,true\nTwenty,20,false',
    type: "table",
    title: "Mixed values",
    xKey: "label",
    columns: ["Label", "Amount", "Flag"],
    series: ["value"],
    ...defaultChartFlags,
  },
  "charts/success/no-series-table.json": {
    csv: "name,status\nAlpha,ok\nBeta,failed",
    type: "table",
    title: "Data table",
    xKey: "name",
    columns: ["name", "status"],
    series: [],
    ...defaultChartFlags,
  },
  "charts/success/pie-data.json": {
    csv: "name,value\nA,40\nB,60",
    type: "pie",
    title: "Share",
    xKey: "name",
    columns: ["name", "value"],
    series: ["value"],
    ...defaultChartFlags,
  },
  "charts/success/table-rows.json": {
    csv: "name,value\nAlpha,1\nBeta,2",
    type: "table",
    title: "Items",
    xKey: "name",
    columns: ["name", "value"],
    series: ["value"],
    ...defaultChartFlags,
  },
};

const actualChartFiles = new Set(listJsonFiles("charts/success"));
for (const rel of actualChartFiles) {
  if (!(rel in chartExpectations)) {
    fail(`${rel}: missing representative chart expectation`);
  }
}
for (const [rel, expected] of Object.entries(chartExpectations)) {
  if (!actualChartFiles.has(rel)) {
    fail(`${rel}: expected representative chart fixture is missing`);
    continue;
  }
  const value = readJson(rel);
  if (value === undefined) {
    continue;
  }
  const parsed = parseChartArtifact(JSON.stringify(value));
  checked += 1;
  if (!parsed.ok) {
    fail(`${rel}: web parseChartArtifact rejected fixture (${parsed.error})`);
    continue;
  }
  const spec = parsed.spec;
  const csv = chartSpecToCsv(spec);
  const mismatches: string[] = [];
  if (csv !== expected.csv) {
    mismatches.push(`csv ${JSON.stringify(csv)} != ${JSON.stringify(expected.csv)}`);
  }
  if (spec.type !== expected.type) {
    mismatches.push(`type ${spec.type} != ${expected.type}`);
  }
  if (spec.title !== expected.title) {
    mismatches.push(`title ${spec.title} != ${expected.title}`);
  }
  if (spec.xKey !== expected.xKey) {
    mismatches.push(`xKey ${spec.xKey} != ${expected.xKey}`);
  }
  const columnLabels = spec.columns.map((column) => column.label);
  if (JSON.stringify(columnLabels) !== JSON.stringify(expected.columns)) {
    mismatches.push(`columns ${JSON.stringify(columnLabels)} != ${JSON.stringify(expected.columns)}`);
  }
  const seriesKeys = spec.series.map((series) => series.key);
  if (JSON.stringify(seriesKeys) !== JSON.stringify(expected.series)) {
    mismatches.push(`series ${JSON.stringify(seriesKeys)} != ${JSON.stringify(expected.series)}`);
  }
  if (
    spec.sortable !== expected.sortable ||
    spec.showTable !== expected.showTable ||
    spec.exportCsv !== expected.exportCsv
  ) {
    mismatches.push(
      `flags sortable=${spec.sortable} showTable=${spec.showTable} exportCsv=${spec.exportCsv}`,
    );
  }
  for (const mismatch of mismatches) {
    fail(`${rel}: web chart normalization mismatch (${mismatch})`);
  }
}

for (const rel of listJsonFiles("charts/invalid")) {
  const value = readJson(rel);
  if (value === undefined) {
    continue;
  }
  const parsed = parseChartArtifact(JSON.stringify(value));
  checked += 1;
  if (parsed.ok) {
    fail(`${rel}: web parseChartArtifact unexpectedly accepted invalid fixture`);
  }
}

const requestSchemas = new Map<
  string,
  { safeParse(value: unknown): { success: boolean; error?: unknown } }
>([
  ["requests/start-turn-minimal.json", StartTurnRequestSchema],
  ["requests/start-turn-root.json", StartTurnRequestSchema],
  ["requests/start-turn-full.json", StartTurnRequestSchema],
  ["requests/steer-turn.json", SteerTurnRequestSchema],
  ["requests/interrupt-turn.json", InterruptTurnRequestSchema],
  ["requests/interrupt-turn-id.json", InterruptTurnRequestSchema],
  ["requests/create-thread.json", CreateThreadRequestSchema],
  ["requests/update-thread-minimal.json", UpdateThreadRequestSchema],
  ["requests/update-thread.json", UpdateThreadRequestSchema],
  [
    "requests/update-thread-memory-mode.json",
    UpdateThreadMemoryModeRequestSchema,
  ],
  ["requests/create-project.json", CreateProjectRequestSchema],
  ["requests/create-project-full.json", CreateProjectRequestSchema],
  ["requests/update-project.json", UpdateProjectRequestSchema],
  ["requests/fork-thread.json", ForkThreadRequestSchema],
  ["requests/revert-thread.json", RevertThreadRequestSchema],
  ["requests/update-user-profile.json", UpdateUserProfileRequestSchema],
  [
    "requests/create-temporal-fact.json",
    CreateTemporalFactRequestSchema,
  ],
  [
    "requests/update-temporal-fact.json",
    UpdateTemporalFactRequestSchema,
  ],
  [
    "requests/create-memory-feedback.json",
    CreateMemoryFeedbackRequestSchema,
  ],
  ["requests/resolve-tool-approval.json", ResolveToolApprovalRequestSchema],
  ["requests/update-mcp-server.json", UpdateMcpServerRequestSchema],
  [
    "requests/device-poll.json",
    CopilotDeviceFlowStartSchema.pick({ deviceCode: true }),
  ],
]);

for (const [rel, schema] of requestSchemas) {
  assertParses(rel, schema);
}

for (const rel of listJsonFiles("")) {
  if (!consumed.has(rel)) {
    fail(`${rel}: fixture is not mapped to a protocol schema`);
  }
}

if (failures.length > 0) {
  console.error(`Fixture validation failed (${failures.length} issue(s)):`);
  for (const failure of failures) {
    console.error(`- ${failure}`);
  }
  process.exit(1);
}

console.log(
  `Validated ${checked} fixture files across ${eventTags.length} live event tags, ${
    requestSchemas.size
  } requests and ${successCollections.length + invalidCollections.length} schema collections.`,
);
