import { Database } from "bun:sqlite";
import { mkdirSync } from "node:fs";
import { dirname } from "node:path";
import type { ConversationMessage } from "@anvil/engine";
import {
  AttachmentKindSchema,
  ItemDisplayRoleSchema,
  MemoryBucketSchema,
  RouteDecisionSchema,
  SourceKindSchema,
  ThreadMemoryModeSchema,
  TokenUsageSchema,
  TurnErrorSchema,
  TurnItemContentSchema,
  TurnItemKindSchema,
  TurnStatusSchema,
  type AttachmentKind,
  type AttachmentRecord,
  type ItemDisplayRole,
  type MemoryCitation,
  type Project,
  type RouteDecision,
  type SourceRecord,
  type ThreadMemoryMode,
  type ThreadSnapshot,
  type ThreadSummary,
  type TokenUsage,
  type TurnCompletionStatus,
  type TurnError,
  type TurnItemContent,
  type TurnItemKind,
  type TurnItemRecord,
  type TurnRecord,
} from "@anvil/protocol";
import { asc, desc, eq, inArray } from "drizzle-orm";
import { drizzle, type BunSQLiteDatabase } from "drizzle-orm/bun-sqlite";
import * as schema from "./schema.ts";
import {
  attachmentsTable,
  episodicSummariesTable,
  projectsTable,
  temporalFactsTable,
  threadsTable,
  turnItemsTable,
  turnMemoryCitationsTable,
  turnSourcesTable,
  turnsTable,
} from "./schema.ts";

export interface StoredAttachmentRecord extends AttachmentRecord {
  storagePath: string;
  sha256: string;
}

function newId(prefix: string): string {
  return `${prefix}_${crypto.randomUUID().replace(/-/g, "").slice(0, 16)}`;
}

const INIT_DDL = `
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS projects (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL DEFAULT 'local',
  name TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  custom_instructions TEXT NOT NULL DEFAULT '',
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS threads (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL DEFAULT 'local',
  project_id TEXT,
  title TEXT NOT NULL,
  memory_mode TEXT NOT NULL DEFAULT 'full',
  active_leaf_turn_id TEXT,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS turns (
  id TEXT PRIMARY KEY,
  thread_id TEXT NOT NULL REFERENCES threads(id) ON DELETE CASCADE,
  parent_turn_id TEXT,
  client_message_id TEXT NOT NULL,
  user_text TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'running',
  route_json TEXT,
  model_id TEXT NOT NULL,
  usage_json TEXT,
  error_json TEXT,
  created_at TEXT NOT NULL,
  completed_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_turns_thread_created ON turns(thread_id, created_at);
CREATE TABLE IF NOT EXISTS turn_items (
  id TEXT PRIMARY KEY,
  turn_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  role TEXT NOT NULL,
  kind TEXT NOT NULL,
  content_json TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_turn_items_turn_seq ON turn_items(turn_id, seq);
CREATE TABLE IF NOT EXISTS turn_sources (
  id TEXT PRIMARY KEY,
  turn_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  source_num INTEGER NOT NULL,
  url TEXT NOT NULL,
  title TEXT NOT NULL,
  domain TEXT NOT NULL,
  published_at TEXT,
  snippet TEXT NOT NULL,
  extracted_chars INTEGER NOT NULL DEFAULT 0,
  kind TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_turn_sources_turn_num ON turn_sources(turn_id, source_num);
CREATE TABLE IF NOT EXISTS turn_memory_citations (
  id TEXT PRIMARY KEY,
  turn_id TEXT NOT NULL REFERENCES turns(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  memory_id TEXT NOT NULL,
  bucket TEXT NOT NULL,
  summary TEXT NOT NULL,
  confidence REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_turn_mem_citations_turn_seq ON turn_memory_citations(turn_id, seq);
CREATE TABLE IF NOT EXISTS user_profiles (
  user_id TEXT PRIMARY KEY,
  custom_instructions TEXT NOT NULL DEFAULT '',
  expertise_map_json TEXT NOT NULL DEFAULT '{}',
  style_preferences_json TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS temporal_facts (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL DEFAULT 'local',
  bucket TEXT NOT NULL,
  entity TEXT NOT NULL,
  statement TEXT NOT NULL,
  confidence REAL NOT NULL,
  valid_from TEXT NOT NULL,
  valid_to TEXT,
  superseded_by_id TEXT,
  source_turn_id TEXT,
  pinned INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_temporal_facts_user_valid ON temporal_facts(user_id, valid_from);
CREATE TABLE IF NOT EXISTS episodic_summaries (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL DEFAULT 'local',
  thread_id TEXT NOT NULL,
  topic_tags_json TEXT NOT NULL DEFAULT '[]',
  summary TEXT NOT NULL,
  created_at TEXT NOT NULL,
  embedding_blob BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_episodic_summaries_user_created ON episodic_summaries(user_id, created_at);
CREATE TABLE IF NOT EXISTS memory_feedback (
  id TEXT PRIMARY KEY,
  user_id TEXT NOT NULL DEFAULT 'local',
  memory_id TEXT NOT NULL,
  turn_id TEXT,
  verdict TEXT NOT NULL,
  note TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_memory_feedback_user_created ON memory_feedback(user_id, created_at);
CREATE TABLE IF NOT EXISTS attachments (
  id TEXT PRIMARY KEY,
  thread_id TEXT,
  turn_id TEXT,
  filename TEXT NOT NULL,
  mime_type TEXT NOT NULL,
  size_bytes INTEGER NOT NULL,
  kind TEXT NOT NULL,
  storage_path TEXT NOT NULL,
  sha256 TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_attachments_turn ON attachments(turn_id);
CREATE INDEX IF NOT EXISTS idx_attachments_thread ON attachments(thread_id);
`;

const POST_MIGRATION_INDEX_DDL = `
CREATE INDEX IF NOT EXISTS idx_projects_user ON projects(user_id, updated_at);
CREATE INDEX IF NOT EXISTS idx_threads_project ON threads(project_id, updated_at);
CREATE INDEX IF NOT EXISTS idx_temporal_facts_project ON temporal_facts(project_id, valid_from);
CREATE INDEX IF NOT EXISTS idx_episodic_summaries_project ON episodic_summaries(project_id, created_at);
`;

export class DagRepository {
  readonly dbPath: string;
  readonly sqlite: Database;
  readonly db: BunSQLiteDatabase<typeof schema>;

  constructor(dbPath: string = ":memory:") {
    this.dbPath = dbPath;
    if (dbPath !== ":memory:") {
      mkdirSync(dirname(dbPath), { recursive: true });
    }
    this.sqlite = new Database(dbPath, { create: true });
    if (dbPath !== ":memory:") {
      this.sqlite.exec("PRAGMA journal_mode = WAL;");
    }
    this.sqlite.exec(INIT_DDL);
    this.ensureColumn("threads", "project_id", "TEXT");
    this.ensureColumn("temporal_facts", "project_id", "TEXT");
    this.ensureColumn("episodic_summaries", "project_id", "TEXT");
    this.sqlite.exec(POST_MIGRATION_INDEX_DDL);
    this.db = drizzle(this.sqlite, { schema });
  }

  private ensureColumn(table: string, column: string, definition: string): void {
    const cols = this.sqlite
      .query(`PRAGMA table_info(${table})`)
      .all() as Array<{ name: string }>;
    if (!cols.some((col) => col.name === column)) {
      this.sqlite.exec(`ALTER TABLE ${table} ADD COLUMN ${column} ${definition};`);
    }
  }

  close(): void {
    this.sqlite.close();
  }

  private toProject(row: typeof projectsTable.$inferSelect): Project {
    return {
      id: row.id,
      userId: row.userId,
      name: row.name,
      description: row.description,
      customInstructions: row.customInstructions,
      createdAt: row.createdAt,
      updatedAt: row.updatedAt,
    };
  }

  listProjects(userId: string = "local"): Project[] {
    const rows = this.db
      .select()
      .from(projectsTable)
      .where(eq(projectsTable.userId, userId))
      .orderBy(desc(projectsTable.updatedAt))
      .all();
    return rows.map((row) => this.toProject(row));
  }

  getProject(projectId: string): Project | undefined {
    const row = this.db
      .select()
      .from(projectsTable)
      .where(eq(projectsTable.id, projectId))
      .get();
    return row ? this.toProject(row) : undefined;
  }

  createProject(input: {
    id?: string;
    userId?: string;
    name: string;
    description?: string;
    customInstructions?: string;
  }): Project {
    const now = new Date().toISOString();
    const record = {
      id: input.id ?? newId("prj"),
      userId: input.userId ?? "local",
      name: input.name.trim(),
      description: input.description?.trim() ?? "",
      customInstructions: input.customInstructions?.trim() ?? "",
      createdAt: now,
      updatedAt: now,
    };
    this.db.insert(projectsTable).values(record).run();
    return this.toProject(record);
  }

  updateProject(
    projectId: string,
    patch: {
      name?: string;
      description?: string;
      customInstructions?: string;
    },
  ): Project | undefined {
    const existing = this.getProject(projectId);
    if (!existing) {
      return undefined;
    }
    const now = new Date().toISOString();
    this.db
      .update(projectsTable)
      .set({
        name: patch.name !== undefined ? patch.name.trim() : existing.name,
        description:
          patch.description !== undefined
            ? patch.description.trim()
            : existing.description,
        customInstructions:
          patch.customInstructions !== undefined
            ? patch.customInstructions.trim()
            : existing.customInstructions,
        updatedAt: now,
      })
      .where(eq(projectsTable.id, projectId))
      .run();
    return this.getProject(projectId);
  }

  deleteProject(projectId: string): boolean {
    const existing = this.getProject(projectId);
    if (!existing) {
      return false;
    }
    const now = new Date().toISOString();
    this.db
      .update(threadsTable)
      .set({ projectId: null, updatedAt: now })
      .where(eq(threadsTable.projectId, projectId))
      .run();
    this.db
      .delete(temporalFactsTable)
      .where(eq(temporalFactsTable.projectId, projectId))
      .run();
    this.db
      .delete(episodicSummariesTable)
      .where(eq(episodicSummariesTable.projectId, projectId))
      .run();
    this.db.delete(projectsTable).where(eq(projectsTable.id, projectId)).run();
    return true;
  }

  private toThreadSummary(
    row: typeof threadsTable.$inferSelect,
  ): ThreadSummary {
    return {
      id: row.id,
      userId: row.userId,
      projectId: row.projectId ?? null,
      title: row.title,
      memoryMode: ThreadMemoryModeSchema.parse(row.memoryMode),
      activeLeafTurnId: row.activeLeafTurnId,
      createdAt: row.createdAt,
      updatedAt: row.updatedAt,
    };
  }

  listThreads(): ThreadSummary[] {
    const rows = this.db
      .select()
      .from(threadsTable)
      .orderBy(desc(threadsTable.updatedAt))
      .all();
    return rows.map((row) => this.toThreadSummary(row));
  }

  getThread(threadId: string): ThreadSummary | undefined {
    const row = this.db
      .select()
      .from(threadsTable)
      .where(eq(threadsTable.id, threadId))
      .get();
    return row ? this.toThreadSummary(row) : undefined;
  }

  createThread(input?: {
    id?: string;
    userId?: string;
    projectId?: string | null;
    title?: string;
    memoryMode?: ThreadMemoryMode;
  }): ThreadSummary {
    const now = new Date().toISOString();
    const record = {
      id: input?.id ?? newId("thr"),
      userId: input?.userId ?? "local",
      projectId: input?.projectId ?? null,
      title: input?.title?.trim() || "New chat",
      memoryMode: input?.memoryMode ?? "full",
      activeLeafTurnId: null,
      createdAt: now,
      updatedAt: now,
    };
    this.db.insert(threadsTable).values(record).run();
    return this.toThreadSummary(record);
  }

  updateThread(
    threadId: string,
    patch: {
      title?: string;
      memoryMode?: ThreadMemoryMode;
      projectId?: string | null;
    },
  ): ThreadSummary | undefined {
    const existing = this.getThread(threadId);
    if (!existing) {
      return undefined;
    }
    const now = new Date().toISOString();
    this.db
      .update(threadsTable)
      .set({
        title: patch.title !== undefined ? patch.title.trim() : existing.title,
        memoryMode: patch.memoryMode ?? existing.memoryMode,
        projectId:
          patch.projectId !== undefined ? patch.projectId : existing.projectId ?? null,
        updatedAt: now,
      })
      .where(eq(threadsTable.id, threadId))
      .run();
    return this.getThread(threadId);
  }

  updateThreadTitleIfDefault(threadId: string, firstPrompt: string): void {
    const thread = this.getThread(threadId);
    if (!thread || thread.title !== "New chat") {
      return;
    }
    const compact = firstPrompt.replace(/\s+/g, " ").trim();
    const title = compact.length > 64 ? `${compact.slice(0, 61)}...` : compact;
    if (!title) {
      return;
    }
    this.db
      .update(threadsTable)
      .set({ title, updatedAt: new Date().toISOString() })
      .where(eq(threadsTable.id, threadId))
      .run();
  }

  deleteThread(threadId: string): boolean {
    const existing = this.getThread(threadId);
    if (!existing) {
      return false;
    }
    this.db.delete(threadsTable).where(eq(threadsTable.id, threadId)).run();
    return true;
  }

  updateThreadMemoryMode(
    threadId: string,
    memoryMode: ThreadMemoryMode,
  ): ThreadSummary | undefined {
    const existing = this.getThread(threadId);
    if (!existing) {
      return undefined;
    }
    const now = new Date().toISOString();
    this.db
      .update(threadsTable)
      .set({ memoryMode, updatedAt: now })
      .where(eq(threadsTable.id, threadId))
      .run();
    return this.getThread(threadId);
  }

  createTurn(input: {
    id: string;
    threadId: string;
    parentTurnId: string | null;
    clientMessageId: string;
    userText: string;
    modelId: string;
  }): void {
    const now = new Date().toISOString();
    this.db
      .insert(turnsTable)
      .values({
        id: input.id,
        threadId: input.threadId,
        parentTurnId: input.parentTurnId,
        clientMessageId: input.clientMessageId,
        userText: input.userText,
        status: "running",
        routeJson: null,
        modelId: input.modelId,
        usageJson: null,
        errorJson: null,
        createdAt: now,
        completedAt: null,
      })
      .run();

    this.db
      .update(threadsTable)
      .set({ activeLeafTurnId: input.id, updatedAt: now })
      .where(eq(threadsTable.id, input.threadId))
      .run();
  }

  updateTurnRoute(turnId: string, route: RouteDecision, modelId?: string): void {
    this.db
      .update(turnsTable)
      .set({ routeJson: JSON.stringify(route), modelId })
      .where(eq(turnsTable.id, turnId))
      .run();
  }

  completeTurn(input: {
    turnId: string;
    threadId: string;
    status: TurnCompletionStatus;
    usage?: TokenUsage;
    error?: TurnError;
  }): void {
    const now = new Date().toISOString();
    this.db
      .update(turnsTable)
      .set({
        status: input.status,
        usageJson: input.usage ? JSON.stringify(input.usage) : null,
        errorJson: input.error ? JSON.stringify(input.error) : null,
        completedAt: now,
      })
      .where(eq(turnsTable.id, input.turnId))
      .run();

    this.db
      .update(threadsTable)
      .set({ updatedAt: now })
      .where(eq(threadsTable.id, input.threadId))
      .run();
  }

  insertTurnItem(input: {
    id: string;
    turnId: string;
    seq: number;
    role: ItemDisplayRole;
    kind: TurnItemKind;
    content: TurnItemContent;
  }): void {
    this.db
      .insert(turnItemsTable)
      .values({
        id: input.id,
        turnId: input.turnId,
        seq: input.seq,
        role: input.role,
        kind: input.kind,
        contentJson: JSON.stringify(input.content),
        createdAt: new Date().toISOString(),
      })
      .run();
  }

  updateTurnItemContent(itemId: string, content: TurnItemContent): void {
    this.db
      .update(turnItemsTable)
      .set({ contentJson: JSON.stringify(content) })
      .where(eq(turnItemsTable.id, itemId))
      .run();
  }

  insertTurnSource(turnId: string, source: SourceRecord): void {
    this.db
      .insert(turnSourcesTable)
      .values({
        id: `${turnId}_src_${source.id}`,
        turnId,
        sourceNum: source.id,
        url: source.url,
        title: source.title,
        domain: source.domain,
        publishedAt: source.publishedAt ?? null,
        snippet: source.snippet,
        extractedChars: source.extractedChars,
        kind: source.kind,
      })
      .run();
  }

  insertTurnMemoryCitations(
    turnId: string,
    citations: readonly MemoryCitation[],
  ): void {
    for (let i = 0; i < citations.length; i += 1) {
      const citation = citations[i]!;
      this.db
        .insert(turnMemoryCitationsTable)
        .values({
          id: newId("tmc"),
          turnId,
          seq: i,
          memoryId: citation.memoryId,
          bucket: citation.bucket,
          summary: citation.summary,
          confidence: citation.confidence,
        })
        .run();
    }
  }

  private toAttachmentRecord(
    row: typeof attachmentsTable.$inferSelect,
  ): AttachmentRecord {
    return {
      id: row.id,
      threadId: row.threadId,
      turnId: row.turnId,
      filename: row.filename,
      mimeType: row.mimeType,
      sizeBytes: row.sizeBytes,
      kind: AttachmentKindSchema.parse(row.kind),
      createdAt: row.createdAt,
    };
  }

  private toStoredAttachmentRecord(
    row: typeof attachmentsTable.$inferSelect,
  ): StoredAttachmentRecord {
    return {
      ...this.toAttachmentRecord(row),
      storagePath: row.storagePath,
      sha256: row.sha256,
    };
  }

  createAttachment(input: {
    id?: string;
    threadId?: string | null;
    turnId?: string | null;
    filename: string;
    mimeType: string;
    sizeBytes: number;
    kind: AttachmentKind;
    storagePath: string;
    sha256: string;
  }): StoredAttachmentRecord {
    const row = {
      id: input.id ?? newId("att"),
      threadId: input.threadId ?? null,
      turnId: input.turnId ?? null,
      filename: input.filename,
      mimeType: input.mimeType,
      sizeBytes: input.sizeBytes,
      kind: input.kind,
      storagePath: input.storagePath,
      sha256: input.sha256,
      createdAt: new Date().toISOString(),
    };
    this.db.insert(attachmentsTable).values(row).run();
    return this.toStoredAttachmentRecord(row);
  }

  getAttachment(id: string): StoredAttachmentRecord | undefined {
    const row = this.db
      .select()
      .from(attachmentsTable)
      .where(eq(attachmentsTable.id, id))
      .get();
    return row ? this.toStoredAttachmentRecord(row) : undefined;
  }

  listAttachmentsByIds(ids: readonly string[]): StoredAttachmentRecord[] {
    if (ids.length === 0) {
      return [];
    }
    const rows = this.db
      .select()
      .from(attachmentsTable)
      .where(inArray(attachmentsTable.id, [...ids]))
      .all();
    const byId = new Map(rows.map((row) => [row.id, this.toStoredAttachmentRecord(row)]));
    return ids
      .map((id) => byId.get(id))
      .filter((item): item is StoredAttachmentRecord => item !== undefined);
  }

  linkAttachmentsToTurn(
    ids: readonly string[],
    turnId: string,
    threadId: string,
  ): void {
    if (ids.length === 0) {
      return;
    }
    this.db
      .update(attachmentsTable)
      .set({ turnId, threadId })
      .where(inArray(attachmentsTable.id, [...ids]))
      .run();
  }

  listTurnAttachments(turnId: string): AttachmentRecord[] {
    const rows = this.db
      .select()
      .from(attachmentsTable)
      .where(eq(attachmentsTable.turnId, turnId))
      .orderBy(asc(attachmentsTable.createdAt))
      .all();
    return rows.map((row) => this.toAttachmentRecord(row));
  }

  deleteAttachment(id: string): boolean {
    const existing = this.getAttachment(id);
    if (!existing) {
      return false;
    }
    this.db.delete(attachmentsTable).where(eq(attachmentsTable.id, id)).run();
    return true;
  }

  getThreadSnapshot(threadId: string): ThreadSnapshot | undefined {
    const thread = this.getThread(threadId);
    if (!thread) {
      return undefined;
    }

    const turnRows = this.db
      .select()
      .from(turnsTable)
      .where(eq(turnsTable.threadId, threadId))
      .orderBy(asc(turnsTable.createdAt))
      .all();

    const itemsByTurn = new Map<string, TurnItemRecord[]>();
    const sourcesByTurn = new Map<string, SourceRecord[]>();
    const memoryCitationsByTurn = new Map<string, MemoryCitation[]>();
    const attachmentsByTurn = new Map<string, AttachmentRecord[]>();

    for (const turnRow of turnRows) {
      const itemRows = this.db
        .select()
        .from(turnItemsTable)
        .where(eq(turnItemsTable.turnId, turnRow.id))
        .orderBy(asc(turnItemsTable.seq))
        .all();

      itemsByTurn.set(
        turnRow.id,
        itemRows.map((item) => ({
          id: item.id,
          turnId: item.turnId,
          seq: item.seq,
          role: ItemDisplayRoleSchema.parse(item.role),
          kind: TurnItemKindSchema.parse(item.kind),
          content: TurnItemContentSchema.parse(JSON.parse(item.contentJson)),
          createdAt: item.createdAt,
        })),
      );

      const sourceRows = this.db
        .select()
        .from(turnSourcesTable)
        .where(eq(turnSourcesTable.turnId, turnRow.id))
        .orderBy(asc(turnSourcesTable.sourceNum))
        .all();

      sourcesByTurn.set(
        turnRow.id,
        sourceRows.map((src) => ({
          id: src.sourceNum,
          url: src.url,
          title: src.title,
          domain: src.domain,
          publishedAt: src.publishedAt ?? undefined,
          snippet: src.snippet,
          extractedChars: src.extractedChars,
          kind: SourceKindSchema.parse(src.kind),
        })),
      );

      const citationRows = this.db
        .select()
        .from(turnMemoryCitationsTable)
        .where(eq(turnMemoryCitationsTable.turnId, turnRow.id))
        .orderBy(asc(turnMemoryCitationsTable.seq))
        .all();

      memoryCitationsByTurn.set(
        turnRow.id,
        citationRows.map((row) => ({
          memoryId: row.memoryId,
          bucket: MemoryBucketSchema.parse(row.bucket),
          summary: row.summary,
          confidence: row.confidence,
        })),
      );

      attachmentsByTurn.set(turnRow.id, this.listTurnAttachments(turnRow.id));
    }

    const turns: TurnRecord[] = turnRows.map((row) => ({
      id: row.id,
      threadId: row.threadId,
      parentTurnId: row.parentTurnId,
      clientMessageId: row.clientMessageId,
      userText: row.userText,
      status: TurnStatusSchema.parse(row.status),
      route: row.routeJson
        ? RouteDecisionSchema.parse(JSON.parse(row.routeJson))
        : null,
      modelId: row.modelId,
      usage: row.usageJson
        ? TokenUsageSchema.parse(JSON.parse(row.usageJson))
        : null,
      error: row.errorJson
        ? TurnErrorSchema.parse(JSON.parse(row.errorJson))
        : null,
      createdAt: row.createdAt,
      completedAt: row.completedAt,
      items: itemsByTurn.get(row.id) ?? [],
      sources: sourcesByTurn.get(row.id) ?? [],
      memoryCitations: memoryCitationsByTurn.get(row.id) ?? [],
      attachments: attachmentsByTurn.get(row.id) ?? [],
    }));

    const activePathTurnIds = this.computeAncestorPath(
      turns,
      thread.activeLeafTurnId,
    );

    return {
      thread,
      turns,
      activePathTurnIds,
    };
  }

  private computeAncestorPath(
    turns: readonly TurnRecord[],
    leafTurnId: string | null,
  ): string[] {
    if (!leafTurnId) {
      return [];
    }
    const byId = new Map(turns.map((turn) => [turn.id, turn]));
    const path: string[] = [];
    const visited = new Set<string>();
    let currentId: string | null = leafTurnId;

    while (currentId && !visited.has(currentId)) {
      const node = byId.get(currentId);
      if (!node) {
        break;
      }
      visited.add(currentId);
      path.push(node.id);
      currentId = node.parentTurnId;
    }

    return path.reverse();
  }

  getHistoryUpToTurn(
    threadId: string,
    targetTurnId: string | null,
  ): ConversationMessage[] {
    if (!targetTurnId) {
      return [];
    }
    const snapshot = this.getThreadSnapshot(threadId);
    if (!snapshot) {
      return [];
    }
    const pathIds = this.computeAncestorPath(snapshot.turns, targetTurnId);
    const byId = new Map(snapshot.turns.map((t) => [t.id, t]));
    const history: ConversationMessage[] = [];

    for (const id of pathIds) {
      const turn = byId.get(id);
      if (!turn) {
        continue;
      }
      history.push({ role: "user", content: turn.userText });
      const assistantText = turn.items
        .filter((item) => item.kind === "agentMessage")
        .map((item) => item.content.text)
        .join("");
      if (assistantText.trim().length > 0) {
        history.push({ role: "assistant", content: assistantText });
      }
    }

    return history;
  }

  revertThread(threadId: string, toTurnId: string | null): ThreadSnapshot | undefined {
    const snapshot = this.getThreadSnapshot(threadId);
    if (!snapshot) {
      return undefined;
    }
    if (toTurnId !== null && !snapshot.turns.some((t) => t.id === toTurnId)) {
      throw new Error(
        `Turn "${toTurnId}" does not belong to thread "${threadId}"`,
      );
    }

    this.db
      .update(threadsTable)
      .set({
        activeLeafTurnId: toTurnId,
        updatedAt: new Date().toISOString(),
      })
      .where(eq(threadsTable.id, threadId))
      .run();

    return this.getThreadSnapshot(threadId);
  }

  forkThread(
    sourceThreadId: string,
    fromTurnId: string | null,
    title?: string,
  ): ThreadSnapshot | undefined {
    const source = this.getThreadSnapshot(sourceThreadId);
    if (!source) {
      return undefined;
    }
    if (
      fromTurnId !== null &&
      !source.turns.some((turn) => turn.id === fromTurnId)
    ) {
      throw new Error(
        `Turn "${fromTurnId}" does not belong to thread "${sourceThreadId}"`,
      );
    }

    const newThread = this.createThread({
      userId: source.thread.userId,
      projectId: source.thread.projectId ?? null,
      title: title?.trim() || `${source.thread.title} (fork)`,
      memoryMode: source.thread.memoryMode,
    });

    const ancestorIds = this.computeAncestorPath(source.turns, fromTurnId);
    const sourceById = new Map(source.turns.map((t) => [t.id, t]));
    const idMap = new Map<string, string>();
    let lastCopiedTurnId: string | null = null;

    for (const oldTurnId of ancestorIds) {
      const oldTurn = sourceById.get(oldTurnId);
      if (!oldTurn) {
        continue;
      }
      const copiedTurnId = newId("trn");
      idMap.set(oldTurnId, copiedTurnId);
      const copiedParentId = oldTurn.parentTurnId
        ? (idMap.get(oldTurn.parentTurnId) ?? null)
        : null;

      this.db
        .insert(turnsTable)
        .values({
          id: copiedTurnId,
          threadId: newThread.id,
          parentTurnId: copiedParentId,
          clientMessageId: oldTurn.clientMessageId,
          userText: oldTurn.userText,
          status: oldTurn.status,
          routeJson: oldTurn.route ? JSON.stringify(oldTurn.route) : null,
          modelId: oldTurn.modelId,
          usageJson: oldTurn.usage ? JSON.stringify(oldTurn.usage) : null,
          errorJson: oldTurn.error ? JSON.stringify(oldTurn.error) : null,
          createdAt: oldTurn.createdAt,
          completedAt: oldTurn.completedAt,
        })
        .run();

      for (const item of oldTurn.items) {
        this.insertTurnItem({
          id: newId("itm"),
          turnId: copiedTurnId,
          seq: item.seq,
          role: item.role,
          kind: item.kind,
          content: item.content,
        });
      }

      for (const src of oldTurn.sources) {
        this.insertTurnSource(copiedTurnId, src);
      }

      if (oldTurn.memoryCitations.length > 0) {
        this.insertTurnMemoryCitations(copiedTurnId, oldTurn.memoryCitations);
      }

      for (const att of oldTurn.attachments) {
        const stored = this.getAttachment(att.id);
        if (stored) {
          this.createAttachment({
            threadId: newThread.id,
            turnId: copiedTurnId,
            filename: stored.filename,
            mimeType: stored.mimeType,
            sizeBytes: stored.sizeBytes,
            kind: stored.kind,
            storagePath: stored.storagePath,
            sha256: stored.sha256,
          });
        }
      }

      lastCopiedTurnId = copiedTurnId;
    }

    this.db
      .update(threadsTable)
      .set({
        activeLeafTurnId: lastCopiedTurnId,
        updatedAt: new Date().toISOString(),
      })
      .where(eq(threadsTable.id, newThread.id))
      .run();

    return this.getThreadSnapshot(newThread.id);
  }
}
