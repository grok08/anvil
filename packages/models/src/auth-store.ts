import { mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { z } from "zod";

const AuthFileSchema = z.object({
  githubCopilot: z.object({ token: z.string().min(1) }).optional(),
}).passthrough();

const OpenCodeAuthFileSchema = z.object({
  "github-copilot": z.object({
    refresh: z.string().min(1).optional(),
    access: z.string().min(1).optional(),
  }).passthrough().optional(),
}).passthrough();

export interface AuthStoreOptions {
  path?: string;
  /** Optional override for OpenCode's auth.json path; pass null to disable fallback discovery. */
  openCodeAuthPath?: string | null;
}

export function defaultOpenCodeAuthPath(): string {
  return join(homedir(), ".local", "share", "opencode", "auth.json");
}

export function createAuthStore(
  pathOrOptions: string | AuthStoreOptions = {},
) {
  const path =
    typeof pathOrOptions === "string"
      ? pathOrOptions
      : pathOrOptions.path ?? join(homedir(), ".anvil", "auth.json");
  const openCodeAuthPath =
    typeof pathOrOptions === "string"
      ? defaultOpenCodeAuthPath()
      : pathOrOptions.openCodeAuthPath === null
        ? undefined
        : pathOrOptions.openCodeAuthPath ?? defaultOpenCodeAuthPath();

  function read() {
    try {
      return AuthFileSchema.parse(JSON.parse(readFileSync(path, "utf8")));
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return {};
      throw error;
    }
  }

  function readOpenCodeToken(): string | undefined {
    if (!openCodeAuthPath) return undefined;
    try {
      const parsed = OpenCodeAuthFileSchema.parse(
        JSON.parse(readFileSync(openCodeAuthPath, "utf8")),
      );
      const entry = parsed["github-copilot"];
      return entry?.refresh ?? entry?.access;
    } catch {
      return undefined;
    }
  }

  return {
    getStoredToken: () => read().githubCopilot?.token,
    getOpenCodeToken: () => readOpenCodeToken(),
    getToken: () => read().githubCopilot?.token ?? readOpenCodeToken(),
    setToken(token?: string) {
      const current = read();
      if (!token && current.githubCopilot === undefined) {
        return;
      }
      const next = { ...current, githubCopilot: token ? { token } : undefined };
      mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
      const temporary = path + "." + crypto.randomUUID() + ".tmp";
      try {
        writeFileSync(temporary, JSON.stringify(next), { flag: "wx", mode: 0o600 });
        renameSync(temporary, path);
      } finally {
        rmSync(temporary, { force: true });
      }
    },
  };
}
