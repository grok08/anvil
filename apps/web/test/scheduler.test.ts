import { describe, expect, test } from "bun:test";
import { StreamScheduler, type StreamSchedulerHost } from "../src/stream/scheduler.ts";

function createFakeHost() {
  let nowMs = 0;
  let hidden = false;
  let nextId = 1;
  const frames = new Map<number, (ts: number) => void>();
  const timers = new Map<number, { at: number; cb: () => void }>();

  const host: StreamSchedulerHost = {
    now: () => nowMs,
    requestFrame: (cb) => {
      const id = nextId++;
      frames.set(id, cb);
      return id;
    },
    cancelFrame: (id) => {
      frames.delete(id);
    },
    setTimer: (cb, ms) => {
      const id = nextId++;
      timers.set(id, { at: nowMs + ms, cb });
      return id as unknown as ReturnType<typeof setTimeout>;
    },
    clearTimer: (handle) => {
      timers.delete(handle as unknown as number);
    },
    isHidden: () => hidden,
  };

  return {
    host,
    setHidden(value: boolean) {
      hidden = value;
    },
    advanceFrame(deltaMs = 16.67) {
      nowMs += deltaMs;
      const batch = Array.from(frames.entries());
      frames.clear();
      for (const [, cb] of batch) {
        cb(nowMs);
      }
    },
    advanceTimers(deltaMs: number) {
      nowMs += deltaMs;
      for (const [id, entry] of Array.from(timers.entries())) {
        if (entry.at <= nowMs) {
          timers.delete(id);
          entry.cb();
        }
      }
    },
    pendingFrames() {
      return frames.size;
    },
  };
}

describe("StreamScheduler", () => {
  test("releases reasoning immediately, batches tool outputs at 50ms, and paces prose at ~22 chars/frame", () => {
    const fake = createFakeHost();
    const proseChunks: string[] = [];
    const reasoningChunks: string[] = [];
    const toolChunks: string[] = [];

    const scheduler = new StreamScheduler(
      {
        onProseDelta: (_id, delta) => proseChunks.push(delta),
        onReasoningDelta: (_id, _idx, delta) => reasoningChunks.push(delta),
        onToolOutputDelta: (_id, delta) => toolChunks.push(delta),
      },
      { host: fake.host },
    );

    scheduler.pushReasoning("r1", 0, "Evaluating SQLite WAL");
    expect(reasoningChunks).toEqual(["Evaluating SQLite WAL"]);

    scheduler.pushToolOutput("t1", "line 1\n");
    scheduler.pushToolOutput("t1", "line 2\n");
    expect(toolChunks).toEqual([]);
    fake.advanceTimers(49);
    expect(toolChunks).toEqual([]);
    fake.advanceTimers(1);
    expect(toolChunks).toEqual(["line 1\nline 2\n"]);

    const text = "a".repeat(66);
    scheduler.pushProse("m1", text);
    expect(proseChunks).toEqual([]);

    fake.advanceFrame(16.67);
    expect(proseChunks).toEqual(["a".repeat(22)]);
    fake.advanceFrame(16.67);
    expect(proseChunks).toEqual(["a".repeat(22), "a".repeat(22)]);
    fake.advanceFrame(16.67);
    expect(proseChunks.join("")).toBe(text);
    expect(scheduler.bufferedProseChars).toBe(0);
  });

  test("enforces 20,000-char prose buffer bound and immediate flush when tab is hidden", () => {
    const fake = createFakeHost();
    let released = "";

    const scheduler = new StreamScheduler(
      {
        onProseDelta: (_id, delta) => {
          released += delta;
        },
        onReasoningDelta: () => {},
        onToolOutputDelta: () => {},
      },
      { host: fake.host },
    );

    scheduler.pushProse("m1", "x".repeat(21_500));
    expect(released.length).toBe(1_500);
    expect(scheduler.bufferedProseChars).toBe(20_000);

    fake.setHidden(true);
    scheduler.onVisibilityChange();
    expect(released.length).toBe(21_500);
    expect(scheduler.bufferedProseChars).toBe(0);
  });

  test("drainBefore defers turn completion until prose drains and caps at 8 drain frames", () => {
    const fake = createFakeHost();
    let released = "";
    let completed = false;

    const scheduler = new StreamScheduler(
      {
        onProseDelta: (_id, delta) => {
          released += delta;
        },
        onReasoningDelta: () => {},
        onToolOutputDelta: () => {},
      },
      { host: fake.host, maxDrainFrames: 8 },
    );

    const payload = "z".repeat(4_000);
    scheduler.pushProse("m1", payload);
    scheduler.drainBefore(() => {
      completed = true;
    });

    for (let frame = 0; frame < 7; frame++) {
      expect(completed).toBe(false);
      fake.advanceFrame(16.67);
    }

    expect(completed).toBe(false);
    fake.advanceFrame(16.67);
    expect(completed).toBe(true);
    expect(released).toBe(payload);
    expect(scheduler.bufferedProseChars).toBe(0);
  });

  test("discardProse drops only the replaced item's unrendered prose", () => {
    const fake = createFakeHost();
    const chunks: Array<[string, string]> = [];
    const scheduler = new StreamScheduler(
      {
        onProseDelta: (id, delta) => chunks.push([id, delta]),
        onReasoningDelta: () => {},
        onToolOutputDelta: () => {},
      },
      { host: fake.host },
    );

    scheduler.pushProse("draft", "provisional answer that will be replaced");
    scheduler.pushProse("other", "other item text");
    expect(scheduler.bufferedProseChars).toBeGreaterThan("other item text".length);

    scheduler.discardProse("draft");
    expect(scheduler.bufferedProseChars).toBe("other item text".length);

    scheduler.flushAll();
    expect(chunks).toEqual([["other", "other item text"]]);
  });
});
