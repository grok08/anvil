---
name: session-retro
description: Capture durable engineering lessons when the user ends, finishes, or wraps up a session ("end session", "finish session", "wrap up", "done for today", "capture lessons") or closes a milestone. Audits the session for traps, encodes fixes structurally first, updates docs/ENGINEERING_LESSONS.md, and prunes stale notes. Do not run mid-task while implementation is still underway.
---

# Session retro

Extract only durable lessons that prevent future sessions from hitting the same trap. If no real trap occurred, report "No new durable lessons from this session" and modify zero files.

## Step 1: Audit the session for real traps

Inspect the conversation, git diff, test failures, and live run outputs from this session. Keep a candidate only when it matches at least one concrete trap:

- A live API, SDK, runtime, compiler, or OS behaved differently from docs or assumptions.
- A test, real server check, or user review caught a silent bug, false pass, or misleading metric.
- A non-obvious invariant or workaround had to be discovered by trial and error.
- An empirical measurement (latency, token burn, cost, failure rate) changes how a later milestone must be designed.

Drop routine feature work, obvious syntax typos, and facts already visible in `package.json`, config files, or `--help` output.

## Step 2: Route each lesson to the strongest layer

Apply the highest-leverage layer that fits each verified lesson:

1. **Code, type, or test (preferred):** When a type constraint, helper wrapper, or regression test can block the trap permanently, add or note the structural fix instead of relying on prose alone.
2. **`docs/ARCHITECTURE.md` Section 7:** When a verified finding changes a locked endpoint, stack choice, or contract, add one dated row to the Architecture Decision Log.
3. **`docs/ENGINEERING_LESSONS.md`:** When a gotcha or empirical finding needs judgment across future sessions, add a short entry under the matching domain heading. Write each entry with three concrete facts: what broke, the exact evidence (file path, error, or measured number), and the rule to follow.
4. **`AGENTS.md`:** Add a one-line context pointer only when a brand-new subsystem or recurring trap needs automatic session-start routing. Keep `AGENTS.md` short; never paste full lessons into it.

## Step 3: Prune sediment

Before finishing edits to `docs/ENGINEERING_LESSONS.md`:

- Merge duplicate rules under one heading instead of appending a second copy.
- Delete or update any prior lesson that is now superseded or enforced automatically by code or tests.
- Keep prose direct, literal, and free of filler (real file paths, real symbol names, measured numbers).

## Step 4: Verify and report

- If any code or test file changed, run `bun test` and `bun run typecheck` and confirm exit code 0.
- Report a short summary listing: (1) traps encoded in code or tests, (2) entries added or pruned in `docs/ENGINEERING_LESSONS.md`, (3) any row added to `docs/ARCHITECTURE.md` Section 7, and (4) any skipped non-durable items.
