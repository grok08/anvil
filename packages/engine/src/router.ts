import {
  RouteDecisionSchema,
  type AnswerShape,
  type EffortTier,
  type ExperimentFlags,
  type RouteDecision,
  type SkillSummary,
  type TaskType,
} from "@anvil/protocol";
import type { ConversationMessage, TurnRouter } from "./types.ts";

interface ClassificationRule {
  taskType: TaskType;
  effort: EffortTier;
  answerShape: AnswerShape;
  skillName: string;
  shouldClarify: boolean;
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

const MATH_DATA_PATTERN =
  /\b(calculate|compute|bytes|mib|gib|float32|float16|int8|probability|compound|regression|variance|expected value|formula|equation|solve for)\b/i;

const CURRENT_EVENTS_PATTERN =
  /\b(latest|release notes|as of (late |early )?202\d|current stable|this week|today's|published in 202\d)\b/i;

const DEEP_RESEARCH_PATTERN =
  /\b(deep dive|comprehensive|architecture|crossover|benchmark|migration guide|end-to-end analysis)\b/i;

const QUICK_FACT_PATTERN =
  /^(what is|what's|who is|when was|where is|how do i|difference between|explain|git\b)/i;

const CLASSIFICATION_RULES: readonly ClassificationRule[] = [
  {
    taskType: "decision",
    effort: "instant",
    answerShape: "structured_guide",
    skillName: "ambiguity-clarifier",
    shouldClarify: true,
    matches: (q) => AMBIGUOUS_DEPLOY_PATTERN.test(q) && q.length < 220,
  },
  {
    taskType: "writing",
    effort: "grounded",
    answerShape: "prose",
    skillName: "technical-writing",
    shouldClarify: false,
    matches: (q) => WRITING_PATTERN.test(q),
  },
  {
    taskType: "debugging",
    effort: "deep",
    answerShape: "code_first",
    skillName: "code-debug",
    shouldClarify: false,
    matches: (q) => DEBUGGING_PATTERN.test(q),
  },
  {
    taskType: "coding",
    effort: "grounded",
    answerShape: "code_first",
    skillName: "code-debug",
    shouldClarify: false,
    matches: (q) => CODING_PATTERN.test(q),
  },
  {
    taskType: "comparison",
    effort: "grounded",
    answerShape: "comparison_table",
    skillName: "comparison-decision",
    shouldClarify: false,
    matches: (q) => COMPARISON_PATTERN.test(q),
  },
  {
    taskType: "math_data",
    effort: "deep",
    answerShape: "structured_guide",
    skillName: "structured-explainer",
    shouldClarify: false,
    matches: (q) => MATH_DATA_PATTERN.test(q),
  },
  {
    taskType: "current_events",
    effort: "grounded",
    answerShape: "concise_direct",
    skillName: "structured-explainer",
    shouldClarify: false,
    matches: (q) => CURRENT_EVENTS_PATTERN.test(q),
  },
  {
    taskType: "deep_research",
    effort: "deep",
    answerShape: "structured_guide",
    skillName: "comparison-decision",
    shouldClarify: false,
    matches: (q) => DEEP_RESEARCH_PATTERN.test(q),
  },
  {
    taskType: "quick_fact",
    effort: "instant",
    answerShape: "concise_direct",
    skillName: "structured-explainer",
    shouldClarify: false,
    matches: (q) => QUICK_FACT_PATTERN.test(q) && q.length < 240,
  },
];

function selectAvailableSkill(
  preferredName: string,
  availableSkills: readonly SkillSummary[],
  progressiveSkillsEnabled: boolean,
): string[] {
  if (!progressiveSkillsEnabled) {
    return [];
  }
  return availableSkills.some((s) => s.name === preferredName)
    ? [preferredName]
    : [];
}

export function classifyHeuristicRoute(input: {
  query: string;
  history: readonly ConversationMessage[];
  availableSkills: readonly SkillSummary[];
  flags: ExperimentFlags;
}): RouteDecision {
  const query = input.query.trim();

  if (!input.flags.intentRouter) {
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
        input.availableSkills,
        input.flags.progressiveSkills,
      ),
      shouldClarify: false,
    });
  }

  for (const rule of CLASSIFICATION_RULES) {
    if (rule.matches(query)) {
      return RouteDecisionSchema.parse({
        taskType: rule.taskType,
        effort: rule.effort,
        answerShape: rule.answerShape,
        needsWebSearch: false,
        searchQueries: [],
        needsCodeSandbox: false,
        memoryDepth: "none",
        candidateSkillNames: selectAvailableSkill(
          rule.skillName,
          input.availableSkills,
          input.flags.progressiveSkills,
        ),
        shouldClarify: rule.shouldClarify,
      });
    }
  }

  const isShortPrompt = query.length < 140 && input.history.length <= 2;
  return RouteDecisionSchema.parse({
    taskType: isShortPrompt ? "quick_fact" : "general",
    effort: isShortPrompt ? "instant" : "grounded",
    answerShape: isShortPrompt ? "concise_direct" : "structured_guide",
    needsWebSearch: false,
    searchQueries: [],
    needsCodeSandbox: false,
    memoryDepth: "none",
    candidateSkillNames: selectAvailableSkill(
      "structured-explainer",
      input.availableSkills,
      input.flags.progressiveSkills,
    ),
    shouldClarify: false,
  });
}

export function createHeuristicRouter(): TurnRouter {
  return {
    async route(input) {
      return classifyHeuristicRoute(input);
    },
  };
}
