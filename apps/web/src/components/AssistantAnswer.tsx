import { useMemo, useState } from "react";
import type {
  MemoryBucket,
  MemoryCitation,
  RouteDecision,
  SourceRecord,
  TokenUsage,
  ToolApprovalDecision,
  TurnError,
  TurnStage,
  TurnStatus,
} from "@anvil/protocol";
import { code } from "@streamdown/code";
import { math } from "@streamdown/math";
import {
  Brain,
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  GitBranch,
  ShieldAlert,
  Split,
} from "lucide-react";
import { Streamdown, type Components } from "streamdown";
import type { BranchInfo } from "../state/dag.ts";
import { ArtifactCard } from "./ArtifactCard.tsx";
import type { DisplayArtifact } from "./artifact-document.ts";
import { linkifyValidCitations, parseCitationTitle } from "./citations.ts";
import { SourcesDrawer } from "./SourcesDrawer.tsx";
import { WorkTimeline } from "./WorkTimeline.tsx";

const STREAMDOWN_PLUGINS = { code, math };

const MEMORY_BUCKET_BADGE: Record<MemoryBucket, string> = {
  SAVED_MEMORY: "Saved",
  GENERAL_MEMORY: "Memory",
  PAST_CONVERSATION: "Past chat",
  CUSTOM_INSTRUCTIONS: "Profile",
};

export interface PendingToolApproval {
  approvalId: string;
  itemId: string;
  server: string;
  toolName: string;
  argsPreview: string;
  reason: string;
}

export interface AssistantAnswerProps {
  turnId: string;
  text: string;
  reasoningText: string;
  toolOutputText?: string;
  pendingApprovals?: readonly PendingToolApproval[];
  resolvingApprovalIds?: ReadonlySet<string>;
  artifacts?: readonly DisplayArtifact[];
  sources?: readonly SourceRecord[];
  memoryCitations?: readonly MemoryCitation[];
  stage?: TurnStage | null;
  route?: RouteDecision | null;
  status: TurnStatus;
  usage?: TokenUsage | null;
  error?: TurnError | null;
  branchInfo?: BranchInfo;
  isStreaming: boolean;
  onResolveApproval?: (approvalId: string, decision: ToolApprovalDecision) => void;
  onInspectMemory?: (memoryId: string, turnId: string) => void;
  onSelectBranch?: (siblingTurnId: string) => void;
  onBranchFromHere?: (turnId: string) => void;
  onForkThread?: (turnId: string) => void;
}

export function AssistantAnswer({
  turnId,
  text,
  reasoningText,
  toolOutputText,
  pendingApprovals = [],
  resolvingApprovalIds,
  artifacts = [],
  sources = [],
  memoryCitations = [],
  stage,
  route,
  status,
  usage,
  error,
  branchInfo,
  isStreaming,
  onResolveApproval,
  onInspectMemory,
  onSelectBranch,
  onBranchFromHere,
  onForkThread,
}: AssistantAnswerProps) {
  const [copied, setCopied] = useState(false);
  const [sourcesOpen, setSourcesOpen] = useState(false);
  const [highlightedSourceId, setHighlightedSourceId] = useState<number | null>(
    null,
  );

  const sourceById = useMemo(
    () => new Map(sources.map((src) => [src.id, src])),
    [sources],
  );

  const renderedMarkdown = useMemo(
    () => linkifyValidCitations(text, sources),
    [text, sources],
  );

  const streamdownComponents = useMemo<Components>(
    () => ({
      a: ({ href, title, children, ...rest }) => {
        const citeId = parseCitationTitle(title);
        if (citeId !== null) {
          const src = sourceById.get(citeId);
          return (
            <a
              href={src?.url ?? href}
              target="_blank"
              rel="noopener noreferrer"
              title={src ? `[${src.id}] ${src.title} (${src.domain})` : `[${citeId}]`}
              onClick={() => {
                setSourcesOpen(true);
                setHighlightedSourceId(citeId);
              }}
              className="mx-0.5 inline-flex -translate-y-0.5 items-center rounded bg-amber-500/15 px-1 py-0.25 align-baseline font-mono text-[10px] font-semibold leading-none text-amber-500 no-underline transition-colors hover:bg-amber-500/25"
            >
              {citeId}
            </a>
          );
        }
        return (
          <a
            href={href}
            title={title}
            target="_blank"
            rel="noopener noreferrer"
            {...rest}
          >
            {children}
          </a>
        );
      },
    }),
    [sourceById],
  );

  const handleCopy = async () => {
    try {
      await navigator.clipboard.writeText(text);
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    } catch {
      // clipboard unavailable
    }
  };

  return (
    <div
      className="group/answer w-full"
      data-streaming={isStreaming ? "true" : "false"}
      data-turn-id={turnId}
    >
      <WorkTimeline
        reasoningText={reasoningText}
        toolOutputText={toolOutputText}
        stage={stage}
        route={route}
        isStreaming={isStreaming}
      />

      {pendingApprovals.length > 0 && (
        <div className="mb-3 space-y-2.5">
          {pendingApprovals.map((approval) => {
            const busy = resolvingApprovalIds?.has(approval.approvalId) ?? false;
            return (
              <div
                key={approval.approvalId}
                role="region"
                aria-label={`Tool approval required for ${approval.server} ${approval.toolName}`}
                className="rounded-xl border border-amber-500/50 bg-amber-500/10 p-3.5 shadow-sm"
              >
                <div className="flex items-start gap-2.5">
                  <ShieldAlert className="mt-0.5 h-4 w-4 shrink-0 text-amber-500" />
                  <div className="min-w-0 flex-1 space-y-2">
                    <div className="flex flex-wrap items-center gap-2 text-xs">
                      <span className="font-semibold text-foreground">
                        Approval required
                      </span>
                      <span className="rounded bg-amber-500/20 px-1.5 py-0.5 font-mono text-[11px] font-medium text-amber-500">
                        {approval.server}
                      </span>
                      <code className="rounded bg-muted px-1.5 py-0.5 font-mono text-[11px] text-foreground">
                        {approval.toolName}
                      </code>
                    </div>
                    <p className="text-xs text-muted-foreground">
                      {approval.reason}
                    </p>
                    <pre className="max-h-36 overflow-auto rounded-lg border border-border/70 bg-background/80 p-2 font-mono text-[11px] text-foreground/90 whitespace-pre-wrap break-all">
                      {approval.argsPreview}
                    </pre>
                    <div className="flex flex-wrap items-center gap-2 pt-0.5">
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          onResolveApproval?.(approval.approvalId, "approve")
                        }
                        className="rounded-lg bg-emerald-600 px-3 py-1.5 text-xs font-semibold text-white transition-colors hover:bg-emerald-500 disabled:opacity-50"
                      >
                        Approve
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          onResolveApproval?.(
                            approval.approvalId,
                            "always_allow_session",
                          )
                        }
                        className="rounded-lg border border-border bg-card px-3 py-1.5 text-xs font-medium text-foreground transition-colors hover:bg-accent disabled:opacity-50"
                      >
                        Always allow in thread
                      </button>
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          onResolveApproval?.(approval.approvalId, "deny")
                        }
                        className="rounded-lg border border-destructive/40 bg-destructive/15 px-3 py-1.5 text-xs font-medium text-destructive transition-colors hover:bg-destructive/25 disabled:opacity-50"
                      >
                        Deny
                      </button>
                    </div>
                  </div>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {text.length > 0 ? (
        <div className="anvil-prose">
          <Streamdown
            mode={isStreaming ? "streaming" : "static"}
            isAnimating={isStreaming}
            animated={false}
            parseIncompleteMarkdown={true}
            plugins={STREAMDOWN_PLUGINS}
            components={streamdownComponents}
            shikiTheme={["github-light", "github-dark"]}
            controls={true}
          >
            {renderedMarkdown}
          </Streamdown>
        </div>
      ) : isStreaming && artifacts.length === 0 ? (
        <div className="flex items-center gap-1.5 py-1 text-sm text-muted-foreground">
          <span className="inline-block h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground/60 [animation-delay:-0.2s]" />
          <span className="inline-block h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground/60 [animation-delay:-0.1s]" />
          <span className="inline-block h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground/60" />
        </div>
      ) : null}

      {artifacts.map((artifact) => (
        <ArtifactCard key={artifact.id} artifact={artifact} />
      ))}

      <SourcesDrawer
        sources={sources}
        open={sourcesOpen}
        highlightedSourceId={highlightedSourceId}
        onToggle={() => setSourcesOpen((prev) => !prev)}
      />

      {memoryCitations.length > 0 && (
        <div className="mt-2.5 flex flex-wrap items-center gap-1.5">
          <span className="inline-flex items-center gap-1 text-[11px] font-medium text-muted-foreground">
            <Brain className="h-3 w-3 text-amber-500" />
            Memory applied:
          </span>
          {memoryCitations.map((citation) => (
            <button
              key={`${citation.memoryId}-${citation.bucket}`}
              type="button"
              onClick={() => onInspectMemory?.(citation.memoryId, turnId)}
              title={`${citation.bucket}: ${citation.summary}`}
              className="inline-flex max-w-[260px] items-center gap-1.5 rounded-full border border-border/80 bg-card/75 px-2 py-0.5 text-[11px] text-foreground/85 transition-colors hover:border-amber-500/50 hover:bg-accent"
            >
              <span className="shrink-0 rounded bg-amber-500/15 px-1 py-0.25 text-[9px] font-semibold uppercase tracking-wide text-amber-500">
                {MEMORY_BUCKET_BADGE[citation.bucket]}
              </span>
              <span className="truncate">{citation.summary}</span>
            </button>
          ))}
        </div>
      )}

      {status === "interrupted" && !isStreaming && (
        <div className="mt-2.5 inline-flex items-center rounded-md border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-xs text-amber-500">
          Response interrupted
        </div>
      )}

      {error && (
        <div className="mt-3 rounded-xl border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive">
          <span className="font-semibold">{error.code}:</span> {error.message}
        </div>
      )}

      {!isStreaming && (
        <div className="mt-3 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground opacity-80 transition-opacity group-hover/answer:opacity-100">
          {branchInfo && branchInfo.count > 1 && onSelectBranch && (
            <div className="mr-1 inline-flex items-center gap-0.5 rounded-lg border border-border bg-card px-1 py-0.5 text-foreground">
              <button
                type="button"
                disabled={branchInfo.index <= 0}
                onClick={() =>
                  onSelectBranch(branchInfo.siblingTurnIds[branchInfo.index - 1]!)
                }
                className="rounded p-0.5 transition-colors hover:bg-accent disabled:opacity-30"
                title="Previous branch"
              >
                <ChevronLeft className="h-3.5 w-3.5" />
              </button>
              <span className="px-1.5 font-mono text-[11px]">
                {branchInfo.index + 1} / {branchInfo.count}
              </span>
              <button
                type="button"
                disabled={branchInfo.index >= branchInfo.count - 1}
                onClick={() =>
                  onSelectBranch(branchInfo.siblingTurnIds[branchInfo.index + 1]!)
                }
                className="rounded p-0.5 transition-colors hover:bg-accent disabled:opacity-30"
                title="Next branch"
              >
                <ChevronRight className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          {text.length > 0 && (
            <button
              type="button"
              onClick={handleCopy}
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 transition-colors hover:bg-accent hover:text-foreground"
            >
              {copied ? (
                <Check className="h-3.5 w-3.5 text-emerald-500" />
              ) : (
                <Copy className="h-3.5 w-3.5" />
              )}
              <span>{copied ? "Copied" : "Copy"}</span>
            </button>
          )}

          {onBranchFromHere && (
            <button
              type="button"
              onClick={() => onBranchFromHere(turnId)}
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 transition-colors hover:bg-accent hover:text-foreground"
              title="Send an alternate follow-up from this turn"
            >
              <GitBranch className="h-3.5 w-3.5" />
              <span>Branch</span>
            </button>
          )}

          {onForkThread && (
            <button
              type="button"
              onClick={() => onForkThread(turnId)}
              className="inline-flex items-center gap-1 rounded-lg px-2 py-1 transition-colors hover:bg-accent hover:text-foreground"
              title="Fork into a new thread from this turn"
            >
              <Split className="h-3.5 w-3.5" />
              <span>Fork</span>
            </button>
          )}

          {usage && (
            <span className="ml-auto font-mono text-[11px] text-muted-foreground/70">
              {usage.inputTokens.toLocaleString()} in ·{" "}
              {usage.outputTokens.toLocaleString()} out
              {usage.reasoningTokens
                ? ` · ${usage.reasoningTokens.toLocaleString()} reasoning`
                : ""}
            </span>
          )}
        </div>
      )}
    </div>
  );
}
