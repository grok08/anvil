import type { CitationStats } from "./types.ts";

const BRACKET_CITATION_RE = /(?<![A-Za-z0-9_$)\[])\[(\d{1,3})\](?!\()/g;
const URL_RE = /https?:\/\/[^\s)>"'`]+/g;

function stripCodeForCitationScan(text: string): string {
  return text
    .replace(/```[\s\S]*?```/g, " ")
    .replace(/`[^`\n]+`/g, " ");
}

export function analyzeCitations(
  text: string,
  registeredSourceCount: number = 0,
): CitationStats {
  const proseOnly = stripCodeForCitationScan(text);
  const bracketMarkers: number[] = [];
  for (const match of proseOnly.matchAll(BRACKET_CITATION_RE)) {
    const id = Number.parseInt(match[1] ?? "", 10);
    if (Number.isInteger(id) && id > 0) {
      bracketMarkers.push(id);
    }
  }

  let validBracketMarkers = 0;
  let invalidBracketMarkers = 0;
  for (const id of bracketMarkers) {
    if (id >= 1 && id <= registeredSourceCount) {
      validBracketMarkers += 1;
    } else {
      invalidBracketMarkers += 1;
    }
  }

  const urls = Array.from(
    new Set(
      Array.from(text.matchAll(URL_RE), (m) =>
        m[0].replace(/[.,;:!?]+$/, ""),
      ),
    ),
  );

  const hasGroundedSource =
    registeredSourceCount > 0 && validBracketMarkers > 0;

  return {
    bracketMarkers,
    validBracketMarkers,
    invalidBracketMarkers,
    urls,
    hasGroundedSource,
  };
}

export function computeCaseCitationAccuracy(
  statsList: readonly CitationStats[],
  requiresCitations: boolean,
): number | null {
  let valid = 0;
  let total = 0;
  let anyGrounded = false;

  for (const stats of statsList) {
    valid += stats.validBracketMarkers;
    total += stats.validBracketMarkers + stats.invalidBracketMarkers;
    if (stats.hasGroundedSource) {
      anyGrounded = true;
    }
  }

  if (total > 0) {
    return Math.round((valid / total) * 10_000) / 10_000;
  }

  if (requiresCitations) {
    return anyGrounded ? 1 : 0;
  }

  return null;
}
