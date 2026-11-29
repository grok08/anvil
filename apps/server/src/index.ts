import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  createAdaptiveRouter,
  createModelBackedMemoryCurator,
  TurnEngine,
} from "@anvil/engine";
import { createModelGateway, DEFAULT_CHAT_MODEL } from "@anvil/models";
import { createBuiltinSkillRegistry } from "@anvil/skills";
import { createResearchPipelineFromEnv } from "@anvil/tools";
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
  fetch: app.fetch,
});

process.stdout.write(
  `Anvil server listening on http://${server.hostname}:${server.port} (db: ${dbPath}, model: ${defaultModelId}, search: ${researcher?.providerName ?? "disabled"}, memory: sqlite)\n`,
);
