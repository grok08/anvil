import { describe, expect, test } from "bun:test";
import type { ThreadSnapshot, TurnRecord } from "@anvil/protocol";
import {
  findLatestLeafInSubtree,
  getActiveTurns,
  getBranchInfo,
} from "../src/state/dag.ts";

function makeTurn(id: string, parentTurnId: string | null): TurnRecord {
  return {
    id,
    threadId: "thr_1",
    parentTurnId,
    clientMessageId: `msg_${id}`,
    userText: `Prompt ${id}`,
    status: "completed",
    route: null,
    modelId: "opencode-go/deepseek-v4.1-flash",
    usage: null,
    error: null,
    createdAt: "2026-11-29T00:00:00.000Z",
    completedAt: "2026-11-29T00:00:01.000Z",
    items: [],
    sources: [],
    memoryCitations: [],
    attachments: [],
  };
}

describe("DAG helpers", () => {
  test("computes active branch turns, sibling counts, and subtree leaves", () => {
    const t1 = makeTurn("t1", null);
    const t2a = makeTurn("t2a", "t1");
    const t2b = makeTurn("t2b", "t1");
    const t3a = makeTurn("t3a", "t2a");

    const snapshot: ThreadSnapshot = {
      thread: {
        id: "thr_1",
        userId: "local",
        title: "Test",
        memoryMode: "full",
        activeLeafTurnId: "t2b",
        createdAt: "2026-11-29T00:00:00.000Z",
        updatedAt: "2026-11-29T00:00:01.000Z",
      },
      turns: [t1, t2a, t2b, t3a],
      activePathTurnIds: ["t1", "t2b"],
    };

    expect(getActiveTurns(snapshot).map((t) => t.id)).toEqual(["t1", "t2b"]);
    expect(getBranchInfo(snapshot, t2b)).toEqual({
      index: 1,
      count: 2,
      siblingTurnIds: ["t2a", "t2b"],
    });
    expect(findLatestLeafInSubtree(snapshot.turns, "t2a")).toBe("t3a");
    expect(findLatestLeafInSubtree(snapshot.turns, "t2b")).toBe("t2b");
  });
});
