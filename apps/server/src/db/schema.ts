import { integer, sqliteTable, text } from "drizzle-orm/sqlite-core";

export const threadsTable = sqliteTable("threads", {
  id: text("id").primaryKey(),
  userId: text("user_id").notNull().default("local"),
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
