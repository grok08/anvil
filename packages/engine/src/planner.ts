export interface ChecklistEvidence {
  sourceCount: number;
  hasSandboxResult: boolean;
}

const MAX_QUERY_ITEMS = 10;
const MAX_ITEM_CHARS = 180;
const MAX_REQUIREMENT_QUERY_CHARS = 160;

const IMPERATIVE_START =
  /^(?:then\s+)?(compute|calculate|explain|write|show|report|provide|identify|find|analy[sz]e|summari[sz]e|derive|compare|list|describe|give|return|handle|ensure|use|rewrite|fix|implement|state|cite|exclude|apply|include|end|address|distinguish|flag|keep|preserve|support|document|stay|avoid|create|build)\b/i;

const ENUMERATION_MARKER = /\((\d{1,2}|[a-h])\)\s+/g;

/**
 * Markers that introduce an explicit list of requirements inside one sentence.
 * "with" is deliberately absent: it usually introduces context, not a list, and
 * splitting on it turns ordinary coding prompts into fragmented checklist noise.
 */
const LIST_MARKER =
  /\b(?:including|include|covering|cover|addressing|address|comparing|compared|compare|containing|contains|across)\b|:/gi;

const STOPWORDS = new Set([
  "a", "about", "above", "according", "across", "address", "after", "again",
  "against", "all", "also", "always", "an", "and", "any", "apply", "are",
  "as", "at", "avoid", "be", "been", "being", "below", "between", "both",
  "briefly", "build", "but", "by", "calculate", "can", "cite", "clear",
  "compare", "compared", "compute", "concrete", "correctly", "could",
  "create", "current", "derive", "describe", "did", "distinguish", "do",
  "does", "document", "each", "either", "end", "ensure", "every", "exact", "exactly",
  "exclude", "explicitly", "explain", "find", "fix", "flag", "for", "from",
  "get", "gets", "give", "gives", "had", "handle", "has", "have", "identify",
  "if", "implement", "in", "include", "includes", "including", "into",
  "introduced", "is", "it", "its", "just", "keep", "late", "least", "less",
  "like", "list", "made", "make", "makes", "may", "mention", "might", "more",
  "most", "must", "neither", "never", "new", "no", "not", "of", "off", "on",
  "only", "or", "out", "over", "per", "preserve", "provide", "provided",
  "report", "return", "rewrite", "should", "show", "so", "state", "stay",
  "such", "summarise", "summarize", "support", "than", "that", "the", "their",
  "then", "these", "they", "this", "those", "to", "under", "up", "use",
  "used", "using", "very", "via", "was", "were", "when", "where", "which",
  "while", "will", "with", "without", "would", "write", "your", "analyze",
  "analyse",
]);

function stripCodeBlocks(query: string): string {
  return query.replace(/```[\s\S]*?```/g, " ").replace(/```[\s\S]*$/g, " ");
}

function tidy(item: string): string {
  const cleaned = item
    .replace(/\s+/g, " ")
    .replace(/^[\s,;:-]+|[\s,;:]+$/g, "")
    .replace(/,?\s+and$/i, "")
    .replace(/^(?:and|then|including|include)\s+/i, "")
    .replace(/^(?:\d{1,2}[.)]|[-*•])\s+/, "")
    .replace(/[\s,;:]+$/g, "")
    .replace(/[.!?]+$/g, "")
    .trim();
  if (cleaned.length <= MAX_ITEM_CHARS) {
    return cleaned;
  }
  return `${cleaned.slice(0, MAX_ITEM_CHARS - 1).trimEnd()}…`;
}

function capitalize(item: string): string {
  return item.charAt(0).toUpperCase() + item.slice(1);
}

/** Cleans a sentence without stripping its imperative lead-in ("Include ..."). */
function tidySentence(item: string): string {
  return item
    .replace(/\s+/g, " ")
    .replace(/^[\s,;:-]+|[\s,;:]+$/g, "")
    .replace(/^(?:\d{1,2}[.)]|[-*•])\s+/, "")
    .replace(/[.!?]+$/g, "")
    .trim();
}

function normalizeKey(item: string): string {
  return item
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, " ")
    .trim()
    .slice(0, 64);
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

/**
 * Splits a list at top-level commas / "and" / "or" while respecting backticks,
 * parentheses, brackets, and braces. Keeps "v5/v6" and "decision/extraction"
 * intact, and never splits inside `PGlite (WASM Postgres + pgvector)`.
 */
export function splitTopLevelList(text: string): string[] {
  const parts: string[] = [];
  let current = "";
  let paren = 0;
  let bracket = 0;
  let brace = 0;
  let backtick = false;

  const push = (): void => {
    const value = tidy(current);
    if (value.length >= 3) {
      parts.push(value);
    }
    current = "";
  };

  for (let i = 0; i < text.length; i += 1) {
    const ch = text[i]!;
    if (ch === "`") {
      backtick = !backtick;
      current += ch;
      continue;
    }
    if (!backtick) {
      if (ch === "(") paren += 1;
      else if (ch === ")") paren = Math.max(0, paren - 1);
      else if (ch === "[") bracket += 1;
      else if (ch === "]") bracket = Math.max(0, bracket - 1);
      else if (ch === "{") brace += 1;
      else if (ch === "}") brace = Math.max(0, brace - 1);

      if (paren === 0 && bracket === 0 && brace === 0) {
        if (ch === "," || ch === ";") {
          push();
          continue;
        }
        const separator = text.slice(i).match(/^\s+(?:and|or)\s+/i);
        if (separator) {
          push();
          i += separator[0].length - 1;
          continue;
        }
      }
    }
    current += ch;
  }
  push();
  return parts;
}

function countWords(text: string): number {
  return (text.match(/[A-Za-z0-9][\w:./-]*/g) ?? []).filter(
    (word) => word.length >= 2 && !STOPWORDS.has(word.toLowerCase()),
  ).length;
}

/**
 * Expands one imperative sentence into atomic requirements. "Include exact RAM
 * math, float16/int8/halfvec reductions, and a crossover table" becomes three
 * separately checkable items instead of one coarse sentence the critic can pass
 * with partial coverage.
 */
function expandRequirementUnit(unit: string): string[] {
  const markers = [...unit.matchAll(LIST_MARKER)];
  for (let index = markers.length - 1; index >= 0; index -= 1) {
    const marker = markers[index]!;
    const tailStart = marker.index! + marker[0].length;
    const tail = unit.slice(tailStart).trim();
    if (tail.length === 0) {
      continue;
    }
    const parts = splitTopLevelList(tail);
    if (parts.length < 2) {
      continue;
    }
    const before = unit.slice(0, marker.index!).trim();
    const expanded: string[] = [];
    // Keep a meaningful lead-in sentence ("Summarize ... including ..."), but do
    // not duplicate a bare marker ("Include ...", "Compare ...") as its own item.
    if (IMPERATIVE_START.test(unit) && countWords(before) >= 4) {
      expanded.push(tidy(unit));
    }
    expanded.push(...parts);
    return expanded;
  }
  return [tidy(unit)];
}

/**
 * Extracts the user's explicit requirements as atomic, separately checkable
 * units. Used both for checklist-driven drafting/verification and for
 * requirement-targeted retrieval queries.
 */
export function deriveAtomicRequirements(query: string): string[] {
  const stripped = stripCodeBlocks(query);
  const enumerated = extractEnumeratedItems(stripped);
  const items: string[] = [...enumerated.items];
  let prose = enumerated.rest;

  for (const match of prose.matchAll(/^\s*(?:[-*•]|\d{1,2}[.)])\s+(.+)$/gm)) {
    items.push(tidy(match[1]!));
  }
  prose = prose.replace(/^\s*(?:[-*•]|\d{1,2}[.)])\s+.+$/gm, " ");

  const sentences = prose
    .split(/(?<=[.!?])\s+|\n+/)
    .map((sentence) => tidySentence(sentence))
    .filter((sentence) => sentence.length >= 12);
  for (const sentence of sentences) {
    if (IMPERATIVE_START.test(sentence)) {
      items.push(...expandRequirementUnit(sentence));
    }
  }

  for (const match of prose.matchAll(/`([A-Za-z_$][\w$]*\([^`]*\)(?::\s*[^`]+)?)`/g)) {
    items.push(`Use the exact signature \`${match[1]}\``);
  }

  const seen = new Set<string>();
  const requirements: string[] = [];
  for (const item of items) {
    if (item.length < 4) {
      continue;
    }
    const key = normalizeKey(item);
    if (key.length === 0 || seen.has(key)) {
      continue;
    }
    seen.add(key);
    requirements.push(capitalize(item));
    if (requirements.length >= MAX_QUERY_ITEMS) {
      break;
    }
  }
  return requirements;
}

/** Significant lowercase tokens, preserving order, with thousands separators removed. */
function significantTokens(text: string): string[] {
  const normalized = text
    .replace(/(\d),(?=\d{3}(?:\D|$))/g, "$1")
    .replace(/(\d),(?=\d{3}(?:\D|$))/g, "$1");
  const tokens = normalized.toLowerCase().match(/[a-z0-9][a-z0-9:._/-]*/g) ?? [];
  const seen = new Set<string>();
  const result: string[] = [];
  for (const token of tokens) {
    if (token.length < 2 || STOPWORDS.has(token) || seen.has(token)) {
      continue;
    }
    seen.add(token);
    result.push(token);
  }
  return result;
}

/** A short subject hint from the question, used to ground requirement queries. */
function subjectHint(query: string): string {
  return significantTokens(stripCodeBlocks(query)).slice(0, 10).join(" ");
}

function cleanQuery(text: string): string {
  return text
    .replace(/[`*_#>]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, MAX_REQUIREMENT_QUERY_CHARS);
}

function isSearchableRequirement(requirement: string): boolean {
  const raw = requirement.replace(/\s+/g, " ").trim();
  const cleaned = cleanQuery(requirement);
  return (
    raw.length >= 6 &&
    // Long values are full parent sentences, not atomic requirements; they
    // dilute targeted retrieval and duplicate the atoms already listed.
    raw.length <= 110 &&
    cleaned.length >= 6 &&
    // Only pure meta/formatting instructions are worthless as search queries.
    // Content-bearing sub-requirements may legitimately start with a verb such
    // as "explain", "describe", "report", or "state".
    !/^(?:use the exact signature\b|cite\b|do not\b|don't\b|never\b|always\b|make sure\b|where official sources\b)/i.test(
      cleaned,
    )
  );
}

/**
 * Builds a retrieval query set that covers explicit requirements instead of
 * only the broad question. One broad base query is kept; the remaining slots
 * are requirement-specific, so a comparison that asks for four dimensions
 * searches for each dimension rather than hoping one page mentions all four.
 */
export function buildRequirementSearchQueries(input: {
  query: string;
  baseQueries: readonly string[];
  requirements: readonly string[];
  maxQueries?: number;
}): string[] {
  const maxQueries = Math.max(1, input.maxQueries ?? 5);
  const base = input.baseQueries
    .map(cleanQuery)
    .filter((query) => query.length > 0);
  const selected: string[] = [];
  const seen = new Set<string>();
  const add = (query: string): void => {
    const cleaned = cleanQuery(query);
    if (cleaned.length === 0) {
      return;
    }
    const key = cleaned.toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
    if (seen.has(key)) {
      return;
    }
    seen.add(key);
    selected.push(cleaned);
  };

  if (input.requirements.length === 0) {
    for (const query of base) add(query);
    if (selected.length === 0) add(input.query);
    return selected.slice(0, maxQueries);
  }

  const hint = subjectHint(input.query);
  const requirementQueries = input.requirements
    .filter(isSearchableRequirement)
    .map((requirement) => cleanQuery(`${hint} ${requirement}`))
    .filter((query) => query.length >= 8);

  // Keep one broad overview query, then spend every remaining slot on explicit
  // requirements; fall back to extra base queries only if requirements run out.
  for (const query of base.slice(0, 1)) add(query);
  for (const query of requirementQueries) {
    if (selected.length >= maxQueries) break;
    add(query);
  }
  for (const query of base.slice(1)) {
    if (selected.length >= maxQueries) break;
    add(query);
  }
  if (selected.length === 0) add(input.query);
  return selected.slice(0, maxQueries);
}

export interface RequirementCoverage {
  requirement: string;
  covered: boolean;
  matchedTerms: number;
  totalTerms: number;
}

/**
 * A short hint built from proper nouns, product names, and versions in the
 * original question. Follow-up queries must stay specific: a full subject
 * sentence dilutes a targeted requirement query.
 */
function properNounHint(query: string): string {
  const tokens =
    stripCodeBlocks(query).match(/[A-Za-z0-9][A-Za-z0-9:._/-]*/g) ?? [];
  const skip = new Set([
    "Analyze",
    "Compare",
    "Summarize",
    "Include",
    "Write",
    "Cite",
    "Explain",
    "Compute",
    "Provide",
    "Describe",
    "Give",
    "Find",
    "Identify",
    "The",
    "This",
    "That",
    "It",
  ]);
  const seen = new Set<string>();
  const hints: string[] = [];
  for (const token of tokens) {
    const productLike = /[A-Z]/.test(token) || /\d/.test(token);
    if (!productLike || skip.has(token)) {
      continue;
    }
    const key = token.toLowerCase();
    if (seen.has(key)) {
      continue;
    }
    seen.add(key);
    hints.push(token);
    if (hints.length >= 5) {
      break;
    }
  }
  return hints.join(" ");
}

/**
 * One follow-up round for requirements the first retrieval pass could not
 * cover. Queries lead with product/spec nouns from the question, not the whole
 * subject sentence, so a missing dimension such as `LanguageModelV4` is searched
 * directly instead of being lost in generic context.
 */
export function buildCoverageFollowUpQueries(input: {
  query: string;
  requirements: readonly string[];
  maxQueries?: number;
}): string[] {
  const maxQueries = Math.max(1, input.maxQueries ?? 3);
  const hint = properNounHint(input.query);
  const seen = new Set<string>();
  const queries: string[] = [];
  for (const requirement of input.requirements) {
    if (!isSearchableRequirement(requirement)) {
      continue;
    }
    const base = cleanQuery(requirement);
    const query = cleanQuery(hint ? `${hint} ${base}` : base);
    const key = query.toLowerCase().replace(/[^a-z0-9]+/g, " ").trim();
    if (query.length < 6 || seen.has(key)) {
      continue;
    }
    seen.add(key);
    queries.push(query);
    if (queries.length >= maxQueries) {
      break;
    }
  }
  return queries;
}

/**
 * Cheap lexical coverage check over retrieved source text. Used to record an
 * attempt-ledger gap for requirements no retrieved page appears to cover; it
 * never blocks a turn or fabricates evidence.
 */
/**
 * Whole-token containment: "v4" must not match "ipv4", and "int8" must not
 * match "point8". Terms are already lowercase; boundaries treat any other
 * alphanumeric character as part of a different token.
 */
function containsTerm(haystack: string, term: string): boolean {
  const escaped = term.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(^|[^a-z0-9])${escaped}(?=$|[^a-z0-9])`).test(haystack);
}

export function evaluateRequirementCoverage(
  requirements: readonly string[],
  sourceText: string,
): RequirementCoverage[] {
  const haystack = sourceText.toLowerCase();
  return requirements.map((requirement) => {
    const terms = significantTokens(requirement);
    if (terms.length === 0) {
      return {
        requirement,
        covered: true,
        matchedTerms: 0,
        totalTerms: 0,
      };
    }
    const matchedTerms = terms.filter((term) => containsTerm(haystack, term)).length;
    // Version/product tokens (v7, ProviderV4, float16, int8, 1536-dim) are the
    // facts a vague page will miss; require every one of them to match.
    const specificTerms = terms.filter((term) => /\d/.test(term));
    const missingSpecific = specificTerms.some(
      (term) => !containsTerm(haystack, term),
    );
    const required = Math.max(1, Math.ceil(terms.length * 0.75));
    return {
      requirement,
      covered: !missingSpecific && matchedTerms >= required,
      matchedTerms,
      totalTerms: terms.length,
    };
  });
}

/**
 * Derives a concrete answer checklist from the user's own requirements plus the
 * evidence actually gathered this turn. Returns [] when the query contains no
 * extractable requirements, so callers can omit the plan entirely.
 */
export function deriveAnswerChecklist(
  query: string,
  evidence: ChecklistEvidence,
  requirements: readonly string[] = [],
): string[] {
  const baseRequirements =
    requirements.length > 0 ? [...requirements] : deriveAtomicRequirements(query);

  const seen = new Set<string>();
  const queryItems = baseRequirements
    .filter((item) => item.length >= 4)
    .map(capitalize)
    .filter((item) => {
      const key = item.toLowerCase().slice(0, 64);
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
