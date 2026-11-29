import { describe, expect, test } from "bun:test";
import { CitationStreamFilter } from "../src/index.ts";

function runChunks(
  filter: CitationStreamFilter,
  chunks: readonly string[],
): string {
  let out = "";
  for (const chunk of chunks) {
    out += filter.push(chunk);
  }
  out += filter.flush();
  return out;
}

describe("CitationStreamFilter", () => {
  test("validates citations across arbitrary chunk splits including 1-char streaming", () => {
    const f1 = new CitationStreamFilter(12);
    expect(runChunks(f1, ["See [", "1", "2] and [", "9", "9]."])).toBe(
      "See [12] and .",
    );
    expect(f1.getStats()).toEqual({ validCount: 1, strippedCount: 1 });

    // Character-by-character split
    const input = "Bun 1.4 [1][99][2], [[1]], [note], [0], trailing [1";
    const f2 = new CitationStreamFilter(2);
    expect(runChunks(f2, Array.from(input))).toBe(
      "Bun 1.4 [1][2], [[1]], [note], , trailing [1",
    );
    expect(f2.getStats()).toEqual({ validCount: 3, strippedCount: 2 });
  });

  test("handles [[1]] when source 1 is out of range vs valid", () => {
    const valid = new CitationStreamFilter(1);
    expect(runChunks(valid, ["[[", "1", "]]"])).toBe("[[1]]");

    const zero = new CitationStreamFilter(0);
    expect(runChunks(zero, ["[[", "1", "]]"])).toBe("[]");
  });

  test("flushes sequences exceeding 8 buffered chars verbatim", () => {
    const f = new CitationStreamFilter(5);
    expect(runChunks(f, ["Value [1234567] stays."])).toBe(
      "Value [1234567] stays.",
    );
  });

  test("preserves array indexing in fenced code blocks, inline code, and identifier expressions", () => {
    const input = [
      "Hallucinated prose citation [1] should be stripped.",
      "Inline code `const x = arr[0];` and `items[1]` stay intact.",
      "Bare identifier indexing arr[0] and fn()[1] stay intact.",
      "```ts",
      "const first = list[0];",
      "const second = list[1];",
      "```",
      "Prose after fence [2] is stripped again.",
    ].join("\n");

    const f = new CitationStreamFilter(0);
    const actual = runChunks(f, [
      input.slice(0, 40),
      input.slice(40, 120),
      input.slice(120, 210),
      input.slice(210),
    ]);

    expect(actual).toBe(
      [
        "Hallucinated prose citation  should be stripped.",
        "Inline code `const x = arr[0];` and `items[1]` stay intact.",
        "Bare identifier indexing arr[0] and fn()[1] stay intact.",
        "```ts",
        "const first = list[0];",
        "const second = list[1];",
        "```",
        "Prose after fence  is stripped again.",
      ].join("\n"),
    );
    expect(f.getStats()).toEqual({ validCount: 0, strippedCount: 2 });
  });
});
