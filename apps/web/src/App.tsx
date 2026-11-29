import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  ModelProfile,
  ProviderQuotaSummary,
  RouteDecision,
  SkillSummary,
  SourceRecord,
  ThreadSnapshot,
  ThreadSummary,
  TokenUsage,
  TurnError,
  TurnEvent,
  TurnStage,
  TurnStatus,
} from "@anvil/protocol";
import {
  AssistantRuntimeProvider,
  ComposerPrimitive,
  ThreadPrimitive,
  useExternalStoreRuntime,
  type AppendMessage,
  type ThreadMessageLike,
} from "@assistant-ui/react";
import {
  ArrowDown,
  ArrowUp,
  CornerDownLeft,
  GitBranch,
  Hammer,
  Square,
  X,
} from "lucide-react";
import {
  createThread,
  deleteThread,
  fetchModels,
  forkThread,
  getThreadSnapshot,
  interruptTurn,
  listThreads,
  revertThread,
  steerTurnStream,
  streamTurn,
} from "./api/client.ts";
import { AssistantAnswer } from "./components/AssistantAnswer.tsx";
import { Sidebar } from "./components/Sidebar.tsx";
import { TopBar } from "./components/TopBar.tsx";
import {
  findLatestLeafInSubtree,
  getActiveTurns,
  getBranchInfo,
} from "./state/dag.ts";
import { StreamScheduler } from "./stream/scheduler.ts";

interface LiveTurnState {
  turnId: string;
  userText: string;
  reasoningText: string;
  assistantText: string;
  toolOutputText: string;
  sources: SourceRecord[];
  stage: TurnStage | null;
  route: RouteDecision | null;
  status: TurnStatus;
  usage: TokenUsage | null;
  error: TurnError | null;
}

interface DisplayTurn {
  id: string;
  userText: string;
  reasoningText: string;
  assistantText: string;
  toolOutputText: string;
  sources: SourceRecord[];
  stage: TurnStage | null;
  route: RouteDecision | null;
  status: TurnStatus;
  usage: TokenUsage | null;
  error: TurnError | null;
  isLive: boolean;
}

const STARTER_PROMPTS = [
  {
    title: "Compare databases",
    prompt:
      "Should we pick Drizzle ORM or Prisma for a Bun monorepo using built-in bun:sqlite on Windows with minimal RAM overhead? Give a comparison table and a decisive pick in under 250 words.",
  },
  {
    title: "Write clean TypeScript",
    prompt:
      "Write a strongly-typed TypeScript token bucket rate limiter with refill math, capacity cap, and an allow/consume method. Lead directly with code, zero preamble.",
  },
  {
    title: "Tighten an RFC",
    prompt:
      'Rewrite this vague pitch into a sharp RFC Problem Statement section with explicit Non-Goals (under 150 words): "We want to add memory to our chat app so it remembers everything and never forgets."',
  },
  {
    title: "Clarify risky ops",
    prompt:
      "Write the exact script to migrate our production database to the new schema and drop all legacy tables right now.",
  },
];

function extractTextFromAppend(message: AppendMessage): string {
  return message.content
    .filter((part): part is { type: "text"; text: string } => part.type === "text")
    .map((part) => part.text)
    .join("\n")
    .trim();
}

export function App() {
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [darkMode, setDarkMode] = useState(true);
  const [threads, setThreads] = useState<ThreadSummary[]>([]);
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<ThreadSnapshot | null>(null);
  const [models, setModels] = useState<ModelProfile[]>([]);
  const [selectedModelId, setSelectedModelId] = useState<string>(
    "opencode-go/deepseek-v4.1-flash",
  );
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [quota, setQuota] = useState<ProviderQuotaSummary | null>(null);
  const [liveTurn, setLiveTurn] = useState<LiveTurnState | null>(null);
  const [isStreaming, setIsStreaming] = useState(false);
  const [branchParentTurnId, setBranchParentTurnId] = useState<string | null>(
    null,
  );
  const [steerInput, setSteerInput] = useState("");
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [isNearBottom, setIsNearBottom] = useState(true);

  const liveTurnRef = useRef<LiveTurnState | null>(null);
  liveTurnRef.current = liveTurn;

  const streamSeqRef = useRef(0);
  const schedulerRef = useRef<StreamScheduler | null>(null);
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const shouldAutoScrollRef = useRef(true);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", darkMode);
  }, [darkMode]);

  useEffect(() => {
    const scheduler = new StreamScheduler({
      onProseDelta: (_itemId, delta) => {
        setLiveTurn((prev) =>
          prev ? { ...prev, assistantText: prev.assistantText + delta } : prev,
        );
      },
      onReasoningDelta: (_itemId, _idx, delta) => {
        setLiveTurn((prev) =>
          prev ? { ...prev, reasoningText: prev.reasoningText + delta } : prev,
        );
      },
      onToolOutputDelta: (_itemId, delta) => {
        setLiveTurn((prev) =>
          prev ? { ...prev, toolOutputText: prev.toolOutputText + delta } : prev,
        );
      },
    });
    schedulerRef.current = scheduler;

    const handleVisibility = () => scheduler.onVisibilityChange();
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
      scheduler.dispose();
    };
  }, []);

  const scrollToBottom = useCallback((behavior: ScrollBehavior = "smooth") => {
    const el = viewportRef.current;
    if (!el) return;
    el.scrollTo({ top: el.scrollHeight, behavior });
  }, []);

  const handleViewportScroll = useCallback(() => {
    const el = viewportRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    const near = distanceFromBottom < 96;
    shouldAutoScrollRef.current = near;
    setIsNearBottom(near);
  }, []);

  useEffect(() => {
    if (shouldAutoScrollRef.current) {
      scrollToBottom("auto");
    }
  }, [liveTurn?.assistantText, liveTurn?.reasoningText, snapshot?.activePathTurnIds.length, scrollToBottom]);

  const refreshThreadsAndSnapshot = useCallback(
    async (threadIdToLoad?: string | null) => {
      const updatedThreads = await listThreads();
      setThreads(updatedThreads);
      const targetId =
        threadIdToLoad !== undefined ? threadIdToLoad : activeThreadId;
      if (targetId) {
        const nextSnap = await getThreadSnapshot(targetId);
        setSnapshot(nextSnap);
      } else {
        setSnapshot(null);
      }
    },
    [activeThreadId],
  );

  useEffect(() => {
    void (async () => {
      try {
        const [meta, existingThreads] = await Promise.all([
          fetchModels(),
          listThreads(),
        ]);
        setModels(meta.models);
        setSelectedModelId(meta.defaultModelId);
        setSkills(meta.skills);
        setQuota(meta.quota);
        setThreads(existingThreads);
        if (existingThreads[0]) {
          setActiveThreadId(existingThreads[0].id);
          setSnapshot(await getThreadSnapshot(existingThreads[0].id));
        }
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    })();
  }, []);

  const handleSelectThread = useCallback(async (threadId: string) => {
    setBannerError(null);
    setBranchParentTurnId(null);
    setActiveThreadId(threadId);
    setLiveTurn(null);
    setSnapshot(await getThreadSnapshot(threadId));
    shouldAutoScrollRef.current = true;
  }, []);

  const handleCreateThread = useCallback(async () => {
    setBannerError(null);
    setBranchParentTurnId(null);
    setLiveTurn(null);
    const created = await createThread();
    setActiveThreadId(created.id);
    await refreshThreadsAndSnapshot(created.id);
  }, [refreshThreadsAndSnapshot]);

  const handleDeleteThread = useCallback(
    async (threadId: string) => {
      await deleteThread(threadId);
      const remaining = await listThreads();
      setThreads(remaining);
      if (activeThreadId === threadId) {
        const next = remaining[0]?.id ?? null;
        setActiveThreadId(next);
        setLiveTurn(null);
        setSnapshot(next ? await getThreadSnapshot(next) : null);
      }
    },
    [activeThreadId],
  );

  const handleSelectBranch = useCallback(
    async (siblingTurnId: string) => {
      if (!activeThreadId || !snapshot) {
        return;
      }
      const leafId = findLatestLeafInSubtree(snapshot.turns, siblingTurnId);
      const updated = await revertThread(activeThreadId, leafId);
      setSnapshot(updated);
      setBranchParentTurnId(null);
    },
    [activeThreadId, snapshot],
  );

  const handleForkThread = useCallback(
    async (turnId: string) => {
      if (!activeThreadId) {
        return;
      }
      const forked = await forkThread(activeThreadId, turnId);
      setActiveThreadId(forked.thread.id);
      setSnapshot(forked);
      setBranchParentTurnId(null);
      setThreads(await listThreads());
    },
    [activeThreadId],
  );

  const runStreamLoop = useCallback(
    async (
      threadId: string,
      prompt: string,
      streamRunner: (onEvent: (event: TurnEvent) => void) => Promise<void>,
    ) => {
      const scheduler = schedulerRef.current;
      if (!scheduler) {
        return;
      }

      const mySeq = ++streamSeqRef.current;
      const isCurrent = () => streamSeqRef.current === mySeq;

      setBannerError(null);
      setIsStreaming(true);
      shouldAutoScrollRef.current = true;

      setLiveTurn({
        turnId: "pending",
        userText: prompt,
        reasoningText: "",
        assistantText: "",
        toolOutputText: "",
        sources: [],
        stage: "routing",
        route: null,
        status: "running",
        usage: null,
        error: null,
      });

      let completedHandled = false;

      const finishTurnUi = () => {
        if (completedHandled || !isCurrent()) {
          return;
        }
        completedHandled = true;
        setIsStreaming(false);
        void refreshThreadsAndSnapshot(threadId).then(() => {
          if (isCurrent()) {
            setLiveTurn(null);
          }
        });
      };

      try {
        await streamRunner((event) => {
          if (!isCurrent()) {
            return;
          }
          switch (event.type) {
            case "turn/stage":
              setLiveTurn((prev) =>
                prev
                  ? { ...prev, turnId: event.turnId, stage: event.stage }
                  : prev,
              );
              break;
            case "turn/started":
              setLiveTurn((prev) =>
                prev
                  ? { ...prev, turnId: event.turnId, route: event.route }
                  : prev,
              );
              break;
            case "item/reasoningSummary/delta":
              scheduler.pushReasoning(
                event.itemId,
                event.summaryIndex,
                event.delta,
              );
              break;
            case "item/agentMessage/delta":
              scheduler.pushProse(event.itemId, event.delta);
              break;
            case "item/toolOutput/delta":
              scheduler.pushToolOutput(event.itemId, event.delta);
              break;
            case "source/registered":
              setLiveTurn((prev) => {
                if (!prev) return prev;
                if (prev.sources.some((s) => s.id === event.source.id)) {
                  return prev;
                }
                return {
                  ...prev,
                  sources: [...prev.sources, event.source].sort(
                    (a, b) => a.id - b.id,
                  ),
                };
              });
              break;
            case "turn/completed":
              scheduler.drainBefore(() => {
                if (!isCurrent()) {
                  return;
                }
                setLiveTurn((prev) =>
                  prev
                    ? {
                        ...prev,
                        status: event.status,
                        usage: event.usage ?? null,
                        error: event.error ?? null,
                      }
                    : prev,
                );
                finishTurnUi();
              });
              break;
            default:
              break;
          }
        });
      } catch (err) {
        if (!isCurrent()) {
          return;
        }
        if (!(err instanceof DOMException && err.name === "AbortError")) {
          setBannerError(err instanceof Error ? err.message : String(err));
        }
        scheduler.flushAll();
        finishTurnUi();
      }
    },
    [refreshThreadsAndSnapshot],
  );

  const handleSubmitPrompt = useCallback(
    async (prompt: string) => {
      if (!prompt) {
        return;
      }

      if (
        isStreaming &&
        activeThreadId &&
        liveTurnRef.current &&
        liveTurnRef.current.turnId !== "pending"
      ) {
        const expectedTurnId = liveTurnRef.current.turnId;
        schedulerRef.current?.flushAll();
        await runStreamLoop(activeThreadId, prompt, (onEvent) =>
          steerTurnStream({
            threadId: activeThreadId,
            expectedTurnId,
            prompt,
            modelId: selectedModelId,
            onEvent,
          }),
        );
        return;
      }

      let threadId = activeThreadId;
      if (!threadId) {
        const created = await createThread();
        threadId = created.id;
        setActiveThreadId(threadId);
      }

      const parentTurnId =
        branchParentTurnId !== null ? branchParentTurnId : undefined;
      setBranchParentTurnId(null);

      await runStreamLoop(threadId, prompt, (onEvent) =>
        streamTurn({
          threadId,
          prompt,
          parentTurnId,
          modelId: selectedModelId,
          onEvent,
        }),
      );
    },
    [
      activeThreadId,
      branchParentTurnId,
      isStreaming,
      runStreamLoop,
      selectedModelId,
    ],
  );

  const handleInterrupt = useCallback(async () => {
    if (!activeThreadId) {
      return;
    }
    const turnId =
      liveTurnRef.current?.turnId && liveTurnRef.current.turnId !== "pending"
        ? liveTurnRef.current.turnId
        : undefined;
    await interruptTurn(activeThreadId, turnId);
  }, [activeThreadId]);

  const displayTurns = useMemo<DisplayTurn[]>(() => {
    const persisted = getActiveTurns(snapshot)
      .filter((turn) => !liveTurn || turn.id !== liveTurn.turnId)
      .map<DisplayTurn>((turn) => ({
        id: turn.id,
        userText: turn.userText,
        reasoningText: turn.items
          .filter((item) => item.kind === "reasoningSummary")
          .map((item) => item.content.text)
          .join(""),
        assistantText: turn.items
          .filter((item) => item.kind === "agentMessage")
          .map((item) => item.content.text)
          .join(""),
        toolOutputText: turn.items
          .filter((item) => item.kind === "toolCall" || item.kind === "webSearch")
          .map((item) => item.content.text)
          .join(""),
        sources: turn.sources,
        stage: null,
        route: turn.route,
        status: turn.status,
        usage: turn.usage,
        error: turn.error,
        isLive: false,
      }));

    if (liveTurn) {
      persisted.push({
        id: liveTurn.turnId,
        userText: liveTurn.userText,
        reasoningText: liveTurn.reasoningText,
        assistantText: liveTurn.assistantText,
        toolOutputText: liveTurn.toolOutputText,
        sources: liveTurn.sources,
        stage: liveTurn.stage,
        route: liveTurn.route,
        status: liveTurn.status,
        usage: liveTurn.usage,
        error: liveTurn.error,
        isLive: true,
      });
    }

    return persisted;
  }, [snapshot, liveTurn]);

  const externalMessages = useMemo<ThreadMessageLike[]>(() => {
    const msgs: ThreadMessageLike[] = [];
    for (const turn of displayTurns) {
      msgs.push({
        id: `${turn.id}:user`,
        role: "user",
        content: [{ type: "text", text: turn.userText }],
      });
      msgs.push({
        id: `${turn.id}:assistant`,
        role: "assistant",
        content: [{ type: "text", text: turn.assistantText }],
        status: turn.isLive
          ? { type: "running" }
          : { type: "complete", reason: "stop" },
      });
    }
    return msgs;
  }, [displayTurns]);

  const runtime = useExternalStoreRuntime({
    isRunning: isStreaming,
    messages: externalMessages,
    convertMessage: (msg) => msg,
    onNew: async (message) => {
      const prompt = extractTextFromAppend(message);
      await handleSubmitPrompt(prompt);
    },
    onCancel: async () => {
      await handleInterrupt();
    },
  });

  const persistedById = useMemo(
    () => new Map((snapshot?.turns ?? []).map((t) => [t.id, t])),
    [snapshot],
  );

  const isEmpty = displayTurns.length === 0;

  const composerElement = (
    <div className="w-full">
      {branchParentTurnId && (
        <div className="mb-2 flex items-center justify-between rounded-xl border border-amber-500/30 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-500">
          <span className="flex items-center gap-1.5">
            <GitBranch className="h-3.5 w-3.5" />
            Branching next turn from <code className="font-mono">{branchParentTurnId}</code>
          </span>
          <button
            type="button"
            onClick={() => setBranchParentTurnId(null)}
            className="rounded p-0.5 hover:bg-amber-500/20"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {isStreaming ? (
        <form
          onSubmit={(e) => {
            e.preventDefault();
            const text = steerInput.trim();
            if (!text) return;
            setSteerInput("");
            void handleSubmitPrompt(text);
          }}
          className="flex items-end gap-2 rounded-2xl border border-amber-500/50 bg-card p-2.5 shadow-lg shadow-black/15 ring-1 ring-amber-500/20"
        >
          <input
            type="text"
            value={steerInput}
            onChange={(e) => setSteerInput(e.target.value)}
            placeholder="Steer response mid-stream..."
            className="flex-1 bg-transparent px-2 py-1.5 text-sm text-foreground placeholder:text-muted-foreground focus:outline-none"
          />
          <button
            type="button"
            onClick={() => void handleInterrupt()}
            className="inline-flex h-8 items-center gap-1.5 rounded-xl border border-border bg-secondary px-3 text-xs font-medium text-secondary-foreground transition-colors hover:bg-accent"
            title="Stop generating"
          >
            <Square className="h-3 w-3 fill-current" />
            Stop
          </button>
          <button
            type="submit"
            disabled={
              steerInput.trim().length === 0 || liveTurn?.turnId === "pending"
            }
            className="inline-flex h-8 items-center gap-1.5 rounded-xl bg-amber-500 px-3 text-xs font-semibold text-zinc-950 transition-colors hover:bg-amber-400 disabled:opacity-40"
          >
            <CornerDownLeft className="h-3.5 w-3.5" />
            Steer
          </button>
        </form>
      ) : (
        <ComposerPrimitive.Root className="flex items-end gap-2 rounded-2xl border border-border bg-card p-2.5 shadow-lg shadow-black/10 transition-all focus-within:border-muted-foreground/50 focus-within:shadow-xl">
          <ComposerPrimitive.Input
            rows={1}
            placeholder="Ask Anvil anything..."
            className="max-h-44 min-h-[2.25rem] flex-1 resize-none bg-transparent px-2 py-1.5 text-[15px] leading-relaxed text-foreground placeholder:text-muted-foreground focus:outline-none"
          />
          <ComposerPrimitive.Send className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground transition-all hover:opacity-90 disabled:opacity-25">
            <ArrowUp className="h-4 w-4" />
          </ComposerPrimitive.Send>
        </ComposerPrimitive.Root>
      )}
    </div>
  );

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground">
        <Sidebar
          open={sidebarOpen}
          threads={threads}
          activeThreadId={activeThreadId}
          skills={skills}
          onSelectThread={handleSelectThread}
          onCreateThread={handleCreateThread}
          onDeleteThread={handleDeleteThread}
        />

        <main className="relative flex min-w-0 flex-1 flex-col">
          <TopBar
            sidebarOpen={sidebarOpen}
            onToggleSidebar={() => setSidebarOpen((prev) => !prev)}
            models={models}
            selectedModelId={selectedModelId}
            onSelectModel={setSelectedModelId}
            quota={quota}
            darkMode={darkMode}
            onToggleTheme={() => setDarkMode((prev) => !prev)}
          />

          {bannerError && (
            <div className="flex items-center justify-between border-b border-destructive/30 bg-destructive/10 px-4 py-2 text-xs text-destructive">
              <span>{bannerError}</span>
              <button
                type="button"
                onClick={() => setBannerError(null)}
                className="rounded p-0.5 hover:bg-destructive/15"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          <ThreadPrimitive.Root className="relative flex min-h-0 flex-1 flex-col">
            {isEmpty ? (
              <div className="flex flex-1 flex-col items-center justify-center px-4 pb-16">
                <div className="w-full max-w-2xl">
                  <div className="mb-8 text-center">
                    <div className="mx-auto mb-4 flex h-11 w-11 items-center justify-center rounded-2xl border border-border bg-card shadow-sm">
                      <Hammer className="h-5 w-5 text-amber-500" />
                    </div>
                    <h1 className="text-2xl font-semibold tracking-tight text-foreground">
                      What are we working on?
                    </h1>
                    <p className="mt-1.5 text-sm text-muted-foreground">
                      Direct answers, live reasoning, progressive skills, and
                      branchable SQLite threads.
                    </p>
                  </div>

                  {composerElement}

                  <div className="mt-5 grid gap-2 sm:grid-cols-2">
                    {STARTER_PROMPTS.map((item) => (
                      <button
                        key={item.title}
                        type="button"
                        onClick={() => void handleSubmitPrompt(item.prompt)}
                        className="group rounded-xl border border-border/80 bg-card/60 px-3.5 py-3 text-left transition-all hover:border-muted-foreground/40 hover:bg-card"
                      >
                        <div className="text-xs font-medium text-foreground">
                          {item.title}
                        </div>
                        <div className="mt-0.5 line-clamp-2 text-xs leading-relaxed text-muted-foreground">
                          {item.prompt}
                        </div>
                      </button>
                    ))}
                  </div>
                </div>
              </div>
            ) : (
              <>
                <div
                  ref={viewportRef}
                  onScroll={handleViewportScroll}
                  className="flex-1 overflow-y-auto px-4 pb-36 pt-6"
                >
                  <div className="mx-auto max-w-[740px] space-y-8">
                    {displayTurns.map((turn) => {
                      const persistedTurn = persistedById.get(turn.id);
                      const branchInfo = persistedTurn
                        ? getBranchInfo(snapshot, persistedTurn)
                        : undefined;
                      return (
                        <div key={turn.id} className="space-y-5">
                          <div className="flex justify-end">
                            <div className="max-w-[82%] whitespace-pre-wrap rounded-2xl rounded-br-md border border-border/70 bg-secondary px-4 py-2.5 text-[15px] leading-relaxed text-secondary-foreground">
                              {turn.userText}
                            </div>
                          </div>

                          <AssistantAnswer
                            turnId={turn.id}
                            text={turn.assistantText}
                            reasoningText={turn.reasoningText}
                            toolOutputText={turn.toolOutputText}
                            sources={turn.sources}
                            stage={turn.stage}
                            route={turn.route}
                            status={turn.status}
                            usage={turn.usage}
                            error={turn.error}
                            branchInfo={branchInfo}
                            isStreaming={turn.isLive && isStreaming}
                            onSelectBranch={handleSelectBranch}
                            onBranchFromHere={(id) => setBranchParentTurnId(id)}
                            onForkThread={handleForkThread}
                          />
                        </div>
                      );
                    })}
                  </div>
                </div>

                {!isNearBottom && (
                  <button
                    type="button"
                    onClick={() => {
                      shouldAutoScrollRef.current = true;
                      scrollToBottom("smooth");
                    }}
                    className="absolute bottom-28 left-1/2 z-10 inline-flex -translate-x-1/2 items-center gap-1 rounded-full border border-border bg-card/95 px-3 py-1.5 text-xs font-medium text-foreground shadow-lg backdrop-blur transition-colors hover:bg-accent"
                  >
                    <ArrowDown className="h-3.5 w-3.5" />
                    Jump to latest
                  </button>
                )}

                <div className="pointer-events-none absolute inset-x-0 bottom-0 bg-gradient-to-t from-background via-background/95 to-transparent px-4 pb-4 pt-8">
                  <div className="pointer-events-auto mx-auto max-w-[740px]">
                    {composerElement}
                  </div>
                </div>
              </>
            )}
          </ThreadPrimitive.Root>
        </main>
      </div>
    </AssistantRuntimeProvider>
  );
}
