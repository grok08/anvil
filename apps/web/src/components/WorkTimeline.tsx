import { useEffect, useState } from "react";
import type { RouteDecision, TurnStage } from "@anvil/protocol";
import { ChevronDown, ChevronRight, Terminal } from "lucide-react";

export interface WorkTimelineProps {
  reasoningText: string;
  toolOutputText?: string;
  stage?: TurnStage | null;
  route?: RouteDecision | null;
  isStreaming: boolean;
}

const STAGE_LABELS: Record<TurnStage, string> = {
  routing: "Routing query",
  curating_memory: "Curating context",
  searching: "Searching sources",
  reading_sources: "Reading sources",
  running_code: "Running code",
  drafting: "Thinking",
  verifying: "Verifying answer",
};

export function WorkTimeline({
  reasoningText,
  toolOutputText,
  stage,
  route,
  isStreaming,
}: WorkTimelineProps) {
  const hasReasoning = reasoningText.trim().length > 0;
  const hasTools = (toolOutputText?.trim().length ?? 0) > 0;
  const hasContent = hasReasoning || hasTools;

  const [expanded, setExpanded] = useState(false);

  useEffect(() => {
    if (!isStreaming) {
      setExpanded(false);
    }
  }, [isStreaming]);

  if (!hasContent && !isStreaming) {
    return null;
  }

  const label = isStreaming
    ? hasReasoning
      ? "Thinking..."
      : stage
        ? `${STAGE_LABELS[stage]}...`
        : "Thinking..."
    : hasReasoning
      ? "Thought process"
      : "Work details";

  const skillName = route?.candidateSkillNames[0];

  return (
    <div className="mb-3">
      <button
        type="button"
        onClick={() => hasContent && setExpanded((prev) => !prev)}
        aria-expanded={hasContent ? expanded : undefined}
        className={`group inline-flex items-center gap-2 rounded-lg py-1 text-xs transition-colors ${
          hasContent
            ? "cursor-pointer text-muted-foreground hover:text-foreground"
            : "cursor-default text-muted-foreground"
        }`}
      >
        <span
          className={`h-2 w-2 rounded-full ${
            isStreaming
              ? "animate-pulse bg-amber-500 shadow-[0_0_8px_rgba(245,158,11,0.7)]"
              : "bg-muted-foreground/45"
          }`}
        />
        <span className="font-medium">{label}</span>

        {skillName && (
          <span className="rounded-md bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
            {skillName}
          </span>
        )}

        {route && (
          <span className="text-[11px] text-muted-foreground/70">
            {route.effort}
          </span>
        )}

        {hasContent &&
          (expanded ? (
            <ChevronDown className="h-3.5 w-3.5 opacity-60 transition-opacity group-hover:opacity-100" />
          ) : (
            <ChevronRight className="h-3.5 w-3.5 opacity-60 transition-opacity group-hover:opacity-100" />
          ))}
      </button>

      {expanded && hasContent && (
        <div className="mt-2 space-y-2.5 border-l-2 border-border pl-3.5">
          {hasReasoning && (
            <div className="max-h-72 overflow-y-auto whitespace-pre-wrap text-xs leading-relaxed text-muted-foreground">
              {reasoningText}
            </div>
          )}
          {hasTools && (
            <div className="rounded-lg border border-border bg-muted/60 p-2.5 font-mono text-[11px] text-foreground/85">
              <div className="mb-1 flex items-center gap-1.5 text-[10px] uppercase tracking-wider text-muted-foreground">
                <Terminal className="h-3 w-3" />
                Tool output
              </div>
              <pre className="overflow-x-auto whitespace-pre-wrap">
                {toolOutputText}
              </pre>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
