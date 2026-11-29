import { describe, expect, test } from "bun:test";
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {
  createBuiltinSkillRegistry,
  parseSkillFrontmatter,
  SkillRegistry,
  validateSkillOutput,
} from "../src/index.ts";

describe("@anvil/skills", () => {
  test("parses valid 2-field YAML frontmatter and rejects extra or missing fields", () => {
    const parsed = parseSkillFrontmatter(`---
name: sample-skill
description: "Handles sample prompts. Do not use when unrelated."
---

# Body
Do the thing cleanly.
`);
    expect(parsed.summary).toEqual({
      name: "sample-skill",
      description: "Handles sample prompts. Do not use when unrelated.",
    });
    expect(parsed.body).toContain("Do the thing cleanly.");

    expect(() =>
      parseSkillFrontmatter(`---
name: bad-skill
description: Has a third field
tags: extra
---
Body
`),
    ).toThrow(/Unexpected frontmatter field/);

    expect(() =>
      parseSkillFrontmatter(`---
name: missing-desc
---
Body
`),
    ).toThrow(/exactly 2 fields/);

    expect(() =>
      parseSkillFrontmatter(`---
name: Bad_Case
description: Invalid kebab case
---
Body
`),
    ).toThrow();
  });

  test("loads all 5 built-in skills with compact router index and progressive body loading", async () => {
    const registry = await createBuiltinSkillRegistry();
    const summaries = registry.listSummaries();
    expect(summaries.map((s) => s.name)).toEqual([
      "ambiguity-clarifier",
      "code-debug",
      "comparison-decision",
      "structured-explainer",
      "technical-writing",
    ]);

    for (const summary of summaries) {
      expect(summary.description.toLowerCase()).toContain("do not use when");
    }

    const indexText = registry.formatRouterIndex();
    expect(indexText.split("\n")).toHaveLength(5);
    expect(indexText.length).toBeLessThan(1500);

    const codeSkill = await registry.loadSkill("code-debug");
    expect(codeSkill?.body).toContain("stopOnce()");
    expect(codeSkill?.body).toContain("O(chunk)");
  });

  test("loads optional references and contracts lazily and blocks path traversal", async () => {
    const tempDir = await mkdtemp(join(tmpdir(), "anvil-skills-test-"));
    try {
      const skillDir = join(tempDir, "custom-demo");
      await mkdir(join(skillDir, "references"), { recursive: true });
      await writeFile(
        join(skillDir, "SKILL.md"),
        `---
name: custom-demo
description: Demo skill. Do not use when testing something else.
---

Follow references/checklist.md when verifying.
`,
      );
      await writeFile(
        join(skillDir, "references", "checklist.md"),
        "# Checklist\n- Verify edge case\n",
      );
      await writeFile(
        join(skillDir, "contract.json"),
        JSON.stringify({
          requiredHeadings: ["Non-Goals"],
          forbiddenPhrases: ["as an AI"],
          maxWords: 20,
        }),
      );

      const registry = new SkillRegistry();
      await registry.loadDirectory(tempDir);

      const loaded = await registry.loadSkill("custom-demo");
      expect(loaded?.referenceNames).toEqual(["checklist.md"]);
      expect(loaded?.contract?.maxWords).toBe(20);

      const refText = await registry.loadReference("custom-demo", "checklist.md");
      expect(refText).toContain("Verify edge case");

      await expect(
        registry.loadReference("custom-demo", "../SKILL.md"),
      ).rejects.toThrow(/Invalid skill reference filename/);

      const badCheck = validateSkillOutput(
        "As an AI, here is a draft without the section.",
        loaded!.contract!,
      );
      expect(badCheck.passed).toBe(false);
      expect(badCheck.violations).toHaveLength(2);

      const goodCheck = validateSkillOutput(
        "## Non-Goals\nSkip unbounded raw dumps.",
        loaded!.contract!,
      );
      expect(goodCheck.passed).toBe(true);
    } finally {
      await rm(tempDir, { recursive: true, force: true });
    }
  });
});
