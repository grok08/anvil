// Isolated local Anvil server fixture for the desktop chat integration target.
//
// Uses the existing server app factory, an in-memory repository, a scripted model executor,
// temporary uploads directory and an ephemeral loopback port. It is started and stopped by the
// Rust integration test; no live provider, user database or fixed port is touched.

import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  TurnEngine,
  type ModelStreamChunk,
  type ModelStreamExecutor,
  type ModelStreamMessage,
  type TurnMcpClient,
} from "../../../../../packages/engine/src/index.ts";
import { createMemoryCurator } from "../../../../../packages/memory/src/index.ts";
import { createModelGateway } from "../../../../../packages/models/src/index.ts";
import { createBuiltinSkillRegistry } from "../../../../../packages/skills/src/index.ts";
import { createAnvilServerApp } from "../../../../../apps/server/src/app.ts";
import { SqliteMemoryStore } from "../../../../../apps/server/src/db/memory-store.ts";
import { DagRepository } from "../../../../../apps/server/src/db/repository.ts";

const repo = new DagRepository(":memory:");
const uploadsDir = mkdtempSync(join(tmpdir(), "anvil-desktop-chat-uploads-"));
const memoryStore = new SqliteMemoryStore(repo);
const memory = createMemoryCurator({ store: memoryStore });
const gateway = createModelGateway({
  openCodeGo: { apiKey: "test-key", baseUrl: "http://127.0.0.1:1" },
  env: {},
});
const skills = await createBuiltinSkillRegistry();

// In-process MCP tool client so the approval flow exercises the engine's canonical approval
// handshake without spawning an extra child process.
const mcp: TurnMcpClient = {
  listTools() {
    return [
      {
        name: "mcp__notes__write_note",
        server: "notes",
        toolName: "write_note",
        description: "Update the stored in-memory note.",
        inputSchema: {
          type: "object",
          properties: {
            content: { type: "string" },
          },
          required: ["content"],
        },
        readOnly: false,
        trust: "ask",
      },
    ];
  },
  async callTool(request) {
    const content = String(request.args.content ?? "");
    return {
      text: `Saved note "default": ${content}`,
      isError: false,
    };
  },
};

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

async function waitForAbort(signal: AbortSignal): Promise<void> {
  if (signal.aborted) {
    return;
  }
  await new Promise<void>((resolve) => {
    signal.addEventListener("abort", () => resolve(), { once: true });
  });
}

// Deterministic continuation gate controlled by a `continue` line on stdin so tests never
// depend on wall-clock sleeps between the first visible delta and final completion.
let continueQueued = false;
const continueWaiters: Array<() => void> = [];
function signalContinue(): void {
  if (continueWaiters.length === 0) {
    continueQueued = true;
    return;
  }
  for (const resolve of continueWaiters.splice(0)) {
    resolve();
  }
}
function waitForContinueOrAbort(signal: AbortSignal): Promise<void> {
  if (signal.aborted) {
    return Promise.resolve();
  }
  if (continueQueued) {
    continueQueued = false;
    return Promise.resolve();
  }
  return new Promise<void>((resolve) => {
    let settled = false;
    const done = (): void => {
      if (settled) {
        return;
      }
      settled = true;
      signal.removeEventListener("abort", done);
      const index = continueWaiters.indexOf(done);
      if (index >= 0) {
        continueWaiters.splice(index, 1);
      }
      resolve();
    };
    continueWaiters.push(done);
    signal.addEventListener("abort", done, { once: true });
  });
}

const streamExecutor: ModelStreamExecutor = (req) => {
  const lastUser = lastUserText(req.messages);
  async function* chunks(): AsyncIterable<ModelStreamChunk> {
    if (req.system.includes("strict answer verifier")) {
      yield {
        type: "text-delta",
        text: '{"pass":false,"issues":["Replace the provisional draft with the corrected final answer."]}',
      };
      return;
    }
    if (req.system.includes("Revision pass:")) {
      yield {
        type: "text-delta",
        text: "Corrected final answer after genuine replacement.",
      };
      return;
    }
    if (lastUser.includes("REPLACE_TURN")) {
      yield {
        type: "text-delta",
        text: "Provisional draft that must disappear after replacement. ",
      };
      await waitForContinueOrAbort(req.abortSignal);
      if (req.abortSignal.aborted) {
        return;
      }
      yield {
        type: "text-delta",
        text: "STALE_SUFFIX should be discarded and never reappear after replacement. ".repeat(12),
      };
      return;
    }
    if (lastUser.includes("FAST_TURN")) {
      yield {
        type: "text-delta",
        text: "Fast completed answer for the second thread.",
      };
      return;
    }

    if (lastUser.includes("SLOW_TURN")) {
      yield { type: "reasoning-delta", text: "Planning slow fixture turn." };
      yield { type: "text-delta", text: "Slow partial answer before " };
      await waitForContinueOrAbort(req.abortSignal);
      if (req.abortSignal.aborted) {
        return;
      }
      yield { type: "text-delta", text: "additional old output after conflict " };
      await waitForAbort(req.abortSignal);
      return;
    }

    if (lastUser.includes("APPROVAL_TURN")) {
      const writeTool = req.tools?.["mcp__notes__write_note"];
      if (writeTool?.execute) {
        const exec = writeTool.execute as unknown as (
          input: Record<string, unknown>,
          options: {
            toolCallId: string;
            messages: [];
            abortSignal: AbortSignal;
          },
        ) => Promise<unknown>;
        const output = await exec(
          { content: "approved-by-desktop" },
          {
            toolCallId: "tc_desktop_chat_approval",
            messages: [],
            abortSignal: req.abortSignal,
          },
        );
        yield {
          type: "text-delta",
          text: `Approval completed: ${JSON.stringify(output)}`,
        };
      } else {
        yield { type: "text-delta", text: "No notes tool available." };
      }
      return;
    }

    const steered = lastUser.includes("STEER_CONTINUE");
    const prefix = steered
      ? "Steered continuation partial "
      : "Visible delta before completion ";
    const suffix = steered
      ? "and completed steering branch."
      : "and saved final answer.";
    yield { type: "reasoning-delta", text: `Reasoning about: ${lastUser}` };
    yield { type: "text-delta", text: prefix };
    await waitForContinueOrAbort(req.abortSignal);
    if (req.abortSignal.aborted) {
      return;
    }
    yield { type: "text-delta", text: suffix };
  }
  return {
    chunks: chunks(),
    async getUsage() {
      return {
        inputTokens: 40,
        outputTokens: 20,
        reasoningTokens: 8,
        cachedInputTokens: 0,
        totalTokens: 60,
      };
    },
  };
};

const engine = new TurnEngine({
  gateway,
  skills,
  memory,
  mcp,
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
  `ANVIL_CHAT_FIXTURE http://${server.hostname}:${server.port}\n`,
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
        } else if (line === "continue") {
          signalContinue();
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
