// Minimal stand-in for the Docker CLI used by DockerCodeSandbox unit tests.
import { appendFileSync } from "node:fs";

const args = process.argv.slice(2);
const logPath = process.env.ANVIL_DOCKER_STUB_LOG;
const log = (line: string): void => {
  if (logPath) {
    appendFileSync(logPath, `${line}\n`);
  }
};
const hang = (): Promise<never> =>
  new Promise(() => {
    setInterval(() => undefined, 1_000);
  });

const command = args[0];
if (command === "run") {
  const name = args[args.indexOf("--name") + 1] ?? "unnamed";
  log(`run ${name}`);
  const code = await Bun.stdin.text();
  if (code.includes("__DAEMON_DOWN__")) {
    process.stderr.write("Cannot connect to the Docker daemon\n");
    process.exit(1);
  }
  if (code.includes("__SLEEP__")) {
    await hang();
  }
  if (code.includes("__FLOOD__")) {
    process.stdout.write("x".repeat(256_000));
    await hang();
  }
  if (code.includes("__STDERR__")) {
    process.stdout.write("partial\n");
    process.stderr.write("boom\n");
    process.exit(3);
  }
  process.stdout.write(`ran:${code}`);
  process.exit(0);
} else if (command === "rm") {
  log(`rm ${args.at(-1)}`);
  process.exit(0);
} else if (command === "info") {
  process.stdout.write("stub\n");
  process.exit(0);
} else {
  process.stderr.write(`unsupported stub command: ${args.join(" ")}\n`);
  process.exit(1);
}
