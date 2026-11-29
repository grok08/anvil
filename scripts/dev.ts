import type { Subprocess } from "bun";

interface ManagedChild {
  label: string;
  proc: Subprocess;
}

const isWindows = process.platform === "win32";
const children: ManagedChild[] = [];
let shuttingDown = false;

async function pipeLines(
  stream: ReadableStream<Uint8Array> | null,
  prefix: string,
  target: NodeJS.WriteStream,
): Promise<void> {
  if (!stream) return;
  const reader = stream.getReader();
  const decoder = new TextDecoder();
  let buffer = "";

  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      buffer += decoder.decode(value, { stream: true });
      const lines = buffer.split(/\r?\n/);
      buffer = lines.pop() ?? "";
      for (const line of lines) {
        target.write(`${prefix} ${line}\n`);
      }
    }
    const tail = buffer + decoder.decode();
    if (tail.length > 0) {
      target.write(`${prefix} ${tail}\n`);
    }
  } catch {
    // Stream closed during shutdown
  } finally {
    reader.releaseLock();
  }
}

async function killProcessTree(pid: number): Promise<void> {
  if (pid <= 0) return;
  if (isWindows) {
    const killer = Bun.spawn(["taskkill", "/PID", String(pid), "/T", "/F"], {
      stdout: "ignore",
      stderr: "ignore",
    });
    await killer.exited;
    return;
  }
  try {
    process.kill(pid, "SIGTERM");
  } catch {
    // Process already exited
  }
}

async function shutdown(reason: string, exitCode: number = 0): Promise<never> {
  if (shuttingDown) {
    await new Promise(() => {});
  }
  shuttingDown = true;

  if (process.stdin.isTTY && typeof process.stdin.setRawMode === "function") {
    try {
      process.stdin.setRawMode(false);
    } catch {
      // Ignore TTY cleanup errors
    }
  }
  process.stdin.pause();

  process.stdout.write(`\nStopping Anvil dev (${reason})...\n`);

  await Promise.allSettled(
    children.map(async ({ proc }) => {
      if (proc.exitCode === null) {
        await killProcessTree(proc.pid);
      }
    }),
  );

  process.exit(exitCode);
}

function spawnManaged(label: string, cmd: string[]): ManagedChild {
  const proc = Bun.spawn(cmd, {
    cwd: process.cwd(),
    stdin: "ignore",
    stdout: "pipe",
    stderr: "pipe",
    env: process.env,
  });

  const padded = `${label.padEnd(6)} |`;
  void pipeLines(proc.stdout, padded, process.stdout);
  void pipeLines(proc.stderr, padded, process.stderr);

  const entry: ManagedChild = { label, proc };
  children.push(entry);

  void proc.exited.then((code) => {
    if (!shuttingDown) {
      void shutdown(`${label} exited with code ${code}`, code === 0 ? 0 : 1);
    }
  });

  return entry;
}

process.stdout.write(
  "Anvil dev starting — press 'q' (or Ctrl+C) in this terminal to stop both server and web.\n",
);

const webArgs = ["bun", "run", "--filter", "@anvil/web", "dev"];
if (process.env.ANVIL_WEB_PORT?.trim()) {
  webArgs.push("--", "--port", process.env.ANVIL_WEB_PORT.trim());
}

spawnManaged("server", ["bun", "--watch", "apps/server/src/index.ts"]);
spawnManaged("web", webArgs);

process.on("SIGINT", () => {
  void shutdown("SIGINT", 0);
});
process.on("SIGTERM", () => {
  void shutdown("SIGTERM", 0);
});

if (process.stdin.isTTY && typeof process.stdin.setRawMode === "function") {
  process.stdin.setRawMode(true);
}
process.stdin.resume();
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk: string) => {
  if (
    chunk === "q" ||
    chunk === "Q" ||
    chunk === "\u0003" || // Ctrl+C
    chunk === "\u0004" || // Ctrl+D
    chunk.trim().toLowerCase() === "q"
  ) {
    void shutdown("shortcut pressed", 0);
  }
});
