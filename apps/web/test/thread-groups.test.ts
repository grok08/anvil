import { describe, expect, test } from "bun:test";
import type { ThreadSummary } from "@anvil/protocol";
import {
  filterThreads,
  groupThreadsByRecency,
  isEmptyThread,
  threadTimestamp,
} from "../src/lib/thread-groups.ts";

function thread(
  id: string,
  updatedAt: string,
  overrides: Partial<ThreadSummary> = {},
): ThreadSummary {
  return {
    id,
    userId: "user",
    projectId: null,
    title: id,
    memoryMode: "full",
    activeLeafTurnId: "turn-1",
    createdAt: updatedAt,
    updatedAt,
    ...overrides,
  };
}

const NOW = new Date(2026, 11, 9, 12, 0, 0);

function at(year: number, month: number, day: number, hour = 10): string {
  return new Date(year, month - 1, day, hour).toISOString();
}

describe("isEmptyThread", () => {
  test("treats missing leaf as empty and an existing leaf as non-empty", () => {
    expect(isEmptyThread(thread("empty", NOW.toISOString(), { activeLeafTurnId: null }))).toBe(true);
    expect(isEmptyThread(thread("full", NOW.toISOString()))).toBe(false);
  });
});

describe("groupThreadsByRecency", () => {
  test("puts empty chats in Drafts and buckets the rest by recency", () => {
    const threads = [
      thread("empty", at(2026, 12, 9, 11), { activeLeafTurnId: null }),
      thread("today", at(2026, 12, 9, 10)),
      thread("yesterday", at(2026, 12, 8, 10)),
      thread("week", at(2026, 12, 5, 10)),
      thread("month", at(2026, 11, 20, 10)),
      thread("older", at(2026, 10, 1, 10)),
    ];
    const groups = groupThreadsByRecency(threads, NOW);
    expect(groups.map((group) => group.label)).toEqual([
      "Drafts",
      "Today",
      "Yesterday",
      "Previous 7 days",
      "Previous 30 days",
      "Older",
    ]);
    expect(groups.map((group) => group.threads[0]!.id)).toEqual([
      "empty",
      "today",
      "yesterday",
      "week",
      "month",
      "older",
    ]);
  });

  test("omits empty groups and sorts newest first inside a group", () => {
    const groups = groupThreadsByRecency(
      [
        thread("a", at(2026, 12, 9, 9)),
        thread("b", at(2026, 12, 9, 11)),
      ],
      NOW,
    );
    expect(groups).toHaveLength(1);
    expect(groups[0]!.key).toBe("today");
    expect(groups[0]!.threads.map((item) => item.id)).toEqual(["b", "a"]);
  });

  test("uses the current day boundary rather than a rolling 24 hours", () => {
    const justAfterMidnight = new Date(2026, 11, 9, 12, 0, 0);
    const groups = groupThreadsByRecency(
      [thread("late", at(2026, 12, 8, 23))],
      justAfterMidnight,
    );
    expect(groups[0]!.key).toBe("yesterday");
  });
});

describe("filterThreads", () => {
  test("matches titles case-insensitively and returns input for blank queries", () => {
    const threads = [thread("Alpha Plan", at(2026, 12, 9)), thread("Beta Notes", at(2026, 12, 9))];
    expect(filterThreads(threads, "  PLAN ")).toHaveLength(1);
    expect(filterThreads(threads, "plan")[0]!.id).toBe("Alpha Plan");
    expect(filterThreads(threads, "")).toHaveLength(2);
  });
});

describe("threadTimestamp", () => {
  test("falls back to createdAt and handles invalid dates", () => {
    const fallback = thread("fallback", "not-a-date", {
      createdAt: at(2026, 12, 1),
    });
    expect(threadTimestamp(fallback)).toBe(Date.parse(at(2026, 12, 1)));
  });
});
