import {
  MemoryInspectorSnapshotSchema,
  parseTurnEventLine,
  ThreadSnapshotSchema,
  type FactBucket,
  type MemoryFeedbackVerdict,
  type MemoryInspectorSnapshot,
  type ModelProfile,
  type ProviderQuotaSummary,
  type SkillSummary,
  type StylePreferences,
  type ThreadMemoryMode,
  type ThreadSnapshot,
  type ThreadSummary,
  type TurnEvent,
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

export async function listThreads(): Promise<ThreadSummary[]> {
  const data = await readJson<{ threads: ThreadSummary[] }>(
    await fetch("/api/threads"),
  );
  return data.threads;
}

export async function createThread(
  title?: string,
  memoryMode?: ThreadMemoryMode,
): Promise<ThreadSummary> {
  const payload: Record<string, unknown> = {};
  if (title) payload.title = title;
  if (memoryMode) payload.memoryMode = memoryMode;
  const data = await readJson<{ thread: ThreadSummary }>(
    await fetch("/api/threads", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(payload),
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
}): Promise<MemoryInspectorSnapshot> {
  const url = options?.waitForExtraction ? "/api/memory?wait=1" : "/api/memory";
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

export async function streamTurn(input: {
  threadId: string;
  prompt: string;
  parentTurnId?: string | null;
  modelId?: string;
  signal?: AbortSignal;
  onEvent: (event: TurnEvent) => void;
}): Promise<void> {
  const response = await fetch(`/api/threads/${input.threadId}/turns`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      input: input.prompt,
      parentTurnId: input.parentTurnId,
      modelId: input.modelId,
    }),
    signal: input.signal,
  });
  await consumeSseStream(response, input.onEvent);
}

export async function steerTurnStream(input: {
  threadId: string;
  expectedTurnId: string;
  prompt: string;
  modelId?: string;
  signal?: AbortSignal;
  onEvent: (event: TurnEvent) => void;
}): Promise<void> {
  const response = await fetch(`/api/threads/${input.threadId}/steer`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      expectedTurnId: input.expectedTurnId,
      input: input.prompt,
      modelId: input.modelId,
    }),
    signal: input.signal,
  });
  await consumeSseStream(response, input.onEvent);
}
