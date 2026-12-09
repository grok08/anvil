import {
  mkdirSync,
  readFileSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import type { McpServerStatus, TurnResourceHandle } from "@anvil/protocol";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import type { Transport } from "@modelcontextprotocol/sdk/shared/transport.js";
import {
  McpConfigFileSchema,
  type DiscoveredMcpTool,
  type McpCallToolRequest,
  type McpCallToolResult,
  type McpConfigFile,
  type McpServerConfig,
  type McpServerUpdatePatch,
  type McpTrustMode,
} from "./types.ts";

const DEFAULT_TIMEOUT_MS = 30_000;
const DEFAULT_MAX_OUTPUT_BYTES = 24_000;
const CONNECT_TIMEOUT_MS = 15_000;

export class McpServerNotFoundError extends Error {
  readonly serverName: string;

  constructor(serverName: string) {
    super(`MCP server "${serverName}" is not configured.`);
    this.name = "McpServerNotFoundError";
    this.serverName = serverName;
  }
}

export interface McpManagerOptions {
  configPath?: string;
  defaultTimeoutMs?: number;
  defaultMaxOutputBytes?: number;
}

export function resolveMcpConfigPath(
  explicitPath?: string,
  env: Record<string, string | undefined> = process.env,
): string {
  const fromArg = explicitPath?.trim();
  if (fromArg) {
    return fromArg;
  }
  const fromEnv = env.ANVIL_MCP_CONFIG?.trim();
  if (fromEnv) {
    return fromEnv;
  }
  return join(homedir(), ".anvil", "mcp.json");
}

export function loadMcpConfigFile(configPath: string): McpConfigFile {
  try {
    const raw = readFileSync(configPath, "utf8");
    return McpConfigFileSchema.parse(JSON.parse(raw));
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") {
      return { servers: {} };
    }
    throw error;
  }
}

export function writeMcpConfigFileAtomic(
  configPath: string,
  config: McpConfigFile,
): void {
  const validated = McpConfigFileSchema.parse(config);
  mkdirSync(dirname(configPath), { recursive: true });
  const tempPath = `${configPath}.${crypto.randomUUID()}.tmp`;
  try {
    writeFileSync(tempPath, `${JSON.stringify(validated, null, 2)}\n`, {
      flag: "wx",
      encoding: "utf8",
    });
    renameSync(tempPath, configPath);
  } finally {
    rmSync(tempPath, { force: true });
  }
}

function sanitizeIdentifier(value: string, fallback: string): string {
  const cleaned = value.replace(/[^A-Za-z0-9_-]+/g, "_").replace(/^_+|_+$/g, "");
  return cleaned.length > 0 ? cleaned : fallback;
}

function makeNamespacedToolName(
  serverName: string,
  toolName: string,
  usedNames: Set<string>,
): string {
  const safeServer = sanitizeIdentifier(serverName, "server");
  const safeTool = sanitizeIdentifier(toolName, "tool");
  const base = `mcp__${safeServer}__${safeTool}`;
  let candidate = base;
  let counter = 2;
  while (usedNames.has(candidate)) {
    candidate = `${base}_${counter}`;
    counter += 1;
  }
  usedNames.add(candidate);
  return candidate;
}

function normalizeInputSchema(
  rawSchema: Record<string, unknown> | undefined,
): Record<string, unknown> {
  if (!rawSchema || typeof rawSchema !== "object") {
    return { type: "object", properties: {} };
  }
  if (rawSchema.type === "object") {
    return { ...rawSchema };
  }
  return { ...rawSchema, type: "object" };
}

function truncateUtf8Bytes(text: string, maxBytes: number): string {
  if (maxBytes <= 0) {
    return "";
  }
  const totalBytes = Buffer.byteLength(text, "utf8");
  if (totalBytes <= maxBytes) {
    return text;
  }
  const suffix = `\n... [truncated to ${maxBytes} bytes]`;
  const suffixBytes = Buffer.byteLength(suffix, "utf8");
  const sliceLimit = Math.max(0, maxBytes - suffixBytes);
  const buf = Buffer.from(text, "utf8");
  let end = Math.min(sliceLimit, buf.byteLength);
  // Avoid slicing mid UTF-8 multi-byte codepoint.
  while (end > 0 && (buf[end]! & 0b1100_0000) === 0b1000_0000) {
    end -= 1;
  }
  const head = buf.subarray(0, end).toString("utf8");
  return sliceLimit > 0 ? `${head}${suffix}` : buf.subarray(0, maxBytes).toString("utf8");
}

function formatCallToolOutput(result: unknown): {
  text: string;
  isError: boolean;
} {
  if (!result || typeof result !== "object") {
    return { text: String(result ?? ""), isError: false };
  }
  const record = result as {
    content?: Array<Record<string, unknown>>;
    structuredContent?: Record<string, unknown>;
    toolResult?: unknown;
    isError?: boolean;
  };
  const isError = Boolean(record.isError);

  if (Array.isArray(record.content)) {
    const parts: string[] = [];
    for (const block of record.content) {
      if (!block || typeof block !== "object") continue;
      if (block.type === "text" && typeof block.text === "string") {
        parts.push(block.text);
      } else if (block.type === "resource" && block.resource && typeof block.resource === "object") {
        const res = block.resource as { uri?: string; text?: string };
        if (typeof res.text === "string") {
          parts.push(res.text);
        } else {
          parts.push(`[Binary resource: ${res.uri ?? "unknown"}]`);
        }
      } else if (block.type === "resource_link") {
        parts.push(
          `[Resource: ${String(block.name ?? "link")} (${String(block.uri ?? "")})]`,
        );
      } else if (block.type === "image" || block.type === "audio") {
        parts.push(`[${block.type}: ${String(block.mimeType ?? "unknown")}]`);
      }
    }
    if (parts.length > 0) {
      return { text: parts.join("\n"), isError };
    }
  }

  if (record.structuredContent !== undefined) {
    return {
      text: JSON.stringify(record.structuredContent, null, 2),
      isError,
    };
  }

  if ("toolResult" in record) {
    return {
      text:
        typeof record.toolResult === "string"
          ? record.toolResult
          : JSON.stringify(record.toolResult),
      isError,
    };
  }

  return { text: JSON.stringify(record), isError };
}

interface ServerRuntimeEntry {
  name: string;
  config: McpServerConfig;
  enabled: boolean;
  trust: McpTrustMode;
  connected: boolean;
  client?: Client;
  transport?: Transport;
  tools: DiscoveredMcpTool[];
  error?: string;
}

export class McpManager {
  readonly configPath: string;
  private readonly defaultTimeoutMs: number;
  private readonly defaultMaxOutputBytes: number;
  private entries = new Map<string, ServerRuntimeEntry>();
  private configLoadError?: string;
  private exitHookRegistered = false;
  private readonly onProcessExit: () => void;

  constructor(options: McpManagerOptions = {}) {
    this.configPath = resolveMcpConfigPath(options.configPath);
    this.defaultTimeoutMs = options.defaultTimeoutMs ?? DEFAULT_TIMEOUT_MS;
    this.defaultMaxOutputBytes =
      options.defaultMaxOutputBytes ?? DEFAULT_MAX_OUTPUT_BYTES;
    this.onProcessExit = () => {
      void this.closeAll();
    };
    this.registerExitHook();
  }

  private registerExitHook(): void {
    if (!this.exitHookRegistered) {
      this.exitHookRegistered = true;
      process.once("exit", this.onProcessExit);
    }
  }

  async initialize(): Promise<void> {
    this.registerExitHook();
    await this.closeAllInternal(false);

    let config: McpConfigFile;
    try {
      config = loadMcpConfigFile(this.configPath);
      this.configLoadError = undefined;
    } catch (error) {
      this.configLoadError =
        error instanceof Error ? error.message : String(error);
      this.entries.clear();
      return;
    }

    const usedNames = new Set<string>();
    const connectPromises: Promise<void>[] = [];

    for (const [name, serverConfig] of Object.entries(config.servers)) {
      const enabled = serverConfig.enabled ?? true;
      const trust: McpTrustMode = serverConfig.trust ?? "ask";
      const entry: ServerRuntimeEntry = {
        name,
        config: serverConfig,
        enabled,
        trust,
        connected: false,
        tools: [],
      };
      this.entries.set(name, entry);

      if (enabled) {
        connectPromises.push(this.connectEntry(entry, usedNames));
      }
    }

    await Promise.allSettled(connectPromises);
  }

  private async connectEntry(
    entry: ServerRuntimeEntry,
    usedNames: Set<string>,
  ): Promise<void> {
    let client: Client | undefined;
    let transport: Transport | undefined;
    let stderrTail = "";

    try {
      client = new Client(
        { name: "anvil", version: "0.1.0" },
        { capabilities: {} },
      );

      if (entry.config.transport === "stdio") {
        const stdioTransport = new StdioClientTransport({
          command: entry.config.command,
          args: entry.config.args,
          env: entry.config.env,
          cwd: entry.config.cwd,
          stderr: "pipe",
        });
        stdioTransport.stderr?.on("data", (chunk: Buffer | string) => {
          const text = typeof chunk === "string" ? chunk : chunk.toString("utf8");
          stderrTail = `${stderrTail}${text}`.slice(-2_000);
        });
        transport = stdioTransport;
      } else {
        transport = new StreamableHTTPClientTransport(
          new URL(entry.config.url),
          entry.config.headers
            ? { requestInit: { headers: entry.config.headers } }
            : undefined,
        );
      }

      await client.connect(transport, { timeout: CONNECT_TIMEOUT_MS });

      const discovered: DiscoveredMcpTool[] = [];
      let cursor: string | undefined;
      do {
        const page = await client.listTools(
          cursor ? { cursor } : undefined,
          { timeout: CONNECT_TIMEOUT_MS },
        );
        for (const tool of page.tools) {
          discovered.push({
            name: makeNamespacedToolName(entry.name, tool.name, usedNames),
            server: entry.name,
            toolName: tool.name,
            description: tool.description ?? `MCP tool ${tool.name} (${entry.name})`,
            inputSchema: normalizeInputSchema(
              tool.inputSchema as Record<string, unknown> | undefined,
            ),
            readOnly: Boolean(tool.annotations?.readOnlyHint),
            trust: entry.trust,
          });
        }
        cursor = page.nextCursor;
      } while (cursor);

      entry.client = client;
      entry.transport = transport;
      entry.tools = discovered;
      entry.connected = true;
      entry.error = undefined;
    } catch (error) {
      await Promise.allSettled([
        client?.close().catch(() => undefined),
        transport?.close().catch(() => undefined),
      ]);
      const baseMsg = error instanceof Error ? error.message : String(error);
      const detail = stderrTail.trim();
      entry.connected = false;
      entry.client = undefined;
      entry.transport = undefined;
      entry.tools = [];
      entry.error = detail ? `${baseMsg} (${detail})` : baseMsg;
    }
  }

  private async disconnectEntry(entry: ServerRuntimeEntry): Promise<void> {
    const client = entry.client;
    const transport = entry.transport;
    entry.client = undefined;
    entry.transport = undefined;
    entry.connected = false;
    entry.tools = [];
    await Promise.allSettled([
      client?.close().catch(() => undefined),
      transport?.close().catch(() => undefined),
    ]);
  }

  listServers(): McpServerStatus[] {
    return Array.from(this.entries.values()).map((entry) => ({
      name: entry.name,
      transport: entry.config.transport,
      enabled: entry.enabled,
      connected: entry.connected,
      trust: entry.trust,
      toolCount: entry.tools.length,
      tools: entry.tools.map((tool) => tool.toolName),
      ...(entry.error ? { error: entry.error } : {}),
    }));
  }

  listTools(): DiscoveredMcpTool[] {
    const all: DiscoveredMcpTool[] = [];
    for (const entry of this.entries.values()) {
      if (entry.enabled && entry.connected) {
        all.push(...entry.tools);
      }
    }
    return all;
  }

  getConfigError(): string | undefined {
    return this.configLoadError;
  }

  async callTool(req: McpCallToolRequest): Promise<McpCallToolResult> {
    if (req.signal?.aborted) {
      throw req.signal.reason ?? new DOMException("MCP tool call aborted", "AbortError");
    }

    const entry = this.entries.get(req.server);
    if (!entry) {
      throw new McpServerNotFoundError(req.server);
    }
    if (!entry.enabled || !entry.connected || !entry.client) {
      throw new Error(
        `MCP server "${req.server}" is not connected${entry.error ? `: ${entry.error}` : ""}`,
      );
    }

    const timeoutMs = req.timeoutMs ?? this.defaultTimeoutMs;
    const maxOutputBytes = req.maxOutputBytes ?? this.defaultMaxOutputBytes;
    const callAbort = new AbortController();
    let settled = false;

    const onCallerAbort = (): void => {
      if (!callAbort.signal.aborted) {
        callAbort.abort(
          req.signal?.reason ?? new DOMException("MCP tool call aborted", "AbortError"),
        );
      }
    };
    req.signal?.addEventListener("abort", onCallerAbort, { once: true });

    const resourceHandle: TurnResourceHandle = {
      id: `mcp-${sanitizeIdentifier(req.server, "srv")}-${crypto.randomUUID().slice(0, 8)}`,
      onTurnEnded: async () => {
        if (!settled && !callAbort.signal.aborted) {
          callAbort.abort(new DOMException("Turn ended", "AbortError"));
        }
      },
    };
    req.onResource?.(resourceHandle);

    let timeoutId: ReturnType<typeof setTimeout> | undefined;
    try {
      const timeoutPromise = new Promise<never>((_resolve, reject) => {
        timeoutId = setTimeout(() => {
          const err = new Error(
            `MCP tool "${req.server}/${req.toolName}" timed out after ${timeoutMs} ms`,
          );
          if (!callAbort.signal.aborted) {
            callAbort.abort(err);
          }
          reject(err);
        }, timeoutMs);
      });

      const abortPromise = new Promise<never>((_resolve, reject) => {
        if (callAbort.signal.aborted) {
          reject(callAbort.signal.reason ?? new DOMException("Aborted", "AbortError"));
          return;
        }
        callAbort.signal.addEventListener(
          "abort",
          () => {
            reject(
              callAbort.signal.reason ?? new DOMException("Aborted", "AbortError"),
            );
          },
          { once: true },
        );
      });

      const rpcPromise = entry.client.callTool(
        {
          name: req.toolName,
          arguments: req.args,
        },
        undefined,
        {
          signal: callAbort.signal,
          timeout: timeoutMs,
        },
      );

      const rawResult = await Promise.race([rpcPromise, timeoutPromise, abortPromise]);
      const formatted = formatCallToolOutput(rawResult);
      return {
        text: truncateUtf8Bytes(formatted.text, maxOutputBytes),
        isError: formatted.isError,
      };
    } finally {
      settled = true;
      if (timeoutId !== undefined) {
        clearTimeout(timeoutId);
      }
      req.signal?.removeEventListener("abort", onCallerAbort);
    }
  }

  async updateServer(
    name: string,
    patch: McpServerUpdatePatch,
  ): Promise<McpServerStatus[]> {
    const config = loadMcpConfigFile(this.configPath);
    const existingConfig = config.servers[name];
    if (!existingConfig) {
      throw new McpServerNotFoundError(name);
    }

    const updatedConfig: McpServerConfig = {
      ...existingConfig,
      ...(patch.enabled !== undefined ? { enabled: patch.enabled } : {}),
      ...(patch.trust !== undefined ? { trust: patch.trust } : {}),
    };
    const nextConfig: McpConfigFile = {
      servers: {
        ...config.servers,
        [name]: updatedConfig,
      },
    };

    writeMcpConfigFileAtomic(this.configPath, nextConfig);

    const entry = this.entries.get(name);
    if (!entry) {
      await this.reload();
      return this.listServers();
    }

    const nextEnabled = updatedConfig.enabled ?? true;
    const nextTrust: McpTrustMode = updatedConfig.trust ?? "ask";
    entry.config = updatedConfig;
    entry.trust = nextTrust;
    for (const tool of entry.tools) {
      tool.trust = nextTrust;
    }

    if (entry.enabled !== nextEnabled || (nextEnabled && !entry.connected)) {
      entry.enabled = nextEnabled;
      if (!nextEnabled) {
        entry.error = undefined;
        await this.disconnectEntry(entry);
      } else {
        const usedNames = new Set(
          this.listTools().map((tool) => tool.name),
        );
        await this.connectEntry(entry, usedNames);
      }
    }

    return this.listServers();
  }

  async reload(): Promise<McpServerStatus[]> {
    await this.initialize();
    return this.listServers();
  }

  private async closeAllInternal(removeExitListener: boolean): Promise<void> {
    if (removeExitListener && this.exitHookRegistered) {
      this.exitHookRegistered = false;
      process.removeListener("exit", this.onProcessExit);
    }
    const closing = Array.from(this.entries.values()).map((entry) =>
      this.disconnectEntry(entry),
    );
    await Promise.allSettled(closing);
    this.entries.clear();
  }

  async closeAll(): Promise<void> {
    await this.closeAllInternal(true);
  }
}

export function createMcpManagerFromEnv(
  env: Record<string, string | undefined> = process.env,
  options: Omit<McpManagerOptions, "configPath"> = {},
): McpManager {
  const configPath = resolveMcpConfigPath(undefined, env);
  return new McpManager({
    ...options,
    configPath,
  });
}
