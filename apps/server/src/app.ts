import { existsSync } from "node:fs";
import { extname, join, resolve } from "node:path";
import {
  ActiveTurnError,
  SteerConflictError,
  TurnEngine,
  type TurnExecutionHandle,
} from "@anvil/engine";
import type { MemoryStore } from "@anvil/memory";
import { DEFAULT_CHAT_MODEL, type ModelGateway } from "@anvil/models";
import {
  CreateMemoryFeedbackRequestSchema,
  CreateTemporalFactRequestSchema,
  CreateThreadRequestSchema,
  ForkThreadRequestSchema,
  InterruptTurnRequestSchema,
  MemoryInspectorSnapshotSchema,
  RevertThreadRequestSchema,
  serializeTurnEvent,
  StartTurnRequestSchema,
  SteerTurnRequestSchema,
  UpdateTemporalFactRequestSchema,
  UpdateThreadMemoryModeRequestSchema,
  UpdateUserProfileRequestSchema,
  type ProviderQuotaSummary,
  type TurnEvent,
  type TurnItemContent,
} from "@anvil/protocol";
import type { SkillRegistry } from "@anvil/skills";
import { Hono, type Context } from "hono";
import { cors } from "hono/cors";
import { streamSSE } from "hono/streaming";
import { ZodError } from "zod";
import { SqliteMemoryStore } from "./db/memory-store.ts";
import type { DagRepository } from "./db/repository.ts";

export interface AnvilServerOptions {
  repo: DagRepository;
  engine: TurnEngine;
  gateway: ModelGateway;
  skills: SkillRegistry;
  memoryStore?: MemoryStore;
  defaultModelId?: string;
  staticDir?: string;
  /** SSE keep-alive comment interval while a turn streams (default 5000 ms). */
  sseHeartbeatMs?: number;
}

const MIME_BY_EXT: Record<string, string> = {
  ".html": "text/html; charset=utf-8",
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".json": "application/json; charset=utf-8",
  ".woff2": "font/woff2",
  ".ico": "image/x-icon",
};

function persistAndStreamTurn(
  repo: DagRepository,
  handle: TurnExecutionHandle,
  onEvent?: (event: TurnEvent) => Promise<void>,
  onCompleted?: (result: Awaited<TurnExecutionHandle["done"]>) => void,
): Promise<void> {
  return (async () => {
    let seq = 0;
    const itemBuffers = new Map<string, TurnItemContent>();

    const flushItem = (itemId: string): void => {
      const content = itemBuffers.get(itemId);
      if (content) {
        repo.updateTurnItemContent(itemId, content);
      }
    };

    for await (const event of handle.events) {
      switch (event.type) {
        case "turn/started":
          repo.updateTurnRoute(event.turnId, event.route);
          break;
        case "item/started": {
          const initial: TurnItemContent = { text: "" };
          itemBuffers.set(event.itemId, initial);
          repo.insertTurnItem({
            id: event.itemId,
            turnId: event.turnId,
            seq: seq++,
            role: event.role,
            kind: event.itemKind,
            content: initial,
          });
          break;
        }
        case "item/reasoningSummary/delta": {
          const buf = itemBuffers.get(event.itemId) ?? { text: "" };
          buf.text += event.delta;
          buf.summaryIndex = event.summaryIndex;
          itemBuffers.set(event.itemId, buf);
          break;
        }
        case "item/agentMessage/delta":
        case "item/toolOutput/delta": {
          const buf = itemBuffers.get(event.itemId) ?? { text: "" };
          buf.text += event.delta;
          itemBuffers.set(event.itemId, buf);
          break;
        }
        case "item/agentMessage/replace": {
          const buf = itemBuffers.get(event.itemId) ?? { text: "" };
          buf.text = event.text;
          itemBuffers.set(event.itemId, buf);
          break;
        }
        case "item/artifact/delta": {
          const buf = itemBuffers.get(event.itemId) ?? { text: "" };
          buf.text += event.delta;
          buf.artifactId = event.artifactId;
          buf.mimeType = event.mimeType;
          buf.title = event.title;
          itemBuffers.set(event.itemId, buf);
          break;
        }
        case "item/completed":
          flushItem(event.itemId);
          break;
        case "source/registered":
          repo.insertTurnSource(event.turnId, event.source);
          break;
        case "memory/applied":
          repo.insertTurnMemoryCitations(event.turnId, event.citations);
          break;
        case "turn/completed":
          for (const itemId of itemBuffers.keys()) {
            flushItem(itemId);
          }
          repo.completeTurn({
            turnId: event.turnId,
            threadId: event.threadId,
            status: event.status,
            usage: event.usage,
            error: event.error,
          });
          break;
        default:
          break;
      }

      if (onEvent) {
        await onEvent(event);
      }
    }

    const result = await handle.done;
    onCompleted?.(result);
  })();
}

export function createAnvilServerApp(options: AnvilServerOptions): Hono {
  const { repo, engine, gateway, skills } = options;
  const memoryStore = options.memoryStore ?? new SqliteMemoryStore(repo);
  const defaultModelId = options.defaultModelId ?? DEFAULT_CHAT_MODEL;
  const app = new Hono();
  const threadPassiveContextHash = new Map<string, string>();
  const pendingExtractionsByUser = new Map<string, Set<Promise<unknown>>>();

  const trackExtraction = (userId: string, promise: Promise<unknown>): void => {
    let set = pendingExtractionsByUser.get(userId);
    if (!set) {
      set = new Set();
      pendingExtractionsByUser.set(userId, set);
    }
    set.add(promise);
    void promise.finally(() => {
      set?.delete(promise);
      if (set && set.size === 0) {
        pendingExtractionsByUser.delete(userId);
      }
    });
  };

  // Silent phases (sandbox codegen/execution, critic) can exceed idle-connection
  // limits; a dropped socket would trigger onAbort and interrupt the turn.
  const SSE_HEARTBEAT_MS = options.sseHeartbeatMs ?? 5_000;
  const streamTurnEvents = (
    c: Context,
    threadId: string,
    userId: string,
    handle: TurnExecutionHandle,
  ) =>
    streamSSE(c, async (stream) => {
      let clientDisconnected = false;
      stream.onAbort(() => {
        clientDisconnected = true;
        void engine.interruptTurn(threadId, handle.turnId);
      });
      const heartbeat = setInterval(() => {
        if (!clientDisconnected) {
          void stream.write(": keep-alive\n\n").catch(() => undefined);
        }
      }, SSE_HEARTBEAT_MS);

      try {
        await persistAndStreamTurn(
          repo,
          handle,
          async (event) => {
            if (clientDisconnected) {
              return;
            }
            await stream.writeSSE({
              event: "turn-event",
              data: serializeTurnEvent(event),
            });
          },
          (result) => {
            if (result.passiveContextHash) {
              threadPassiveContextHash.set(threadId, result.passiveContextHash);
            }
            if (result.memoryExtractionPromise) {
              trackExtraction(userId, result.memoryExtractionPromise);
            }
          },
        );
      } finally {
        clearInterval(heartbeat);
      }
    });

  app.use(
    "/api/*",
    cors({
      origin: "*",
      allowMethods: ["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"],
      allowHeaders: ["Content-Type"],
    }),
  );

  app.onError((err, c) => {
    if (err instanceof ZodError) {
      return c.json(
        {
          error: "ValidationError",
          message: err.issues.map((i) => `${i.path.join(".")}: ${i.message}`).join("; "),
        },
        400,
      );
    }
    if (err instanceof SteerConflictError || err instanceof ActiveTurnError) {
      return c.json({ error: err.name, message: err.message }, 409);
    }
    return c.json(
      {
        error: "InternalServerError",
        message: err instanceof Error ? err.message : String(err),
      },
      500,
    );
  });

  app.get("/api/health", (c) => {
    return c.json({ ok: true, version: "0.1.0" });
  });

  app.get("/api/models", async (c) => {
    let quota: ProviderQuotaSummary | null = null;
    const openCodeGo = gateway.getOpenCodeGo();
    if (openCodeGo && c.req.query("includeQuota") !== "false") {
      try {
        const usage = await openCodeGo.getProviderUsage();
        quota = {
          provider: "opencode-go",
          rolling: usage.rolling,
          weekly: usage.weekly,
          monthly: usage.monthly,
        };
      } catch {
        quota = null;
      }
    }

    return c.json({
      defaultModelId,
      models: gateway.registry.list(),
      skills: skills.listSummaries(),
      quota,
    });
  });

  app.get("/api/threads", (c) => {
    return c.json({ threads: repo.listThreads() });
  });

  app.post("/api/threads", async (c) => {
    const rawBody = await c.req.text();
    const parsed = CreateThreadRequestSchema.parse(
      rawBody.trim() ? JSON.parse(rawBody) : {},
    );
    const thread = repo.createThread({
      title: parsed.title,
      memoryMode: parsed.memoryMode,
    });
    return c.json({ thread }, 201);
  });

  app.get("/api/threads/:threadId", (c) => {
    const snapshot = repo.getThreadSnapshot(c.req.param("threadId"));
    if (!snapshot) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }
    return c.json(snapshot);
  });

  app.delete("/api/threads/:threadId", async (c) => {
    const threadId = c.req.param("threadId");
    await engine.interruptTurn(threadId);
    const deleted = repo.deleteThread(threadId);
    if (!deleted) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }
    return c.json({ deleted: true });
  });

  app.post("/api/threads/:threadId/turns", async (c) => {
    const threadId = c.req.param("threadId");
    const thread = repo.getThread(threadId);
    if (!thread) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }

    const body = StartTurnRequestSchema.parse(await c.req.json());
    const parentTurnId =
      body.parentTurnId !== undefined
        ? body.parentTurnId
        : thread.activeLeafTurnId;

    if (parentTurnId !== null) {
      const snapshot = repo.getThreadSnapshot(threadId);
      if (!snapshot?.turns.some((t) => t.id === parentTurnId)) {
        return c.json(
          {
            error: "InvalidParentTurn",
            message: `Parent turn "${parentTurnId}" does not exist on thread "${threadId}"`,
          },
          400,
        );
      }
    }

    const history = repo.getHistoryUpToTurn(threadId, parentTurnId);
    const modelId = body.modelId ?? defaultModelId;
    const handle = engine.runTurn({
      threadId,
      userId: thread.userId,
      memoryMode: thread.memoryMode,
      lastPassiveContextHash: threadPassiveContextHash.get(threadId),
      clientMessageId: body.clientMessageId,
      input: body.input,
      history,
      modelId,
      flags: body.flags,
    });

    repo.updateThreadTitleIfDefault(threadId, body.input);
    repo.createTurn({
      id: handle.turnId,
      threadId,
      parentTurnId,
      clientMessageId: handle.clientMessageId,
      userText: body.input,
      modelId,
    });

    return streamTurnEvents(c, threadId, thread.userId, handle);
  });

  app.post("/api/threads/:threadId/steer", async (c) => {
    const threadId = c.req.param("threadId");
    const thread = repo.getThread(threadId);
    if (!thread) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }

    const body = SteerTurnRequestSchema.parse(await c.req.json());
    const modelId = body.modelId ?? defaultModelId;

    const handle = await engine.steerTurn({
      threadId,
      userId: thread.userId,
      memoryMode: thread.memoryMode,
      lastPassiveContextHash: threadPassiveContextHash.get(threadId),
      expectedTurnId: body.expectedTurnId,
      clientMessageId: body.clientMessageId,
      input: body.input,
      modelId,
      flags: body.flags,
    });

    repo.createTurn({
      id: handle.turnId,
      threadId,
      parentTurnId: body.expectedTurnId,
      clientMessageId: handle.clientMessageId,
      userText: body.input,
      modelId,
    });

    return streamTurnEvents(c, threadId, thread.userId, handle);
  });

  app.post("/api/threads/:threadId/interrupt", async (c) => {
    const threadId = c.req.param("threadId");
    const rawBody = await c.req.text();
    const parsed = InterruptTurnRequestSchema.parse(
      rawBody.trim() ? JSON.parse(rawBody) : {},
    );
    const interrupted = await engine.interruptTurn(threadId, parsed.turnId);
    return c.json({ interrupted });
  });

  app.post("/api/threads/:threadId/revert", async (c) => {
    const threadId = c.req.param("threadId");
    const body = RevertThreadRequestSchema.parse(await c.req.json());
    await engine.interruptTurn(threadId);
    try {
      const snapshot = repo.revertThread(threadId, body.toTurnId);
      if (!snapshot) {
        return c.json({ error: "NotFound", message: "Thread not found" }, 404);
      }
      return c.json(snapshot);
    } catch (error) {
      return c.json(
        {
          error: "InvalidTurn",
          message: error instanceof Error ? error.message : String(error),
        },
        400,
      );
    }
  });

  app.post("/api/threads/:threadId/fork", async (c) => {
    const threadId = c.req.param("threadId");
    const body = ForkThreadRequestSchema.parse(await c.req.json());
    try {
      const snapshot = repo.forkThread(threadId, body.fromTurnId, body.title);
      if (!snapshot) {
        return c.json({ error: "NotFound", message: "Thread not found" }, 404);
      }
      return c.json(snapshot, 201);
    } catch (error) {
      return c.json(
        {
          error: "InvalidTurn",
          message: error instanceof Error ? error.message : String(error),
        },
        400,
      );
    }
  });

  app.patch("/api/threads/:threadId/memory-mode", async (c) => {
    const threadId = c.req.param("threadId");
    const body = UpdateThreadMemoryModeRequestSchema.parse(await c.req.json());
    const updated = repo.updateThreadMemoryMode(threadId, body.memoryMode);
    if (!updated) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }
    return c.json({ thread: updated });
  });

  app.get("/api/memory", async (c) => {
    const userId = c.req.query("userId")?.trim() || "local";
    const waitParam = c.req.query("wait");
    if (waitParam === "1" || waitParam === "true") {
      const pending = pendingExtractionsByUser.get(userId);
      if (pending && pending.size > 0) {
        let timer: ReturnType<typeof setTimeout> | undefined;
        try {
          await Promise.race([
            Promise.allSettled(Array.from(pending)),
            new Promise<void>((resolveWait) => {
              timer = setTimeout(resolveWait, 10_000);
            }),
          ]);
        } finally {
          if (timer !== undefined) {
            clearTimeout(timer);
          }
        }
      }
    }

    const [profile, facts, episodes, feedback] = await Promise.all([
      memoryStore.getUserProfile(userId),
      memoryStore.listFacts(userId),
      memoryStore.listEpisodes(userId),
      memoryStore.listFeedback(userId),
    ]);

    const snapshot = MemoryInspectorSnapshotSchema.parse({
      profile,
      facts,
      episodes: episodes.map(({ embedding: _embedding, ...meta }) => meta),
      feedback,
    });
    return c.json(snapshot);
  });

  app.put("/api/memory/profile", async (c) => {
    const userId = c.req.query("userId")?.trim() || "local";
    const body = UpdateUserProfileRequestSchema.parse(await c.req.json());
    const current = await memoryStore.getUserProfile(userId);
    const updated = await memoryStore.upsertUserProfile({
      userId,
      customInstructions: body.customInstructions ?? current.customInstructions,
      expertiseMap: body.expertiseMap ?? current.expertiseMap,
      stylePreferences: {
        ...current.stylePreferences,
        ...(body.stylePreferences ?? {}),
      },
      updatedAt: new Date().toISOString(),
    });
    return c.json({ profile: updated });
  });

  app.post("/api/memory/facts", async (c) => {
    const userId = c.req.query("userId")?.trim() || "local";
    const body = CreateTemporalFactRequestSchema.parse(await c.req.json());
    const result = await memoryStore.upsertFactWithSupersession({
      userId,
      bucket: body.bucket,
      entity: body.entity,
      statement: body.statement,
      confidence: body.confidence,
      pinned: body.pinned,
    });
    return c.json(result, 201);
  });

  app.patch("/api/memory/facts/:factId", async (c) => {
    const factId = c.req.param("factId");
    const body = UpdateTemporalFactRequestSchema.parse(await c.req.json());
    const updated = await memoryStore.updateFact(factId, {
      bucket: body.bucket,
      entity: body.entity,
      statement: body.statement,
      confidence: body.confidence,
      pinned: body.pinned,
      validTo:
        body.archived === true
          ? new Date().toISOString()
          : body.archived === false
            ? null
            : undefined,
    });
    if (!updated) {
      return c.json({ error: "NotFound", message: "Memory fact not found" }, 404);
    }
    return c.json({ fact: updated });
  });

  app.delete("/api/memory/facts/:factId", async (c) => {
    const factId = c.req.param("factId");
    const deleted = await memoryStore.deleteFact(factId);
    if (!deleted) {
      return c.json({ error: "NotFound", message: "Memory fact not found" }, 404);
    }
    return c.json({ deleted: true });
  });

  app.delete("/api/memory/episodes/:episodeId", async (c) => {
    const episodeId = c.req.param("episodeId");
    const deleted = await memoryStore.deleteEpisode(episodeId);
    if (!deleted) {
      return c.json({ error: "NotFound", message: "Episode not found" }, 404);
    }
    return c.json({ deleted: true });
  });

  app.post("/api/memory/feedback", async (c) => {
    const userId = c.req.query("userId")?.trim() || "local";
    const body = CreateMemoryFeedbackRequestSchema.parse(await c.req.json());
    const feedback = await memoryStore.recordFeedback({
      userId,
      memoryId: body.memoryId,
      turnId: body.turnId ?? null,
      verdict: body.verdict,
      note: body.note ?? null,
    });

    if (body.verdict === "wrong") {
      const fact = await memoryStore.getFact(body.memoryId);
      if (fact && fact.validTo === null) {
        await memoryStore.updateFact(fact.id, {
          validTo: new Date().toISOString(),
          pinned: false,
        });
      }
    } else if (body.verdict === "creepy") {
      const fact = await memoryStore.getFact(body.memoryId);
      if (fact) {
        await memoryStore.updateFact(fact.id, {
          confidence: Math.max(0.5, Math.round((fact.confidence - 0.15) * 100) / 100),
          pinned: false,
        });
      }
    }

    return c.json({ feedback }, 201);
  });

  if (options.staticDir && existsSync(options.staticDir)) {
    const rootDir = resolve(options.staticDir);
    app.get("*", async (c) => {
      const reqPath = c.req.path === "/" ? "/index.html" : c.req.path;
      const safeRel = reqPath.replace(/^\/+/, "");
      const candidate = resolve(rootDir, safeRel);
      const target =
        candidate.startsWith(rootDir) && existsSync(candidate)
          ? candidate
          : join(rootDir, "index.html");
      const file = Bun.file(target);
      if (!(await file.exists())) {
        return c.text("Not Found", 404);
      }
      const contentType =
        MIME_BY_EXT[extname(target)] ?? "application/octet-stream";
      return new Response(file, {
        headers: { "Content-Type": contentType },
      });
    });
  }

  return app;
}
