import {
  ExpertiseLevelSchema,
  FactBucketSchema,
  MemoryProposalSchema,
  StylePreferencesSchema,
  type MemoryProposal,
  type TemporalFact,
} from "@anvil/protocol";
import { z } from "zod";
import type { CompletedTurnRecord, MemoryExtractionGenerator } from "./types.ts";
import { normalizeEntity } from "./vectors.ts";

const RawExtractionResponseSchema = z.object({
  facts: z
    .array(
      z.object({
        bucket: FactBucketSchema.default("SAVED_MEMORY"),
        entity: z.string().min(1),
        statement: z.string().min(1),
        confidence: z.number().min(0).max(1).default(0.9),
        pinned: z.boolean().optional(),
      }),
    )
    .default([]),
  profileUpdate: z
    .object({
      customInstructions: z.string().optional(),
      expertiseMap: z.record(z.string(), ExpertiseLevelSchema).optional(),
      stylePreferences: StylePreferencesSchema.partial().optional(),
    })
    .nullable()
    .optional(),
  episode: z
    .object({
      topicTags: z.array(z.string().min(1)).min(1).max(6),
      summary: z.string().min(1).max(600),
    })
    .nullable()
    .optional(),
});

function extractFirstJsonObject(raw: string): unknown {
  const trimmed = raw.trim();
  const fenced = trimmed.match(/```(?:json)?\s*([\s\S]*?)```/i);
  const candidate = fenced?.[1]?.trim() ?? trimmed;
  const start = candidate.indexOf("{");
  const end = candidate.lastIndexOf("}");
  if (start === -1 || end === -1 || end < start) {
    throw new Error("Memory extractor did not return a JSON object");
  }
  return JSON.parse(candidate.slice(start, end + 1));
}

function cleanCapturedPhrase(raw: string): string {
  return raw
    .trim()
    .replace(/\s+(?:last|this|next)\s+(?:week|month|year|monday|tuesday|wednesday|thursday|friday|saturday|sunday)\b.*$/i, "")
    .replace(/\s+(?:recently|yesterday|today)\b.*$/i, "")
    .replace(/[.!?,;:\s]+$/, "")
    .trim();
}

export function extractHeuristicProposals(
  turn: CompletedTurnRecord,
): MemoryProposal[] {
  if (turn.memoryMode !== "full") {
    return [];
  }
  const text = turn.userText.trim();
  if (text.length < 6) {
    return [];
  }

  const proposals: MemoryProposal[] = [];

  // Relocation / home city update
  const moveMatch =
    text.match(
      /\b(?:I\s+(?:just\s+)?(?:relocated|moved)(?:\s+from\s+[A-Za-z][A-Za-z\s,.-]{1,30}?)?\s+to\s+)([A-Z][A-Za-z\s,.-]{1,40})/i,
    ) ??
    text.match(/\bI\s+(?:now\s+)?live\s+in\s+([A-Z][A-Za-z\s,.-]{1,40})/i);
  if (moveMatch?.[1]) {
    const city = cleanCapturedPhrase(moveMatch[1]);
    if (city.length >= 2) {
      proposals.push({
        kind: "upsert_fact",
        bucket: "SAVED_MEMORY",
        entity: "home_city",
        statement: `Lives in ${city}.`,
        confidence: 0.94,
      });
    }
  }

  // Primary editor switch
  const editorMatch =
    text.match(
      /\b(?:I\s+switched\s+(?:my\s+)?(?:primary\s+)?(?:code\s+)?editor(?:\s+from\s+[A-Za-z0-9 ._-]{2,25}?)?\s+to\s+)([A-Za-z0-9 ._-]{2,30})/i,
    ) ??
    text.match(
      /\bmy\s+(?:primary\s+)?(?:code\s+)?editor\s+is\s+(?:now\s+)?([A-Za-z0-9 ._-]{2,30})/i,
    );
  if (editorMatch?.[1]) {
    const editor = cleanCapturedPhrase(editorMatch[1]);
    if (editor.length >= 2) {
      proposals.push({
        kind: "upsert_fact",
        bucket: "SAVED_MEMORY",
        entity: "primary_editor",
        statement: `Primary code editor is ${editor}.`,
        confidence: 0.94,
      });
    }
  }

  // Dietary preference
  const dietMatch = text.match(
    /\bI(?:'m|\s+am)\s+(?:a\s+)?((?:strict\s+)?(?:vegetarian|vegan|pescatarian|gluten[- ]free|lactose\s+intolerant))\b/i,
  );
  if (dietMatch?.[1]) {
    const diet = dietMatch[1].trim();
    proposals.push({
      kind: "upsert_fact",
      bucket: "SAVED_MEMORY",
      entity: "dietary_preference",
      statement: `Dietary preference: ${diet}.`,
      confidence: 0.93,
    });
  }

  // Explicit units preference
  const unitsMatch = text.match(/\balways\s+use\s+(metric|imperial)\s+units\b/i);
  if (unitsMatch?.[1]) {
    const units = unitsMatch[1].toLowerCase() as "metric" | "imperial";
    proposals.push({
      kind: "update_profile",
      stylePreferences: { units },
    });
  }

  // Explicit "remember that ..." instruction
  const rememberMatch = text.match(/\bremember\s+that\s+(.{6,240})/i);
  if (rememberMatch?.[1] && proposals.length === 0) {
    const statement = rememberMatch[1].trim().replace(/\s+/g, " ");
    proposals.push({
      kind: "upsert_fact",
      bucket: "SAVED_MEMORY",
      entity: "user_note",
      statement: statement.endsWith(".") ? statement : `${statement}.`,
      confidence: 0.9,
      pinned: true,
    });
  }

  return proposals.map((proposal) => MemoryProposalSchema.parse(proposal));
}

const EXTRACTION_SYSTEM_PROMPT = `You extract ONLY durable, user-stated personal facts, updates, or preferences from a single chat turn.
Return ONLY valid JSON matching:
{
  "facts": [
    {
      "bucket": "SAVED_MEMORY" | "GENERAL_MEMORY",
      "entity": "lowercase_snake_case_key",
      "statement": "Concise factual statement in third person (no transition phrasing like 'switched from X')",
      "confidence": 0.65..1.0,
      "pinned": false
    }
  ],
  "profileUpdate": {
    "customInstructions": "optional explicit persistent instruction",
    "expertiseMap": { "topic": "beginner" | "intermediate" | "expert" },
    "stylePreferences": { "conciseness": "terse" | "balanced" | "detailed", "codeFirst": true, "units": "metric" | "imperial" | "auto" }
  } | null,
  "episode": {
    "topicTags": ["tag1", "tag2"],
    "summary": "1-2 sentence summary ONLY for substantive project/architecture/planning discussions; otherwise null"
  } | null
}

Strict rules:
- If the user only asked a generic question (trivia, math, syntax, general coding) and did NOT share personal facts or preferences, return {"facts": [], "profileUpdate": null, "episode": null}.
- NEVER extract facts from the assistant's answer; ONLY extract durable facts stated by the user about themselves, their setup, location, diet, preferences, or projects.
- If the user updates or contradicts an existing stored entity listed below, REUSE THAT EXACT entity key so the older fact is cleanly superseded.
- Write clean current-state statements (e.g., "Lives in Denver, Colorado." or "Primary code editor is Zed.").`;

export async function extractProposalsFromTurn(input: {
  turn: CompletedTurnRecord;
  existingActiveFacts: readonly TemporalFact[];
  generator?: MemoryExtractionGenerator;
  signal?: AbortSignal;
}): Promise<MemoryProposal[]> {
  if (input.turn.memoryMode !== "full") {
    return [];
  }
  const userText = input.turn.userText.trim();
  if (userText.length < 4) {
    return [];
  }

  if (!input.generator) {
    return extractHeuristicProposals(input.turn);
  }

  const existingSummary =
    input.existingActiveFacts.length > 0
      ? input.existingActiveFacts
          .slice(0, 25)
          .map((fact) => `- ${normalizeEntity(fact.entity)}: ${fact.statement}`)
          .join("\n")
      : "(none)";

  const prompt = [
    "Existing active user entities (reuse exact entity key when updating/contradicting):",
    existingSummary,
    "",
    `User message:\n${userText}`,
    "",
    `Assistant reply (for context only; do NOT extract assistant trivia as user memory):\n${input.turn.assistantText.slice(0, 600)}`,
  ].join("\n");

  try {
    const raw = await input.generator({
      system: EXTRACTION_SYSTEM_PROMPT,
      prompt,
      signal: input.signal,
    });
    const parsed = RawExtractionResponseSchema.parse(extractFirstJsonObject(raw));
    const proposals: MemoryProposal[] = [];

    for (const fact of parsed.facts) {
      if (fact.confidence < 0.65) {
        continue;
      }
      const entity = normalizeEntity(fact.entity);
      const statement = fact.statement.trim();
      if (!entity || !statement) {
        continue;
      }
      proposals.push(
        MemoryProposalSchema.parse({
          kind: "upsert_fact",
          bucket: fact.bucket,
          entity,
          statement,
          confidence: fact.confidence,
          pinned: fact.pinned,
        }),
      );
    }

    if (parsed.profileUpdate) {
      const hasCustom =
        parsed.profileUpdate.customInstructions !== undefined &&
        parsed.profileUpdate.customInstructions.trim().length > 0;
      const hasExpertise =
        parsed.profileUpdate.expertiseMap !== undefined &&
        Object.keys(parsed.profileUpdate.expertiseMap).length > 0;
      const hasStyle =
        parsed.profileUpdate.stylePreferences !== undefined &&
        Object.keys(parsed.profileUpdate.stylePreferences).length > 0;
      if (hasCustom || hasExpertise || hasStyle) {
        proposals.push(
          MemoryProposalSchema.parse({
            kind: "update_profile",
            customInstructions: hasCustom
              ? parsed.profileUpdate.customInstructions!.trim()
              : undefined,
            expertiseMap: hasExpertise
              ? parsed.profileUpdate.expertiseMap
              : undefined,
            stylePreferences: hasStyle
              ? parsed.profileUpdate.stylePreferences
              : undefined,
          }),
        );
      }
    }

    if (parsed.episode && parsed.episode.summary.trim().length >= 20) {
      proposals.push(
        MemoryProposalSchema.parse({
          kind: "create_episode",
          topicTags: parsed.episode.topicTags
            .map((t) => t.trim().toLowerCase())
            .filter(Boolean)
            .slice(0, 6),
          summary: parsed.episode.summary.trim(),
        }),
      );
    }

    return proposals;
  } catch {
    return extractHeuristicProposals(input.turn);
  }
}
