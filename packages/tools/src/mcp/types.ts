import type { McpServerStatus, TurnResourceHandle } from "@anvil/protocol";
import { z } from "zod";

export const McpTrustModeSchema = z.enum(["ask", "auto"]);
export type McpTrustMode = z.infer<typeof McpTrustModeSchema>;

export const McpStdioServerConfigSchema = z.object({
  transport: z.literal("stdio"),
  command: z.string().min(1),
  args: z.array(z.string()).optional(),
  env: z.record(z.string(), z.string()).optional(),
  cwd: z.string().min(1).optional(),
  enabled: z.boolean().optional(),
  trust: McpTrustModeSchema.optional(),
});
export type McpStdioServerConfig = z.infer<typeof McpStdioServerConfigSchema>;

export const McpHttpServerConfigSchema = z.object({
  transport: z.literal("http"),
  url: z.string().min(1),
  headers: z.record(z.string(), z.string()).optional(),
  enabled: z.boolean().optional(),
  trust: McpTrustModeSchema.optional(),
});
export type McpHttpServerConfig = z.infer<typeof McpHttpServerConfigSchema>;

export const McpServerConfigSchema = z.discriminatedUnion("transport", [
  McpStdioServerConfigSchema,
  McpHttpServerConfigSchema,
]);
export type McpServerConfig = z.infer<typeof McpServerConfigSchema>;

export const McpConfigFileSchema = z.object({
  servers: z.record(z.string().min(1), McpServerConfigSchema).default({}),
});
export type McpConfigFile = z.infer<typeof McpConfigFileSchema>;

export interface DiscoveredMcpTool {
  /** Namespaced tool name: `mcp__<safeServer>__<safeTool>`. */
  name: string;
  /** Configured server name. */
  server: string;
  /** Original tool name exposed by the MCP server. */
  toolName: string;
  description: string;
  inputSchema: Record<string, unknown>;
  readOnly: boolean;
  trust: McpTrustMode;
}

export interface McpCallToolRequest {
  server: string;
  toolName: string;
  args: Record<string, unknown>;
  timeoutMs?: number;
  maxOutputBytes?: number;
  signal?: AbortSignal;
  onResource?: (handle: TurnResourceHandle) => void;
}

export interface McpCallToolResult {
  text: string;
  isError: boolean;
}

export interface McpServerUpdatePatch {
  enabled?: boolean;
  trust?: McpTrustMode;
}

export type { McpServerStatus };
