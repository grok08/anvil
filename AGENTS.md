# Anvil repository guide

Read these files before changing matching subsystems:

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): locked Bun/Hono/Drizzle/Vite stack, module dependency rules, `TurnEvent` protocol, and Milestone 0 through Milestone 4 exit gates. Read before adding dependencies, creating packages, or designing cross-package interfaces.
- [docs/ENGINEERING_LESSONS.md](docs/ENGINEERING_LESSONS.md): verified wire-protocol facts, Bun 1.4 / TypeScript 7 / Zod v4 gotchas, search/extraction/citation traps, and eval benchmark rules from prior sessions. Read before editing `packages/models`, `packages/tools`, `packages/engine`, `packages/evals`, provider adapters, or benchmark rubrics.

Verification commands (use `;` between commands in Windows PowerShell 5.1):

- `bun test` runs all workspace tests.
- `bun run typecheck` runs `tsc --noEmit` across every workspace package.

Session wrap-up:

- When the user ends or wraps up a session ("end session", "finish session", "wrap up", "done for today", or "capture lessons"), run [.agents/skills/session-retro/SKILL.md](.agents/skills/session-retro/SKILL.md) before closing out.

Build cleanup:

- Once Rust/desktop testing (`apps/desktop`) is finished, delete `apps/desktop/target` (e.g., `cargo clean --manifest-path apps/desktop/Cargo.toml` or remove `apps/desktop/target`) so multi-GB build artifacts do not remain on disk.

## Commit and push

When the user says “commit”, split the requested changes into individual, small, composable, independently buildable commits, then push them to the current branch’s upstream unless the user asks otherwise.

- Never bundle a whole phase, multiple desktop tasks, or unrelated modules/views into one giant commit. Commit each task or cohesive change separately (for example, one commit per task card such as `02.01`, `02.02`, etc., or per independent module/feature and its tests).
- Review the working tree and index first. Stage only the requested changes, using individual hunks when a file contains unrelated edits. Preserve unrelated staged and unstaged work.
- Give each commit one purpose and a concise, scoped subject matching the repository history. Keep required tests, fixtures, manifests and lockfile changes with the behavior they support. Separate independent fixes, features and documentation.
- Check each staged diff and verify every commit builds and passes its relevant checks before creating the next commit or pushing. Push only the intended branch without force, then confirm the remote tip matches the local commit. Report the commit range, checks and any blockers.
