import type {
  CodeSandbox,
  CodeSandboxRequest,
  CodeSandboxResult,
} from "../types.ts";
import {
  createDockerCodeSandboxFromEnv,
  DockerCodeSandbox,
} from "./docker.ts";
import {
  createLocalWasmSandbox,
  type LocalWasmSandboxOptions,
} from "./local-wasm.ts";

const DOCKER_AUTO_PROBE_TIMEOUT_MS = 250;

export class AutoCodeSandbox implements CodeSandbox {
  readonly name = "auto";
  private readonly docker: DockerCodeSandbox | undefined;
  private readonly local: CodeSandbox;
  private readonly probeTimeoutMs: number;
  private resolvedPromise: Promise<CodeSandbox> | undefined;

  constructor(options: {
    docker?: DockerCodeSandbox;
    local?: CodeSandbox;
    probeTimeoutMs?: number;
  } = {}) {
    this.docker = options.docker;
    this.local = options.local ?? createLocalWasmSandbox();
    this.probeTimeoutMs = options.probeTimeoutMs ?? DOCKER_AUTO_PROBE_TIMEOUT_MS;
  }

  async resolve(): Promise<CodeSandbox> {
    if (!this.resolvedPromise) {
      this.resolvedPromise = (async () => {
        if (this.docker && (await this.docker.isAvailable(this.probeTimeoutMs))) {
          return this.docker;
        }
        return this.local;
      })();
    }
    return this.resolvedPromise;
  }

  async run(request: CodeSandboxRequest): Promise<CodeSandboxResult> {
    const target = await this.resolve();
    return target.run(request);
  }

  dispose(): void {
    if ("dispose" in this.local && typeof this.local.dispose === "function") {
      this.local.dispose();
    }
  }
}

export function createDefaultCodeSandbox(
  env: Record<string, string | undefined> = process.env,
  localOptions?: LocalWasmSandboxOptions,
): CodeSandbox | undefined {
  const legacyToggle = env.ANVIL_CODE_SANDBOX?.trim().toLowerCase();
  if (legacyToggle === "off" || legacyToggle === "false" || legacyToggle === "0") {
    return undefined;
  }

  const mode = env.ANVIL_SANDBOX?.trim().toLowerCase() || "local";
  if (mode === "off" || mode === "false" || mode === "0" || mode === "none") {
    return undefined;
  }

  if (mode === "docker") {
    return createDockerCodeSandboxFromEnv(env);
  }

  const local = createLocalWasmSandbox({
    hostEnv: env,
    ...localOptions,
  });

  if (mode === "auto") {
    return new AutoCodeSandbox({
      docker: createDockerCodeSandboxFromEnv(env),
      local,
      probeTimeoutMs: DOCKER_AUTO_PROBE_TIMEOUT_MS,
    });
  }

  return local;
}
