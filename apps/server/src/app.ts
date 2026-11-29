import { existsSync } from "node:fs";
import { extname, join, resolve } from "node:path";
import {
  ActiveTurnError,
  SteerConflictError,
  TurnEngine,
  type TurnExecutionHandle,
} from "@anvil/engine";
import { DEFAULT_CHAT_MODEL, type ModelGateway } from "@anvil/models";
import {
  CreateThreadRequestSchema,
  ForkThreadRequestSchema,
  InterruptTurnRequestSchema,
  RevertThreadRequestSchema,
  serializeTurnEvent,
  StartTurnRequestSchema,
  SteerTurnRequestSchema,
  type ProviderQuotaSummary,
  type TurnEvent,
  type TurnItemContent,
} from "@anvil/protocol";
import type { SkillRegistry } from "@anvil/skills";
import { Hono } from "hono";
import { cors } from "hono/cors";
import { streamSSE } from "hono/streaming";
import { ZodError } from "zod";
import type { DagRepository } from "./db/repository.ts";

export interface AnvilServerOptions {
  repo: DagRepository;
  engine: TurnEngine;
  gateway: ModelGateway;
  skills: SkillRegistry;
  defaultModelId?: string;
  staticDir?: string;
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

    await handle.done;
  })();
}

export function createAnvilServerApp(options: AnvilServerOptions): Hono {
  const { repo, engine, gateway, skills } = options;
  const defaultModelId = options.defaultModelId ?? DEFAULT_CHAT_MODEL;
  const app = new Hono();

  app.use(
    "/api/*",
    cors({
      origin: "*",
      allowMethods: ["GET", "POST", "DELETE", "OPTIONS"],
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

    return streamSSE(c, async (stream) => {
      let clientDisconnected = false;
      stream.onAbort(() => {
        clientDisconnected = true;
        void engine.interruptTurn(threadId, handle.turnId);
      });

      await persistAndStreamTurn(repo, handle, async (event) => {
        if (clientDisconnected) {
          return;
        }
        await stream.writeSSE({
          event: "turn-event",
          data: serializeTurnEvent(event),
        });
      });
    });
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

    return streamSSE(c, async (stream) => {
      let clientDisconnected = false;
      stream.onAbort(() => {
        clientDisconnected = true;
        void engine.interruptTurn(threadId, handle.turnId);
      });

      await persistAndStreamTurn(repo, handle, async (event) => {
        if (clientDisconnected) {
          return;
        }
        await stream.writeSSE({
          event: "turn-event",
          data: serializeTurnEvent(event),
        });
      });
    });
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
