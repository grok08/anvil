import { useEffect, useMemo, useRef, useState } from "react";
import type {
  ModelProfile,
  RouteDecision,
  SourceRecord,
  ThreadSnapshot,
  TokenUsage,
  TurnError,
  TurnRecord,
  TurnStage,
  TurnStatus,
} from "@anvil/protocol";
import {
  fetchProviderAuth,
  getThreadSnapshot,
  interruptTurn,
  revertThread,
  streamTurn,
} from "../api/client.ts";
import { AssistantAnswer } from "./AssistantAnswer.tsx";
import type { DisplayArtifact } from "./artifact-document.ts";

interface ComparisonTurnView {
  turnId: string;
  modelId: string;
  escalated?: boolean;
  text: string;
  reasoningText: string;
  toolOutputText: string;
  artifacts: DisplayArtifact[];
  sources: SourceRecord[];
  stage: TurnStage | null;
  route: RouteDecision | null;
  status: TurnStatus;
  usage: TokenUsage | null;
  error: TurnError | null;
  latencySec: number | null;
  isStreaming: boolean;
}

function toPersistedView(turn: TurnRecord, escalated?: boolean): ComparisonTurnView {
  const latencySec = turn.completedAt
    ? (Date.parse(turn.completedAt) - Date.parse(turn.createdAt)) / 1000
    : null;
  return {
    turnId: turn.id,
    modelId: turn.modelId,
    escalated,
    text: turn.items
      .filter((item) => item.kind === "agentMessage")
      .map((item) => item.content.text)
      .join(""),
    reasoningText: turn.items
      .filter((item) => item.kind === "reasoningSummary" || item.kind === "plan")
      .map((item) => item.content.text)
      .join(""),
    toolOutputText: turn.items
      .filter(
        (item) =>
          item.kind === "toolCall" ||
          item.kind === "webSearch" ||
          item.kind === "codeExecution",
      )
      .map((item) => item.content.text)
      .join(""),
    artifacts: turn.items
      .filter((item) => item.kind === "artifact")
      .map((item) => ({
        id: item.content.artifactId ?? item.id,
        mimeType: item.content.mimeType ?? "text/html",
        title: item.content.title ?? "Artifact",
        content: item.content.text,
      })),
    sources: turn.sources,
    stage: null,
    route: turn.route,
    status: turn.status,
    usage: turn.usage,
    error: turn.error,
    latencySec,
    isStreaming: false,
  };
}

function ComparisonAnswer({ view }: { view: ComparisonTurnView }) {
  const modelLabel = view.modelId.split("/").at(-1) ?? view.modelId;
  return (
    <article className="min-w-0 rounded-lg border border-border p-4">
      <div className="mb-1 flex flex-wrap items-center gap-2">
        <h3 className="break-all text-sm font-semibold">{modelLabel}</h3>
        <span className="rounded bg-muted px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground">
          {view.modelId}
        </span>
        {view.escalated && (
          <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-medium text-amber-500">
            escalated
          </span>
        )}
        {view.isStreaming && (
          <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] font-medium text-sky-400">
            streaming
          </span>
        )}
      </div>
      <p className="mb-3 text-xs text-muted-foreground">
        {view.latencySec !== null && <span>{view.latencySec.toFixed(1)} s</span>}
        {view.usage && (
          <span>
            {view.latencySec !== null ? " · " : ""}
            {view.usage.totalTokens.toLocaleString()} tokens
            {view.usage.reasoningTokens
              ? ` (${view.usage.reasoningTokens.toLocaleString()} reasoning)`
              : ""}
          </span>
        )}
      </p>
      <AssistantAnswer
        turnId={view.turnId}
        text={view.text}
        reasoningText={view.reasoningText}
        toolOutputText={view.toolOutputText}
        artifacts={view.artifacts}
        sources={view.sources}
        stage={view.stage}
        route={view.route}
        status={view.status}
        usage={view.usage}
        error={view.error}
        isStreaming={view.isStreaming}
      />
    </article>
  );
}

export function ModelComparison({
  original,
  activeLeaf,
  models,
  verify: initialVerify = false,
  onSnapshot,
  onClose,
}: {
  original: TurnRecord;
  activeLeaf: string | null;
  models: readonly ModelProfile[];
  verify?: boolean;
  onSnapshot: (snapshot: ThreadSnapshot) => void;
  onClose: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const abortControllerRef = useRef<AbortController | null>(null);
  const liveTurnIdRef = useRef<string | null>(null);
  const [modelId, setModelId] = useState("");
  const [verify, setVerify] = useState(initialVerify);
  const [candidate, setCandidate] = useState<TurnRecord>();
  const [candidateEscalated, setCandidateEscalated] = useState(false);
  const [liveCandidate, setLiveCandidate] = useState<ComparisonTurnView | null>(null);
  const [copilot, setCopilot] = useState(false);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  const originalView = useMemo(() => toPersistedView(original), [original]);

  const abortActiveComparison = () => {
    abortControllerRef.current?.abort();
    abortControllerRef.current = null;
    if (liveTurnIdRef.current) {
      void interruptTurn(original.threadId, liveTurnIdRef.current).catch(() => {});
      liveTurnIdRef.current = null;
    }
  };

  useEffect(() => {
    dialog.current?.showModal();
    void fetchProviderAuth()
      .then((providers) =>
        setCopilot(
          providers.some(
            (entry) => entry.provider === "github-copilot" && entry.connected,
          ),
        ),
      )
      .catch(() => {});

    return () => {
      abortActiveComparison();
    };
  }, []);

  const handleClose = () => {
    abortActiveComparison();
    onClose();
  };

  async function compare() {
    if (!modelId || busy) return;
    abortActiveComparison();
    const controller = new AbortController();
    abortControllerRef.current = controller;
    liveTurnIdRef.current = null;
    const startedAt = performance.now();

    setBusy(true);
    setError("");
    setCandidate(undefined);
    setCandidateEscalated(false);
    setLiveCandidate({
      turnId: "pending",
      modelId,
      text: "",
      reasoningText: "",
      toolOutputText: "",
      artifacts: [],
      sources: [],
      stage: "routing",
      route: null,
      status: "running",
      usage: null,
      error: null,
      latencySec: null,
      isStreaming: true,
    });

    try {
      let turnId: string | undefined;
      let escalatedFlag = false;
      await streamTurn({
        threadId: original.threadId,
        parentTurnId: original.parentTurnId,
        prompt: original.userText,
        modelId,
        verify,
        readOnlyMemory: true,
        signal: controller.signal,
        onEvent: (event) => {
          turnId = event.turnId;
          liveTurnIdRef.current = event.turnId;

          switch (event.type) {
            case "turn/started":
              escalatedFlag = Boolean(event.escalatedFromModelId);
              setCandidateEscalated(escalatedFlag);
              setLiveCandidate((prev) =>
                prev
                  ? {
                      ...prev,
                      turnId: event.turnId,
                      modelId: event.resolvedModelId ?? prev.modelId,
                      escalated: escalatedFlag,
                      route: event.route,
                    }
                  : prev,
              );
              break;
            case "turn/stage":
              setLiveCandidate((prev) =>
                prev ? { ...prev, turnId: event.turnId, stage: event.stage } : prev,
              );
              break;
            case "item/reasoningSummary/delta":
              setLiveCandidate((prev) =>
                prev
                  ? { ...prev, reasoningText: prev.reasoningText + event.delta }
                  : prev,
              );
              break;
            case "item/agentMessage/delta":
              setLiveCandidate((prev) =>
                prev ? { ...prev, text: prev.text + event.delta } : prev,
              );
              break;
            case "item/agentMessage/replace":
              setLiveCandidate((prev) =>
                prev ? { ...prev, text: event.text } : prev,
              );
              break;
            case "item/toolOutput/delta":
              setLiveCandidate((prev) =>
                prev
                  ? { ...prev, toolOutputText: prev.toolOutputText + event.delta }
                  : prev,
              );
              break;
            case "item/artifact/delta":
              setLiveCandidate((prev) => {
                if (!prev) return prev;
                const existing = prev.artifacts.find((a) => a.id === event.artifactId);
                return {
                  ...prev,
                  artifacts: existing
                    ? prev.artifacts.map((a) =>
                        a.id === event.artifactId
                          ? { ...a, content: a.content + event.delta }
                          : a,
                      )
                    : [
                        ...prev.artifacts,
                        {
                          id: event.artifactId,
                          mimeType: event.mimeType,
                          title: event.title,
                          content: event.delta,
                        },
                      ],
                };
              });
              break;
            case "source/registered":
              setLiveCandidate((prev) => {
                if (!prev) return prev;
                if (prev.sources.some((s) => s.id === event.source.id)) return prev;
                return {
                  ...prev,
                  sources: [...prev.sources, event.source].sort((a, b) => a.id - b.id),
                };
              });
              break;
            case "turn/completed":
              setLiveCandidate((prev) =>
                prev
                  ? {
                      ...prev,
                      status: event.status,
                      usage: event.usage ?? prev.usage,
                      error: event.error ?? null,
                      latencySec: (performance.now() - startedAt) / 1000,
                      isStreaming: false,
                    }
                  : prev,
              );
              break;
            default:
              break;
          }
        },
      });

      if (controller.signal.aborted) {
        return;
      }

      const snapshot = await getThreadSnapshot(original.threadId);
      const turn = snapshot.turns.find((entry) => entry.id === turnId);
      onSnapshot(
        snapshot.thread.activeLeafTurnId === activeLeaf
          ? snapshot
          : await revertThread(original.threadId, activeLeaf),
      );
      if (!turn) throw new Error("The comparison turn could not be found.");
      setCandidate(turn);
      setLiveCandidate(null);
    } catch (failure) {
      if (
        controller.signal.aborted ||
        (failure instanceof DOMException && failure.name === "AbortError")
      ) {
        setLiveCandidate((prev) =>
          prev ? { ...prev, status: "interrupted", isStreaming: false } : null,
        );
      } else {
        setError(failure instanceof Error ? failure.message : String(failure));
        setLiveCandidate((prev) =>
          prev ? { ...prev, isStreaming: false } : null,
        );
      }
    } finally {
      if (abortControllerRef.current === controller) {
        abortControllerRef.current = null;
      }
      liveTurnIdRef.current = null;
      setBusy(false);
    }
  }

  async function keep(turn: TurnRecord) {
    setBusy(true);
    setError("");
    try {
      onSnapshot(await revertThread(turn.threadId, turn.id));
      handleClose();
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure));
    } finally {
      setBusy(false);
    }
  }

  const candidateView = candidate
    ? toPersistedView(candidate, candidateEscalated)
    : liveCandidate;

  return (
    <dialog
      ref={dialog}
      aria-labelledby="compare-title"
      onCancel={(event) => {
        event.preventDefault();
        handleClose();
      }}
      className="fixed inset-0 m-auto max-h-[90vh] w-[min(96vw,78rem)] overflow-auto rounded-xl border border-border bg-card p-5 text-foreground shadow-xl backdrop:bg-black/50"
    >
      <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
        <h2 id="compare-title" className="text-lg font-semibold">
          Compare models
        </h2>
        <div className="flex flex-wrap items-center gap-2 text-sm">
          <select
            aria-label="Comparison model"
            value={modelId}
            onChange={(event) => setModelId(event.target.value)}
            disabled={busy}
            className="rounded border border-border bg-background p-2"
          >
            <option value="">Select a model</option>
            {models
              .filter(
                (profile) =>
                  profile.id !== original.modelId &&
                  (profile.provider !== "github-copilot" || copilot),
              )
              .map((profile) => (
                <option key={profile.id} value={profile.id}>
                  {profile.id}
                </option>
              ))}
          </select>
          <button
            type="button"
            aria-pressed={verify}
            disabled={busy}
            onClick={() => setVerify((prev) => !prev)}
            className={`rounded border border-border px-2.5 py-2 text-xs transition-colors ${
              verify
                ? "bg-accent font-medium text-foreground"
                : "text-muted-foreground hover:bg-accent"
            }`}
          >
            Verify
          </button>
          <button
            type="button"
            disabled={!modelId || busy}
            onClick={() => void compare()}
            className="rounded bg-primary px-3 py-2 text-primary-foreground disabled:opacity-50"
          >
            Compare
          </button>
          {busy && (
            <button
              type="button"
              onClick={abortActiveComparison}
              className="rounded border border-destructive/40 bg-destructive/15 px-3 py-2 text-xs font-medium text-destructive hover:bg-destructive/25"
            >
              Cancel
            </button>
          )}
          <button
            type="button"
            onClick={handleClose}
            className="rounded px-2 py-2 hover:bg-accent"
          >
            Close
          </button>
        </div>
      </div>
      {error && (
        <p role="alert" className="mb-3 text-sm text-destructive">
          {error}
        </p>
      )}
      <div className="grid gap-3 md:grid-cols-2">
        <div>
          <ComparisonAnswer view={originalView} />
          {candidate && (
            <button
              type="button"
              disabled={busy}
              onClick={() => void keep(original)}
              className="mt-2 rounded border border-border px-3 py-2 text-sm hover:bg-accent"
            >
              Keep this branch
            </button>
          )}
        </div>
        {candidateView && (
          <div>
            <ComparisonAnswer view={candidateView} />
            {candidate && candidate.status === "completed" && (
              <button
                type="button"
                disabled={busy}
                onClick={() => void keep(candidate)}
                className="mt-2 rounded border border-border px-3 py-2 text-sm hover:bg-accent"
              >
                Keep this branch
              </button>
            )}
          </div>
        )}
      </div>
    </dialog>
  );
}
