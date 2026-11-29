import { z } from "zod";
import type { FetchFn, SearchHit, SearchOptions, SearchProvider } from "../types.ts";
import { extractDomain, normalizeUrl } from "../url.ts";

export interface SearXNGConfig {
  baseUrl: string;
  fetch?: FetchFn;
  userAgent?: string;
}

const SearXNGResponseSchema = z.object({
  results: z
    .array(
      z.object({
        url: z.string().min(1),
        title: z.string().optional(),
        content: z.string().optional(),
        publishedDate: z.string().nullable().optional(),
        score: z.number().optional(),
      }),
    )
    .default([]),
});

function recencyToTimeRange(recencyDays?: number): string | undefined {
  if (!recencyDays || recencyDays <= 0) return undefined;
  if (recencyDays <= 1) return "day";
  if (recencyDays <= 7) return "week";
  if (recencyDays <= 31) return "month";
  return "year";
}

export function createSearXNGSearchProvider(
  config: SearXNGConfig,
): SearchProvider {
  const baseUrl = config.baseUrl.trim().replace(/\/+$/, "");
  if (!baseUrl) {
    throw new Error("SearXNG search provider requires a non-empty baseUrl");
  }
  const fetchFn = config.fetch ?? globalThis.fetch;
  const userAgent = config.userAgent ?? "anvil/0.1.0";

  return {
    name: "searxng",

    async search(query: string, opts: SearchOptions): Promise<SearchHit[]> {
      const url = new URL(`${baseUrl}/search`);
      url.searchParams.set("q", query);
      url.searchParams.set("format", "json");
      const timeRange = recencyToTimeRange(opts.recencyDays);
      if (timeRange) {
        url.searchParams.set("time_range", timeRange);
      }

      const response = await fetchFn(url.toString(), {
        method: "GET",
        headers: {
          Accept: "application/json",
          "User-Agent": userAgent,
        },
        signal: opts.signal,
      });

      if (!response.ok) {
        throw new Error(`SearXNG search failed with HTTP ${response.status}`);
      }

      const parsed = SearXNGResponseSchema.parse(await response.json());
      const hits: SearchHit[] = [];

      for (const item of parsed.results) {
        const normalized = normalizeUrl(item.url);
        if (!normalized) continue;
        hits.push({
          url: normalized,
          title: item.title?.trim() || extractDomain(normalized),
          domain: extractDomain(normalized),
          snippet: item.content?.trim() ?? "",
          publishedAt: item.publishedDate?.trim() || undefined,
          score: item.score,
        });
        if (hits.length >= opts.maxResults) {
          break;
        }
      }

      return hits;
    },
  };
}
