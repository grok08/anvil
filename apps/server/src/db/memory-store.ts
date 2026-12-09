import {
  bytesToFloat32,
  float32ToBytes,
  normalizeEntity,
  normalizeStatementKey,
  type FactUpdatePatch,
  type MemoryStore,
  type UpsertFactInput,
} from "@anvil/memory";
import {
  createDefaultUserProfile,
  ExpertiseLevelSchema,
  FactBucketSchema,
  MemoryFeedbackVerdictSchema,
  StylePreferencesSchema,
  type EpisodicSummary,
  type MemoryFeedback,
  type MemoryFeedbackVerdict,
  type TemporalFact,
  type UserProfile,
} from "@anvil/protocol";
import { and, desc, eq, isNull, or } from "drizzle-orm";
import type { DagRepository } from "./repository.ts";
import {
  episodicSummariesTable,
  memoryFeedbackTable,
  temporalFactsTable,
  userProfilesTable,
} from "./schema.ts";
import { z } from "zod";

function newId(prefix: string): string {
  return `${prefix}_${crypto.randomUUID().replace(/-/g, "").slice(0, 16)}`;
}

const ExpertiseMapSchema = z.record(z.string(), ExpertiseLevelSchema);
const TopicTagsSchema = z.array(z.string().min(1));

export class SqliteMemoryStore implements MemoryStore {
  private readonly repo: DagRepository;

  constructor(repo: DagRepository) {
    this.repo = repo;
  }

  getUserProfile(userId: string): UserProfile {
    const row = this.repo.db
      .select()
      .from(userProfilesTable)
      .where(eq(userProfilesTable.userId, userId))
      .get();

    if (!row) {
      const created = createDefaultUserProfile(userId);
      this.upsertUserProfile(created);
      return created;
    }

    return {
      userId: row.userId,
      customInstructions: row.customInstructions,
      expertiseMap: ExpertiseMapSchema.parse(JSON.parse(row.expertiseMapJson)),
      stylePreferences: StylePreferencesSchema.parse(
        JSON.parse(row.stylePreferencesJson),
      ),
      updatedAt: row.updatedAt,
    };
  }

  upsertUserProfile(profile: UserProfile): UserProfile {
    const updatedAt = profile.updatedAt || new Date().toISOString();
    const record = {
      userId: profile.userId,
      customInstructions: profile.customInstructions,
      expertiseMapJson: JSON.stringify(profile.expertiseMap),
      stylePreferencesJson: JSON.stringify(profile.stylePreferences),
      updatedAt,
    };

    const existing = this.repo.db
      .select({ userId: userProfilesTable.userId })
      .from(userProfilesTable)
      .where(eq(userProfilesTable.userId, profile.userId))
      .get();

    if (existing) {
      this.repo.db
        .update(userProfilesTable)
        .set({
          customInstructions: record.customInstructions,
          expertiseMapJson: record.expertiseMapJson,
          stylePreferencesJson: record.stylePreferencesJson,
          updatedAt: record.updatedAt,
        })
        .where(eq(userProfilesTable.userId, profile.userId))
        .run();
    } else {
      this.repo.db.insert(userProfilesTable).values(record).run();
    }

    return {
      userId: profile.userId,
      customInstructions: profile.customInstructions,
      expertiseMap: { ...profile.expertiseMap },
      stylePreferences: { ...profile.stylePreferences },
      updatedAt,
    };
  }

  private toFact(row: typeof temporalFactsTable.$inferSelect): TemporalFact {
    return {
      id: row.id,
      userId: row.userId,
      projectId: row.projectId ?? null,
      bucket: FactBucketSchema.parse(row.bucket),
      entity: row.entity,
      statement: row.statement,
      confidence: row.confidence,
      validFrom: row.validFrom,
      validTo: row.validTo,
      supersededById: row.supersededById,
      sourceTurnId: row.sourceTurnId,
      pinned: row.pinned !== 0,
    };
  }

  listFacts(
    userId: string,
    options?: { activeOnly?: boolean; projectId?: string | null },
  ): TemporalFact[] {
    const whereClause =
      options === undefined || options.projectId === undefined
        ? eq(temporalFactsTable.userId, userId)
        : options.projectId === null
          ? and(
              eq(temporalFactsTable.userId, userId),
              isNull(temporalFactsTable.projectId),
            )
          : and(
              eq(temporalFactsTable.userId, userId),
              or(
                isNull(temporalFactsTable.projectId),
                eq(temporalFactsTable.projectId, options.projectId),
              ),
            );
    const rows = this.repo.db
      .select()
      .from(temporalFactsTable)
      .where(whereClause)
      .orderBy(desc(temporalFactsTable.validFrom))
      .all();

    const mapped = rows.map((row) => this.toFact(row));
    if (options?.activeOnly) {
      return mapped.filter(
        (fact) => fact.validTo === null && fact.supersededById === null,
      );
    }
    return mapped;
  }

  getFact(factId: string): TemporalFact | undefined {
    const row = this.repo.db
      .select()
      .from(temporalFactsTable)
      .where(eq(temporalFactsTable.id, factId))
      .get();
    return row ? this.toFact(row) : undefined;
  }

  insertFact(fact: TemporalFact): TemporalFact {
    this.repo.db
      .insert(temporalFactsTable)
      .values({
        id: fact.id,
        userId: fact.userId,
        projectId: fact.projectId ?? null,
        bucket: fact.bucket,
        entity: fact.entity,
        statement: fact.statement,
        confidence: fact.confidence,
        validFrom: fact.validFrom,
        validTo: fact.validTo,
        supersededById: fact.supersededById,
        sourceTurnId: fact.sourceTurnId,
        pinned: fact.pinned ? 1 : 0,
      })
      .run();
    return { ...fact, projectId: fact.projectId ?? null };
  }

  updateFact(factId: string, patch: FactUpdatePatch): TemporalFact | undefined {
    const existing = this.getFact(factId);
    if (!existing) {
      return undefined;
    }
    const next: TemporalFact = {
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

    this.repo.db
      .update(temporalFactsTable)
      .set({
        bucket: next.bucket,
        entity: next.entity,
        statement: next.statement,
        confidence: next.confidence,
        pinned: next.pinned ? 1 : 0,
        validTo: next.validTo,
        supersededById: next.supersededById,
      })
      .where(eq(temporalFactsTable.id, factId))
      .run();

    return next;
  }

  deleteFact(factId: string): boolean {
    const existing = this.getFact(factId);
    if (!existing) {
      return false;
    }
    this.repo.db
      .delete(temporalFactsTable)
      .where(eq(temporalFactsTable.id, factId))
      .run();
    return true;
  }

  upsertFactWithSupersession(input: UpsertFactInput): {
    fact: TemporalFact;
    supersededIds: string[];
  } {
    const now = input.validFrom ?? new Date().toISOString();
    const targetProjectId = input.projectId ?? null;
    const targetEntity = normalizeEntity(input.entity);
    const targetKey = normalizeStatementKey(input.statement);
    const active = this.listFacts(input.userId, {
      activeOnly: true,
      projectId: targetProjectId,
    }).filter(
      (fact) =>
        (fact.projectId ?? null) === targetProjectId &&
        normalizeEntity(fact.entity) === targetEntity,
    );

    const exact = active.find(
      (fact) => normalizeStatementKey(fact.statement) === targetKey,
    );
    if (exact) {
      const updated = this.updateFact(exact.id, {
        bucket:
          exact.bucket === "SAVED_MEMORY" || input.bucket === "SAVED_MEMORY"
            ? "SAVED_MEMORY"
            : "GENERAL_MEMORY",
        confidence: Math.max(exact.confidence, input.confidence),
        pinned: exact.pinned || (input.pinned ?? false),
      })!;
      return { fact: updated, supersededIds: [] };
    }

    const newFactId = input.id ?? newId("mem");
    const supersededIds: string[] = [];
    for (const prior of active) {
      this.updateFact(prior.id, {
        validTo: now,
        supersededById: newFactId,
        pinned: false,
      });
      supersededIds.push(prior.id);
    }

    const created = this.insertFact({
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
    });

    return { fact: created, supersededIds };
  }

  listEpisodes(
    userId: string,
    options?: { projectId?: string | null },
  ): EpisodicSummary[] {
    const whereClause =
      options === undefined || options.projectId === undefined
        ? eq(episodicSummariesTable.userId, userId)
        : options.projectId === null
          ? and(
              eq(episodicSummariesTable.userId, userId),
              isNull(episodicSummariesTable.projectId),
            )
          : and(
              eq(episodicSummariesTable.userId, userId),
              or(
                isNull(episodicSummariesTable.projectId),
                eq(episodicSummariesTable.projectId, options.projectId),
              ),
            );
    const rows = this.repo.db
      .select()
      .from(episodicSummariesTable)
      .where(whereClause)
      .orderBy(desc(episodicSummariesTable.createdAt))
      .all();

    return rows.map((row) => ({
      id: row.id,
      userId: row.userId,
      projectId: row.projectId ?? null,
      threadId: row.threadId,
      topicTags: TopicTagsSchema.parse(JSON.parse(row.topicTagsJson)),
      summary: row.summary,
      createdAt: row.createdAt,
      embedding: bytesToFloat32(new Uint8Array(row.embeddingBlob)),
    }));
  }

  insertEpisode(episode: EpisodicSummary): EpisodicSummary {
    const bytes = float32ToBytes(episode.embedding);
    const projectId = episode.projectId ?? null;
    this.repo.db
      .insert(episodicSummariesTable)
      .values({
        id: episode.id,
        userId: episode.userId,
        projectId,
        threadId: episode.threadId,
        topicTagsJson: JSON.stringify(episode.topicTags),
        summary: episode.summary,
        createdAt: episode.createdAt,
        embeddingBlob: Buffer.from(bytes),
      })
      .run();
    return {
      ...episode,
      projectId,
      topicTags: [...episode.topicTags],
      embedding: new Float32Array(episode.embedding),
    };
  }

  deleteEpisode(episodeId: string): boolean {
    const existing = this.repo.db
      .select({ id: episodicSummariesTable.id })
      .from(episodicSummariesTable)
      .where(eq(episodicSummariesTable.id, episodeId))
      .get();
    if (!existing) {
      return false;
    }
    this.repo.db
      .delete(episodicSummariesTable)
      .where(eq(episodicSummariesTable.id, episodeId))
      .run();
    return true;
  }

  listFeedback(userId: string): MemoryFeedback[] {
    const rows = this.repo.db
      .select()
      .from(memoryFeedbackTable)
      .where(eq(memoryFeedbackTable.userId, userId))
      .orderBy(desc(memoryFeedbackTable.createdAt))
      .all();

    return rows.map((row) => ({
      id: row.id,
      userId: row.userId,
      memoryId: row.memoryId,
      turnId: row.turnId,
      verdict: MemoryFeedbackVerdictSchema.parse(row.verdict),
      note: row.note,
      createdAt: row.createdAt,
    }));
  }

  recordFeedback(input: {
    userId: string;
    memoryId: string;
    turnId?: string | null;
    verdict: MemoryFeedbackVerdict;
    note?: string | null;
    createdAt?: string;
  }): MemoryFeedback {
    const record: MemoryFeedback = {
      id: newId("mfb"),
      userId: input.userId,
      memoryId: input.memoryId,
      turnId: input.turnId ?? null,
      verdict: input.verdict,
      note: input.note ?? null,
      createdAt: input.createdAt ?? new Date().toISOString(),
    };
    this.repo.db.insert(memoryFeedbackTable).values(record).run();
    return record;
  }
}
