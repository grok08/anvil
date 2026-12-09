import { describe, expect, test } from "bun:test";
import {
  DRAFT_STORAGE_KEY,
  adoptCreatedThreadDraft,
  clearSentDraft,
  compactDrafts,
  newChatDraftKey,
  readStoredDrafts,
  threadDraftKey,
  writeStoredDrafts,
} from "../src/lib/drafts.ts";

function makeStorage(initial: Record<string, string> = {}) {
  const data = { ...initial };
  return {
    get length() {
      return Object.keys(data).length;
    },
    clear() {
      for (const key of Object.keys(data)) delete data[key];
    },
    getItem(key: string) {
      return Object.prototype.hasOwnProperty.call(data, key) ? data[key]! : null;
    },
    key(index: number) {
      return Object.keys(data)[index] ?? null;
    },
    removeItem(key: string) {
      delete data[key];
    },
    setItem(key: string, value: string) {
      data[key] = value;
    },
    read(key: string) {
      return data[key];
    },
  };
}

describe("draft keys", () => {
  test("separates threads from project-scoped new chats", () => {
    expect(threadDraftKey("thread-1")).toBe("thread:thread-1");
    expect(newChatDraftKey(null)).toBe("new:all");
    expect(newChatDraftKey("project-1")).toBe("new:project-1");
    expect(threadDraftKey(null)).toBe("new:all");
  });
});

describe("clearSentDraft", () => {
  test("clears only the accepted draft", () => {
    const drafts = { a: "sent text", b: "keep me" };
    expect(clearSentDraft(drafts, "a", "sent text")).toEqual({ b: "keep me" });
  });

  test("keeps a draft the user edited while the send was in flight", () => {
    const drafts = { a: "sent text plus more" };
    expect(clearSentDraft(drafts, "a", "sent text")).toEqual(drafts);
  });

  test("ignores the trimmed difference for an unchanged draft", () => {
    expect(clearSentDraft({ a: "  sent text  " }, "a", "sent text")).toEqual({});
  });

  test("does nothing when the key has no draft", () => {
    expect(clearSentDraft({ b: "other" }, "a", "sent text")).toEqual({
      b: "other",
    });
  });
});

describe("adoptCreatedThreadDraft", () => {
  test("moves text typed while the thread was being created into the thread", () => {
    const drafts = { "new:all": "first prompt, edited while creating" };
    expect(adoptCreatedThreadDraft(drafts, "new:all", "thread:t1")).toEqual({
      "thread:t1": "first prompt, edited while creating",
    });
  });

  test("moves, rather than copies, so no duplicate draft is left behind", () => {
    const next = adoptCreatedThreadDraft(
      { "new:project-1": "keep editing" },
      "new:project-1",
      "thread:t2",
    );
    expect(next["new:project-1"]).toBeUndefined();
    expect(Object.keys(next)).toEqual(["thread:t2"]);
  });

  test("never overwrites an existing draft in the created thread", () => {
    const drafts = {
      "new:all": "text from the new chat",
      "thread:t3": "already typed in the thread",
    };
    expect(adoptCreatedThreadDraft(drafts, "new:all", "thread:t3")).toEqual(
      drafts,
    );
  });

  test("leaves every unrelated draft untouched", () => {
    const drafts = {
      "new:all": "new chat text",
      "thread:other": "another conversation",
      "new:project-1": "another new chat",
    };
    expect(adoptCreatedThreadDraft(drafts, "new:all", "thread:t4")).toEqual({
      "thread:t4": "new chat text",
      "thread:other": "another conversation",
      "new:project-1": "another new chat",
    });
  });

  test("is a no-op for missing, blank, or identical keys", () => {
    expect(adoptCreatedThreadDraft({}, "new:all", "thread:t5")).toEqual({});
    expect(
      adoptCreatedThreadDraft({ "new:all": "   " }, "new:all", "thread:t5"),
    ).toEqual({ "new:all": "   " });
    const same = { "new:all": "text" };
    expect(adoptCreatedThreadDraft(same, "new:all", "new:all")).toBe(same);
  });

  test("an adopted draft is still cleared only when it matches the sent prompt", () => {
    const sent = "first prompt";
    const adopted = adoptCreatedThreadDraft(
      { "new:all": sent },
      "new:all",
      "thread:t6",
    );
    expect(clearSentDraft(adopted, "thread:t6", sent)).toEqual({});

    const edited = adoptCreatedThreadDraft(
      { "new:all": `${sent} plus newer edits` },
      "new:all",
      "thread:t6",
    );
    expect(clearSentDraft(edited, "thread:t6", sent)).toEqual({
      "thread:t6": `${sent} plus newer edits`,
    });
  });
});

describe("compactDrafts", () => {
  test("drops empty and whitespace-only drafts", () => {
    expect(
      compactDrafts({
        a: "keep",
        b: "",
        c: "   ",
        d: "also keep",
      }),
    ).toEqual({ a: "keep", d: "also keep" });
  });
});

describe("stored drafts", () => {
  test("round-trips through storage while compacting", () => {
    const storage = makeStorage();
    writeStoredDrafts({ a: "hello", b: "   " }, storage as unknown as Storage);
    expect(readStoredDrafts(storage as unknown as Storage)).toEqual({
      a: "hello",
    });
    expect(storage.read(DRAFT_STORAGE_KEY)).toBe(JSON.stringify({ a: "hello" }));
  });

  test("ignores corrupt or non-object payloads", () => {
    const corrupt = makeStorage({ [DRAFT_STORAGE_KEY]: "{not json" });
    expect(readStoredDrafts(corrupt as unknown as Storage)).toEqual({});
    const array = makeStorage({ [DRAFT_STORAGE_KEY]: "[]" });
    expect(readStoredDrafts(array as unknown as Storage)).toEqual({});
    const nonStrings = makeStorage({ [DRAFT_STORAGE_KEY]: '{"a":1,"b":"ok"}' });
    expect(readStoredDrafts(nonStrings as unknown as Storage)).toEqual({ b: "ok" });
  });

  test("survives storage that throws", () => {
    const throwing = {
      getItem() {
        throw new Error("denied");
      },
      setItem() {
        throw new Error("denied");
      },
    } as unknown as Storage;
    expect(readStoredDrafts(throwing)).toEqual({});
    expect(() => writeStoredDrafts({ a: "x" }, throwing)).not.toThrow();
    expect(readStoredDrafts(null)).toEqual({});
  });
});
