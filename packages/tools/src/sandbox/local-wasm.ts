import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer, type Server, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import type { TurnResourceHandle } from "@anvil/protocol";
import type {
  CodeSandbox,
  CodeSandboxRequest,
  CodeSandboxResult,
} from "../types.ts";
import {
  SandboxOutputLimitError,
  SandboxTimeoutError,
} from "./docker.ts";
import type {
  PyodideWorkerResponse,
  PyodideWorkerRunMessage,
} from "./pyodide-worker.ts";

export interface LocalWasmSandboxOptions {
  maxTimeoutMs?: number;
  maxOutputBytes?: number;
  maxCodeBytes?: number;
  hostEnv?: Record<string, string | undefined>;
  bunExecutable?: string;
}

const SAFE_SEGMENT_PATTERN = /^[A-Za-z0-9._-]+$/;
const PYODIDE_RUNNER_PATH = fileURLToPath(new URL("./pyodide-worker.ts", import.meta.url));

function assertPositiveInteger(name: string, value: number): void {
  if (!Number.isSafeInteger(value) || value <= 0) {
    throw new RangeError(`${name} must be a positive safe integer`);
  }
}

function abortReason(signal: AbortSignal): unknown {
  return signal.reason ?? new DOMException("Sandbox run aborted", "AbortError");
}

export function normalizeRelativeSandboxPath(filename: string): string {
  if (
    typeof filename !== "string" ||
    filename.length === 0 ||
    filename.startsWith("/") ||
    filename.startsWith("\\") ||
    filename.includes("\\") ||
    filename.includes(":") ||
    filename.includes("\0")
  ) {
    throw new Error(`Invalid sandbox file path: "${filename}"`);
  }
  const segments = filename.split("/");
  if (
    segments.some(
      (segment) =>
        segment.length === 0 ||
        segment === "." ||
        segment === ".." ||
        !SAFE_SEGMENT_PATTERN.test(segment),
    )
  ) {
    throw new Error(`Invalid sandbox file path: "${filename}"`);
  }
  return segments.join("/");
}

function prepareSandboxFiles(
  files: Record<string, string | Uint8Array> | undefined,
): Array<[string, Uint8Array]> {
  if (!files) return [];
  const encoder = new TextEncoder();
  const entries: Array<[string, Uint8Array]> = [];
  for (const [rawName, content] of Object.entries(files)) {
    const normalized = normalizeRelativeSandboxPath(rawName);
    const bytes = typeof content === "string" ? encoder.encode(content) : new Uint8Array(content);
    entries.push([normalized, bytes]);
  }
  return entries;
}

function buildMinimalSafeEnv(
  workDir: string,
  hostEnv: Record<string, string | undefined>,
): Record<string, string> {
  const safeEnv: Record<string, string> = {
    HOME: workDir,
    TMPDIR: workDir,
    TEMP: hostEnv.TEMP || workDir,
    TMP: hostEnv.TMP || workDir,
  };
  const pathValue = hostEnv.PATH ?? hostEnv.Path;
  if (pathValue) {
    safeEnv.PATH = pathValue;
  }
  if (process.platform === "win32") {
    if (hostEnv.SystemRoot) safeEnv.SystemRoot = hostEnv.SystemRoot;
    if (hostEnv.SYSTEMROOT) safeEnv.SYSTEMROOT = hostEnv.SYSTEMROOT;
    if (hostEnv.WINDIR) safeEnv.WINDIR = hostEnv.WINDIR;
  }
  return safeEnv;
}

interface WarmPyodideWorker {
  proc: ReturnType<typeof Bun.spawn>;
  server: Server;
  socketPromise: Promise<Socket>;
  workDir: string;
  onResponse: ((response: PyodideWorkerResponse) => void) | null;
  onExit: ((code: number) => void) | null;
  killed: boolean;
}

export class LocalWasmSandbox implements CodeSandbox {
  readonly name = "local-wasm";
  private readonly maxTimeoutMs: number;
  private readonly maxOutputBytes: number;
  private readonly maxCodeBytes: number;
  private readonly hostEnv: Record<string, string | undefined> | undefined;
  private readonly bunExecutable: string;
  private warmPython: WarmPyodideWorker | null = null;
  private readonly onProcessExit: () => void;

  constructor(options: LocalWasmSandboxOptions = {}) {
    this.maxTimeoutMs = options.maxTimeoutMs ?? 30_000;
    this.maxOutputBytes = options.maxOutputBytes ?? 64_000;
    this.maxCodeBytes = options.maxCodeBytes ?? 128_000;
    this.hostEnv = options.hostEnv;
    this.bunExecutable = options.bunExecutable?.trim() || process.execPath;
    assertPositiveInteger("maxTimeoutMs", this.maxTimeoutMs);
    assertPositiveInteger("maxOutputBytes", this.maxOutputBytes);
    assertPositiveInteger("maxCodeBytes", this.maxCodeBytes);
    this.onProcessExit = () => {
      this.dispose();
    };
    process.once("exit", this.onProcessExit);
  }

  dispose(): void {
    process.removeListener("exit", this.onProcessExit);
    if (this.warmPython) {
      this.terminatePythonProcess(this.warmPython);
      this.warmPython = null;
    }
  }

  private async spawnPythonProcess(): Promise<WarmPyodideWorker> {
    const workDir = mkdtempSync(join(tmpdir(), "anvil-pyodide-"));
    const safeEnv = buildMinimalSafeEnv(workDir, this.hostEnv ?? process.env);

    let resolveSocket!: (socket: Socket) => void;
    let rejectSocket!: (error: unknown) => void;
    const socketPromise = new Promise<Socket>((resolve, reject) => {
      resolveSocket = resolve;
      rejectSocket = reject;
    });

    const handle: WarmPyodideWorker = {
      proc: undefined as unknown as ReturnType<typeof Bun.spawn>,
      server: undefined as unknown as Server,
      socketPromise,
      workDir,
      onResponse: null,
      onExit: null,
      killed: false,
    };

    const server = createServer((socket) => {
      server.close();
      let buffer = "";
      socket.setEncoding("utf8");
      socket.on("data", (chunk: string) => {
        buffer += chunk;
        while (true) {
          const newline = buffer.indexOf("\n");
          if (newline < 0) break;
          const line = buffer.slice(0, newline).trim();
          buffer = buffer.slice(newline + 1);
          if (!line) continue;
          try {
            const parsed = JSON.parse(line) as PyodideWorkerResponse;
            handle.onResponse?.(parsed);
          } catch {
            // Ignore malformed line.
          }
        }
      });
      resolveSocket(socket);
    });
    handle.server = server;

    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(0, "127.0.0.1", () => resolve());
    });
    const addr = server.address();
    const port = typeof addr === "object" && addr ? addr.port : 0;

    const proc = Bun.spawn([this.bunExecutable, "run", PYODIDE_RUNNER_PATH, String(port)], {
      cwd: workDir,
      env: safeEnv,
      stdin: "ignore",
      stdout: "ignore",
      stderr: "ignore",
    });
    handle.proc = proc;

    void proc.exited.then((code) => {
      handle.killed = true;
      rejectSocket(new Error(`Pyodide sandbox process exited (code ${code})`));
      try {
        server.close();
      } catch {
        // Already closed.
      }
      handle.onExit?.(code);
      try {
        rmSync(handle.workDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 25 });
      } catch {
        // Ignore transient Windows dir lock on shutdown.
      }
    }).catch(() => undefined);

    return handle;
  }

  private async acquirePythonProcess(): Promise<WarmPyodideWorker> {
    if (this.warmPython && !this.warmPython.killed) {
      const handle = this.warmPython;
      this.warmPython = null;
      return handle;
    }
    return this.spawnPythonProcess();
  }

  private releasePythonProcess(handle: WarmPyodideWorker): void {
    handle.onResponse = null;
    handle.onExit = null;
    if (!handle.killed && !this.warmPython) {
      this.warmPython = handle;
    } else {
      this.terminatePythonProcess(handle);
    }
  }

  private terminatePythonProcess(handle: WarmPyodideWorker): void {
    handle.onResponse = null;
    handle.onExit = null;
    if (!handle.killed) {
      handle.killed = true;
      try {
        handle.server.close();
      } catch {
        // Already closed.
      }
      try {
        handle.proc.kill(9);
      } catch {
        // Process already exited.
      }
    }
  }

  async run(request: CodeSandboxRequest): Promise<CodeSandboxResult> {
    if (request.networkEnabled !== false) {
      throw new Error("Sandbox network access is disabled by policy");
    }
    if (
      request.language !== "python" &&
      request.language !== "javascript" &&
      request.language !== "typescript"
    ) {
      throw new Error(`Unsupported sandbox language: ${String(request.language)}`);
    }
    assertPositiveInteger("timeoutMs", request.timeoutMs);
    assertPositiveInteger("maxOutputBytes", request.maxOutputBytes);
    if (Buffer.byteLength(request.code, "utf8") > this.maxCodeBytes) {
      throw new Error(`Sandbox code exceeded the ${this.maxCodeBytes}-byte limit`);
    }
    if (request.signal?.aborted) {
      throw abortReason(request.signal);
    }

    const timeoutMs = Math.min(request.timeoutMs, this.maxTimeoutMs);
    const outputLimit = Math.min(request.maxOutputBytes, this.maxOutputBytes);
    const files = prepareSandboxFiles(request.files);

    if (request.language === "python") {
      return this.runPython(request.code, files, timeoutMs, outputLimit, request.signal, request.onResource);
    }
    return this.runBunScript(
      request.language,
      request.code,
      files,
      timeoutMs,
      outputLimit,
      request.signal,
      request.onResource,
    );
  }

  private async runPython(
    code: string,
    files: Array<[string, Uint8Array]>,
    timeoutMs: number,
    maxOutputBytes: number,
    signal?: AbortSignal,
    onResource?: (resource: TurnResourceHandle) => void,
  ): Promise<CodeSandboxResult> {
    const startedAt = performance.now();
    const runId = crypto.randomUUID();
    const handle = await this.acquirePythonProcess();

    return new Promise<CodeSandboxResult>((resolve, reject) => {
      let settled = false;
      let timer: ReturnType<typeof setTimeout> | undefined;

      const cleanupListeners = () => {
        if (timer !== undefined) {
          clearTimeout(timer);
          timer = undefined;
        }
        signal?.removeEventListener("abort", onAbort);
      };

      const failAndTerminate = (error: unknown) => {
        if (settled) return;
        settled = true;
        cleanupListeners();
        this.terminatePythonProcess(handle);
        reject(error);
      };

      const onAbort = () => {
        failAndTerminate(signal ? abortReason(signal) : new DOMException("Sandbox run aborted", "AbortError"));
      };

      const resource: TurnResourceHandle = {
        id: `wasm-py-${runId.slice(0, 12)}`,
        onTurnEnded: async () => {
          if (!settled) {
            failAndTerminate(new DOMException("Sandbox run aborted", "AbortError"));
          }
        },
      };
      onResource?.(resource);

      if (signal?.aborted) {
        onAbort();
        return;
      }
      signal?.addEventListener("abort", onAbort, { once: true });

      timer = setTimeout(() => {
        failAndTerminate(new SandboxTimeoutError(timeoutMs));
      }, timeoutMs);

      handle.onResponse = (msg: PyodideWorkerResponse) => {
        if (msg.id !== runId || settled) return;
        if (msg.type === "output_limit") {
          failAndTerminate(new SandboxOutputLimitError(maxOutputBytes));
          return;
        }
        if (msg.type === "fatal") {
          failAndTerminate(new Error(msg.message));
          return;
        }
        settled = true;
        cleanupListeners();
        this.releasePythonProcess(handle);
        resolve({
          stdout: msg.stdout,
          stderr: msg.stderr,
          exitCode: msg.exitCode,
          durationMs: Math.round((performance.now() - startedAt) * 100) / 100,
          artifacts: [],
        });
      };

      handle.onExit = (exitCode: number) => {
        if (!settled) {
          failAndTerminate(new Error(`Pyodide sandbox process exited unexpectedly (code ${exitCode})`));
        }
      };

      const payload: PyodideWorkerRunMessage = {
        type: "run",
        id: runId,
        code,
        files: files.map(([relPath, bytes]) => [relPath, Buffer.from(bytes).toString("base64")]),
        maxOutputBytes,
      };

      void handle.socketPromise.then((socket) => {
        if (settled) return;
        socket.write(`${JSON.stringify(payload)}\n`);
      }, (error) => {
        failAndTerminate(error);
      });
    });
  }

  private async runBunScript(
    language: "javascript" | "typescript",
    code: string,
    files: Array<[string, Uint8Array]>,
    timeoutMs: number,
    maxOutputBytes: number,
    signal?: AbortSignal,
    onResource?: (resource: TurnResourceHandle) => void,
  ): Promise<CodeSandboxResult> {
    const startedAt = performance.now();
    const runId = crypto.randomUUID().slice(0, 12);
    const workDir = mkdtempSync(join(tmpdir(), "anvil-wasm-js-"));
    const ext = language === "typescript" ? "ts" : "mjs";
    const entryFile = join(workDir, `_anvil_entry_${runId}.${ext}`);

    let proc: ReturnType<typeof Bun.spawn> | undefined;
    let exited = false;
    let timedOut = false;
    let aborted = false;
    let outputExceeded = false;
    let timer: ReturnType<typeof setTimeout> | undefined;

    const killProcess = () => {
      if (proc && !exited) {
        try {
          proc.kill(9);
        } catch {
          // Process may have already exited.
        }
      }
    };

    const onAbort = () => {
      aborted = true;
      killProcess();
    };

    const resource: TurnResourceHandle = {
      id: `local-bun-${runId}`,
      onTurnEnded: async () => {
        if (!exited) {
          aborted = true;
        }
        killProcess();
        await proc?.exited.catch(() => undefined);
        try {
          rmSync(workDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 25 });
        } catch {
          // Ignore transient Windows dir lock on shutdown.
        }
      },
    };
    onResource?.(resource);

    try {
      for (const [relPath, bytes] of files) {
        const dest = join(workDir, relPath);
        mkdirSync(dirname(dest), { recursive: true });
        writeFileSync(dest, bytes);
      }
      writeFileSync(entryFile, code, "utf8");

      const safeEnv = buildMinimalSafeEnv(workDir, this.hostEnv ?? process.env);
      proc = Bun.spawn([this.bunExecutable, "run", entryFile], {
        cwd: workDir,
        env: safeEnv,
        stdin: "ignore",
        stdout: "pipe",
        stderr: "pipe",
      });

      if (signal?.aborted) {
        onAbort();
      } else {
        signal?.addEventListener("abort", onAbort, { once: true });
      }

      timer = setTimeout(() => {
        timedOut = true;
        killProcess();
      }, timeoutMs);

      let totalBytes = 0;
      const readLimited = async (
        stream: ReadableStream<Uint8Array> | number | undefined,
      ): Promise<string> => {
        if (!stream || typeof stream === "number") return "";
        const reader = stream.getReader();
        const chunks: Uint8Array[] = [];
        try {
          while (true) {
            const { value, done } = await reader.read();
            if (done) break;
            if (!value || value.byteLength === 0) {
              // Bun on Windows can repeatedly return empty pipe chunks when
              // a child is killed. Yield so exit and timeout handlers can run.
              if (exited || timedOut || aborted || outputExceeded) break;
              await Bun.sleep(1);
              continue;
            }
            totalBytes += value.byteLength;
            if (totalBytes > maxOutputBytes) {
              outputExceeded = true;
              killProcess();
              await reader.cancel().catch(() => undefined);
              break;
            }
            chunks.push(value);
          }
        } catch {
          // Stream closed when killed.
        } finally {
          reader.releaseLock();
        }
        const total = chunks.reduce((sum, c) => sum + c.byteLength, 0);
        const merged = new Uint8Array(total);
        let offset = 0;
        for (const c of chunks) {
          merged.set(c, offset);
          offset += c.byteLength;
        }
        return new TextDecoder().decode(merged);
      };

      const [stdout, stderr, exitCode] = await Promise.all([
        readLimited(proc.stdout),
        readLimited(proc.stderr),
        proc.exited.then((code) => {
          exited = true;
          return code;
        }),
      ]);

      if (aborted || signal?.aborted) {
        throw signal?.aborted
          ? abortReason(signal)
          : new DOMException("Sandbox run aborted", "AbortError");
      }
      if (timedOut) {
        throw new SandboxTimeoutError(timeoutMs);
      }
      if (outputExceeded) {
        throw new SandboxOutputLimitError(maxOutputBytes);
      }

      return {
        stdout,
        stderr,
        exitCode,
        durationMs: Math.round((performance.now() - startedAt) * 100) / 100,
        artifacts: [],
      };
    } finally {
      if (timer !== undefined) {
        clearTimeout(timer);
      }
      signal?.removeEventListener("abort", onAbort);
      killProcess();
      await proc?.exited.catch(() => undefined);
      try {
        rmSync(workDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 25 });
      } catch {
        // Ignore transient Windows dir lock on shutdown.
      }
    }
  }
}

export function createLocalWasmSandbox(
  options?: LocalWasmSandboxOptions,
): LocalWasmSandbox {
  return new LocalWasmSandbox(options);
}
