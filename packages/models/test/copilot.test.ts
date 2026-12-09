import { expect, spyOn, test } from "bun:test";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { generateText } from "ai";
import { createGitHubCopilotAdapter, DEFAULT_COPILOT_CLIENT_ID } from "../src/index.ts";

test("Copilot device flow and model requests honor polling, refresh, and request headers", async () => {
  const directory = mkdtempSync(join(tmpdir(), "anvil-auth-"));
  let now = Date.now();
  const clock = spyOn(Date, "now").mockImplementation(() => now);
  let polls = 0;
  let exchanges = 0;
  const calls: Headers[] = [];
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === "/login/device/code") {
        expect((await request.formData()).get("client_id")).toBe(DEFAULT_COPILOT_CLIENT_ID);
        return Response.json({
          device_code: "device", user_code: "ABCD-1234", verification_uri: "https://github.com/login/device",
          expires_in: 60, interval: 5,
        });
      }
      if (path === "/login/oauth/access_token") {
        expect((await request.formData()).get("device_code")).toBe("device");
        const reply = [{ error: "authorization_pending" }, { error: "slow_down" }, { access_token: "oauth" }];
        return Response.json(reply[polls++]);
      }
      if (path === "/copilot_internal/v2/token") {
        expect(request.headers.get("Authorization")).toBe("Bearer oauth");
        return Response.json({ token: "session-" + ++exchanges, expires_at: now / 1000 + 120 });
      }
      calls.push(request.headers);
      expect(path).toBe("/chat/completions");
      return Response.json({
        id: "response", model: "claude-sonnet-5.5",
        choices: [{ index: 0, message: { role: "assistant", content: "Okay." }, finish_reason: "stop" }],
        usage: { prompt_tokens: 7, completion_tokens: 2, total_tokens: 9 },
      });
    },
  });
  try {
    const authFile = join(directory, "auth.json");
    const adapter = createGitHubCopilotAdapter({
      authFile,
      fetch: (input, init) => fetch(new URL(new URL(input instanceof Request ? input.url : String(input)).pathname, server.url), init),
    });
    const { deviceCode } = await adapter.startDeviceFlow();
    expect((await adapter.pollDeviceFlow(deviceCode)).status).toBe("pending");
    expect(polls).toBe(0);
    now += 5_000;
    expect((await adapter.pollDeviceFlow(deviceCode)).status).toBe("pending");
    now += 5_000;
    expect((await adapter.pollDeviceFlow(deviceCode)).status).toBe("slow_down");
    now += 5_000;
    expect((await adapter.pollDeviceFlow(deviceCode)).status).toBe("pending");
    expect(polls).toBe(2);
    now += 5_000;
    expect((await adapter.pollDeviceFlow(deviceCode)).status).toBe("authorized");
    expect(createGitHubCopilotAdapter({ authFile }).status().connected).toBe(true);

    const model = adapter.chatModel("claude-sonnet-5.5");
    const first = await generateText({
      model,
      messages: [{ role: "user", content: [
        { type: "text", text: "Describe this." },
        { type: "file", mediaType: "image/png", data: "AA==" },
      ] }],
    });
    expect(first.text).toBe("Okay.");
    expect(first.usage.totalTokens).toBe(9);
    expect(calls[0]?.get("X-Initiator")).toBe("user");
    expect(calls[0]?.get("Copilot-Vision-Request")).toBe("true");
    expect(calls[0]?.get("User-Agent")).toBe("anvil/0.1.0");
    expect(calls[0]?.get("Copilot-Integration-Id")).toBe("vscode-chat");
    expect(calls[0]?.get("Editor-Version")).toBe("vscode/1.99.0");
    expect(calls[0]?.get("Editor-Plugin-Version")).toBe("copilot-chat/0.26.0");
    expect(calls[0]?.get("Openai-Intent")).toBe("conversation-panel");
    now += 61_000;
    await generateText({
      model,
      messages: [
        { role: "user", content: "Run the calculation." },
        { role: "assistant", content: [{ type: "tool-call", toolName: "calculate", toolCallId: "call-1", input: {} }] },
        { role: "tool", content: [{ type: "tool-result", toolName: "calculate", toolCallId: "call-1", output: { type: "text", value: "42" } }] },
      ],
    });
    expect(calls[1]?.get("X-Initiator")).toBe("agent");
    expect(calls[1]?.get("Authorization")).toBe("Bearer session-2");
    expect(calls[1]?.has("Copilot-Vision-Request")).toBe(false);
    adapter.disconnect();
    expect(createGitHubCopilotAdapter({ authFile }).status().connected).toBe(false);
  } finally {
    clock.mockRestore();
    await server.stop(true);
    rmSync(directory, { recursive: true, force: true });
  }
});

test("gpt-6.1-terra Responses API sets store:false, inspects input/X-Initiator/vision, retries 401 once, and reads OpenCode auth safely", async () => {
  const directory = mkdtempSync(join(tmpdir(), "anvil-terra-"));
  const authFile = join(directory, "anvil-auth.json");
  const openCodeAuthFile = join(directory, "opencode-auth.json");
  const openCodePayload = JSON.stringify({
    "github-copilot": { refresh: "opencode-oauth-token", access: "opencode-access" },
  });
  writeFileSync(openCodeAuthFile, openCodePayload, "utf8");

  let exchanges = 0;
  let terraCalls = 0;
  const recorded: Array<{ path: string; headers: Headers; body: Record<string, unknown> }> = [];
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      if (path === "/copilot_internal/v2/token") {
        expect(request.headers.get("Authorization")).toBe("Bearer opencode-oauth-token");
        return Response.json({
          token: "terra-session-" + ++exchanges,
          expires_at: Math.floor(Date.now() / 1000) + 300,
        });
      }
      const body = (await request.json()) as Record<string, unknown>;
      recorded.push({ path, headers: request.headers, body });
      terraCalls += 1;
      if (terraCalls === 1) {
        return new Response("unauthorized", { status: 401 });
      }
      return Response.json({
        id: "resp_" + terraCalls,
        object: "response",
        created_at: 1_700_000_000,
        model: "gpt-6.1-terra",
        output: [
          {
            id: "msg_" + terraCalls,
            type: "message",
            role: "assistant",
            status: "completed",
            content: [{ type: "output_text", text: "Terra OK", annotations: [] }],
          },
        ],
        usage: { input_tokens: 10, output_tokens: 4, total_tokens: 14 },
      });
    },
  });

  try {
    const adapter = createGitHubCopilotAdapter({
      authFile,
      openCodeAuthFile,
      fetch: (input, init) => {
        const url = input instanceof Request ? input.url : String(input);
        return fetch(new URL(new URL(url).pathname, server.url), init);
      },
    });
    expect(adapter.status().connected).toBe(true);

    const terra = adapter.chatModel("gpt-6.1-terra");
    // Step 1: user message with image + 401 refresh-and-retry once
    const first = await generateText({
      model: terra,
      messages: [
        {
          role: "user",
          content: [
            { type: "text", text: "Inspect this PNG." },
            { type: "file", mediaType: "image/png", data: "AA==" },
          ],
        },
      ],
    });
    expect(first.text).toBe("Terra OK");
    expect(exchanges).toBe(2);
    expect(recorded).toHaveLength(2);
    expect(recorded[0]!.path).toBe("/responses");
    expect(recorded[0]!.headers.get("Authorization")).toBe("Bearer terra-session-1");
    expect(recorded[0]!.headers.get("X-Initiator")).toBe("user");
    expect(recorded[0]!.headers.get("Copilot-Vision-Request")).toBe("true");
    expect(recorded[0]!.body.store).toBe(false);
    expect(Array.isArray(recorded[0]!.body.input)).toBe(true);
    expect(JSON.stringify(recorded[0]!.body.input)).toContain("input_image");

    expect(recorded[1]!.path).toBe("/responses");
    expect(recorded[1]!.headers.get("Authorization")).toBe("Bearer terra-session-2");
    expect(recorded[1]!.headers.get("X-Initiator")).toBe("user");
    expect(recorded[1]!.headers.get("Copilot-Vision-Request")).toBe("true");
    expect(recorded[1]!.body.store).toBe(false);

    // Step 2: function_call_output continuation -> X-Initiator: agent
    const second = await generateText({
      model: terra,
      messages: [
        { role: "user", content: "Compute 6*7." },
        { role: "assistant", content: [{ type: "tool-call", toolName: "run_code", toolCallId: "call_42", input: { code: "print(42)" } }] },
        { role: "tool", content: [{ type: "tool-result", toolName: "run_code", toolCallId: "call_42", output: { type: "text", value: "42" } }] },
      ],
    });
    expect(second.text).toBe("Terra OK");
    expect(recorded).toHaveLength(3);
    expect(recorded[2]!.path).toBe("/responses");
    expect(recorded[2]!.body.store).toBe(false);
    expect(JSON.stringify(recorded[2]!.body.input)).toContain("function_call_output");
    expect(recorded[2]!.headers.get("X-Initiator")).toBe("agent");
    expect(recorded[2]!.headers.has("Copilot-Vision-Request")).toBe(false);

    // disconnect() must never touch OpenCode's auth file
    adapter.disconnect();
    expect(readFileSync(openCodeAuthFile, "utf8")).toBe(openCodePayload);
  } finally {
    await server.stop(true);
    rmSync(directory, { recursive: true, force: true });
  }
});
