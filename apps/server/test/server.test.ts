import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import {
  TurnEngine,
  type ModelStreamChunk,
  type ModelStreamExecutor,
} from "@anvil/engine";
import { createMemoryCurator } from "@anvil/memory";
import { createModelGateway } from "@anvil/models";
import {
  MemoryInspectorSnapshotSchema,
  parseTurnEventLine,
  ThreadSnapshotSchema,
  type TurnEvent,
} from "@anvil/protocol";
import { createBuiltinSkillRegistry } from "@anvil/skills";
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
  let server: ReturnType<typeof Bun.serve>;
  let baseUrl: string;
  let pauseFirstSteerStream = false;

  beforeAll(async () => {
    repo = new DagRepository(":memory:");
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
      const lastUser = req.messages.at(-1)?.content ?? "";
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
});
