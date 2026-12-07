#!/usr/bin/env bun
/**
 * Post-deploy smoke check for the self-hosted compose stack.
 *
 * Usage:
 *   bun run smoke:compose [baseUrl]
 *
 * Waits up to 120s for the server, then verifies the API health payload and the
 * static web shell. It intentionally performs no model turns, so it costs
 * nothing beyond container startup.
 */
const base = (
  process.argv[2] ??
  process.env.ANVIL_BASE_URL ??
  "http://localhost:3001"
).replace(/\/$/, "");
const deadline = Date.now() + 120_000;
let lastError: unknown = null;

while (Date.now() < deadline) {
  try {
    const health = await fetch(`${base}/api/health`);
    if (!health.ok) {
      throw new Error(`GET /api/health returned ${health.status}`);
    }
    const payload = (await health.json()) as { ok?: boolean; version?: string };
    if (payload.ok !== true) {
      throw new Error(`health payload was not ok: ${JSON.stringify(payload)}`);
    }

    const root = await fetch(base);
    if (!root.ok) {
      throw new Error(`GET / returned ${root.status}`);
    }

    console.log(
      `compose smoke OK: ${base} (version ${payload.version ?? "unknown"})`,
    );
    process.exit(0);
  } catch (error) {
    lastError = error;
    await Bun.sleep(2_000);
  }
}

console.error(
  `compose smoke FAILED after 120s: ${
    lastError instanceof Error ? lastError.message : String(lastError)
  }`,
);
process.exit(1);
