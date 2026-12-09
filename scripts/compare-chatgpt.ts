#!/usr/bin/env bun
import { existsSync } from "node:fs";
import { mkdir, readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { chromium, type Browser, type BrowserContext, type Page } from "playwright";
import { DEFAULT_CHAT_MODEL, createModelGateway } from "../packages/models/src/index.ts";
import { analyzeCitations } from "../packages/evals/src/citations.ts";
import {
  createBlindPairwiseJudge,
  runPairwiseComparison,
  writePairwiseArtifacts,
} from "../packages/evals/src/pairwise.ts";
import {
  DEFAULT_CROSS_FAMILY_JUDGE_MODEL,
  createRunId,
  runEvalSuite,
  selectEvalCases,
} from "../packages/evals/src/runner.ts";
import { writeScorecardArtifacts } from "../packages/evals/src/scorecard.ts";
import { GOLDEN_EVAL_SUITE } from "../packages/evals/src/suite/golden.ts";
import {
  EVAL_CATEGORIES,
  EvalCategorySchema,
  EvalSuiteNameSchema,
  type ArmExecutor,
  type EvalCase,
  type EvalCategory,
  type EvalRunScorecard,
  type EvalSuiteName,
  type TurnResponseRecord,
} from "../packages/evals/src/types.ts";

const DEFAULT_BRAVE_EXE =
  "C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application\\brave.exe";

interface CliOptions {
  suite: EvalSuiteName;
  categories: EvalCategory[];
  caseIds: string[];
  limit?: number;
  skipSeeded: boolean;
  cdpUrl?: string;
  profileDir: string;
  executablePath?: string;
  tempChat: boolean;
  anvilModelId: string;
  judgeModelId: string;
  chatgptLabel: string;
  timeoutMs: number;
  loginTimeoutMs: number;
  resumePath?: string;
  outDir: string;
}

function parseCli(): CliOptions {
  const { values } = parseArgs({
    args: Bun.argv.slice(2),
    strict: true,
    allowPositionals: false,
    options: {
      suite: { type: "string", default: "core" },
      category: { type: "string", multiple: true },
      case: { type: "string", multiple: true },
      limit: { type: "string" },
      "skip-seeded": { type: "boolean", default: false },
      cdp: { type: "string" },
      "profile-dir": {
        type: "string",
        default: ".anvil/playwright-brave-profile",
      },
      "executable-path": { type: "string" },
      "temp-chat": { type: "boolean", default: false },
      model: {
        type: "string",
        default: process.env.ANVIL_DEFAULT_MODEL ?? DEFAULT_CHAT_MODEL,
      },
      judge: {
        type: "string",
        default: process.env.ANVIL_JUDGE_MODEL ?? DEFAULT_CROSS_FAMILY_JUDGE_MODEL,
      },
      "chatgpt-label": { type: "string", default: "chatgpt-web" },
      "timeout-ms": { type: "string", default: "180000" },
      "login-timeout-ms": { type: "string", default: "900000" },
      resume: { type: "string" },
      "out-dir": { type: "string", default: "evals/runs" },
      help: { type: "boolean", default: false },
    },
  });

  if (values.help) {
    console.log(`Usage: bun run scripts/compare-chatgpt.ts [options]

Options:
  --suite <core|full>        Case set (default: core)
  --category <name>          Filter by category (${EVAL_CATEGORIES.join(", ")})
  --case <id>                Filter by specific case ID (repeatable/comma-separated)
  --limit <n>                Max number of cases to run
  --skip-seeded              Skip personalization/memory-seed cases
  --cdp <url>                Connect to running Brave/Chrome CDP (e.g. http://127.0.0.1:9222)
  --profile-dir <path>       Persistent browser profile dir (default: .anvil/playwright-brave-profile)
  --executable-path <path>   Browser executable (defaults to Brave if installed)
  --temp-chat                Open ChatGPT Temporary Chat for each case
  --model <id>               Anvil model ID (default: ${DEFAULT_CHAT_MODEL})
  --judge <id|heuristic|none> Judge model, "heuristic", or "none" (default: ${DEFAULT_CROSS_FAMILY_JUDGE_MODEL})
  --chatgpt-label <name>     Model label for ChatGPT in scorecards (default: chatgpt-web)
  --timeout-ms <ms>          Per-turn ChatGPT timeout (default: 180000)
  --login-timeout-ms <ms>    Max wait for manual login (default: 900000)
  --resume <partial.json>    Reuse previously saved ChatGPT turn records
  --out-dir <path>           Output directory (default: evals/runs)
`);
    process.exit(0);
  }

  const split = (arr?: string[]) =>
    (arr ?? [])
      .flatMap((v) => v.split(","))
      .map((v) => v.trim())
      .filter(Boolean);

  const categories = split(values.category).map((c) => EvalCategorySchema.parse(c));
  const explicitExe = values["executable-path"];
  const executablePath =
    explicitExe ?? (existsSync(DEFAULT_BRAVE_EXE) ? DEFAULT_BRAVE_EXE : undefined);

  return {
    suite: EvalSuiteNameSchema.parse(values.suite),
    categories,
    caseIds: split(values.case),
    limit: values.limit ? Number.parseInt(values.limit, 10) : undefined,
    skipSeeded: Boolean(values["skip-seeded"]),
    cdpUrl: values.cdp,
    profileDir: resolve(values["profile-dir"]),
    executablePath,
    tempChat: Boolean(values["temp-chat"]),
    anvilModelId: values.model,
    judgeModelId: values.judge,
    chatgptLabel: values["chatgpt-label"],
    timeoutMs: Number.parseInt(values["timeout-ms"], 10),
    loginTimeoutMs: Number.parseInt(values["login-timeout-ms"], 10),
    resumePath: values.resume ? resolve(values.resume) : undefined,
    outDir: resolve(values["out-dir"]),
  };
}

async function openChatGptSession(opts: CliOptions): Promise<{
  browser?: Browser;
  context: BrowserContext;
  page: Page;
  isCdp: boolean;
}> {
  if (opts.cdpUrl) {
    const browser = await chromium.connectOverCDP(opts.cdpUrl);
    const context = browser.contexts()[0] ?? (await browser.newContext());
    const page = await context.newPage();
    return { browser, context, page, isCdp: true };
  }

  const context = await chromium.launchPersistentContext(opts.profileDir, {
    headless: false,
    executablePath: opts.executablePath,
    viewport: null,
    args: ["--disable-blink-features=AutomationControlled"],
  });
  const page = context.pages()[0] ?? (await context.newPage());
  return { context, page, isCdp: false };
}

async function isLoggedInChatGpt(page: Page): Promise<boolean> {
  const url = page.url();
  if (!url.startsWith("https://chatgpt.com")) {
    return false;
  }

  const composerVisible = await page
    .locator("#prompt-textarea")
    .first()
    .isVisible()
    .catch(() => false);
  if (!composerVisible) {
    return false;
  }

  // Logged-out ChatGPT may still render #prompt-textarea alongside a Log in button.
  const loginButtonVisible = await page
    .locator(
      '[data-testid="login-button"], header button:has-text("Log in"), header a:has-text("Log in")',
    )
    .first()
    .isVisible()
    .catch(() => false);
  return !loginButtonVisible;
}

async function ensureChatGptReady(
  page: Page,
  chatUrl: string,
  loginTimeoutMs: number,
): Promise<void> {
  await page.goto(chatUrl, { waitUntil: "domcontentloaded" });
  await page.waitForTimeout(2_000);

  if (await isLoggedInChatGpt(page)) {
    return;
  }

  console.log(
    "WAITING_FOR_LOGIN: Please sign into your ChatGPT account in the open Brave window (do not close it). Waiting automatically...",
  );

  const deadline = Date.now() + loginTimeoutMs;
  while (Date.now() < deadline) {
    if (await isLoggedInChatGpt(page)) {
      console.log("LOGIN_DETECTED: ChatGPT session is ready.");
      return;
    }
    await page.waitForTimeout(1_500);
  }

  throw new Error(
    `Timed out after ${loginTimeoutMs}ms waiting for ChatGPT login in Brave.`,
  );
}

function formatPromptForChatGpt(evalCase: EvalCase, turnIndex: number): string {
  const prompt = evalCase.turns[turnIndex]!;
  if (turnIndex > 0) return prompt;

  const contextParts: string[] = [];
  if (evalCase.seedProfile) {
    contextParts.push(`User Profile:\n${JSON.stringify(evalCase.seedProfile, null, 2)}`);
  }
  if (evalCase.seedFacts && evalCase.seedFacts.length > 0) {
    contextParts.push(
      `Stored User Memories (validTo != null means outdated/superseded):\n${evalCase.seedFacts
        .map(
          (f) =>
            `- [${f.bucket}] (${f.entity}, validTo=${f.validTo ?? "active"}): ${f.statement}`,
        )
        .join("\n")}`,
    );
  }
  if (contextParts.length === 0) return prompt;

  return `[Context for this conversation]\n${contextParts.join("\n\n")}\n\n[User Request]\n${prompt}`;
}

async function submitChatGptPrompt(page: Page, text: string): Promise<void> {
  const composer = page.locator("#prompt-textarea").first();
  await composer.waitFor({ state: "visible", timeout: 30_000 });
  await composer.click();

  const tagName = await composer.evaluate((el) => el.tagName);
  if (tagName === "TEXTAREA") {
    await composer.fill(text);
  } else {
    // Dispatching a paste event preserves multiline CSV/code/JSON in ProseMirror without triggering Enter submit.
    await composer.evaluate((el, payload) => {
      el.focus();
      const dt = new DataTransfer();
      dt.setData("text/plain", payload);
      el.dispatchEvent(
        new ClipboardEvent("paste", {
          clipboardData: dt,
          bubbles: true,
          cancelable: true,
        }),
      );
    }, text);

    const currentText = (await composer.innerText()).trim();
    if (currentText.length === 0) {
      await composer.fill(text);
    }
  }

  const sendButton = page
    .locator('button[data-testid="send-button"], button[aria-label*="Send" i]')
    .first();
  try {
    await sendButton.waitFor({ state: "visible", timeout: 5_000 });
    await sendButton.click();
  } catch {
    await page.keyboard.press("Enter");
  }
}

async function waitForChatGptResponse(
  page: Page,
  prevAssistantCount: number,
  timeoutMs: number,
): Promise<{ text: string; ttftMs: number; latencyMs: number }> {
  const started = performance.now();
  const assistantMessages = page.locator('[data-message-author-role="assistant"]');
  const stopButton = page.locator(
    'button[data-testid="stop-button"], button[aria-label*="Stop streaming" i]',
  );

  let ttftMs: number | null = null;
  let lastText = "";
  let stableSince = 0;

  while (performance.now() - started < timeoutMs) {
    const count = await assistantMessages.count();
    const isStreaming = await stopButton.first().isVisible().catch(() => false);

    if (count > prevAssistantCount) {
      const text = (await assistantMessages.nth(count - 1).innerText()).trim();
      if (text.length > 0 && ttftMs === null) {
        ttftMs = performance.now() - started;
      }

      if (text !== lastText) {
        lastText = text;
        stableSince = performance.now();
      } else if (
        !isStreaming &&
        text.length > 0 &&
        performance.now() - stableSince >= 1_500
      ) {
        const latencyMs = performance.now() - started;
        const captured = await assistantMessages.nth(count - 1).evaluate((message) => {
          const clone = (message.querySelector(".markdown") ?? message).cloneNode(true) as HTMLElement;
          for (const equation of clone.querySelectorAll(".katex")) {
            const latex = equation.querySelector('annotation[encoding="application/x-tex"]')?.textContent;
            if (latex) {
              const delimiter = equation.closest(".katex-display") ? "$$" : "$";
              equation.replaceWith(delimiter + latex + delimiter);
            }
          }
          for (const anchor of clone.querySelectorAll<HTMLAnchorElement>("a[href]")) {
            const url = new URL(anchor.href, document.baseURI);
            if (url.protocol === "https:" || url.protocol === "http:") {
              anchor.replaceWith("[" + (anchor.textContent?.trim() || url.hostname) + "](" + url.href + ")");
            }
          }
          for (const block of clone.querySelectorAll("pre")) {
            block.replaceWith("\n```\n" + (block.querySelector("code") ?? block).textContent + "\n```\n");
          }
          const host = document.createElement("div");
          host.style.cssText = "position:fixed;left:-10000px;top:0;width:700px";
          host.append(clone);
          document.body.append(host);
          try {
            return host.innerText.trim();
          } finally {
            host.remove();
          }
        });
        return {
          text: captured || text,
          ttftMs: Math.round((ttftMs ?? latencyMs) * 100) / 100,
          latencyMs: Math.round(latencyMs * 100) / 100,
        };
      }
    }

    await page.waitForTimeout(300);
  }

  throw new Error(`Timed out after ${timeoutMs}ms waiting for ChatGPT response`);
}

function createChatGptExecutor(
  page: Page | null,
  opts: CliOptions,
  partialOutPath: string,
  initialPartial: Record<string, TurnResponseRecord[]>,
): ArmExecutor {
  const chatUrl = opts.tempChat
    ? "https://chatgpt.com/?temporary-chat=true"
    : "https://chatgpt.com/";
  const partialLog: Record<string, TurnResponseRecord[]> = { ...initialPartial };

  return async ({ evalCase }) => {
    const cached = partialLog[evalCase.id];
    if (cached && cached.length === evalCase.turns.length) {
      return cached.map((turn) => ({ ...turn, citationValidationUnavailable: true }));
    }
    if (!page) {
      throw new Error(`No browser page available for uncached case "${evalCase.id}"`);
    }

    await ensureChatGptReady(page, chatUrl, opts.loginTimeoutMs);
    const records: TurnResponseRecord[] = [];
    const assistantMessages = page.locator('[data-message-author-role="assistant"]');

    for (let i = 0; i < evalCase.turns.length; i++) {
      const promptToSend = formatPromptForChatGpt(evalCase, i);
      const prevCount = await assistantMessages.count();

      await submitChatGptPrompt(page, promptToSend);
      const reply = await waitForChatGptResponse(page, prevCount, opts.timeoutMs);

      records.push({
        prompt: evalCase.turns[i]!,
        response: reply.text,
        ttftMs: reply.ttftMs,
        latencyMs: reply.latencyMs,
        inputTokens: 0,
        cachedInputTokens: 0,
        outputTokens: 0,
        reasoningTokens: 0,
        textTokens: 0,
        costUsd: 0,
        citationStats: analyzeCitations(reply.text, 0),
        citationValidationUnavailable: true,
      });

      await page.waitForTimeout(800);
    }

    partialLog[evalCase.id] = records;
    await Bun.write(partialOutPath, `${JSON.stringify(partialLog, null, 2)}\n`);
    return records;
  };
}

function renderSideBySideMarkdown(
  cases: readonly EvalCase[],
  chatgpt: EvalRunScorecard,
  anvil: EvalRunScorecard,
): string {
  const cgById = new Map(chatgpt.results.map((r) => [r.caseId, r]));
  const avById = new Map(anvil.results.map((r) => [r.caseId, r]));

  const lines: string[] = [
    "# ChatGPT vs Anvil Side-by-Side Comparison",
    "",
    `- **ChatGPT Run:** \`${chatgpt.runId}\` (Pass: ${(chatgpt.summary.casePassRate * 100).toFixed(1)}%, Rubric: ${(chatgpt.summary.rubricPassRate * 100).toFixed(1)}%)`,
    `- **Anvil Run:** \`${anvil.runId}\` (\`${anvil.modelId}\`, Pass: ${(anvil.summary.casePassRate * 100).toFixed(1)}%, Rubric: ${(anvil.summary.rubricPassRate * 100).toFixed(1)}%)`,
    "",
  ];

  for (const c of cases) {
    const cg = cgById.get(c.id);
    const av = avById.get(c.id);
    lines.push("---", "", `## \`${c.id}\` (\`${c.category}\`)`, "");
    lines.push(
      `- **ChatGPT:** ${cg?.error ? `ERROR (${cg.error})` : cg?.verdict.casePassed ? "PASS" : "FAIL"} | rubric=${((cg?.verdict.rubricPassRate ?? 0) * 100).toFixed(0)}% | ttft=${cg?.medianTtftMs ?? 0}ms | lat=${cg?.medianLatencyMs ?? 0}ms`,
    );
    lines.push(
      `- **Anvil:** ${av?.error ? `ERROR (${av.error})` : av?.verdict.casePassed ? "PASS" : "FAIL"} | rubric=${((av?.verdict.rubricPassRate ?? 0) * 100).toFixed(0)}% | ttft=${av?.medianTtftMs ?? 0}ms | lat=${av?.medianLatencyMs ?? 0}ms`,
    );

    if (av && !av.verdict.casePassed) {
      const missed = av.verdict.rubricResults
        .filter((r) => !r.passed)
        .map((r) => `  - Missed: ${r.criterion} — ${r.reason}`);
      if (missed.length > 0) {
        lines.push("", "**Anvil Missed Rubric Criteria:**", ...missed);
      }
    }

    for (let i = 0; i < c.turns.length; i++) {
      lines.push("", `### Turn ${i + 1} Prompt`, "", "```text", c.turns[i]!, "```");
      lines.push(
        "",
        `### Turn ${i + 1} — ChatGPT`,
        "",
        cg?.turnResponses[i]?.response ?? "_(none)_",
      );
      lines.push(
        "",
        `### Turn ${i + 1} — Anvil`,
        "",
        av?.turnResponses[i]?.response ?? "_(none)_",
      );
    }
    lines.push("");
  }

  return `${lines.join("\n").trimEnd()}\n`;
}

async function main(): Promise<void> {
  const opts = parseCli();
  await mkdir(opts.outDir, { recursive: true });

  let selectedCases = selectEvalCases({
    cases: GOLDEN_EVAL_SUITE,
    suite: opts.suite,
    categories: opts.categories,
    caseIds: opts.caseIds,
    limit: opts.limit,
  });
  if (opts.skipSeeded) {
    selectedCases = selectedCases.filter((c) => !c.seedProfile && !c.seedFacts?.length);
  }
  if (selectedCases.length === 0) {
    throw new Error("No golden eval cases matched your filters.");
  }

  let initialPartial: Record<string, TurnResponseRecord[]> = {};
  if (opts.resumePath && existsSync(opts.resumePath)) {
    initialPartial = JSON.parse(await readFile(opts.resumePath, "utf8")) as Record<
      string,
      TurnResponseRecord[]
    >;
    console.log(
      `Loaded ${Object.keys(initialPartial).length} cached ChatGPT cases from ${opts.resumePath}`,
    );
  }

  console.log(`Selected ${selectedCases.length} golden cases.`);
  const gateway = createModelGateway();
  const stamp = new Date()
    .toISOString()
    .replace(/[:.]/g, "-")
    .replace("T", "_")
    .replace("Z", "");
  const partialPath =
    opts.resumePath ?? join(opts.outDir, `${stamp}_chatgpt-partial.json`);

  // 1) Run ChatGPT via Playwright in Brave (skipped if all cases are already cached)
  const allCached = selectedCases.every(
    (c) => initialPartial[c.id]?.length === c.turns.length,
  );
  const session = allCached ? null : await openChatGptSession(opts);
  let chatgptScorecard: EvalRunScorecard;
  try {
    chatgptScorecard = await runEvalSuite({
      arm: "reference-frontier",
      modelId: opts.chatgptLabel,
      judgeModelId: opts.judgeModelId,
      cases: selectedCases,
      concurrency: allCached ? 3 : 1,
      gateway,
      runId: createRunId("reference-frontier", "chatgpt-web"),
      executor: createChatGptExecutor(
        session?.page ?? null,
        opts,
        partialPath,
        initialPartial,
      ),
      onCaseFinished: (res, i, total) => {
        console.log(
          `[ChatGPT ${i}/${total}] ${res.caseId} -> ${res.error ? `ERROR (${res.error})` : res.verdict.casePassed ? "PASS" : "FAIL"} (${res.medianLatencyMs}ms)`,
        );
      },
    });
  } finally {
    if (session) {
      if (session.isCdp) {
        await session.page.close().catch(() => undefined);
        await session.browser?.close().catch(() => undefined);
      } else {
        await session.context.close().catch(() => undefined);
      }
    }
  }
  await writeScorecardArtifacts(chatgptScorecard, opts.outDir);

  // 2) Run Anvil on the exact same cases
  const anvilScorecard = await runEvalSuite({
    arm: "anvil-flash",
    modelId: opts.anvilModelId,
    judgeModelId: opts.judgeModelId,
    cases: selectedCases,
    concurrency: 3,
    gateway,
    runId: createRunId("anvil-flash", "vs-chatgpt"),
    onCaseFinished: (res, i, total) => {
      console.log(
        `[Anvil   ${i}/${total}] ${res.caseId} -> ${res.error ? `ERROR (${res.error})` : res.verdict.casePassed ? "PASS" : "FAIL"} (${res.medianLatencyMs}ms)`,
      );
    },
  });
  await writeScorecardArtifacts(anvilScorecard, opts.outDir);

  // 3) Side-by-side Markdown + JSON
  const sideBySideMd = join(opts.outDir, `${stamp}_chatgpt-vs-anvil.md`);
  const sideBySideJson = join(opts.outDir, `${stamp}_chatgpt-vs-anvil.json`);
  await Promise.all([
    Bun.write(
      sideBySideMd,
      renderSideBySideMarkdown(selectedCases, chatgptScorecard, anvilScorecard),
    ),
    Bun.write(
      sideBySideJson,
      `${JSON.stringify({ chatgpt: chatgptScorecard, anvil: anvilScorecard }, null, 2)}\n`,
    ),
  ]);
  console.log(`\nSide-by-side report: ${sideBySideMd}`);

  // 4) Blind A/B pairwise judge
  if (opts.judgeModelId !== "none" && opts.judgeModelId !== "heuristic") {
    const pairwise = await runPairwiseComparison({
      candidate: anvilScorecard,
      reference: chatgptScorecard,
      cases: selectedCases,
      judge: createBlindPairwiseJudge({
        model: gateway.resolveChatModel(opts.judgeModelId, {
          sessionId: `pairwise-${stamp}`,
        }).model,
        modelId: opts.judgeModelId,
      }),
      onCaseCompared: (res, i, total) => {
        console.log(`[Pairwise ${i}/${total}] ${res.caseId}: winner=${res.winner}`);
      },
    });
    const paths = await writePairwiseArtifacts(pairwise, opts.outDir);
    console.log(`Pairwise report: ${paths.markdownPath}`);
  }
}

await main();
