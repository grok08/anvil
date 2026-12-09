import {
  createDefaultUserProfile,
  type EpisodicSummary,
  type MemoryFeedback,
  type MemoryFeedbackVerdict,
  type TemporalFact,
  type UserProfile,
} from "@anvil/protocol";
import type {
  FactUpdatePatch,
  MemoryStore,
  UpsertFactInput,
} from "./types.ts";
import { normalizeEntity, normalizeStatementKey } from "./vectors.ts";

function newId(prefix: string): string {
  return `${prefix}_${crypto.randomUUID().replace(/-/g, "").slice(0, 16)}`;
}

export class InMemoryStore implements MemoryStore {
  private readonly profiles = new Map<string, UserProfile>();
  private readonly facts = new Map<string, TemporalFact>();
  private readonly episodes = new Map<string, EpisodicSummary>();
  private readonly feedback = new Map<string, MemoryFeedback>();

  getUserProfile(userId: string): UserProfile {
    const existing = this.profiles.get(userId);
    if (existing) {
      return structuredClone(existing);
    }
    const created = createDefaultUserProfile(userId);
    this.profiles.set(userId, created);
    return structuredClone(created);
  }

  upsertUserProfile(profile: UserProfile): UserProfile {
    const saved: UserProfile = {
      userId: profile.userId,
      customInstructions: profile.customInstructions,
      expertiseMap: { ...profile.expertiseMap },
      stylePreferences: { ...profile.stylePreferences },
      updatedAt: profile.updatedAt || new Date().toISOString(),
    };
    this.profiles.set(saved.userId, saved);
    return structuredClone(saved);
  }

  listFacts(
    userId: string,
    options?: { activeOnly?: boolean; projectId?: string | null },
  ): TemporalFact[] {
    const activeOnly = options?.activeOnly ?? false;
    const hasProjectFilter = options !== undefined && options.projectId !== undefined;
    const filterProjectId = options?.projectId ?? null;
    const rows = Array.from(this.facts.values()).filter((fact) => {
      if (fact.userId !== userId) return false;
      if (hasProjectFilter) {
        const factProject = fact.projectId ?? null;
        if (filterProjectId === null) {
          if (factProject !== null) return false;
        } else if (factProject !== null && factProject !== filterProjectId) {
          return false;
        }
      }
      if (activeOnly && (fact.validTo !== null || fact.supersededById !== null)) {
        return false;
      }
      return true;
    });
    rows.sort((a, b) => Date.parse(b.validFrom) - Date.parse(a.validFrom));
    return rows.map((row) => ({ ...row }));
  }

  getFact(factId: string): TemporalFact | undefined {
    const found = this.facts.get(factId);
    return found ? { ...found } : undefined;
  }

  insertFact(fact: TemporalFact): TemporalFact {
    const copy: TemporalFact = { ...fact };
    this.facts.set(copy.id, copy);
    return { ...copy };
  }

  updateFact(
    factId: string,
    patch: FactUpdatePatch,
  ): TemporalFact | undefined {
    const existing = this.facts.get(factId);
    if (!existing) {
      return undefined;
    }
    const updated: TemporalFact = {
      ...existing,
      bucket: patch.bucket ?? existing.bucket,
      entity: patch.entity ?? existing.entity,
      statement: patch.statement ?? existing.statement,
      confidence: patch.confidence ?? existing.confidence,
      pinned: patch.pinned ?? existing.pinned,
      validTo: patch.validTo !== undefined ? patch.validTo : existing.validTo,
      supersededById:
        patch.supersededById !== undefined
          ? patch.supersededById
          : existing.supersededById,
    };
    this.facts.set(factId, updated);
    return { ...updated };
  }

  deleteFact(factId: string): boolean {
    return this.facts.delete(factId);
  }

  upsertFactWithSupersession(input: UpsertFactInput): {
    fact: TemporalFact;
    supersededIds: string[];
  } {
    const now = input.validFrom ?? new Date().toISOString();
    const targetProjectId = input.projectId ?? null;
    const targetEntity = normalizeEntity(input.entity);
    const targetKey = normalizeStatementKey(input.statement);
    const activeForEntity = Array.from(this.facts.values()).filter(
      (fact) =>
        fact.userId === input.userId &&
        (fact.projectId ?? null) === targetProjectId &&
        fact.validTo === null &&
        fact.supersededById === null &&
        normalizeEntity(fact.entity) === targetEntity,
    );

    const exactMatch = activeForEntity.find(
      (fact) => normalizeStatementKey(fact.statement) === targetKey,
    );
    if (exactMatch) {
      const reinforced: TemporalFact = {
        ...exactMatch,
        bucket:
          exactMatch.bucket === "SAVED_MEMORY" || input.bucket === "SAVED_MEMORY"
            ? "SAVED_MEMORY"
            : "GENERAL_MEMORY",
        confidence: Math.max(exactMatch.confidence, input.confidence),
        pinned: exactMatch.pinned || (input.pinned ?? false),
      };
      this.facts.set(reinforced.id, reinforced);
      return { fact: { ...reinforced }, supersededIds: [] };
    }

    const newFactId = input.id ?? newId("mem");
    const supersededIds: string[] = [];
    for (const prior of activeForEntity) {
      const superseded: TemporalFact = {
        ...prior,
        validTo: now,
        supersededById: newFactId,
        pinned: false,
      };
      this.facts.set(prior.id, superseded);
      supersededIds.push(prior.id);
    }

    const created: TemporalFact = {
      id: newFactId,
      userId: input.userId,
      projectId: targetProjectId,
      bucket: input.bucket,
      entity: input.entity.trim(),
      statement: input.statement.trim(),
      confidence: input.confidence,
      validFrom: now,
      validTo: null,
      supersededById: null,
      sourceTurnId: input.sourceTurnId ?? null,
      pinned: input.pinned ?? false,
    };
    this.facts.set(created.id, created);
    return { fact: { ...created }, supersededIds };
  }

  listEpisodes(
    userId: string,
    options?: { projectId?: string | null },
  ): EpisodicSummary[] {
    const hasProjectFilter = options !== undefined && options.projectId !== undefined;
    const filterProjectId = options?.projectId ?? null;
    const rows = Array.from(this.episodes.values()).filter((ep) => {
      if (ep.userId !== userId) return false;
      if (hasProjectFilter) {
        const epProject = ep.projectId ?? null;
        if (filterProjectId === null) {
          if (epProject !== null) return false;
        } else if (epProject !== null && epProject !== filterProjectId) {
          return false;
        }
      }
      return true;
    });
    rows.sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
    return rows.map((ep) => ({
      ...ep,
      topicTags: [...ep.topicTags],
      embedding: new Float32Array(ep.embedding),
    }));
  }

  insertEpisode(episode: EpisodicSummary): EpisodicSummary {
    const copy: EpisodicSummary = {
      ...episode,
      topicTags: [...episode.topicTags],
      embedding: new Float32Array(episode.embedding),
    };
    this.episodes.set(copy.id, copy);
    return {
      ...copy,
      topicTags: [...copy.topicTags],
      embedding: new Float32Array(copy.embedding),
    };
  }

  deleteEpisode(episodeId: string): boolean {
    return this.episodes.delete(episodeId);
  }

  listFeedback(userId: string): MemoryFeedback[] {
    const rows = Array.from(this.feedback.values()).filter(
      (fb) => fb.userId === userId,
    );
    rows.sort((a, b) => Date.parse(b.createdAt) - Date.parse(a.createdAt));
    return rows.map((row) => ({ ...row }));
  }

  recordFeedback(input: {
    userId: string;
    memoryId: string;
    turnId?: string | null;
    verdict: MemoryFeedbackVerdict;
    note?: string | null;
    createdAt?: string;
  }): MemoryFeedback {
    const entry: MemoryFeedback = {
      id: newId("mfb"),
      userId: input.userId,
      memoryId: input.memoryId,
      turnId: input.turnId ?? null,
      verdict: input.verdict,
      note: input.note ?? null,
      createdAt: input.createdAt ?? new Date().toISOString(),
    };
    this.feedback.set(entry.id, entry);
    return { ...entry };
  }
}
