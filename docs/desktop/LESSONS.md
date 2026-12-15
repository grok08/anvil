# Desktop implementation lessons

[Workflow](README.md) · [Rune reference](RUNE_REFERENCE.md)

Append a lesson only after reproducing it. Include date, task, exact revision, symptom, evidence, decision and retest condition. Keep active blockers and progress in [the tracker](PROGRESS.md).

## 2026-12-15 · Pre-plan Windows experiment

The temporary prototype ran outside this repository on Windows MSVC with Rust 1.99.1 and [Rune 0d8a953](https://github.com/anomalyco/rune/blob/0d8a953d5716d460fbbdbcd8b301b95527eefcb5/Cargo.toml). No workspace, product implementation or acceptance result carries over. Reproduce the findings in phase 00.

| Observation | Consequence |
| --- | --- |
| Five upstream overrides produced an unused winit warning. Four built without that warning | Reuse the four-entry Windows graph in the Rune reference. Check the actual lockfile on a version change |
| The headless runtime showed five successive text updates from an in-memory Anvil server with a scripted model. The reader ignored 11 keep-alives and observed completion | The current server boundary is sufficient for a local chat prototype. The probe did not exercise the full Rust scheduler, real model, steer or approval UI |
| Four existing Bun server tests passed for streaming, branching, steer conflict, heartbeat and approval behavior | Rerun them in 03.07 along with desktop integration tests |
| Clicking a web-style link returned the URL. Clicking a custom destination returned `anvil-cite:2` | Resolve the latter against the active turn’s source map. Do not use URL equality to recover a citation number |
| A table, syntax highlighting, Mermaid, bar and line charts and a composer appeared. Regular OpenMono WOFF2 decoded | Check bold, italic and actual font selection separately. Live window accessibility and crispness remain unverified |
| Inline and fenced equations still showed source in both the initial and two-second captures | Keep readable source and require a documented math decision. A feature flag alone is insufficient evidence |
| One text-only warm rebuild took 12.55 s, with an unoptimized executable of 103,152,128 bytes | These are single probe observations. Dependency downloads, a restarted build and lock waiting invalidate a clean cold-build estimate. Measure the actual workspace and release profile separately |

## Future entry format

- Date, task ID and pin
- Reproduction and observed result
- Verified fix or explicit limitation
- Affected reference, regression test and when to recheck
