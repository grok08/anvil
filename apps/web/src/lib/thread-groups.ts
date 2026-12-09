import type { ThreadSummary } from "@anvil/protocol";

export interface ThreadGroup {
  key: "drafts" | "today" | "yesterday" | "week" | "month" | "older";
  label: string;
  threads: ThreadSummary[];
}

const DAY_MS = 24 * 60 * 60 * 1000;

function startOfDay(value: Date): number {
  return new Date(value.getFullYear(), value.getMonth(), value.getDate()).getTime();
}

export function threadTimestamp(thread: ThreadSummary): number {
  const updated = Date.parse(thread.updatedAt);
  if (!Number.isNaN(updated)) {
    return updated;
  }
  const created = Date.parse(thread.createdAt);
  return Number.isNaN(created) ? 0 : created;
}

export function isEmptyThread(thread: ThreadSummary): boolean {
  return thread.activeLeafTurnId === null;
}

/**
 * Groups chats by recency with empty drafts first, so a fresh chat is easy to
 * find and returning users can scan the last few conversations quickly.
 * Both the input order and the order inside each group stay newest-first.
 */
export function groupThreadsByRecency(
  threads: readonly ThreadSummary[],
  now: Date = new Date(),
): ThreadGroup[] {
  const sorted = [...threads].sort(
    (a, b) => threadTimestamp(b) - threadTimestamp(a),
  );
  const today = startOfDay(now);
  const groups: ThreadGroup[] = [
    { key: "drafts", label: "Drafts", threads: [] },
    { key: "today", label: "Today", threads: [] },
    { key: "yesterday", label: "Yesterday", threads: [] },
    { key: "week", label: "Previous 7 days", threads: [] },
    { key: "month", label: "Previous 30 days", threads: [] },
    { key: "older", label: "Older", threads: [] },
  ];
  const byKey = new Map(groups.map((group) => [group.key, group]));

  for (const thread of sorted) {
    let key: ThreadGroup["key"];
    if (isEmptyThread(thread)) {
      key = "drafts";
    } else {
      const time = threadTimestamp(thread);
      const days = Math.floor((today - startOfDay(new Date(time))) / DAY_MS);
      if (days <= 0) key = "today";
      else if (days === 1) key = "yesterday";
      else if (days < 7) key = "week";
      else if (days < 30) key = "month";
      else key = "older";
    }
    byKey.get(key)!.threads.push(thread);
  }

  return groups.filter((group) => group.threads.length > 0);
}

/**
 * Case-insensitive title search. When the query is empty the input is
 * returned unchanged.
 */
export function filterThreads(
  threads: readonly ThreadSummary[],
  query: string,
): ThreadSummary[] {
  const needle = query.trim().toLowerCase();
  if (!needle) {
    return [...threads];
  }
  return threads.filter((thread) =>
    thread.title.toLowerCase().includes(needle),
  );
}

export function groupLabelFor(thread: ThreadSummary, now: Date = new Date()): string {
  const group = groupThreadsByRecency([thread], now)[0];
  return group?.label ?? "Older";
}
