import { z } from "zod";
import type { FetchFn, SearchHit, SearchOptions, SearchProvider } from "../types.ts";
import { extractDomain, normalizeUrl } from "../url.ts";

export interface TavilyConfig {
  apiKey: string;
  baseUrl?: string;
  searchDepth?: "basic" | "advanced";
  fetch?: FetchFn;
}

const TavilyResponseSchema = z.object({
  results: z
    .array(
      z.object({
        url: z.string().min(1),
        title: z.string().optional(),
        content: z.string().optional(),
        raw_content: z.string().nullable().optional(),
        published_date: z.string().nullable().optional(),
        score: z.number().optional(),
      }),
    )
    .default([]),
});

export function createTavilySearchProvider(
  config: TavilyConfig,
): SearchProvider {
  const apiKey = config.apiKey.trim();
  if (!apiKey) {
    throw new Error("Tavily search provider requires a non-empty apiKey");
  }
  const baseUrl = (config.baseUrl ?? "https://api.tavily.com").replace(/\/+$/, "");
  const searchDepth = config.searchDepth ?? "basic";
  const fetchFn = config.fetch ?? globalThis.fetch;

  return {
    name: "tavily",

    async search(query: string, opts: SearchOptions): Promise<SearchHit[]> {
      const payload: Record<string, unknown> = {
        api_key: apiKey,
        query,
        max_results: Math.max(1, Math.min(opts.maxResults, 20)),
        search_depth: searchDepth,
        include_raw_content: true,
      };
      if (opts.recencyDays && opts.recencyDays > 0) {
        payload.days = opts.recencyDays;
      }

      const response = await fetchFn(`${baseUrl}/search`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "User-Agent": "anvil/0.1.0",
        },
        body: JSON.stringify(payload),
        signal: opts.signal,
      });

      if (!response.ok) {
        throw new Error(`Tavily search failed with HTTP ${response.status}`);
      }

      const parsed = TavilyResponseSchema.parse(await response.json());
      const hits: SearchHit[] = [];

      for (const item of parsed.results) {
        const normalized = normalizeUrl(item.url);
        if (!normalized) continue;
        hits.push({
          url: normalized,
          title: item.title?.trim() || extractDomain(normalized),
          domain: extractDomain(normalized),
          snippet: item.content?.trim() ?? "",
          publishedAt: item.published_date?.trim() || undefined,
          score: item.score,
          rawContent: item.raw_content?.trim() || undefined,
        });
        if (hits.length >= opts.maxResults) {
          break;
        }
      }

      return hits;
    },
  };
}
