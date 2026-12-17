// Isolated local Anvil server fixture for the desktop history integration target.
//
// Uses the existing server app factory, an in-memory repository, a deterministic scripted
// model executor, a temporary uploads directory and an ephemeral loopback port. It is started
// and stopped by the Rust integration test; no live provider, user database or fixed port is
// touched.

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  TurnEngine,
  type ModelStreamChunk,
  type ModelStreamExecutor,
  type ModelStreamMessage,
} from "../../../../../packages/engine/src/index.ts";
import { createMemoryCurator } from "../../../../../packages/memory/src/index.ts";
import { createModelGateway } from "../../../../../packages/models/src/index.ts";
import { createBuiltinSkillRegistry } from "../../../../../packages/skills/src/index.ts";
import { createAnvilServerApp } from "../../../../../apps/server/src/app.ts";
import { SqliteMemoryStore } from "../../../../../apps/server/src/db/memory-store.ts";
import { DagRepository } from "../../../../../apps/server/src/db/repository.ts";

const repo = new DagRepository(":memory:");
const uploadsDir = mkdtempSync(join(tmpdir(), "anvil-desktop-history-uploads-"));
const memoryStore = new SqliteMemoryStore(repo);
const memory = createMemoryCurator({ store: memoryStore });
const gateway = createModelGateway({
  openCodeGo: { apiKey: "test-key", baseUrl: "http://127.0.0.1:1" },
  env: {},
});
const skills = await createBuiltinSkillRegistry();

function lastUserText(messages: readonly ModelStreamMessage[]): string {
  const rawContent = messages.at(-1)?.content ?? "";
  if (typeof rawContent === "string") {
    return rawContent;
  }
  return rawContent
    .filter(
      (part): part is { type: "text"; text: string } => part.type === "text",
    )
    .map((part) => part.text)
    .join("\n");
}

const streamExecutor: ModelStreamExecutor = (req) => {
  const lastUser = lastUserText(req.messages);
  async function* chunks(): AsyncIterable<ModelStreamChunk> {
    if (req.system.includes("strict answer verifier")) {
      yield { type: "text-delta", text: '{"pass":true,"issues":[]}' };
      return;
    }
    if (req.system.includes("Revision pass:")) {
      yield { type: "text-delta", text: `History fixture answer for: ${lastUser}` };
      return;
    }
    yield { type: "reasoning-delta", text: `Planning history answer for: ${lastUser}` };
    yield { type: "text-delta", text: `History fixture answer for: ${lastUser}` };
  }
  return {
    chunks: chunks(),
    async getUsage() {
      return {
        inputTokens: 24,
        outputTokens: 12,
        reasoningTokens: 4,
        cachedInputTokens: 0,
        totalTokens: 36,
      };
    },
  };
};

const engine = new TurnEngine({
  gateway,
  skills,
  memory,
  streamExecutor,
});

const app = createAnvilServerApp({
  repo,
  engine,
  gateway,
  skills,
  memoryStore,
  uploadsDir,
});

const server = Bun.serve({
  port: 0,
  hostname: "127.0.0.1",
  fetch: app.fetch,
});

let stopping = false;
const shutdown = async (): Promise<void> => {
  if (stopping) {
    return;
  }
  stopping = true;
  try {
    server.stop(true);
  } catch {
    // Already stopped.
  }
  try {
    repo.close();
  } catch {
    // Already closed.
  }
  try {
    rmSync(uploadsDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 25 });
  } catch {
    // Best-effort temp cleanup.
  }
  process.exit(0);
};

process.once("SIGINT", () => void shutdown());
process.once("SIGTERM", () => void shutdown());

process.stdout.write(
  `ANVIL_HISTORY_FIXTURE http://${server.hostname}:${server.port}\n`,
);

void (async () => {
  const decoder = new TextDecoder();
  let buffer = "";
  try {
    for await (const chunk of Bun.stdin.stream()) {
      buffer += decoder.decode(chunk, { stream: true });
      let newline = buffer.indexOf("\n");
      while (newline >= 0) {
        const line = buffer.slice(0, newline).trim();
        buffer = buffer.slice(newline + 1);
        if (line === "shutdown") {
          await shutdown();
        }
        newline = buffer.indexOf("\n");
      }
      if (buffer.includes("shutdown")) {
        await shutdown();
      }
    }
  } catch {
    // Parent closed the pipe; stop cleanly.
  }
  await shutdown();
})();
