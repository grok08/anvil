import type { SourceRecord } from "@anvil/protocol";
import { ChevronDown, ChevronRight, ExternalLink, Globe } from "lucide-react";

export interface SourcesDrawerProps {
  sources: readonly SourceRecord[];
  open: boolean;
  highlightedSourceId: number | null;
  onToggle: () => void;
}

export function SourcesDrawer({
  sources,
  open,
  highlightedSourceId,
  onToggle,
}: SourcesDrawerProps) {
  if (sources.length === 0) {
    return null;
  }

  const uniqueDomains = Array.from(new Set(sources.map((s) => s.domain))).slice(
    0,
    3,
  );

  return (
    <div className="mt-3">
      <button
        type="button"
        onClick={onToggle}
        className="inline-flex items-center gap-2 rounded-lg border border-border bg-card/70 px-2.5 py-1 text-xs text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
      >
        <Globe className="h-3.5 w-3.5 text-amber-500" />
        <span className="font-medium text-foreground">
          Sources ({sources.length})
        </span>
        <span className="hidden items-center gap-1 sm:inline-flex">
          {uniqueDomains.map((domain) => (
            <span
              key={domain}
              className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
            >
              {domain}
            </span>
          ))}
        </span>
        {open ? (
          <ChevronDown className="h-3.5 w-3.5 opacity-70" />
        ) : (
          <ChevronRight className="h-3.5 w-3.5 opacity-70" />
        )}
      </button>

      {open && (
        <div className="mt-2 grid gap-2 sm:grid-cols-2">
          {sources.map((source) => {
            const highlighted = highlightedSourceId === source.id;
            return (
              <a
                key={source.id}
                href={source.url}
                target="_blank"
                rel="noopener noreferrer"
                className={`group flex flex-col gap-1 rounded-xl border p-2.5 text-left transition-colors ${
                  highlighted
                    ? "border-amber-500/70 bg-amber-500/10"
                    : "border-border bg-card/60 hover:border-muted-foreground/40 hover:bg-card"
                }`}
              >
                <div className="flex items-start justify-between gap-2">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span className="inline-flex h-4 min-w-4 shrink-0 items-center justify-center rounded bg-amber-500/15 px-1 font-mono text-[10px] font-semibold text-amber-500">
                      {source.id}
                    </span>
                    <span className="truncate text-xs font-medium text-foreground group-hover:underline">
                      {source.title}
                    </span>
                  </div>
                  <ExternalLink className="h-3 w-3 shrink-0 text-muted-foreground/70 group-hover:text-foreground" />
                </div>
                <div className="flex items-center gap-2 font-mono text-[10px] text-muted-foreground">
                  <span className="truncate">{source.domain}</span>
                  {source.publishedAt && (
                    <span className="shrink-0">· {source.publishedAt.slice(0, 10)}</span>
                  )}
                </div>
                {source.snippet && (
                  <p className="line-clamp-2 text-[11px] leading-snug text-muted-foreground">
                    {source.snippet}
                  </p>
                )}
              </a>
            );
          })}
        </div>
      )}
    </div>
  );
}
