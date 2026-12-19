// Anvil Desktop local server launcher (packaged build wrapper).
//
// Runs the existing bundled server entry in this same Bun process, verifies the exact
// /api/health contract before announcing readiness to the desktop, and shuts the server down
// through its existing signal handler on `shutdown` or stdin EOF. The build script replaces
// the version placeholder below with the workspace version; no backend source is modified.

import http from "node:http";

const EXPECTED_VERSION = "__ANVIL_VERSION__";
const READY_PREFIX = "ANVIL_SERVER_READY";
const host = process.env.ANVIL_HOST ?? "127.0.0.1";
const portText = process.env.ANVIL_PORT ?? "3001";
const token = process.env.ANVIL_SERVER_TOKEN ?? "";

function fail(message) {
  process.stderr.write(`Anvil desktop launcher: ${message}\n`);
  process.exit(1);
}

function isLoopbackHost(value) {
  const hostText = String(value).trim().toLowerCase().replace(/^\[|\]$/g, "");
  return hostText === "127.0.0.1" || hostText === "localhost" || hostText === "::1";
}

if (!isLoopbackHost(host)) {
  fail("managed server host must be loopback");
}
const port = Number.parseInt(portText, 10);
if (!Number.isInteger(port) || port <= 0 || port > 65535) {
  fail("managed server port is invalid");
}
if (!token || /\s/.test(token)) {
  fail("managed server readiness token is missing or invalid");
}

const EXPECTED_BODY = `{"ok":true,"version":"${EXPECTED_VERSION}"}`;

function probeHealth() {
  return new Promise((resolve, reject) => {
    const request = http.request(
      {
        hostname: host.replace(/^\[|\]$/g, ""),
        port,
        path: "/api/health",
        method: "GET",
        headers: { Accept: "application/json", Connection: "close" },
        timeout: 1000,
      },
      (response) => {
        const chunks = [];
        let size = 0;
        response.on("data", (chunk) => {
          size += chunk.length;
          if (size > 4096) {
            request.destroy(new Error("health response too large"));
            return;
          }
          chunks.push(chunk);
        });
        response.on("error", reject);
        response.on("end", () => {
          try {
            const status = response.statusCode;
            const contentType = String(response.headers["content-type"] ?? "")
              .split(";")[0]
              .trim()
              .toLowerCase();
            const transferEncoding = response.headers["transfer-encoding"];
            const contentLengthText = response.headers["content-length"];
            const body = Buffer.concat(chunks);
            if (status !== 200) {
              reject(new Error("health status mismatch"));
              return;
            }
            if (contentType !== "application/json") {
              reject(new Error("health content type mismatch"));
              return;
            }
            if (transferEncoding !== undefined) {
              reject(new Error("health must use Content-Length framing"));
              return;
            }
            if (
              typeof contentLengthText !== "string" ||
              !/^\d+$/.test(contentLengthText.trim()) ||
              Number.parseInt(contentLengthText, 10) !== body.length
            ) {
              reject(new Error("health Content-Length mismatch"));
              return;
            }
            if (body.toString("utf8") !== EXPECTED_BODY) {
              reject(new Error("health body mismatch"));
              return;
            }
            resolve();
          } catch (error) {
            reject(error);
          }
        });
      },
    );
    request.on("timeout", () => request.destroy(new Error("health request timed out")));
    request.on("error", reject);
    request.end();
  });
}

let readyAnnounced = false;
let shuttingDown = false;

function announceReady() {
  if (readyAnnounced) return;
  readyAnnounced = true;
  process.stdout.write(`${READY_PREFIX} ${token} ${EXPECTED_VERSION}\n`);
}

function requestShutdown() {
  if (shuttingDown) return;
  shuttingDown = true;
  // Use the existing server's SIGINT shutdown handler (mcp.closeAll, server.stop(true), exit 0).
  // Keep a bounded fallback in case the handler cannot run, still inside the desktop budget.
  const fallback = setTimeout(() => {
    process.exit(0);
  }, 4500);
  if (typeof fallback.unref === "function") {
    fallback.unref();
  }
  let emitted = false;
  try {
    emitted = process.emit("SIGINT");
  } catch {
    emitted = false;
  }
  if (!emitted) {
    try {
      process.kill(process.pid, "SIGINT");
    } catch {
      process.exit(0);
    }
  }
}

function watchStdin() {
  let buffer = "";
  process.stdin.setEncoding("utf8");
  process.stdin.on("data", (chunk) => {
    buffer += chunk;
    let newline = buffer.indexOf("\n");
    while (newline >= 0) {
      const line = buffer.slice(0, newline).trim();
      buffer = buffer.slice(newline + 1);
      if (line === "shutdown") {
        requestShutdown();
      }
      newline = buffer.indexOf("\n");
    }
  });
  process.stdin.on("end", requestShutdown);
  process.stdin.on("close", requestShutdown);
  process.stdin.on("error", requestShutdown);
  process.stdin.resume();
}

try {
  await import("./index.js");
} catch (error) {
  const detail = error instanceof Error ? error.message : String(error);
  fail(`could not start bundled server: ${detail.replace(/\s+/g, " ").slice(0, 240)}`);
}

const deadline = Date.now() + 10000;
let healthy = false;
while (Date.now() < deadline) {
  try {
    await probeHealth();
    healthy = true;
    break;
  } catch {
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

if (!healthy) {
  fail("bundled server did not pass its own health verification");
}

announceReady();
watchStdin();
