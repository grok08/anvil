import { useMemo, useState } from "react";
import { Check, Copy, Download } from "lucide-react";
import { buildArtifactSrcDoc, type DisplayArtifact } from "./artifact-document.ts";

export function ArtifactCard({ artifact }: { artifact: DisplayArtifact }) {
  const [copied, setCopied] = useState(false);
  const srcDoc = useMemo(() => buildArtifactSrcDoc(artifact), [artifact]);
  const extension = artifact.mimeType === "image/svg+xml" ? "svg" : "html";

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
    <section className="my-3 overflow-hidden rounded-xl border border-border bg-card">
      <header className="flex items-center justify-between gap-2 border-b border-border px-3 py-1.5">
        <span className="truncate text-xs font-medium text-foreground">{artifact.title}</span>
        <div className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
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
      <iframe
        title={artifact.title}
        sandbox="allow-scripts"
        referrerPolicy="no-referrer"
        srcDoc={srcDoc}
        className="block h-[440px] w-full border-0 bg-white"
      />
    </section>
  );
}
