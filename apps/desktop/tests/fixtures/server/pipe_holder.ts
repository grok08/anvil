// Bounded descendant fixture: inherits the fake server's stdout/stderr pipes for a short,
// deterministic lifetime, then records that it exited so tests can prove cleanup.
import { appendFileSync } from "node:fs";

const logPath = process.argv[2] ?? "";
const delayMs = Number.parseInt(process.argv[3] ?? "1200", 10);

setTimeout(() => {
  if (!logPath) return;
  try {
    appendFileSync(logPath, "holder-exit\n");
  } catch {
    // Best-effort diagnostic log in the ignored target tree.
  }
}, delayMs);
