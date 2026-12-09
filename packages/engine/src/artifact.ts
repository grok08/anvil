import {
  CHART_ARTIFACT_MIME_TYPE,
  ChartArtifactSpecSchema,
} from "@anvil/protocol";

export const MAX_ARTIFACT_BYTES = 200_000;

export interface ParsedArtifact {
  mimeType: "text/html" | "image/svg+xml" | typeof CHART_ARTIFACT_MIME_TYPE;
  title: string;
  content: string;
  /** Prose the model wrote around the artifact, shown as the chat bubble. */
  prose: string;
}

const HTML_START = /^(?:<!doctype\s+html|<html[\s>]|<head[\s>]|<body[\s>]|<(?:div|main|section|canvas|style|script|svg|table|form|article|header)[\s>])/i;

function extractTitle(content: string, mimeType: ParsedArtifact["mimeType"]): string {
  const title = content.match(/<title[^>]*>([\s\S]*?)<\/title>/i)?.[1]?.replace(/\s+/g, " ").trim();
  if (title) {
    return title.slice(0, 120);
  }
  return mimeType === "image/svg+xml" ? "SVG artifact" : "Interactive artifact";
}

/** Locates an HTML document/fragment, SVG, or structured anvil-chart JSON block in a model answer. */
export function parseArtifact(answer: string): ParsedArtifact | null {
  const trimmed = answer.trim();

  const chartFenced = trimmed.match(/```(?:anvil-chart|json-chart)[^\n]*\r?\n([\s\S]*?)```/i);
  if (chartFenced) {
    const rawJson = chartFenced[1]!.trim();
    const prose = `${trimmed.slice(0, chartFenced.index)}${trimmed.slice(chartFenced.index! + chartFenced[0].length)}`.trim();
    try {
      const parsedJson = JSON.parse(rawJson);
      const validated = ChartArtifactSpecSchema.safeParse(parsedJson);
      if (!validated.success) {
        return null;
      }
      const defaultTitle =
        validated.data.type === "table" ? "Data table" : "Interactive chart";
      const title = (validated.data.title ?? defaultTitle).slice(0, 120);
      return {
        mimeType: CHART_ARTIFACT_MIME_TYPE,
        title,
        content: rawJson,
        prose,
      };
    } catch {
      return null;
    }
  }

  let content: string | undefined;
  let prose = "";

  const fenced = trimmed.match(/```(html|svg|xml)?[^\n]*\r?\n([\s\S]*?)```/i);
  if (fenced && (/^(?:html|svg)$/i.test(fenced[1] ?? "") || HTML_START.test(fenced[2]!.trim()))) {
    content = fenced[2]!.trim();
    prose = `${trimmed.slice(0, fenced.index)}${trimmed.slice(fenced.index! + fenced[0].length)}`.trim();
  } else if (HTML_START.test(trimmed)) {
    content = trimmed;
  } else {
    const start = trimmed.search(/<!doctype\s+html|<html[\s>]|<svg[\s>]/i);
    if (start > 0) {
      content = trimmed.slice(start).trim();
      prose = trimmed.slice(0, start).trim();
    }
  }

  if (!content || !/<[a-z][\s\S]*>/i.test(content)) {
    return null;
  }
  const mimeType: ParsedArtifact["mimeType"] = /^(?:<\?xml[^>]*>\s*)?<svg[\s>]/i.test(content)
    ? "image/svg+xml"
    : "text/html";
  return { mimeType, title: extractTitle(content, mimeType), content, prose };
}
