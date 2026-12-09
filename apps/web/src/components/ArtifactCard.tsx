import { useMemo, useRef, useState } from "react";
import { CHART_ARTIFACT_MIME_TYPE } from "@anvil/protocol";
import { Check, Copy, Download } from "lucide-react";
import { buildArtifactSrcDoc, type DisplayArtifact } from "./artifact-document.ts";
import { ChartArtifactView } from "./ChartArtifactView.tsx";

export function ArtifactCard({ artifact }: { artifact: DisplayArtifact }) {
  const [copied, setCopied] = useState(false);
  const [showSource, setShowSource] = useState(false);
  const container = useRef<HTMLElement>(null);
  const isChart = artifact.mimeType === CHART_ARTIFACT_MIME_TYPE;
  const srcDoc = useMemo(
    () => (isChart ? "" : buildArtifactSrcDoc(artifact)),
    [artifact, isChart],
  );
  const extension =
    artifact.mimeType === "image/svg+xml"
      ? "svg"
      : isChart
        ? "json"
        : "html";

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(artifact.content);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      // clipboard unavailable
    }
  };

  const handleExport = () => {
    const url = URL.createObjectURL(new Blob([artifact.content], { type: artifact.mimeType }));
    const anchor = document.createElement("a");
    anchor.href = url;
    anchor.download = `${artifact.title.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "artifact"}.${extension}`;
    anchor.click();
    setTimeout(() => URL.revokeObjectURL(url), 0);
  };

  return (
    <section ref={container} className="my-3 flex flex-col overflow-hidden rounded-xl border border-border bg-card fullscreen:rounded-none">
      <header className="flex items-center justify-between gap-2 border-b border-border px-3 py-1.5">
        <span className="truncate text-xs font-medium text-foreground">{artifact.title}</span>
        <div className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
          <button type="button" aria-pressed={showSource} onClick={() => setShowSource((value) => !value)}
            className="rounded-md px-2 py-1 hover:bg-accent hover:text-foreground">
            {showSource ? "Preview" : "Source"}
          </button>
          <button type="button" onClick={() => {
            if (document.fullscreenElement === container.current) {
              void document.exitFullscreen();
            } else {
              void container.current?.requestFullscreen()?.catch(() => {});
            }
          }} className="rounded-md px-2 py-1 hover:bg-accent hover:text-foreground">
            Full screen
          </button>
          <button
            type="button"
            onClick={handleCopy}
            className="inline-flex items-center gap-1 rounded-md px-2 py-1 transition-colors hover:bg-accent hover:text-foreground"
          >
            {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
            {copied ? "Copied" : "Copy source"}
          </button>
          <button
            type="button"
            onClick={handleExport}
            className="inline-flex items-center gap-1 rounded-md px-2 py-1 transition-colors hover:bg-accent hover:text-foreground"
          >
            <Download className="h-3.5 w-3.5" />
            Export .{extension}
          </button>
        </div>
      </header>
      {showSource ? (
        <pre className="h-[440px] flex-1 overflow-auto p-4 text-xs"><code>{artifact.content}</code></pre>
      ) : isChart ? (
        <ChartArtifactView content={artifact.content} title={artifact.title} />
      ) : (
        <iframe
          title={artifact.title}
          sandbox="allow-scripts"
          referrerPolicy="no-referrer"
          srcDoc={srcDoc}
          className="block min-h-[440px] w-full flex-1 border-0 bg-white"
        />
      )}
    </section>
  );
}
