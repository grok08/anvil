// Controllable fake managed server child for the server_lifecycle integration target.
//
// It implements the desktop's private launcher contract (readiness token line on stdout,
// public GET /api/health, graceful `shutdown` / stdin EOF) and deterministic test modes for
// identity mismatch, wrong listeners, crashes, timeouts and restart data survival. It never
// touches user data outside the explicit ANVIL_DB_PATH / ANVIL_UPLOADS_DIR paths passed by the
// isolated test.

import {
  appendFileSync,
  closeSync,
  existsSync,
  mkdirSync,
  readFileSync,
  writeFileSync,
} from "node:fs";
import { spawn } from "node:child_process";
import { createServer } from "node:net";
import { dirname, join } from "node:path";

const mode = process.env.FAKE_SERVER_MODE ?? "normal";
const host = process.env.ANVIL_HOST ?? "127.0.0.1";
const port = Number.parseInt(process.env.ANVIL_PORT ?? "0", 10);
const token = process.env.ANVIL_SERVER_TOKEN ?? "";
const dbPath = process.env.ANVIL_DB_PATH ?? "";
const uploadsDir = process.env.ANVIL_UPLOADS_DIR ?? "";
const logPath = process.env.FAKE_SERVER_LOG ?? "";
const readyVersion =
  process.env.FAKE_SERVER_READY_VERSION ??
  (mode === "wrong_ready_version" ? "9.9.9" : "0.1.0");
const healthVersion =
  process.env.FAKE_SERVER_HEALTH_VERSION ??
  (mode === "wrong_health_version" ? "9.9.9" : "0.1.0");
const readyToken =
  process.env.FAKE_SERVER_READY_TOKEN ??
  (mode === "wrong_ready_token" ? "wrong-token" : token);

function log(line: string): void {
  if (!logPath) return;
  try {
    appendFileSync(logPath, `${line}\n`);
  } catch {
    // Best-effort diagnostic log in the ignored target tree.
  }
}

log(`spawn pid=${process.pid} port=${port} db=${dbPath} uploads=${uploadsDir}`);

const secretMarker = process.env.FAKE_SERVER_SECRET_MARKER ?? "";
if (secretMarker) {
  process.stdout.write(`child stdout marker ${secretMarker}\n`);
  process.stderr.write(`child stderr marker ${secretMarker}\n`);
}

if (mode === "crash_on_start") {
  if (secretMarker) await Bun.sleep(50);
  process.stderr.write("fake server intentional startup crash\n");
  log("crash-on-start");
  process.exit(3);
}

const failOncePath = process.env.FAKE_SERVER_FAIL_ONCE ?? "";
if (failOncePath && !existsSync(failOncePath)) {
  writeFileSync(failOncePath, "failed-once");
  process.stderr.write("fake server first launch failure\n");
  log("fail-once");
  process.exit(4);
}

if (mode === "hang_start") {
  log("hang");
  await new Promise<never>(() => {});
}

if (dbPath) {
  mkdirSync(dirname(dbPath), { recursive: true });
  if (!existsSync(dbPath)) writeFileSync(dbPath, "");
}
if (uploadsDir) {
  mkdirSync(uploadsDir, { recursive: true });
  writeFileSync(`${uploadsDir}/.fake-ready`, "ok");
}

function json(body: string, status = 200): Response {
  return new Response(body, {
    status,
    headers: { "Content-Type": "application/json; charset=utf-8" },
  });
}

let stopping = false;
let server: ReturnType<typeof Bun.serve> | undefined;
let rawServer: ReturnType<typeof createServer> | undefined;

async function shutdown(): Promise<void> {
  if (stopping) return;
  stopping = true;
  log("shutdown");
  try {
    rawServer?.close();
  } catch {
    // Already stopped.
  }
  try {
    server?.stop(true);
  } catch {
    // Already stopped.
  }
  log("stopped");
  process.exit(0);
}

if (mode === "slow_drip_health") {
  rawServer = createServer((socket) => {
    socket.once("data", () => {
      const body = '{"ok":true,"version":"0.1.0"}';
      socket.write(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n" +
          `Content-Length: ${body.length}\r\nConnection: close\r\n\r\n`,
      );
      let index = 0;
      const timer = setInterval(() => {
        if (index >= body.length) {
          clearInterval(timer);
          socket.end();
          return;
        }
        socket.write(body[index++]);
      }, 80);
      socket.on("close", () => clearInterval(timer));
    });
  });
  await new Promise<void>((resolve, reject) => {
    rawServer!.once("error", reject);
    rawServer!.listen(port, host, () => resolve());
  });
}

if (mode !== "no_ready_permanent" && mode !== "slow_drip_health") {
  server = Bun.serve({
    hostname: host,
    port,
    idleTimeout: 10,
    async fetch(request) {
      const url = new URL(request.url);
      const pathname = url.pathname;
      log(`request ${request.method} ${pathname}`);
      if (pathname === "/api/health") {
        if (mode === "wrong_health_payload") {
          return new Response("<html><body>not anvil</body></html>", {
            status: 200,
            headers: { "Content-Type": "text/html" },
          });
        }
        if (mode === "malformed_health_payload") {
          return new Response('{"ok":truegarbage,"version":"0.1.0"}', {
            status: 200,
            headers: { "Content-Type": "application/json" },
          });
        }
        return json(JSON.stringify({ ok: true, version: healthVersion }));
      }
      if (pathname === "/api/models") {
        return json(
          JSON.stringify({
            defaultModelId: "auto",
            models: [],
            skills: [],
            quota: null,
          }),
        );
      }
      if (pathname === "/api/projects") {
        return json(JSON.stringify({ projects: [] }));
      }
      if (pathname === "/api/threads") {
        return json(JSON.stringify({ threads: [] }));
      }
      if (pathname === "/api/test/data") {
        if (request.method === "POST") {
          const body = await request.text();
          if (dbPath) writeFileSync(dbPath, body);
          return json(JSON.stringify({ saved: true, bytes: body.length }));
        }
        const data = dbPath && existsSync(dbPath) ? readFileSync(dbPath, "utf8") : "";
        return json(JSON.stringify({ data }));
      }
      if (pathname === "/api/test/crash") {
        log("crash-request");
        setTimeout(() => process.exit(23), 30);
        return json(JSON.stringify({ crashing: true }));
      }
      return json(JSON.stringify({ error: "NotFound" }), 404);
    },
  });
}

if (mode === "slow_ready") {
  const delay = Number.parseInt(process.env.FAKE_SERVER_DELAY_MS ?? "500", 10);
  await new Promise<void>((resolve) => setTimeout(resolve, delay));
}

if (
  mode !== "no_ready" &&
  mode !== "no_ready_permanent" &&
  mode !== "ready_no_health"
) {
  log(`ready pid=${process.pid}`);
  process.stdout.write(`ANVIL_SERVER_READY ${readyToken} ${readyVersion}\n`);
}

if (mode === "early_stdout_close") {
  await Bun.sleep(50);
  log("closing-stdout");
  try {
    closeSync(1);
  } catch {
    log("close-stdout-failed");
  }
  setTimeout(() => {
    log("delayed-crash");
    process.exit(26);
  }, 700);
}

if (mode === "crash_with_held_pipe" || mode === "ignore_shutdown_held_pipe") {
  const holderMs = Number.parseInt(process.env.FAKE_SERVER_HOLDER_MS ?? "1200", 10);
  const holderScript = join(import.meta.dir, "pipe_holder.ts");
  // Detached descendant inherits stdout/stderr handles for a bounded lifetime, simulating a
  // launcher descendant that keeps the pipes open after the owned child exits.
  const holder = spawn(
    process.execPath,
    [holderScript, logPath, holderMs.toString()],
    {
      stdio: ["ignore", "inherit", "inherit"],
      detached: true,
    },
  );
  holder.unref();
  log(`holder pid=${holder.pid}`);
  if (mode === "crash_with_held_pipe") {
    setTimeout(() => {
      log("crash-with-held-pipe");
      process.exit(27);
    }, 200);
  }
}

if (mode === "ignore_shutdown" || mode === "ignore_shutdown_held_pipe") {
  await new Promise<never>(() => {});
}

const decoder = new TextDecoder();
let buffer = "";
try {
  for await (const chunk of Bun.stdin.stream()) {
    buffer += decoder.decode(chunk as Uint8Array, { stream: true });
    let newline = buffer.indexOf("\n");
    while (newline >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (line === "shutdown") {
        await shutdown();
      }
      newline = buffer.indexOf("\n");
    }
  }
} catch {
  // Parent closed stdin; treat as shutdown.
}
log("stdin-eof");
await shutdown();
