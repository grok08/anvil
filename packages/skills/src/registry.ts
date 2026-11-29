import { readdir, readFile } from "node:fs/promises";
import { basename, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import type { SkillSummary } from "@anvil/protocol";
import {
  SkillOutputContractSchema,
  type SkillOutputContract,
} from "./contract.ts";
import { parseSkillFrontmatter } from "./frontmatter.ts";

export interface LoadedSkill {
  summary: SkillSummary;
  body: string;
  referenceNames: readonly string[];
  contract?: SkillOutputContract;
}

interface RegisteredSkillEntry {
  summary: SkillSummary;
  dirPath?: string;
  inlineBody?: string;
  inlineReferences?: ReadonlyMap<string, string>;
  inlineContract?: SkillOutputContract;
  loaded?: LoadedSkill;
}

export function resolveBuiltinSkillsDir(): string {
  const currentDir = fileURLToPath(new URL(".", import.meta.url));
  return resolve(currentDir, "..", "skills");
}

export class SkillRegistry {
  private readonly entries = new Map<string, RegisteredSkillEntry>();

  registerInline(input: {
    markdown: string;
    references?: Record<string, string>;
    contract?: SkillOutputContract;
  }): SkillSummary {
    const parsed = parseSkillFrontmatter(input.markdown);
    const refMap = new Map(Object.entries(input.references ?? {}));
    const validatedContract = input.contract
      ? SkillOutputContractSchema.parse(input.contract)
      : undefined;

    this.entries.set(parsed.summary.name, {
      summary: parsed.summary,
      inlineBody: parsed.body,
      inlineReferences: refMap,
      inlineContract: validatedContract,
    });
    return parsed.summary;
  }

  async loadDirectory(rootDir: string): Promise<SkillSummary[]> {
    const dirEntries = await readdir(rootDir, { withFileTypes: true });
    const loaded: SkillSummary[] = [];

    for (const entry of dirEntries) {
      if (!entry.isDirectory()) {
        continue;
      }
      const skillDir = join(rootDir, entry.name);
      const skillMdPath = join(skillDir, "SKILL.md");
      let rawMarkdown: string;
      try {
        rawMarkdown = await readFile(skillMdPath, "utf8");
      } catch {
        continue;
      }

      const parsed = parseSkillFrontmatter(rawMarkdown);
      if (parsed.summary.name !== entry.name) {
        throw new Error(
          `Skill folder "${entry.name}" does not match frontmatter name "${parsed.summary.name}"`,
        );
      }

      this.entries.set(parsed.summary.name, {
        summary: parsed.summary,
        dirPath: skillDir,
      });
      loaded.push(parsed.summary);
    }

    return loaded.sort((a, b) => a.name.localeCompare(b.name));
  }

  has(name: string): boolean {
    return this.entries.has(name);
  }

  listSummaries(): SkillSummary[] {
    return Array.from(this.entries.values())
      .map((entry) => entry.summary)
      .sort((a, b) => a.name.localeCompare(b.name));
  }

  formatRouterIndex(): string {
    const summaries = this.listSummaries();
    if (summaries.length === 0) {
      return "";
    }
    return summaries
      .map((skill) => `- ${skill.name}: ${skill.description}`)
      .join("\n");
  }

  async loadSkill(name: string): Promise<LoadedSkill | undefined> {
    const entry = this.entries.get(name);
    if (!entry) {
      return undefined;
    }
    if (entry.loaded) {
      return entry.loaded;
    }

    if (entry.inlineBody !== undefined) {
      const loaded: LoadedSkill = {
        summary: entry.summary,
        body: entry.inlineBody,
        referenceNames: Array.from(entry.inlineReferences?.keys() ?? []).sort(),
        contract: entry.inlineContract,
      };
      entry.loaded = loaded;
      return loaded;
    }

    if (!entry.dirPath) {
      return undefined;
    }

    const rawMarkdown = await readFile(join(entry.dirPath, "SKILL.md"), "utf8");
    const parsed = parseSkillFrontmatter(rawMarkdown);

    let referenceNames: string[] = [];
    try {
      const refEntries = await readdir(join(entry.dirPath, "references"), {
        withFileTypes: true,
      });
      referenceNames = refEntries
        .filter((e) => e.isFile() && e.name.endsWith(".md"))
        .map((e) => e.name)
        .sort();
    } catch {
      referenceNames = [];
    }

    let contract: SkillOutputContract | undefined;
    try {
      const rawContract = await readFile(
        join(entry.dirPath, "contract.json"),
        "utf8",
      );
      contract = SkillOutputContractSchema.parse(JSON.parse(rawContract));
    } catch {
      contract = undefined;
    }

    const loaded: LoadedSkill = {
      summary: parsed.summary,
      body: parsed.body,
      referenceNames,
      contract,
    };
    entry.loaded = loaded;
    return loaded;
  }

  async loadReference(
    skillName: string,
    referenceFileName: string,
  ): Promise<string | undefined> {
    const entry = this.entries.get(skillName);
    if (!entry) {
      return undefined;
    }

    const safeFileName = basename(referenceFileName);
    if (
      safeFileName !== referenceFileName ||
      !safeFileName.endsWith(".md") ||
      safeFileName.includes("..")
    ) {
      throw new Error(
        `Invalid skill reference filename "${referenceFileName}". Expected a plain .md filename.`,
      );
    }

    if (entry.inlineReferences) {
      return entry.inlineReferences.get(safeFileName);
    }

    if (!entry.dirPath) {
      return undefined;
    }

    try {
      return await readFile(
        join(entry.dirPath, "references", safeFileName),
        "utf8",
      );
    } catch {
      return undefined;
    }
  }
}

export async function createBuiltinSkillRegistry(
  extraDirectories: readonly string[] = [],
): Promise<SkillRegistry> {
  const registry = new SkillRegistry();
  await registry.loadDirectory(resolveBuiltinSkillsDir());
  for (const dir of extraDirectories) {
    await registry.loadDirectory(dir);
  }
  return registry;
}
