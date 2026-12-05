import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { TurnResourceHandle } from "@anvil/protocol";
import {
  createBraveSearchProvider,
  createDockerRunArgs,
  createExaMcpSearchProvider,
  createExaSearchProvider,
  createReadabilityPageExtractor,
  createResearchPipeline,
  createSearchProviderFromEnv,
  createSearXNGSearchProvider,
  createTavilySearchProvider,
  deduplicateAndRankHits,
  DockerCodeSandbox,
  extractFocusTerms,
  isPrivateOrLoopbackHost,
  normalizeUrl,
  parseExaMcpTextResults,
  selectRelevantExcerpt,
  toRawTextUrlIfApplicable,
  type CodeSandboxRequest,
} from "../src/index.ts";

describe("@anvil/tools", () => {
  let server: ReturnType<typeof Bun.serve>;
  let baseUrl: string;
  let seenHeaders: Record<string, string | null> = {};

  beforeAll(() => {
    server = Bun.serve({
      port: 0,
      hostname: "127.0.0.1",
      async fetch(req) {
        const url = new URL(req.url);

        if (url.pathname === "/searxng/search") {
          const q = url.searchParams.get("q") ?? "";
          return Response.json({
            results: [
              {
                url: `${baseUrl}/pages/bun-1-4?utm_source=test`,
                title: `Bun 1.4 Release (${q})`,
                content: "Bun 1.4 brings faster installs and isolated workspaces.",
                publishedDate: "2026-10-20T00:00:00Z",
                score: 0.9,
              },
              {
                url: `${baseUrl}/pages/blocked-page`,
                title: "Blocked Page",
                content: "Short snippet",
                score: 0.5,
              },
            ],
          });
        }

        if (url.pathname === "/tavily/search") {
          const body = (await req.json()) as { api_key?: string; query?: string };
          seenHeaders = { tavilyKey: body.api_key ?? null };
          return Response.json({
            results: [
              {
                url: `${baseUrl}/pages/bun-1-4`,
                title: "Bun 1.4 Official Notes",
                content: "Bun 1.4 snippet from Tavily.",
                raw_content: "Full Bun 1.4 raw content from Tavily.",
                published_date: "2026-10-20",
                score: 0.95,
              },
            ],
          });
        }

        if (url.pathname === "/exa/search") {
          seenHeaders = { exaKey: req.headers.get("x-api-key") };
          return Response.json({
            results: [
              {
                url: `${baseUrl}/pages/ts7`,
                title: "TypeScript 7.0 Native Compiler",
                highlights: ["TypeScript 7.0 is written in Go."],
                text: "TypeScript 7.0 brings native compilation speedups.",
                publishedDate: "2026-11-01T00:00:00Z",
                score: 0.88,
              },
            ],
          });
        }

        if (url.pathname === "/exa-mcp") {
          const payload = {
            result: {
              content: [
                {
                  type: "text",
                  text: [
                    "Title: Migrate AI SDK 6.x to 7.0",
                    `URL: ${baseUrl}/pages/ai-sdk-7`,
                    "Published: 2026-09-15",
                    "Highlights:",
                    "AI SDK 7 introduces LanguageModelV4 and updated token usage fields.",
                  ].join("\n"),
                },
              ],
            },
          };
          return new Response(`event: message\ndata: ${JSON.stringify(payload)}\n\n`, {
            headers: { "Content-Type": "text/event-stream" },
          });
        }

        if (url.pathname === "/exa-mcp-retry") {
          const count = Number(seenHeaders.retryCount ?? "0") + 1;
          seenHeaders.retryCount = String(count);
          if (count === 1) {
            return new Response("Rate limited", { status: 429 });
          }
          return Response.json({
            result: {
              content: [
                {
                  type: "text",
                  text: `Title: Recovered Doc\nURL: ${baseUrl}/pages/ai-sdk-7\nHighlights:\nRecovered after 429.`,
                },
              ],
            },
          });
        }

        if (url.pathname === "/brave/web/search") {
          seenHeaders = { braveKey: req.headers.get("x-subscription-token") };
          return Response.json({
            web: {
              results: [
                {
                  url: `${baseUrl}/pages/bun-1-4`,
                  title: "Bun 1.4 | Bun Blog",
                  description: "Bun 1.4 announcement on Brave.",
                  page_age: "2026-10-20T00:00:00Z",
                },
              ],
            },
          });
        }

        if (url.pathname === "/pages/bun-1-4") {
          return new Response(
            `<!doctype html>
            <html>
              <head>
                <title>Bun 1.4 Release Notes</title>
                <meta property="article:published_time" content="2026-10-20T12:00:00Z" />
              </head>
              <body>
                <nav>Skip navigation menu</nav>
                <article>
                  <h1>Bun 1.4 Release Notes</h1>
                  <p>Bun 1.4 ships with native isolated workspace installs, improved Windows compatibility, and faster SQLite queries out of the box.</p>
                  <p>Developers can upgrade immediately with <code>bun upgrade</code> and run workspace scripts cleanly across packages.</p>
                </article>
                <footer>Copyright footer</footer>
              </body>
            </html>`,
            { headers: { "Content-Type": "text/html; charset=utf-8" } },
          );
        }

        if (url.pathname === "/pages/ai-sdk-7") {
          return new Response(
            "# AI SDK 7.0 Migration Guide\n\nAI SDK 7.0 upgrades providers to `LanguageModelV4` and splits `inputTokens` / `outputTokens` details cleanly across every provider.",
            { headers: { "Content-Type": "text/markdown; charset=utf-8" } },
          );
        }

        if (url.pathname === "/pages/blocked-page") {
          return new Response("Forbidden", { status: 403 });
        }

        return new Response("Not Found", { status: 404 });
      },
    });
    baseUrl = `http://127.0.0.1:${server.port}`;
  });

  afterAll(() => {
    server.stop(true);
  });

  test("normalizes URLs, strips tracking params, and maps GitHub markdown blobs to raw URLs", () => {
    expect(
      normalizeUrl("https://BUN.COM/blog/bun-v1.4/?utm_source=x&ref=hn#top"),
    ).toBe("https://bun.com/blog/bun-v1.4");
    expect(normalizeUrl("javascript:alert(1)")).toBeNull();
    expect(
      toRawTextUrlIfApplicable(
        "https://github.com/tc39/proposals/blob/main/finished-proposals.md",
      ),
    ).toBe(
      "https://raw.githubusercontent.com/tc39/proposals/main/finished-proposals.md",
    );
  });

  test("isPrivateOrLoopbackHost allows public fc*/fd* domains and blocks IPv6/IPv4 private hosts and SSRF redirects", async () => {
    // Public domains starting with fc/fd must NOT be blocked
    expect(isPrivateOrLoopbackHost("fdic.gov")).toBe(false);
    expect(isPrivateOrLoopbackHost("fc2.com")).toBe(false);
    expect(isPrivateOrLoopbackHost("fckeditor.net")).toBe(false);
    expect(isPrivateOrLoopbackHost("bun.com")).toBe(false);

    // Private IPv4 & IPv6 addresses must be blocked
    expect(isPrivateOrLoopbackHost("localhost")).toBe(true);
    expect(isPrivateOrLoopbackHost("127.0.0.1")).toBe(true);
    expect(isPrivateOrLoopbackHost("169.254.169.254")).toBe(true);
    expect(isPrivateOrLoopbackHost("[::1]")).toBe(true);
    expect(isPrivateOrLoopbackHost("[fc00::1]")).toBe(true);
    expect(isPrivateOrLoopbackHost("[fd12:3456::1]")).toBe(true);
    expect(isPrivateOrLoopbackHost("[fe80::1]")).toBe(true);
    expect(isPrivateOrLoopbackHost("[::ffff:127.0.0.1]")).toBe(true);
    expect(isPrivateOrLoopbackHost("[::ffff:7f00:1]")).toBe(true);

    // Public URL redirecting to loopback must be blocked
    const redirectExtractor = createReadabilityPageExtractor({
      fetch: async () =>
        new Response(null, {
          status: 302,
          headers: { location: "http://127.0.0.1:3001/api/threads" },
        }),
    });
    await expect(
      redirectExtractor.extract("https://fdic.gov/report", {
        timeoutMs: 2000,
        maxChars: 1000,
      }),
    ).rejects.toThrow(/Blocked private\/loopback host: 127\.0\.0\.1/);
  });

  test("all search adapters (SearXNG, Tavily, Exa, Exa-MCP, Brave) parse real HTTP responses", async () => {
    const searxng = createSearXNGSearchProvider({ baseUrl: `${baseUrl}/searxng` });
    const searxHits = await searxng.search("bun 1.4", { maxResults: 5 });
    expect(searxHits).toHaveLength(2);
    expect(searxHits[0]!.url).toBe(`${baseUrl}/pages/bun-1-4`);

    const tavily = createTavilySearchProvider({
      apiKey: "tvly-test",
      baseUrl: `${baseUrl}/tavily`,
    });
    const tavilyHits = await tavily.search("bun 1.4", { maxResults: 5 });
    expect(seenHeaders.tavilyKey).toBe("tvly-test");
    expect(tavilyHits[0]!.rawContent).toContain("Tavily");

    const exa = createExaSearchProvider({
      apiKey: "exa-test",
      baseUrl: `${baseUrl}/exa`,
    });
    const exaHits = await exa.search("ts7", { maxResults: 5 });
    expect(seenHeaders.exaKey).toBe("exa-test");
    expect(exaHits[0]!.title).toContain("TypeScript 7.0");

    const exaMcp = createExaMcpSearchProvider({ endpoint: `${baseUrl}/exa-mcp` });
    const mcpHits = await exaMcp.search("ai sdk 7", { maxResults: 5 });
    expect(mcpHits).toHaveLength(1);
    expect(mcpHits[0]!.url).toBe(`${baseUrl}/pages/ai-sdk-7`);
    expect(mcpHits[0]!.publishedAt).toBe("2026-09-15");

    const brave = createBraveSearchProvider({
      apiKey: "brave-test",
      baseUrl: `${baseUrl}/brave/web/search`,
    });
    const braveHits = await brave.search("bun 1.4", { maxResults: 5 });
    expect(seenHeaders.braveKey).toBe("brave-test");
    expect(braveHits[0]!.title).toContain("Bun 1.4");
  });

  test("auto-selects configured search provider from env and honors ANVIL_SEARCH_PROVIDER", () => {
    expect(createSearchProviderFromEnv({ env: { SEARXNG_URL: "http://localhost:8080" } })?.name).toBe("searxng");
    expect(createSearchProviderFromEnv({ env: { TAVILY_API_KEY: "k" } })?.name).toBe("tavily");
    expect(createSearchProviderFromEnv({ env: { EXA_API_KEY: "k" } })?.name).toBe("exa");
    expect(createSearchProviderFromEnv({ env: { BRAVE_API_KEY: "k" } })?.name).toBe("brave");
    expect(createSearchProviderFromEnv({ env: {} })?.name).toBe("exa-mcp");
    expect(
      createSearchProviderFromEnv({ env: { ANVIL_SEARCH_PROVIDER: "none" } }),
    ).toBeUndefined();
    expect(
      createSearchProviderFromEnv({
        env: { SEARXNG_URL: "http://localhost:8080", BRAVE_API_KEY: "k", ANVIL_SEARCH_PROVIDER: "brave" },
      })?.name,
    ).toBe("brave");
  });

  test("deduplicates URLs and ranks official authority + recent sources above low-authority sites", () => {
    const ranked = deduplicateAndRankHits(
      [
        [
          {
            url: "https://w3schools.com/js/js_2026.asp",
            title: "JS 2026",
            domain: "w3schools.com",
            snippet: "overview",
            score: 0.9,
          },
          {
            url: "https://tc39.es/ecma262/2026/?utm_source=search",
            title: "ECMAScript 2026 Spec",
            domain: "tc39.es",
            snippet: "official spec",
            publishedAt: "2026-06-25T00:00:00Z",
            score: 0.85,
          },
        ],
        [
          {
            url: "https://tc39.es/ecma262/2026/",
            title: "ECMAScript 2026 Spec",
            domain: "tc39.es",
            snippet: "official spec duplicate",
            score: 0.88,
          },
        ],
      ],
      { nowMs: Date.parse("2026-11-29T00:00:00Z") },
    );

    expect(ranked).toHaveLength(2);
    expect(ranked[0]!.domain).toBe("tc39.es");
    expect(ranked[0]!.queryMatches).toBe(2);
  });

  test("extracts clean Markdown via Readability/Turndown and blocks private hosts by default", async () => {
    const strictExtractor = createReadabilityPageExtractor();
    await expect(
      strictExtractor.extract(`${baseUrl}/pages/bun-1-4`, {
        timeoutMs: 3000,
        maxChars: 2000,
      }),
    ).rejects.toThrow(/Blocked private\/loopback host/);

    const testExtractor = createReadabilityPageExtractor({
      allowPrivateHosts: true,
    });
    const htmlPage = await testExtractor.extract(`${baseUrl}/pages/bun-1-4`, {
      timeoutMs: 3000,
      maxChars: 2000,
    });
    expect(htmlPage.title).toContain("Bun 1.4 Release Notes");
    expect(htmlPage.publishedAt).toBe("2026-10-20T12:00:00Z");
    expect(htmlPage.markdown).toContain("native isolated workspace installs");
    expect(htmlPage.markdown).not.toContain("Skip navigation menu");

    const mdPage = await testExtractor.extract(`${baseUrl}/pages/ai-sdk-7`, {
      timeoutMs: 3000,
      maxChars: 2000,
    });
    expect(mdPage.title).toBe("AI SDK 7.0 Migration Guide");
    expect(mdPage.markdown).toContain("LanguageModelV4");
  });

  test("runs parallel research fan-out, records AttemptRecords for failed fetches, and builds numbered evidence pack", async () => {
    const provider = createSearXNGSearchProvider({ baseUrl: `${baseUrl}/searxng` });
    const extractor = createReadabilityPageExtractor({ allowPrivateHosts: true });
    const pipeline = createResearchPipeline({
      searchProvider: provider,
      pageExtractor: extractor,
    });

    const stages: string[] = [];
    const result = await pipeline.research({
      queries: ["bun 1.4 release", "bun 1.4 features"],
      maxPages: 3,
      onStage: (stage) => stages.push(stage),
    });

    expect(stages).toEqual(["searching", "reading_sources"]);
    expect(result.sources).toHaveLength(1);
    expect(result.sources[0]!.source.id).toBe(1);
    expect(result.sources[0]!.source.url).toBe(`${baseUrl}/pages/bun-1-4`);
    expect(result.evidencePromptBlock).toContain("[1] Bun 1.4 Release Notes");
    expect(result.evidencePromptBlock).toContain("native isolated workspace installs");

    // Failed 403 fetch must be explicitly recorded in AttemptRecords
    const failedFetch = result.attempts.find(
      (a) => a.subsystem === "fetch" && a.outcome === "failed",
    );
    expect(failedFetch).toBeDefined();
    expect(failedFetch?.target).toContain("/pages/blocked-page");
    expect(failedFetch?.reason).toContain("403");
  });

  test("parses multi-entry Exa MCP text blocks cleanly", () => {
    const parsed = parseExaMcpTextResults(
      [
        "Title: First Doc",
        "URL: https://bun.com/blog/bun-v1.4",
        "Published: N/A",
        "Highlights:",
        "Bun 1.4 adds isolated installs.",
        "",
        "Title: Second Doc",
        "URL: https://github.com/oven-sh/bun/releases",
        "Published Date: 2026-11-12",
        "Text:",
        "Release v1.4.4 fixes Windows issues.",
      ].join("\n"),
      5,
    );
    expect(parsed).toHaveLength(2);
    expect(parsed[0]!.publishedAt).toBeUndefined();
    expect(parsed[1]!.publishedAt).toBe("2026-11-12");
  });

  test("selectRelevantExcerpt retains query-matching sections from deep inside long tables and docs", () => {
    const header = "| Proposal | Year |\n| --- | --- |\n";
    const rows2027 = Array.from(
      { length: 40 },
      (_, i) => `| Future Proposal ${i} with long description padding text here | 2027 |`,
    ).join("\n");
    const rows2026 = [
      "| Math.sumPrecise | 2026 |",
      "| Array.fromAsync | 2026 |",
      "| Error.isError | 2026 |",
    ].join("\n");
    const longDoc = `# Finished Proposals\n\nIntro paragraph.\n\n${header}${rows2027}\n${rows2026}`;

    const terms = extractFocusTerms(["ECMAScript 2026 approved proposals"]);
    const excerpt = selectRelevantExcerpt(longDoc, terms, 1_800);

    expect(excerpt).toContain("# Finished Proposals");
    expect(excerpt).toContain("Math.sumPrecise");
    expect(excerpt).toContain("Error.isError");
  });

  test("retries Exa MCP HTTP 429, deduplicates GitHub blob vs raw URLs, skips YouTube, and round-robins across query batches", async () => {
    seenHeaders.retryCount = "0";
    const retrying = createExaMcpSearchProvider({
      endpoint: `${baseUrl}/exa-mcp-retry`,
      retryDelayMs: 15,
    });
    const hits = await retrying.search("test retry", { maxResults: 3 });
    expect(hits).toHaveLength(1);
    expect(seenHeaders.retryCount).toBe("2");

    const ranked = deduplicateAndRankHits([
      [
        {
          url: "https://github.com/tc39/proposals/blob/main/finished-proposals.md",
          title: "Finished Proposals",
          domain: "github.com",
          snippet: "TC39 proposals",
          score: 0.9,
        },
        {
          url: "https://www.youtube.com/watch?v=abc123",
          title: "Video",
          domain: "youtube.com",
          snippet: "video",
          score: 0.99,
        },
      ],
      [
        {
          url: "https://raw.githubusercontent.com/tc39/proposals/HEAD/finished-proposals.md",
          title: "Finished Proposals Raw",
          domain: "raw.githubusercontent.com",
          snippet: "TC39 proposals raw",
          score: 0.85,
        },
        {
          url: "https://docs.turso.tech/guides/vector-search",
          title: "Turso Vector Search",
          domain: "docs.turso.tech",
          snippet: "libSQL native vectors",
          score: 0.7,
        },
      ],
    ]);

    expect(ranked.some((h) => h.domain === "youtube.com")).toBe(false);
    expect(ranked).toHaveLength(2);
    expect(ranked[0]!.queryMatches).toBe(2);
    expect(ranked[1]!.domain).toBe("docs.turso.tech");
  });
});

const STUB_PATH = join(import.meta.dir, "fixtures", "docker-stub.ts");
const realDocker = new DockerCodeSandbox();
const dockerAvailable =
  process.env.ANVIL_SKIP_DOCKER_TESTS !== "1" &&
  (await realDocker.isAvailable(8_000));

describe("DockerCodeSandbox lifecycle", () => {
  let workDir: string;
  let logPath: string;

  const stubSandbox = () =>
    new DockerCodeSandbox({
      executable: process.execPath,
      executableArgs: [STUB_PATH],
      removeRetryDelayMs: 10,
    });
  const request = (
    code: string,
    overrides: Partial<CodeSandboxRequest> = {},
  ): CodeSandboxRequest => ({
    language: "python",
    code,
    timeoutMs: 5_000,
    maxOutputBytes: 10_000,
    networkEnabled: false,
    ...overrides,
  });
  const logLines = () =>
    readFileSync(logPath, "utf8").split("\n").filter(Boolean);

  beforeAll(() => {
    workDir = mkdtempSync(join(tmpdir(), "anvil-sbx-"));
    logPath = join(workDir, "docker.log");
    process.env.ANVIL_DOCKER_STUB_LOG = logPath;
  });
  afterAll(() => {
    delete process.env.ANVIL_DOCKER_STUB_LOG;
    rmSync(workDir, { recursive: true, force: true });
  });

  test("builds a network-disabled, read-only, resource-limited run command", () => {
    const args = createDockerRunArgs(
      { language: "typescript", timeoutMs: 4_000 },
      { images: { typescript: "node:test" } },
      "anvil-sbx-x",
    );
    expect(args[args.indexOf("--network") + 1]).toBe("none");
    expect(args[args.indexOf("--cap-drop") + 1]).toBe("ALL");
    expect(args[args.indexOf("--pull") + 1]).toBe("never");
    expect(args).toContain("--read-only");
    expect(args).toContain("--rm");
    expect(args).toContain("node:test");
    expect(args.at(-1)).toContain("timeout -s KILL 5");
    expect(args.at(-1)).toContain("--experimental-transform-types");
    expect(() =>
      createDockerRunArgs(
        { language: "python", timeoutMs: 1_000 },
        { images: { python: "--privileged" } },
      ),
    ).toThrow("valid Docker image reference");
  });

  test("captures stdout, stderr, and exit code without force-removing cleanly exited containers", async () => {
    writeFileSync(logPath, "");
    const sandbox = stubSandbox();
    const ok = await sandbox.run(request("print(42)"));
    expect(ok.exitCode).toBe(0);
    expect(ok.stdout).toBe("ran:print(42)");
    expect(ok.stderr).toBe("");

    const failed = await sandbox.run(request("__STDERR__"));
    expect(failed.exitCode).toBe(3);
    expect(failed.stdout).toBe("partial\n");
    expect(failed.stderr).toBe("boom\n");
    expect(logLines().filter((line) => line.startsWith("rm "))).toEqual([]);
  });

  test("enforces the output byte cap and force-removes the container", async () => {
    writeFileSync(logPath, "");
    await expect(
      stubSandbox().run(request("__FLOOD__", { maxOutputBytes: 1_000 })),
    ).rejects.toMatchObject({ name: "SandboxOutputLimitError" });
    const [run, rm] = logLines();
    expect(rm).toBe(run!.replace("run ", "rm "));
  });

  test("times out and force-removes the container via docker rm --force", async () => {
    writeFileSync(logPath, "");
    const started = performance.now();
    await expect(
      stubSandbox().run(request("__SLEEP__", { timeoutMs: 300 })),
    ).rejects.toMatchObject({ name: "SandboxTimeoutError" });
    expect(performance.now() - started).toBeLessThan(4_000);
    const [run, rm] = logLines();
    expect(rm).toBe(run!.replace("run ", "rm "));
  });

  test("aborts mid-run and force-removes the container", async () => {
    writeFileSync(logPath, "");
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 300);
    await expect(
      stubSandbox().run(request("__SLEEP__", { signal: controller.signal })),
    ).rejects.toMatchObject({ name: "AbortError" });
    const [run, rm] = logLines();
    expect(rm).toBe(run!.replace("run ", "rm "));
  });

  test("onTurnEnded terminates a running job and removes its container", async () => {
    writeFileSync(logPath, "");
    let resource: TurnResourceHandle | undefined;
    const running = stubSandbox().run(
      request("__SLEEP__", { onResource: (handle) => (resource = handle) }),
    );
    expect(resource?.id).toMatch(/^anvil-sbx-/);
    await Bun.sleep(300);
    await resource!.onTurnEnded("interrupted");
    await expect(running).rejects.toMatchObject({ name: "AbortError" });
    expect(logLines()).toEqual([`run ${resource!.id}`, `rm ${resource!.id}`]);
  });

  test("reports a missing Docker executable without masking it behind cleanup errors", async () => {
    const sandbox = new DockerCodeSandbox({
      executable: "anvil-definitely-missing-docker-cli",
    });
    const error = await sandbox.run(request("print(1)")).catch((e) => e);
    expect(error).toMatchObject({ name: "SandboxUnavailableError" });
    expect(String(error.message)).toContain("anvil-definitely-missing-docker-cli");
    expect(await sandbox.isAvailable(2_000)).toBe(false);
  });

  test.skipIf(!dockerAvailable)(
    "runs real Python and TypeScript jobs in Docker with no network",
    async () => {
      const prepared = await realDocker.prepare();
      expect(Object.values(prepared)).not.toContain("failed");

      const python = await realDocker.run(
        request(
          [
            "import statistics, socket",
            "print(statistics.mean([1, 2, 3, 4]))",
            "try:",
            "    socket.create_connection(('1.1.1.1', 53), timeout=2)",
            "    print('network: open')",
            "except OSError:",
            "    print('network: blocked')",
          ].join("\n"),
          { timeoutMs: 20_000 },
        ),
      );
      expect(python.exitCode).toBe(0);
      expect(python.stdout).toBe("2.5\nnetwork: blocked\n");

      const ts = await realDocker.run(
        request(
          "const total: number = [1, 2, 3].reduce((a, b) => a + b, 0);\nconsole.log(`sum=${total}`);",
          { language: "typescript", timeoutMs: 20_000 },
        ),
      );
      expect(ts.stderr).toBe("");
      expect(ts.stdout).toBe("sum=6\n");

      await expect(
        realDocker.run(request("while True: pass", { timeoutMs: 1_500 })),
      ).rejects.toMatchObject({ name: "SandboxTimeoutError" });
    },
    300_000,
  );
});
