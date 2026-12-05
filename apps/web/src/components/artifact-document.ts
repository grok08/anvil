export interface DisplayArtifact {
  id: string;
  mimeType: string;
  title: string;
  content: string;
}

export const ARTIFACT_CSP = [
  "default-src 'none'",
  "script-src 'unsafe-inline'",
  "style-src 'unsafe-inline'",
  "img-src data: blob:",
  "font-src data:",
  "media-src data: blob:",
  "connect-src 'none'",
  "frame-src 'none'",
  "worker-src 'none'",
  "object-src 'none'",
  "base-uri 'none'",
  "form-action 'none'",
].join("; ");

const CSP_META = `<meta http-equiv="Content-Security-Policy" content="${ARTIFACT_CSP}">`;
const HEAD_EXTRAS = `<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">`;

function wrapFragment(body: string, extraStyle = ""): string {
  return `<!doctype html><html><head>${CSP_META}${HEAD_EXTRAS}${extraStyle}</head><body>${body}</body></html>`;
}

/**
 * Builds the iframe srcdoc for an artifact. The CSP <meta> must be the first
 * element in <head> so it governs every script/style that follows; full documents
 * keep their own structure and only fragments/SVGs get wrapped.
 */
export function buildArtifactSrcDoc(artifact: Pick<DisplayArtifact, "content" | "mimeType">): string {
  const content = artifact.content.trim();
  if (artifact.mimeType === "image/svg+xml") {
    const svg = content.replace(/^<\?xml[^>]*>\s*/i, "");
    return wrapFragment(
      svg,
      "<style>html,body{margin:0;display:grid;place-items:center;min-height:100%}svg{max-width:100%;height:auto}</style>",
    );
  }

  const head = /<head(?:\s[^>]*)?>/i.exec(content);
  if (head) {
    const before = content.slice(0, head.index);
    // Anything executable ahead of <head> would escape the policy, so put the CSP first instead.
    if (!/<(?:script|link|style|iframe|object|embed|meta)\b/i.test(before)) {
      const insertAt = head.index + head[0].length;
      return `${content.slice(0, insertAt)}${CSP_META}${content.slice(insertAt)}`;
    }
  }

  const html = /<html(?:\s[^>]*)?>/i.exec(content);
  if (html && !/<(?:script|link|style|iframe|object|embed|meta)\b/i.test(content.slice(0, html.index))) {
    const insertAt = html.index + html[0].length;
    return `${content.slice(0, insertAt)}<head>${CSP_META}</head>${content.slice(insertAt)}`;
  }

  if (/^<!doctype\s+html[^>]*>/i.test(content) || head || html) {
    // Malformed document with markup before <html>/<head>: a leading <meta> implicitly opens <head>.
    const doctype = /^<!doctype\s+html[^>]*>/i.exec(content)?.[0] ?? "<!doctype html>";
    const rest = content.replace(/^<!doctype\s+html[^>]*>/i, "");
    return `${doctype}${CSP_META}${rest}`;
  }

  return wrapFragment(content);
}
