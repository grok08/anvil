import type { SearchHit } from "../types.ts";
import { normalizeUrl, toRawTextUrlIfApplicable } from "../url.ts";

const HIGH_AUTHORITY_DOMAINS = new Set([
  "bun.sh",
  "bun.com",
  "tc39.es",
  "262.ecma-international.org",
  "ecma-international.org",
  "typescriptlang.org",
  "devblogs.microsoft.com",
  "learn.microsoft.com",
  "ai-sdk.dev",
  "sdk.vercel.ai",
  "vercel.com",
  "github.com",
  "raw.githubusercontent.com",
  "developer.mozilla.org",
  "nodejs.org",
  "npmjs.com",
  "sqlite.org",
  "postgresql.org",
  "turso.tech",
  "docs.turso.tech",
  "pglite.dev",
  "electric-sql.com",
  "hono.dev",
  "orm.drizzle.team",
  "react.dev",
  "vitejs.dev",
  "w3.org",
  "rfc-editor.org",
  "datatracker.ietf.org",
  "arxiv.org",
]);

const LOW_AUTHORITY_DOMAINS = new Set([
  "w3schools.com",
  "geeksforgeeks.org",
  "tutorialspoint.com",
  "quora.com",
  "pinterest.com",
  "facebook.com",
  "instagram.com",
  "tiktok.com",
]);

export interface RankedSearchHit extends SearchHit {
  normalizedUrl: string;
  queryMatches: number;
  combinedScore: number;
}

export function scoreDomainAuthority(domain: string): number {
  const lower = domain.toLowerCase();
  if (HIGH_AUTHORITY_DOMAINS.has(lower)) {
    return 1.35;
  }
  if (LOW_AUTHORITY_DOMAINS.has(lower)) {
    return 0.55;
  }
  if (
    lower.endsWith(".gov") ||
    lower.endsWith(".edu") ||
    lower.startsWith("docs.") ||
    lower.endsWith(".dev")
  ) {
    return 1.15;
  }
  return 1.0;
}

export function scoreRecency(
  publishedAt: string | undefined,
  nowMs: number = Date.now(),
): number {
  if (!publishedAt) {
    return 1.0;
  }
  const parsed = Date.parse(publishedAt);
  if (Number.isNaN(parsed)) {
    return 1.0;
  }
  const ageDays = (nowMs - parsed) / (24 * 60 * 60 * 1000);
  if (ageDays < -30) {
    return 0.9; // Implausible future timestamp
  }
  if (ageDays <= 30) return 1.25;
  if (ageDays <= 180) return 1.15;
  if (ageDays <= 365) return 1.05;
  if (ageDays <= 730) return 0.95;
  return 0.85;
}

function isNonExtractableMediaUrl(url: string): boolean {
  const lower = url.toLowerCase();
  return (
    lower.includes("youtube.com/watch") ||
    lower.includes("youtu.be/") ||
    lower.includes("vimeo.com/")
  );
}

function canonicalDedupKey(normalizedUrl: string): string {
  // Collapse github.com/.../blob/<branch>/<file> and raw.githubusercontent.com/.../<ref>/<file>
  const rawForm = toRawTextUrlIfApplicable(normalizedUrl);
  const rawMatch = rawForm.match(
    /^https:\/\/raw\.githubusercontent\.com\/([^/]+)\/([^/]+)\/[^/]+\/(.+)$/i,
  );
  if (rawMatch) {
    return `github-raw:${rawMatch[1]!.toLowerCase()}/${rawMatch[2]!.toLowerCase()}/${rawMatch[3]!.toLowerCase()}`;
  }
  return normalizedUrl;
}

export function deduplicateAndRankHits(
  hitBatches: readonly (readonly SearchHit[])[],
  options: {
    maxPerDomain?: number;
    focusTerms?: readonly string[];
    nowMs?: number;
  } = {},
): RankedSearchHit[] {
  const maxPerDomain = options.maxPerDomain ?? 2;
  const focusTerms = options.focusTerms ?? [];
  const nowMs = options.nowMs ?? Date.now();
  const byKey = new Map<string, RankedSearchHit>();
  const batchKeys: string[][] = [];

  for (const batch of hitBatches) {
    const keysForBatch: string[] = [];
    for (let rank = 0; rank < batch.length; rank++) {
      const hit = batch[rank]!;
      const normalizedUrl = normalizeUrl(hit.url);
      if (!normalizedUrl || isNonExtractableMediaUrl(normalizedUrl)) continue;

      const key = canonicalDedupKey(normalizedUrl);
      keysForBatch.push(key);

      const baseProviderScore =
        hit.score !== undefined && Number.isFinite(hit.score)
          ? Math.max(0.1, Math.min(2.0, hit.score))
          : Math.max(0.2, 1.0 - rank * 0.08);

      const existing = byKey.get(key);
      if (existing) {
        existing.queryMatches += 1;
        if (!existing.publishedAt && hit.publishedAt) {
          existing.publishedAt = hit.publishedAt;
        }
        if ((hit.rawContent?.length ?? 0) > (existing.rawContent?.length ?? 0)) {
          existing.rawContent = hit.rawContent;
        }
        if (hit.snippet.length > existing.snippet.length) {
          existing.snippet = hit.snippet;
        }
        existing.score = Math.max(existing.score ?? 0, baseProviderScore);
      } else {
        byKey.set(key, {
          ...hit,
          url: normalizedUrl,
          normalizedUrl,
          queryMatches: 1,
          score: baseProviderScore,
          combinedScore: 0,
        });
      }
    }
    batchKeys.push(keysForBatch);
  }

  const scoredByKey = new Map<string, RankedSearchHit>();
  for (const [key, hit] of byKey.entries()) {
    const authority = scoreDomainAuthority(hit.domain);
    const recency = scoreRecency(hit.publishedAt, nowMs);
    const multiQueryBoost = 1 + Math.min(hit.queryMatches - 1, 3) * 0.22;
    const contentBonus = hit.rawContent && hit.rawContent.length > 200 ? 1.05 : 1.0;

    // Query relevance factor prevents unrelated recent high-authority pages from outranking relevant docs
    let relevanceMultiplier = 1.0;
    if (focusTerms.length > 0) {
      const haystack = `${hit.title} ${hit.url} ${hit.snippet}`.toLowerCase();
      let matched = 0;
      for (const term of focusTerms) {
        if (haystack.includes(term)) {
          matched += 1;
        }
      }
      const ratio = matched / Math.min(focusTerms.length, 6);
      relevanceMultiplier = matched === 0 ? 0.35 : 0.75 + Math.min(ratio, 1.5) * 0.65;
    }

    const lowerUrl = hit.url.toLowerCase();
    const formatPenalty = lowerUrl.endsWith(".d.ts") ? 0.45 : 1.0;

    const base = hit.score ?? 0.5;
    scoredByKey.set(key, {
      ...hit,
      combinedScore:
        Math.round(
          base *
            authority *
            recency *
            multiQueryBoost *
            contentBonus *
            relevanceMultiplier *
            formatPenalty *
            1000,
        ) / 1000,
    });
  }

  const selected: RankedSearchHit[] = [];
  const chosenKeys = new Set<string>();
  const domainCounts = new Map<string, number>();

  const tryPick = (key: string): boolean => {
    if (chosenKeys.has(key)) return false;
    const hit = scoredByKey.get(key);
    if (!hit) return false;
    const count = domainCounts.get(hit.domain) ?? 0;
    if (count >= maxPerDomain) return false;
    chosenKeys.add(key);
    domainCounts.set(hit.domain, count + 1);
    selected.push(hit);
    return true;
  };

  // Round-robin pass: ensure every decomposed query batch contributes its highest-scoring unique hit first
  if (batchKeys.length > 1) {
    for (const keys of batchKeys) {
      const sortedBatch = [...new Set(keys)]
        .map((k) => ({ key: k, score: scoredByKey.get(k)?.combinedScore ?? 0 }))
        .sort((a, b) => b.score - a.score);
      for (const item of sortedBatch) {
        if (tryPick(item.key)) {
          break;
        }
      }
    }
  }

  const remainingSorted = Array.from(scoredByKey.entries())
    .filter(([key]) => !chosenKeys.has(key))
    .sort((a, b) => b[1].combinedScore - a[1].combinedScore);

  const overflow: RankedSearchHit[] = [];
  for (const [key, hit] of remainingSorted) {
    if (!tryPick(key)) {
      overflow.push(hit);
    }
  }

  return [...selected, ...overflow];
}
