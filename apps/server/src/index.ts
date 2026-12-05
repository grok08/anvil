import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  createAdaptiveRouter,
  createModelBackedMemoryCurator,
  TurnEngine,
} from "@anvil/engine";
import { createModelGateway, DEFAULT_CHAT_MODEL } from "@anvil/models";
import { createBuiltinSkillRegistry } from "@anvil/skills";
import {
  createDockerCodeSandboxFromEnv,
  createResearchPipelineFromEnv,
} from "@anvil/tools";
import { createAnvilServerApp } from "./app.ts";
import { SqliteMemoryStore } from "./db/memory-store.ts";
import { DagRepository } from "./db/repository.ts";

const repoRoot = resolve(fileURLToPath(new URL(".", import.meta.url)), "..", "..", "..");
const port = Number.parseInt(process.env.ANVIL_PORT ?? "3001", 10);
const hostname = process.env.ANVIL_HOST ?? "127.0.0.1";
const dbPath = process.env.ANVIL_DB_PATH ?? resolve(repoRoot, ".anvil", "anvil.db");
const defaultModelId = process.env.ANVIL_DEFAULT_MODEL ?? DEFAULT_CHAT_MODEL;
const staticDir =
  process.env.ANVIL_WEB_DIST ?? resolve(repoRoot, "apps", "web", "dist");

const gateway = createModelGateway();
const skills = await createBuiltinSkillRegistry();
const router = createAdaptiveRouter({
  gateway,
  fallbackModelId: defaultModelId,
});
const researcher = createResearchPipelineFromEnv();
const sandbox = createDockerCodeSandboxFromEnv();
const repo = new DagRepository(dbPath);
const memoryStore = new SqliteMemoryStore(repo);
const memory = createModelBackedMemoryCurator({
  store: memoryStore,
  gateway,
  extractorModelId: defaultModelId,
});
const engine = new TurnEngine({
  gateway,
  skills,
  router,
  researcher,
  sandbox,
  memory,
  defaultModelId,
});

const app = createAnvilServerApp({
  repo,
  engine,
  gateway,
  skills,
  memoryStore,
  defaultModelId,
  staticDir,
});

const server = Bun.serve({
  port,
  hostname,
  // Turns stream SSE heartbeats every 5 s; this only bounds truly dead sockets.
  idleTimeout: 120,
  fetch: app.fetch,
});

process.stdout.write(
  `Anvil server listening on http://${server.hostname}:${server.port} (db: ${dbPath}, model: ${defaultModelId}, search: ${researcher?.providerName ?? "disabled"}, memory: sqlite, sandbox: ${sandbox ? sandbox.name : "disabled"})\n`,
);

if (sandbox && process.env.ANVIL_SANDBOX_PREPARE !== "off") {
  // Sandbox runs use --pull never, so make images available up front without blocking startup.
  void (async () => {
    if (!(await sandbox.isAvailable())) {
      process.stdout.write(
        "Code sandbox: Docker daemon unreachable; sandbox steps will degrade gracefully until it is available.\n",
      );
      return;
    }
    const images = await sandbox.prepare();
    process.stdout.write(
      `Code sandbox images: ${Object.entries(images)
        .map(([image, state]) => `${image}=${state}`)
        .join(", ")}\n`,
    );
  })();
}
