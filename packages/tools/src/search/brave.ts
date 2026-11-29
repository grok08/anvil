import { z } from "zod";
import type { FetchFn, SearchHit, SearchOptions, SearchProvider } from "../types.ts";
import { extractDomain, normalizeUrl } from "../url.ts";

export interface BraveConfig {
  apiKey: string;
  baseUrl?: string;
  fetch?: FetchFn;
}

const BraveResponseSchema = z.object({
  web: z
    .object({
      results: z
        .array(
          z.object({
            url: z.string().min(1),
            title: z.string().optional(),
            description: z.string().optional(),
            page_age: z.string().nullable().optional(),
            age: z.string().nullable().optional(),
          }),
        )
        .default([]),
    })
    .optional(),
});

function recencyToFreshness(recencyDays?: number): string | undefined {
  if (!recencyDays || recencyDays <= 0) return undefined;
  if (recencyDays <= 1) return "pd";
  if (recencyDays <= 7) return "pw";
  if (recencyDays <= 31) return "pm";
  return "py";
}

export function createBraveSearchProvider(config: BraveConfig): SearchProvider {
  const apiKey = config.apiKey.trim();
  if (!apiKey) {
    throw new Error("Brave search provider requires a non-empty apiKey");
  }
  const baseUrl = (
    config.baseUrl ?? "https://api.search.brave.com/res/v1/web/search"
  ).replace(/\/+$/, "");
  const fetchFn = config.fetch ?? globalThis.fetch;

  return {
    name: "brave",

    async search(query: string, opts: SearchOptions): Promise<SearchHit[]> {
      const url = new URL(baseUrl);
      url.searchParams.set("q", query);
      url.searchParams.set("count", String(Math.max(1, Math.min(opts.maxResults, 20))));
      const freshness = recencyToFreshness(opts.recencyDays);
      if (freshness) {
        url.searchParams.set("freshness", freshness);
      }

      const response = await fetchFn(url.toString(), {
        method: "GET",
        headers: {
          Accept: "application/json",
          "X-Subscription-Token": apiKey,
          "User-Agent": "anvil/0.1.0",
        },
        signal: opts.signal,
      });

      if (!response.ok) {
        throw new Error(`Brave search failed with HTTP ${response.status}`);
      }

      const parsed = BraveResponseSchema.parse(await response.json());
      const hits: SearchHit[] = [];

      for (let i = 0; i < (parsed.web?.results.length ?? 0); i++) {
        const item = parsed.web!.results[i]!;
        const normalized = normalizeUrl(item.url);
        if (!normalized) continue;
        hits.push({
          url: normalized,
          title: item.title?.trim() || extractDomain(normalized),
          domain: extractDomain(normalized),
          snippet: item.description?.trim() ?? "",
          publishedAt: item.page_age?.trim() || item.age?.trim() || undefined,
          score: Math.max(0.1, 1 - i * 0.08),
        });
        if (hits.length >= opts.maxResults) {
          break;
        }
      }

      return hits;
    },
  };
}
