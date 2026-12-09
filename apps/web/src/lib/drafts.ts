/**
 * Per-conversation draft persistence.
 *
 * A new chat lives only in the browser until its first message is sent, so the
 * draft belongs to a synthetic key rather than a server thread id. Drafts are
 * kept in sessionStorage so a reload or navigation between chats never loses
 * typed text, while nothing is written to the server.
 */
export const DRAFT_STORAGE_KEY = "anvil:drafts:v1";

export type DraftMap = Record<string, string>;

export function newChatDraftKey(projectId: string | null | undefined): string {
  return `new:${projectId ?? "all"}`;
}

export function threadDraftKey(threadId: string | null | undefined): string {
  return threadId ? `thread:${threadId}` : newChatDraftKey(null);
}

/**
 * Removes empty entries so the persisted map cannot grow without bound.
 */
export function compactDrafts(drafts: DraftMap): DraftMap {
  const next: DraftMap = {};
  for (const [key, value] of Object.entries(drafts)) {
    if (value.trim().length > 0) {
      next[key] = value;
    }
  }
  return next;
}

/**
 * Clears the draft that was just accepted for sending, but only while its text
 * still matches what was sent. Text typed while the request was in flight is
 * preserved, as are drafts for every other conversation.
 */
export function clearSentDraft(
  drafts: DraftMap,
  key: string,
  sentPrompt: string,
): DraftMap {
  const current = drafts[key];
  if (current === undefined || current.trim() !== sentPrompt.trim()) {
    return drafts;
  }
  const next = { ...drafts };
  delete next[key];
  return next;
}

/**
 * Adopts the transient new-chat draft into the thread created by its first
 * submission.
 *
 * The composer is keyed by conversation, so navigating from the new chat to
 * the freshly created thread swaps the key. Any text typed while the thread
 * was being created (including a rejected first send) would otherwise be
 * stranded under the old key and invisible in the active thread. The draft is
 * moved, not copied, so it cannot later reappear as a duplicate; an existing
 * thread draft is never overwritten, and unrelated drafts are untouched.
 */
export function adoptCreatedThreadDraft(
  drafts: DraftMap,
  fromKey: string,
  toKey: string,
): DraftMap {
  if (fromKey === toKey) {
    return drafts;
  }
  const source = drafts[fromKey];
  if (source === undefined || source.trim().length === 0) {
    return drafts;
  }
  const target = drafts[toKey];
  if (target !== undefined && target.trim().length > 0) {
    return drafts;
  }
  const next = { ...drafts };
  next[toKey] = source;
  delete next[fromKey];
  return next;
}

function storageOrNull(): Storage | null {
  try {
    if (typeof window === "undefined" || !window.sessionStorage) {
      return null;
    }
    return window.sessionStorage;
  } catch {
    return null;
  }
}

export function readStoredDrafts(storage: Storage | null = storageOrNull()): DraftMap {
  if (!storage) {
    return {};
  }
  try {
    const raw = storage.getItem(DRAFT_STORAGE_KEY);
    if (!raw) {
      return {};
    }
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {};
    }
    const drafts: DraftMap = {};
    for (const [key, value] of Object.entries(parsed)) {
      if (typeof value === "string" && value.length > 0) {
        drafts[key] = value;
      }
    }
    return drafts;
  } catch {
    return {};
  }
}

export function writeStoredDrafts(
  drafts: DraftMap,
  storage: Storage | null = storageOrNull(),
): void {
  if (!storage) {
    return;
  }
  try {
    storage.setItem(DRAFT_STORAGE_KEY, JSON.stringify(compactDrafts(drafts)));
  } catch {
    // Storage can be unavailable or full; drafts still live in React state.
  }
}
