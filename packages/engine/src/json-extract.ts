/**
 * Extracts the first balanced JSON object from model output. Tolerates Markdown
 * fences, brief preambles, trailing commentary, and braces inside JSON strings,
 * which non-strict-JSON models (e.g. deepseek-v4.1-flash) routinely emit.
 */
export function extractFirstJsonObject(raw: string): unknown {
  const fenced = raw.match(/```(?:json)?\s*([\s\S]*?)```/i)?.[1];
  const candidates = fenced ? [fenced, raw] : [raw];
  let lastError: unknown;

  for (const text of candidates) {
    for (let start = text.indexOf("{"); start !== -1; start = text.indexOf("{", start + 1)) {
      const end = findBalancedObjectEnd(text, start);
      if (end === -1) {
        continue;
      }
      try {
        return JSON.parse(text.slice(start, end + 1));
      } catch (error) {
        lastError = error;
      }
    }
  }

  throw new Error(
    lastError instanceof Error
      ? `Model output did not contain a valid JSON object: ${lastError.message}`
      : "Model output did not contain a JSON object",
  );
}

function findBalancedObjectEnd(text: string, start: number): number {
  let depth = 0;
  let inString = false;
  let escaped = false;
  for (let index = start; index < text.length; index += 1) {
    const char = text[index]!;
    if (inString) {
      if (escaped) {
        escaped = false;
      } else if (char === "\\") {
        escaped = true;
      } else if (char === '"') {
        inString = false;
      }
      continue;
    }
    if (char === '"') {
      inString = true;
    } else if (char === "{") {
      depth += 1;
    } else if (char === "}") {
      depth -= 1;
      if (depth === 0) {
        return index;
      }
    }
  }
  return -1;
}
