import { spawn } from "node:child_process";
import type { TurnResourceHandle } from "@anvil/protocol";
import type {
  CodeSandbox,
  CodeSandboxRequest,
  CodeSandboxResult,
  SandboxLanguage,
} from "../types.ts";

export interface DockerCodeSandboxOptions {
  /** Docker CLI executable (default: "docker"). */
  executable?: string;
  /** Arguments prepended before every Docker subcommand (lets tests point at a stub script). */
  executableArgs?: readonly string[];
  images?: Partial<Record<SandboxLanguage, string>>;
  maxTimeoutMs?: number;
  maxOutputBytes?: number;
  maxCodeBytes?: number;
  memoryMb?: number;
  cpus?: number;
  pidsLimit?: number;
  /** Delay before re-checking for a container whose creation raced a forced removal. */
  removeRetryDelayMs?: number;
}

export const DEFAULT_SANDBOX_IMAGES: Readonly<Record<SandboxLanguage, string>> = {
  python: "python:3.13-alpine",
  javascript: "node:22-alpine",
  typescript: "node:22-alpine",
};

interface ResolvedDockerOptions {
  executable: string;
  executableArgs: readonly string[];
  images: Record<SandboxLanguage, string>;
  maxTimeoutMs: number;
  maxOutputBytes: number;
  maxCodeBytes: number;
  memoryMb: number;
  cpus: number;
  pidsLimit: number;
  removeRetryDelayMs: number;
}

const IMAGE_REFERENCE_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._:/@-]{0,254}$/;

const LANGUAGE_RUNTIME: Readonly<
  Record<SandboxLanguage, { extension: string; runner: string }>
> = {
  python: { extension: "py", runner: "python -I -B" },
  javascript: { extension: "mjs", runner: "node --no-warnings" },
  typescript: {
    extension: "ts",
    runner: "node --experimental-transform-types --no-warnings",
  },
};

export class SandboxTimeoutError extends Error {
  constructor(timeoutMs: number) {
    super(`Sandbox execution exceeded ${timeoutMs} ms`);
    this.name = "SandboxTimeoutError";
  }
}

export class SandboxOutputLimitError extends Error {
  constructor(maxBytes: number) {
    super(`Sandbox output exceeded the ${maxBytes}-byte limit`);
    this.name = "SandboxOutputLimitError";
  }
}

export class SandboxUnavailableError extends Error {
  constructor(executable: string, cause: unknown) {
    super(
      `Docker sandbox unavailable: could not start "${executable}" (${cause instanceof Error ? cause.message : String(cause)})`,
    );
    this.name = "SandboxUnavailableError";
  }
}

function assertPositiveInteger(name: string, value: number): void {
  if (!Number.isSafeInteger(value) || value <= 0) {
    throw new RangeError(`${name} must be a positive safe integer`);
  }
}

function resolveOptions(
  options: DockerCodeSandboxOptions = {},
): ResolvedDockerOptions {
  const images: Record<SandboxLanguage, string> = {
    python: options.images?.python?.trim() || DEFAULT_SANDBOX_IMAGES.python,
    javascript:
      options.images?.javascript?.trim() || DEFAULT_SANDBOX_IMAGES.javascript,
    typescript:
      options.images?.typescript?.trim() ||
      options.images?.javascript?.trim() ||
      DEFAULT_SANDBOX_IMAGES.typescript,
  };
  for (const image of Object.values(images)) {
    if (!IMAGE_REFERENCE_PATTERN.test(image)) {
      throw new Error(`Sandbox image "${image}" is not a valid Docker image reference`);
    }
  }
  const resolved: ResolvedDockerOptions = {
    executable: options.executable?.trim() || "docker",
    executableArgs: options.executableArgs ?? [],
    images,
    maxTimeoutMs: options.maxTimeoutMs ?? 30_000,
    maxOutputBytes: options.maxOutputBytes ?? 64_000,
    maxCodeBytes: options.maxCodeBytes ?? 64_000,
    memoryMb: options.memoryMb ?? 256,
    cpus: options.cpus ?? 1,
    pidsLimit: options.pidsLimit ?? 64,
    removeRetryDelayMs: options.removeRetryDelayMs ?? 750,
  };
  assertPositiveInteger("maxTimeoutMs", resolved.maxTimeoutMs);
  assertPositiveInteger("maxOutputBytes", resolved.maxOutputBytes);
  assertPositiveInteger("maxCodeBytes", resolved.maxCodeBytes);
  assertPositiveInteger("memoryMb", resolved.memoryMb);
  assertPositiveInteger("pidsLimit", resolved.pidsLimit);
  assertPositiveInteger("removeRetryDelayMs", resolved.removeRetryDelayMs);
  if (!(resolved.cpus > 0)) {
    throw new RangeError("cpus must be positive");
  }
  return resolved;
}

export function createDockerRunArgs(
  request: Pick<CodeSandboxRequest, "language" | "timeoutMs">,
  options: DockerCodeSandboxOptions = {},
  containerName?: string,
): string[] {
  const resolved = resolveOptions(options);
  const runtime = LANGUAGE_RUNTIME[request.language];
  const file = `/workspace/main.${runtime.extension}`;
  // In-container hard deadline: even if the host CLI dies, the job cannot outlive it.
  const deadlineSeconds = Math.max(1, Math.ceil(request.timeoutMs / 1000) + 1);

  return [
    "run",
    "--rm",
    "--interactive",
    "--pull",
    "never",
    ...(containerName ? ["--name", containerName] : []),
    "--label",
    "anvil.sandbox=1",
    "--network",
    "none",
    "--memory",
    `${resolved.memoryMb}m`,
    "--memory-swap",
    `${resolved.memoryMb}m`,
    "--cpus",
    String(resolved.cpus),
    "--pids-limit",
    String(resolved.pidsLimit),
    "--cap-drop",
    "ALL",
    "--security-opt",
    "no-new-privileges",
    "--read-only",
    "--tmpfs",
    "/tmp:rw,nosuid,nodev,noexec,size=16m",
    "--tmpfs",
    "/workspace:rw,nosuid,nodev,noexec,size=8m,uid=65534,gid=65534",
    "--user",
    "65534:65534",
    "--workdir",
    "/workspace",
    "--env",
    "HOME=/tmp",
    "--entrypoint",
    "/bin/sh",
    resolved.images[request.language],
    "-c",
    `cat > ${file} && exec timeout -s KILL ${deadlineSeconds} ${runtime.runner} ${file}`,
  ];
}

interface CommandResult {
  code: number | null;
  stdout: string;
  stderr: string;
}

function runDockerCommand(
  options: ResolvedDockerOptions,
  args: readonly string[],
  timeoutMs = 120_000,
): Promise<CommandResult> {
  return new Promise((resolve, reject) => {
    let child: ReturnType<typeof spawn>;
    try {
      child = spawn(options.executable, [...options.executableArgs, ...args], {
        stdio: ["ignore", "pipe", "pipe"],
        windowsHide: true,
      });
    } catch (error) {
      reject(error);
      return;
    }
    let stdout = "";
    let stderr = "";
    let settled = false;
    child.stdout?.setEncoding("utf8");
    child.stderr?.setEncoding("utf8");
    child.stdout?.on("data", (chunk: string) => {
      stdout += chunk;
    });
    child.stderr?.on("data", (chunk: string) => {
      stderr += chunk;
    });
    const timer = setTimeout(() => {
      child.kill("SIGKILL");
    }, timeoutMs);
    child.once("error", (error) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(error);
      }
    });
    child.once("close", (code) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        resolve({ code, stdout, stderr });
      }
    });
  });
}

function isNoSuchContainer(stderr: string): boolean {
  return /no such container/i.test(stderr);
}

function isSpawnNotFound(error: unknown): boolean {
  return (
    !!error &&
    typeof error === "object" &&
    (error as { code?: unknown }).code === "ENOENT"
  );
}

function abortReason(signal: AbortSignal): unknown {
  return signal.reason ?? new DOMException("Sandbox run aborted", "AbortError");
}

const sleep = (ms: number) =>
  new Promise<void>((resolve) => setTimeout(resolve, ms));

export class DockerCodeSandbox implements CodeSandbox {
  readonly name = "docker";
  private readonly options: ResolvedDockerOptions;

  constructor(options: DockerCodeSandboxOptions = {}) {
    this.options = resolveOptions(options);
  }

  get images(): Readonly<Record<SandboxLanguage, string>> {
    return this.options.images;
  }

  /** Returns true when the Docker daemon answers `docker info`. */
  async isAvailable(timeoutMs = 10_000): Promise<boolean> {
    try {
      const result = await runDockerCommand(
        this.options,
        ["info", "--format", "{{.ServerVersion}}"],
        timeoutMs,
      );
      return result.code === 0 && result.stdout.trim().length > 0;
    } catch {
      return false;
    }
  }

  /** Ensures every sandbox image exists locally, pulling missing ones. Runs never pull implicitly. */
  async prepare(): Promise<Record<string, "present" | "pulled" | "failed">> {
    const statuses: Record<string, "present" | "pulled" | "failed"> = {};
    for (const image of new Set(Object.values(this.options.images))) {
      try {
        const inspect = await runDockerCommand(
          this.options,
          ["image", "inspect", "--format", "{{.Id}}", image],
          30_000,
        );
        if (inspect.code === 0) {
          statuses[image] = "present";
          continue;
        }
        const pull = await runDockerCommand(
          this.options,
          ["pull", "--quiet", image],
          600_000,
        );
        statuses[image] = pull.code === 0 ? "pulled" : "failed";
      } catch {
        statuses[image] = "failed";
      }
    }
    return statuses;
  }

  private async forceRemove(containerName: string): Promise<void> {
    const first = await runDockerCommand(
      this.options,
      ["rm", "--force", containerName],
      30_000,
    );
    if (first.code === 0) {
      return;
    }
    if (!isNoSuchContainer(first.stderr)) {
      throw new Error(
        `Failed to remove sandbox container "${containerName}": ${first.stderr.trim() || `exit code ${first.code}`}`,
      );
    }
    // The CLI may have been killed while the daemon was still creating the container.
    await sleep(this.options.removeRetryDelayMs);
    const second = await runDockerCommand(
      this.options,
      ["rm", "--force", containerName],
      30_000,
    );
    if (second.code !== 0 && !isNoSuchContainer(second.stderr)) {
      throw new Error(
        `Failed to remove sandbox container "${containerName}": ${second.stderr.trim() || `exit code ${second.code}`}`,
      );
    }
  }

  async run(request: CodeSandboxRequest): Promise<CodeSandboxResult> {
    if (request.networkEnabled !== false) {
      throw new Error("Docker sandbox network access is disabled by policy");
    }
    if (!(request.language in LANGUAGE_RUNTIME)) {
      throw new Error(`Unsupported sandbox language: ${String(request.language)}`);
    }
    assertPositiveInteger("timeoutMs", request.timeoutMs);
    assertPositiveInteger("maxOutputBytes", request.maxOutputBytes);
    if (Buffer.byteLength(request.code, "utf8") > this.options.maxCodeBytes) {
      throw new Error(
        `Sandbox code exceeded the ${this.options.maxCodeBytes}-byte limit`,
      );
    }
    if (request.signal?.aborted) {
      throw abortReason(request.signal);
    }

    const timeoutMs = Math.min(request.timeoutMs, this.options.maxTimeoutMs);
    const outputLimit = Math.min(
      request.maxOutputBytes,
      this.options.maxOutputBytes,
    );
    const containerName = `anvil-sbx-${crypto.randomUUID().replace(/-/g, "").slice(0, 20)}`;
    const startedAt = performance.now();

    const stdout: Buffer[] = [];
    const stderr: Buffer[] = [];
    let outputBytes = 0;
    let timedOut = false;
    let aborted = false;
    let outputExceeded = false;
    let spawnError: unknown;
    let exited = false;
    let removal: Promise<void> | undefined;
    let daemonUnavailable = false;

    let child: ReturnType<typeof spawn>;
    try {
      child = spawn(
        this.options.executable,
        [
          ...this.options.executableArgs,
          ...createDockerRunArgs({ language: request.language, timeoutMs }, this.options, containerName),
        ],
        { stdio: ["pipe", "pipe", "pipe"], windowsHide: true },
      );
    } catch (error) {
      throw isSpawnNotFound(error)
        ? new SandboxUnavailableError(this.options.executable, error)
        : error;
    }
    const childStdin = child.stdin!;
    const childStdout = child.stdout!;
    const childStderr = child.stderr!;

    const exitPromise = new Promise<number | null>((resolve) => {
      child.once("error", (error) => {
        spawnError = error;
        exited = true;
        resolve(null);
      });
      child.once("close", (code) => {
        exited = true;
        resolve(code);
      });
    });

    const removeContainer = (): Promise<void> => {
      if (daemonUnavailable || isSpawnNotFound(spawnError)) {
        return Promise.resolve();
      }
      removal ??= this.forceRemove(containerName);
      return removal;
    };

    // Killing only the local CLI leaves the container running, so termination always force-removes it.
    const terminate = async (): Promise<void> => {
      if (!exited) {
        child.kill("SIGKILL");
      }
      await Promise.all([exitPromise, removeContainer()]);
    };

    const resource: TurnResourceHandle = {
      id: containerName,
      onTurnEnded: async () => {
        if (!exited) {
          aborted = true;
        }
        await terminate();
      },
    };
    request.onResource?.(resource);

    const collect = (target: Buffer[]) => (chunk: Buffer) => {
      if (outputExceeded) {
        return;
      }
      outputBytes += chunk.byteLength;
      if (outputBytes > outputLimit) {
        outputExceeded = true;
        void terminate().catch(() => undefined);
        return;
      }
      target.push(chunk);
    };
    childStdout.on("data", collect(stdout));
    childStderr.on("data", collect(stderr));
    childStdin.on("error", () => {
      // EPIPE when the process dies early is reported through exit status instead.
    });

    const onAbort = (): void => {
      aborted = true;
      void terminate().catch(() => undefined);
    };
    request.signal?.addEventListener("abort", onAbort, { once: true });
    const timer = setTimeout(() => {
      timedOut = true;
      void terminate().catch(() => undefined);
    }, timeoutMs);

    let primaryError: unknown;
    try {
      childStdin.end(request.code);
      const exitCode = await exitPromise;

      if (spawnError) {
        primaryError = isSpawnNotFound(spawnError)
          ? new SandboxUnavailableError(this.options.executable, spawnError)
          : spawnError;
        throw primaryError;
      }
      if (aborted || request.signal?.aborted) {
        primaryError = request.signal?.aborted
          ? abortReason(request.signal)
          : new DOMException("Sandbox run aborted", "AbortError");
        throw primaryError;
      }
      if (timedOut) {
        primaryError = new SandboxTimeoutError(timeoutMs);
        throw primaryError;
      }
      if (outputExceeded) {
        primaryError = new SandboxOutputLimitError(outputLimit);
        throw primaryError;
      }
      const stderrText = Buffer.concat(stderr).toString("utf8");
      if (exitCode && /dockerDesktopLinuxEngine|cannot connect to the Docker daemon|is the docker daemon running|error during connect|failed to connect to the docker/i.test(stderrText)) {
        daemonUnavailable = true;
        primaryError = new SandboxUnavailableError(this.options.executable, stderrText.trim());
        throw primaryError;
      }
      if (exitCode === 125 && /no such image|unable to find image|pull access denied/i.test(stderrText)) {
        primaryError = new Error(
          `Sandbox image for ${request.language} is not available locally (${this.options.images[request.language]}); run prepare() or docker pull first`,
        );
        throw primaryError;
      }

      return {
        stdout: Buffer.concat(stdout).toString("utf8"),
        stderr: stderrText,
        exitCode: exitCode ?? 137,
        durationMs: Math.round((performance.now() - startedAt) * 100) / 100,
        artifacts: [],
      };
    } finally {
      clearTimeout(timer);
      request.signal?.removeEventListener("abort", onAbort);
      if (primaryError !== undefined && !isSpawnNotFound(spawnError)) {
        try {
          await terminate();
        } catch {
          // Cleanup failure must never mask the original execution error.
        }
      }
    }
  }
}

export function createDockerCodeSandbox(
  options?: DockerCodeSandboxOptions,
): DockerCodeSandbox {
  return new DockerCodeSandbox(options);
}

export function createDockerCodeSandboxFromEnv(
  env: Record<string, string | undefined> = process.env,
): DockerCodeSandbox | undefined {
  const mode = env.ANVIL_CODE_SANDBOX?.trim().toLowerCase();
  if (mode === "off" || mode === "false" || mode === "0") {
    return undefined;
  }
  return createDockerCodeSandbox({
    executable: env.ANVIL_DOCKER_EXECUTABLE,
    images: {
      python: env.ANVIL_SANDBOX_PYTHON_IMAGE,
      javascript: env.ANVIL_SANDBOX_NODE_IMAGE,
      typescript: env.ANVIL_SANDBOX_NODE_IMAGE,
    },
  });
}
