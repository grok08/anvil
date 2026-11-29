import { SkillSummarySchema, type SkillSummary } from "@anvil/protocol";

export interface ParsedSkillDocument {
  summary: SkillSummary;
  body: string;
}

const ALLOWED_FRONTMATTER_KEYS = new Set(["name", "description"]);

function unquoteYamlScalar(raw: string): string {
  const trimmed = raw.trim();
  if (
    (trimmed.startsWith('"') && trimmed.endsWith('"') && trimmed.length >= 2) ||
    (trimmed.startsWith("'") && trimmed.endsWith("'") && trimmed.length >= 2)
  ) {
    return trimmed.slice(1, -1);
  }
  return trimmed;
}

export function parseSkillFrontmatter(markdown: string): ParsedSkillDocument {
  const normalized = markdown.replace(/\r\n/g, "\n");
  if (!normalized.startsWith("---\n")) {
    throw new Error("SKILL.md must begin with a YAML frontmatter block (---)");
  }

  const endMarkerIndex = normalized.indexOf("\n---\n", 4);
  const altEndIndex =
    endMarkerIndex === -1 && normalized.endsWith("\n---")
      ? normalized.length - 4
      : endMarkerIndex;

  if (altEndIndex === -1) {
    throw new Error("SKILL.md frontmatter is missing closing delimiter (---)");
  }

  const rawHeader = normalized.slice(4, altEndIndex);
  const body = normalized.slice(altEndIndex + 5).trim();
  const fields: Record<string, string> = {};

  for (const rawLine of rawHeader.split("\n")) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) {
      continue;
    }
    const colonIdx = line.indexOf(":");
    if (colonIdx <= 0) {
      throw new Error(`Invalid frontmatter line: "${rawLine}"`);
    }
    const key = line.slice(0, colonIdx).trim();
    const value = unquoteYamlScalar(line.slice(colonIdx + 1));

    if (!ALLOWED_FRONTMATTER_KEYS.has(key)) {
      throw new Error(
        `Unexpected frontmatter field "${key}". Only "name" and "description" are allowed.`,
      );
    }
    if (key in fields) {
      throw new Error(`Duplicate frontmatter field "${key}"`);
    }
    fields[key] = value;
  }

  if (Object.keys(fields).length !== 2) {
    throw new Error(
      `SKILL.md frontmatter must declare exactly 2 fields ("name" and "description"); got ${Object.keys(fields).length}`,
    );
  }

  const summary = SkillSummarySchema.parse({
    name: fields.name,
    description: fields.description,
  });

  if (!body) {
    throw new Error(`Skill "${summary.name}" has an empty body`);
  }

  return { summary, body };
}
