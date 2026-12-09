import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type {
  AttachmentKind,
  AttachmentRecord,
  McpServerStatus,
  MemoryCitation,
  MemoryInspectorSnapshot,
  ModelProfile,
  Project,
  ProviderQuotaSummary,
  RouteDecision,
  SkillSummary,
  SourceRecord,
  ThreadMemoryMode,
  ThreadSnapshot,
  ThreadSummary,
  TokenUsage,
  ToolApprovalDecision,
  TurnError,
  TurnEvent,
  TurnRecord,
  TurnStage,
  TurnStatus,
} from "@anvil/protocol";
import {
  AssistantRuntimeProvider,
  ThreadPrimitive,
  useExternalStoreRuntime,
  type AppendMessage,
  type ThreadMessageLike,
} from "@assistant-ui/react";
import {
  ArrowDown,
  GitBranch,
  Hammer,
  X,
} from "lucide-react";
import {
  consumeTurnStream,
  createProject,
  createTemporalFact,
  createThread,
  deleteAttachment,
  deleteEpisode,
  deleteProject,
  deleteTemporalFact,
  deleteThread,
  fetchMcpServers,
  fetchMemorySnapshot,
  fetchModels,
  forkThread,
  getThreadSnapshot,
  interruptTurn,
  listProjects,
  listThreads,
  openSteerTurnStream,
  openTurnStream,
  resolveToolApproval,
  revertThread,
  submitMemoryFeedback,
  updateProject,
  updateTemporalFact,
  updateThreadMemoryMode,
  updateUserProfile,
  uploadAttachment,
} from "./api/client.ts";
import {
  AssistantAnswer,
  type PendingToolApproval,
} from "./components/AssistantAnswer.tsx";
import {
  AttachmentList,
  type PendingAttachment,
} from "./components/AttachmentBar.tsx";
import { Composer } from "./components/Composer.tsx";
import { EmptyState } from "./components/EmptyState.tsx";
import type { DisplayArtifact } from "./components/artifact-document.ts";
import { MemoryInspector } from "./components/MemoryInspector.tsx";
import { ModelComparison } from "./components/ModelComparison.tsx";
import { Sidebar } from "./components/Sidebar.tsx";
import { TopBar } from "./components/TopBar.tsx";
import {
  adoptCreatedThreadDraft,
  clearSentDraft,
  newChatDraftKey,
  readStoredDrafts,
  threadDraftKey,
  writeStoredDrafts,
  type DraftMap,
} from "./lib/drafts.ts";
import {
  hasUploadingAttachments,
  resolveSubmitAttachments,
  submittedAttachmentLocalIds,
} from "./lib/composer.ts";
import { useMediaQuery } from "./hooks/useMediaQuery.ts";
import {
  findLatestLeafInSubtree,
  getActiveTurns,
  getBranchInfo,
} from "./state/dag.ts";
import { StreamScheduler } from "./stream/scheduler.ts";

interface LiveTurnState {
  turnId: string;
  modelId?: string;
  escalated?: boolean;
  userText: string;
  attachments: AttachmentRecord[];
  reasoningText: string;
  assistantText: string;
  toolOutputText: string;
  pendingApprovals: PendingToolApproval[];
  artifacts: DisplayArtifact[];
  sources: SourceRecord[];
  memoryCitations: MemoryCitation[];
  stage: TurnStage | null;
  route: RouteDecision | null;
  status: TurnStatus;
  usage: TokenUsage | null;
  error: TurnError | null;
}

interface DisplayTurn {
  id: string;
  modelId?: string;
  escalated?: boolean;
  userText: string;
  attachments: AttachmentRecord[];
  reasoningText: string;
  assistantText: string;
  toolOutputText: string;
  pendingApprovals: PendingToolApproval[];
  artifacts: DisplayArtifact[];
  sources: SourceRecord[];
  memoryCitations: MemoryCitation[];
  stage: TurnStage | null;
  route: RouteDecision | null;
  status: TurnStatus;
  usage: TokenUsage | null;
  error: TurnError | null;
  isLive: boolean;
}

interface SubmitPromptOptions {
  /**
   * Explicit attachment records for this submission (used by retry). When
   * omitted, the composer's staged, fully uploaded attachments are used.
   */
  attachments?: readonly AttachmentRecord[];
  /**
   * False for retries and other programmatic sends that must not read,
   * consume, or restore the composer's drafts and staged uploads.
   */
  fromComposer?: boolean;
}

function inferPendingKind(file: File): AttachmentKind {
  const mime = file.type.toLowerCase();
  const lower = file.name.toLowerCase();
  if (mime.startsWith("image/") || /\.(png|jpe?g|webp|gif)$/.test(lower)) {
    return "image";
  }
  if (mime === "text/csv" || lower.endsWith(".csv")) {
    return "csv";
  }
  if (mime === "application/pdf" || lower.endsWith(".pdf")) {
    return "pdf";
  }
  if (
    mime.startsWith("text/") ||
    mime === "application/json" ||
    /\.(txt|md|json|ts|tsx|js|jsx|py|rs|go|yaml|yml|xml|html|css|sql|log)$/.test(lower)
  ) {
    return "text";
  }
  return "binary";
}

function extractTextFromAppend(message: AppendMessage): string {
  return message.content
    .filter((part): part is { type: "text"; text: string } => part.type === "text")
    .map((part) => part.text)
    .join("\n")
    .trim();
}

// The runtime invalidates its message cache when the converter identity changes.
function convertRuntimeMessage(message: ThreadMessageLike): ThreadMessageLike {
  return message;
}

export function App() {
  const isDesktop = useMediaQuery("(min-width: 1024px)");
  const [sidebarOpen, setSidebarOpen] = useState(
    () => typeof window === "undefined" || window.innerWidth >= 1024,
  );
  const [memoryInspectorOpen, setMemoryInspectorOpen] = useState(false);
  const [highlightedMemoryId, setHighlightedMemoryId] = useState<string | null>(
    null,
  );
  const [inspectedTurnId, setInspectedTurnId] = useState<string | null>(null);
  const [memorySnapshot, setMemorySnapshot] =
    useState<MemoryInspectorSnapshot | null>(null);
  const [defaultMemoryMode, setDefaultMemoryMode] =
    useState<ThreadMemoryMode>("full");
  const [darkMode, setDarkMode] = useState(true);
  const [projects, setProjects] = useState<Project[]>([]);
  const [activeProjectId, setActiveProjectId] = useState<string | null>(null);
  const [threads, setThreads] = useState<ThreadSummary[]>([]);
  const [activeThreadId, setActiveThreadIdState] = useState<string | null>(null);
  const activeThreadIdRef = useRef<string | null>(null);
  const navigationRef = useRef(0);
  const snapshotRequestRef = useRef(0);
  const setActiveThreadId = useCallback((id: string | null) => {
    navigationRef.current += 1;
    snapshotRequestRef.current += 1;
    activeThreadIdRef.current = id;
    setActiveThreadIdState(id);
  }, []);
  const [loadedSnapshot, setSnapshot] = useState<ThreadSnapshot | null>(null);
  const snapshot = loadedSnapshot?.thread.id === activeThreadId ? loadedSnapshot : null;
  const [models, setModels] = useState<ModelProfile[]>([]);
  const [selectedModelId, setSelectedModelId] = useState<string>(
    "opencode-go/deepseek-v4.1-flash",
  );
  const [skills, setSkills] = useState<SkillSummary[]>([]);
  const [mcpServers, setMcpServers] = useState<McpServerStatus[]>([]);
  const [resolvingApprovalIds, setResolvingApprovalIds] = useState<Set<string>>(
    () => new Set(),
  );
  const [quota, setQuota] = useState<ProviderQuotaSummary | null>(null);
  const [liveTurns, setLiveTurns] = useState<Record<string, LiveTurnState>>({});
  const liveTurnsRef = useRef<Record<string, LiveTurnState>>({});
  const [runningThreads, setRunningThreads] = useState<Set<string>>(() => new Set());
  const liveTurn = activeThreadId ? liveTurns[activeThreadId] ?? null : null;
  const isStreaming = activeThreadId ? runningThreads.has(activeThreadId) : false;
  const [verify, setVerify] = useState(false);
  const [comparison, setComparison] = useState<{ turn: TurnRecord; leaf: string | null }>();
  const [branchParentTurnId, setBranchParentTurnId] = useState<string | null>(
    null,
  );
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [isNearBottom, setIsNearBottom] = useState(true);
  const [pendingAttachments, setPendingAttachments] = useState<PendingAttachment[]>([]);
  const [isDragOver, setIsDragOver] = useState(false);
  const [drafts, setDrafts] = useState<DraftMap>(() => readStoredDrafts());
  const [composerFocusSignal, setComposerFocusSignal] = useState(0);

  const composerDraftKey = activeThreadId
    ? threadDraftKey(activeThreadId)
    : newChatDraftKey(activeProjectId);
  const composerValue = drafts[composerDraftKey] ?? "";
  const setComposerValue = useCallback(
    (value: string) => {
      setDrafts((prev) => {
        if (value.length === 0) {
          if (!(composerDraftKey in prev)) {
            return prev;
          }
          const next = { ...prev };
          delete next[composerDraftKey];
          return next;
        }
        return { ...prev, [composerDraftKey]: value };
      });
    },
    [composerDraftKey],
  );

  useEffect(() => {
    writeStoredDrafts(drafts);
  }, [drafts]);

  const restoreDraft = useCallback((key: string, text: string) => {
    setDrafts((prev) =>
      prev[key]?.trim().length ? prev : { ...prev, [key]: text },
    );
  }, []);

  /**
   * Clears the draft that was sent, but only while it still matches. A first
   * submission can turn the new chat into a thread mid-flight, so every key
   * the accepted prompt may occupy is checked. Text the user typed while the
   * request was in flight is left alone.
   */
  const clearAcceptedDrafts = useCallback(
    (keys: readonly string[], prompt: string) => {
      setDrafts((prev) =>
        keys.reduce((drafts, key) => clearSentDraft(drafts, key, prompt), prev),
      );
    },
    [],
  );

  const pendingAttachmentsRef = useRef<PendingAttachment[]>([]);
  pendingAttachmentsRef.current = pendingAttachments;
  const dragDepthRef = useRef(0);

  const streamSeqRef = useRef(new Map<string, number>());
  const nextStreamSeqRef = useRef(0);
  const schedulersRef = useRef(new Map<string, StreamScheduler>());
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const shouldAutoScrollRef = useRef(true);

  useEffect(() => {
    document.documentElement.classList.toggle("dark", darkMode);
  }, [darkMode]);

  useEffect(() => {
    const handleVisibility = () => {
      schedulersRef.current.forEach((scheduler) => scheduler.onVisibilityChange());
    };
    document.addEventListener("visibilitychange", handleVisibility);
    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
      schedulersRef.current.forEach((scheduler) => scheduler.dispose());
      schedulersRef.current.clear();
      streamSeqRef.current.clear();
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

  const refreshMemorySnapshot = useCallback(
    async (options?: { waitForExtraction?: boolean; projectId?: string | null }) => {
      try {
        const scopedProjectId =
          options && "projectId" in options
            ? options.projectId
            : activeProjectId ?? undefined;
        setMemorySnapshot(
          await fetchMemorySnapshot({
            waitForExtraction: options?.waitForExtraction,
            projectId: scopedProjectId,
          }),
        );
      } catch {
        // keep existing memory snapshot on transient error
      }
    },
    [activeProjectId],
  );

  const loadSelectedSnapshot = useCallback(async (threadId: string) => {
    if (activeThreadIdRef.current !== threadId) return;
    const request = ++snapshotRequestRef.current;
    const next = await getThreadSnapshot(threadId);
    if (snapshotRequestRef.current === request) setSnapshot(next);
  }, []);

  const refreshThreadsAndSnapshot = useCallback(
    async (threadIdToLoad?: string | null) => {
      const targetId =
        threadIdToLoad !== undefined ? threadIdToLoad : activeThreadIdRef.current;
      const [updatedThreads, updatedProjects] = await Promise.all([
        listThreads(),
        listProjects().catch(() => projects),
      ]);
      setThreads(updatedThreads);
      setProjects(updatedProjects);
      if (targetId) await loadSelectedSnapshot(targetId);
      if (activeThreadIdRef.current === targetId) {
        void refreshMemorySnapshot();
      }
    },
    [loadSelectedSnapshot, projects, refreshMemorySnapshot],
  );

  useEffect(() => {
    void (async () => {
      try {
        const [meta, existingProjects, existingThreads, memSnap, mcpList] = await Promise.all([
          fetchModels(),
          listProjects().catch(() => []),
          listThreads(),
          fetchMemorySnapshot().catch(() => null),
          fetchMcpServers().catch(() => []),
        ]);
        setModels(meta.models);
        setSelectedModelId(meta.defaultModelId);
        setSkills(meta.skills);
        setQuota(meta.quota);
        setProjects(existingProjects);
        setThreads(existingThreads);
        setMcpServers(mcpList);
        if (memSnap) {
          setMemorySnapshot(memSnap);
        }
        if (existingThreads[0] && navigationRef.current === 0) {
          setActiveThreadId(existingThreads[0].id);
          await loadSelectedSnapshot(existingThreads[0].id);
        }
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    })();
  }, [loadSelectedSnapshot, setActiveThreadId]);

  const handleSelectProject = useCallback(
    async (projectId: string | null) => {
      navigationRef.current += 1;
      setActiveProjectId(projectId);
      setBannerError(null);
      setBranchParentTurnId(null);
      setInspectedTurnId(null);
      if (!isDesktop) setSidebarOpen(false);
      if (projectId) {
        const activeThread = threads.find((t) => t.id === activeThreadId);
        if (!activeThread || activeThread.projectId !== projectId) {
          const firstInProject = threads.find((t) => t.projectId === projectId);
          setActiveThreadId(firstInProject?.id ?? null);
          setSnapshot(null);
          if (firstInProject) await loadSelectedSnapshot(firstInProject.id);
        }
      }
      await refreshMemorySnapshot({ projectId: projectId ?? undefined });
    },
    [
      activeThreadId,
      isDesktop,
      loadSelectedSnapshot,
      refreshMemorySnapshot,
      setActiveThreadId,
      threads,
    ],
  );

  const handleCreateProject = useCallback(
    async (input: {
      name: string;
      description?: string;
      customInstructions?: string;
    }) => {
      const created = await createProject(input);
      setProjects((prev) => [created, ...prev]);
      setActiveProjectId(created.id);
      setActiveThreadId(null);
      setSnapshot(null);
      setComposerFocusSignal((value) => value + 1);
      if (!isDesktop) setSidebarOpen(false);
      await refreshMemorySnapshot({ projectId: created.id });
    },
    [isDesktop, refreshMemorySnapshot, setActiveThreadId],
  );

  const handleUpdateProject = useCallback(
    async (
      projectId: string,
      patch: {
        name?: string;
        description?: string;
        customInstructions?: string;
      },
    ) => {
      const updated = await updateProject(projectId, patch);
      setProjects((prev) => prev.map((p) => (p.id === projectId ? updated : p)));
    },
    [],
  );

  const handleDeleteProject = useCallback(
    async (projectId: string) => {
      await deleteProject(projectId);
      setProjects((prev) => prev.filter((p) => p.id !== projectId));
      if (activeProjectId === projectId) {
        setActiveProjectId(null);
      }
      await refreshThreadsAndSnapshot();
    },
    [activeProjectId, refreshThreadsAndSnapshot],
  );

  const handleSelectThread = useCallback(
    async (threadId: string) => {
      setBannerError(null);
      setBranchParentTurnId(null);
      setInspectedTurnId(null);
      setActiveThreadId(threadId);
      shouldAutoScrollRef.current = true;
      if (!isDesktop) setSidebarOpen(false);
      await loadSelectedSnapshot(threadId);
    },
    [isDesktop, loadSelectedSnapshot, setActiveThreadId],
  );

  /**
   * Start a transient new chat. No thread row is written to the server until
   * the first message is sent, so repeatedly opening New chat cannot leave
   * empty conversations behind. The typed draft is keyed to the project and
   * survives navigation until it is sent.
   */
  const handleCreateThread = useCallback(
    (projectIdOverride?: string | null) => {
      const targetProjectId =
        projectIdOverride !== undefined ? projectIdOverride : activeProjectId;
      navigationRef.current += 1;
      setBannerError(null);
      setBranchParentTurnId(null);
      setInspectedTurnId(null);
      setActiveThreadId(null);
      if (targetProjectId !== activeProjectId) {
        setActiveProjectId(targetProjectId);
      }
      setSnapshot(null);
      shouldAutoScrollRef.current = true;
      setComposerFocusSignal((value) => value + 1);
      if (!isDesktop) setSidebarOpen(false);
    },
    [activeProjectId, isDesktop, setActiveThreadId],
  );

  const handleChangeMemoryMode = useCallback(
    async (mode: ThreadMemoryMode) => {
      setDefaultMemoryMode(mode);
      if (!activeThreadId) {
        return;
      }
      try {
        await updateThreadMemoryMode(activeThreadId, mode);
        await refreshThreadsAndSnapshot(activeThreadId);
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    },
    [activeThreadId, refreshThreadsAndSnapshot],
  );

  const handleInspectMemory = useCallback((memoryId: string, turnId: string) => {
    setHighlightedMemoryId(memoryId);
    setInspectedTurnId(turnId);
    setMemoryInspectorOpen(true);
  }, []);

  const handleDeleteThread = useCallback(
    async (threadId: string) => {
      await deleteThread(threadId);
      const remaining = await listThreads();
      setThreads(remaining);
      if (activeThreadIdRef.current === threadId) {
        const next = remaining[0]?.id ?? null;
        setActiveThreadId(next);
        if (next) await loadSelectedSnapshot(next);
      }
    },
    [loadSelectedSnapshot, setActiveThreadId],
  );

  const handleSelectBranch = useCallback(
    async (siblingTurnId: string) => {
      if (!activeThreadId || !snapshot) {
        return;
      }
      const leafId = findLatestLeafInSubtree(snapshot.turns, siblingTurnId);
      const updated = await revertThread(activeThreadId, leafId);
      if (activeThreadIdRef.current !== activeThreadId) return;
      snapshotRequestRef.current += 1;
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
    [activeThreadId, setActiveThreadId],
  );

  const handleFilesSelected = useCallback(
    (incoming: FileList | readonly File[]) => {
      const files = Array.from(incoming);
      if (files.length === 0) {
        return;
      }
      const remainingSlots = Math.max(0, 10 - pendingAttachmentsRef.current.length);
      const batch = files.slice(0, remainingSlots);
      if (batch.length < files.length) {
        setBannerError("Maximum 10 attachments per message.");
      }

      for (const file of batch) {
        const localId = `pending_${crypto.randomUUID()}`;
        const kind = inferPendingKind(file);
        const placeholder: PendingAttachment = {
          localId,
          filename: file.name || "attachment",
          mimeType: file.type || "application/octet-stream",
          sizeBytes: file.size,
          kind,
          status: "uploading",
        };
        setPendingAttachments((prev) => [...prev, placeholder]);

        void uploadAttachment(file, activeThreadId ?? undefined).then(
          (record) => {
            setPendingAttachments((prev) =>
              prev.map((item) =>
                item.localId === localId
                  ? { ...item, status: "ready", record, kind: record.kind }
                  : item,
              ),
            );
          },
          (err) => {
            setPendingAttachments((prev) =>
              prev.map((item) =>
                item.localId === localId
                  ? {
                      ...item,
                      status: "error",
                      error: err instanceof Error ? err.message : String(err),
                    }
                  : item,
              ),
            );
          },
        );
      }
    },
    [activeThreadId],
  );

  const handleRemovePendingAttachment = useCallback((localId: string) => {
    const target = pendingAttachmentsRef.current.find((item) => item.localId === localId);
    setPendingAttachments((prev) => prev.filter((item) => item.localId !== localId));
    if (target?.record) {
      void deleteAttachment(target.record.id).catch(() => undefined);
    }
  }, []);

  const handleComposerPaste = useCallback(
    (event: React.ClipboardEvent) => {
      const clipboard = event.clipboardData;
      if (!clipboard) {
        return;
      }
      const imageFiles: File[] = [];
      for (const item of Array.from(clipboard.items)) {
        if (item.kind === "file" && item.type.startsWith("image/")) {
          const blob = item.getAsFile();
          if (blob) {
            const ext = item.type.split("/")[1]?.replace("jpeg", "jpg") || "png";
            const name =
              blob.name && blob.name !== "image.png"
                ? blob.name
                : `pasted-image-${Date.now()}.${ext}`;
            imageFiles.push(new File([blob], name, { type: item.type }));
          }
        }
      }
      if (imageFiles.length > 0) {
        event.preventDefault();
        handleFilesSelected(imageFiles);
      }
    },
    [handleFilesSelected],
  );

  const runStreamLoop = useCallback(
    async (
      threadId: string,
      prompt: string,
      attachments: AttachmentRecord[],
      streamRunner: (onEvent: (event: TurnEvent) => void) => Promise<void>,
    ): Promise<boolean> => {
      const mySeq = ++nextStreamSeqRef.current;
      streamSeqRef.current.set(threadId, mySeq);
      const isCurrent = () => streamSeqRef.current.get(threadId) === mySeq;
      const setLiveTurn = (update: LiveTurnState | null | ((prev: LiveTurnState | null) => LiveTurnState | null)) => {
        if (!isCurrent()) return;
        const prev = liveTurnsRef.current[threadId] ?? null;
        const next = typeof update === "function" ? update(prev) : update;
        const updated = { ...liveTurnsRef.current };
        if (next) {
          updated[threadId] = next;
        } else {
          delete updated[threadId];
        }
        liveTurnsRef.current = updated;
        setLiveTurns(updated);
      };
      schedulersRef.current.get(threadId)?.dispose();
      const scheduler = new StreamScheduler({
        onProseDelta: (_id, delta) => setLiveTurn((prev) =>
          prev ? { ...prev, assistantText: prev.assistantText + delta } : prev,
        ),
        onReasoningDelta: (_id, _idx, delta) => setLiveTurn((prev) =>
          prev ? { ...prev, reasoningText: prev.reasoningText + delta } : prev,
        ),
        onToolOutputDelta: (_id, delta) => setLiveTurn((prev) =>
          prev ? { ...prev, toolOutputText: prev.toolOutputText + delta } : prev,
        ),
      });
      schedulersRef.current.set(threadId, scheduler);
      const showError = (error: unknown) => {
        if (isCurrent() && activeThreadIdRef.current === threadId) {
          setBannerError(error instanceof Error ? error.message : String(error));
        }
      };
      if (activeThreadIdRef.current === threadId) {
        setBannerError(null);
        shouldAutoScrollRef.current = true;
      }
      setRunningThreads((prev) => new Set(prev).add(threadId));
      setLiveTurn({
        turnId: "pending",
        userText: prompt,
        attachments,
        reasoningText: "",
        assistantText: "",
        toolOutputText: "",
        pendingApprovals: [],
        artifacts: [],
        sources: [],
        memoryCitations: [],
        stage: "routing",
        route: null,
        status: "running",
        usage: null,
        error: null,
      });

      let completedHandled = false;
      let receivedCompletion = false;

      const finishTurnUi = () => {
        if (completedHandled || !isCurrent()) {
          return;
        }
        completedHandled = true;
        scheduler.dispose();
        schedulersRef.current.delete(threadId);
        setRunningThreads((prev) => {
          const next = new Set(prev);
          next.delete(threadId);
          return next;
        });
        if (activeThreadIdRef.current === threadId) setInspectedTurnId(null);
        void refreshThreadsAndSnapshot(threadId)
          .then(() => {
            if (isCurrent() && activeThreadIdRef.current === threadId) {
              void refreshMemorySnapshot({ waitForExtraction: true });
            }
          })
          .catch(showError)
          .finally(() => {
            if (isCurrent()) {
              setLiveTurn(null);
              streamSeqRef.current.delete(threadId);
            }
          });
      };

      try {
        await streamRunner((event) => {
          if (!isCurrent() || event.threadId !== threadId || receivedCompletion) {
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
                  ? { ...prev, turnId: event.turnId, route: event.route,
                      modelId: event.resolvedModelId, escalated: Boolean(event.escalatedFromModelId) }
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
            case "item/agentMessage/replace":
              // A verified draft was replaced wholesale by the repaired answer.
              scheduler.discardProse(event.itemId);
              setLiveTurn((prev) =>
                prev ? { ...prev, assistantText: event.text } : prev,
              );
              break;
            case "item/toolOutput/delta":
              scheduler.pushToolOutput(event.itemId, event.delta);
              break;
            case "item/artifact/delta":
              setLiveTurn((prev) => {
                if (!prev) return prev;
                const existing = prev.artifacts.find((a) => a.id === event.artifactId);
                return {
                  ...prev,
                  artifacts: existing
                    ? prev.artifacts.map((a) =>
                        a.id === event.artifactId ? { ...a, content: a.content + event.delta } : a,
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
            case "memory/applied":
              setLiveTurn((prev) =>
                prev
                  ? {
                      ...prev,
                      memoryCitations: event.citations,
                    }
                  : prev,
              );
              break;
            case "tool/approvalRequired":
              setLiveTurn((prev) => {
                if (!prev) return prev;
                if (
                  prev.pendingApprovals.some(
                    (a) => a.approvalId === event.approvalId,
                  )
                ) {
                  return prev;
                }
                return {
                  ...prev,
                  pendingApprovals: [
                    ...prev.pendingApprovals,
                    {
                      approvalId: event.approvalId,
                      itemId: event.itemId,
                      server: event.server,
                      toolName: event.toolName,
                      argsPreview: event.argsPreview,
                      reason: event.reason,
                    },
                  ],
                };
              });
              break;
            case "tool/approvalResolved":
              setLiveTurn((prev) =>
                prev
                  ? {
                      ...prev,
                      pendingApprovals: prev.pendingApprovals.filter(
                        (a) => a.approvalId !== event.approvalId,
                      ),
                    }
                  : prev,
              );
              break;
            case "turn/completed":
              receivedCompletion = true;
              scheduler.drainBefore(() => {
                if (!isCurrent()) {
                  return;
                }
                setLiveTurn((prev) =>
                  prev
                    ? {
                        ...prev,
                        pendingApprovals: [],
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
        if (isCurrent() && !receivedCompletion) {
          throw new Error("The response stream ended before the turn completed.");
        }
        return true;
      } catch (err) {
        if (!isCurrent() || receivedCompletion) {
          return true;
        }
        if (err instanceof DOMException && err.name === "AbortError") {
          scheduler.flushAll();
          finishTurnUi();
          return true;
        }
        showError(err);
        scheduler.flushAll();
        finishTurnUi();
        return false;
      }
    },
    [refreshMemorySnapshot, refreshThreadsAndSnapshot],
  );

  const handleSubmitPrompt = useCallback(
    async (
      prompt: string,
      options: SubmitPromptOptions = {},
    ): Promise<boolean> => {
      if (!prompt.trim()) {
        return true;
      }

      const fromComposer = options.fromComposer ?? true;
      const submittedThreadId = activeThreadId;
      const hasActiveStream =
        submittedThreadId !== null &&
        schedulersRef.current.has(submittedThreadId);
      const activeTurnId = submittedThreadId
        ? liveTurnsRef.current[submittedThreadId]?.turnId
        : undefined;

      const pendingSnapshot = fromComposer
        ? pendingAttachmentsRef.current
        : [];
      if (fromComposer && hasUploadingAttachments(pendingSnapshot)) {
        // Uploads are still in flight: keep the draft and attachments intact
        // instead of sending a partial message.
        return false;
      }
      if (hasActiveStream && (!activeTurnId || activeTurnId === "pending")) {
        if (fromComposer) {
          restoreDraft(composerDraftKey, prompt);
        }
        return false;
      }
      if (!fromComposer && hasActiveStream) {
        // Retries only start from an idle thread so they cannot race a stream.
        return false;
      }

      const readyAttachments = resolveSubmitAttachments(
        pendingSnapshot,
        options.attachments,
      );
      const attachmentIds = readyAttachments.map((att) => att.id);

      const consumePendingAttachments = () => {
        if (!fromComposer || pendingSnapshot.length === 0) {
          return;
        }
        // Remove only the uploads this submission actually sent; failed (and
        // newly added) entries stay in the composer so the user can retry or
        // remove them rather than losing them with the successful files.
        const sentLocalIds = new Set(
          submittedAttachmentLocalIds(pendingSnapshot, readyAttachments),
        );
        if (sentLocalIds.size === 0) {
          return;
        }
        setPendingAttachments((prev) =>
          prev.filter((item) => !sentLocalIds.has(item.localId)),
        );
      };

      const restoreFailedSend = (key: string) => {
        if (!fromComposer) {
          return;
        }
        restoreDraft(key, prompt);
        if (pendingSnapshot.length === 0) {
          return;
        }
        setPendingAttachments((prev) => {
          const present = new Set(prev.map((item) => item.localId));
          const missing = pendingSnapshot.filter(
            (item) => !present.has(item.localId),
          );
          return missing.length > 0 ? [...missing, ...prev] : prev;
        });
      };

      const showSubmitError = (err: unknown, threadId: string | null) => {
        if (threadId === null || activeThreadIdRef.current === threadId) {
          setBannerError(err instanceof Error ? err.message : String(err));
        }
      };

      if (hasActiveStream && submittedThreadId && activeTurnId) {
        const threadId = submittedThreadId;
        let response: Response;
        try {
          response = await openSteerTurnStream({
            threadId,
            expectedTurnId: activeTurnId,
            prompt,
            modelId: selectedModelId,
            verify,
            attachmentIds,
          });
        } catch (err) {
          // The server refused the steer before interrupting the active turn,
          // so keep that turn's scheduler, sequence, draft and uploads intact.
          showSubmitError(err, threadId);
          return false;
        }

        consumePendingAttachments();
        if (fromComposer) {
          clearAcceptedDrafts([composerDraftKey], prompt);
        }
        void runStreamLoop(
          threadId,
          prompt,
          readyAttachments,
          (onEvent) => consumeTurnStream(response, onEvent),
        ).then((ok) => {
          if (!ok) {
            restoreFailedSend(threadDraftKey(threadId));
          }
        }).catch((err) => {
          showSubmitError(err, threadId);
        });
        return true;
      }

      let threadId = submittedThreadId;
      const parentTurnId = branchParentTurnId ?? undefined;
      // The accepted prompt normally lives under the composer's current key.
      // Creating the thread below re-keys the composer, so both keys are
      // cleared once the request is accepted. If the request is rejected the
      // prompt is restored under the key the active composer now uses.
      let acceptedDraftKeys = fromComposer ? [composerDraftKey] : [];
      let failedDraftKey = composerDraftKey;
      if (!threadId) {
        const navigation = ++navigationRef.current;
        try {
          const created = await createThread(
            undefined,
            defaultMemoryMode,
            activeProjectId ?? null,
          );
          const createdThreadId = created.id;
          threadId = createdThreadId;
          setThreads((prev) => [
            created,
            ...prev.filter((thread) => thread.id !== created.id),
          ]);
          if (navigationRef.current === navigation) {
            if (fromComposer) {
              // Text typed while the thread was being created still lives
              // under the new-chat key. Move it to the thread's own draft
              // before navigation swaps the composer so it stays visible.
              const createdDraftKey = threadDraftKey(createdThreadId);
              setDrafts((prev) =>
                adoptCreatedThreadDraft(prev, composerDraftKey, createdDraftKey),
              );
              acceptedDraftKeys = [composerDraftKey, createdDraftKey];
              failedDraftKey = createdDraftKey;
            }
            setActiveThreadId(createdThreadId);
          }
        } catch (err) {
          setBannerError(err instanceof Error ? err.message : String(err));
          restoreFailedSend(composerDraftKey);
          return false;
        }
      }
      setBranchParentTurnId(null);

      let response: Response;
      try {
        response = await openTurnStream({
          threadId,
          prompt,
          parentTurnId,
          modelId: selectedModelId,
          verify,
          attachmentIds,
        });
      } catch (err) {
        showSubmitError(err, threadId);
        restoreFailedSend(failedDraftKey);
        return false;
      }

      consumePendingAttachments();
      if (fromComposer) {
        clearAcceptedDrafts(acceptedDraftKeys, prompt);
      }
      const streamThreadId = threadId;
      void runStreamLoop(
        streamThreadId,
        prompt,
        readyAttachments,
        (onEvent) => consumeTurnStream(response, onEvent),
      ).then((ok) => {
        if (!ok) {
          restoreFailedSend(threadDraftKey(streamThreadId));
        }
      }).catch((err) => {
        showSubmitError(err, streamThreadId);
      });
      return true;
    },
    [
      activeProjectId,
      activeThreadId,
      branchParentTurnId,
      clearAcceptedDrafts,
      composerDraftKey,
      defaultMemoryMode,
      restoreDraft,
      runStreamLoop,
      selectedModelId,
      setActiveThreadId,
      verify,
    ],
  );

  const handleInterrupt = useCallback(async () => {
    if (!activeThreadId) {
      return;
    }
    const turnId = liveTurnsRef.current[activeThreadId]?.turnId;
    await interruptTurn(activeThreadId, turnId === "pending" ? undefined : turnId);
  }, [activeThreadId]);

  const handleResolveApproval = useCallback(
    async (approvalId: string, decision: ToolApprovalDecision) => {
      if (!activeThreadId) {
        return;
      }
      setResolvingApprovalIds((prev) => new Set(prev).add(approvalId));
      try {
        await resolveToolApproval(activeThreadId, approvalId, decision);
      } catch (err) {
        if (activeThreadIdRef.current === activeThreadId) {
          setBannerError(err instanceof Error ? err.message : String(err));
        }
      } finally {
        setResolvingApprovalIds((prev) => {
          const next = new Set(prev);
          next.delete(approvalId);
          return next;
        });
      }
    },
    [activeThreadId],
  );

  const displayTurns = useMemo<DisplayTurn[]>(() => {
    const persisted = getActiveTurns(snapshot)
      .filter((turn) => !liveTurn || turn.id !== liveTurn.turnId)
      .map<DisplayTurn>((turn) => ({
        id: turn.id,
        modelId: turn.modelId,
        userText: turn.userText,
        attachments: turn.attachments ?? [],
        reasoningText: turn.items
          .filter((item) => item.kind === "reasoningSummary" || item.kind === "plan")
          .map((item) => item.content.text)
          .join(""),
        assistantText: turn.items
          .filter((item) => item.kind === "agentMessage")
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
        pendingApprovals: [],
        artifacts: turn.items
          .filter((item) => item.kind === "artifact")
          .map((item) => ({
            id: item.content.artifactId ?? item.id,
            mimeType: item.content.mimeType ?? "text/html",
            title: item.content.title ?? "Artifact",
            content: item.content.text,
          })),
        sources: turn.sources,
        memoryCitations: turn.memoryCitations ?? [],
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
        modelId: liveTurn.modelId,
        escalated: liveTurn.escalated,
        userText: liveTurn.userText,
        attachments: liveTurn.attachments,
        reasoningText: liveTurn.reasoningText,
        assistantText: liveTurn.assistantText,
        toolOutputText: liveTurn.toolOutputText,
        pendingApprovals: liveTurn.pendingApprovals,
        artifacts: liveTurn.artifacts,
        sources: liveTurn.sources,
        memoryCitations: liveTurn.memoryCitations,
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
    convertMessage: convertRuntimeMessage,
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

  useEffect(() => {
    const viewport = viewportRef.current;
    if (!viewport) return;

    const observer = new ResizeObserver(() => {
      if (shouldAutoScrollRef.current) {
        scrollToBottom("auto");
      } else {
        handleViewportScroll();
      }
    });
    observer.observe(viewport);
    return () => observer.disconnect();
  }, [isEmpty, handleViewportScroll, scrollToBottom]);

  const isUploadingAttachments = hasUploadingAttachments(pendingAttachments);

  const composerBlock = (variant: "hero" | "docked") => (
    <div className="w-full">
      {branchParentTurnId && (
        <div
          role="status"
          className="mb-2 flex items-center justify-between gap-2 rounded-xl border border-brand/30 bg-brand/10 px-3 py-1.5 text-xs text-brand"
        >
          <span className="flex items-center gap-1.5">
            <GitBranch className="h-3.5 w-3.5" />
            Next message branches from an earlier answer.
          </span>
          <button
            type="button"
            onClick={() => setBranchParentTurnId(null)}
            aria-label="Cancel branching"
            className="rounded p-0.5 hover:bg-brand/20"
          >
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      <Composer
        variant={variant}
        value={composerValue}
        onChange={setComposerValue}
        onSubmit={handleSubmitPrompt}
        isStreaming={isStreaming}
        steerReady={liveTurn ? liveTurn.turnId !== "pending" : false}
        onStop={() => void handleInterrupt()}
        verify={verify}
        onToggleVerify={() => setVerify((value) => !value)}
        attachments={pendingAttachments}
        isUploadingAttachments={isUploadingAttachments}
        onFilesSelected={handleFilesSelected}
        onRemoveAttachment={handleRemovePendingAttachment}
        onPaste={handleComposerPaste}
        focusSignal={composerFocusSignal}
        autoFocus={variant === "hero"}
      />
    </div>
  );

  const activeMemoryMode: ThreadMemoryMode =
    snapshot?.thread.memoryMode ?? defaultMemoryMode;
  const activeMemoryCount = useMemo(
    () =>
      (memorySnapshot?.facts ?? []).filter(
        (fact) => fact.validTo === null && fact.supersededById === null,
      ).length,
    [memorySnapshot],
  );
  const latestTurn = displayTurns.at(-1) ?? null;
  const inspectedTurn =
    (inspectedTurnId
      ? displayTurns.find((turn) => turn.id === inspectedTurnId)
      : null) ?? latestTurn;
  const isViewingLatestTurn =
    !inspectedTurn || !latestTurn || inspectedTurn.id === latestTurn.id;

  return (
    <AssistantRuntimeProvider runtime={runtime}>
      <div className="flex h-dvh w-full overflow-hidden bg-background text-foreground">
        {comparison && (
          <ModelComparison
            original={comparison.turn}
            activeLeaf={comparison.leaf}
            models={models}
            verify={verify}
            onSnapshot={setSnapshot}
            onClose={() => setComparison(undefined)}
          />
        )}
        <Sidebar
          open={sidebarOpen}
          projects={projects}
          activeProjectId={activeProjectId}
          threads={threads}
          activeThreadId={activeThreadId}
          runningThreadIds={runningThreads}
          skills={skills}
          onClose={() => setSidebarOpen(false)}
          onSelectProject={(projectId) => void handleSelectProject(projectId)}
          onCreateProject={handleCreateProject}
          onUpdateProject={handleUpdateProject}
          onDeleteProject={handleDeleteProject}
          onSelectThread={handleSelectThread}
          onCreateThread={(projectId) => void handleCreateThread(projectId)}
          onDeleteThread={handleDeleteThread}
        />

        <main className="relative flex min-w-0 flex-1 flex-col">
          <TopBar
            sidebarOpen={sidebarOpen}
            onToggleSidebar={() => setSidebarOpen((prev) => !prev)}
            models={models}
            selectedModelId={selectedModelId}
            onSelectModel={setSelectedModelId}
            memoryMode={activeMemoryMode}
            onChangeMemoryMode={(mode) => void handleChangeMemoryMode(mode)}
            memoryInspectorOpen={memoryInspectorOpen}
            activeMemoryCount={activeMemoryCount}
            onToggleMemoryInspector={() =>
              setMemoryInspectorOpen((prev) => !prev)
            }
            mcpServers={mcpServers}
            onMcpServersChange={setMcpServers}
            quota={quota}
            darkMode={darkMode}
            onToggleTheme={() => setDarkMode((prev) => !prev)}
          />

          {bannerError && (
            <div
              role="alert"
              className="flex items-center justify-between gap-2 border-b border-destructive/30 bg-destructive/10 px-4 py-2 text-xs text-destructive"
            >
              <span className="min-w-0 break-words">{bannerError}</span>
              <button
                type="button"
                onClick={() => setBannerError(null)}
                aria-label="Dismiss error"
                className="shrink-0 rounded p-1 hover:bg-destructive/15"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            </div>
          )}

          <div className="sr-only" role="status" aria-live="polite">
            {isStreaming ? "Anvil is responding." : ""}
          </div>

          <ThreadPrimitive.Root
            aria-label="Conversation"
            className={`relative flex min-h-0 flex-1 flex-col ${!isEmpty && !bannerError ? "-mt-7" : ""}`}
            onDragEnter={(e) => {
              if (!e.dataTransfer?.types.includes("Files")) return;
              e.preventDefault();
              dragDepthRef.current += 1;
              setIsDragOver(true);
            }}
            onDragOver={(e) => {
              if (!e.dataTransfer?.types.includes("Files")) return;
              e.preventDefault();
            }}
            onDragLeave={(e) => {
              if (!e.dataTransfer?.types.includes("Files")) return;
              dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
              if (dragDepthRef.current === 0) {
                setIsDragOver(false);
              }
            }}
            onDrop={(e) => {
              e.preventDefault();
              dragDepthRef.current = 0;
              setIsDragOver(false);
              if (e.dataTransfer?.files && e.dataTransfer.files.length > 0) {
                handleFilesSelected(e.dataTransfer.files);
              }
            }}
          >
            {isDragOver && (
              <div className="pointer-events-none absolute inset-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-brand/70 bg-background/80 backdrop-blur-sm">
                <div className="rounded-xl border border-border bg-card px-4 py-2 text-sm font-medium text-foreground shadow-lg">
                  Drop files or images to attach
                </div>
              </div>
            )}
            {isEmpty ? (
              <EmptyState
                composer={composerBlock("hero")}
                onPickPrompt={(prompt) => {
                  setComposerValue(prompt);
                  setComposerFocusSignal((value) => value + 1);
                }}
              />
            ) : (
              <>
                <div
                  ref={viewportRef}
                  onScroll={handleViewportScroll}
                  className={`min-h-0 flex-1 overflow-y-auto px-4 pb-8 sm:px-6 ${bannerError ? "pt-8" : "pt-[3.75rem]"}`}
                >
                  <div className="mx-auto max-w-[var(--content-width)] space-y-10">
                    {displayTurns.map((turn, index) => {
                      const persistedTurn = persistedById.get(turn.id);
                      const branchInfo = persistedTurn
                        ? getBranchInfo(snapshot, persistedTurn)
                        : undefined;
                      const isLast = index === displayTurns.length - 1;
                      const canCompare =
                        !isStreaming &&
                        persistedTurn?.status === "completed";
                      const canRetry =
                        isLast && !isStreaming && turn.status !== "running";
                      return (
                        <div key={turn.id} className="space-y-4">
                          <div className="flex justify-end">
                            <div className="max-w-[88%] whitespace-pre-wrap wrap-anywhere rounded-[1.25rem] rounded-br-md border border-border/80 bg-secondary px-4 py-2.5 text-[15px] leading-relaxed text-secondary-foreground sm:max-w-[85%]">
                              {turn.userText}
                              <AttachmentList attachments={turn.attachments} />
                            </div>
                          </div>

                          <div>
                            <div className="mb-2 flex min-w-0 items-center gap-2 text-xs text-muted-foreground">
                              <span className="anvil-brand-mark flex h-6 w-6 shrink-0 items-center justify-center rounded-lg">
                                <Hammer className="h-3 w-3" />
                              </span>
                              <span className="font-medium text-foreground">
                                Anvil
                              </span>
                              {turn.modelId && (
                                <span
                                  className="truncate"
                                  title={turn.modelId}
                                >
                                  · {turn.modelId.split("/").at(-1)}
                                  {turn.escalated ? " · escalated" : ""}
                                </span>
                              )}
                              {turn.isLive && isStreaming && (
                                <span className="ml-auto inline-flex items-center gap-1.5 text-[11px] text-brand">
                                  <span className="h-1.5 w-1.5 rounded-full bg-brand motion-safe:animate-pulse" />
                                  Responding
                                </span>
                              )}
                            </div>

                            <AssistantAnswer
                              turnId={turn.id}
                              text={turn.assistantText}
                              reasoningText={turn.reasoningText}
                              toolOutputText={turn.toolOutputText}
                              pendingApprovals={turn.pendingApprovals}
                              resolvingApprovalIds={resolvingApprovalIds}
                              artifacts={turn.artifacts}
                              sources={turn.sources}
                              memoryCitations={turn.memoryCitations}
                              stage={turn.stage}
                              route={turn.route}
                              status={turn.status}
                              usage={turn.usage}
                              error={turn.error}
                              branchInfo={branchInfo}
                              isStreaming={turn.isLive && isStreaming}
                              onResolveApproval={(approvalId, decision) =>
                                void handleResolveApproval(approvalId, decision)
                              }
                              onInspectMemory={handleInspectMemory}
                              onSelectBranch={handleSelectBranch}
                              onBranchFromHere={(id) => setBranchParentTurnId(id)}
                              onForkThread={handleForkThread}
                              onCompare={
                                canCompare && persistedTurn
                                  ? () =>
                                      setComparison({
                                        turn: persistedTurn,
                                        leaf:
                                          snapshot?.thread.activeLeafTurnId ??
                                          null,
                                      })
                                  : undefined
                              }
                              onRetry={
                                canRetry
                                  ? () =>
                                      void handleSubmitPrompt(turn.userText, {
                                        attachments: turn.attachments,
                                        fromComposer: false,
                                      })
                                  : undefined
                              }
                            />
                          </div>
                        </div>
                      );
                    })}
                  </div>
                </div>

                <div className="anvil-dock pointer-events-none relative z-10 -mt-5 shrink-0 px-3 pb-3 sm:px-4 sm:pb-4">
                  {!isNearBottom && (
                    <button
                      type="button"
                      onClick={() => {
                        shouldAutoScrollRef.current = true;
                        scrollToBottom("smooth");
                      }}
                      className="anvil-glass pointer-events-auto absolute bottom-full left-1/2 mb-2 inline-flex -translate-x-1/2 items-center gap-1.5 rounded-full px-3 py-1.5 text-xs font-medium text-foreground transition-colors hover:text-brand"
                    >
                      <ArrowDown className="h-3.5 w-3.5" />
                      Jump to latest
                    </button>
                  )}
                  <div className="pointer-events-auto mx-auto max-w-[var(--content-width)]">
                    {composerBlock("docked")}
                  </div>
                </div>
              </>
            )}
          </ThreadPrimitive.Root>
        </main>

        <MemoryInspector
          open={memoryInspectorOpen}
          snapshot={memorySnapshot}
          projects={projects}
          activeProjectId={activeProjectId}
          activeTurnCitations={inspectedTurn?.memoryCitations ?? []}
          activeTurnId={inspectedTurn?.id ?? null}
          isViewingLatestTurn={isViewingLatestTurn}
          highlightedMemoryId={highlightedMemoryId}
          onClose={() => setMemoryInspectorOpen(false)}
          onSaveProfile={async (patch) => {
            await updateUserProfile(patch);
            await refreshMemorySnapshot();
          }}
          onCreateFact={async (input) => {
            await createTemporalFact(input);
            await refreshMemorySnapshot();
          }}
          onUpdateFact={async (factId, patch) => {
            await updateTemporalFact(factId, patch);
            await refreshMemorySnapshot();
          }}
          onDeleteFact={async (factId) => {
            await deleteTemporalFact(factId);
            await refreshMemorySnapshot();
          }}
          onDeleteEpisode={async (episodeId) => {
            await deleteEpisode(episodeId);
            await refreshMemorySnapshot();
          }}
          onFeedback={async (input) => {
            await submitMemoryFeedback(input);
            await refreshMemorySnapshot();
          }}
        />
      </div>
    </AssistantRuntimeProvider>
  );
}
