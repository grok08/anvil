import type { FetchFn, SearchProvider } from "../types.ts";
import { createBraveSearchProvider } from "./brave.ts";
import { createExaMcpSearchProvider, createExaSearchProvider } from "./exa.ts";
import { createSearXNGSearchProvider } from "./searxng.ts";
import { createTavilySearchProvider } from "./tavily.ts";

export interface SearchProviderFactoryOptions {
  env?: Record<string, string | undefined>;
  fetch?: FetchFn;
  allowZeroConfigFallback?: boolean;
}

export function createSearchProviderFromEnv(
  options: SearchProviderFactoryOptions = {},
): SearchProvider | undefined {
  const env = options.env ?? process.env;
  const fetchFn = options.fetch;
  const allowFallback = options.allowZeroConfigFallback ?? true;

  const explicit = env.ANVIL_SEARCH_PROVIDER?.trim().toLowerCase();
  const searxngUrl = (env.SEARXNG_URL ?? env.SEARXNG_BASE_URL)?.trim();
  const tavilyKey = env.TAVILY_API_KEY?.trim();
  const exaKey = env.EXA_API_KEY?.trim();
  const braveKey = (env.BRAVE_API_KEY ?? env.BRAVE_SEARCH_API_KEY)?.trim();

  if (explicit === "none" || explicit === "off" || explicit === "disabled") {
    return undefined;
  }

  if (explicit === "searxng") {
    if (!searxngUrl) {
      throw new Error(
        'ANVIL_SEARCH_PROVIDER="searxng" requires SEARXNG_URL or SEARXNG_BASE_URL',
      );
    }
    return createSearXNGSearchProvider({ baseUrl: searxngUrl, fetch: fetchFn });
  }

  if (explicit === "tavily") {
    if (!tavilyKey) {
      throw new Error('ANVIL_SEARCH_PROVIDER="tavily" requires TAVILY_API_KEY');
    }
    return createTavilySearchProvider({ apiKey: tavilyKey, fetch: fetchFn });
  }

  if (explicit === "exa") {
    if (!exaKey) {
      throw new Error('ANVIL_SEARCH_PROVIDER="exa" requires EXA_API_KEY');
    }
    return createExaSearchProvider({ apiKey: exaKey, fetch: fetchFn });
  }

  if (explicit === "brave") {
    if (!braveKey) {
      throw new Error(
        'ANVIL_SEARCH_PROVIDER="brave" requires BRAVE_API_KEY or BRAVE_SEARCH_API_KEY',
      );
    }
    return createBraveSearchProvider({ apiKey: braveKey, fetch: fetchFn });
  }

  if (explicit === "exa-mcp") {
    return createExaMcpSearchProvider({
      endpoint: env.EXA_MCP_URL?.trim() || undefined,
      fetch: fetchFn,
    });
  }

  // Auto-select configured provider in priority order
  if (searxngUrl) {
    return createSearXNGSearchProvider({ baseUrl: searxngUrl, fetch: fetchFn });
  }
  if (tavilyKey) {
    return createTavilySearchProvider({ apiKey: tavilyKey, fetch: fetchFn });
  }
  if (exaKey) {
    return createExaSearchProvider({ apiKey: exaKey, fetch: fetchFn });
  }
  if (braveKey) {
    return createBraveSearchProvider({ apiKey: braveKey, fetch: fetchFn });
  }

  if (allowFallback) {
    return createExaMcpSearchProvider({
      endpoint: env.EXA_MCP_URL?.trim() || undefined,
      fetch: fetchFn,
    });
  }

  return undefined;
}
