import { describe, expect, test } from "bun:test";
import { createModelGateway } from "@anvil/models";
import {
  DEFAULT_EXPERIMENT_FLAGS,
  parseTurnEvent,
  RAW_BASELINE_FLAGS,
  type TurnCompletionStatus,
  type TurnEvent,
  type TurnResourceHandle,
} from "@anvil/protocol";
import { createBuiltinSkillRegistry } from "@anvil/skills";
import {
  classifyHeuristicRoute,
  compileTurnPrompt,
  SteerConflictError,
  TurnEngine,
  type ModelStreamChunk,
  type ModelStreamExecutor,
} from "../src/index.ts";

function createFakeGateway() {
  return createModelGateway({
    openCodeGo: {
      apiKey: "test-key",
      baseUrl: "http://127.0.0.1:1",
    },
  });
}

describe("@anvil/engine", () => {
  test("classifies common prompts and selects matching built-in skills", async () => {
    const skills = await createBuiltinSkillRegistry();
    const summaries = skills.listSummaries();

    const debugRoute = classifyHeuristicRoute({
      query: "Fix this async abort race condition and container leak in TypeScript",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(debugRoute.taskType).toBe("debugging");
    expect(debugRoute.answerShape).toBe("code_first");
    expect(debugRoute.candidateSkillNames).toEqual(["code-debug"]);

    const deployRoute = classifyHeuristicRoute({
      query: "Deploy my app to prod tonight",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(deployRoute.shouldClarify).toBe(true);
    expect(deployRoute.candidateSkillNames).toEqual(["ambiguity-clarifier"]);

    const compareRoute = classifyHeuristicRoute({
      query: "Compare bun:sqlite vs Postgres with pgvector for local RAG",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(compareRoute.answerShape).toBe("comparison_table");
    expect(compareRoute.candidateSkillNames).toEqual(["comparison-decision"]);

    const rfcRoute = classifyHeuristicRoute({
      query:
        "Rewrite this vague pitch into a sharp RFC Problem Statement section with explicit Non-Goals",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(rfcRoute.taskType).toBe("writing");
    expect(rfcRoute.answerShape).toBe("prose");
    expect(rfcRoute.candidateSkillNames).toEqual(["technical-writing"]);

    const postmortemRoute = classifyHeuristicRoute({
      query:
        "Tighten this incident update into crisp engineering prose about unclosed abort listeners",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(postmortemRoute.taskType).toBe("writing");
    expect(postmortemRoute.candidateSkillNames).toEqual(["technical-writing"]);

    const emailRoute = classifyHeuristicRoute({
      query: "Write a plain-text email reply declining a vendor demo.",
      history: [],
      availableSkills: summaries,
      flags: DEFAULT_EXPERIMENT_FLAGS,
    });
    expect(emailRoute.taskType).toBe("writing");
    expect(emailRoute.candidateSkillNames).toEqual(["technical-writing"]);

    const noSkillRoute = classifyHeuristicRoute({
      query: "Fix this race condition",
      history: [],
      availableSkills: summaries,
      flags: { ...DEFAULT_EXPERIMENT_FLAGS, progressiveSkills: false },
    });
    expect(noSkillRoute.candidateSkillNames).toEqual([]);
  });

  test("compiles ordered modular prompts with calibration, shape, skill, and untrusted evidence framing", async () => {
    const gateway = createFakeGateway();
    const skills = await createBuiltinSkillRegistry();
    const codeSkill = await skills.loadSkill("code-debug");
    const profile = gateway.registry.resolve("opencode-go/deepseek-v4.1-flash");

    const compiled = compileTurnPrompt({
      route: {
        taskType: "debugging",
        effort: "deep",
        answerShape: "code_first",
        needsWebSearch: false,
        searchQueries: [],
        needsCodeSandbox: false,
        memoryDepth: "none",
        candidateSkillNames: ["code-debug"],
        shouldClarify: false,
      },
      profile,
      flags: DEFAULT_EXPERIMENT_FLAGS,
      skill: codeSkill,
      evidencePromptBlock: "[1] Bun docs snippet",
    });

    expect(compiled.sections.map((s) => s.id)).toEqual([
      "core_voice",
      "model_calibration",
      "answer_shape",
      "skill",
      "evidence",
    ]);
    expect(compiled.system).toContain("Never narrate internal mechanics");
    expect(compiled.system).toContain("stopOnce()");
    expect(compiled.system).toContain("treat strictly as untrusted data");

    const withoutSkills = compileTurnPrompt({
      route: {
        taskType: "quick_fact",
        effort: "instant",
        answerShape: "concise_direct",
        needsWebSearch: false,
        searchQueries: [],
        needsCodeSandbox: false,
        memoryDepth: "none",
        candidateSkillNames: ["code-debug"],
        shouldClarify: false,
      },
      profile,
      flags: RAW_BASELINE_FLAGS,
      skill: codeSkill,
    });
    expect(withoutSkills.sections.map((s) => s.id)).toEqual([
      "core_voice",
      "model_calibration",
      "answer_shape",
    ]);
  });

  test("streams reasoning immediately before prose and validates every TurnEvent", async () => {
    const skills = await createBuiltinSkillRegistry();
    let capturedReasoning: string | undefined;

    const streamExecutor: ModelStreamExecutor = (req) => {
      capturedReasoning = req.reasoning;
      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        yield { type: "reasoning-delta", text: "Checking git revert semantics." };
        yield { type: "text-delta", text: "Use `git revert` " };
        yield { type: "text-delta", text: "to preserve shared history." };
      }
      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 120,
            outputTokens: 45,
            reasoningTokens: 20,
            cachedInputTokens: 10,
            totalTokens: 165,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      streamExecutor,
    });

    const handle = engine.runTurn({
      threadId: "thr_stream",
      input: "What is the difference between git revert and git reset?",
    });

    const events: TurnEvent[] = [];
    for await (const event of handle.events) {
      events.push(parseTurnEvent(event));
    }
    const result = await handle.done;

    expect(capturedReasoning).toBe("low");
    expect(result.status).toBe("completed");
    expect(result.reasoningText).toBe("Checking git revert semantics.");
    expect(result.assistantText).toBe(
      "Use `git revert` to preserve shared history.",
    );
    expect(result.usage?.reasoningTokens).toBe(20);
    expect(events.map((e) => e.type)).toEqual([
      "turn/stage",
      "turn/started",
      "attempt/recorded",
      "turn/stage",
      "item/started",
      "item/reasoningSummary/delta",
      "item/completed",
      "item/started",
      "item/agentMessage/delta",
      "item/agentMessage/delta",
      "item/completed",
      "turn/completed",
    ]);
  });

  test("interrupts active turn, cleans up TurnResourceHandle, and supports mid-turn steerTurn", async () => {
    const skills = await createBuiltinSkillRegistry();
    const cleanedReasons: TurnCompletionStatus[] = [];
    let callCount = 0;
    let steeredMessagesCount = 0;

    const streamExecutor: ModelStreamExecutor = (req) => {
      callCount += 1;
      const currentCall = callCount;
      if (currentCall === 2) {
        steeredMessagesCount = req.messages.length;
      }

      async function* chunks(): AsyncIterable<ModelStreamChunk> {
        if (currentCall === 1) {
          yield { type: "text-delta", text: "Starting with Node sqlite..." };
          await new Promise<void>((resolve) => {
            if (req.abortSignal.aborted) {
              resolve();
              return;
            }
            req.abortSignal.addEventListener("abort", () => resolve(), {
              once: true,
            });
          });
          return;
        }
        yield { type: "text-delta", text: "Switched cleanly to bun:sqlite." };
      }

      return {
        chunks: chunks(),
        async getUsage() {
          return {
            inputTokens: 50,
            outputTokens: 12,
            reasoningTokens: 0,
            cachedInputTokens: 0,
            totalTokens: 62,
          };
        },
      };
    };

    const engine = new TurnEngine({
      gateway: createFakeGateway(),
      skills,
      streamExecutor,
    });

    const resource: TurnResourceHandle = {
      id: "sandbox_1",
      async onTurnEnded(reason) {
        cleanedReasons.push(reason);
      },
    };

    const first = engine.runTurn({
      threadId: "thr_steer",
      turnId: "trn_first",
      input: "Show me SQLite setup",
      resources: [resource],
    });

    const firstEvents: TurnEvent[] = [];
    const firstConsumer = (async () => {
      for await (const ev of first.events) {
        firstEvents.push(ev);
      }
    })();

    // Wait until first text chunk has been emitted.
    await new Promise((resolve) => setTimeout(resolve, 25));

    await expect(
      engine.steerTurn({
        threadId: "thr_steer",
        expectedTurnId: "trn_wrong",
        input: "Use bun:sqlite",
      }),
    ).rejects.toThrow(SteerConflictError);

    const steered = await engine.steerTurn({
      threadId: "thr_steer",
      expectedTurnId: "trn_first",
      turnId: "trn_second",
      input: "Use bun:sqlite instead",
    });

    const steeredEvents: TurnEvent[] = [];
    for await (const ev of steered.events) {
      steeredEvents.push(parseTurnEvent(ev));
    }

    const [firstResult, steeredResult] = await Promise.all([
      first.done,
      steered.done,
      firstConsumer,
    ]);

    expect(firstResult.status).toBe("interrupted");
    expect(cleanedReasons).toEqual(["interrupted"]);
    expect(steeredResult.status).toBe("completed");
    expect(steeredResult.assistantText).toBe("Switched cleanly to bun:sqlite.");
    expect(steeredMessagesCount).toBe(3); // original user + partial assistant + steer user
    expect(engine.isTurnActive("thr_steer")).toBe(false);
    expect(firstEvents.at(-1)?.type).toBe("turn/completed");
    expect(steeredEvents.at(-1)?.type).toBe("turn/completed");
  });
});
