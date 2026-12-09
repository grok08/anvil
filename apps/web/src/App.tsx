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
  Paperclip,
  Square,
  X,
} from "lucide-react";
import {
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
  resolveToolApproval,
  revertThread,
  steerTurnStream,
  streamTurn,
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
  AttachmentBar,
  AttachmentList,
  type PendingAttachment,
} from "./components/AttachmentBar.tsx";
import type { DisplayArtifact } from "./components/artifact-document.ts";
import { MemoryInspector } from "./components/MemoryInspector.tsx";
import { ModelComparison } from "./components/ModelComparison.tsx";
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

export function App() {
  const [sidebarOpen, setSidebarOpen] = useState(true);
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
  const [activeThreadId, setActiveThreadId] = useState<string | null>(null);
  const [snapshot, setSnapshot] = useState<ThreadSnapshot | null>(null);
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
  const [liveTurn, setLiveTurn] = useState<LiveTurnState | null>(null);
  const [verify, setVerify] = useState(false);
  const [comparison, setComparison] = useState<{ turn: TurnRecord; leaf: string | null }>();
  const [isStreaming, setIsStreaming] = useState(false);
  const [branchParentTurnId, setBranchParentTurnId] = useState<string | null>(
    null,
  );
  const [steerInput, setSteerInput] = useState("");
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [isNearBottom, setIsNearBottom] = useState(true);
  const [pendingAttachments, setPendingAttachments] = useState<PendingAttachment[]>([]);
  const [isDragOver, setIsDragOver] = useState(false);

  const pendingAttachmentsRef = useRef<PendingAttachment[]>([]);
  pendingAttachmentsRef.current = pendingAttachments;
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const dragDepthRef = useRef(0);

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

  const refreshThreadsAndSnapshot = useCallback(
    async (threadIdToLoad?: string | null) => {
      const [updatedThreads, updatedProjects] = await Promise.all([
        listThreads(),
        listProjects().catch(() => projects),
      ]);
      setThreads(updatedThreads);
      setProjects(updatedProjects);
      const targetId =
        threadIdToLoad !== undefined ? threadIdToLoad : activeThreadId;
      if (targetId) {
        const nextSnap = await getThreadSnapshot(targetId);
        setSnapshot(nextSnap);
      } else {
        setSnapshot(null);
      }
      void refreshMemorySnapshot();
    },
    [activeThreadId, projects, refreshMemorySnapshot],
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
        if (existingThreads[0]) {
          setActiveThreadId(existingThreads[0].id);
          setSnapshot(await getThreadSnapshot(existingThreads[0].id));
        }
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
      }
    })();
  }, []);

  const handleSelectProject = useCallback(
    async (projectId: string | null) => {
      setActiveProjectId(projectId);
      setBannerError(null);
      setBranchParentTurnId(null);
      setInspectedTurnId(null);
      if (projectId) {
        const activeThread = threads.find((t) => t.id === activeThreadId);
        if (!activeThread || activeThread.projectId !== projectId) {
          const firstInProject = threads.find((t) => t.projectId === projectId);
          setActiveThreadId(firstInProject?.id ?? null);
          setLiveTurn(null);
          setSnapshot(
            firstInProject ? await getThreadSnapshot(firstInProject.id) : null,
          );
        }
      }
      await refreshMemorySnapshot({ projectId: projectId ?? undefined });
    },
    [activeThreadId, refreshMemorySnapshot, threads],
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
      setLiveTurn(null);
      setSnapshot(null);
      await refreshMemorySnapshot({ projectId: created.id });
    },
    [refreshMemorySnapshot],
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

  const handleSelectThread = useCallback(async (threadId: string) => {
    setBannerError(null);
    setBranchParentTurnId(null);
    setInspectedTurnId(null);
    setActiveThreadId(threadId);
    setLiveTurn(null);
    setSnapshot(await getThreadSnapshot(threadId));
    shouldAutoScrollRef.current = true;
  }, []);

  const handleCreateThread = useCallback(
    async (projectIdOverride?: string | null) => {
      setBannerError(null);
      setBranchParentTurnId(null);
      setInspectedTurnId(null);
      setLiveTurn(null);
      const targetProjectId =
        projectIdOverride !== undefined ? projectIdOverride : activeProjectId;
      const created = await createThread(
        undefined,
        defaultMemoryMode,
        targetProjectId ?? null,
      );
      setActiveThreadId(created.id);
      await refreshThreadsAndSnapshot(created.id);
    },
    [activeProjectId, defaultMemoryMode, refreshThreadsAndSnapshot],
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

      const finishTurnUi = () => {
        if (completedHandled || !isCurrent()) {
          return;
        }
        completedHandled = true;
        setIsStreaming(false);
        setInspectedTurnId(null);
        void refreshThreadsAndSnapshot(threadId).then(() => {
          if (isCurrent()) {
            setLiveTurn(null);
          }
          // Non-blocking second fetch waits for background preference extraction
          // so newly learned facts/episodes appear automatically in Memory Inspector.
          void refreshMemorySnapshot({ waitForExtraction: true });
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
    [refreshMemorySnapshot, refreshThreadsAndSnapshot],
  );

  const handleSubmitPrompt = useCallback(
    async (prompt: string) => {
      if (!prompt) {
        return;
      }

      const readyAttachments = pendingAttachmentsRef.current
        .filter((item): item is PendingAttachment & { record: AttachmentRecord } =>
          item.status === "ready" && Boolean(item.record),
        )
        .map((item) => item.record);
      const attachmentIds = readyAttachments.map((att) => att.id);
      if (pendingAttachmentsRef.current.length > 0) {
        setPendingAttachments([]);
      }

      if (
        isStreaming &&
        activeThreadId &&
        liveTurnRef.current &&
        liveTurnRef.current.turnId !== "pending"
      ) {
        const expectedTurnId = liveTurnRef.current.turnId;
        schedulerRef.current?.flushAll();
        await runStreamLoop(activeThreadId, prompt, readyAttachments, (onEvent) =>
          steerTurnStream({
            threadId: activeThreadId,
            expectedTurnId,
            prompt,
            modelId: selectedModelId,
            verify,
            attachmentIds,
            onEvent,
          }),
        );
        return;
      }

      let threadId = activeThreadId;
      if (!threadId) {
        const created = await createThread(
          undefined,
          defaultMemoryMode,
          activeProjectId ?? null,
        );
        threadId = created.id;
        setActiveThreadId(threadId);
      }

      const parentTurnId =
        branchParentTurnId !== null ? branchParentTurnId : undefined;
      setBranchParentTurnId(null);

      await runStreamLoop(threadId, prompt, readyAttachments, (onEvent) =>
        streamTurn({
          threadId,
          prompt,
          parentTurnId,
          modelId: selectedModelId,
          verify,
          attachmentIds,
          onEvent,
        }),
      );
    },
    [
      activeProjectId,
      activeThreadId,
      branchParentTurnId,
      defaultMemoryMode,
      isStreaming,
      runStreamLoop,
      selectedModelId,
      verify,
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

  const handleResolveApproval = useCallback(
    async (approvalId: string, decision: ToolApprovalDecision) => {
      if (!activeThreadId) {
        return;
      }
      setResolvingApprovalIds((prev) => new Set(prev).add(approvalId));
      try {
        await resolveToolApproval(activeThreadId, approvalId, decision);
      } catch (err) {
        setBannerError(err instanceof Error ? err.message : String(err));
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

  const isUploadingAttachments = pendingAttachments.some(
    (item) => item.status === "uploading",
  );

  const composerElement = (
    <div className="w-full">
      <input
        ref={fileInputRef}
        type="file"
        multiple
        className="hidden"
        onChange={(e) => {
          if (e.target.files) {
            handleFilesSelected(e.target.files);
          }
          e.target.value = "";
        }}
      />
      <AttachmentBar
        items={pendingAttachments}
        onRemove={handleRemovePendingAttachment}
      />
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
          <button
            type="button"
            onClick={() => fileInputRef.current?.click()}
            title="Attach files or images"
            aria-label="Attach files"
            className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
          >
            <Paperclip className="h-4 w-4" />
          </button>
          <ComposerPrimitive.Input
            rows={1}
            onPaste={handleComposerPaste}
            placeholder="Ask Anvil anything..."
            className="max-h-44 min-h-[2.25rem] flex-1 resize-none bg-transparent px-2 py-1.5 text-[15px] leading-relaxed text-foreground placeholder:text-muted-foreground focus:outline-none"
          />
          <button type="button" aria-pressed={verify} onClick={() => setVerify((value) => !value)}
            className={`h-9 rounded-xl px-2 text-xs ${verify ? "bg-accent text-foreground" : "text-muted-foreground hover:bg-muted"}`}>
            Verify
          </button>
          <ComposerPrimitive.Send
            disabled={isUploadingAttachments}
            className="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-primary text-primary-foreground transition-all hover:opacity-90 disabled:opacity-25"
          >
            <ArrowUp className="h-4 w-4" />
          </ComposerPrimitive.Send>
        </ComposerPrimitive.Root>
      )}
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
      <div className="flex h-screen w-screen overflow-hidden bg-background text-foreground">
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
          skills={skills}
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

          <ThreadPrimitive.Root
            className="relative flex min-h-0 flex-1 flex-col"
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
              <div className="pointer-events-none absolute inset-3 z-30 flex items-center justify-center rounded-2xl border-2 border-dashed border-amber-500/70 bg-background/80 backdrop-blur-sm">
                <div className="rounded-xl border border-border bg-card px-4 py-2 text-sm font-medium text-foreground shadow-lg">
                  Drop files or images to attach
                </div>
              </div>
            )}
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
                              <AttachmentList attachments={turn.attachments} />
                            </div>
                          </div>

                          {turn.modelId && (
                            <p className="text-xs text-muted-foreground">
                              {turn.modelId.split("/").at(-1)}{turn.escalated ? " · escalated" : ""}
                            </p>
                          )}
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
                          />
                          {!isStreaming && persistedTurn?.status === "completed" && (
                            <button type="button" onClick={() => setComparison({
                              turn: persistedTurn, leaf: snapshot?.thread.activeLeafTurnId ?? null,
                            })} className="rounded-md px-2 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground">
                              Compare with…
                            </button>
                          )}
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
