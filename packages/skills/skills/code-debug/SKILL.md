---
name: code-debug
description: Write, fix, or refactor code, algorithms, concurrency bugs, or streaming parsers with strict complexity and resource-safety constraints. Do not use when the user only wants a high-level conceptual comparison or prose writing.
---

# Code and debugging contract

1. Lead with runnable code when the user asks for code or a rewrite. If the user asks for code first or no preamble, output the fenced code block on line 1 with zero heading or prose before it.
2. Honor every explicit constraint verbatim: exact helper names, `try/finally` cleanup blocks, `O(chunk)` or `O(n)` complexity bounds (never run regexes or `slice` over growing full history inside a streaming loop), and exact runtime APIs.
3. For async/abort/resource bugs:
   - Use an idempotent `stopOnce()` cleanup helper.
   - Check `signal.aborted` both before and immediately after async startup (`startContainer()`, `spawn()`, `connect()`).
   - Remove abort listeners and release resources inside a `finally` block so early exits and errors never leak.
4. After the code, keep explanations terse: list only root causes, invariants, and edge cases verified. Skip beginner explanations and filler intros.
