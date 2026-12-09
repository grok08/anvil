import {
  SourceRecordSchema,
  type AttemptRecord,
  type SourceRecord,
} from "@anvil/protocol";
import {
  createReadabilityPageExtractor,
  extractFocusTerms,
  selectRelevantExcerpt,
} from "../extract/page-extractor.ts";
import { createSearchProviderFromEnv } from "../search/factory.ts";
import type {
  FetchFn,
  GroundedSource,
  PageExtractor,
  ResearchPipeline,
  ResearchRequest,
  ResearchResult,
  SearchHit,
  SearchProvider,
} from "../types.ts";
import { deduplicateAndRankHits, type RankedSearchHit } from "./ranker.ts";

export interface ResearchPipelineConfig {
  searchProvider: SearchProvider;
  pageExtractor?: PageExtractor;
  defaultMaxResultsPerQuery?: number;
  defaultMaxQueries?: number;
  defaultMaxPages?: number;
  defaultPageTimeoutMs?: number;
  defaultMaxCharsPerPage?: number;
  defaultMaxTotalEvidenceChars?: number;
}

const DEFAULT_MAX_RESULTS_PER_QUERY = 5;
const DEFAULT_MAX_QUERIES = 4;
const DEFAULT_MAX_PAGES = 5;
const DEFAULT_PAGE_TIMEOUT_MS = 8_000;
const DEFAULT_MAX_CHARS_PER_PAGE = 6_500;
const DEFAULT_RAW_EXTRACT_CEILING = 80_000;
const DEFAULT_MAX_TOTAL_EVIDENCE_CHARS = 30_000;

export function formatEvidencePromptBlock(
  sources: readonly GroundedSource[],
  maxTotalChars: number = DEFAULT_MAX_TOTAL_EVIDENCE_CHARS,
): string {
  if (sources.length === 0) {
    return "";
  }

  const lines: string[] = [
    `Numbered sources available for citation ([1]..[${sources.length}]):`,
    "Cite supporting factual claims inline with [n] matching only these source numbers. Never invent citation numbers outside this list or fabricate URLs.",
    "",
  ];

  let remainingChars = maxTotalChars;
  const perSourceFloor = Math.max(
    600,
    Math.floor(maxTotalChars / Math.max(1, sources.length)),
  );

  for (const entry of sources) {
    const { source, markdown } = entry;
    const header = [
      `[${source.id}] ${source.title}`,
      `URL: ${source.url}`,
      source.publishedAt ? `Published: ${source.publishedAt}` : null,
    ]
      .filter(Boolean)
      .join(" | ");

    const budget = Math.min(remainingChars, Math.max(perSourceFloor, 1_500));
    const excerpt =
      markdown.length > budget
        ? `${markdown.slice(0, budget).trimEnd()}\n[truncated]`
        : markdown;

    lines.push(header);
    lines.push(excerpt);
    lines.push("");

    remainingChars = Math.max(0, remainingChars - excerpt.length);
  }

  return lines.join("\n").trim();
}

export function createResearchPipeline(
  config: ResearchPipelineConfig,
): ResearchPipeline {
  const searchProvider = config.searchProvider;
  const pageExtractor = config.pageExtractor ?? createReadabilityPageExtractor();
  const defaultMaxResultsPerQuery =
    config.defaultMaxResultsPerQuery ?? DEFAULT_MAX_RESULTS_PER_QUERY;
  const defaultMaxQueries = config.defaultMaxQueries ?? DEFAULT_MAX_QUERIES;
  const defaultMaxPages = config.defaultMaxPages ?? DEFAULT_MAX_PAGES;
  const defaultPageTimeoutMs =
    config.defaultPageTimeoutMs ?? DEFAULT_PAGE_TIMEOUT_MS;
  const defaultMaxCharsPerPage =
    config.defaultMaxCharsPerPage ?? DEFAULT_MAX_CHARS_PER_PAGE;
  const defaultMaxTotalEvidenceChars =
    config.defaultMaxTotalEvidenceChars ?? DEFAULT_MAX_TOTAL_EVIDENCE_CHARS;

  return {
    providerName: searchProvider.name,

    async research(request: ResearchRequest): Promise<ResearchResult> {
      const maxQueries = Math.max(
        1,
        request.maxQueries ?? defaultMaxQueries,
      );
      const queries = Array.from(
        new Set(
          request.queries
            .map((q) => q.trim())
            .filter((q) => q.length > 0),
        ),
      ).slice(0, maxQueries);

      if (queries.length === 0) {
        return { sources: [], attempts: [], evidencePromptBlock: "" };
      }

      const maxResultsPerQuery =
        request.maxResultsPerQuery ?? defaultMaxResultsPerQuery;
      const maxPages = Math.max(1, request.maxPages ?? defaultMaxPages);
      const pageTimeoutMs = request.pageTimeoutMs ?? defaultPageTimeoutMs;
      const maxCharsPerPage = request.maxCharsPerPage ?? defaultMaxCharsPerPage;
      const maxTotalEvidenceChars =
        request.maxTotalEvidenceChars ?? defaultMaxTotalEvidenceChars;

      const attempts: AttemptRecord[] = [];
      request.onStage?.("searching", queries.join(" | "));

      // 1. Parallel query fan-out
      const searchBatches = await Promise.all(
        queries.map(async (query): Promise<SearchHit[]> => {
          const started = performance.now();
          try {
            const hits = await searchProvider.search(query, {
              maxResults: maxResultsPerQuery,
              recencyDays: request.recencyDays,
              signal: request.signal,
            });
            attempts.push({
              subsystem: "search",
              target: `${searchProvider.name}:${query}`,
              outcome: hits.length > 0 ? "succeeded" : "skipped",
              reason: hits.length > 0 ? undefined : "No search results returned",
              durationMs: Math.round((performance.now() - started) * 100) / 100,
            });
            return hits;
          } catch (error) {
            attempts.push({
              subsystem: "search",
              target: `${searchProvider.name}:${query}`,
              outcome: "failed",
              reason: error instanceof Error ? error.message : String(error),
              durationMs: Math.round((performance.now() - started) * 100) / 100,
            });
            return [];
          }
        }),
      );

      if (request.signal?.aborted) {
        return { sources: [], attempts, evidencePromptBlock: "" };
      }

      // 2. URL deduplication + authority/recency/relevance ranking
      const focusTerms = extractFocusTerms(queries);
      const ranked = deduplicateAndRankHits(searchBatches, {
        maxPerDomain: 2,
        focusTerms,
      });
      if (ranked.length === 0) {
        return { sources: [], attempts, evidencePromptBlock: "" };
      }

      // 3. Parallel full-page Markdown extraction on top candidates
      const candidatePool = ranked.slice(0, Math.min(ranked.length, maxPages + 2));
      request.onStage?.(
        "reading_sources",
        `${Math.min(ranked.length, maxPages)} sources`,
      );

      interface ExtractionOutcome {
        hit: RankedSearchHit;
        markdown: string;
        title: string;
        snippet: string;
        publishedAt?: string;
        extractedChars: number;
      }

      const extractedResults = await Promise.all(
        candidatePool.map(async (hit): Promise<ExtractionOutcome | null> => {
          if (request.signal?.aborted) {
            return null;
          }
          const started = performance.now();
          try {
            const page = await pageExtractor.extract(hit.url, {
              timeoutMs: pageTimeoutMs,
              maxChars: Math.max(maxCharsPerPage, DEFAULT_RAW_EXTRACT_CEILING),
              signal: request.signal,
            });

            if (page.markdown.trim().length < 100) {
              attempts.push({
                subsystem: "fetch",
                target: hit.url,
                outcome: "skipped",
                reason: "Extracted page content too short (<100 chars)",
                durationMs: Math.round((performance.now() - started) * 100) / 100,
              });

              const fallbackText = hit.rawContent?.trim() || hit.snippet.trim();
              if (fallbackText.length >= 40) {
                const selectedFallback = selectRelevantExcerpt(
                  fallbackText,
                  focusTerms,
                  maxCharsPerPage,
                );
                return {
                  hit,
                  markdown: selectedFallback,
                  title: hit.title,
                  snippet: hit.snippet || fallbackText.slice(0, 320),
                  publishedAt: hit.publishedAt ?? page.publishedAt,
                  extractedChars: selectedFallback.length,
                };
              }
              return null;
            }

            attempts.push({
              subsystem: "fetch",
              target: hit.url,
              outcome: "succeeded",
              durationMs: Math.round((performance.now() - started) * 100) / 100,
            });

            const focusedMarkdown = selectRelevantExcerpt(
              page.markdown,
              focusTerms,
              maxCharsPerPage,
            );

            return {
              hit,
              markdown: focusedMarkdown,
              title: page.title || hit.title,
              snippet: page.snippet || hit.snippet,
              publishedAt: page.publishedAt ?? hit.publishedAt,
              extractedChars: focusedMarkdown.length,
            };
          } catch (error) {
            const reason =
              error instanceof Error ? error.message : String(error);
            attempts.push({
              subsystem: "fetch",
              target: hit.url,
              outcome: "failed",
              reason,
              durationMs: Math.round((performance.now() - started) * 100) / 100,
            });

            // Fall back to search provider's rawContent/snippet when direct fetch is blocked (e.g., 403/timeout)
            const fallbackText = hit.rawContent?.trim() || hit.snippet.trim();
            if (fallbackText.length >= 60) {
              const selectedFallback = selectRelevantExcerpt(
                fallbackText,
                focusTerms,
                maxCharsPerPage,
              );
              return {
                hit,
                markdown: selectedFallback,
                title: hit.title,
                snippet: hit.snippet || fallbackText.slice(0, 320),
                publishedAt: hit.publishedAt,
                extractedChars: selectedFallback.length,
              };
            }
            return null;
          }
        }),
      );

      // Record skipped hits beyond candidatePool
      for (const skippedHit of ranked.slice(candidatePool.length)) {
        attempts.push({
          subsystem: "fetch",
          target: skippedHit.url,
          outcome: "skipped",
          reason: "Below top-N rank cutoff",
          durationMs: 0,
        });
      }

      // 4. Register 1-based SourceRecords for top `maxPages` valid results
      const validOutcomes = extractedResults
        .filter((item): item is ExtractionOutcome => item !== null)
        .slice(0, maxPages);

      const sources: GroundedSource[] = validOutcomes.map((item, idx) => {
        const source: SourceRecord = SourceRecordSchema.parse({
          id: idx + 1,
          url: item.hit.url,
          title: item.title || item.hit.domain,
          domain: item.hit.domain,
          publishedAt: item.publishedAt,
          snippet: item.snippet,
          extractedChars: item.extractedChars,
          kind: "web",
        });
        return {
          source,
          markdown: item.markdown,
        };
      });

      const evidencePromptBlock = formatEvidencePromptBlock(
        sources,
        maxTotalEvidenceChars,
      );

      return {
        sources,
        attempts,
        evidencePromptBlock,
      };
    },

    async fetchPage(
      url: string,
      focusQuery?: string,
      signal?: AbortSignal,
    ): Promise<GroundedSource> {
      const page = await pageExtractor.extract(url, {
        timeoutMs: defaultPageTimeoutMs,
        maxChars: Math.max(defaultMaxCharsPerPage, DEFAULT_RAW_EXTRACT_CEILING),
        signal,
      });
      const focusTerms = focusQuery?.trim()
        ? extractFocusTerms([focusQuery])
        : [];
      const excerpt =
        focusTerms.length > 0
          ? selectRelevantExcerpt(
              page.markdown,
              focusTerms,
              defaultMaxCharsPerPage,
            )
          : page.markdown.slice(0, defaultMaxCharsPerPage);
      const source: SourceRecord = SourceRecordSchema.parse({
        id: 1,
        url: page.url,
        title: page.title || page.domain,
        domain: page.domain,
        publishedAt: page.publishedAt,
        snippet: page.snippet,
        extractedChars: excerpt.length,
        kind: "web",
      });
      return {
        source,
        markdown: excerpt,
      };
    },
  };
}

export function createResearchPipelineFromEnv(options: {
  env?: Record<string, string | undefined>;
  fetch?: FetchFn;
  allowZeroConfigFallback?: boolean;
  allowPrivateHosts?: boolean;
} = {}): ResearchPipeline | undefined {
  const searchProvider = createSearchProviderFromEnv({
    env: options.env,
    fetch: options.fetch,
    allowZeroConfigFallback: options.allowZeroConfigFallback,
  });
  if (!searchProvider) {
    return undefined;
  }
  const pageExtractor = createReadabilityPageExtractor({
    fetch: options.fetch,
    allowPrivateHosts: options.allowPrivateHosts,
  });
  return createResearchPipeline({
    searchProvider,
    pageExtractor,
  });
}
