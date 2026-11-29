import { Readability } from "@mozilla/readability";
import { parseHTML } from "linkedom";
import TurndownService from "turndown";
import type {
  ExtractedPage,
  FetchFn,
  PageExtractOptions,
  PageExtractor,
} from "../types.ts";
import {
  extractDomain,
  isPrivateOrLoopbackHost,
  toRawTextUrlIfApplicable,
} from "../url.ts";

export interface ReadabilityPageExtractorConfig {
  fetch?: FetchFn;
  userAgent?: string;
  allowPrivateHosts?: boolean;
  maxBytes?: number;
}

const DEFAULT_MAX_BYTES = 2 * 1024 * 1024; // 2 MB

function createTurndown(): TurndownService {
  const service = new TurndownService({
    headingStyle: "atx",
    codeBlockStyle: "fenced",
    bulletListMarker: "-",
  });
  service.remove(["script", "style", "noscript", "iframe", "svg", "nav", "footer"]);
  return service;
}

function cleanMarkdown(raw: string): string {
  return raw
    .replace(/\r\n/g, "\n")
    // Strip Markdown reference-link definition footers (`[ref-id]: https://...`)
    .replace(/^\[[^\]]+\]:\s+https?:\/\/\S+.*$/gm, "")
    // Compact noisy inline HTML sub-tables / footnote lists inside Markdown tables
    .replace(/<sub>[\s\S]*?<\/sub>/gi, "[notes]")
    .replace(/<br\s*\/?>/gi, ", ")
    .replace(/[ \t]{2,}/g, " ")
    .replace(/[ \t]+\n/g, "\n")
    .replace(/\n{3,}/g, "\n\n")
    .trim();
}

const STOP_WORDS = new Set([
  "about",
  "after",
  "against",
  "between",
  "compare",
  "could",
  "does",
  "each",
  "from",
  "have",
  "into",
  "latest",
  "list",
  "more",
  "most",
  "official",
  "other",
  "should",
  "some",
  "sources",
  "that",
  "their",
  "them",
  "there",
  "these",
  "this",
  "what",
  "when",
  "where",
  "which",
  "with",
  "would",
  "your",
]);

export function extractFocusTerms(queries: readonly string[]): string[] {
  const terms = new Set<string>();
  for (const query of queries) {
    for (const token of query.toLowerCase().split(/[^a-z0-9._+-]+/)) {
      if (token.length >= 3 && !STOP_WORDS.has(token)) {
        terms.add(token);
      }
    }
  }
  return Array.from(terms);
}

/**
 * Selects the highest-relevance sections of a long Markdown document for the
 * given query focus terms while preserving the opening intro and document order.
 */
export function selectRelevantExcerpt(
  markdown: string,
  focusTerms: readonly string[],
  maxChars: number,
): string {
  const cleaned = markdown.trim();
  if (cleaned.length <= maxChars || focusTerms.length === 0) {
    return truncateCleanly(cleaned, maxChars);
  }

  // Split into bounded chunks (~800-1400 chars) on blank lines, headings, or table blocks
  const rawParagraphs = cleaned.split(/\n{2,}/);
  const chunks: string[] = [];
  let current = "";

  for (const para of rawParagraphs) {
    if (para.length > 1_400 && para.includes("\n")) {
      // Split large Markdown tables or long line blocks into ~1000-char slices while keeping table header
      if (current.trim().length > 0) {
        chunks.push(current.trim());
        current = "";
      }
      const lines = para.split("\n");
      const isTable = lines.length >= 3 && lines[0]!.includes("|") && lines[1]!.includes("---");
      const tableHeader = isTable ? `${lines[0]}\n${lines[1]}\n` : "";
      let slice = tableHeader;
      const startIdx = isTable ? 2 : 0;
      for (let i = startIdx; i < lines.length; i++) {
        const line = lines[i]!;
        if (slice.length + line.length + 1 > 1_100 && slice.length > tableHeader.length) {
          chunks.push(slice.trim());
          slice = tableHeader;
        }
        slice += `${line}\n`;
      }
      if (slice.trim().length > tableHeader.trim().length) {
        chunks.push(slice.trim());
      }
      continue;
    }

    if (current.length + para.length + 2 > 1_200 && current.length > 0) {
      chunks.push(current.trim());
      current = para;
    } else {
      current = current ? `${current}\n\n${para}` : para;
    }
  }
  if (current.trim().length > 0) {
    chunks.push(current.trim());
  }

  if (chunks.length <= 1) {
    return truncateCleanly(cleaned, maxChars);
  }

  const scored = chunks.map((text, index) => {
    const lower = text.toLowerCase();
    let score = index === 0 ? 1.5 : 0; // Keep intro context
    let distinctMatches = 0;
    for (const term of focusTerms) {
      if (lower.includes(term)) {
        distinctMatches += 1;
        // Count up to 4 occurrences per term so dense tables/sections rank high
        let pos = 0;
        let count = 0;
        while (count < 4) {
          const found = lower.indexOf(term, pos);
          if (found === -1) break;
          count += 1;
          pos = found + term.length;
        }
        score += 1 + Math.min(count, 4) * 0.35;
      }
    }
    score += distinctMatches * 0.75;
    return { index, text, score };
  });

  // Always include chunk 0 (intro), then fill remaining budget with highest-scoring chunks
  const chosenIndices = new Set<number>([0]);
  let usedChars = chunks[0]!.length;

  const rankedRest = scored
    .slice(1)
    .sort((a, b) => b.score - a.score || a.index - b.index);

  for (const item of rankedRest) {
    if (usedChars + item.text.length + 10 > maxChars) {
      continue;
    }
    chosenIndices.add(item.index);
    usedChars += item.text.length + 10;
  }

  const ordered = Array.from(chosenIndices).sort((a, b) => a - b);
  const parts: string[] = [];
  for (let i = 0; i < ordered.length; i++) {
    const idx = ordered[i]!;
    if (i > 0 && idx > ordered[i - 1]! + 1) {
      parts.push("[...]");
    }
    parts.push(chunks[idx]!);
  }

  return truncateCleanly(parts.join("\n\n"), maxChars);
}

function truncateCleanly(text: string, maxChars: number): string {
  if (text.length <= maxChars) {
    return text;
  }
  const slice = text.slice(0, maxChars);
  const lastBreak = Math.max(slice.lastIndexOf("\n\n"), slice.lastIndexOf(". "));
  const cutoff = lastBreak > maxChars * 0.65 ? lastBreak + 1 : maxChars;
  return `${slice.slice(0, cutoff).trimEnd()}\n\n[truncated]`;
}

interface QueryableDocument {
  querySelector(selector: string): {
    getAttribute(name: string): string | null;
    textContent?: string | null;
    innerHTML?: string;
  } | null;
}

type ReadabilityDocument = ConstructorParameters<typeof Readability>[0];

function extractPublishedMeta(document: QueryableDocument): string | undefined {
  const selectors = [
    'meta[property="article:published_time"]',
    'meta[name="publish-date"]',
    'meta[name="date"]',
    'meta[name="pubdate"]',
    'meta[property="og:updated_time"]',
    "time[datetime]",
  ];
  for (const selector of selectors) {
    const el = document.querySelector(selector);
    const val = el?.getAttribute("content") ?? el?.getAttribute("datetime");
    if (val && val.trim().length >= 4) {
      return val.trim();
    }
  }
  return undefined;
}

function combineSignals(
  timeoutMs: number,
  callerSignal?: AbortSignal,
): AbortSignal {
  const timeoutSignal = AbortSignal.timeout(timeoutMs);
  if (!callerSignal) {
    return timeoutSignal;
  }
  return AbortSignal.any([callerSignal, timeoutSignal]);
}

async function readBoundedText(
  response: Response,
  maxBytes: number,
): Promise<string> {
  if (!response.body) {
    return (await response.text()).slice(0, maxBytes);
  }
  const reader = response.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;

  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      if (!value) continue;
      if (total + value.byteLength > maxBytes) {
        const remaining = maxBytes - total;
        if (remaining > 0) {
          chunks.push(value.subarray(0, remaining));
          total += remaining;
        }
        await reader.cancel();
        break;
      }
      chunks.push(value);
      total += value.byteLength;
    }
  } finally {
    reader.releaseLock();
  }

  const combined = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    combined.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return new TextDecoder("utf-8", { fatal: false }).decode(combined);
}

export function extractMarkdownFromHtml(
  html: string,
  url: string,
  maxChars: number,
): ExtractedPage {
  const { document } = parseHTML(html);
  const titleFromDoc = document.querySelector("title")?.textContent?.trim();
  const publishedAt = extractPublishedMeta(document as unknown as QueryableDocument);

  let title = titleFromDoc || extractDomain(url);
  let htmlToConvert = "";

  try {
    const reader = new Readability(document as unknown as ReadabilityDocument);
    const article = reader.parse();
    if (article?.content && (article.textContent?.trim().length ?? 0) >= 80) {
      title = article.title?.trim() || title;
      htmlToConvert = article.content;
    }
  } catch {
    // Fall back to main/article/body extraction
  }

  if (!htmlToConvert) {
    const fallbackEl =
      document.querySelector("main") ??
      document.querySelector("article") ??
      document.querySelector("body") ??
      document.documentElement;
    htmlToConvert = fallbackEl?.innerHTML ?? "";
  }

  const turndown = createTurndown();
  const markdownFull = cleanMarkdown(turndown.turndown(htmlToConvert));
  const markdown = truncateCleanly(markdownFull, maxChars);
  const snippet = markdownFull
    .replace(/[#*_`>\[\]()]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 320);

  return {
    url,
    title,
    domain: extractDomain(url),
    markdown,
    snippet,
    extractedChars: markdown.length,
    publishedAt,
  };
}

export function createReadabilityPageExtractor(
  config: ReadabilityPageExtractorConfig = {},
): PageExtractor {
  const fetchFn = config.fetch ?? globalThis.fetch;
  const userAgent =
    config.userAgent ??
    "Mozilla/5.0 (compatible; AnvilBot/0.1; +https://github.com/anvil)";
  const allowPrivateHosts = config.allowPrivateHosts ?? false;
  const maxBytes = config.maxBytes ?? DEFAULT_MAX_BYTES;

  const maxRedirects = 5;

  function assertAllowedUrl(target: URL): void {
    if (target.protocol !== "http:" && target.protocol !== "https:") {
      throw new Error(`Unsupported URL protocol: ${target.protocol}`);
    }
    if (!allowPrivateHosts && isPrivateOrLoopbackHost(target.hostname)) {
      throw new Error(`Blocked private/loopback host: ${target.hostname}`);
    }
  }

  return {
    async extract(url: string, opts: PageExtractOptions): Promise<ExtractedPage> {
      const parsedUrl = new URL(url);
      assertAllowedUrl(parsedUrl);

      const fetchUrl = toRawTextUrlIfApplicable(url);
      const signal = combineSignals(opts.timeoutMs, opts.signal);

      let currentUrl = new URL(fetchUrl);
      assertAllowedUrl(currentUrl);
      let response: Response | undefined;

      for (let hop = 0; hop <= maxRedirects; hop++) {
        response = await fetchFn(currentUrl.toString(), {
          method: "GET",
          redirect: "manual",
          headers: {
            "User-Agent": userAgent,
            Accept:
              "text/markdown, text/plain;q=0.9, text/html, application/xhtml+xml;q=0.8",
          },
          signal,
        });

        if (
          response.status >= 300 &&
          response.status < 400 &&
          response.headers.get("location")
        ) {
          if (hop === maxRedirects) {
            throw new Error(`Too many redirects fetching ${url}`);
          }
          const nextUrl = new URL(
            response.headers.get("location")!,
            currentUrl,
          );
          assertAllowedUrl(nextUrl);
          currentUrl = nextUrl;
          continue;
        }
        break;
      }

      if (!response || !response.ok) {
        throw new Error(`HTTP ${response?.status ?? 0} fetching ${url}`);
      }

      const contentType = (response.headers.get("content-type") ?? "").toLowerCase();
      if (
        contentType.includes("application/pdf") ||
        contentType.includes("image/") ||
        contentType.includes("audio/") ||
        contentType.includes("video/") ||
        contentType.includes("application/octet-stream")
      ) {
        throw new Error(`Unsupported content-type: ${contentType}`);
      }

      const rawBody = await readBoundedText(response, maxBytes);

      if (
        contentType.includes("text/markdown") ||
        contentType.includes("text/plain") ||
        fetchUrl !== url
      ) {
        const cleaned = cleanMarkdown(rawBody);
        const headingMatch = cleaned.match(/^#\s+(.+)$/m);
        const title = headingMatch?.[1]?.trim() || extractDomain(url);
        const markdown = truncateCleanly(cleaned, opts.maxChars);
        const snippet = cleaned
          .replace(/[#*_`>\[\]()]+/g, " ")
          .replace(/\s+/g, " ")
          .trim()
          .slice(0, 320);

        return {
          url,
          title,
          domain: extractDomain(url),
          markdown,
          snippet,
          extractedChars: markdown.length,
        };
      }

      return extractMarkdownFromHtml(rawBody, url, opts.maxChars);
    },
  };
}
