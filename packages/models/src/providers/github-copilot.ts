import { createOpenAI } from "@ai-sdk/openai";
import { createOpenAICompatible } from "@ai-sdk/openai-compatible";
import { wrapLanguageModel } from "ai";
import {
  CopilotDeviceFlowStartSchema,
  type CopilotDeviceFlowPoll,
  type ProviderAuthStatus,
} from "@anvil/protocol";
import { z } from "zod";
import { createAuthStore } from "../auth-store.ts";
import { ANVIL_USER_AGENT } from "../constants.ts";
import { createHeaderEnforcingFetch, type FetchLike } from "./fetch-headers.ts";

const SessionSchema = z.object({
  token: z.string().min(1),
  expires_at: z.number().positive(),
  endpoints: z.object({ api: z.string() }).optional(),
});
const PollSchema = z.object({
  access_token: z.string().min(1).optional(),
  error: z.string().optional(),
});

export const DEFAULT_COPILOT_CLIENT_ID = "Iv1.b507a08c87ecfe98";

export class CopilotConfigError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "CopilotConfigError";
  }
}

export class CopilotAuthError extends Error {
  readonly statusCode: number;
  constructor(message: string, statusCode = 503) {
    super(message);
    this.name = "CopilotAuthError";
    this.statusCode = statusCode;
  }
}

interface GitHubCopilotConfig {
  fetch?: FetchLike;
  clientId?: string;
  authFile?: string;
  openCodeAuthFile?: string | null;
  token?: string;
}

function inspectContent(value: unknown): boolean {
  return Array.isArray(value) && value.some((part) => {
    if (!part || typeof part !== "object") return false;
    const record = part as { type?: unknown; content?: unknown };
    return (
      record.type === "image_url" ||
      record.type === "input_image" ||
      record.type === "image" ||
      inspectContent(record.content)
    );
  });
}

export function createGitHubCopilotAdapter(config: GitHubCopilotConfig = {}) {
  const baseFetch = config.fetch ?? globalThis.fetch;
  const clientId = config.clientId?.trim() || DEFAULT_COPILOT_CLIENT_ID;
  const store = createAuthStore({
    path: config.authFile,
    openCodeAuthPath:
      config.openCodeAuthFile !== undefined
        ? config.openCodeAuthFile
        : config.authFile !== undefined
          ? null
          : undefined,
  });
  const deviceFlows = new Map<string, { interval: number; expires: number; nextPoll: number }>();
  let session: z.infer<typeof SessionSchema> | undefined;
  let refresh: Promise<z.infer<typeof SessionSchema>> | undefined;
  let authVersion = 0;
  const headers = {
    "User-Agent": ANVIL_USER_AGENT,
    "Copilot-Integration-Id": "vscode-chat",
    "Editor-Version": "vscode/1.99.0",
    "Editor-Plugin-Version": "copilot-chat/0.26.0",
    "Openai-Intent": "conversation-panel",
  };

  function resetSession() {
    authVersion++;
    session = undefined;
    refresh = undefined;
  }

  async function deviceRequest(path: string, params: Record<string, string> = {}) {
    let response: Response;
    try {
      response = await baseFetch("https://github.com/login/" + path, {
        method: "POST",
        headers: { Accept: "application/json" },
        body: new URLSearchParams({ client_id: clientId, ...params }),
        redirect: "error",
        signal: AbortSignal.timeout(15_000),
      });
    } catch (error) {
      throw new CopilotAuthError(
        "GitHub device authorization request failed: " +
          (error instanceof Error ? error.message : String(error)),
        503,
      );
    }
    if (!response.ok) {
      throw new CopilotAuthError(
        "GitHub device authorization failed (" + response.status + ").",
        response.status >= 400 && response.status < 500 ? 400 : 503,
      );
    }
    return response.json();
  }

  function getSession() {
    if (session && session.expires_at * 1000 > Date.now() + 60_000) return Promise.resolve(session);
    if (refresh) return refresh;
    const token = config.token ?? store.getToken();
    if (!token) throw new CopilotConfigError("Connect GitHub Copilot in the model menu.");
    const version = authVersion;
    refresh = (async () => {
      try {
        const response = await baseFetch("https://api.github.com/copilot_internal/v2/token", {
          headers: { ...headers, Accept: "application/json", Authorization: "Bearer " + token },
          redirect: "error",
          signal: AbortSignal.timeout(15_000),
        });
        if (!response.ok) {
          throw new CopilotAuthError(
            "GitHub Copilot token exchange failed (" + response.status + ").",
            response.status === 401 || response.status === 403 ? 401 : 503,
          );
        }
        const next = SessionSchema.parse(await response.json());
        if (version !== authVersion) throw new CopilotAuthError("GitHub Copilot credentials changed.", 409);
        return session = next;
      } finally {
        if (version === authVersion) refresh = undefined;
      }
    })();
    return refresh;
  }

  const copilotFetch = createHeaderEnforcingFetch(async (input, init) => {
    const rawUrl = input instanceof Request ? input.url : String(input);
    const path = new URL(rawUrl).pathname;
    let payload: Record<string, unknown> = {};
    if (typeof init?.body === "string" && init.body.trim().length > 0) {
      try {
        const parsed: unknown = JSON.parse(init.body);
        if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
          payload = parsed as Record<string, unknown>;
        }
      } catch {
        payload = {};
      }
    }
    const messages = payload.messages ?? payload.input;
    const last = Array.isArray(messages) ? messages.at(-1) : undefined;
    const continuation = last?.role === "tool" || (
      Array.isArray(messages) &&
      messages.findLast((entry) =>
        entry &&
        typeof entry === "object" &&
        ((entry as { type?: unknown }).type === "function_call_output" ||
          (entry as { role?: unknown }).role === "user")
      )?.type === "function_call_output"
    );
    const hasVision = inspectContent(messages);

    const sendWithSession = async (current: z.infer<typeof SessionSchema>) => {
      init?.signal?.throwIfAborted();
      const target = new URL(current.endpoints?.api ?? "https://api.githubcopilot.com");
      if (target.protocol !== "https:" || !/(^|\.)githubcopilot\.com$/i.test(target.hostname)) {
        throw new CopilotAuthError("GitHub returned an invalid Copilot API endpoint.", 503);
      }
      const requestHeaders = new Headers(init?.headers);
      requestHeaders.set("Authorization", "Bearer " + current.token);
      requestHeaders.set("X-Initiator", continuation ? "agent" : "user");
      if (hasVision) requestHeaders.set("Copilot-Vision-Request", "true");
      const requestInit: RequestInit = {
        ...(input instanceof Request
          ? { method: input.method, body: input.body ?? undefined }
          : {}),
        ...init,
        headers: requestHeaders,
        redirect: "error",
      };
      return baseFetch(new URL(path, target), requestInit);
    };

    const current = await getSession();
    let response = await sendWithSession(current);
    if (response.status === 401) {
      await response.body?.cancel().catch(() => undefined);
      if (session === current) {
        resetSession();
      }
      const refreshed = await getSession();
      response = await sendWithSession(refreshed);
    }
    return response;
  }, headers);
  const sdkConfig = { baseURL: "https://api.githubcopilot.com", apiKey: "copilot", fetch: copilotFetch };
  const openai = createOpenAI({ ...sdkConfig, name: "github-copilot" });
  const compatible = createOpenAICompatible({ ...sdkConfig, name: "github-copilot", includeUsage: true });

  return {
    chatModel(model: string) {
      if (!/^gpt-6(?:[.-]|$)/.test(model)) return compatible.chatModel(model);
      return wrapLanguageModel({
        model: openai.responses(model),
        middleware: {
          specificationVersion: "v4",
          async transformParams({ params }) {
            return {
              ...params,
              providerOptions: { ...params.providerOptions, openai: { ...params.providerOptions?.openai, store: false } },
            };
          },
        },
      });
    },
    status(): ProviderAuthStatus {
      const provider = "github-copilot";
      try {
        return {
          provider,
          connected: Boolean(config.token ?? store.getToken()),
          expiresAt: session ? new Date(session.expires_at * 1000).toISOString() : undefined,
        };
      } catch {
        return { provider, connected: false, error: "Unable to read the Copilot credential store." };
      }
    },
    async startDeviceFlow() {
      const version = authVersion;
      const grant = z.object({
        device_code: z.string(),
        user_code: z.string(),
        verification_uri: z.string(),
        expires_in: z.number(),
        interval: z.number(),
      }).parse(await deviceRequest("device/code", { scope: "read:user" }));
      if (version !== authVersion) throw new CopilotAuthError("GitHub Copilot credentials changed.", 409);
      const flow = CopilotDeviceFlowStartSchema.parse({
        deviceCode: grant.device_code,
        userCode: grant.user_code,
        verificationUri: grant.verification_uri,
        expiresIn: grant.expires_in,
        interval: grant.interval,
      });
      const now = Date.now();
      for (const [id, pending] of deviceFlows) {
        if (pending.expires <= now) deviceFlows.delete(id);
      }
      deviceFlows.set(flow.deviceCode, {
        interval: flow.interval,
        expires: now + flow.expiresIn * 1000,
        nextPoll: now + flow.interval * 1000,
      });
      return flow;
    },
    async pollDeviceFlow(code: string): Promise<CopilotDeviceFlowPoll> {
      const flow = deviceFlows.get(code);
      const now = Date.now();
      if (!flow || flow.expires <= now) {
        deviceFlows.delete(code);
        return { status: "expired" };
      }
      if (now < flow.nextPoll) return { status: "pending" };
      flow.nextPoll = Infinity;
      try {
        const result = PollSchema.parse(await deviceRequest("oauth/access_token", {
          device_code: code,
          grant_type: "urn:ietf:params:oauth:grant-type:device_code",
        }));
        if (deviceFlows.get(code) !== flow) return { status: "expired" };
        if (result.access_token) {
          store.setToken(result.access_token);
          deviceFlows.clear();
          resetSession();
          return { status: "authorized" };
        }
        if (result.error === "authorization_pending") return { status: "pending" };
        if (result.error === "slow_down") {
          flow.interval += 5;
          return { status: "slow_down" };
        }
        deviceFlows.delete(code);
        return { status: result.error === "expired_token" ? "expired" : "denied" };
      } finally {
        flow.nextPoll = Date.now() + flow.interval * 1000;
      }
    },
    disconnect() {
      if (config.token) {
        throw new CopilotConfigError("Remove GITHUB_COPILOT_TOKEN to disconnect the environment credential.");
      }
      store.setToken();
      deviceFlows.clear();
      resetSession();
    },
  };
}

export type GitHubCopilotAdapter = ReturnType<typeof createGitHubCopilotAdapter>;
