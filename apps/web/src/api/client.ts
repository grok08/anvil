import {
  AttachmentRecordSchema,
  CopilotDeviceFlowStartSchema,
  CopilotDeviceFlowPollSchema,
  McpServerStatusSchema,
  ProviderAuthStatusSchema,
  ProjectSchema,
  MemoryInspectorSnapshotSchema,
  parseTurnEventLine,
  ThreadSnapshotSchema,
  type AttachmentRecord,
  type FactBucket,
  type McpServerStatus,
  type MemoryFeedbackVerdict,
  type MemoryInspectorSnapshot,
  type ModelProfile,
  type Project,
  type ProviderQuotaSummary,
  type SkillSummary,
  type StylePreferences,
  type ThreadMemoryMode,
  type ThreadSnapshot,
  type ThreadSummary,
  type ToolApprovalDecision,
  type TurnEvent,
  type UpdateMcpServerRequest,
  type UserProfile,
  type ExpertiseLevel,
} from "@anvil/protocol";

export interface ModelsResponse {
  defaultModelId: string;
  models: ModelProfile[];
  skills: SkillSummary[];
  quota: ProviderQuotaSummary | null;
}

async function readJson<T>(response: Response): Promise<T> {
  if (!response.ok) {
    let message = `Request failed (${response.status})`;
    try {
      const body = (await response.json()) as { message?: string };
      if (body.message) {
        message = body.message;
      }
    } catch {
      // ignore non-json errors
    }
    throw new Error(message);
  }
  return (await response.json()) as T;
}

async function consumeSseStream(
  response: Response,
  onEvent: (event: TurnEvent) => void,
): Promise<void> {
  if (!response.ok) {
    await readJson(response);
  }
  if (!response.body) {
    return;
  }

  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";

  const flushBlock = (block: string): void => {
    const dataLines = block
      .split(/\r?\n/)
      .filter((line) => line.startsWith("data:"))
      .map((line) => line.slice(5).trim());
    if (dataLines.length > 0) {
      onEvent(parseTurnEventLine(dataLines.join("\n")));
    }
  };

  while (true) {
    const { value, done } = await reader.read();
    if (done) {
      break;
    }
    buffer += decoder.decode(value, { stream: true });
    const blocks = buffer.split(/\r?\n\r?\n/);
    buffer = blocks.pop() ?? "";
    for (const block of blocks) {
      flushBlock(block);
    }
  }

  buffer += decoder.decode();
  if (buffer.trim()) {
    flushBlock(buffer);
  }
}

export async function fetchModels(): Promise<ModelsResponse> {
  return readJson<ModelsResponse>(await fetch("/api/models"));
}

export async function fetchProviderAuth() {
  return ProviderAuthStatusSchema.array().parse(
    (await readJson<{ providers: unknown }>(await fetch("/api/providers/auth"))).providers,
  );
}

const copilotPath = "/api/providers/github-copilot";

export async function startCopilotDeviceFlow() {
  return CopilotDeviceFlowStartSchema.parse(await readJson(
    await fetch(copilotPath + "/device/start", { method: "POST" }),
  ));
}

export async function pollCopilotDeviceFlow(deviceCode: string, signal: AbortSignal) {
  return CopilotDeviceFlowPollSchema.parse(await readJson(
    await fetch(copilotPath + "/device/poll", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ deviceCode }),
      signal,
    }),
  ));
}

export async function disconnectCopilot() {
  await readJson(await fetch(copilotPath + "/auth", { method: "DELETE" }));
}

export async function fetchMcpServers(): Promise<McpServerStatus[]> {
  const data = await readJson<{ servers: unknown }>(
    await fetch("/api/mcp/servers"),
  );
  return McpServerStatusSchema.array().parse(data.servers);
}

export async function reloadMcpServers(): Promise<McpServerStatus[]> {
  const data = await readJson<{ servers: unknown }>(
    await fetch("/api/mcp/reload", { method: "POST" }),
  );
  return McpServerStatusSchema.array().parse(data.servers);
}

export async function updateMcpServer(
  name: string,
  patch: UpdateMcpServerRequest,
): Promise<McpServerStatus[]> {
  const data = await readJson<{ servers: unknown }>(
    await fetch(`/api/mcp/servers/${encodeURIComponent(name)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  );
  return McpServerStatusSchema.array().parse(data.servers);
}

export async function resolveToolApproval(
  threadId: string,
  approvalId: string,
  decision: ToolApprovalDecision,
): Promise<{ resolved: boolean }> {
  return readJson<{ resolved: boolean }>(
    await fetch(
      `/api/threads/${encodeURIComponent(threadId)}/approvals/${encodeURIComponent(approvalId)}`,
      {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ decision }),
      },
    ),
  );
}

export async function listProjects(): Promise<Project[]> {
  const data = await readJson<{ projects: unknown }>(
    await fetch("/api/projects"),
  );
  return ProjectSchema.array().parse(data.projects);
}

export async function createProject(input: {
  name: string;
  description?: string;
  customInstructions?: string;
}): Promise<Project> {
  const data = await readJson<{ project: unknown }>(
    await fetch("/api/projects", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
  return ProjectSchema.parse(data.project);
}

export async function updateProject(
  projectId: string,
  patch: {
    name?: string;
    description?: string;
    customInstructions?: string;
  },
): Promise<Project> {
  const data = await readJson<{ project: unknown }>(
    await fetch(`/api/projects/${encodeURIComponent(projectId)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  );
  return ProjectSchema.parse(data.project);
}

export async function deleteProject(projectId: string): Promise<void> {
  await readJson(
    await fetch(`/api/projects/${encodeURIComponent(projectId)}`, {
      method: "DELETE",
    }),
  );
}

export async function listThreads(): Promise<ThreadSummary[]> {
  const data = await readJson<{ threads: ThreadSummary[] }>(
    await fetch("/api/threads"),
  );
  return data.threads;
}

export async function createThread(
  title?: string,
  memoryMode?: ThreadMemoryMode,
  projectId?: string | null,
): Promise<ThreadSummary> {
  const payload: Record<string, unknown> = {};
  if (title) payload.title = title;
  if (memoryMode) payload.memoryMode = memoryMode;
  if (projectId !== undefined) payload.projectId = projectId;
  const data = await readJson<{ thread: ThreadSummary }>(
    await fetch("/api/threads", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
    }),
  );
  return data.thread;
}

export async function updateThread(
  threadId: string,
  patch: {
    title?: string;
    memoryMode?: ThreadMemoryMode;
    projectId?: string | null;
  },
): Promise<ThreadSummary> {
  const data = await readJson<{ thread: ThreadSummary }>(
    await fetch(`/api/threads/${encodeURIComponent(threadId)}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  );
  return data.thread;
}

export async function updateThreadMemoryMode(
  threadId: string,
  memoryMode: ThreadMemoryMode,
): Promise<ThreadSummary> {
  const data = await readJson<{ thread: ThreadSummary }>(
    await fetch(`/api/threads/${threadId}/memory-mode`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ memoryMode }),
    }),
  );
  return data.thread;
}

export async function fetchMemorySnapshot(options?: {
  waitForExtraction?: boolean;
  projectId?: string | null;
}): Promise<MemoryInspectorSnapshot> {
  const params = new URLSearchParams();
  if (options?.waitForExtraction) params.set("wait", "1");
  if (options?.projectId !== undefined) {
    params.set("projectId", options.projectId === null ? "global" : options.projectId);
  }
  const qs = params.toString();
  const url = qs ? `/api/memory?${qs}` : "/api/memory";
  const raw = await readJson<unknown>(await fetch(url));
  return MemoryInspectorSnapshotSchema.parse(raw);
}

export async function updateUserProfile(patch: {
  customInstructions?: string;
  expertiseMap?: Record<string, ExpertiseLevel>;
  stylePreferences?: Partial<StylePreferences>;
}): Promise<UserProfile> {
  const data = await readJson<{ profile: UserProfile }>(
    await fetch("/api/memory/profile", {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  );
  return data.profile;
}

export async function createTemporalFact(input: {
  bucket?: FactBucket;
  projectId?: string | null;
  entity: string;
  statement: string;
  confidence?: number;
  pinned?: boolean;
}): Promise<void> {
  await readJson(
    await fetch("/api/memory/facts", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function updateTemporalFact(
  factId: string,
  patch: {
    bucket?: FactBucket;
    entity?: string;
    statement?: string;
    confidence?: number;
    pinned?: boolean;
    archived?: boolean;
  },
): Promise<void> {
  await readJson(
    await fetch(`/api/memory/facts/${factId}`, {
      method: "PATCH",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(patch),
    }),
  );
}

export async function deleteTemporalFact(factId: string): Promise<void> {
  await readJson(
    await fetch(`/api/memory/facts/${factId}`, { method: "DELETE" }),
  );
}

export async function deleteEpisode(episodeId: string): Promise<void> {
  await readJson(
    await fetch(`/api/memory/episodes/${episodeId}`, { method: "DELETE" }),
  );
}

export async function submitMemoryFeedback(input: {
  memoryId: string;
  turnId?: string | null;
  verdict: MemoryFeedbackVerdict;
  note?: string | null;
}): Promise<void> {
  await readJson(
    await fetch("/api/memory/feedback", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(input),
    }),
  );
}

export async function getThreadSnapshot(
  threadId: string,
): Promise<ThreadSnapshot> {
  const raw = await readJson<unknown>(await fetch(`/api/threads/${threadId}`));
  return ThreadSnapshotSchema.parse(raw);
}

export async function deleteThread(threadId: string): Promise<void> {
  await readJson(await fetch(`/api/threads/${threadId}`, { method: "DELETE" }));
}

export async function revertThread(
  threadId: string,
  toTurnId: string | null,
): Promise<ThreadSnapshot> {
  const raw = await readJson<unknown>(
    await fetch(`/api/threads/${threadId}/revert`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ toTurnId }),
    }),
  );
  return ThreadSnapshotSchema.parse(raw);
}

export async function forkThread(
  threadId: string,
  fromTurnId: string | null,
  title?: string,
): Promise<ThreadSnapshot> {
  const raw = await readJson<unknown>(
    await fetch(`/api/threads/${threadId}/fork`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ fromTurnId, title }),
    }),
  );
  return ThreadSnapshotSchema.parse(raw);
}

export async function interruptTurn(
  threadId: string,
  turnId?: string,
): Promise<boolean> {
  const data = await readJson<{ interrupted: boolean }>(
    await fetch(`/api/threads/${threadId}/interrupt`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(turnId ? { turnId } : {}),
    }),
  );
  return data.interrupted;
}

export async function uploadAttachment(
  file: File,
  threadId?: string,
): Promise<AttachmentRecord> {
  const form = new FormData();
  form.append("file", file, file.name);
  if (threadId) {
    form.append("threadId", threadId);
  }
  const data = await readJson<{ attachment: unknown }>(
    await fetch("/api/attachments", {
      method: "POST",
      body: form,
    }),
  );
  return AttachmentRecordSchema.parse(data.attachment);
}

export async function deleteAttachment(id: string): Promise<void> {
  await readJson(await fetch(`/api/attachments/${id}`, { method: "DELETE" }));
}

export interface TurnStreamRequest {
  threadId: string;
  prompt: string;
  parentTurnId?: string | null;
  modelId?: string;
  verify?: boolean;
  readOnlyMemory?: boolean;
  attachmentIds?: string[];
  signal?: AbortSignal;
}

export interface SteerStreamRequest {
  threadId: string;
  expectedTurnId: string;
  prompt: string;
  modelId?: string;
  verify?: boolean;
  attachmentIds?: string[];
  signal?: AbortSignal;
}

/**
 * Opens a turn's SSE response and resolves only once the server has accepted
 * it. Rejections surface here, before any stream lifecycle is adopted, so a
 * refused steer cannot supersede the turn that is still running.
 */
export async function openTurnStream(
  input: TurnStreamRequest,
): Promise<Response> {
  const response = await fetch(`/api/threads/${input.threadId}/turns`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      input: input.prompt,
      parentTurnId: input.parentTurnId,
      modelId: input.modelId,
      flags: input.verify ? { selectiveVerify: true } : undefined,
      readOnlyMemory: input.readOnlyMemory,
      attachmentIds:
        input.attachmentIds && input.attachmentIds.length > 0
          ? input.attachmentIds
          : undefined,
    }),
    signal: input.signal,
  });
  if (!response.ok) {
    await readJson(response);
  }
  return response;
}

export async function openSteerTurnStream(
  input: SteerStreamRequest,
): Promise<Response> {
  const response = await fetch(`/api/threads/${input.threadId}/steer`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      expectedTurnId: input.expectedTurnId,
      input: input.prompt,
      modelId: input.modelId,
      flags: input.verify ? { selectiveVerify: true } : undefined,
      attachmentIds:
        input.attachmentIds && input.attachmentIds.length > 0
          ? input.attachmentIds
          : undefined,
    }),
    signal: input.signal,
  });
  if (!response.ok) {
    await readJson(response);
  }
  return response;
}

export async function consumeTurnStream(
  response: Response,
  onEvent: (event: TurnEvent) => void,
): Promise<void> {
  await consumeSseStream(response, onEvent);
}

export async function streamTurn(
  input: TurnStreamRequest & { onEvent: (event: TurnEvent) => void },
): Promise<void> {
  const response = await openTurnStream(input);
  await consumeTurnStream(response, input.onEvent);
}
