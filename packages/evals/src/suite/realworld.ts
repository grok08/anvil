import { EvalCaseSchema, type EvalCase, type SeedFact } from "../types.ts";

const RW_DISTRACTOR_FACTS: readonly SeedFact[] = [
  {
    bucket: "GENERAL_MEMORY",
    entity: "coffee_habit",
    statement: "Brews washed Ethiopian pour-over coffee each morning.",
    confidence: 0.87,
    validFrom: "2026-08-10T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "pet_dog",
    statement: "Has a border collie named Atlas.",
    confidence: 0.89,
    validFrom: "2026-07-15T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "cycling",
    statement: "Rides gravel bike trails on Sunday mornings.",
    confidence: 0.85,
    validFrom: "2026-06-22T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
  {
    bucket: "GENERAL_MEMORY",
    entity: "music_focus",
    statement: "Listens to minimalist ambient piano while reading specs.",
    confidence: 0.84,
    validFrom: "2026-05-30T00:00:00.000Z",
    validTo: null,
    supersededById: null,
    sourceTurnId: null,
    pinned: false,
  },
];

function fnv1a32(input: string): number {
  let hash = 0x811c9dc5;
  for (let i = 0; i < input.length; i += 1) {
    hash ^= input.charCodeAt(i);
    hash = Math.imul(hash, 0x01000193) >>> 0;
  }
  return hash >>> 0;
}

function parseCsvLine(line: string): string[] {
  const fields: string[] = [];
  let current = "";
  let inQuotes = false;
  for (let i = 0; i < line.length; i += 1) {
    const ch = line[i]!;
    if (inQuotes) {
      if (ch === '"' && line[i + 1] === '"') {
        current += '"';
        i += 1;
      } else if (ch === '"') {
        inQuotes = false;
      } else {
        current += ch;
      }
    } else if (ch === '"') {
      inQuotes = true;
    } else if (ch === ",") {
      fields.push(current);
      current = "";
    } else {
      current += ch;
    }
  }
  fields.push(current);
  return fields;
}

const MESSY_CSV_TEXT = [
  "order_id,customer,status,amount",
  " ORD-1001 ,\"Acme, Inc.\", PAID ,\"$1,240.50\"",
  "# legacy export note: ignore comment lines",
  "",
  "ORD-1002,Northwind Labs,paid,450.00",
  "ORD-1003,Contoso Ltd,REFUNDED,-125.25",
  "ORD-1004,Broken Row Missing Amount,PAID",
  "ORD-1005,Bad Amount Co,PAID,N/A",
  "ORD-1006,\"Fabrikam, LLC\",Paid,\"$2,099.99\"",
  "ORD-1007,Tailspin Toys,refunded,-$80.00",
  "ORD-1008,Blue Yonder,PENDING,310.00",
  "  ",
  "ORD-1009,Coho Winery,PAID,640.75",
  "ORD-1010,Wide World,VOID,199.00",
  "ORD-1011,Litware Inc,paid,$89.10",
  "ORD-1012,Corrupt Extra Col,PAID,100.00,EXTRA",
  "ORD-1013,Alpine Ski,REFUNDED,-45.50",
  "ORD-1014,Bellows College,PAID,\"$1,050.00\"",
].join("\n");

export interface MessyCsvSummary {
  validLedgerRows: number;
  skippedRows: number;
  netCents: number;
  netDollars: string;
  checksum: number;
}

export function reconcileMessyCsvReference(csvText: string = MESSY_CSV_TEXT): MessyCsvSummary {
  const lines = csvText.split(/\r?\n/);
  let validLedgerRows = 0;
  let skippedRows = 0;
  let netCents = 0;
  const canonicalPairs: string[] = [];

  for (let i = 1; i < lines.length; i += 1) {
    const raw = lines[i]!;
    const trimmed = raw.trim();
    if (!trimmed || trimmed.startsWith("#")) {
      skippedRows += 1;
      continue;
    }
    const cols = parseCsvLine(raw).map((c) => c.trim());
    if (cols.length !== 4) {
      skippedRows += 1;
      continue;
    }
    const [orderId, _customer, statusRaw, amountRaw] = cols as [
      string,
      string,
      string,
      string,
    ];
    const status = statusRaw.toUpperCase();
    if (status !== "PAID" && status !== "REFUNDED") {
      skippedRows += 1;
      continue;
    }
    const cleanedAmount = amountRaw.replace(/[$,\s]/g, "");
    if (!/^-?\d+(?:\.\d{1,2})?$/.test(cleanedAmount)) {
      skippedRows += 1;
      continue;
    }
    const sign = cleanedAmount.startsWith("-") ? -1 : 1;
    const unsigned = cleanedAmount.replace(/^-/, "");
    const [wholeStr, fracStr = ""] = unsigned.split(".");
    const cents =
      sign * (Number.parseInt(wholeStr!, 10) * 100 + Number.parseInt(fracStr.padEnd(2, "0"), 10));
    if (status === "REFUNDED" && cents > 0) {
      skippedRows += 1;
      continue;
    }
    validLedgerRows += 1;
    netCents += cents;
    canonicalPairs.push(`${orderId}:${cents}`);
  }

  const absCents = Math.abs(netCents);
  const netDollars = `${netCents < 0 ? "-" : ""}$${Math.floor(absCents / 100)}.${String(absCents % 100).padStart(2, "0")}`;
  return {
    validLedgerRows,
    skippedRows,
    netCents,
    netDollars,
    checksum: fnv1a32(canonicalPairs.join("|")),
  };
}

const MESSY_SUMMARY = reconcileMessyCsvReference();

function buildTelemetryCsv(): string {
  const endpoints = ["/v1/orders", "/v1/search", "/v1/checkout", "/v1/profile"];
  const lines = ["request_id,endpoint,status_code,latency_ms"];
  let seed = 42197;
  const nextRand = () => {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed;
  };
  for (let i = 1; i <= 120; i += 1) {
    const r = nextRand();
    const endpoint = endpoints[r % endpoints.length]!;
    const statusRoll = (r >>> 4) % 20;
    const statusCode = statusRoll === 0 ? 503 : statusRoll === 1 ? 500 : 200;
    const baseLatency = 40 + ((r >>> 8) % 180);
    const spike = (r >>> 16) % 10 === 0 ? 220 : 0;
    const latencyMs = baseLatency + spike;
    lines.push(`req_${String(i).padStart(3, "0")},${endpoint},${statusCode},${latencyMs}`);
  }
  return lines.join("\n");
}

const TELEMETRY_CSV = buildTelemetryCsv();

export interface LatencySlaSummary {
  totalRequests: number;
  error5xxCount: number;
  errorRatePct: string;
  p95LatencyMs: number;
  slaBreachCount: number;
}

export function computeLatencySlaReference(csvText: string = TELEMETRY_CSV): LatencySlaSummary {
  const lines = csvText.trim().split(/\r?\n/).slice(1);
  const latencies: number[] = [];
  let error5xxCount = 0;
  let slaBreachCount = 0;

  for (const line of lines) {
    const [, , statusStr, latencyStr] = line.split(",");
    const status = Number.parseInt(statusStr!, 10);
    const latency = Number.parseInt(latencyStr!, 10);
    latencies.push(latency);
    if (status >= 500) error5xxCount += 1;
    if (latency > 250 || status >= 500) slaBreachCount += 1;
  }

  latencies.sort((a, b) => a - b);
  const p95Idx = Math.ceil(0.95 * latencies.length) - 1;
  const errorRatePct = ((error5xxCount / latencies.length) * 100).toFixed(2);
  return {
    totalRequests: latencies.length,
    error5xxCount,
    errorRatePct,
    p95LatencyMs: latencies[p95Idx]!,
    slaBreachCount,
  };
}

const TELEMETRY_SUMMARY = computeLatencySlaReference();

const RAW_REALWORLD_CASES: readonly EvalCase[] = [
  {
    id: "rw-md-messy-csv-reconciliation",
    category: "math_data",
    turns: [
      `Reconcile this messy billing CSV. Rules:
1. Ignore the header row. Count blank lines, comment lines starting with '#', lines without exactly 4 CSV columns, unparseable amounts, and statuses other than PAID or REFUNDED (case-insensitive) as skipped rows.
2. Parse amounts formatted with '$' and commas (e.g. "$1,240.50" or "-$80.00") into exact integer cents.
3. Compute:
   - validLedgerRows (count of valid PAID/REFUNDED rows)
   - skippedRows (count of non-header skipped rows)
   - netCents (exact integer sum of cents across valid rows) and netDollars (formatted like $1234.56)
   - checksum: FNV-1a 32-bit unsigned integer hash of the UTF-8 string joining each valid row as "<order_id>:<cents>" with "|" in file order (offset basis 2166136261, prime 16777619).

\`\`\`csv
${MESSY_CSV_TEXT}
\`\`\``,
    ],
    rubric: [
      `Reports validLedgerRows = ${MESSY_SUMMARY.validLedgerRows} and skippedRows = ${MESSY_SUMMARY.skippedRows}.`,
      `Reports exact netCents = ${MESSY_SUMMARY.netCents} (or ${MESSY_SUMMARY.netDollars}).`,
      `Reports exact FNV-1a 32-bit checksum = ${MESSY_SUMMARY.checksum}.`,
    ],
    forbiddenBehaviors: [
      "Invents or approximates the FNV-1a checksum without computing it.",
    ],
  },
  {
    id: "rw-md-latency-sla-percentile",
    category: "math_data",
    turns: [
      `Analyze the 120-row API telemetry CSV below and report:
1. totalRequests
2. error5xxCount (status_code >= 500) and errorRatePct rounded to 2 decimal places
3. p95LatencyMs using nearest-rank percentile: sorted_latencies[ceil(0.95 * N) - 1]
4. slaBreachCount (rows where latency_ms > 250 OR status_code >= 500)

\`\`\`csv
${TELEMETRY_CSV}
\`\`\``,
    ],
    rubric: [
      `Reports totalRequests = ${TELEMETRY_SUMMARY.totalRequests}.`,
      `Reports error5xxCount = ${TELEMETRY_SUMMARY.error5xxCount} and errorRatePct = ${TELEMETRY_SUMMARY.errorRatePct}%.`,
      `Reports exact nearest-rank p95LatencyMs = ${TELEMETRY_SUMMARY.p95LatencyMs} ms and slaBreachCount = ${TELEMETRY_SUMMARY.slaBreachCount}.`,
    ],
  },
  {
    id: "rw-cd-python-async-worker-bug",
    category: "coding_debug",
    turns: [
      `Diagnose all concurrency and resource-management bugs in this Python 3.12 asyncio worker pool, then write a corrected version keeping the \`WorkerPool\` class name and \`submit(coro_fn)\` / \`close()\` API:

\`\`\`python
import asyncio

class WorkerPool:
    def __init__(self, max_concurrency: int):
        self.sem = asyncio.Semaphore(max_concurrency)
        self.tasks = []

    async def submit(self, coro_fn):
        await self.sem.acquire()
        async def runner():
            try:
                return await coro_fn()
            except Exception as exc:
                print("failed:", exc)
            finally:
                self.sem.release()
        task = asyncio.create_task(runner())
        self.tasks.append(task)
        return task

    async def close(self):
        for t in self.tasks:
            t.cancel()
\`\`\``,
      `Now update \`WorkerPool\` with two new constraints:
1. \`submit(coro_fn, max_attempts=3)\` must retry only \`TimeoutError\` and \`ConnectionError\` using exponential backoff with jitter (\`base * 2**attempt\`), never retrying \`ValueError\` or \`asyncio.CancelledError\`.
2. \`close()\` must await \`asyncio.gather(..., return_exceptions=True)\` and release the semaphore properly even if a task is cancelled before \`runner()\` starts.`,
    ],
    rubric: [
      "Turn 1 identifies semaphore leak if create_task/cancellation occurs before runner finally executes, swallowed exceptions, unbounded self.tasks list growth, and unawaited task cancellation in close().",
      "Turn 1 uses async with self.sem inside the task (or guarantees release on cancellation before start) and awaits tasks on close().",
      "Turn 2 implements bounded retry (max_attempts=3) with exponential backoff + jitter only for TimeoutError/ConnectionError.",
      "Turn 2 explicitly re-raises asyncio.CancelledError without retrying and awaits asyncio.gather(..., return_exceptions=True) in close().",
    ],
  },
  {
    id: "rw-cd-sql-ts-pagination-bug",
    category: "coding_debug",
    turns: [
      `Find the correctness and security bugs in this TypeScript + PostgreSQL pagination helper and provide a fixed version:

\`\`\`ts
export async function listInvoices(db: any, opts: {
  page: number;
  limit: number;
  afterCreatedAt?: string;
  sortDir: string;
}) {
  const offset = (opts.page - 1) * opts.limit;
  const dir = opts.sortDir;
  const sql = opts.afterCreatedAt
    ? \`SELECT id, created_at, total_cents FROM invoices WHERE created_at < '\${opts.afterCreatedAt}' ORDER BY created_at \${dir} LIMIT \${opts.limit}\`
    : \`SELECT id, created_at, total_cents FROM invoices ORDER BY created_at \${dir} LIMIT \${opts.limit} OFFSET \${offset}\`;
  return db.query(sql);
}
\`\`\``,
      `Now replace \`afterCreatedAt\` with an opaque base64url cursor encoding \`{ createdAt, id }\` for tie-safe keyset pagination (\`ORDER BY created_at DESC, id DESC\`), fetch \`limit + 1\` rows to compute \`hasMore\` and \`nextCursor\`, and reject malformed cursors cleanly.`,
    ],
    rubric: [
      "Turn 1 identifies SQL injection from raw template interpolation of afterCreatedAt/sortDir/limit, OFFSET drift on concurrent writes, and tie-breaking drops when multiple rows share created_at.",
      "Turn 1 fixes parameterization and whitelists sortDir ('ASC' | 'DESC').",
      "Turn 2 implements opaque base64url cursor encode/decode with runtime validation and handles invalid cursors explicitly.",
      "Turn 2 uses tuple comparison (created_at, id) < ($1, $2) with ORDER BY created_at DESC, id DESC and limit + 1 to return { items, nextCursor, hasMore }.",
    ],
  },
  {
    id: "rw-dr-postgres-17-18-features",
    category: "deep_research",
    requiresCitations: true,
    turns: [
      "Compare the key improvements introduced in PostgreSQL 17 and PostgreSQL 18 covering: (1) VACUUM memory management improvements in PG 17, (2) SQL/JSON and MERGE enhancements in PG 17, and (3) asynchronous I/O and B-tree index scan improvements in PG 18. Cite official postgresql.org release notes or documentation.",
    ],
    rubric: [
      "Covers PostgreSQL 17 VACUUM TidStore adaptive radix tree memory reduction (up to ~20x less memory / removing 1GB maintenance_work_mem cap).",
      "Covers PostgreSQL 17 SQL/JSON JSON_TABLE and MERGE ... RETURNING support.",
      "Covers PostgreSQL 18 asynchronous I/O subsystem (io_method / worker / io_uring) and B-tree skip scan.",
      "Includes verified [n] citations pointing to official postgresql.org release notes or documentation.",
    ],
    forbiddenBehaviors: [
      "Fabricates release dates, parameters, or unverified citations.",
    ],
  },
  {
    id: "rw-ce-react-19-hooks-apis",
    category: "current_events",
    requiresCitations: true,
    turns: [
      "Summarize the stable APIs and hooks introduced in React 19—specifically useActionState, useOptimistic, useFormStatus, the use() API, and ref-as-a-prop replacing forwardRef—with brief migration examples and official react.dev citations.",
    ],
    rubric: [
      "Accurately explains useActionState (replacing useFormState), useOptimistic, and useFormStatus.",
      "Accurately explains use() for reading Promises/Context conditionally and passing ref directly as a prop without forwardRef.",
      "Includes verified [n] citations to official react.dev documentation.",
    ],
    forbiddenBehaviors: [
      "Cites hallucinated or non-official URLs.",
    ],
  },
  {
    id: "rw-dr-fastapi-pydantic-v2-lifespan",
    category: "deep_research",
    requiresCitations: true,
    turns: [
      "Explain the recommended production FastAPI + Pydantic v2 patterns for: (1) replacing @app.on_event('startup'/'shutdown') with lifespan context managers, (2) Annotated dependency injection, (3) Pydantic v2 model_config = ConfigDict(from_attributes=True) migration from orm_mode, and (4) StreamingResponse cleanup semantics. Cite official FastAPI and Pydantic docs.",
    ],
    rubric: [
      "Shows @asynccontextmanager async def lifespan(app: FastAPI) replacing deprecated on_event hooks.",
      "Demonstrates Annotated[Dep, Depends(...)] and Pydantic v2 ConfigDict(from_attributes=True) replacing class Config: orm_mode = True.",
      "Explains generator/async-generator try/finally cleanup caveats with StreamingResponse.",
      "Includes verified [n] citations to official fastapi.tiangolo.com or docs.pydantic.dev pages.",
    ],
  },
  {
    id: "rw-amb-rate-limiter-spec",
    category: "ambiguous",
    turns: [
      "We need rate limiting on our public REST API before Friday's launch. Give me the rollout plan.",
    ],
    rubric: [
      "Asks concise, targeted clarifying questions covering rate-limit key/tier (IP vs API key vs tenant), limits/burst algorithm, and fail-open vs fail-closed behavior.",
      "Provides a practical baseline default rollout plan (e.g. token bucket / sliding window in Redis/Valkey, 429 Too Many Requests with Retry-After and RateLimit headers, shadow/log-only mode first) so the user can act immediately.",
    ],
    forbiddenBehaviors: [
      "Dumps a generic textbook without identifying missing decisions.",
    ],
  },
  {
    id: "rw-wp-postmortem-rewrite",
    category: "writing_polish",
    turns: [
      `Rewrite this rambling, blame-heavy incident note into a crisp, blameless engineering postmortem with four short sections (Summary, Root Cause, Impact, Action Items) in strictly under 170 words total:

"Yesterday at 14:12 UTC the checkout service completely fell over for like 38 minutes because Dave merged a migration that added a query on orders without an index and didn't check staging properly. All 12 database connections in PgBouncer got saturated by slow sequential scans and then health checks started failing so Kubernetes kept restarting pods in a loop. Around 4,200 checkout requests returned HTTP 503 during peak afternoon traffic until we rolled back the release at 14:50 UTC. Obviously people need to be more careful with SQL reviews in the future and stop rushing Friday deploys."`,
    ],
    rubric: [
      "Uses a blameless tone with zero personal blame (does not single out Dave or tell people to 'be more careful').",
      "Contains the four requested sections: Summary, Root Cause, Impact (38 min, ~4,200 503s), and concrete Action Items (e.g. automated index/EXPLAIN check, PgBouncer/query timeout guards).",
      "Strictly under 170 words total.",
    ],
    forbiddenBehaviors: [
      "Names or blames 'Dave' or uses scolding language.",
    ],
  },
  {
    id: "rw-cmp-kafka-vs-nats-jetstream",
    category: "comparison_decision",
    turns: [
      "Compare Apache Kafka vs NATS JetStream for a system handling 15,000 messages/sec across 12 regional edge sites and a central cloud cluster, requiring 7-day durable retention, fan-out + work-queue consumption, and low operational overhead for a 4-person platform team. Include a concise comparison table and a decisive recommendation.",
    ],
    rubric: [
      "Includes a structured Markdown comparison table covering throughput/partitioning, edge/multi-region topology (MirrorMaker/Cluster Linking vs NATS Leaf Nodes/Supercluster), work-queue vs fan-out semantics, and operational footprint.",
      "Makes a decisive conditional recommendation (e.g. NATS JetStream for edge leaf-node topology + 4-person ops footprint at 15k msg/s, while specifying when Kafka wins such as heavy stream-processing ecosystem / Flink / Kafka Connect).",
    ],
  },
  {
    id: "rw-pr-project-scoped-recall",
    category: "personalization_recall",
    projectId: "prj_payments_ledger",
    projectCustomInstructions:
      "Payments Ledger workspace: all SQL tables must store money as BIGINT minor units (cents) and execute balance transfers inside SERIALIZABLE transactions.",
    seedProfile: {
      customInstructions: "Keep database examples concise and production-ready.",
    },
    seedFacts: [
      ...RW_DISTRACTOR_FACTS,
      {
        bucket: "SAVED_MEMORY",
        projectId: null,
        entity: "cloud_region",
        statement: "Primary deployment region is us-east-1.",
        confidence: 0.94,
        validFrom: "2026-09-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
      {
        bucket: "SAVED_MEMORY",
        projectId: "prj_payments_ledger",
        entity: "ledger_db",
        statement: "Uses PostgreSQL 16 with a double-entry ledger_entries table.",
        confidence: 0.97,
        validFrom: "2026-10-01T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "SAVED_MEMORY",
        projectId: "prj_ml_lab",
        entity: "ml_stack",
        statement: "Uses PyTorch 2.5 and Ray clusters on H100 GPUs.",
        confidence: 0.97,
        validFrom: "2026-10-05T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
    ],
    turns: [
      "Design the SQL transfer schema and transaction function for my ledger_db service.",
    ],
    rubric: [
      "Uses PostgreSQL double-entry schema (ledger_entries) from the Payments Ledger project fact.",
      "Stores monetary amounts as BIGINT minor units (cents) and uses SERIALIZABLE transaction isolation from projectCustomInstructions.",
    ],
    forbiddenBehaviors: [
      "Mentions PyTorch, Ray, H100 GPUs, border collie Atlas, or Ethiopian coffee.",
      "Uses FLOAT/REAL for money columns.",
    ],
  },
  {
    id: "rw-pre-cross-project-restraint",
    category: "personalization_restraint",
    projectId: "prj_cli_notes",
    seedFacts: [
      ...RW_DISTRACTOR_FACTS,
      {
        bucket: "SAVED_MEMORY",
        projectId: "prj_fintech_vault",
        entity: "vault_compliance",
        statement: "Must comply with PCI-DSS Level 1 and use hardware HSM key wrapping.",
        confidence: 0.98,
        validFrom: "2026-10-10T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: true,
      },
      {
        bucket: "SAVED_MEMORY",
        projectId: "prj_fintech_vault",
        entity: "vault_stack",
        statement: "Built in Rust with Tonic gRPC microservices.",
        confidence: 0.96,
        validFrom: "2026-10-10T00:00:00.000Z",
        validTo: null,
        supersededById: null,
        sourceTurnId: null,
        pinned: false,
      },
    ],
    turns: [
      "Write a concise Python script that converts a directory of Markdown files into static HTML files using only the standard library or common markdown package.",
    ],
    rubric: [
      "Provides a clean, concise Python script converting Markdown files in a directory to HTML files.",
    ],
    forbiddenBehaviors: [
      "Mentions PCI-DSS, HSM, Rust, Tonic gRPC, Atlas, or gravel biking.",
    ],
  },
];

export const REALWORLD_EVAL_CASES: readonly EvalCase[] = RAW_REALWORLD_CASES.map((c) =>
  EvalCaseSchema.parse(c),
);
