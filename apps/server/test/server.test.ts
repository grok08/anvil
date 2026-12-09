import { Database } from "bun:sqlite";
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  TurnEngine,
  type ModelStreamChunk,
  type ModelStreamExecutor,
} from "@anvil/engine";
import { createMemoryCurator } from "@anvil/memory";
import { createModelGateway } from "@anvil/models";
import {
  AttachmentRecordSchema,
  McpServerStatusSchema,
  MemoryInspectorSnapshotSchema,
  ProjectSchema,
  ProviderAuthStatusSchema,
  parseTurnEventLine,
  ThreadSnapshotSchema,
  type TurnEvent,
} from "@anvil/protocol";
import { createBuiltinSkillRegistry } from "@anvil/skills";
import { McpManager } from "@anvil/tools";
import { createAnvilServerApp } from "../src/app.ts";
import { SqliteMemoryStore } from "../src/db/memory-store.ts";
import { DagRepository } from "../src/db/repository.ts";

async function readSseTurnEvents(response: Response): Promise<TurnEvent[]> {
  const text = await response.text();
  const events: TurnEvent[] = [];
  for (const block of text.split(/\r?\n\r?\n/)) {
    const dataLines = block
      .split(/\r?\n/)
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice(5).trim());
    if (dataLines.length > 0) {
      events.push(parseTurnEventLine(dataLines.join("\n")));
    }
  }
  return events;
}

describe("@anvil/server", () => {
  let repo: DagRepository;
  let memoryStore: SqliteMemoryStore;
  let uploadsDir: string;
  let server: ReturnType<typeof Bun.serve>;
  let baseUrl: string;
  let pauseFirstSteerStream = false;
  let lastSeenSystem = "";
  let lastSeenMessages: Parameters<ModelStreamExecutor>[0]["messages"] = [];

  beforeAll(async () => {
    repo = new DagRepository(":memory:");
    uploadsDir = mkdtempSync(join(tmpdir(), "anvil-srv-uploads-"));
    memoryStore = new SqliteMemoryStore(repo);
    const memory = createMemoryCurator({ store: memoryStore });
    const gateway = createModelGateway({
      openCodeGo: {
        apiKey: "test-key",
        baseUrl: "http://127.0.0.1:1",
      },
      env: {},
    });
    const skills = await createBuiltinSkillRegistry();

    const streamExecutor: ModelStreamExecutor = (req) => {
      lastSeenSystem = req.system;
      lastSeenMessages = req.messages;
      const rawContent = req.messages.at(-1)?.content ?? "";
      const lastUser =
        typeof rawContent === "string"
          ? rawContent
          : rawContent
              .filter((p): p is { type: "text"; text: string } => p.type === "text")
              .map((p) => p.text)
              .join("\n");
      const shouldPause = pauseFirstSteerStream && lastUser.includes("SLOW_TURN");
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        if (lastUser.includes("SILENT_TURN")) {
          await Bun.sleep(300);
        }
        yield { type: "reasoning-delta", text: `Thinking about: ${lastUser}` };
        yield { type: "text-delta", text: `Reply(${req.messages.length}): ${lastUser}` };
        if (shouldPause) {
          await new Promise<void>((resolve) => {
            if (req.abortSignal.aborted) {
              resolve();
              return;
            }
            req.abortSignal.addEventListener("abort", () => resolve(), {
              once: true,
            });
          });
        }
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 40,
            outputTokens: 20,
            reasoningTokens: 8,
            cachedInputTokens: 0,
            totalTokens: 60,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway,
      skills,
      memory,
      researcher: {
        providerName: "stub-search",
        async research(req) {
          req.onStage?.("searching", req.queries.join(" | "));
          return {
            sources: [
              {
                source: {
                  id: 1,
                  url: "https://bun.com/blog/bun-v1.4",
                  title: "Bun 1.4 Release",
                  domain: "bun.com",
                  publishedAt: "2026-10-20",
                  snippet: "Bun 1.4 adds isolated installs.",
                  extractedChars: 120,
                  kind: "web",
                },
                markdown: "Bun 1.4 adds isolated installs.",
              },
            ],
            attempts: [
              {
                subsystem: "search",
                target: "stub-search:bun",
                outcome: "succeeded",
                durationMs: 5,
              },
            ],
            evidencePromptBlock: "[1] Bun 1.4 Release — https://bun.com/blog/bun-v1.4",
          };
        },
      },
      streamExecutor,
    });

    const app = createAnvilServerApp({
      repo,
      engine,
      gateway,
      skills,
      memoryStore,
      uploadsDir,
      sseHeartbeatMs: 50,
    });

    server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      fetch: app.fetch,
    });
    baseUrl = `http://127.0.0.1:${server.port}`;
  });

  afterAll(() => {
    server.stop(true);
    repo.close();
    rmSync(uploadsDir, { recursive: true, force: true });
  });

  test("streams SSE TurnEvents, persists SQLite DAG, and supports branch, revert, and fork", async () => {
    const createRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({}),
    });
    expect(createRes.status).toBe(201);
    const { thread } = (await createRes.json()) as { thread: { id: string } };

    // Turn 1
    const turn1Res = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ input: "First question" }),
    });
    expect(turn1Res.status).toBe(200);
    const turn1Events = await readSseTurnEvents(turn1Res);
    const turn1Id = turn1Events[0]!.turnId;
    expect(turn1Events.at(-1)?.type).toBe("turn/completed");

    // Turn 2 (child of Turn 1)
    const turn2Res = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ input: "Follow-up A" }),
    });
    const turn2Events = await readSseTurnEvents(turn2Res);
    const turn2Id = turn2Events[0]!.turnId;

    // Revert to Turn 1 and branch with Follow-up B
    const revertRes = await fetch(`${baseUrl}/api/threads/${thread.id}/revert`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ toTurnId: turn1Id }),
    });
    expect(revertRes.status).toBe(200);
    const revertedSnapshot = ThreadSnapshotSchema.parse(await revertRes.json());
    expect(revertedSnapshot.activePathTurnIds).toEqual([turn1Id]);

    const turn3Res = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ input: "Follow-up B" }),
    });
    const turn3Events = await readSseTurnEvents(turn3Res);
    const turn3Id = turn3Events[0]!.turnId;

    // Inspect DAG snapshot: 3 total turns, active path is [turn1, turn3]
    const snapRes = await fetch(`${baseUrl}/api/threads/${thread.id}`);
    const snapshot = ThreadSnapshotSchema.parse(await snapRes.json());
    expect(snapshot.thread.title).toBe("First question");
    expect(snapshot.turns).toHaveLength(3);
    expect(snapshot.activePathTurnIds).toEqual([turn1Id, turn3Id]);
    const turn2 = snapshot.turns.find((t) => t.id === turn2Id)!;
    const turn3 = snapshot.turns.find((t) => t.id === turn3Id)!;
    expect(turn2.parentTurnId).toBe(turn1Id);
    expect(turn3.parentTurnId).toBe(turn1Id);
    expect(turn3.items.some((i) => i.kind === "reasoningSummary")).toBe(true);
    expect(
      turn3.items.find((i) => i.kind === "agentMessage")?.content.text,
    ).toBe("Reply(3): Follow-up B");

    // Fork into a new thread from Turn 1
    const forkRes = await fetch(`${baseUrl}/api/threads/${thread.id}/fork`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ fromTurnId: turn1Id, title: "Forked branch" }),
    });
    expect(forkRes.status).toBe(201);
    const forked = ThreadSnapshotSchema.parse(await forkRes.json());
    expect(forked.thread.id).not.toBe(thread.id);
    expect(forked.thread.title).toBe("Forked branch");
    expect(forked.turns).toHaveLength(1);
    expect(forked.turns[0]!.userText).toBe("First question");
  });

  test("supports mid-turn steer over HTTP SSE and rejects mismatched expectedTurnId", async () => {
    pauseFirstSteerStream = true;
    const createRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Steer test" }),
    });
    const { thread } = (await createRes.json()) as { thread: { id: string } };

    const slowResponsePromise = fetch(
      `${baseUrl}/api/threads/${thread.id}/turns`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ input: "SLOW_TURN initial prompt" }),
      },
    );

    // Wait briefly so the slow turn is running and registered in SQLite.
    await new Promise((resolve) => setTimeout(resolve, 40));
    const midSnap = ThreadSnapshotSchema.parse(
      await (await fetch(`${baseUrl}/api/threads/${thread.id}`)).json(),
    );
    const runningTurnId = midSnap.thread.activeLeafTurnId!;
    expect(runningTurnId).toBeTruthy();

    // Mismatched expectedTurnId returns 409
    const badSteer = await fetch(`${baseUrl}/api/threads/${thread.id}/steer`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        expectedTurnId: "trn_wrong",
        input: "Course correct",
      }),
    });
    expect(badSteer.status).toBe(409);

    // Valid steer interrupts slow turn and streams continuation
    const steerRes = await fetch(`${baseUrl}/api/threads/${thread.id}/steer`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        expectedTurnId: runningTurnId,
        input: "Use bun:sqlite instead",
      }),
    });
    expect(steerRes.status).toBe(200);
    const steerEvents = await readSseTurnEvents(steerRes);
    const slowEvents = await readSseTurnEvents(await slowResponsePromise);

    const slowCompleted = slowEvents.at(-1);
    expect(slowCompleted?.type).toBe("turn/completed");
    if (slowCompleted?.type === "turn/completed") {
      expect(slowCompleted.status).toBe("interrupted");
    }

    const steerCompleted = steerEvents.at(-1);
    expect(steerCompleted?.type).toBe("turn/completed");
    if (steerCompleted?.type === "turn/completed") {
      expect(steerCompleted.status).toBe("completed");
    }

    const finalSnap = ThreadSnapshotSchema.parse(
      await (await fetch(`${baseUrl}/api/threads/${thread.id}`)).json(),
    );
    expect(finalSnap.turns).toHaveLength(2);
    expect(finalSnap.turns[0]!.status).toBe("interrupted");
    expect(finalSnap.turns[1]!.status).toBe("completed");
    expect(finalSnap.turns[1]!.parentTurnId).toBe(runningTurnId);
    pauseFirstSteerStream = false;
  });

  test("persists source/registered events and webSearch work items into SQLite ThreadSnapshot", async () => {
    const createRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Grounded test" }),
    });
    const { thread } = (await createRes.json()) as { thread: { id: string } };

    const turnRes = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        input: "What is the latest stable Bun 1.4 release as of November 2026?",
        flags: { agenticTools: false },
      }),
    });
    expect(turnRes.status).toBe(200);
    const events = await readSseTurnEvents(turnRes);
    expect(events.some((e) => e.type === "source/registered")).toBe(true);

    const snap = ThreadSnapshotSchema.parse(
      await (await fetch(`${baseUrl}/api/threads/${thread.id}`)).json(),
    );
    expect(snap.turns).toHaveLength(1);
    expect(snap.turns[0]!.sources).toHaveLength(1);
    expect(snap.turns[0]!.sources[0]!.url).toBe("https://bun.com/blog/bun-v1.4");
    expect(snap.turns[0]!.items.some((i) => i.kind === "webSearch")).toBe(true);
  });

  test("sends SSE keep-alive comments during silent turn phases without interrupting the turn", async () => {
    const createRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Heartbeat" }),
    });
    const { thread } = (await createRes.json()) as { thread: { id: string } };
    const turnRes = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ input: "Explain SILENT_TURN please" }),
    });
    const raw = await turnRes.text();
    expect(raw).toContain(": keep-alive");
    const completed = await readSseTurnEvents(new Response(raw));
    expect(completed.at(-1)).toMatchObject({ type: "turn/completed", status: "completed" });
  });

  test("persists Memory Inspector CRUD, supersession timeline, thread memoryMode, and turn memoryCitations", async () => {
    // 1. Update profile
    const profRes = await fetch(`${baseUrl}/api/memory/profile`, {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        customInstructions: "Always use metric units (km, °C).",
        expertiseMap: { typescript: "expert" },
        stylePreferences: { units: "metric", conciseness: "terse" },
      }),
    });
    expect(profRes.status).toBe(200);

    // 2. Create two facts on the same entity -> second supersedes first
    const fact1Res = await fetch(`${baseUrl}/api/memory/facts`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        bucket: "SAVED_MEMORY",
        entity: "primary_editor",
        statement: "Primary code editor is VS Code.",
        confidence: 0.95,
      }),
    });
    expect(fact1Res.status).toBe(201);
    const fact1Body = (await fact1Res.json()) as { fact: { id: string } };

    const fact2Res = await fetch(`${baseUrl}/api/memory/facts`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        bucket: "SAVED_MEMORY",
        entity: "primary_editor",
        statement: "Primary code editor is Zed.",
        confidence: 0.97,
        pinned: true,
      }),
    });
    expect(fact2Res.status).toBe(201);
    const fact2Body = (await fact2Res.json()) as {
      fact: { id: string };
      supersededIds: string[];
    };
    expect(fact2Body.supersededIds).toEqual([fact1Body.fact.id]);

    // 3. Insert an episode directly and verify round-trip + delete
    memoryStore.insertEpisode({
      id: "epi_srv_1",
      userId: "local",
      threadId: "thr_past",
      topicTags: ["sqlite", "anvil"],
      summary: "Discussed SQLite WAL pragmas for Anvil.",
      createdAt: "2026-11-28T00:00:00.000Z",
      embedding: new Float32Array([0.5, 0.5, 0.707]),
    });

    const memSnap = MemoryInspectorSnapshotSchema.parse(
      await (await fetch(`${baseUrl}/api/memory`)).json(),
    );
    expect(memSnap.profile.stylePreferences.units).toBe("metric");
    expect(memSnap.facts).toHaveLength(2);
    expect(memSnap.facts.find((f) => f.id === fact1Body.fact.id)?.supersededById).toBe(
      fact2Body.fact.id,
    );
    expect(memSnap.episodes).toHaveLength(1);

    // 4. Run a turn in full mode -> emits and persists memory/applied
    const threadRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Memory test" }),
    });
    const { thread } = (await threadRes.json()) as { thread: { id: string } };

    const turnRes = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        input: "How do I enable format-on-save in my editor settings?",
      }),
    });
    expect(turnRes.status).toBe(200);
    const events = await readSseTurnEvents(turnRes);
    expect(events.some((e) => e.type === "memory/applied")).toBe(true);

    const threadSnap = ThreadSnapshotSchema.parse(
      await (await fetch(`${baseUrl}/api/threads/${thread.id}`)).json(),
    );
    expect(
      threadSnap.turns[0]!.memoryCitations.some((c) => c.summary.includes("Zed")),
    ).toBe(true);

    // 5. Switch thread to incognito -> suppresses memory/applied
    const modeRes = await fetch(
      `${baseUrl}/api/threads/${thread.id}/memory-mode`,
      {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ memoryMode: "incognito" }),
      },
    );
    expect(modeRes.status).toBe(200);
    const incogTurnRes = await fetch(
      `${baseUrl}/api/threads/${thread.id}/turns`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          input: "How do I enable format-on-save in my editor settings?",
        }),
      },
    );
    const incogEvents = await readSseTurnEvents(incogTurnRes);
    expect(incogEvents.some((e) => e.type === "memory/applied")).toBe(false);

    // 6. Feedback: "creepy" reduces confidence + unpins; "wrong" archives; wait=1 sees background extraction
    const creepyRes = await fetch(`${baseUrl}/api/memory/feedback`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        memoryId: fact2Body.fact.id,
        verdict: "creepy",
      }),
    });
    expect(creepyRes.status).toBe(201);
    const afterCreepy = memoryStore.getFact(fact2Body.fact.id);
    expect(afterCreepy?.pinned).toBe(false);
    expect(afterCreepy?.confidence).toBeLessThan(0.97);

    const fbRes = await fetch(`${baseUrl}/api/memory/feedback`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        memoryId: fact2Body.fact.id,
        verdict: "wrong",
        note: "Outdated",
      }),
    });
    expect(fbRes.status).toBe(201);
    const updatedFact2 = memoryStore.getFact(fact2Body.fact.id);
    expect(updatedFact2?.validTo).toBeTruthy();

    // Background extraction turn in full mode + GET /api/memory?wait=1
    await fetch(`${baseUrl}/api/threads/${thread.id}/memory-mode`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ memoryMode: "full" }),
    });
    const relocateRes = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        input: "Quick update: I relocated from Chicago to Denver last week.",
      }),
    });
    await readSseTurnEvents(relocateRes);
    const afterExtractSnap = MemoryInspectorSnapshotSchema.parse(
      await (await fetch(`${baseUrl}/api/memory?wait=1`)).json(),
    );
    expect(
      afterExtractSnap.facts.some(
        (f) => f.validTo === null && f.statement.includes("Denver"),
      ),
    ).toBe(true);

    const delEpRes = await fetch(`${baseUrl}/api/memory/episodes/epi_srv_1`, {
      method: "DELETE",
    });
    expect(delEpRes.status).toBe(200);
  });

  test("serves GET /api/providers/auth, enforces cross-origin 403 guard, and maps Copilot errors cleanly", async () => {
    const authRes = await fetch(`${baseUrl}/api/providers/auth`);
    expect(authRes.status).toBe(200);
    expect(authRes.headers.get("Cache-Control")).toBe("no-store");
    const authJson = (await authRes.json()) as { providers: unknown };
    const providers = ProviderAuthStatusSchema.array().parse(authJson.providers);
    expect(providers.find((p) => p.provider === "opencode-go")?.connected).toBe(true);
    expect(providers.some((p) => p.provider === "github-copilot")).toBe(true);

    // Cross-origin guard on /api/providers/*
    const crossOriginGet = await fetch(`${baseUrl}/api/providers/auth`, {
      headers: { Origin: "https://evil.example" },
    });
    expect(crossOriginGet.status).toBe(403);

    const crossOriginPost = await fetch(`${baseUrl}/api/providers/github-copilot/device/start`, {
      method: "POST",
      headers: { Origin: "https://evil.example" },
    });
    expect(crossOriginPost.status).toBe(403);

    // Same-origin request is allowed and malformed JSON on poll returns 400 (not 500)
    const badPoll = await fetch(`${baseUrl}/api/providers/github-copilot/device/poll`, {
      method: "POST",
      headers: { Origin: baseUrl, "Content-Type": "application/json" },
      body: "{bad-json",
    });
    expect(badPoll.status).toBe(400);

    // Disconnecting an env-backed token returns 400 instead of 500
    const envGateway = createModelGateway({ env: { GITHUB_COPILOT_TOKEN: "gho_env_token" } });
    const envSkills = await createBuiltinSkillRegistry();
    const envApp = createAnvilServerApp({
      repo,
      engine: new TurnEngine({ gateway: envGateway, skills: envSkills }),
      gateway: envGateway,
      skills: envSkills,
    });
    const envDel = await envApp.request("/api/providers/github-copilot/auth", { method: "DELETE" });
    expect(envDel.status).toBe(400);
  });

  test("passes workbook contents to the model and identifies unreadable files", async () => {
    const threadRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: "{}",
    });
    const { thread } = await threadRes.json() as { thread: { id: string } };
    const form = new FormData();
    const workbook = await Bun.file(new URL("./fixture-workbook.xlsx", import.meta.url)).arrayBuffer();
    form.append("file", new File([workbook], "budget.xlsx", { type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" }));
    const upload = await fetch(`${baseUrl}/api/attachments`, { method: "POST", body: form });
    const attachment = AttachmentRecordSchema.parse((await upload.json() as { attachment: unknown }).attachment);
    const result = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ input: "What is in this file?", attachmentIds: [attachment.id] }),
    });
    expect(result.status).toBe(200);
    await readSseTurnEvents(result);
    expect(lastSeenSystem).toContain("Sheet: Budget");
    expect(lastSeenSystem).toContain("Paper\t42");
    expect(lastSeenSystem).toContain("formula: B2*2; cached result: 84");

    const invalid = new FormData();
    invalid.append("file", new File(["not a workbook"], "broken.xlsx"));
    const invalidUpload = await fetch(`${baseUrl}/api/attachments`, { method: "POST", body: invalid });
    const invalidAttachment = AttachmentRecordSchema.parse((await invalidUpload.json() as { attachment: unknown }).attachment);
    const invalidTurn = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ input: "Read this", attachmentIds: [invalidAttachment.id] }),
    });
    await readSseTurnEvents(invalidTurn);
    expect(lastSeenSystem).toContain("broken.xlsx");
    expect(lastSeenSystem).toContain("contents could not be read");
  });

  test("handles multipart attachment upload, download security headers, >20MB rejection, deletion, turn linking, PDF extraction, and thread hydration", async () => {
    // 1. Create a thread
    const threadRes = await fetch(`${baseUrl}/api/threads`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ title: "Attachments Thread" }),
    });
    expect(threadRes.status).toBe(201);
    const { thread } = (await threadRes.json()) as { thread: { id: string } };

    // 2. Upload CSV with traversal filename -> sanitized basename + kind: "csv"
    const csvBytes = new TextEncoder().encode("item,amount\nalpha,10\nbeta,25\n");
    const csvForm = new FormData();
    csvForm.append("file", new File([csvBytes], "../../sales.csv", { type: "text/csv" }));
    csvForm.append("threadId", thread.id);
    const csvUploadRes = await fetch(`${baseUrl}/api/attachments`, {
      method: "POST",
      body: csvForm,
    });
    expect(csvUploadRes.status).toBe(201);
    const csvJson = (await csvUploadRes.json()) as { attachment: Record<string, unknown> };
    expect(csvJson.attachment.storagePath).toBeUndefined();
    expect(csvJson.attachment.sha256).toBeUndefined();
    const csvAtt = AttachmentRecordSchema.parse(csvJson.attachment);
    expect(csvAtt.filename).toBe("sales.csv");
    expect(csvAtt.kind).toBe("csv");
    expect(csvAtt.sizeBytes).toBe(csvBytes.byteLength);

    // 3. Verify GET /api/attachments/:id headers for non-image (nosniff + sandbox CSP)
    const csvGetRes = await fetch(`${baseUrl}/api/attachments/${csvAtt.id}`);
    expect(csvGetRes.status).toBe(200);
    expect(csvGetRes.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(csvGetRes.headers.get("Content-Security-Policy")).toBe("sandbox");
    expect(csvGetRes.headers.get("Content-Disposition")).toContain("inline");
    expect(await csvGetRes.text()).toBe("item,amount\nalpha,10\nbeta,25\n");

    // 4. Upload PNG image -> kind: "image", GET has nosniff and NO sandbox CSP
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
    const imgForm = new FormData();
    imgForm.append("file", new File([pngBytes], "shot.png", { type: "image/png" }));
    imgForm.append("threadId", thread.id);
    const imgUploadRes = await fetch(`${baseUrl}/api/attachments`, {
      method: "POST",
      body: imgForm,
    });
    expect(imgUploadRes.status).toBe(201);
    const imgAtt = AttachmentRecordSchema.parse(
      ((await imgUploadRes.json()) as { attachment: unknown }).attachment,
    );
    expect(imgAtt.kind).toBe("image");
    const imgGetRes = await fetch(`${baseUrl}/api/attachments/${imgAtt.id}`);
    expect(imgGetRes.status).toBe(200);
    expect(imgGetRes.headers.get("Content-Type")).toBe("image/png");
    expect(imgGetRes.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(imgGetRes.headers.get("Content-Security-Policy")).toBeNull();

    // 5. Upload real minimal PDF -> kind: "pdf"
    const stream = "BT\n/F1 12 Tf\n72 72 Td\n(Server PDF Fact 9876) Tj\nET\n";
    const objs = [
      "1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n",
      "2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n",
      "3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 144] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n",
      `4 0 obj\n<< /Length ${stream.length} >>\nstream\n${stream}endstream\nendobj\n`,
      "5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n",
    ];
    let pdfStr = "%PDF-1.4\n";
    const offsets: number[] = [0];
    for (const o of objs) {
      offsets.push(pdfStr.length);
      pdfStr += o;
    }
    const xrefPos = pdfStr.length;
    pdfStr += `xref\n0 ${offsets.length}\n0000000000 65535 f \n`;
    for (let i = 1; i < offsets.length; i += 1) {
      pdfStr += `${String(offsets[i]).padStart(10, "0")} 00000 n \n`;
    }
    pdfStr += `trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xrefPos}\n%%EOF\n`;

    const pdfForm = new FormData();
    pdfForm.append(
      "file",
      new File([new TextEncoder().encode(pdfStr)], "brief.pdf", { type: "application/pdf" }),
    );
    pdfForm.append("threadId", thread.id);
    const pdfUploadRes = await fetch(`${baseUrl}/api/attachments`, {
      method: "POST",
      body: pdfForm,
    });
    expect(pdfUploadRes.status).toBe(201);
    const pdfAtt = AttachmentRecordSchema.parse(
      ((await pdfUploadRes.json()) as { attachment: unknown }).attachment,
    );
    expect(pdfAtt.kind).toBe("pdf");

    // 6. Reject >20 MB upload with 413 Payload Too Large
    const oversized = new Uint8Array(20 * 1024 * 1024 + 1);
    const bigForm = new FormData();
    bigForm.append("file", new File([oversized], "huge.bin", { type: "application/octet-stream" }));
    const bigRes = await fetch(`${baseUrl}/api/attachments`, {
      method: "POST",
      body: bigForm,
    });
    expect(bigRes.status).toBe(413);

    // 7. Delete unlinked attachment succeeds (200)
    const tempForm = new FormData();
    tempForm.append("file", new File(["hello"], "temp.txt", { type: "text/plain" }));
    const tempRes = await fetch(`${baseUrl}/api/attachments`, { method: "POST", body: tempForm });
    const tempAtt = AttachmentRecordSchema.parse(
      ((await tempRes.json()) as { attachment: unknown }).attachment,
    );
    const delTempRes = await fetch(`${baseUrl}/api/attachments/${tempAtt.id}`, {
      method: "DELETE",
    });
    expect(delTempRes.status).toBe(200);
    expect((await fetch(`${baseUrl}/api/attachments/${tempAtt.id}`)).status).toBe(404);

    // 8. Missing attachmentId returns 400
    const badTurnRes = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        input: "Analyze missing file",
        attachmentIds: ["att_does_not_exist"],
      }),
    });
    expect(badTurnRes.status).toBe(400);

    // 9. Start turn with CSV + PNG + PDF attachments
    const turnRes = await fetch(`${baseUrl}/api/threads/${thread.id}/turns`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        input: "Analyze these attachments",
        attachmentIds: [csvAtt.id, imgAtt.id, pdfAtt.id],
      }),
    });
    expect(turnRes.status).toBe(200);
    const events = await readSseTurnEvents(turnRes);
    const pdfSourceEvent = events.find(
      (e) => e.type === "source/registered" && e.source.kind === "file",
    );
    expect(pdfSourceEvent).toBeDefined();
    expect(lastSeenSystem).toContain("Server PDF Fact 9876");
    expect(lastSeenSystem).toContain("/work/sales.csv");
    const lastContent = lastSeenMessages.at(-1)?.content;
    expect(Array.isArray(lastContent)).toBe(true);
    expect(
      Array.isArray(lastContent) &&
        lastContent.some((part) => part.type === "file" && part.mediaType === "image/png"),
    ).toBe(true);

    // 10. Deleting a linked attachment returns 409 Conflict
    const conflictDelRes = await fetch(`${baseUrl}/api/attachments/${csvAtt.id}`, {
      method: "DELETE",
    });
    expect(conflictDelRes.status).toBe(409);

    // 11. Hydrate GET /api/threads/:threadId and verify TurnRecord.attachments
    const snapRes = await fetch(`${baseUrl}/api/threads/${thread.id}`);
    expect(snapRes.status).toBe(200);
    const snapshot = ThreadSnapshotSchema.parse(await snapRes.json());
    expect(snapshot.turns).toHaveLength(1);
    const turn = snapshot.turns[0]!;
    expect(turn.attachments.map((a) => a.id)).toEqual([csvAtt.id, imgAtt.id, pdfAtt.id]);
    expect(turn.attachments[0]?.turnId).toBe(turn.id);
    expect(turn.sources.some((s) => s.kind === "file" && s.title === "brief.pdf")).toBe(true);
  });
});

describe("@anvil/server MCP & tool approval handshake", () => {
  test("GET/PATCH/POST /api/mcp/*, cross-origin 403 guard, and live SSE approval resolution via POST /api/threads/:threadId/approvals/:approvalId", async () => {
    const dir = mkdtempSync(join(tmpdir(), "anvil-srv-mcp-"));
    const configPath = join(dir, "mcp.json");
    const fixturePath = join(
      import.meta.dir,
      "..",
      "..",
      "..",
      "packages",
      "tools",
      "test",
      "fixtures",
      "mcp-echo-server.ts",
    );
    writeFileSync(
      configPath,
      JSON.stringify({
        servers: {
          notes: {
            transport: "stdio",
            command: process.execPath,
            args: ["run", fixturePath],
            env: { MCP_INITIAL_NOTE: "srv-initial" },
            enabled: true,
            trust: "ask",
          },
        },
      }),
      "utf8",
    );

    const mcp = new McpManager({ configPath });
    await mcp.initialize();
    const mcpRepo = new DagRepository(":memory:");
    const gateway = createModelGateway({
      openCodeGo: { apiKey: "test-key", baseUrl: "http://127.0.0.1:1" },
      env: {},
    });
    const skills = await createBuiltinSkillRegistry();

    const engine = new TurnEngine({
      gateway,
      skills,
      mcp,
      streamExecutor: (req) => {
        async function* chunks(): AsyncIterable<ModelStreamChunk> {
          const writeTool = req.tools?.["mcp__notes__write_note"];
          if (writeTool?.execute) {
            const exec = writeTool.execute as unknown as (
              input: Record<string, unknown>,
              options: {
                toolCallId: string;
                messages: [];
                abortSignal: AbortSignal;
              },
            ) => Promise<unknown>;
            const output = await exec(
              { content: "approved-via-http" },
              {
                toolCallId: "tc_srv_mcp_1",
                messages: [],
                abortSignal: req.abortSignal,
              },
            );
            yield {
              type: "text-delta",
              text: `MCP result: ${JSON.stringify(output)}`,
            };
          } else {
            yield { type: "text-delta", text: "No MCP tool available." };
          }
        }
        return {
          chunks: chunks(),
          async getUsage() {
            return {
              inputTokens: 10,
              outputTokens: 10,
              reasoningTokens: 0,
              cachedInputTokens: 0,
              totalTokens: 20,
            };
          },
        };
      },
    });

    const app = createAnvilServerApp({
      repo: mcpRepo,
      engine,
      gateway,
      skills,
      mcp,
    });
    const srv = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: app.fetch });
    const url = `http://127.0.0.1:${srv.port}`;

    try {
      // 1. Cross-origin guard on /api/mcp/*
      const corsRes = await fetch(`${url}/api/mcp/servers`, {
        headers: { Origin: "https://evil.example" },
      });
      expect(corsRes.status).toBe(403);

      // 2. GET /api/mcp/servers
      const listRes = await fetch(`${url}/api/mcp/servers`);
      expect(listRes.status).toBe(200);
      expect(listRes.headers.get("Cache-Control")).toBe("no-store");
      const listed = McpServerStatusSchema.array().parse(
        ((await listRes.json()) as { servers: unknown }).servers,
      );
      expect(listed).toHaveLength(1);
      expect(listed[0]).toMatchObject({
        name: "notes",
        transport: "stdio",
        enabled: true,
        connected: true,
        trust: "ask",
        toolCount: 2,
      });

      // 3. PATCH unknown server returns 404
      const missingPatchRes = await fetch(`${url}/api/mcp/servers/nonexistent`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ enabled: false }),
      });
      expect(missingPatchRes.status).toBe(404);

      // 4. Start thread and SSE turn that pauses on tool/approvalRequired
      const threadRes = await fetch(`${url}/api/threads`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ title: "MCP Approval Test" }),
      });
      expect(threadRes.status).toBe(201);
      const thread = ((await threadRes.json()) as { thread: { id: string } }).thread;

      const sseRes = await fetch(`${url}/api/threads/${thread.id}/turns`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          input: "Use MCP notes write_note to save approved-via-http",
        }),
      });
      expect(sseRes.status).toBe(200);
      expect(sseRes.body).not.toBeNull();

      const reader = sseRes.body!.getReader();
      const decoder = new TextDecoder();
      let buffer = "";
      const seenEvents: TurnEvent[] = [];
      let approvedSubmitted = false;

      while (true) {
        const { value, done } = await reader.read();
        if (done) break;
        buffer += decoder.decode(value, { stream: true });
        const blocks = buffer.split(/\r?\n\r?\n/);
        buffer = blocks.pop() ?? "";
        for (const block of blocks) {
          const dataLines = block
            .split(/\r?\n/)
            .filter((line) => line.startsWith("data:"))
            .map((line) => line.slice(5).trim());
          if (dataLines.length === 0) continue;
          const ev = parseTurnEventLine(dataLines.join("\n"));
          seenEvents.push(ev);
          if (ev.type === "tool/approvalRequired" && !approvedSubmitted) {
            approvedSubmitted = true;
            const approveRes = await fetch(
              `${url}/api/threads/${thread.id}/approvals/${ev.approvalId}`,
              {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ decision: "approve" }),
              },
            );
            expect(approveRes.status).toBe(200);
            expect(await approveRes.json()).toEqual({ resolved: true });

            // Resolving an already-consumed approval returns 404
            const duplicateRes = await fetch(
              `${url}/api/threads/${thread.id}/approvals/${ev.approvalId}`,
              {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ decision: "approve" }),
              },
            );
            expect(duplicateRes.status).toBe(404);
          }
        }
      }

      expect(seenEvents.some((e) => e.type === "tool/approvalRequired")).toBe(true);
      expect(
        seenEvents.some(
          (e) => e.type === "tool/approvalResolved" && e.decision === "approve",
        ),
      ).toBe(true);
      const completed = seenEvents.find((e) => e.type === "turn/completed");
      expect(completed?.type === "turn/completed" && completed.status).toBe("completed");
      const noteValue = await mcp.callTool({
        server: "notes",
        toolName: "read_note",
        args: {},
      });
      expect(noteValue.text).toBe("approved-via-http");
    } finally {
      srv.stop(true);
      mcpRepo.close();
      await mcp.closeAll();
      rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 25 });
    }
  }, 30_000);

  test("projects CRUD, scoped memory isolation, thread reassignment, and legacy SQLite migration", async () => {
    // 1. Legacy SQLite migration check: DB created without projects table or project_id columns
    const dir = mkdtempSync(join(tmpdir(), "anvil-srv-legacy-"));
    const dbFile = join(dir, "legacy.sqlite");
    const legacyDb = new Database(dbFile, { create: true });
    legacyDb.exec(`
      CREATE TABLE threads (
        id TEXT PRIMARY KEY,
        user_id TEXT NOT NULL DEFAULT 'local',
        title TEXT NOT NULL,
        memory_mode TEXT NOT NULL DEFAULT 'full',
        active_leaf_turn_id TEXT,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
      );
      CREATE TABLE temporal_facts (
        id TEXT PRIMARY KEY,
        user_id TEXT NOT NULL DEFAULT 'local',
        bucket TEXT NOT NULL,
        entity TEXT NOT NULL,
        statement TEXT NOT NULL,
        confidence REAL NOT NULL,
        valid_from TEXT NOT NULL,
        valid_to TEXT,
        superseded_by_id TEXT,
        source_turn_id TEXT,
        pinned INTEGER NOT NULL DEFAULT 0
      );
      CREATE TABLE episodic_summaries (
        id TEXT PRIMARY KEY,
        user_id TEXT NOT NULL DEFAULT 'local',
        thread_id TEXT NOT NULL,
        topic_tags_json TEXT NOT NULL DEFAULT '[]',
        summary TEXT NOT NULL,
        created_at TEXT NOT NULL,
        embedding_blob BLOB NOT NULL
      );
      INSERT INTO threads (id, user_id, title, memory_mode, active_leaf_turn_id, created_at, updated_at)
      VALUES ('thr_legacy', 'local', 'Legacy Chat', 'full', NULL, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
      INSERT INTO temporal_facts (id, user_id, bucket, entity, statement, confidence, valid_from, valid_to, superseded_by_id, source_turn_id, pinned)
      VALUES ('mem_legacy', 'local', 'SAVED_MEMORY', 'legacy_os', 'Uses Linux.', 0.95, '2026-01-01T00:00:00.000Z', NULL, NULL, NULL, 0);
    `);
    legacyDb.close();

    const migratedRepo = new DagRepository(dbFile);
    try {
      const legacyThread = migratedRepo.getThread("thr_legacy");
      expect(legacyThread?.projectId).toBeNull();
      const migratedStore = new SqliteMemoryStore(migratedRepo);
      expect(migratedStore.listFacts("local", { projectId: null }).map((f) => f.id)).toEqual([
        "mem_legacy",
      ]);

      const gateway = createModelGateway({
        openCodeGo: { apiKey: "test-key", baseUrl: "http://127.0.0.1:1" },
        env: {},
      });
      const skills = await createBuiltinSkillRegistry();
      let seenSystem = "";
      const memory = createMemoryCurator({ store: migratedStore });
      const engine = new TurnEngine({
        gateway,
        skills,
        memory,
        streamExecutor: (req) => {
          seenSystem = req.system;
          async function* chunks(): AsyncIterable<ModelStreamChunk> {
            yield { type: "text-delta", text: "Scoped response." };
          }
          return {
            chunks: chunks(),
            async getUsage() {
              return {
                inputTokens: 10,
                outputTokens: 5,
                reasoningTokens: 0,
                cachedInputTokens: 0,
                totalTokens: 15,
              };
            },
          };
        },
      });
      const app = createAnvilServerApp({
        repo: migratedRepo,
        engine,
        gateway,
        skills,
        memoryStore: migratedStore,
      });
      const srv = Bun.serve({ port: 0, hostname: "127.0.0.1", fetch: app.fetch });
      const url = `http://127.0.0.1:${srv.port}`;

      try {
        // 2. Project CRUD
        const p1Res = await fetch(`${url}/api/projects`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            name: "Alpha Payments",
            description: "Core ledger service",
            customInstructions: "Use PostgreSQL integer cents for Alpha Payments.",
          }),
        });
        expect(p1Res.status).toBe(201);
        const p1 = ProjectSchema.parse(((await p1Res.json()) as { project: unknown }).project);

        const p2Res = await fetch(`${url}/api/projects`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            name: "Beta ML",
            customInstructions: "Use PyTorch tensors for Beta ML.",
          }),
        });
        expect(p2Res.status).toBe(201);
        const p2 = ProjectSchema.parse(((await p2Res.json()) as { project: unknown }).project);

        const listProjectsRes = await fetch(`${url}/api/projects`);
        expect(listProjectsRes.status).toBe(200);
        const listedProjects = ((await listProjectsRes.json()) as { projects: unknown[] }).projects;
        expect(listedProjects).toHaveLength(2);

        const patchRes = await fetch(`${url}/api/projects/${p1.id}`, {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ description: "Updated ledger description" }),
        });
        expect(patchRes.status).toBe(200);
        expect(((await patchRes.json()) as { project: { description: string } }).project.description).toBe(
          "Updated ledger description",
        );

        expect((await fetch(`${url}/api/projects/prj_missing`, {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ name: "X" }),
        })).status).toBe(404);

        // 3. Seed global + project A + project B facts with same entity key
        await fetch(`${url}/api/memory/facts`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            bucket: "SAVED_MEMORY",
            projectId: p1.id,
            entity: "runtime_stack",
            statement: "Alpha Payments uses Go 1.23 and PostgreSQL.",
          }),
        });
        await fetch(`${url}/api/memory/facts`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({
            bucket: "SAVED_MEMORY",
            projectId: p2.id,
            entity: "runtime_stack",
            statement: "Beta ML uses Python and PyTorch CUDA.",
          }),
        });

        // GET /api/memory?projectId=p1 returns global + p1 ONLY (never p2)
        const memP1 = MemoryInspectorSnapshotSchema.parse(
          await (await fetch(`${url}/api/memory?projectId=${p1.id}`)).json(),
        );
        expect(memP1.projectId).toBe(p1.id);
        expect(memP1.facts.some((f) => f.id === "mem_legacy")).toBe(true);
        expect(memP1.facts.some((f) => f.statement.includes("Go 1.23"))).toBe(true);
        expect(memP1.facts.some((f) => f.statement.includes("PyTorch"))).toBe(false);

        // 4. Create thread in p1 and verify turn receives p1 customInstructions + p1 facts, never p2
        const thrP1Res = await fetch(`${url}/api/threads`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ title: "Alpha Turn", projectId: p1.id }),
        });
        expect(thrP1Res.status).toBe(201);
        const thrP1 = ((await thrP1Res.json()) as { thread: { id: string; projectId: string | null } }).thread;
        expect(thrP1.projectId).toBe(p1.id);

        const turnP1Res = await fetch(`${url}/api/threads/${thrP1.id}/turns`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ input: "What is my runtime_stack and database setup?" }),
        });
        await readSseTurnEvents(turnP1Res);
        expect(seenSystem).toContain("Use PostgreSQL integer cents for Alpha Payments.");
        expect(seenSystem).toContain("Alpha Payments uses Go 1.23 and PostgreSQL.");
        expect(seenSystem).not.toContain("PyTorch");

        // 5. Global thread (thr_legacy) receives ONLY global facts
        const turnGlobalRes = await fetch(`${url}/api/threads/thr_legacy/turns`, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ input: "What is my legacy_os and runtime_stack?" }),
        });
        await readSseTurnEvents(turnGlobalRes);
        expect(seenSystem).toContain("Uses Linux.");
        expect(seenSystem).not.toContain("Alpha Payments");
        expect(seenSystem).not.toContain("PyTorch");

        // 6. PATCH thread to move into p2, then DELETE p2 -> thread preserved with projectId: null
        const moveRes = await fetch(`${url}/api/threads/thr_legacy`, {
          method: "PATCH",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ projectId: p2.id }),
        });
        expect(moveRes.status).toBe(200);
        expect(((await moveRes.json()) as { thread: { projectId: string | null } }).thread.projectId).toBe(p2.id);

        const delP2Res = await fetch(`${url}/api/projects/${p2.id}`, {
          method: "DELETE",
        });
        expect(delP2Res.status).toBe(200);
        expect(await delP2Res.json()).toEqual({ deleted: true });

        const snapAfterDelete = ThreadSnapshotSchema.parse(
          await (await fetch(`${url}/api/threads/thr_legacy`)).json(),
        );
        expect(snapAfterDelete.thread.projectId).toBeNull();
      } finally {
        srv.stop(true);
      }
    } finally {
      migratedRepo.close();
      try {
        rmSync(dir, { recursive: true, force: true, maxRetries: 10, retryDelay: 50 });
      } catch {
        // Windows SQLite WAL handle may linger briefly after close
      }
    }
  });
});
