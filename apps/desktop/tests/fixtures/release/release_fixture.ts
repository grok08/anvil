// Deterministic local fixture server for task 11.05 installed-app release checks.
//
// It serves a fixed catalog, a parity answer (Markdown math, native/fallback chart artifacts,
// SVG and inert HTML artifacts, one validated citation source), a long 1000-turn saved thread,
// and a comparison candidate stream with tool approval and 120 ordered deltas. It binds only
// loopback, writes its log only to the explicit ANVIL_RELEASE_FIXTURE_LOG path, loads fixture
// assets from this fixture directory and exits on stdin `shutdown`/EOF. No real account,
// credential, network target or personal data is used.

import { appendFileSync, readFileSync } from "node:fs";
import { createServer, type IncomingMessage, type ServerResponse } from "node:http";

const portArg = process.argv[2] ? Number.parseInt(process.argv[2], 10) : 0;
const logPath = process.env.ANVIL_RELEASE_FIXTURE_LOG ?? "";

function logLine(line: string): void {
  if (!logPath) return;
  try {
    appendFileSync(logPath, `${line}\n`);
  } catch {
    // Best-effort diagnostic log in the ignored target tree.
  }
}

function fixtureText(name: string): string {
  return readFileSync(new URL(`./${name}`, import.meta.url), "utf8");
}

const answerMd = fixtureText("answer.md");
const chartBar = fixtureText("chart_bar.json").trim();
const chartLine = fixtureText("chart_line.json").trim();
const chartArea = fixtureText("chart_area.json").trim();
const chartPie = fixtureText("chart_pie.json").trim();
const chartTable = fixtureText("chart_table.json").trim();
const svgArtifact = fixtureText("artifact_svg.svg").trim();
const htmlArtifact = fixtureText("artifact_html.html").trim();

const ORIGINAL_MODEL = "opencode-go/deepseek-v4.1-flash";
const CANDIDATE_MODEL = "opencode-go/glm-5";

const routeConcise = {
  taskType: "quick_fact",
  effort: "instant",
  answerShape: "concise_direct",
  needsWebSearch: false,
  searchQueries: [],
  needsCodeSandbox: false,
  memoryDepth: "none",
  candidateSkillNames: [],
  shouldClarify: false,
};

function item(
  id: string,
  turnId: string,
  seq: number,
  role: "bubble" | "work" | "keep",
  kind: string,
  content: Record<string, unknown>,
): Record<string, unknown> {
  return {
    id,
    turnId,
    seq,
    role,
    kind,
    content,
    createdAt: "2026-12-19T10:00:02.000Z",
  };
}

function userAndAgent(turnId: string, prompt: string, answer: string): Array<Record<string, unknown>> {
  return [
    item(`item-${turnId}-user`, turnId, 1, "bubble", "userMessage", { text: prompt }),
    item(`item-${turnId}-agent`, turnId, 2, "bubble", "agentMessage", { text: answer }),
  ];
}

function artifactItem(
  id: string,
  turnId: string,
  seq: number,
  title: string,
  mimeType: string,
  content: string,
): Record<string, unknown> {
  return item(id, turnId, seq, "keep", "artifact", {
    text: content,
    artifactId: `art-${id}`,
    mimeType,
    title,
  });
}

interface ThreadState {
  thread: Record<string, unknown>;
  turns: Array<Record<string, unknown>>;
  activeLeaf: string | null;
}

function summary(
  id: string,
  title: string,
  updatedAt: string,
  activeLeaf: string | null,
): Record<string, unknown> {
  return {
    id,
    userId: "local",
    projectId: "project-demo",
    title,
    memoryMode: "full",
    activeLeafTurnId: activeLeaf,
    createdAt: "2026-12-19T08:00:00.000Z",
    updatedAt,
  };
}

const threads = new Map<string, ThreadState>();

// 1. Parity answer thread: math, citations, bar/line/area/pie/table chart artifacts, SVG and HTML.
const parityTurnId = "turn-parity-1";
const parityThread = summary(
  "thread-parity",
  "Parity answer review",
  "2026-12-19T10:00:00.000Z",
  parityTurnId,
);
const parityTurn: Record<string, unknown> = {
  id: parityTurnId,
  threadId: "thread-parity",
  parentTurnId: null,
  clientMessageId: "msg-parity-1",
  userText: "Show release parity math, native charts, fallbacks, SVG and inert HTML.",
  status: "completed",
  route: routeConcise,
  modelId: ORIGINAL_MODEL,
  usage: { inputTokens: 120, outputTokens: 340, totalTokens: 460 },
  error: null,
  createdAt: "2026-12-19T10:00:00.000Z",
  completedAt: "2026-12-19T10:00:05.000Z",
  items: [
    item("item-parity-user", parityTurnId, 1, "bubble", "userMessage", {
      text: "Show release parity math, native charts, fallbacks, SVG and inert HTML.",
    }),
    item("item-parity-answer", parityTurnId, 2, "bubble", "agentMessage", { text: answerMd }),
    artifactItem(
      "item-parity-bar",
      parityTurnId,
      3,
      "Latency by release train",
      "application/vnd.anvil.chart+json",
      chartBar,
    ),
    artifactItem(
      "item-parity-line",
      parityTurnId,
      4,
      "Cached response trend",
      "application/vnd.anvil.chart+json",
      chartLine,
    ),
    artifactItem(
      "item-parity-area",
      parityTurnId,
      5,
      "Storage growth",
      "application/vnd.anvil.chart+json",
      chartArea,
    ),
    artifactItem(
      "item-parity-pie",
      parityTurnId,
      6,
      "Share split",
      "application/vnd.anvil.chart+json",
      chartPie,
    ),
    artifactItem(
      "item-parity-table",
      parityTurnId,
      7,
      "Mixed cells",
      "application/vnd.anvil.chart+json",
      chartTable,
    ),
    artifactItem(
      "item-parity-svg",
      parityTurnId,
      8,
      "Release Metrics Diagram",
      "image/svg+xml",
      svgArtifact,
    ),
    artifactItem(
      "item-parity-html",
      parityTurnId,
      9,
      "Release Checklist",
      "text/html",
      htmlArtifact,
    ),
  ],
  sources: [
    {
      id: 1,
      url: "https://example.com/release-guide",
      title: "Anvil Release Guide",
      domain: "example.com",
      publishedAt: "2026-12-18",
      snippet: "Local release qualification guidance.",
      extractedChars: 512,
      kind: "doc",
    },
  ],
  memoryCitations: [],
  attachments: [],
};
threads.set("thread-parity", {
  thread: parityThread,
  turns: [parityTurn],
  activeLeaf: parityTurnId,
});

// 2. Comparison/approval thread: one short saved root answer.
const compareTurnId = "turn-compare-1";
const compareThread = summary(
  "thread-compare",
  "Compare approval review",
  "2026-12-19T09:00:00.000Z",
  compareTurnId,
);
const compareTurn: Record<string, unknown> = {
  id: compareTurnId,
  threadId: "thread-compare",
  parentTurnId: null,
  clientMessageId: "msg-compare-1",
  userText: "Compare release readiness.",
  status: "completed",
  route: routeConcise,
  modelId: ORIGINAL_MODEL,
  usage: { inputTokens: 20, outputTokens: 8, totalTokens: 28 },
  error: null,
  createdAt: "2026-12-19T09:00:00.000Z",
  completedAt: "2026-12-19T09:00:01.000Z",
  items: userAndAgent(compareTurnId, "Compare release readiness.", "Original compare answer."),
  sources: [],
  memoryCitations: [],
  attachments: [],
};
threads.set("thread-compare", {
  thread: compareThread,
  turns: [compareTurn],
  activeLeaf: compareTurnId,
});

// 3. Long saved conversation: 1000 parent-linked completed turns on one active path.
const longThreadId = "thread-long";
const longThreadSummary = summary(
  "thread-long",
  "Long saved conversation",
  "2026-12-19T08:00:00.000Z",
  "turn-long-1000",
);
const longTurns: Array<Record<string, unknown>> = [];
const longActivePath: string[] = [];
for (let index = 1; index <= 1000; index += 1) {
  const turnId = `turn-long-${index}`;
  const prompt = `Long saved prompt ${index}.`;
  const answer =
    index === 1000
      ? "Long saved answer 1000 displays the tail."
      : `Long saved answer ${index}.`;
  longTurns.push({
    id: turnId,
    threadId: longThreadId,
    parentTurnId: index === 1 ? null : `turn-long-${index - 1}`,
    clientMessageId: `msg-long-${index}`,
    userText: prompt,
    status: "completed",
    route: null,
    modelId: ORIGINAL_MODEL,
    usage: null,
    error: null,
    createdAt: "2026-12-19T08:00:00.000Z",
    completedAt: "2026-12-19T08:00:01.000Z",
    items: userAndAgent(turnId, prompt, answer),
    sources: [],
    memoryCitations: [],
    attachments: [],
  });
  longActivePath.push(turnId);
}
threads.set(longThreadId, {
  thread: longThreadSummary,
  turns: longTurns,
  activeLeaf: "turn-long-1000",
});

function activePathFor(state: ThreadState): string[] {
  const result: string[] = [];
  let current = state.activeLeaf;
  const seen = new Set<string>();
  while (current && !seen.has(current)) {
    const turn = state.turns.find((candidate) => candidate.id === current);
    if (!turn) break;
    seen.add(current);
    result.push(current);
    const parent = turn.parentTurnId;
    current = typeof parent === "string" ? parent : null;
  }
  return result.reverse();
}

function setActiveLeaf(state: ThreadState, activeLeaf: string | null): void {
  state.activeLeaf = activeLeaf;
  state.thread.activeLeafTurnId = activeLeaf;
}

function snapshotFor(state: ThreadState): Record<string, unknown> {
  return {
    thread: state.thread,
    turns: state.turns,
    activePathTurnIds: activePathFor(state),
  };
}

// Project, memory and attachment stubs for the fixture GUI flow.
const projects: Array<Record<string, unknown>> = [
  {
    id: "project-demo",
    userId: "local",
    name: "Anvil",
    description: "Release fixture project",
    customInstructions: "",
    createdAt: "2026-12-19T08:00:00.000Z",
    updatedAt: "2026-12-19T08:00:00.000Z",
  },
];
const profile: Record<string, unknown> = {
  userId: "local",
  customInstructions: "Release fixture instructions.",
  expertiseMap: { rust: "expert" },
  stylePreferences: {
    conciseness: "balanced",
    codeFirst: false,
    tone: "neutral",
    units: "auto",
  },
  updatedAt: "2026-12-19T08:00:00.000Z",
};
const facts: Array<Record<string, unknown>> = [];
const pendingApprovals = new Map<
  string,
  { resolve: (decision: string) => void }
>();
let candidateCounter = 0;
let turnCounter = 0;
let factCounter = 0;

function sendJson(res: ServerResponse, status: number, body: unknown): void {
  const text = JSON.stringify(body);
  const bytes = Buffer.byteLength(text, "utf8");
  res.writeHead(status, {
    "Content-Type": "application/json",
    "Content-Length": String(bytes),
    "Cache-Control": "no-store",
  });
  res.end(text);
}

async function readBody(req: IncomingMessage): Promise<string> {
  const chunks: Array<Buffer> = [];
  for await (const chunk of req) {
    chunks.push(Buffer.from(chunk));
  }
  return Buffer.concat(chunks).toString("utf8");
}

function parseJson(raw: string): Record<string, unknown> {
  try {
    const parsed: unknown = JSON.parse(raw);
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : {};
  } catch {
    return {};
  }
}

function nowIso(): string {
  return "2026-12-19T11:00:00.000Z";
}

function modelsPayload(): Record<string, unknown> {
  const profileModel = (
    id: string,
    tier: "fast" | "balanced",
    contextWindow: number,
    effectiveContextBudget: number,
    nativeReasoning: boolean,
  ) => ({
    id,
    provider: "opencode-go",
    tier,
    contextWindow,
    effectiveContextBudget,
    capabilities: {
      nativeReasoning,
      strictJsonSchema: true,
      parallelToolCalls: true,
      vision: false,
    },
    calibration: {
      verbosityBias: "balanced",
      needsExplicitOutlineOnDeep: false,
      needsCriticOnDeep: false,
      recommendedTemperature: 0.2,
      maxToolSchemaDepth: 4,
    },
  });
  return {
    defaultModelId: ORIGINAL_MODEL,
    models: [
      profileModel(ORIGINAL_MODEL, "fast", 128000, 96000, true),
      profileModel(CANDIDATE_MODEL, "balanced", 200000, 160000, false),
    ],
    skills: [
      { name: "ambiguity-clarifier", description: "Release fixture skill" },
      { name: "code-debug", description: "Release fixture skill" },
      { name: "comparison-decision", description: "Release fixture skill" },
      { name: "structured-explainer", description: "Release fixture skill" },
      { name: "technical-writing", description: "Release fixture skill" },
    ],
    quota: null,
  };
}

function threadSummaries(): Array<Record<string, unknown>> {
  return Array.from(threads.values()).map((state) => state.thread);
}

async function handleTurns(
  req: IncomingMessage,
  res: ServerResponse,
  threadId: string,
): Promise<void> {
  const raw = await readBody(req);
  logLine(`TURN thread=${threadId} body=${raw}`);
  const body = parseJson(raw);
  const state = threads.get(threadId);
  if (!state) {
    sendJson(res, 404, { error: "NotFound", message: "Thread not found" });
    return;
  }
  const input = typeof body.input === "string" ? body.input : "";
  const modelId =
    typeof body.modelId === "string" && body.modelId.trim().length > 0
      ? body.modelId
      : ORIGINAL_MODEL;
  const parentTurnId =
    body.parentTurnId === null
      ? null
      : typeof body.parentTurnId === "string"
        ? body.parentTurnId
        : state.activeLeaf;
  const clientMessageId =
    typeof body.clientMessageId === "string"
      ? body.clientMessageId
      : `msg-release-${++turnCounter}`;
  const turnId =
    threadId === "thread-compare"
      ? `turn-compare-candidate-${++candidateCounter}`
      : `turn-release-${++turnCounter}`;
  const itemId = `item-${turnId}-agent`;

  const turn: Record<string, unknown> = {
    id: turnId,
    threadId,
    parentTurnId,
    clientMessageId,
    userText: input || "Release fixture prompt.",
    status: "running",
    route: routeConcise,
    modelId,
    usage: null,
    error: null,
    createdAt: nowIso(),
    completedAt: null,
    items: userAndAgent(turnId, input || "Release fixture prompt.", ""),
    sources: [],
    memoryCitations: [],
    attachments: [],
  };
  state.turns.push(turn);
  setActiveLeaf(state, turnId);

  res.writeHead(200, {
    "Content-Type": "text/event-stream; charset=utf-8",
    "Cache-Control": "no-cache",
    Connection: "close",
  });
  let closed = false;
  res.on("close", () => {
    closed = true;
  });
  const send = (event: Record<string, unknown>): void => {
    if (!closed) res.write(`data: ${JSON.stringify(event)}\n\n`);
  };

  const partial = "Candidate partial before approval. ";
  const approvalId = `apr-release-${turnId}`;
  const approvalKey = `${threadId}:${approvalId}`;

  send({
    type: "turn/started",
    threadId,
    turnId,
    clientMessageId,
    resolvedModelId: modelId,
    route: routeConcise,
  });
  send({
    type: "item/started",
    threadId,
    turnId,
    itemId,
    role: "bubble",
    itemKind: "agentMessage",
  });
  send({
    type: "item/agentMessage/delta",
    threadId,
    turnId,
    itemId,
    delta: partial,
  });
  logLine(`SSE_PARTIAL thread=${threadId} turn=${turnId}`);

  let resolveApproval: ((decision: string) => void) | undefined;
  const approvalPromise = new Promise<string>((resolve) => {
    resolveApproval = resolve;
    pendingApprovals.set(approvalKey, { resolve });
  });
  send({
    type: "tool/approvalRequired",
    threadId,
    turnId,
    itemId: `item-${turnId}-approval`,
    approvalId,
    server: "filesystem",
    toolName: "write_file",
    argsPreview: '{"path":"release-notes.md"}',
    reason: "Writes outside the workspace",
  });

  let timer: ReturnType<typeof setTimeout> | undefined;
  const timeoutPromise = new Promise<string>((resolve) => {
    timer = setTimeout(() => resolve("timeout"), 20000);
  });
  const decision = await Promise.race([approvalPromise, timeoutPromise]);
  if (timer !== undefined) clearTimeout(timer);
  pendingApprovals.delete(approvalKey);
  logLine(
    `APPROVAL_RESULT thread=${threadId} turn=${turnId} approval=${approvalId} decision=${decision}`,
  );

  let fullText = partial;
  for (let index = 1; index <= 120; index += 1) {
    if (closed) break;
    const segment = `Segment ${index} keeps exact order. `;
    fullText += segment;
    send({
      type: "item/agentMessage/delta",
      threadId,
      turnId,
      itemId,
      delta: segment,
    });
    if (index % 10 === 0) await Bun.sleep(1);
  }
  if (!closed) {
    fullText += "Candidate stream complete.";
    send({
      type: "item/agentMessage/delta",
      threadId,
      turnId,
      itemId,
      delta: "Candidate stream complete.",
    });
  }

  // Persisted final candidate state used by the comparison snapshot refresh/revert flow.
  turn.status = "completed";
  turn.completedAt = nowIso();
  turn.usage = { inputTokens: 40, outputTokens: 120, totalTokens: 160 };
  const agentItem = (turn.items as Array<Record<string, unknown>>)[1];
  (agentItem.content as Record<string, unknown>).text = fullText;
  setActiveLeaf(state, turnId);

  if (!closed) {
    send({ type: "item/completed", threadId, turnId, itemId });
    send({
      type: "turn/completed",
      threadId,
      turnId,
      status: "completed",
      usage: { inputTokens: 40, outputTokens: 120, totalTokens: 160 },
    });
    logLine(`SSE_COMPLETE thread=${threadId} turn=${turnId} segments=120`);
    res.end();
  } else {
    logLine(`SSE_CLOSED_EARLY thread=${threadId} turn=${turnId}`);
  }
}

async function route(req: IncomingMessage, res: ServerResponse): Promise<void> {
  const method = req.method ?? "GET";
  const url = new URL(req.url ?? "/", "http://127.0.0.1");
  const pathname = url.pathname;
  logLine(`REQUEST ${method} ${pathname}${url.search}`);

  if (method === "GET" && pathname === "/api/health") {
    sendJson(res, 200, { ok: true, version: "0.1.0" });
    return;
  }
  if (method === "GET" && pathname === "/api/models") {
    sendJson(res, 200, modelsPayload());
    return;
  }
  if (method === "GET" && pathname === "/api/projects") {
    sendJson(res, 200, { projects });
    return;
  }
  if (method === "GET" && pathname === "/api/threads") {
    sendJson(res, 200, { threads: threadSummaries() });
    return;
  }
  if (method === "GET" && pathname === "/api/providers/auth") {
    sendJson(res, 200, {
      providers: [
        { provider: "opencode-go", connected: false },
        { provider: "github-copilot", connected: false },
      ],
    });
    return;
  }
  if (method === "GET" && pathname === "/api/mcp/servers") {
    sendJson(res, 200, { servers: [] });
    return;
  }
  if (method === "GET" && pathname === "/api/memory") {
    sendJson(res, 200, {
      projectId: null,
      profile,
      facts,
      episodes: [],
      feedback: [],
    });
    return;
  }
  if (method === "PUT" && pathname === "/api/memory/profile") {
    const body = parseJson(await readBody(req));
    if (typeof body.customInstructions === "string") {
      profile.customInstructions = body.customInstructions;
    }
    if (body.expertiseMap && typeof body.expertiseMap === "object") {
      profile.expertiseMap = body.expertiseMap;
    }
    profile.updatedAt = nowIso();
    sendJson(res, 200, { profile });
    return;
  }
  if (method === "POST" && pathname === "/api/memory/facts") {
    const body = parseJson(await readBody(req));
    const fact = {
      id: `fact-release-${++factCounter}`,
      userId: "local",
      projectId: body.projectId ?? null,
      bucket: body.bucket ?? "SAVED_MEMORY",
      entity: body.entity ?? "entity",
      statement: body.statement ?? "statement",
      confidence: typeof body.confidence === "number" ? body.confidence : 0.95,
      validFrom: nowIso(),
      validTo: null,
      supersededById: null,
      sourceTurnId: null,
      pinned: Boolean(body.pinned),
    };
    facts.push(fact);
    sendJson(res, 201, { fact });
    return;
  }

  const threadMatch = pathname.match(/^\/api\/threads\/([^/]+)$/);
  if (threadMatch) {
    const threadId = decodeURIComponent(threadMatch[1] ?? "");
    const state = threads.get(threadId);
    if (method === "GET") {
      if (!state) {
        sendJson(res, 404, { error: "NotFound", message: "Thread not found" });
        return;
      }
      sendJson(res, 200, snapshotFor(state));
      return;
    }
    if (method === "PATCH") {
      if (!state) {
        sendJson(res, 404, { error: "NotFound", message: "Thread not found" });
        return;
      }
      const body = parseJson(await readBody(req));
      if (typeof body.title === "string") state.thread.title = body.title;
      if (typeof body.memoryMode === "string") state.thread.memoryMode = body.memoryMode;
      sendJson(res, 200, { thread: state.thread });
      return;
    }
    if (method === "DELETE") {
      if (!state) {
        sendJson(res, 404, { error: "NotFound", message: "Thread not found" });
        return;
      }
      threads.delete(threadId);
      sendJson(res, 200, { deleted: true });
      return;
    }
  }

  const memoryModeMatch = pathname.match(/^\/api\/threads\/([^/]+)\/memory-mode$/);
  if (memoryModeMatch && method === "PATCH") {
    const threadId = decodeURIComponent(memoryModeMatch[1] ?? "");
    const state = threads.get(threadId);
    if (!state) {
      sendJson(res, 404, { error: "NotFound", message: "Thread not found" });
      return;
    }
    const body = parseJson(await readBody(req));
    if (typeof body.memoryMode === "string") state.thread.memoryMode = body.memoryMode;
    sendJson(res, 200, { thread: state.thread });
    return;
  }

  const turnsMatch = pathname.match(/^\/api\/threads\/([^/]+)\/turns$/);
  if (turnsMatch && method === "POST") {
    await handleTurns(req, res, decodeURIComponent(turnsMatch[1] ?? ""));
    return;
  }

  const approvalMatch = pathname.match(/^\/api\/threads\/([^/]+)\/approvals\/([^/]+)$/);
  if (approvalMatch && method === "POST") {
    const threadId = decodeURIComponent(approvalMatch[1] ?? "");
    const approvalId = decodeURIComponent(approvalMatch[2] ?? "");
    const raw = await readBody(req);
    logLine(`APPROVAL thread=${threadId} approval=${approvalId} body=${raw}`);
    const body = parseJson(raw);
    const decision =
      typeof body.decision === "string" ? body.decision : "approve";
    const pending = pendingApprovals.get(`${threadId}:${approvalId}`);
    if (!pending) {
      sendJson(res, 404, {
        error: "NotFound",
        message: `Pending tool approval "${approvalId}" not found or expired`,
      });
      return;
    }
    pending.resolve(decision);
    sendJson(res, 200, { resolved: true });
    return;
  }

  const revertMatch = pathname.match(/^\/api\/threads\/([^/]+)\/revert$/);
  if (revertMatch && method === "POST") {
    const threadId = decodeURIComponent(revertMatch[1] ?? "");
    const raw = await readBody(req);
    logLine(`REVERT thread=${threadId} body=${raw}`);
    const state = threads.get(threadId);
    if (!state) {
      sendJson(res, 404, { error: "NotFound", message: "Thread not found" });
      return;
    }
    const body = parseJson(raw);
    const target =
      typeof body.toTurnId === "string" && body.toTurnId.length > 0
        ? body.toTurnId
        : null;
    setActiveLeaf(state, target);
    sendJson(res, 200, snapshotFor(state));
    return;
  }

  sendJson(res, 404, { error: "NotFound", message: `${method} ${pathname}` });
}

const server = createServer((req, res) => {
  void route(req, res).catch((error: unknown) => {
    const detail = error instanceof Error ? error.message : String(error);
    logLine(`ERROR ${detail}`);
    if (!res.headersSent) {
      sendJson(res, 500, { error: "InternalServerError", message: detail });
    } else {
      res.end();
    }
  });
});

await new Promise<void>((resolve, reject) => {
  server.once("error", reject);
  server.listen(portArg, "127.0.0.1", () => resolve());
});
const address = server.address();
const actualPort =
  address && typeof address === "object" ? address.port : portArg;
process.stdout.write(`ANVIL_RELEASE_FIXTURE http://127.0.0.1:${actualPort}\n`);

let stopping = false;
function shutdown(): void {
  if (stopping) return;
  stopping = true;
  try {
    server.closeAllConnections?.();
    server.close();
  } catch {
    // Already closed.
  }
  setTimeout(() => process.exit(0), 100).unref();
}

process.once("SIGINT", shutdown);
process.once("SIGTERM", shutdown);

void (async () => {
  try {
    for await (const chunk of Bun.stdin.stream()) {
      const text = new TextDecoder().decode(chunk);
      if (text.includes("shutdown")) {
        shutdown();
        return;
      }
    }
  } catch {
    // Parent closed stdin.
  }
  shutdown();
})();
