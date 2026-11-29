import { describe, expect, test } from "bun:test";
import type { SourceRecord } from "@anvil/protocol";
import {
  linkifyValidCitations,
  parseCitationTitle,
} from "../src/components/citations.ts";

const SAMPLE_SOURCES: SourceRecord[] = [
  {
    id: 1,
    url: "https://bun.com/blog/bun-v1.4",
    title: "Bun 1.4",
    domain: "bun.com",
    snippet: "Bun 1.4 release notes",
    extractedChars: 1200,
    kind: "web",
  },
  {
    id: 2,
    url: "https://tc39.es/ecma262/2026/",
    title: "ECMAScript 2026",
    domain: "tc39.es",
    snippet: "ES2026 spec",
    extractedChars: 2400,
    kind: "web",
  },
];

describe("citation linkifier", () => {
  test("converts valid prose citations while leaving code blocks, inline code, indexing, and existing links untouched", () => {
    const input = [
      "Bun 1.4 shipped fast [1][2] and ignored [99].",
      "Keep existing [1](https://example.com) and `arr[1]` and items[1].",
      "```ts",
      "const first = list[1];",
      "```",
    ].join("\n");

    const output = linkifyValidCitations(input, SAMPLE_SOURCES);
    expect(output).toContain('[1](https://bun.com/blog/bun-v1.4 "anvil-cite:1")');
    expect(output).toContain('[2](https://tc39.es/ecma262/2026/ "anvil-cite:2")');
    expect(output).toContain("ignored [99].");
    expect(output).toContain("existing [1](https://example.com)");
    expect(output).toContain("`arr[1]`");
    expect(output).toContain("items[1]");
    expect(output).toContain("const first = list[1];");

    expect(parseCitationTitle("anvil-cite:2")).toBe(2);
    expect(parseCitationTitle("normal-title")).toBeNull();
  });
});
