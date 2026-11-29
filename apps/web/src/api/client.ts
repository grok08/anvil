import {
  parseTurnEventLine,
  ThreadSnapshotSchema,
  type ModelProfile,
  type ProviderQuotaSummary,
  type SkillSummary,
  type ThreadSnapshot,
  type ThreadSummary,
  type TurnEvent,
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

export async function createThread(title?: string): Promise<ThreadSummary> {
  const data = await readJson<{ thread: ThreadSummary }>(
    await fetch("/api/threads", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(title ? { title } : {}),
    }),
  );
  return data.thread;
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
