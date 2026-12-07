export interface StreamSchedulerHost {
  now: () => number;
  requestFrame: (cb: (timestamp: number) => void) => number;
  cancelFrame: (handle: number) => void;
  setTimer: (cb: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimer: (handle: ReturnType<typeof setTimeout>) => void;
  isHidden: () => boolean;
}

export interface StreamSchedulerCallbacks {
  onProseDelta: (itemId: string, delta: string) => void;
  onReasoningDelta: (
    itemId: string,
    summaryIndex: number,
    delta: string,
  ) => void;
  onToolOutputDelta: (itemId: string, delta: string) => void;
}

export interface StreamSchedulerOptions {
  maxProseBufferChars?: number;
  charsPerFrame?: number;
  frameDurationMs?: number;
  toolBatchMs?: number;
  maxDrainFrames?: number;
  host?: StreamSchedulerHost;
}

const DEFAULT_MAX_PROSE_BUFFER_CHARS = 20_000;
const DEFAULT_CHARS_PER_FRAME = 22;
const DEFAULT_FRAME_DURATION_MS = 16.67;
const DEFAULT_TOOL_BATCH_MS = 50;
const DEFAULT_MAX_DRAIN_FRAMES = 8;

function createBrowserHost(): StreamSchedulerHost {
  return {
    now: () =>
      typeof performance !== "undefined" ? performance.now() : Date.now(),
    requestFrame: (cb) =>
      typeof requestAnimationFrame !== "undefined"
        ? requestAnimationFrame(cb)
        : (setTimeout(() => cb(Date.now()), 16) as unknown as number),
    cancelFrame: (handle) => {
      if (typeof cancelAnimationFrame !== "undefined") {
        cancelAnimationFrame(handle);
      } else {
        clearTimeout(handle as unknown as ReturnType<typeof setTimeout>);
      }
    },
    setTimer: (cb, ms) => setTimeout(cb, ms),
    clearTimer: (handle) => clearTimeout(handle),
    isHidden: () =>
      typeof document !== "undefined" &&
      document.visibilityState === "hidden",
  };
}

interface ProseEntry {
  itemId: string;
  text: string;
}

export class StreamScheduler {
  private readonly callbacks: StreamSchedulerCallbacks;
  private readonly host: StreamSchedulerHost;
  private readonly maxProseBufferChars: number;
  private readonly charsPerFrame: number;
  private readonly frameDurationMs: number;
  private readonly toolBatchMs: number;
  private readonly maxDrainFrames: number;

  private proseQueue: ProseEntry[] = [];
  private proseBufferedChars = 0;
  private rafHandle: number | null = null;
  private lastFrameTs: number | null = null;

  private toolBuffers = new Map<string, string>();
  private toolTimer: ReturnType<typeof setTimeout> | null = null;

  private draining = false;
  private drainFramesRemaining = 0;
  private drainWaiters: Array<() => void> = [];

  constructor(
    callbacks: StreamSchedulerCallbacks,
    options: StreamSchedulerOptions = {},
  ) {
    this.callbacks = callbacks;
    this.host = options.host ?? createBrowserHost();
    this.maxProseBufferChars =
      options.maxProseBufferChars ?? DEFAULT_MAX_PROSE_BUFFER_CHARS;
    this.charsPerFrame = options.charsPerFrame ?? DEFAULT_CHARS_PER_FRAME;
    this.frameDurationMs = options.frameDurationMs ?? DEFAULT_FRAME_DURATION_MS;
    this.toolBatchMs = options.toolBatchMs ?? DEFAULT_TOOL_BATCH_MS;
    this.maxDrainFrames = options.maxDrainFrames ?? DEFAULT_MAX_DRAIN_FRAMES;
  }

  get bufferedProseChars(): number {
    return this.proseBufferedChars;
  }

  pushReasoning(itemId: string, summaryIndex: number, delta: string): void {
    if (!delta) {
      return;
    }
    // Reasoning summaries release immediately with zero artificial pacing lag.
    this.callbacks.onReasoningDelta(itemId, summaryIndex, delta);
  }

  pushToolOutput(itemId: string, delta: string): void {
    if (!delta) {
      return;
    }
    if (this.host.isHidden()) {
      this.callbacks.onToolOutputDelta(itemId, delta);
      return;
    }
    this.toolBuffers.set(itemId, (this.toolBuffers.get(itemId) ?? "") + delta);
    if (this.toolTimer === null) {
      this.toolTimer = this.host.setTimer(() => {
        this.toolTimer = null;
        this.flushToolOutputs();
      }, this.toolBatchMs);
    }
  }

  pushProse(itemId: string, delta: string): void {
    if (!delta) {
      return;
    }
    if (this.host.isHidden()) {
      this.flushAll();
      this.callbacks.onProseDelta(itemId, delta);
      return;
    }

    const last = this.proseQueue.at(-1);
    if (last && last.itemId === itemId) {
      last.text += delta;
    } else {
      this.proseQueue.push({ itemId, text: delta });
    }
    this.proseBufferedChars += delta.length;

    if (this.proseBufferedChars > this.maxProseBufferChars) {
      const excess = this.proseBufferedChars - this.maxProseBufferChars;
      this.releaseProseChars(excess);
    }

    this.scheduleFrame();
  }

  onVisibilityChange(): void {
    if (this.host.isHidden()) {
      this.flushAll();
      this.resolveDrainWaiters();
    }
  }

  drainBefore(onDrained: () => void): void {
    this.flushToolOutputs();
    if (this.proseBufferedChars === 0 || this.host.isHidden()) {
      this.flushAll();
      onDrained();
      return;
    }
    this.drainWaiters.push(onDrained);
    if (!this.draining) {
      this.draining = true;
      this.drainFramesRemaining = this.maxDrainFrames;
    }
    this.scheduleFrame();
  }

  flushAll(): void {
    this.cancelPendingFrame();
    this.flushToolOutputs();
    while (this.proseQueue.length > 0) {
      const entry = this.proseQueue.shift()!;
      this.proseBufferedChars -= entry.text.length;
      this.callbacks.onProseDelta(entry.itemId, entry.text);
    }
    this.proseBufferedChars = 0;
  }

  /**
   * Drops unrendered prose for an item when the server replaces it wholesale
   * (verified draft -> corrected answer). Already-rendered characters are
   * overwritten by the replacement text in the caller's state.
   */
  discardProse(itemId: string): void {
    if (this.proseQueue.length === 0) {
      return;
    }
    const kept: ProseEntry[] = [];
    for (const entry of this.proseQueue) {
      if (entry.itemId === itemId) {
        this.proseBufferedChars -= entry.text.length;
      } else {
        kept.push(entry);
      }
    }
    this.proseQueue = kept;
    if (this.proseBufferedChars <= 0) {
      this.proseBufferedChars = 0;
      if (!this.draining) {
        this.cancelPendingFrame();
      }
    }
  }

  dispose(): void {
    this.cancelPendingFrame();
    if (this.toolTimer !== null) {
      this.host.clearTimer(this.toolTimer);
      this.toolTimer = null;
    }
    this.proseQueue = [];
    this.proseBufferedChars = 0;
    this.toolBuffers.clear();
    this.draining = false;
    this.drainFramesRemaining = 0;
    this.drainWaiters = [];
  }

  private scheduleFrame(): void {
    if (this.rafHandle !== null) {
      return;
    }
    this.lastFrameTs = this.host.now();
    this.rafHandle = this.host.requestFrame((timestamp) => {
      this.rafHandle = null;
      this.stepFrame(timestamp);
    });
  }

  private cancelPendingFrame(): void {
    if (this.rafHandle !== null) {
      this.host.cancelFrame(this.rafHandle);
      this.rafHandle = null;
    }
    this.lastFrameTs = null;
  }

  private flushToolOutputs(): void {
    if (this.toolTimer !== null) {
      this.host.clearTimer(this.toolTimer);
      this.toolTimer = null;
    }
    if (this.toolBuffers.size === 0) {
      return;
    }
    for (const [itemId, text] of this.toolBuffers.entries()) {
      if (text.length > 0) {
        this.callbacks.onToolOutputDelta(itemId, text);
      }
    }
    this.toolBuffers.clear();
  }

  private stepFrame(timestamp: number): void {
    if (this.host.isHidden()) {
      this.flushAll();
      this.resolveDrainWaiters();
      return;
    }

    const prevTs = this.lastFrameTs ?? timestamp - this.frameDurationMs;
    const elapsedMs = Math.max(
      this.frameDurationMs * 0.5,
      Math.min(timestamp - prevTs, this.frameDurationMs * 6),
    );
    this.lastFrameTs = timestamp;

    const scaledChars = Math.max(
      1,
      Math.round(this.charsPerFrame * (elapsedMs / this.frameDurationMs)),
    );

    if (this.draining) {
      this.drainFramesRemaining -= 1;
      if (this.drainFramesRemaining <= 0) {
        this.flushAll();
        this.resolveDrainWaiters();
        return;
      }
      const perDrainFrame = Math.max(
        scaledChars,
        Math.ceil(this.proseBufferedChars / (this.drainFramesRemaining + 1)),
      );
      this.releaseProseChars(perDrainFrame);
    } else {
      this.releaseProseChars(scaledChars);
    }

    if (this.proseBufferedChars > 0) {
      this.scheduleFrame();
    } else if (this.draining) {
      this.resolveDrainWaiters();
    }
  }

  private releaseProseChars(count: number): void {
    let remaining = count;
    while (remaining > 0 && this.proseQueue.length > 0) {
      const head = this.proseQueue[0]!;
      if (head.text.length <= remaining) {
        this.proseQueue.shift();
        this.proseBufferedChars -= head.text.length;
        remaining -= head.text.length;
        this.callbacks.onProseDelta(head.itemId, head.text);
      } else {
        const chunk = head.text.slice(0, remaining);
        head.text = head.text.slice(remaining);
        this.proseBufferedChars -= remaining;
        remaining = 0;
        this.callbacks.onProseDelta(head.itemId, chunk);
      }
    }
  }

  private resolveDrainWaiters(): void {
    this.draining = false;
    this.drainFramesRemaining = 0;
    const waiters = this.drainWaiters;
    this.drainWaiters = [];
    for (const waiter of waiters) {
      waiter();
    }
  }
}
