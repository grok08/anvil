import type { SourceRecord } from "@anvil/protocol";

export const CITATION_TITLE_PREFIX = "anvil-cite:";

export function parseCitationTitle(title: string | undefined): number | null {
  if (!title || !title.startsWith(CITATION_TITLE_PREFIX)) {
    return null;
  }
  const parsed = Number.parseInt(title.slice(CITATION_TITLE_PREFIX.length), 10);
  return Number.isInteger(parsed) && parsed > 0 ? parsed : null;
}

function isIdentifierOrCallChar(ch: string | undefined): boolean {
  if (!ch) return false;
  return /[A-Za-z0-9_$)]/.test(ch);
}

/**
 * Rewrites validated inline `[n]` markers (outside code fences, inline code,
 * identifier array indexing, and existing Markdown links) into Markdown links
 * carrying `"anvil-cite:<n>"` titles so Streamdown can render inline citation
 * pills while preserving real `https://` URLs under link safety rules.
 */
export function linkifyValidCitations(
  markdown: string,
  sources: readonly SourceRecord[],
): string {
  if (!markdown || sources.length === 0) {
    return markdown;
  }

  const byId = new Map<number, SourceRecord>();
  for (const src of sources) {
    byId.set(src.id, src);
  }

  let out = "";
  let i = 0;
  let atLineStart = true;
  let inFence = false;
  let inlineTicks = 0;

  while (i < markdown.length) {
    const ch = markdown[i]!;

    if (ch === "\n") {
      out += ch;
      atLineStart = true;
      i += 1;
      continue;
    }

    if (atLineStart && ch === "`" && markdown.startsWith("```", i)) {
      inFence = !inFence;
      inlineTicks = 0;
      out += "```";
      i += 3;
      atLineStart = false;
      continue;
    }

    if (!inFence && ch === "`") {
      let run = 0;
      while (i + run < markdown.length && markdown[i + run] === "`") {
        run += 1;
      }
      if (inlineTicks === 0) {
        inlineTicks = run;
      } else if (inlineTicks === run) {
        inlineTicks = 0;
      }
      out += markdown.slice(i, i + run);
      i += run;
      atLineStart = false;
      continue;
    }

    if (
      !inFence &&
      inlineTicks === 0 &&
      ch === "[" &&
      !isIdentifierOrCallChar(markdown[i - 1])
    ) {
      const match = markdown.slice(i, i + 10).match(/^\[(\d{1,3})\](?!\()/);
      if (match) {
        const id = Number.parseInt(match[1]!, 10);
        const source = byId.get(id);
        if (source) {
          out += `[${id}](${source.url} "${CITATION_TITLE_PREFIX}${id}")`;
          i += match[0].length;
          atLineStart = false;
          continue;
        }
      }
    }

    out += ch;
    if (atLineStart && ch !== " " && ch !== "\t" && ch !== "\r") {
      atLineStart = false;
    }
    i += 1;
  }

  return out;
}
