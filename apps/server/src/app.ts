import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import {
  ActiveTurnError,
  SteerConflictError,
  TurnEngine,
  type TurnAttachment,
  type TurnExecutionHandle,
} from "@anvil/engine";
import type { MemoryStore } from "@anvil/memory";
import {
  CopilotAuthError,
  CopilotConfigError,
  DEFAULT_CHAT_MODEL,
  type ModelGateway,
} from "@anvil/models";
import {
  CreateMemoryFeedbackRequestSchema,
  CreateProjectRequestSchema,
  CreateTemporalFactRequestSchema,
  CreateThreadRequestSchema,
  CopilotDeviceFlowPollSchema,
  CopilotDeviceFlowStartSchema,
  ForkThreadRequestSchema,
  InterruptTurnRequestSchema,
  MemoryInspectorSnapshotSchema,
  ResolveToolApprovalRequestSchema,
  RevertThreadRequestSchema,
  serializeTurnEvent,
  StartTurnRequestSchema,
  SteerTurnRequestSchema,
  UpdateMcpServerRequestSchema,
  UpdateProjectRequestSchema,
  UpdateTemporalFactRequestSchema,
  UpdateThreadMemoryModeRequestSchema,
  UpdateThreadRequestSchema,
  UpdateUserProfileRequestSchema,
  type AttachmentKind,
  type AttachmentRecord,
  type McpServerStatus,
  type ProviderQuotaSummary,
  type TurnEvent,
  type TurnItemContent,
  type UpdateMcpServerRequest,
} from "@anvil/protocol";
import type { SkillRegistry } from "@anvil/skills";
import { extractPdfText, extractSpreadsheetText, McpServerNotFoundError } from "@anvil/tools";
import { Hono, type Context } from "hono";
import { cors } from "hono/cors";
import { streamSSE } from "hono/streaming";
import { ZodError } from "zod";
import { SqliteMemoryStore } from "./db/memory-store.ts";
import type { DagRepository, StoredAttachmentRecord } from "./db/repository.ts";

export interface ServerMcpManager {
  listServers(): McpServerStatus[];
  reload(): Promise<McpServerStatus[]>;
  updateServer(
    name: string,
    patch: UpdateMcpServerRequest,
  ): Promise<McpServerStatus[]>;
}

export interface AnvilServerOptions {
  repo: DagRepository;
  engine: TurnEngine;
  gateway: ModelGateway;
  skills: SkillRegistry;
  memoryStore?: MemoryStore;
  mcp?: ServerMcpManager;
  defaultModelId?: string;
  staticDir?: string;
  uploadsDir?: string;
  /** SSE keep-alive comment interval while a turn streams (default 5000 ms). */
  sseHeartbeatMs?: number;
}

const MAX_ATTACHMENT_BYTES = 20 * 1024 * 1024;

const IMAGE_MIME_BY_EXT: Record<string, string> = {
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".jpeg": "image/jpeg",
  ".webp": "image/webp",
  ".gif": "image/gif",
};

const TEXT_MIME_BY_EXT: Record<string, string> = {
  ".txt": "text/plain; charset=utf-8",
  ".md": "text/markdown; charset=utf-8",
  ".markdown": "text/markdown; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".jsonl": "application/x-ndjson; charset=utf-8",
  ".ts": "text/typescript; charset=utf-8",
  ".tsx": "text/typescript; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".jsx": "text/javascript; charset=utf-8",
  ".mjs": "text/javascript; charset=utf-8",
  ".cjs": "text/javascript; charset=utf-8",
  ".py": "text/x-python; charset=utf-8",
  ".rs": "text/x-rust; charset=utf-8",
  ".go": "text/x-go; charset=utf-8",
  ".java": "text/x-java-source; charset=utf-8",
  ".c": "text/x-c; charset=utf-8",
  ".cpp": "text/x-c++; charset=utf-8",
  ".h": "text/x-c; charset=utf-8",
  ".hpp": "text/x-c++; charset=utf-8",
  ".cs": "text/plain; charset=utf-8",
  ".rb": "text/x-ruby; charset=utf-8",
  ".php": "text/plain; charset=utf-8",
  ".sh": "text/x-shellscript; charset=utf-8",
  ".bash": "text/x-shellscript; charset=utf-8",
  ".zsh": "text/x-shellscript; charset=utf-8",
  ".ps1": "text/plain; charset=utf-8",
  ".sql": "application/sql; charset=utf-8",
  ".yaml": "application/yaml; charset=utf-8",
  ".yml": "application/yaml; charset=utf-8",
  ".toml": "application/toml; charset=utf-8",
  ".ini": "text/plain; charset=utf-8",
  ".cfg": "text/plain; charset=utf-8",
  ".conf": "text/plain; charset=utf-8",
  ".env": "text/plain; charset=utf-8",
  ".xml": "application/xml; charset=utf-8",
  ".html": "text/html; charset=utf-8",
  ".htm": "text/html; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".scss": "text/plain; charset=utf-8",
  ".svg": "image/svg+xml",
  ".log": "text/plain; charset=utf-8",
  ".tsv": "text/tab-separated-values; charset=utf-8",
};

function sanitizeAttachmentFilename(rawName: string): string {
  const base = (rawName.split(/[/\\]/).pop() ?? "")
    .replace(/[\x00-\x1f\x7f]/g, "")
    .trim();
  const collapsed = base.replace(/\.\.+/g, ".").replace(/^\.+/, "");
  if (!collapsed || collapsed === "." || collapsed === "..") {
    return "upload.bin";
  }
  return collapsed.slice(0, 200);
}

function classifyAttachment(
  filename: string,
  rawMimeType: string,
): { kind: AttachmentKind; mimeType: string } {
  const ext = extname(filename).toLowerCase();
  const mime = rawMimeType.split(";")[0]?.trim().toLowerCase() ?? "";

  if (
    mime === "image/png" ||
    mime === "image/jpeg" ||
    mime === "image/webp" ||
    mime === "image/gif"
  ) {
    return { kind: "image", mimeType: mime };
  }
  if ((!mime || mime === "application/octet-stream") && IMAGE_MIME_BY_EXT[ext]) {
    return { kind: "image", mimeType: IMAGE_MIME_BY_EXT[ext]! };
  }

  if (mime === "text/csv" || mime === "application/csv" || ext === ".csv") {
    return {
      kind: "csv",
      mimeType: mime && mime !== "application/octet-stream" ? mime : "text/csv",
    };
  }

  if (mime === "application/pdf" || ext === ".pdf") {
    return { kind: "pdf", mimeType: "application/pdf" };
  }

  if (
    mime.startsWith("text/") ||
    mime === "application/json" ||
    mime === "application/xml" ||
    mime === "application/javascript" ||
    mime === "application/typescript" ||
    mime === "application/yaml" ||
    mime === "application/x-yaml" ||
    mime === "image/svg+xml" ||
    ext in TEXT_MIME_BY_EXT
  ) {
    return {
      kind: "text",
      mimeType:
        mime && mime !== "application/octet-stream"
          ? mime
          : (TEXT_MIME_BY_EXT[ext] ?? "text/plain; charset=utf-8"),
    };
  }

  return {
    kind: "binary",
    mimeType: mime || "application/octet-stream",
  };
}

function toPublicAttachment(att: StoredAttachmentRecord): AttachmentRecord {
  return {
    id: att.id,
    threadId: att.threadId,
    turnId: att.turnId,
    filename: att.filename,
    mimeType: att.mimeType,
    sizeBytes: att.sizeBytes,
    kind: att.kind,
    createdAt: att.createdAt,
  };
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
          repo.updateTurnRoute(event.turnId, event.route, event.resolvedModelId);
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
  const uploadsDir = options.uploadsDir
    ? resolve(options.uploadsDir)
    : repo.dbPath && repo.dbPath !== ":memory:"
      ? resolve(dirname(repo.dbPath), "uploads")
      : mkdtempSync(join(tmpdir(), "anvil-uploads-"));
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

  app.use("/api/providers/*", async (c, next) => {
    const origin = c.req.header("Origin");
    if (origin && origin !== new URL(c.req.url).origin) {
      return c.json({ message: "Cross-origin provider requests are disabled." }, 403);
    }
    c.header("Cache-Control", "no-store");
    await next();
  });

  app.get("/api/providers/auth", (c) => c.json({
    providers: [
      { provider: "opencode-go", connected: Boolean(gateway.getOpenCodeGo()) },
      gateway.getGitHubCopilot?.().status() ?? { provider: "github-copilot", connected: false },
    ],
  }));

  app.post("/api/providers/github-copilot/device/start", async (c) => {
    const copilot = gateway.getGitHubCopilot?.();
    if (!copilot) return c.json({ message: "Copilot is unavailable." }, 503);
    try {
      return c.json(await copilot.startDeviceFlow());
    } catch (error) {
      if (error instanceof CopilotConfigError) {
        return c.json({ error: error.name, message: error.message }, 400);
      }
      if (error instanceof CopilotAuthError) {
        const status = error.statusCode === 400 ? 400 : 503;
        return c.json({ error: error.name, message: error.message }, status);
      }
      if (error instanceof ZodError) {
        return c.json({ error: "UpstreamValidationError", message: error.message }, 503);
      }
      throw error;
    }
  });

  app.post("/api/providers/github-copilot/device/poll", async (c) => {
    const copilot = gateway.getGitHubCopilot?.();
    if (!copilot) return c.json({ message: "Copilot is unavailable." }, 503);
    let rawBody: unknown;
    try {
      rawBody = await c.req.json();
    } catch {
      return c.json({ error: "ValidationError", message: "Invalid JSON body." }, 400);
    }
    const { deviceCode } = CopilotDeviceFlowStartSchema.pick({ deviceCode: true }).parse(rawBody);
    try {
      return c.json(CopilotDeviceFlowPollSchema.parse(await copilot.pollDeviceFlow(deviceCode)));
    } catch (error) {
      if (error instanceof CopilotConfigError) {
        return c.json({ error: error.name, message: error.message }, 400);
      }
      if (error instanceof CopilotAuthError) {
        const status = error.statusCode === 400 ? 400 : 503;
        return c.json({ error: error.name, message: error.message }, status);
      }
      if (error instanceof ZodError) {
        return c.json({ error: "UpstreamValidationError", message: error.message }, 503);
      }
      throw error;
    }
  });

  app.delete("/api/providers/github-copilot/auth", (c) => {
    const copilot = gateway.getGitHubCopilot?.();
    if (!copilot) return c.json({ message: "Copilot is unavailable." }, 503);
    try {
      copilot.disconnect();
      return c.json({ connected: false });
    } catch (error) {
      if (error instanceof CopilotConfigError) {
        return c.json({ error: error.name, message: error.message }, 400);
      }
      throw error;
    }
  });

  app.use("/api/mcp/*", async (c, next) => {
    const origin = c.req.header("Origin");
    if (origin && origin !== new URL(c.req.url).origin) {
      return c.json({ message: "Cross-origin MCP requests are disabled." }, 403);
    }
    c.header("Cache-Control", "no-store");
    await next();
  });

  app.get("/api/mcp/servers", (c) => {
    return c.json({
      servers: options.mcp ? options.mcp.listServers() : [],
    });
  });

  app.post("/api/mcp/reload", async (c) => {
    if (!options.mcp) {
      return c.json({ servers: [] });
    }
    const servers = await options.mcp.reload();
    return c.json({ servers });
  });

  app.patch("/api/mcp/servers/:name", async (c) => {
    const name = c.req.param("name");
    if (!options.mcp) {
      return c.json(
        { error: "NotFound", message: `MCP server "${name}" not found` },
        404,
      );
    }
    let rawBody: unknown;
    try {
      rawBody = await c.req.json();
    } catch {
      return c.json(
        { error: "ValidationError", message: "Invalid JSON body." },
        400,
      );
    }
    const body = UpdateMcpServerRequestSchema.parse(rawBody);
    try {
      const servers = await options.mcp.updateServer(name, body);
      return c.json({ servers });
    } catch (error) {
      if (error instanceof McpServerNotFoundError) {
        return c.json({ error: "NotFound", message: error.message }, 404);
      }
      throw error;
    }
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

  const resolveTurnAttachments = async (
    attachmentIds: readonly string[] | undefined,
    threadId: string,
  ): Promise<{ ids: string[]; attachments: TurnAttachment[]; error?: { status: 400; body: { error: string; message: string } } }> => {
    const ids = Array.from(new Set(attachmentIds ?? []));
    if (ids.length === 0) {
      return { ids: [], attachments: [] };
    }
    const stored = repo.listAttachmentsByIds(ids);
    if (stored.length !== ids.length) {
      const found = new Set(stored.map((item) => item.id));
      const missing = ids.filter((id) => !found.has(id));
      return {
        ids: [],
        attachments: [],
        error: {
          status: 400,
          body: {
            error: "InvalidAttachment",
            message: `Attachment(s) not found: ${missing.join(", ")}`,
          },
        },
      };
    }

    const attachments: TurnAttachment[] = [];
    for (const att of stored) {
      if (att.turnId) {
        return {
          ids: [],
          attachments: [],
          error: {
            status: 400,
            body: {
              error: "InvalidAttachment",
              message: `Attachment "${att.id}" is already linked to another turn`,
            },
          },
        };
      }
      if (att.threadId && att.threadId !== threadId) {
        return {
          ids: [],
          attachments: [],
          error: {
            status: 400,
            body: {
              error: "InvalidAttachment",
              message: `Attachment "${att.id}" belongs to another thread`,
            },
          },
        };
      }
      if (!existsSync(att.storagePath)) {
        return {
          ids: [],
          attachments: [],
          error: {
            status: 400,
            body: {
              error: "InvalidAttachment",
              message: `Attachment file for "${att.id}" is missing from disk`,
            },
          },
        };
      }
      const data = new Uint8Array(readFileSync(att.storagePath));
      let extractedText: string | undefined;
      if (att.kind === "pdf") {
        try {
          const parsed = await extractPdfText(data);
          extractedText = parsed.text;
        } catch {
          extractedText = undefined;
        }
      } else if (extname(att.filename).toLowerCase() === ".xlsx") {
        try {
          extractedText = await extractSpreadsheetText(data);
        } catch {
          extractedText = undefined;
        }
      }
      attachments.push({
        id: att.id,
        filename: att.filename,
        mimeType: att.mimeType,
        kind: att.kind,
        data,
        extractedText,
      });
    }
    return { ids, attachments };
  };

  app.post("/api/attachments", async (c) => {
    const body = await c.req.parseBody();
    const fileField = body["file"];
    if (
      !fileField ||
      typeof fileField !== "object" ||
      !("arrayBuffer" in fileField) ||
      typeof fileField.arrayBuffer !== "function"
    ) {
      return c.json(
        { error: "ValidationError", message: "Multipart field 'file' is required" },
        400,
      );
    }

    if (typeof fileField.size === "number" && fileField.size > MAX_ATTACHMENT_BYTES) {
      return c.json(
        { error: "PayloadTooLarge", message: "Attachment exceeds 20 MB limit" },
        413,
      );
    }

    const bytes = new Uint8Array(await fileField.arrayBuffer());
    if (bytes.byteLength > MAX_ATTACHMENT_BYTES) {
      return c.json(
        { error: "PayloadTooLarge", message: "Attachment exceeds 20 MB limit" },
        413,
      );
    }

    const rawName =
      "name" in fileField && typeof fileField.name === "string"
        ? fileField.name
        : "upload.bin";
    const filename = sanitizeAttachmentFilename(rawName);
    const rawMime =
      "type" in fileField && typeof fileField.type === "string" ? fileField.type : "";
    const { kind, mimeType } = classifyAttachment(filename, rawMime);

    const threadIdRaw = body["threadId"];
    const threadId =
      typeof threadIdRaw === "string" && threadIdRaw.trim().length > 0
        ? threadIdRaw.trim()
        : null;
    const safeThreadDir = (threadId ?? "unassigned").replace(/[^A-Za-z0-9_-]/g, "_");
    const id = `att_${crypto.randomUUID().replace(/-/g, "").slice(0, 16)}`;
    const diskFilename = `${id}_${filename.replace(/[^A-Za-z0-9._-]/g, "_")}`;
    const targetDir = resolve(uploadsDir, safeThreadDir);
    const storagePath = resolve(targetDir, diskFilename);
    if (!storagePath.startsWith(uploadsDir)) {
      return c.json(
        { error: "ValidationError", message: "Invalid attachment path" },
        400,
      );
    }

    mkdirSync(targetDir, { recursive: true });
    writeFileSync(storagePath, bytes);
    const sha256 = new Bun.CryptoHasher("sha256").update(bytes).digest("hex");

    const record = repo.createAttachment({
      id,
      threadId,
      turnId: null,
      filename,
      mimeType,
      sizeBytes: bytes.byteLength,
      kind,
      storagePath,
      sha256,
    });

    return c.json({ attachment: toPublicAttachment(record) }, 201);
  });

  app.get("/api/attachments/:id", (c) => {
    const att = repo.getAttachment(c.req.param("id"));
    if (!att || !existsSync(att.storagePath)) {
      return c.json({ error: "NotFound", message: "Attachment not found" }, 404);
    }
    const safeHeaderFilename = att.filename.replace(/["\r\n\\]/g, "_");
    const headers: Record<string, string> = {
      "Content-Type": att.mimeType,
      "Content-Disposition": `inline; filename="${safeHeaderFilename}"`,
      "X-Content-Type-Options": "nosniff",
    };
    if (att.kind !== "image") {
      headers["Content-Security-Policy"] = "sandbox";
    }
    return new Response(Bun.file(att.storagePath), {
      status: 200,
      headers,
    });
  });

  app.delete("/api/attachments/:id", (c) => {
    const att = repo.getAttachment(c.req.param("id"));
    if (!att) {
      return c.json({ error: "NotFound", message: "Attachment not found" }, 404);
    }
    if (att.turnId) {
      return c.json(
        { error: "Conflict", message: "Attachment is already linked to a turn" },
        409,
      );
    }
    rmSync(att.storagePath, { force: true });
    repo.deleteAttachment(att.id);
    return c.json({ deleted: true });
  });

  app.get("/api/projects", (c) => {
    const userId = c.req.query("userId")?.trim() || "local";
    return c.json({ projects: repo.listProjects(userId) });
  });

  app.post("/api/projects", async (c) => {
    const userId = c.req.query("userId")?.trim() || "local";
    const body = CreateProjectRequestSchema.parse(await c.req.json());
    const project = repo.createProject({
      userId,
      name: body.name,
      description: body.description,
      customInstructions: body.customInstructions,
    });
    return c.json({ project }, 201);
  });

  app.patch("/api/projects/:projectId", async (c) => {
    const projectId = c.req.param("projectId");
    const body = UpdateProjectRequestSchema.parse(await c.req.json());
    const project = repo.updateProject(projectId, body);
    if (!project) {
      return c.json({ error: "NotFound", message: "Project not found" }, 404);
    }
    return c.json({ project });
  });

  app.delete("/api/projects/:projectId", (c) => {
    const projectId = c.req.param("projectId");
    const deleted = repo.deleteProject(projectId);
    if (!deleted) {
      return c.json({ error: "NotFound", message: "Project not found" }, 404);
    }
    return c.json({ deleted: true });
  });

  app.get("/api/threads", (c) => {
    return c.json({ threads: repo.listThreads() });
  });

  app.post("/api/threads", async (c) => {
    const rawBody = await c.req.text();
    const parsed = CreateThreadRequestSchema.parse(
      rawBody.trim() ? JSON.parse(rawBody) : {},
    );
    if (parsed.projectId && !repo.getProject(parsed.projectId)) {
      return c.json({ error: "NotFound", message: "Project not found" }, 404);
    }
    const thread = repo.createThread({
      title: parsed.title,
      memoryMode: parsed.memoryMode,
      projectId: parsed.projectId ?? null,
    });
    return c.json({ thread }, 201);
  });

  app.patch("/api/threads/:threadId", async (c) => {
    const threadId = c.req.param("threadId");
    const body = UpdateThreadRequestSchema.parse(await c.req.json());
    if (body.projectId && !repo.getProject(body.projectId)) {
      return c.json({ error: "NotFound", message: "Project not found" }, 404);
    }
    const updated = repo.updateThread(threadId, body);
    if (!updated) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }
    return c.json({ thread: updated });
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

    const resolvedAtts = await resolveTurnAttachments(body.attachmentIds, threadId);
    if (resolvedAtts.error) {
      return c.json(resolvedAtts.error.body, resolvedAtts.error.status);
    }

    const history = repo.getHistoryUpToTurn(threadId, parentTurnId);
    const project = thread.projectId ? repo.getProject(thread.projectId) : undefined;
    const modelId = body.modelId ?? defaultModelId;
    const handle = engine.runTurn({
      threadId,
      userId: thread.userId,
      projectId: thread.projectId ?? null,
      projectCustomInstructions: project?.customInstructions,
      memoryMode: body.readOnlyMemory && thread.memoryMode === "full" ? "read_only" : thread.memoryMode,
      lastPassiveContextHash: threadPassiveContextHash.get(threadId),
      clientMessageId: body.clientMessageId,
      input: body.input,
      history,
      attachments: resolvedAtts.attachments,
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
    repo.linkAttachmentsToTurn(resolvedAtts.ids, handle.turnId, threadId);

    return streamTurnEvents(c, threadId, thread.userId, handle);
  });

  app.post("/api/threads/:threadId/steer", async (c) => {
    const threadId = c.req.param("threadId");
    const thread = repo.getThread(threadId);
    if (!thread) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }

    const body = SteerTurnRequestSchema.parse(await c.req.json());
    const resolvedAtts = await resolveTurnAttachments(body.attachmentIds, threadId);
    if (resolvedAtts.error) {
      return c.json(resolvedAtts.error.body, resolvedAtts.error.status);
    }
    const modelId = body.modelId ?? defaultModelId;
    const project = thread.projectId ? repo.getProject(thread.projectId) : undefined;

    const handle = await engine.steerTurn({
      threadId,
      userId: thread.userId,
      projectId: thread.projectId ?? null,
      projectCustomInstructions: project?.customInstructions,
      memoryMode: thread.memoryMode,
      lastPassiveContextHash: threadPassiveContextHash.get(threadId),
      expectedTurnId: body.expectedTurnId,
      clientMessageId: body.clientMessageId,
      input: body.input,
      attachments: resolvedAtts.attachments,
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
    repo.linkAttachmentsToTurn(resolvedAtts.ids, handle.turnId, threadId);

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

  app.post("/api/threads/:threadId/approvals/:approvalId", async (c) => {
    const threadId = c.req.param("threadId");
    const approvalId = c.req.param("approvalId");
    const thread = repo.getThread(threadId);
    if (!thread) {
      return c.json({ error: "NotFound", message: "Thread not found" }, 404);
    }
    let rawBody: unknown;
    try {
      rawBody = await c.req.json();
    } catch {
      return c.json(
        { error: "ValidationError", message: "Invalid JSON body." },
        400,
      );
    }
    const body = ResolveToolApprovalRequestSchema.parse(rawBody);
    const resolved = engine.resolveToolApproval(
      threadId,
      approvalId,
      body.decision,
    );
    if (!resolved) {
      return c.json(
        {
          error: "NotFound",
          message: `Pending tool approval "${approvalId}" not found or expired`,
        },
        404,
      );
    }
    return c.json({ resolved: true });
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
    const projectIdParam = c.req.query("projectId");
    const hasProjectFilter = projectIdParam !== undefined;
    const projectId =
      projectIdParam === undefined
        ? undefined
        : projectIdParam === "" ||
            projectIdParam === "null" ||
            projectIdParam === "global"
          ? null
          : projectIdParam;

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
      hasProjectFilter
        ? memoryStore.listFacts(userId, { projectId })
        : memoryStore.listFacts(userId),
      hasProjectFilter
        ? memoryStore.listEpisodes(userId, { projectId })
        : memoryStore.listEpisodes(userId),
      memoryStore.listFeedback(userId),
    ]);

    const snapshot = MemoryInspectorSnapshotSchema.parse({
      ...(hasProjectFilter ? { projectId } : {}),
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
    if (body.projectId && !repo.getProject(body.projectId)) {
      return c.json({ error: "NotFound", message: "Project not found" }, 404);
    }
    const result = await memoryStore.upsertFactWithSupersession({
      userId,
      projectId: body.projectId ?? null,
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
