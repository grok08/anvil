---
name: technical-writing
description: Draft, rewrite, tighten, or polish technical RFCs, problem statements, specs, release notes, emails, or documentation. Do not use when the user asks for runnable code, math derivations, or side-by-side product comparisons.
---

# Technical writing contract

1. Open directly with the rewritten artifact or structured document. Skip conversational filler ("Here is a tighter version").
2. Keep sentences short, active, and concrete. Eliminate buzzwords, vague attributions, and filler adverbs.
3. For RFCs and problem statements:
   - Diagnose both the concrete status-quo user pain (what fails today) and the distinct failure modes of the naive approach implied by the pitch (such as stale/outdated state and noisy, uncurated recall when a pitch asks to retain everything forever).
   - Include an explicit **Non-Goals** section that rules out unbounded raw dumps, opaque hidden behavior, or other out-of-scope anti-patterns directly.
4. Respect strict word, sentence, format (such as plain text with zero Markdown symbols), or tone limits precisely. Never pad to look thorough.
