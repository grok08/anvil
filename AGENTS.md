# Anvil repository guide

Read these files before changing matching subsystems:

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): locked Bun/Hono/Drizzle/Vite stack, module dependency rules, `TurnEvent` protocol, and Milestone 0 through Milestone 4 exit gates. Read before adding dependencies, creating packages, or designing cross-package interfaces.
- [docs/ENGINEERING_LESSONS.md](docs/ENGINEERING_LESSONS.md): verified wire-protocol facts, Bun 1.4 / TypeScript 7 / Zod v4 gotchas, search/extraction/citation traps, and eval benchmark rules from prior sessions. Read before editing `packages/models`, `packages/tools`, `packages/engine`, `packages/evals`, provider adapters, or benchmark rubrics.

Verification commands (use `;` between commands in Windows PowerShell 5.1):

- `bun test` runs all workspace tests.
- `bun run typecheck` runs `tsc --noEmit` across every workspace package.

Session wrap-up:

- When the user ends or wraps up a session ("end session", "finish session", "wrap up", "done for today", or "capture lessons"), run [.agents/skills/session-retro/SKILL.md](.agents/skills/session-retro/SKILL.md) before closing out.

