import { useEffect, useMemo, useRef, useState } from "react";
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
  MoreHorizontal,
  RotateCcw,
  ShieldAlert,
  Split,
  Sparkles,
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
  onCompare?: () => void;
  onRetry?: () => void;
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
  onCompare,
  onRetry,
}: AssistantAnswerProps) {
  const [copied, setCopied] = useState(false);
  const [sourcesOpen, setSourcesOpen] = useState(false);
  const [highlightedSourceId, setHighlightedSourceId] = useState<number | null>(
    null,
  );
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuOpen) {
      return;
    }
    const onPointerDown = (event: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [menuOpen]);

  const sourceById = useMemo(
    () => new Map(sources.map((source) => [source.id, source])),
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
          const source = sourceById.get(citeId);
          return (
            <a
              href={source?.url ?? href}
              target="_blank"
              rel="noopener noreferrer"
              title={
                source
                  ? `[${source.id}] ${source.title} (${source.domain})`
                  : `[${citeId}]`
              }
              aria-label={
                source
                  ? `Source ${source.id}: ${source.title}`
                  : `Source ${citeId}`
              }
              onClick={() => {
                setSourcesOpen(true);
                setHighlightedSourceId(citeId);
              }}
              className="mx-0.5 inline-flex -translate-y-0.5 items-center rounded bg-amber-500/15 px-1 py-0.25 align-baseline font-mono text-[11px] font-semibold leading-none text-amber-500 no-underline transition-colors hover:bg-amber-500/25"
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
      setTimeout(() => setCopied(false), 1800);
    } catch {
      // Clipboard access can be denied; leave the button silent.
    }
  };

  const hasMenuActions = Boolean(
    onBranchFromHere || onForkThread || onCompare || usage,
  );

  return (
    <div
      className="group/answer w-full"
      data-streaming={isStreaming ? "true" : "false"}
      data-turn-id={turnId}
      aria-busy={isStreaming}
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
                    <pre className="max-h-36 overflow-auto whitespace-pre-wrap break-all rounded-lg border border-border/70 bg-background/80 p-2 font-mono text-[11px] text-foreground/90">
                      {approval.argsPreview}
                    </pre>
                    <div className="flex flex-wrap items-center gap-2 pt-0.5">
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() =>
                          onResolveApproval?.(approval.approvalId, "approve")
                        }
                        className="rounded-lg bg-emerald-700 px-3 py-1.5 text-xs font-semibold text-white transition-colors hover:bg-emerald-600 disabled:opacity-50 dark:bg-emerald-500 dark:text-zinc-950 dark:hover:bg-emerald-400"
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
        <div
          role="status"
          aria-label="Anvil is writing"
          className="flex items-center gap-1.5 py-1 text-sm text-muted-foreground"
        >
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
              aria-label={`Open memory inspector for ${citation.summary}`}
              className="inline-flex max-w-[280px] items-center gap-1.5 rounded-full border border-border/80 bg-card/75 px-2 py-0.5 text-[11px] text-foreground/85 transition-colors hover:border-amber-500/50 hover:bg-accent"
            >
              <span className="shrink-0 rounded bg-amber-500/15 px-1 py-0.25 text-[10px] font-semibold uppercase tracking-wide text-amber-500">
                {MEMORY_BUCKET_BADGE[citation.bucket]}
              </span>
              <span className="truncate">{citation.summary}</span>
            </button>
          ))}
        </div>
      )}

      {status === "interrupted" && !isStreaming && (
        <div className="mt-2.5 flex flex-wrap items-center gap-2 rounded-lg border border-amber-500/30 bg-amber-500/10 px-2.5 py-1.5 text-xs text-amber-500">
          <span>Response stopped before it finished.</span>
          {onRetry && (
            <button
              type="button"
              onClick={onRetry}
              className="inline-flex items-center gap-1 rounded-md px-1.5 py-0.5 font-medium text-foreground transition-colors hover:bg-amber-500/15"
            >
              <RotateCcw className="h-3 w-3" />
              Try again
            </button>
          )}
        </div>
      )}

      {error && !isStreaming && (
        <div
          role="alert"
          className="mt-3 flex flex-wrap items-start justify-between gap-2 rounded-xl border border-destructive/30 bg-destructive/10 px-3.5 py-2.5 text-xs text-destructive"
        >
          <div className="min-w-0">
            <span className="font-semibold">Response failed.</span>{" "}
            <span className="break-words">{error.message}</span>
          </div>
          {onRetry && (
            <button
              type="button"
              onClick={onRetry}
              className="inline-flex shrink-0 items-center gap-1 rounded-md border border-destructive/35 px-2 py-1 font-medium text-destructive transition-colors hover:bg-destructive/15"
            >
              <RotateCcw className="h-3 w-3" />
              Try again
            </button>
          )}
        </div>
      )}

      {!isStreaming && (
        <div className="mt-3 flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
          {branchInfo && branchInfo.count > 1 && onSelectBranch && (
            <div
              role="group"
              aria-label={`Branch ${branchInfo.index + 1} of ${branchInfo.count}`}
              className="mr-1 inline-flex items-center gap-0.5 rounded-lg border border-border bg-card px-1 py-0.5 text-foreground"
            >
              <button
                type="button"
                disabled={branchInfo.index <= 0}
                onClick={() =>
                  onSelectBranch(branchInfo.siblingTurnIds[branchInfo.index - 1]!)
                }
                className="rounded p-0.5 transition-colors hover:bg-accent disabled:opacity-30"
                aria-label="Previous branch"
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
                aria-label="Next branch"
                title="Next branch"
              >
                <ChevronRight className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          {text.length > 0 && (
            <button
              type="button"
              onClick={() => void handleCopy()}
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
          <span className="sr-only" aria-live="polite">
            {copied ? "Answer copied to clipboard" : ""}
          </span>

          {hasMenuActions && (
            <div className="relative" ref={menuRef}>
              <button
                type="button"
                onClick={() => setMenuOpen((prev) => !prev)}
                aria-haspopup="menu"
                aria-expanded={menuOpen}
                aria-label="More answer actions"
                className="inline-flex items-center gap-1 rounded-lg px-2 py-1 transition-colors hover:bg-accent hover:text-foreground"
              >
                <MoreHorizontal className="h-3.5 w-3.5" />
                <span>More</span>
              </button>

              {menuOpen && (
                <div
                  role="menu"
                  aria-label="Answer actions"
                  className="absolute bottom-full left-0 z-20 mb-1.5 w-64 rounded-xl border border-border bg-popover p-1 shadow-[var(--shadow-popover)]"
                >
                  {onBranchFromHere && (
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onBranchFromHere(turnId);
                      }}
                      className="flex w-full items-start gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-accent"
                    >
                      <GitBranch className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                      <span>
                        <span className="block text-xs font-medium text-foreground">
                          Branch from here
                        </span>
                        <span className="mt-0.5 block text-[11px] leading-snug text-muted-foreground">
                          Ask a different follow-up. Original replies stay
                          available under the branch counter.
                        </span>
                      </span>
                    </button>
                  )}
                  {onForkThread && (
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onForkThread(turnId);
                      }}
                      className="flex w-full items-start gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-accent"
                    >
                      <Split className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                      <span>
                        <span className="block text-xs font-medium text-foreground">
                          Fork as a new chat
                        </span>
                        <span className="mt-0.5 block text-[11px] leading-snug text-muted-foreground">
                          Copy this conversation up to here into a separate
                          chat, leaving this one untouched.
                        </span>
                      </span>
                    </button>
                  )}
                  {onCompare && (
                    <button
                      type="button"
                      role="menuitem"
                      onClick={() => {
                        setMenuOpen(false);
                        onCompare();
                      }}
                      className="flex w-full items-start gap-2 rounded-lg px-2.5 py-2 text-left transition-colors hover:bg-accent"
                    >
                      <Sparkles className="mt-0.5 h-3.5 w-3.5 shrink-0 text-muted-foreground" />
                      <span>
                        <span className="block text-xs font-medium text-foreground">
                          Compare with another model
                        </span>
                        <span className="mt-0.5 block text-[11px] leading-snug text-muted-foreground">
                          Run the same prompt on a second model side by side.
                        </span>
                      </span>
                    </button>
                  )}
                  {usage && (
                    <div className="mt-1 border-t border-border/70 px-2.5 py-2 font-mono text-[11px] text-muted-foreground">
                      {usage.inputTokens.toLocaleString()} in ·{" "}
                      {usage.outputTokens.toLocaleString()} out
                      {usage.reasoningTokens
                        ? ` · ${usage.reasoningTokens.toLocaleString()} reasoning`
                        : ""}
                    </div>
                  )}
                </div>
              )}
            </div>
          )}
        </div>
      )}
    </div>
  );
}
