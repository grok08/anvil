import { createConnection } from "node:net";
import { loadPyodide, type PyodideAPI } from "pyodide";

export interface PyodideWorkerRunMessage {
  type: "run";
  id: string;
  code: string;
  files: Array<[string, string]>; // [relPath, base64Bytes]
  maxOutputBytes: number;
}

export type PyodideWorkerResponse =
  | { type: "result"; id: string; stdout: string; stderr: string; exitCode: number }
  | { type: "output_limit"; id: string }
  | { type: "fatal"; id: string; message: string };

const DEFAULT_ENV = {
  HOME: "/work",
  TMPDIR: "/tmp",
  PATH: "/usr/bin",
  LANG: "C.UTF-8",
};

const port = Number.parseInt(process.argv[2] ?? "0", 10);
if (!Number.isFinite(port) || port <= 0) {
  throw new Error("Missing IPC port");
}

const socket = createConnection({ host: "127.0.0.1", port });
let pyodidePromise: Promise<PyodideAPI> | undefined;

function sendResponse(response: PyodideWorkerResponse): void {
  socket.write(`${JSON.stringify(response)}\n`);
}

function disableNetworkGlobals(): void {
  const blockedFetch = () => {
    throw new Error("Network access is disabled in LocalWasmSandbox");
  };
  const replacements: Array<[string, unknown]> = [
    ["fetch", blockedFetch],
    ["WebSocket", undefined],
    ["XMLHttpRequest", undefined],
    ["EventSource", undefined],
  ];
  for (const [key, value] of replacements) {
    if (key in globalThis) {
      try {
        Object.defineProperty(globalThis, key, {
          value,
          configurable: true,
          writable: false,
        });
      } catch {
        // Ignore non-configurable globals.
      }
    }
  }
}

async function getPyodide(): Promise<PyodideAPI> {
  if (!pyodidePromise) {
    pyodidePromise = (async () => {
      const pyodide = await loadPyodide({ env: DEFAULT_ENV });
      pyodide.FS.mkdirTree("/work");
      pyodide.FS.chdir("/work");
      disableNetworkGlobals();
      return pyodide;
    })();
  }
  return pyodidePromise;
}

function clearDirectory(FS: PyodideAPI["FS"], dir: string): void {
  for (const name of FS.readdir(dir)) {
    if (name === "." || name === "..") continue;
    const target = `${dir}/${name}`;
    const stat = FS.stat(target);
    if (FS.isDir(stat.mode)) {
      clearDirectory(FS, target);
      FS.rmdir(target);
    } else {
      FS.unlink(target);
    }
  }
}

function extractExitCode(error: unknown): number {
  const message = error instanceof Error ? error.message : String(error);
  const match = /SystemExit:\s*(-?\d+)/.exec(message);
  if (match?.[1] !== undefined) {
    return Number.parseInt(match[1], 10);
  }
  if (/SystemExit:\s*None\b/.test(message) || /\bSystemExit\s*$/.test(message)) {
    return 0;
  }
  return 1;
}

async function handleRun(msg: PyodideWorkerRunMessage): Promise<void> {
  let pyodide: PyodideAPI;
  try {
    pyodide = await getPyodide();
  } catch (error) {
    sendResponse({
      type: "fatal",
      id: msg.id,
      message: error instanceof Error ? error.message : String(error),
    });
    return;
  }

  try {
    pyodide.FS.mkdirTree("/work");
    clearDirectory(pyodide.FS, "/work");
    for (const [relPath, b64] of msg.files) {
      const fullPath = `/work/${relPath}`;
      const slash = fullPath.lastIndexOf("/");
      if (slash > "/work".length) {
        pyodide.FS.mkdirTree(fullPath.slice(0, slash));
      }
      pyodide.FS.writeFile(fullPath, Buffer.from(b64, "base64"));
    }
    pyodide.FS.chdir("/work");

    const encoder = new TextEncoder();
    const decoder = new TextDecoder();
    const stdoutChunks: Uint8Array[] = [];
    const stderrChunks: Uint8Array[] = [];
    let totalBytes = 0;
    let limitExceeded = false;

    const append = (target: Uint8Array[], buf: Uint8Array): number => {
      if (limitExceeded) {
        return buf.length;
      }
      totalBytes += buf.byteLength;
      if (totalBytes > msg.maxOutputBytes) {
        limitExceeded = true;
        sendResponse({ type: "output_limit", id: msg.id });
        return buf.length;
      }
      target.push(buf.slice());
      return buf.length;
    };

    pyodide.setStdout({ write: (buf) => append(stdoutChunks, buf) });
    pyodide.setStderr({ write: (buf) => append(stderrChunks, buf) });

    const globals = pyodide.globals.get("dict")();
    let exitCode = 0;
    try {
      await pyodide.runPythonAsync(
        "import os\nos.environ.clear()\nos.environ.update({'HOME': '/work', 'TMPDIR': '/tmp', 'PATH': '/usr/bin', 'LANG': 'C.UTF-8'})\nos.chdir('/work')\n",
        { globals },
      );
      await pyodide.runPythonAsync(msg.code, { globals });
    } catch (error) {
      if (limitExceeded) {
        return;
      }
      if (error && typeof error === "object" && (error as { type?: string }).type === "SystemExit") {
        exitCode = extractExitCode(error);
      } else {
        exitCode = 1;
        const text = error instanceof Error ? error.message : String(error);
        const bytes = encoder.encode(text.endsWith("\n") ? text : `${text}\n`);
        if (totalBytes + bytes.byteLength > msg.maxOutputBytes) {
          limitExceeded = true;
          sendResponse({ type: "output_limit", id: msg.id });
          return;
        }
        totalBytes += bytes.byteLength;
        stderrChunks.push(bytes);
      }
    } finally {
      if (!limitExceeded) {
        try {
          await pyodide.runPythonAsync("import sys\nsys.stdout.flush()\nsys.stderr.flush()");
        } catch {
          // Ignore flush errors if output limit was reached during flush.
        }
      }
      globals.destroy();
    }

    if (limitExceeded) {
      return;
    }

    const concat = (chunks: Uint8Array[]) => {
      const length = chunks.reduce((sum, c) => sum + c.byteLength, 0);
      const merged = new Uint8Array(length);
      let offset = 0;
      for (const chunk of chunks) {
        merged.set(chunk, offset);
        offset += chunk.byteLength;
      }
      return decoder.decode(merged);
    };

    sendResponse({
      type: "result",
      id: msg.id,
      stdout: concat(stdoutChunks),
      stderr: concat(stderrChunks),
      exitCode,
    });
  } catch (error) {
    sendResponse({
      type: "fatal",
      id: msg.id,
      message: error instanceof Error ? error.message : String(error),
    });
  }
}

// Start warming Pyodide immediately on subprocess startup.
void getPyodide().catch(() => undefined);

let buffer = "";
let queue = Promise.resolve();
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
      const msg = JSON.parse(line) as PyodideWorkerRunMessage;
      if (msg?.type === "run") {
        queue = queue.then(() => handleRun(msg));
      }
    } catch (error) {
      sendResponse({
        type: "fatal",
        id: "unknown",
        message: error instanceof Error ? error.message : String(error),
      });
    }
  }
});
socket.on("close", () => {
  process.exit(0);
});
