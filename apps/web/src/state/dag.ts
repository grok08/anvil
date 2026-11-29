import type { ThreadSnapshot, TurnRecord } from "@anvil/protocol";

export interface BranchInfo {
  index: number;
  count: number;
  siblingTurnIds: string[];
}

export function getActiveTurns(snapshot: ThreadSnapshot | null): TurnRecord[] {
  if (!snapshot) {
    return [];
  }
  const byId = new Map(snapshot.turns.map((t) => [t.id, t]));
  return snapshot.activePathTurnIds
    .map((id) => byId.get(id))
    .filter((t): t is TurnRecord => t !== undefined);
}

export function getBranchInfo(
  snapshot: ThreadSnapshot | null,
  turn: TurnRecord,
): BranchInfo {
  if (!snapshot) {
    return { index: 0, count: 1, siblingTurnIds: [turn.id] };
  }
  const siblings = snapshot.turns
    .filter((candidate) => candidate.parentTurnId === turn.parentTurnId)
    .map((candidate) => candidate.id);
  const index = Math.max(0, siblings.indexOf(turn.id));
  return {
    index,
    count: Math.max(1, siblings.length),
    siblingTurnIds: siblings,
  };
}

export function findLatestLeafInSubtree(
  turns: readonly TurnRecord[],
  rootTurnId: string,
): string {
  const childrenByParent = new Map<string, TurnRecord[]>();
  for (const turn of turns) {
    if (turn.parentTurnId) {
      const list = childrenByParent.get(turn.parentTurnId) ?? [];
      list.push(turn);
      childrenByParent.set(turn.parentTurnId, list);
    }
  }

  let current = rootTurnId;
  const visited = new Set<string>();
  while (!visited.has(current)) {
    visited.add(current);
    const children = childrenByParent.get(current);
    if (!children || children.length === 0) {
      break;
    }
    current = children[children.length - 1]!.id;
  }
  return current;
}
