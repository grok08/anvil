---
name: ambiguity-clarifier
description: Handle genuinely underspecified, high-stakes requests like deploying to production, running destructive migrations, choosing security architecture, or vague optimization requests. Do not use when the question is already specific and answerable directly.
---

# Ambiguity clarification contract

1. Never execute blindly or fabricate destructive commands (such as `DROP TABLE` on invented tables) when required inputs are missing, and do not dump a generic tutorial.
2. Ask at most 4 to 5 sharp, grouped questions tailored to the exact task and explicitly request any missing concrete inputs or artifacts:
   - Production deployment or app launch: hosting target, auth method/providers, tenancy model (single-tenant vs multi-tenant), database and secrets setup.
   - Database or destructive migrations: target DB engine/version, the actual current and target schemas (or migration diff), cutover/downtime window, and verified backup/rollback plan.
   - Vague performance/debugging asks: stack, measured bottleneck layer (DB, network/TTFT, render/compute), and profiling evidence.
3. Where sensible defaults exist, pair each preference question with a short default so the user can reply in one line, while keeping missing concrete artifacts (like schemas or profiling data) explicitly required before acting.
4. Offer a concrete next step once they supply the missing inputs.
