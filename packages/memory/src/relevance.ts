import type { MemoryDepth, TemporalFact } from "@anvil/protocol";
import type { MemoryEmbedder, MemoryRelevanceDecider } from "./types.ts";
import { cosineSimilarity, normalizeEntity } from "./vectors.ts";

const STOPWORDS = new Set([
  "a",
  "about",
  "also",
  "an",
  "and",
  "are",
  "as",
  "at",
  "be",
  "best",
  "by",
  "called",
  "can",
  "create",
  "currently",
  "day",
  "do",
  "does",
  "every",
  "for",
  "from",
  "give",
  "good",
  "have",
  "help",
  "how",
  "i",
  "in",
  "into",
  "is",
  "it",
  "just",
  "like",
  "list",
  "local",
  "make",
  "me",
  "minimal",
  "my",
  "need",
  "new",
  "no",
  "not",
  "now",
  "of",
  "on",
  "one",
  "or",
  "our",
  "over",
  "please",
  "quick",
  "should",
  "show",
  "simple",
  "some",
  "step",
  "steps",
  "that",
  "the",
  "their",
  "there",
  "these",
  "this",
  "time",
  "to",
  "up",
  "us",
  "use",
  "uses",
  "using",
  "very",
  "want",
  "was",
  "we",
  "what",
  "when",
  "where",
  "which",
  "who",
  "why",
  "with",
  "work",
  "working",
  "would",
  "write",
  "you",
  "your",
]);

function lightStem(token: string): string {
  if (token.length <= 4) {
    return token;
  }
  if (token.endsWith("ies") && token.length > 5) {
    return `${token.slice(0, -3)}y`;
  }
  if (token.endsWith("es") && !token.endsWith("ies") && token.length > 4) {
    return token.slice(0, -1);
  }
  if (token.endsWith("s") && !token.endsWith("ss") && token.length > 4) {
    return token.slice(0, -1);
  }
  return token;
}

export function tokenizeForMemory(text: string): Set<string> {
  const tokens = new Set<string>();
  const normalized = text
    .toLowerCase()
    .replace(/[_/:.-]+/g, " ")
    .replace(/[^a-z0-9\s]+/g, " ");
  for (const part of normalized.split(/\s+/)) {
    if (part.length < 2 || STOPWORDS.has(part)) {
      continue;
    }
    const stemmed = lightStem(part);
    if (!STOPWORDS.has(stemmed)) {
      tokens.add(stemmed);
    }
  }
  return tokens;
}

export function selectActiveFacts(
  facts: readonly TemporalFact[],
  options: { minConfidence?: number } = {},
): TemporalFact[] {
  const minConfidence = options.minConfidence ?? 0.65;
  const active = facts.filter(
    (fact) =>
      fact.validTo === null &&
      fact.supersededById === null &&
      fact.confidence >= minConfidence,
  );

  // Deduplicate active facts per (projectId, normalized entity) by newest validFrom so even
  // flat timestamp-only contradictions resolve cleanly to the latest value without
  // clobbering across global vs project scopes.
  const latestByEntity = new Map<string, TemporalFact>();
  for (const fact of active) {
    const entityKey = normalizeEntity(fact.entity) || fact.id;
    const key = `${fact.projectId ?? ""}:${entityKey}`;
    const existing = latestByEntity.get(key);
    if (!existing) {
      latestByEntity.set(key, fact);
      continue;
    }
    const factTs = Date.parse(fact.validFrom);
    const existingTs = Date.parse(existing.validFrom);
    const isNewer =
      (Number.isFinite(factTs) && Number.isFinite(existingTs) && factTs > existingTs) ||
      (factTs === existingTs && fact.confidence > existing.confidence) ||
      (factTs === existingTs &&
        fact.confidence === existing.confidence &&
        fact.bucket === "SAVED_MEMORY" &&
        existing.bucket !== "SAVED_MEMORY");
    if (isNewer) {
      latestByEntity.set(key, fact);
    }
  }

  return Array.from(latestByEntity.values()).sort(
    (a, b) => Date.parse(b.validFrom) - Date.parse(a.validFrom),
  );
}

export function scoreFactLexicalRelevance(
  query: string,
  fact: TemporalFact,
): number {
  const queryTokens = tokenizeForMemory(query);
  if (queryTokens.size === 0) {
    return 0;
  }

  const entityTokens = tokenizeForMemory(fact.entity);
  const factTokens = tokenizeForMemory(`${fact.entity} ${fact.statement}`);

  let directOverlap = 0;
  let strongTokenHit = false;
  let entityHit = false;

  for (const token of queryTokens) {
    if (factTokens.has(token)) {
      directOverlap += 1;
      if (token.length >= 4) {
        strongTokenHit = true;
      }
      if (entityTokens.has(token) && token.length >= 4) {
        entityHit = true;
      }
    }
  }

  if (directOverlap >= 2) {
    return Math.min(0.95, 0.58 + directOverlap * 0.12);
  }
  if (entityHit) {
    return 0.56;
  }
  if (strongTokenHit) {
    return 0.45;
  }
  return 0;
}

export interface ScoredFact {
  fact: TemporalFact;
  relevance: number;
}

export async function gateCandidateFacts(input: {
  query: string;
  depth: MemoryDepth;
  candidates: readonly TemporalFact[];
  decider?: MemoryRelevanceDecider;
  embedder?: MemoryEmbedder;
  maxCandidatesForDecider?: number;
  signal?: AbortSignal;
}): Promise<ScoredFact[]> {
  if (input.candidates.length === 0) {
    return [];
  }

  const maxCandidates = input.maxCandidatesForDecider ?? 36;
  const shortlisted =
    input.candidates.length <= maxCandidates
      ? [...input.candidates]
      : [...input.candidates]
          .map((fact) => ({
            fact,
            pre:
              scoreFactLexicalRelevance(input.query, fact) +
              (fact.pinned ? 0.05 : 0),
          }))
          .sort((a, b) => b.pre - a.pre)
          .slice(0, maxCandidates)
          .map((entry) => entry.fact);

  // Primary path: batched fast decision model (e.g. OpenCode Go jev-1.14)
  if (input.decider) {
    try {
      const scores: Record<string, number> = {};
      const chunkSize = 12;
      const chunks: TemporalFact[][] = [];
      for (let i = 0; i < shortlisted.length; i += chunkSize) {
        chunks.push(shortlisted.slice(i, i + chunkSize));
      }

      const batchResults = await Promise.all(
        chunks.map((chunk) =>
          input.decider!({
            query: input.query,
            candidates: chunk.map((fact) => ({
              id: fact.id,
              entity: fact.entity,
              bucket: fact.bucket,
              statement: fact.statement,
            })),
            signal: input.signal,
          }),
        ),
      );

      for (const batch of batchResults) {
        Object.assign(scores, batch);
      }

      const savedThreshold = 0.6;
      const generalThreshold = 0.75;

      const passed: ScoredFact[] = [];
      for (const fact of shortlisted) {
        const prob = scores[fact.id] ?? 0;
        const threshold =
          fact.bucket === "SAVED_MEMORY" ? savedThreshold : generalThreshold;
        if (prob >= threshold) {
          passed.push({
            fact,
            relevance: prob,
          });
        }
      }

      passed.sort((a, b) => {
        const scoreA =
          a.relevance +
          (a.fact.pinned ? 0.03 : 0) +
          (a.fact.bucket === "SAVED_MEMORY" ? 0.02 : 0);
        const scoreB =
          b.relevance +
          (b.fact.pinned ? 0.03 : 0) +
          (b.fact.bucket === "SAVED_MEMORY" ? 0.02 : 0);
        return scoreB - scoreA;
      });

      const topRelevance = passed[0]?.relevance ?? 0;
      const pruned =
        topRelevance >= 0.85
          ? passed.filter((item) => item.relevance >= topRelevance - 0.25)
          : passed;

      return pruned.slice(0, 4);
    } catch {
      // Gracefully fall back to semantic embedding + general lexical overlap gate.
    }
  }

  let queryEmbedding: Float32Array | null = null;
  let factEmbeddings: Float32Array[] | null = null;
  if (input.embedder) {
    try {
      const texts = [
        input.query,
        ...shortlisted.map((f) => `${f.entity}: ${f.statement}`),
      ];
      const vectors = await input.embedder(texts, { signal: input.signal });
      if (vectors.length === texts.length) {
        queryEmbedding = vectors[0]!;
        factEmbeddings = vectors.slice(1);
      }
    } catch {
      queryEmbedding = null;
      factEmbeddings = null;
    }
  }

  const lexicalThreshold = 0.45;
  const semanticThreshold = 0.6;
  const passed: ScoredFact[] = [];
  for (let i = 0; i < shortlisted.length; i += 1) {
    const fact = shortlisted[i]!;
    const lexical = scoreFactLexicalRelevance(input.query, fact);
    const semantic =
      queryEmbedding && factEmbeddings?.[i]
        ? cosineSimilarity(queryEmbedding, factEmbeddings[i]!)
        : 0;

    const combined =
      lexical >= lexicalThreshold
        ? Math.max(lexical, semantic)
        : semantic >= semanticThreshold
          ? semantic
          : 0;

    if (combined >= lexicalThreshold) {
      passed.push({ fact, relevance: combined });
    }
  }

  passed.sort((a, b) => {
    const scoreA =
      a.relevance +
      (a.fact.pinned ? 0.03 : 0) +
      (a.fact.bucket === "SAVED_MEMORY" ? 0.02 : 0);
    const scoreB =
      b.relevance +
      (b.fact.pinned ? 0.03 : 0) +
      (b.fact.bucket === "SAVED_MEMORY" ? 0.02 : 0);
    return scoreB - scoreA;
  });

  return passed.slice(0, 4);
}
