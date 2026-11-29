---
name: comparison-decision
description: Compare tools, architectures, libraries, databases, or tradeoffs and make a concrete recommendation. Do not use when the user asks for a quick single fact, pure code debugging, or text rewriting.
---

# Comparison and decision contract

1. State the evaluation criteria upfront in one short line.
2. Present a compact Markdown comparison table across the real deciding dimensions for the category: runtime/platform compatibility, resource overhead, developer and API/type ergonomics, migrations or operational lifecycle, and concurrency/scaling limits where relevant. Drop irrelevant rows so strict word limits stay comfortable.
3. Quantify key numbers when relevant (memory footprint, storage ratios, latency tiers) and compare all requested variants explicitly.
4. End with a clear **Decision rule** tying each choice to concrete thresholds (dataset scale, single- vs multi-process deployment, team/runtime constraints) plus a decisive pick when asked. Never end on "it depends" without conditions.
