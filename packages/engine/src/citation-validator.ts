export interface CitationStreamFilterOptions {
  /**
   * When true (default), preserves bracket indexing inside Markdown code fences,
   * inline code spans, and identifier-attached expressions like `arr[0]` or `fn()[1]`.
   */
  preserveCodeContext?: boolean;
  /**
   * Maximum buffered characters starting at `[` before flushing verbatim.
   * Defaults to 8 (`[` + up to 6 digits + `]`).
   */
  maxBufferChars?: number;
}

export interface CitationFilterStats {
  validCount: number;
  strippedCount: number;
}

function isAsciiDigit(ch: string): boolean {
  const code = ch.charCodeAt(0);
  return code >= 48 && code <= 57;
}

function isIdentifierOrCallChar(ch: string): boolean {
  if (!ch) return false;
  const code = ch.charCodeAt(0);
  // 0-9, A-Z, a-z, _, $, )
  return (
    (code >= 48 && code <= 57) ||
    (code >= 65 && code <= 90) ||
    (code >= 97 && code <= 122) ||
    code === 95 ||
    code === 36 ||
    code === 41
  );
}

/**
 * O(chunk) stateful streaming citation validator.
 * Buffers up to `maxBufferChars` (default 8) when encountering `[` so split
 * tokens like `[` + `1` + `2]` are parsed across chunk boundaries without
 * scanning accumulated history.
 */
export class CitationStreamFilter {
  private readonly maxSourceId: number | (() => number);
  private readonly preserveCodeContext: boolean;
  private readonly maxBufferChars: number;

  private pending = "";
  private prevChar = "";
  private atLineStart = true;
  private inFence = false;
  private lineFenceTicks = 0;
  private inlineCodeTicks = 0;
  private openBacktickRun = 0;

  private validCount = 0;
  private strippedCount = 0;

  constructor(
    maxSourceId: number | (() => number),
    options: CitationStreamFilterOptions = {},
  ) {
    this.maxSourceId = typeof maxSourceId === "number" ? Math.max(0, Math.floor(maxSourceId)) : maxSourceId;
    this.preserveCodeContext = options.preserveCodeContext ?? true;
    this.maxBufferChars = Math.max(3, options.maxBufferChars ?? 8);
  }

  getStats(): CitationFilterStats {
    return {
      validCount: this.validCount,
      strippedCount: this.strippedCount,
    };
  }

  private isInsideCode(): boolean {
    return this.preserveCodeContext && (this.inFence || this.inlineCodeTicks > 0);
  }

  private updateCodeState(ch: string): void {
    if (!this.preserveCodeContext) {
      return;
    }

    if (ch === "\n") {
      if (this.openBacktickRun > 0) {
        this.finalizeBacktickRun();
      }
      this.atLineStart = true;
      this.lineFenceTicks = 0;
      return;
    }

    if (ch === "`") {
      if (this.atLineStart) {
        this.lineFenceTicks += 1;
        if (this.lineFenceTicks === 3) {
          this.inFence = !this.inFence;
          this.inlineCodeTicks = 0;
          this.openBacktickRun = 0;
          this.atLineStart = false;
        }
        return;
      }
      if (!this.inFence) {
        this.openBacktickRun += 1;
      }
      return;
    }

    if (this.atLineStart && this.lineFenceTicks > 0 && this.lineFenceTicks < 3) {
      if (!this.inFence) {
        this.openBacktickRun += this.lineFenceTicks;
      }
      this.lineFenceTicks = 0;
    }

    if (this.openBacktickRun > 0) {
      this.finalizeBacktickRun();
    }

    if (this.atLineStart && ch !== " " && ch !== "\t" && ch !== "\r") {
      this.atLineStart = false;
    }
  }

  private finalizeBacktickRun(): void {
    const run = this.openBacktickRun;
    this.openBacktickRun = 0;
    if (run <= 0 || this.inFence) {
      return;
    }
    if (this.inlineCodeTicks === 0) {
      this.inlineCodeTicks = run;
    } else if (this.inlineCodeTicks === run) {
      this.inlineCodeTicks = 0;
    }
  }

  push(chunk: string): string {
    if (chunk.length === 0) {
      return "";
    }

    let out = "";

    for (let i = 0; i < chunk.length; i++) {
      const ch = chunk[i]!;

      if (this.pending.length > 0) {
        if (isAsciiDigit(ch)) {
          this.pending += ch;
          if (this.pending.length >= this.maxBufferChars) {
            out += this.pending;
            this.prevChar = ch;
            this.pending = "";
          }
          continue;
        }

        if (ch === "]") {
          if (this.pending.length > 1) {
            const id = Number.parseInt(this.pending.slice(1), 10);
            const limit = typeof this.maxSourceId === "function" ? this.maxSourceId() : this.maxSourceId;
            if (id >= 1 && id <= limit) {
              out += `${this.pending}]`;
              this.validCount += 1;
              this.prevChar = "]";
            } else {
              // Strip hallucinated/out-of-range citation; leave prevChar non-identifier
              this.strippedCount += 1;
              this.prevChar = " ";
            }
          } else {
            out += "[]";
            this.prevChar = "]";
          }
          this.pending = "";
          continue;
        }

        if (ch === "[") {
          // e.g. "[[1]]" -> emit outer "[" verbatim and start buffering inner "["
          out += this.pending;
          this.prevChar = this.pending[this.pending.length - 1] ?? "[";
          this.pending = "[";
          continue;
        }

        // Not a citation (e.g. "[note]") -> flush buffered chars and fall through to process `ch`
        out += this.pending;
        this.prevChar = this.pending[this.pending.length - 1] ?? "";
        this.pending = "";
      }

      // Close any open backtick run before checking `[`
      if (ch !== "`" && this.openBacktickRun > 0) {
        this.finalizeBacktickRun();
      }
      if (
        ch !== "`" &&
        this.atLineStart &&
        this.lineFenceTicks > 0 &&
        this.lineFenceTicks < 3
      ) {
        if (!this.inFence) {
          this.openBacktickRun += this.lineFenceTicks;
          this.finalizeBacktickRun();
        }
        this.lineFenceTicks = 0;
        this.atLineStart = false;
      }

      if (
        ch === "[" &&
        !this.isInsideCode() &&
        !(this.preserveCodeContext && isIdentifierOrCallChar(this.prevChar))
      ) {
        this.pending = "[";
        this.atLineStart = false;
        continue;
      }

      out += ch;
      this.updateCodeState(ch);
      this.prevChar = ch;
    }

    return out;
  }

  flush(): string {
    if (this.pending.length === 0) {
      return "";
    }
    const remainder = this.pending;
    this.pending = "";
    this.prevChar = remainder[remainder.length - 1] ?? this.prevChar;
    return remainder;
  }
}
