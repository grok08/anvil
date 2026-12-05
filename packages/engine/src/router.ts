import {
  DEFAULT_CHAT_MODEL,
  DEFAULT_DECISION_MODEL,
  type DecisionQuestion,
  type ModelGateway,
} from "@anvil/models";
import {
  AnswerShapeSchema,
  EffortTierSchema,
  MemoryDepthSchema,
  RouteDecisionSchema,
  TaskTypeSchema,
  type AnswerShape,
  type EffortTier,
  type ExperimentFlags,
  type MemoryDepth,
  type RouteDecision,
  type SkillSummary,
  type TaskType,
} from "@anvil/protocol";
import { generateText } from "ai";
import { z } from "zod";
import { extractFirstJsonObject } from "./json-extract.ts";
import type { ConversationMessage, TurnRouter } from "./types.ts";

interface ClassificationRule {
  taskType: TaskType;
  effort: EffortTier;
  answerShape: AnswerShape;
  skillName: string;
  shouldClarify: boolean;
  needsWebSearch: boolean;
  needsCodeSandbox: boolean;
  matches: (query: string) => boolean;
}

const AMBIGUOUS_DEPLOY_PATTERN =
  /\b(deploy|ship|launch|roll out|migrate)\b.*\b(prod|production|tonight|live)\b|\b(make it fast|fix my app|set up auth)\b/i;

const COMPARISON_PATTERN =
  /\b(vs\.?|versus|compare|comparison|trade-?offs?|which should i (pick|choose|use)|pros and cons)\b/i;

const WRITING_PATTERN =
  /\b(rfc|problem statement|non-goals|plain-text email|email reply|incident update|postmortem|memo|blog post|readme|release notes)\b|\b(tighten|polish)\b.*\b(prose|update|draft|pitch|email|copy)\b|\b(rewrite)\b.*\b(pitch|rfc|statement|email|prose|memo|paragraph)\b/i;

const DEBUGGING_PATTERN =
  /\b(bug|race condition|leak|fix|debug|broken|failing|abort|deadlock|refactor|streaming parser|chunk boundary)\b/i;

const CODING_PATTERN =
  /\b(implement|typescript|javascript|python|sql|function|class|regex|algorithm|code block|snippet|token bucket|rate limiter|api endpoint|github actions|workflow|settings\.json)\b|\bwrite a (function|class|script|parser|program|module|component|query|test)\b/i;

// Visual/interactive deliverables rendered in the sandboxed artifact iframe.
const ARTIFACT_REQUEST_PATTERN =
  /\b(create|build|make|generate|render|draw|design|mock up)\b[^.?!\n]{0,80}?\b(interactive|charts?|graphs?|dashboard|visuali[sz]ation|diagram|infographic|svg|html (?:page|demo|widget|mockup|prototype)|landing page|web ?page|widget|mockup|playground|simulator|animation)\b/i;

// Code deliverables stay code_first even when the prompt mentions HTML, demos, or visuals.
const CODE_DELIVERABLE_PATTERN =
  /\b(parser|script|function|class|library|module|package|cli|command[- ]line|api|endpoint|server|backend|middleware|test suite|unit tests?|compiler|lexer|tokenizer|regex|sdk|algorithm|migration)\b/i;

export function isArtifactRequest(query: string): boolean {
  return ARTIFACT_REQUEST_PATTERN.test(query) && !CODE_DELIVERABLE_PATTERN.test(query);
}

const MATH_DATA_PATTERN =
  /\b(calculate|compute|bytes|mib|gib|float32|float16|int8|probability|compound|regression|variance|expected value|formula|equation|solve for)\b/i;

const CURRENT_EVENTS_PATTERN =
  /\b(latest|as of (late |early |november |october |december )?202[5-9]|current stable|this week|today's|published in 202[5-9]|ecmascript 2026|typescript 7|bun 1\.4|ai sdk v7)\b/i;

const CITATION_REQUEST_PATTERN =
  /\b(cite|citations?|official sources?|source links?|official docs?|migration docs?)\b/i;

const DEEP_RESEARCH_PATTERN =
  /\b(deep dive|comprehensive|architecture|crossover|benchmark|migration guide|end-to-end analysis|breaking changes)\b/i;

const QUICK_FACT_PATTERN =
  /^(what is|what's|who is|when was|where is|how do i|difference between|explain|git\b)/i;

const CLASSIFICATION_RULES: readonly ClassificationRule[] = [
  {
    taskType: "decision",
    effort: "instant",
    answerShape: "structured_guide",
    skillName: "ambiguity-clarifier",
    shouldClarify: true,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => AMBIGUOUS_DEPLOY_PATTERN.test(q) && q.length < 220,
  },
  {
    taskType: "current_events",
    effort: "grounded",
    answerShape: "concise_direct",
    skillName: "structured-explainer",
    shouldClarify: false,
    needsWebSearch: true,
    needsCodeSandbox: false,
    matches: (q) =>
      CURRENT_EVENTS_PATTERN.test(q) && !DEEP_RESEARCH_PATTERN.test(q) && !COMPARISON_PATTERN.test(q),
  },
  {
    taskType: "deep_research",
    effort: "deep",
    answerShape: "structured_guide",
    skillName: "comparison-decision",
    shouldClarify: false,
    needsWebSearch: true,
    needsCodeSandbox: false,
    matches: (q) =>
      (DEEP_RESEARCH_PATTERN.test(q) || COMPARISON_PATTERN.test(q)) &&
      (CURRENT_EVENTS_PATTERN.test(q) || CITATION_REQUEST_PATTERN.test(q)),
  },
  {
    taskType: "writing",
    effort: "grounded",
    answerShape: "prose",
    skillName: "technical-writing",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => WRITING_PATTERN.test(q),
  },
  {
    taskType: "debugging",
    effort: "deep",
    answerShape: "code_first",
    skillName: "code-debug",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: true,
    matches: (q) => DEBUGGING_PATTERN.test(q),
  },
  {
    taskType: "general",
    effort: "grounded",
    answerShape: "artifact",
    skillName: "none",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => isArtifactRequest(q),
  },
  {
    taskType: "coding",
    effort: "grounded",
    answerShape: "code_first",
    skillName: "code-debug",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => CODING_PATTERN.test(q),
  },
  {
    taskType: "comparison",
    effort: "grounded",
    answerShape: "comparison_table",
    skillName: "comparison-decision",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => COMPARISON_PATTERN.test(q),
  },
  {
    taskType: "math_data",
    effort: "deep",
    answerShape: "structured_guide",
    skillName: "structured-explainer",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: true,
    matches: (q) => MATH_DATA_PATTERN.test(q),
  },
  {
    taskType: "deep_research",
    effort: "deep",
    answerShape: "structured_guide",
    skillName: "comparison-decision",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => DEEP_RESEARCH_PATTERN.test(q),
  },
  {
    taskType: "quick_fact",
    effort: "instant",
    answerShape: "concise_direct",
    skillName: "structured-explainer",
    shouldClarify: false,
    needsWebSearch: false,
    needsCodeSandbox: false,
    matches: (q) => QUICK_FACT_PATTERN.test(q) && q.length < 240,
  },
];

function selectAvailableSkill(
  preferredName: string | undefined,
  availableSkills: readonly SkillSummary[],
  progressiveSkillsEnabled: boolean,
): string[] {
  if (!progressiveSkillsEnabled || !preferredName || preferredName === "none") {
    return [];
  }
  return availableSkills.some((s) => s.name === preferredName)
    ? [preferredName]
    : [];
}

function cleanQueryForSearch(raw: string): string {
  return raw
    .replace(/\b(cite official sources?|with source links?|cite official migration docs?|with official doc citations?)\.?/gi, "")
    .replace(/[`"()]/g, " ")
    .replace(/\s+/g, " ")
    .trim();
}

export function decomposeSearchQueriesHeuristic(query: string): string[] {
  const cleaned = cleanQueryForSearch(query);
  if (!cleaned) {
    return [];
  }

  const queries: string[] = [];

  // Handle "Compare A, B, and C ..." style queries cleanly
  const compareMatch = cleaned.match(
    /^compare\s+(.+?)(?:\s+as of\b|\s+for\b|\s+in\b|\.|$)/i,
  );
  if (compareMatch?.[1]) {
    const rawEntities = compareMatch[1]
      .split(/,\s*and\s+|,\s+|\s+vs\.?\s+|\s+versus\s+|\s+and\s+/i)
      .map((item) => item.trim())
      .filter((item) => item.length >= 2);
    if (rawEntities.length >= 2) {
      for (const entity of rawEntities.slice(0, 3)) {
        queries.push(`${entity} official documentation 2026`.trim());
      }
      return queries;
    }
  }

  // Primary condensed query (capped to ~14 words for search engines)
  const words = cleaned.split(/\s+/);
  const primary = words.slice(0, 14).join(" ");
  queries.push(primary);

  // Add a focused official-docs/release follow-up query if original prompt is multi-part
  if (words.length > 10) {
    const keyTerms = words
      .filter(
        (w) =>
          w.length > 2 &&
          !/^(what|is|the|are|and|for|with|that|were|into|from|how|does|your|this|than|have|been|about|official|sources|cite)$/i.test(
            w,
          ),
      )
      .slice(0, 8)
      .join(" ");
    if (keyTerms && keyTerms.toLowerCase() !== primary.toLowerCase()) {
      queries.push(`${keyTerms} release notes documentation`);
    }
  }

  return Array.from(new Set(queries)).slice(0, 4);
}

function enforceRouteInvariants(
  raw: RouteDecision,
  availableSkills: readonly SkillSummary[],
  flags: ExperimentFlags,
  query: string,
): RouteDecision {
  const allowedSkillNames = new Set(availableSkills.map((s) => s.name));
  const candidateSkillNames = flags.progressiveSkills
    ? raw.candidateSkillNames.filter((name) => allowedSkillNames.has(name)).slice(0, 1)
    : [];

  let needsWebSearch = flags.fullPageSearch ? raw.needsWebSearch : false;
  let searchQueries = needsWebSearch
    ? raw.searchQueries
        .map((q) => q.trim())
        .filter((q) => q.length > 0)
        .slice(0, 4)
    : [];

  if (needsWebSearch && searchQueries.length === 0) {
    searchQueries = decomposeSearchQueriesHeuristic(query);
  }

  // M4: exact arithmetic and debugging are always checked by execution when the sandbox is enabled.
  const needsCodeSandbox = flags.codeSandbox
    ? raw.needsCodeSandbox ||
      raw.taskType === "math_data" ||
      raw.taskType === "debugging"
    : false;

  let answerShape: AnswerShape = raw.answerShape;
  if (isArtifactRequest(query)) {
    answerShape = "artifact";
  } else if (answerShape === "artifact" && CODE_DELIVERABLE_PATTERN.test(query)) {
    answerShape = "code_first";
  }

  // Preserve fast-path invariant: instant tier never triggers search or sandbox.
  // If search or sandbox is genuinely required, promote effort from instant -> grounded.
  let effort: EffortTier = raw.effort;
  if (effort === "instant" && (needsWebSearch || needsCodeSandbox)) {
    effort = "grounded";
  }

  if (!needsWebSearch) {
    searchQueries = [];
  }

  return RouteDecisionSchema.parse({
    taskType: raw.taskType,
    effort,
    answerShape,
    needsWebSearch,
    searchQueries,
    needsCodeSandbox,
    memoryDepth: flags.memoryCuration ? raw.memoryDepth : "none",
    candidateSkillNames,
    shouldClarify: raw.shouldClarify,
  });
}

function neutralDefaultRoute(
  availableSkills: readonly SkillSummary[],
  flags: ExperimentFlags,
): RouteDecision {
  return RouteDecisionSchema.parse({
    taskType: "general",
    effort: "grounded",
    answerShape: "concise_direct",
    needsWebSearch: false,
    searchQueries: [],
    needsCodeSandbox: false,
    memoryDepth: "none",
    candidateSkillNames: selectAvailableSkill(
      "structured-explainer",
      availableSkills,
      flags.progressiveSkills,
    ),
    shouldClarify: false,
  });
}

function inferHeuristicMemoryDepth(
  query: string,
  taskType: TaskType,
): MemoryDepth {
  const lower = query.toLowerCase();
  if (
    /\b(my\b|from\s+home\b|where\s+i\s+live\b|i\s+(?:relocated|moved|live|switched|prefer|use)\b|we\s+discussed|last\s+time|previous\s+(?:chat|conversation|thread))\b/i.test(
      lower,
    )
  ) {
    return "full_curated";
  }
  if (
    taskType === "coding" ||
    taskType === "debugging" ||
    taskType === "comparison" ||
    taskType === "writing" ||
    taskType === "deep_research"
  ) {
    return "profile_only";
  }
  return "none";
}

export function classifyHeuristicRoute(input: {
  query: string;
  history: readonly ConversationMessage[];
  availableSkills: readonly SkillSummary[];
  flags: ExperimentFlags;
}): RouteDecision {
  const query = input.query.trim();

  if (!input.flags.intentRouter) {
    return neutralDefaultRoute(input.availableSkills, input.flags);
  }

  for (const rule of CLASSIFICATION_RULES) {
    if (rule.matches(query)) {
      return enforceRouteInvariants(
        {
          taskType: rule.taskType,
          effort: rule.effort,
          answerShape: rule.answerShape,
          needsWebSearch: rule.needsWebSearch,
          searchQueries: rule.needsWebSearch
            ? decomposeSearchQueriesHeuristic(query)
            : [],
          needsCodeSandbox: rule.needsCodeSandbox,
          memoryDepth: inferHeuristicMemoryDepth(query, rule.taskType),
          candidateSkillNames: selectAvailableSkill(
            rule.skillName,
            input.availableSkills,
            input.flags.progressiveSkills,
          ),
          shouldClarify: rule.shouldClarify,
        },
        input.availableSkills,
        input.flags,
        query,
      );
    }
  }

  const isShortPrompt = query.length < 140 && input.history.length <= 2;
  const fallbackTaskType: TaskType = isShortPrompt ? "quick_fact" : "general";
  return enforceRouteInvariants(
    {
      taskType: fallbackTaskType,
      effort: isShortPrompt ? "instant" : "grounded",
      answerShape: isShortPrompt ? "concise_direct" : "structured_guide",
      needsWebSearch: false,
      searchQueries: [],
      needsCodeSandbox: false,
      memoryDepth: inferHeuristicMemoryDepth(query, fallbackTaskType),
      candidateSkillNames: selectAvailableSkill(
        "structured-explainer",
        input.availableSkills,
        input.flags.progressiveSkills,
      ),
      shouldClarify: false,
    },
    input.availableSkills,
    input.flags,
    query,
  );
}

export function createHeuristicRouter(): TurnRouter {
  return {
    async route(input) {
      return classifyHeuristicRoute(input);
    },
  };
}


const QueryDecompositionSchema = z.object({
  queries: z.array(z.string().min(1)).min(1).max(4),
});

function buildRouterState(
  query: string,
  history: readonly ConversationMessage[],
  todayIso: string,
): string {
  const lines: string[] = [`Today's date: ${todayIso}`];
  const recent = history.slice(-2);
  if (recent.length > 0) {
    lines.push("Recent conversation:");
    for (const msg of recent) {
      const compact = msg.content.replace(/\s+/g, " ").trim().slice(0, 220);
      lines.push(`${msg.role}: ${compact}`);
    }
  }
  lines.push(`User query: ${query}`);
  return lines.join("\n");
}

function buildDecisionQuestions(
  availableSkills: readonly SkillSummary[],
  progressiveSkillsEnabled: boolean,
): Record<string, DecisionQuestion> {
  const questions: Record<string, DecisionQuestion> = {
    task_type: {
      type: "choice",
      instructions:
        "Classify the user's primary intent. Choose 'writing' when asked to rewrite, tighten, or draft prose/emails/RFCs even if technical terms appear. Choose 'current_events' for recent 2026 versions, releases, or newly published specs. Choose 'deep_research' for multi-source technical analyses, benchmarks, or migration studies.",
      criteria: {
        quick_fact: "Short timeless factual lookup, syntax, or definition",
        current_events:
          "Latest stable releases, recent 2026 events, newly published standards, or current version status",
        deep_research:
          "Multi-source deep technical analysis, migration study, architecture comparison, or benchmark synthesis",
        coding:
          "Implementing code deliverables: functions, classes, parsers, scripts, CLIs, APIs, or configs (even when they process HTML or produce demos)",
        debugging: "Finding bugs, race conditions, leaks, or fixing broken code",
        comparison:
          "Comparing tools, libraries, or approaches with tradeoffs and a recommendation",
        writing:
          "Tightening, polishing, rewriting, or drafting emails, RFCs, incident updates, or prose",
        math_data:
          "Exact multi-step arithmetic, CSV aggregation, financial math, or statistical computation",
        decision:
          "Underspecified high-risk operational request that needs clarifying questions before acting",
        general: "Other general conversation or open-ended requests",
      },
    },
    effort: {
      type: "choice",
      instructions:
        "Select effort tier. Use 'instant' for short timeless facts, simple math, or quick clarifying questions that need no web search. Use 'grounded' for standard coding, writing, comparisons, or current-events lookups. Use 'deep' for multi-source deep research, subtle concurrency/debugging, or complex multi-step data analysis.",
      criteria: {
        instant: "Fast direct answer with no web search or heavy planning",
        grounded: "Focused structured answer, standard coding/writing, or targeted web lookup",
        deep: "Thorough multi-source synthesis, subtle bug analysis, or complex quantitative work",
      },
    },
    answer_shape: {
      type: "choice",
      instructions: "Pick the ideal output format for the answer.",
      criteria: {
        concise_direct: "Direct 1-3 sentence answer plus only essential facts",
        structured_guide: "Scannable sections or bullets with concrete rules or next steps",
        comparison_table: "Markdown comparison table plus decisive conditional recommendation",
        code_first: "Lead directly with clean runnable code followed by brief edge cases",
        artifact:
          "ONLY for a visual or interactive deliverable rendered in the browser (chart, dashboard, diagram, SVG, interactive HTML page or demo). Never for parsers, scripts, functions, libraries, or other code deliverables (use code_first)",
        prose: "Crisp publication-ready prose, email, or RFC text with zero filler",
      },
    },
    needs_web_search: {
      type: "noul",
      instructions:
        "Answer YES ONLY if answering accurately requires live web retrieval for 2026 releases, current latest versions/status, newly published 2026 specs, or explicit requests to cite official documentation/sources. Answer NO for timeless library/architecture comparisons without 2026/citation requirements, programming/debugging, prose rewrites, clarifying questions, or pure math.",
    },
    needs_code_sandbox: {
      type: "noul",
      instructions:
        "Answer YES if a correct answer depends on executing code in an isolated sandbox: exact multi-step arithmetic, financial/compound math, CSV or statistical aggregation, or writing/fixing TypeScript, JavaScript, or Python whose behavior should be verified by running a test. Answer NO for prose, comparisons, factual lookups, and conceptual explanations.",
    },
    should_clarify: {
      type: "noul",
      instructions:
        "Is the user request genuinely ambiguous AND high-risk or missing critical inputs (such as destructive production DB drops, vague 'make app 10x faster', or deploying auth to prod without specifying stack), so asking concise clarifying questions is better than guessing?",
    },
    memory_depth: {
      type: "choice",
      instructions:
        "How much personal user memory should be consulted? Use 'none' for pure generic factual, math, or protocol queries unrelated to the user. Use 'profile_only' when general coding, writing, or style preferences may help without pulling personal trivia. Use 'full_curated' when the user references themselves ('my ...', personal location/environment/preferences, recent updates) or past conversations.",
      criteria: {
        none: "Generic factual, math, protocol, or self-contained query needing no personal memory",
        profile_only: "General coding, writing, or technical query benefiting from saved style or tooling preferences",
        full_curated: "Personal request referencing the user's own setup, location, constraints, life, or past conversations",
      },
    },
  };

  if (progressiveSkillsEnabled && availableSkills.length > 0) {
    const skillCriteria: Record<string, string> = {
      none: "No specialized skill needed",
    };
    for (const skill of availableSkills) {
      skillCriteria[skill.name] = skill.description;
    }
    questions.skill = {
      type: "choice",
      instructions:
        "Pick the single best matching skill from the catalog, or 'none' if no skill's trigger matches.",
      criteria: skillCriteria,
    };
  }

  return questions;
}

function parseEnumOrFallback<T extends string>(
  schema: z.ZodType<T>,
  value: unknown,
  fallback: T,
): T {
  const parsed = schema.safeParse(value);
  return parsed.success ? parsed.data : fallback;
}

export interface AdaptiveRouterOptions {
  gateway: ModelGateway;
  decisionModel?: string;
  fallbackModelId?: string;
  decomposeQueriesWithModel?: boolean;
  now?: () => Date;
}

export function createAdaptiveRouter(options: AdaptiveRouterOptions): TurnRouter {
  const gateway = options.gateway;
  const decisionModel = options.decisionModel ?? DEFAULT_DECISION_MODEL;
  const defaultFallbackModelId = options.fallbackModelId ?? DEFAULT_CHAT_MODEL;
  const decomposeQueriesWithModel = options.decomposeQueriesWithModel ?? true;
  const nowFn = options.now ?? (() => new Date());

  async function decomposeQueriesViaChatModel(
    query: string,
    todayIso: string,
    modelId: string,
    abortSignal?: AbortSignal,
  ): Promise<string[]> {
    const heuristic = decomposeSearchQueriesHeuristic(query);
    if (!decomposeQueriesWithModel) {
      return heuristic;
    }
    try {
      const resolved = gateway.resolveChatModel(modelId, {
        sessionId: "anvil-query-decomposer",
      });
      const timeoutSignal = AbortSignal.timeout(12_000);
      const signal = abortSignal
        ? AbortSignal.any([abortSignal, timeoutSignal])
        : timeoutSignal;

      const result = await generateText({
        model: resolved.model,
        temperature: 0,
        reasoning: resolved.profile.capabilities.nativeReasoning
          ? "low"
          : undefined,
        maxOutputTokens: 1_200,
        abortSignal: signal,
        system:
          "Return ONLY valid JSON: {\"queries\": [\"...\"]}. Decompose the user request into 2 to 4 crisp, high-recall web search queries targeting official docs, release notes, or specs. When comparing multiple technologies or asking about multiple specific technical areas (e.g., vector search, provider specs, token usage, decision/extraction models), create separate focused queries pairing each technology or subtopic with its exact technical keywords so none are missed. Keep each query under 12 words. No commentary.",
        prompt: `Today's date: ${todayIso}\nUser query: ${query}`,
      });

      const parsed = QueryDecompositionSchema.parse(
        extractFirstJsonObject(result.text),
      );
      return parsed.queries;
    } catch {
      return heuristic;
    }
  }

  async function routeViaChatFallback(input: {
    query: string;
    history: readonly ConversationMessage[];
    availableSkills: readonly SkillSummary[];
    flags: ExperimentFlags;
    modelId: string;
    todayIso: string;
    abortSignal?: AbortSignal;
  }): Promise<RouteDecision> {
    const resolved = gateway.resolveChatModel(input.modelId, {
      sessionId: "anvil-intent-router",
    });
    const skillIndex = input.flags.progressiveSkills
      ? input.availableSkills
          .map((s) => `- ${s.name}: ${s.description}`)
          .join("\n")
      : "(skills disabled)";

    const systemPrompt = `You are an intent router for an Answer Engine. Return ONLY a valid JSON object matching this exact schema:
{
  "taskType": "quick_fact" | "current_events" | "deep_research" | "coding" | "debugging" | "comparison" | "writing" | "math_data" | "decision" | "general",
  "effort": "instant" | "grounded" | "deep",
  "answerShape": "concise_direct" | "structured_guide" | "comparison_table" | "code_first" | "artifact" | "prose",
  "needsWebSearch": boolean,
  "searchQueries": string[] (0 to 3 crisp search queries when needsWebSearch=true, else []),
  "needsCodeSandbox": boolean,
  "memoryDepth": "none" | "profile_only" | "full_curated",
  "candidateSkillNames": string[] (0 or 1 exact skill name from the catalog below),
  "shouldClarify": boolean
}

Rules:
- Today's date is ${input.todayIso}. Set needsWebSearch=true for 2026 release status, current events, newly approved specs, or requests asking for official documentation citations.
- Set effort="instant" and needsWebSearch=false for short timeless facts, CLI commands, or direct explanations.
- Use answerShape="artifact" ONLY for visual/interactive browser deliverables (charts, dashboards, diagrams, SVG, interactive HTML demos); code deliverables such as parsers, scripts, or functions are "code_first".
- Set needsCodeSandbox=true for exact arithmetic, CSV/statistical aggregation, or code whose behavior should be verified by running a test.
- Available skills:
${skillIndex}`;

    const timeoutSignal = AbortSignal.timeout(12_000);
    const signal = input.abortSignal
      ? AbortSignal.any([input.abortSignal, timeoutSignal])
      : timeoutSignal;

    const result = await generateText({
      model: resolved.model,
      temperature: 0,
      reasoning: resolved.profile.capabilities.nativeReasoning
        ? "low"
        : undefined,
      maxOutputTokens: 1_200,
      abortSignal: signal,
      system: systemPrompt,
      prompt: buildRouterState(input.query, input.history, input.todayIso),
    });

    const parsed = RouteDecisionSchema.parse(extractFirstJsonObject(result.text));
    return enforceRouteInvariants(
      parsed,
      input.availableSkills,
      input.flags,
      input.query,
    );
  }

  return {
    async route(input): Promise<RouteDecision> {
      const query = input.query.trim();
      if (!input.flags.intentRouter) {
        return neutralDefaultRoute(input.availableSkills, input.flags);
      }

      const todayIso = nowFn().toISOString().slice(0, 10);
      const activeModelId = input.modelId ?? defaultFallbackModelId;
      const openCodeGo = gateway.getOpenCodeGo();

      // 1. Primary path: OpenCode Go Decision model (jev-1.14 via /systemone/v1/systemone)
      if (openCodeGo) {
        try {
          const timeoutSignal = AbortSignal.timeout(10_000);
          const signal = input.abortSignal
            ? AbortSignal.any([input.abortSignal, timeoutSignal])
            : timeoutSignal;

          const decision = await openCodeGo.decide({
            model: decisionModel,
            state: buildRouterState(query, input.history, todayIso),
            questions: buildDecisionQuestions(
              input.availableSkills,
              input.flags.progressiveSkills,
            ),
            signal,
          });

          const taskType = parseEnumOrFallback<TaskType>(
            TaskTypeSchema,
            decision.answers.task_type?.value,
            "general",
          );
          const effort = parseEnumOrFallback<EffortTier>(
            EffortTierSchema,
            decision.answers.effort?.value,
            "grounded",
          );
          const answerShape = parseEnumOrFallback<AnswerShape>(
            AnswerShapeSchema,
            decision.answers.answer_shape?.value,
            "concise_direct",
          );
          const memoryDepth = parseEnumOrFallback<MemoryDepth>(
            MemoryDepthSchema,
            decision.answers.memory_depth?.value,
            "none",
          );
          const webSearchAnswer = decision.answers.needs_web_search;
          const webSearchProb =
            typeof webSearchAnswer?.score === "number"
              ? webSearchAnswer.score
              : webSearchAnswer?.value
                ? 1
                : 0;
          const rawNeedsWebSearch =
            taskType === "current_events"
              ? webSearchProb >= 0.45
              : webSearchProb >= 0.65;
          const needsCodeSandbox = Boolean(
            decision.answers.needs_code_sandbox?.value,
          );
          const shouldClarify = Boolean(decision.answers.should_clarify?.value);
          const chosenSkill =
            typeof decision.answers.skill?.value === "string"
              ? decision.answers.skill.value
              : undefined;

          const needsWebSearch =
            input.flags.fullPageSearch &&
            (rawNeedsWebSearch || taskType === "current_events");

          const searchQueries = needsWebSearch
            ? await decomposeQueriesViaChatModel(
                query,
                todayIso,
                activeModelId,
                input.abortSignal,
              )
            : [];

          return enforceRouteInvariants(
            {
              taskType,
              effort,
              answerShape,
              needsWebSearch,
              searchQueries,
              needsCodeSandbox,
              memoryDepth,
              candidateSkillNames: selectAvailableSkill(
                chosenSkill,
                input.availableSkills,
                input.flags.progressiveSkills,
              ),
              shouldClarify,
            },
            input.availableSkills,
            input.flags,
            query,
          );
        } catch {
          // Fall through to structured chat-model fallback when Jev fails or is unreachable
        }
      }

      // 2. Automatic structured chat-model fallback when OpenCode Go is not configured or fails
      try {
        return await routeViaChatFallback({
          query,
          history: input.history,
          availableSkills: input.availableSkills,
          flags: input.flags,
          modelId: activeModelId,
          todayIso,
          abortSignal: input.abortSignal,
        });
      } catch {
        // 3. Last-resort deterministic heuristic fallback so routing never crashes a turn
        return classifyHeuristicRoute(input);
      }
    },
  };
}
