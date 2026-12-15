# Implement one Anvil Desktop task

[Master plan](../RUNE_DESKTOP_PLAN.md) · [Task tracker](PROGRESS.md) · [First task](phases/00-foundation/01-cargo-workspace.md)

Use this workflow when assigned implementation. Reading or reviewing the plan does not start work. Run the Windows rendering demo from the repository root with `cargo +1.99.1 run --manifest-path apps/desktop/Cargo.toml --locked -p anvil-desktop -- --scene rendering`. It uses sample content and needs no server.

## Handoff prompts

**Implementation**

> Read docs/desktop/README.md and PROGRESS.md. Implement exactly one eligible task, using the assigned ID if supplied, otherwise the lowest eligible ID. Follow its file limits and acceptance cases. Run its checks, update its tracker row with evidence and stop. If blocked, record the smallest reproducible failure and the decision needed. Do not approve a phase.

**Review**

> Review the first phase awaiting review in docs/desktop/PROGRESS.md. Check each task’s evidence against the actual diff, rerun the phase checks from docs/desktop/README.md and exercise its review scenario. Record the decision and evidence. Reopen failed tasks by ID. Stop before implementing anything.

## Selecting work

1. Read [repository instructions](../../AGENTS.md). Check `git status --short` and preserve existing work. Use the first phase whose decision is not `approved`. A later phase stays closed until all earlier reviews pass.
2. Read the [tracker](PROGRESS.md) as a Markdown table. IDs are strings. A task is eligible when its status is `pending` and every comma-separated dependency is `done`. Honor an assigned ID only if eligible. For an explicitly assigned retry, first check the blocker and resume from recorded evidence. Never take over someone else’s active task.
3. If every task in the phase is done, hand off for review. If remaining work is blocked, report the missing prerequisite. Otherwise mark just the chosen row `active` with the owner and date. Use one writer per checkout.
4. Open the linked task and its **Read first** links. Read relevant sections and current implementations of directly affected interfaces. Dependency links give context when needed. Do not load every task. Apply the repository guide before adding dependencies or designing interfaces.

## Working boundaries

- Paths start at the repository root. Braces enumerate alternatives and a trailing slash covers that subtree only for the named work. The listed test target is part of the assignment. A new module may add its declaration or re-export to its immediate parent and register a scene in `src/scenes.rs`. Keep other changes inside the listed files.
- Every task may update its [progress](PROGRESS.md) row and append a verified [lesson](LESSONS.md). Shared interface changes, additional dependencies or changes to the web client, backend, protocol, root scripts or unrelated files require a separately scoped decision. The only planned root edit is the ignore rule in 00.01.
- Use local fixtures and temporary data. No personal chats, real credentials, paid calls or live account mutations in automated tests. Keep build outputs under `apps/desktop/target/`. Avoid automatic Git commits or publication.
- Run each card’s commands from the repository root in PowerShell, checking each exit code. A new test target must run actual assertions. Record manual checks separately. Fix failures within scope. Keep failed checks visible and preserve the baseline if unrelated failures existed.

## Closing one task

Use `done` only when all behaviors, required tests and manual checks pass. Record changed files, command results, test counts and observations in the row or its linked evidence entry. A screenshot alone cannot prove state transitions. For `blocked`, include the failure, attempted fix, preserved work and precise next action. End with the task ID and status. The next agent reads the tracker, not a chat transcript.

## Phase review

Use a separate review pass after all tasks in a phase are done. Inspect interfaces, dependency direction, test coverage, extension of the previous phase and any exceptions. Run from the repository root.

```powershell
cargo +1.99.1 fmt --manifest-path apps/desktop/Cargo.toml --all -- --check
cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked --workspace
cargo +1.99.1 clippy --manifest-path apps/desktop/Cargo.toml --locked --workspace --all-targets -- -D warnings
bun test
bun run typecheck
```

From phase 01 onward also run `bun apps/desktop/crates/anvil-client/tests/validate-fixtures.ts`. Recheck the phase’s specific [review scenario](PROGRESS.md#phase-reviews). Inspect at least one changed UI scene in light and dark when relevant. Phase 00 requires an explicit feasibility decision. At phase 10 review the daily-use goals in the [product roadmap](../PRODUCT_ROADMAP_V2.md) before taking on distribution.

Record `approved` with the revision or diff reviewed, scenario results and accepted tradeoffs. Otherwise set `changes_requested` and return affected IDs to `pending` or `blocked` with a concrete reason. Recheck downstream evidence if a prerequisite changes. A review grants no authorization to release externally.
