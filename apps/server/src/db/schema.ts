import { blob, integer, real, sqliteTable, text } from "drizzle-orm/sqlite-core";

export const projectsTable = sqliteTable("projects", {
  id: text("id").primaryKey(),
  userId: text("user_id").notNull().default("local"),
  name: text("name").notNull(),
  description: text("description").notNull().default(""),
  customInstructions: text("custom_instructions").notNull().default(""),
  createdAt: text("created_at").notNull(),
  updatedAt: text("updated_at").notNull(),
});

export const threadsTable = sqliteTable("threads", {
  id: text("id").primaryKey(),
  userId: text("user_id").notNull().default("local"),
  projectId: text("project_id"),
  title: text("title").notNull(),
  memoryMode: text("memory_mode").notNull().default("full"),
  activeLeafTurnId: text("active_leaf_turn_id"),
  createdAt: text("created_at").notNull(),
  updatedAt: text("updated_at").notNull(),
});

export const turnsTable = sqliteTable("turns", {
  id: text("id").primaryKey(),
  threadId: text("thread_id")
    .notNull()
    .references(() => threadsTable.id, { onDelete: "cascade" }),
  parentTurnId: text("parent_turn_id"),
  clientMessageId: text("client_message_id").notNull(),
  userText: text("user_text").notNull(),
  status: text("status").notNull().default("running"),
  routeJson: text("route_json"),
  modelId: text("model_id").notNull(),
  usageJson: text("usage_json"),
  errorJson: text("error_json"),
  createdAt: text("created_at").notNull(),
  completedAt: text("completed_at"),
});

export const turnItemsTable = sqliteTable("turn_items", {
  id: text("id").primaryKey(),
  turnId: text("turn_id")
    .notNull()
    .references(() => turnsTable.id, { onDelete: "cascade" }),
  seq: integer("seq").notNull(),
  role: text("role").notNull(),
  kind: text("kind").notNull(),
  contentJson: text("content_json").notNull(),
  createdAt: text("created_at").notNull(),
});

export const turnSourcesTable = sqliteTable("turn_sources", {
  id: text("id").primaryKey(),
  turnId: text("turn_id")
    .notNull()
    .references(() => turnsTable.id, { onDelete: "cascade" }),
  sourceNum: integer("source_num").notNull(),
  url: text("url").notNull(),
  title: text("title").notNull(),
  domain: text("domain").notNull(),
  publishedAt: text("published_at"),
  snippet: text("snippet").notNull(),
  extractedChars: integer("extracted_chars").notNull().default(0),
  kind: text("kind").notNull(),
});

export const turnMemoryCitationsTable = sqliteTable("turn_memory_citations", {
  id: text("id").primaryKey(),
  turnId: text("turn_id")
    .notNull()
    .references(() => turnsTable.id, { onDelete: "cascade" }),
  seq: integer("seq").notNull(),
  memoryId: text("memory_id").notNull(),
  bucket: text("bucket").notNull(),
  summary: text("summary").notNull(),
  confidence: real("confidence").notNull(),
});

export const userProfilesTable = sqliteTable("user_profiles", {
  userId: text("user_id").primaryKey(),
  customInstructions: text("custom_instructions").notNull().default(""),
  expertiseMapJson: text("expertise_map_json").notNull().default("{}"),
  stylePreferencesJson: text("style_preferences_json").notNull(),
  updatedAt: text("updated_at").notNull(),
});

export const temporalFactsTable = sqliteTable("temporal_facts", {
  id: text("id").primaryKey(),
  userId: text("user_id").notNull().default("local"),
  projectId: text("project_id"),
  bucket: text("bucket").notNull(),
  entity: text("entity").notNull(),
  statement: text("statement").notNull(),
  confidence: real("confidence").notNull(),
  validFrom: text("valid_from").notNull(),
  validTo: text("valid_to"),
  supersededById: text("superseded_by_id"),
  sourceTurnId: text("source_turn_id"),
  pinned: integer("pinned").notNull().default(0),
});

export const episodicSummariesTable = sqliteTable("episodic_summaries", {
  id: text("id").primaryKey(),
  userId: text("user_id").notNull().default("local"),
  projectId: text("project_id"),
  threadId: text("thread_id").notNull(),
  topicTagsJson: text("topic_tags_json").notNull().default("[]"),
  summary: text("summary").notNull(),
  createdAt: text("created_at").notNull(),
  embeddingBlob: blob("embedding_blob", { mode: "buffer" }).notNull(),
});

export const memoryFeedbackTable = sqliteTable("memory_feedback", {
  id: text("id").primaryKey(),
  userId: text("user_id").notNull().default("local"),
  memoryId: text("memory_id").notNull(),
  turnId: text("turn_id"),
  verdict: text("verdict").notNull(),
  note: text("note"),
  createdAt: text("created_at").notNull(),
});

export const attachmentsTable = sqliteTable("attachments", {
  id: text("id").primaryKey(),
  threadId: text("thread_id"),
  turnId: text("turn_id"),
  filename: text("filename").notNull(),
  mimeType: text("mime_type").notNull(),
  sizeBytes: integer("size_bytes").notNull(),
  kind: text("kind").notNull(),
  storagePath: text("storage_path").notNull(),
  sha256: text("sha256").notNull(),
  createdAt: text("created_at").notNull(),
});
