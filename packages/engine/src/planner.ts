export interface ChecklistEvidence {
  sourceCount: number;
  hasSandboxResult: boolean;
}

const MAX_QUERY_ITEMS = 6;
const MAX_ITEM_CHARS = 180;

const IMPERATIVE_START =
  /^(?:then\s+)?(compute|calculate|explain|write|show|report|provide|identify|find|analy[sz]e|summari[sz]e|derive|compare|list|describe|give|return|handle|ensure|use|rewrite|fix|implement|state|cite|exclude|apply|include|end|address|distinguish|flag|keep|preserve|support|document|stay|avoid|create|build)\b/i;

const ENUMERATION_MARKER = /\((\d{1,2}|[a-h])\)\s+/g;

function stripCodeBlocks(query: string): string {
  return query.replace(/```[\s\S]*?```/g, " ").replace(/```[\s\S]*$/g, " ");
}

/** Splits "compute (1) X, (2) Y, and (3) Z." into items; leaves the lead-in prose in place. */
function extractEnumeratedItems(prose: string): { items: string[]; rest: string } {
  const markers = [...prose.matchAll(ENUMERATION_MARKER)];
  if (markers.length < 2) {
    return { items: [], rest: prose };
  }
  const items: string[] = [];
  const first = markers[0]!.index!;
  let end = prose.length;
  for (let i = 0; i < markers.length; i += 1) {
    const start = markers[i]!.index! + markers[i]![0].length;
    const next = markers[i + 1]?.index;
    if (next !== undefined) {
      items.push(prose.slice(start, next));
      continue;
    }
    const tail = prose.slice(start);
    const stop = tail.search(/[.;](?:\s|$)/);
    items.push(stop === -1 ? tail : tail.slice(0, stop));
    end = stop === -1 ? prose.length : start + stop + 1;
  }
  return {
    items: items.map(tidy),
    rest: `${prose.slice(0, first)} ${prose.slice(end)}`,
  };
}

function tidy(item: string): string {
  const cleaned = item
    .replace(/\s+/g, " ")
    .replace(/^[\s,;:-]+|[\s,;:]+$/g, "")
    .replace(/,?\s+and$/i, "")
    .replace(/^(?:and|then)\s+/i, "")
    .replace(/[\s,;:]+$/g, "")
    .trim();
  if (cleaned.length <= MAX_ITEM_CHARS) {
    return cleaned;
  }
  return `${cleaned.slice(0, MAX_ITEM_CHARS - 1).trimEnd()}…`;
}

function capitalize(item: string): string {
  return item.charAt(0).toUpperCase() + item.slice(1);
}

/**
 * Derives a concrete answer checklist from the user's own requirements plus the
 * evidence actually gathered this turn. Returns [] when the query contains no
 * extractable requirements, so callers can omit the plan entirely.
 */
export function deriveAnswerChecklist(
  query: string,
  evidence: ChecklistEvidence,
): string[] {
  const enumerated = extractEnumeratedItems(stripCodeBlocks(query));
  let prose = enumerated.rest;
  const items: string[] = [...enumerated.items];

  for (const match of prose.matchAll(/^\s*(?:[-*•]|\d{1,2}[.)])\s+(.+)$/gm)) {
    items.push(tidy(match[1]!));
  }
  prose = prose.replace(/^\s*(?:[-*•]|\d{1,2}[.)])\s+.+$/gm, " ");

  const sentences = prose
    .split(/(?<=[.!?])\s+|\n+/)
    .map((sentence) => tidy(sentence.replace(/[.!?]+$/, "")))
    .filter((sentence) => sentence.length >= 12);
  for (const sentence of sentences) {
    if (IMPERATIVE_START.test(sentence)) {
      items.push(sentence);
    }
  }

  for (const match of prose.matchAll(/`([A-Za-z_$][\w$]*\([^`]*\)(?::\s*[^`]+)?)`/g)) {
    items.push(`Use the exact signature \`${match[1]}\``);
  }

  const seen = new Set<string>();
  const queryItems = items
    .filter((item) => item.length >= 4)
    .map(capitalize)
    .filter((item) => {
      const key = item.toLowerCase().slice(0, 48);
      if (seen.has(key)) {
        return false;
      }
      seen.add(key);
      return true;
    })
    .slice(0, MAX_QUERY_ITEMS);

  if (queryItems.length === 0) {
    return [];
  }

  if (evidence.hasSandboxResult) {
    queryItems.push(
      "Report the sandbox-computed values exactly; do not recompute them mentally",
    );
  }
  if (evidence.sourceCount > 0) {
    queryItems.push(
      `Support current or factual claims with inline citations [1]–[${evidence.sourceCount}] from the retrieved sources`,
    );
  }
  return queryItems;
}
