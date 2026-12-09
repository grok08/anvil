import { McpServer } from "@modelcontextprotocol/sdk/server/mcp.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import { z } from "zod";

const notes = new Map<string, string>([
  ["default", process.env.MCP_INITIAL_NOTE ?? "initial-note"],
]);

const server = new McpServer({
  name: "mcp-echo-server",
  version: "1.0.0",
});

server.registerTool(
  "read_note",
  {
    description: "Read the stored in-memory note.",
    inputSchema: {
      key: z.string().optional().describe("Optional note key (defaults to 'default')."),
    },
    annotations: {
      readOnlyHint: true,
    },
  },
  async ({ key }) => {
    const noteKey = key?.trim() || "default";
    const value = notes.get(noteKey) ?? "(empty)";
    return {
      content: [{ type: "text", text: value }],
    };
  },
);

server.registerTool(
  "write_note",
  {
    description: "Update the stored in-memory note.",
    inputSchema: {
      key: z.string().optional().describe("Optional note key (defaults to 'default')."),
      content: z.string().describe("New text content for the note."),
    },
    annotations: {
      readOnlyHint: false,
    },
  },
  async ({ key, content }) => {
    const noteKey = key?.trim() || "default";
    notes.set(noteKey, content);
    return {
      content: [{ type: "text", text: `Saved note "${noteKey}": ${content}` }],
    };
  },
);

const transport = new StdioServerTransport();
await server.connect(transport);
