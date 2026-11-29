import { useState } from "react";
import type {
  RouteDecision,
  TokenUsage,
  TurnError,
  TurnStage,
  TurnStatus,
} from "@anvil/protocol";
import { code } from "@streamdown/code";
import { math } from "@streamdown/math";
import {
  Check,
  ChevronLeft,
  ChevronRight,
  Copy,
  GitBranch,
  Split,
} from "lucide-react";
import { Streamdown } from "streamdown";
import type { BranchInfo } from "../state/dag.ts";
import { WorkTimeline } from "./WorkTimeline.tsx";

const STREAMDOWN_PLUGINS = { code, math };

export interface AssistantAnswerProps {
  turnId: string;
  text: string;
  reasoningText: string;
  toolOutputText?: string;
  stage?: TurnStage | null;
  route?: RouteDecision | null;
  status: TurnStatus;
  usage?: TokenUsage | null;
  error?: TurnError | null;
  branchInfo?: BranchInfo;
  isStreaming: boolean;
  onSelectBranch?: (siblingTurnId: string) => void;
  onBranchFromHere?: (turnId: string) => void;
  onForkThread?: (turnId: string) => void;
}

export function AssistantAnswer({
  turnId,
  text,
  reasoningText,
  toolOutputText,
  stage,
  route,
  status,
  usage,
  error,
  branchInfo,
  isStreaming,
  onSelectBranch,
  onBranchFromHere,
  onForkThread,
}: AssistantAnswerProps) {
  const [copied, setCopied] = useState(false);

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

      {text.length > 0 ? (
        <div className="anvil-prose">
          <Streamdown
            mode={isStreaming ? "streaming" : "static"}
            isAnimating={isStreaming}
            animated={false}
            parseIncompleteMarkdown={true}
            plugins={STREAMDOWN_PLUGINS}
            shikiTheme={["github-light", "github-dark"]}
            controls={true}
          >
            {text}
          </Streamdown>
        </div>
      ) : isStreaming ? (
        <div className="flex items-center gap-1.5 py-1 text-sm text-muted-foreground">
          <span className="inline-block h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground/60 [animation-delay:-0.2s]" />
          <span className="inline-block h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground/60 [animation-delay:-0.1s]" />
          <span className="inline-block h-1.5 w-1.5 animate-bounce rounded-full bg-muted-foreground/60" />
        </div>
      ) : null}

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
