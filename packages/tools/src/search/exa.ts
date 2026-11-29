import { z } from "zod";
import type { FetchFn, SearchHit, SearchOptions, SearchProvider } from "../types.ts";
import { extractDomain, normalizeUrl } from "../url.ts";

export interface ExaConfig {
  apiKey: string;
  baseUrl?: string;
  fetch?: FetchFn;
}

export interface ExaMcpConfig {
  endpoint?: string;
  fetch?: FetchFn;
  maxConcurrent?: number;
  maxRetries?: number;
  retryDelayMs?: number;
}

const ExaApiResponseSchema = z.object({
  results: z
    .array(
      z.object({
        url: z.string().min(1),
        title: z.string().nullable().optional(),
        text: z.string().nullable().optional(),
        highlights: z.array(z.string()).optional(),
        publishedDate: z.string().nullable().optional(),
        score: z.number().optional(),
      }),
    )
    .default([]),
});

const ExaMcpRpcEnvelopeSchema = z.object({
  result: z
    .object({
      content: z
        .array(
          z.object({
            type: z.string(),
            text: z.string().optional(),
          }),
        )
        .default([]),
    })
    .optional(),
  error: z
    .object({
      code: z.number().optional(),
      message: z.string(),
    })
    .optional(),
});

export function createExaSearchProvider(config: ExaConfig): SearchProvider {
  const apiKey = config.apiKey.trim();
  if (!apiKey) {
    throw new Error("Exa search provider requires a non-empty apiKey");
  }
  const baseUrl = (config.baseUrl ?? "https://api.exa.ai").replace(/\/+$/, "");
  const fetchFn = config.fetch ?? globalThis.fetch;

  return {
    name: "exa",

    async search(query: string, opts: SearchOptions): Promise<SearchHit[]> {
      const payload: Record<string, unknown> = {
        query,
        numResults: Math.max(1, Math.min(opts.maxResults, 20)),
        type: "auto",
        contents: {
          text: { maxCharacters: 4000 },
          highlights: { numSentences: 3 },
        },
      };

      if (opts.recencyDays && opts.recencyDays > 0) {
        const start = new Date(
          Date.now() - opts.recencyDays * 24 * 60 * 60 * 1000,
        ).toISOString();
        payload.startPublishedDate = start;
      }

      const response = await fetchFn(`${baseUrl}/search`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          "x-api-key": apiKey,
          "User-Agent": "anvil/0.1.0",
        },
        body: JSON.stringify(payload),
        signal: opts.signal,
      });

      if (!response.ok) {
        throw new Error(`Exa search failed with HTTP ${response.status}`);
      }

      const parsed = ExaApiResponseSchema.parse(await response.json());
      const hits: SearchHit[] = [];

      for (const item of parsed.results) {
        const normalized = normalizeUrl(item.url);
        if (!normalized) continue;
        const snippet =
          item.highlights?.join(" ").trim() ||
          item.text?.slice(0, 400).trim() ||
          "";
        hits.push({
          url: normalized,
          title: item.title?.trim() || extractDomain(normalized),
          domain: extractDomain(normalized),
          snippet,
          publishedAt: item.publishedDate?.trim() || undefined,
          score: item.score,
          rawContent: item.text?.trim() || undefined,
        });
        if (hits.length >= opts.maxResults) {
          break;
        }
      }

      return hits;
    },
  };
}

export function parseExaMcpTextResults(rawText: string, maxResults: number): SearchHit[] {
  const hits: SearchHit[] = [];
  const blocks = rawText
    .split(/(?:^|\r?\n\r?\n)Title:\s+/)
    .map((b) => b.trim())
    .filter((b) => b.length > 0);

  for (let i = 0; i < blocks.length; i++) {
    const block = blocks[i]!;
    const lines = block.split(/\r?\n/);
    const titleLine = lines[0]?.trim() ?? "";

    let urlRaw = "";
    let publishedAt: string | undefined;
    let bodyStartIdx = 1;

    for (let j = 1; j < lines.length; j++) {
      const line = lines[j]!;
      if (line.startsWith("URL:")) {
        urlRaw = line.slice(4).trim();
        bodyStartIdx = j + 1;
      } else if (line.startsWith("Published Date:")) {
        const val = line.slice("Published Date:".length).trim();
        if (val && val !== "N/A") publishedAt = val;
        bodyStartIdx = j + 1;
      } else if (line.startsWith("Published:")) {
        const val = line.slice("Published:".length).trim();
        if (val && val !== "N/A") publishedAt = val;
        bodyStartIdx = j + 1;
      } else if (line.startsWith("Author:")) {
        bodyStartIdx = j + 1;
      } else if (line.startsWith("Highlights:") || line.startsWith("Text:")) {
        bodyStartIdx = j + 1;
        break;
      } else if (urlRaw) {
        bodyStartIdx = j;
        break;
      }
    }

    const normalized = normalizeUrl(urlRaw);
    if (!normalized) continue;

    const rawContent = lines.slice(bodyStartIdx).join("\n").trim();
    const snippet = rawContent
      .replace(/[#*_`>]+/g, " ")
      .replace(/\s+/g, " ")
      .trim()
      .slice(0, 360);

    hits.push({
      url: normalized,
      title: titleLine || extractDomain(normalized),
      domain: extractDomain(normalized),
      snippet,
      publishedAt,
      score: Math.max(0.1, 1 - i * 0.08),
      rawContent: rawContent || undefined,
    });

    if (hits.length >= maxResults) {
      break;
    }
  }

  return hits;
}

function extractMcpPayloadJson(contentType: string, bodyText: string): unknown {
  if (contentType.includes("text/event-stream") || bodyText.includes("data:")) {
    const dataLines = bodyText
      .split(/\r?\n/)
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice(5).trim())
      .filter((line) => line.length > 0 && line !== "[DONE]");
    const lastPayload = dataLines.at(-1);
    if (!lastPayload) {
      throw new Error("Exa MCP SSE stream returned no data payload");
    }
    return JSON.parse(lastPayload);
  }
  return JSON.parse(bodyText);
}

class ConcurrencyGate {
  private active = 0;
  private readonly waiters: Array<() => void> = [];

  constructor(private readonly maxConcurrent: number) {}

  async run<T>(fn: () => Promise<T>): Promise<T> {
    if (this.active >= this.maxConcurrent) {
      await new Promise<void>((resolve) => {
        this.waiters.push(resolve);
      });
    }
    this.active += 1;
    try {
      return await fn();
    } finally {
      this.active -= 1;
      const next = this.waiters.shift();
      if (next) {
        next();
      }
    }
  }
}

async function delayWithAbort(ms: number, signal?: AbortSignal): Promise<void> {
  if (signal?.aborted) {
    throw signal.reason ?? new DOMException("Aborted", "AbortError");
  }
  await new Promise<void>((resolve, reject) => {
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(signal?.reason ?? new DOMException("Aborted", "AbortError"));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

export function createExaMcpSearchProvider(
  config: ExaMcpConfig = {},
): SearchProvider {
  const endpoint = (config.endpoint ?? "https://mcp.exa.ai/mcp").trim();
  const fetchFn = config.fetch ?? globalThis.fetch;
  const gate = new ConcurrencyGate(Math.max(1, config.maxConcurrent ?? 2));
  const maxRetries = Math.max(0, config.maxRetries ?? 2);
  const retryDelayMs = Math.max(10, config.retryDelayMs ?? 650);

  return {
    name: "exa-mcp",

    async search(query: string, opts: SearchOptions): Promise<SearchHit[]> {
      return gate.run(async () => {
        let lastError: Error | undefined;

        for (let attempt = 0; attempt <= maxRetries; attempt++) {
          const response = await fetchFn(endpoint, {
            method: "POST",
            headers: {
              "Content-Type": "application/json",
              Accept: "application/json, text/event-stream",
              "User-Agent": "anvil/0.1.0",
            },
            body: JSON.stringify({
              jsonrpc: "2.0",
              id: 1,
              method: "tools/call",
              params: {
                name: "web_search_exa",
                arguments: {
                  query,
                  numResults: Math.max(1, Math.min(opts.maxResults, 10)),
                },
              },
            }),
            signal: opts.signal,
          });

          if (response.status === 429 || response.status >= 500) {
            lastError = new Error(
              `Exa MCP search failed with HTTP ${response.status}`,
            );
            if (attempt < maxRetries) {
              const retryAfterSec = Number.parseFloat(
                response.headers.get("retry-after") ?? "",
              );
              const waitMs =
                Number.isFinite(retryAfterSec) && retryAfterSec > 0
                  ? Math.min(retryAfterSec * 1000, 4_000)
                  : retryDelayMs * (attempt + 1);
              await delayWithAbort(waitMs, opts.signal);
              continue;
            }
            throw lastError;
          }

          if (!response.ok) {
            throw new Error(`Exa MCP search failed with HTTP ${response.status}`);
          }

          const contentType = response.headers.get("content-type") ?? "";
          const rawBody = await response.text();
          const rpc = ExaMcpRpcEnvelopeSchema.parse(
            extractMcpPayloadJson(contentType, rawBody),
          );

          if (rpc.error) {
            throw new Error(`Exa MCP error: ${rpc.error.message}`);
          }

          const combinedText = (rpc.result?.content ?? [])
            .map((part) => part.text ?? "")
            .join("\n\n");

          return parseExaMcpTextResults(combinedText, opts.maxResults);
        }

        throw lastError ?? new Error("Exa MCP search failed");
      });
    },
  };
}
