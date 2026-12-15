# Desktop progress

This is the only task status register. [Workflow](README.md) · [Master plan](../RUNE_DESKTOP_PLAN.md)

Pick the lowest eligible pending ID in the first unapproved phase. Earlier phase reviews must be approved even when a task lists only direct technical prerequisites. A dash means no dependency or no evidence. The feasibility experiment earns no task credit.

## Tasks

| ID | Task | Depends on | Status | Evidence or blocker |
| --- | --- | --- | --- | --- |
| 00.01 | [Pin the Cargo workspace](phases/00-foundation/01-cargo-workspace.md) | - | pending | - |
| 00.02 | [Open a deterministic native window](phases/00-foundation/02-minimal-window.md) | 00.01 | pending | - |
| 00.03 | [Load the Anvil palette and OpenMono](phases/00-foundation/03-theme-fonts.md) | 00.02 | pending | - |
| 00.04 | [Decide whether the renderer is viable](phases/00-foundation/04-rendering-probe.md) | 00.03 | pending | - |
| 01.01 | [Define the shared wire types](phases/01-client/01-protocol-core.md) | 00.01 | pending | - |
| 01.02 | [Decode the complete turn event union](phases/01-client/02-turn-events.md) | 01.01 | pending | - |
| 01.03 | [Validate snapshots against Zod and Rust](phases/01-client/03-snapshot-contracts.md) | 01.02 | pending | - |
| 01.04 | [Frame server-sent events correctly](phases/01-client/04-sse-parser.md) | 01.02 | pending | - |
| 01.05 | [Implement basic REST operations](phases/01-client/05-rest-client.md) | 01.03 | pending | - |
| 01.06 | [Open and control turn streams](phases/01-client/06-turn-transport.md) | 01.04, 01.05 | pending | - |
| 02.01 | [Connect workers to the UI thread](phases/02-shell/01-app-runtime.md) | 00.04, 01.06 | pending | - |
| 02.02 | [Load the local catalog and threads](phases/02-shell/02-startup.md) | 02.01 | pending | - |
| 02.03 | [Group and select conversations](phases/02-shell/03-sidebar.md) | 02.02 | pending | - |
| 02.04 | [Select a model from the catalog](phases/02-shell/04-model-picker.md) | 02.02 | pending | - |
| 02.05 | [Show the selected conversation](phases/02-shell/05-timeline.md) | 02.03, 02.04 | pending | - |
| 03.01 | [Edit and persist scoped drafts](phases/03-chat/01-composer.md) | 02.05 | pending | - |
| 03.02 | [Pace streamed output with one clock](phases/03-chat/02-scheduler.md) | 02.01 | pending | - |
| 03.03 | [Reduce events into live per-thread state](phases/03-chat/03-turn-state.md) | 03.02, 01.06 | pending | - |
| 03.04 | [Stream the first answer into the timeline](phases/03-chat/04-send-turn.md) | 03.01, 03.03 | pending | - |
| 03.05 | [Steer and interrupt a running turn](phases/03-chat/05-steer-stop.md) | 03.04 | pending | - |
| 03.06 | [Resolve tool approvals inside chat](phases/03-chat/06-approvals.md) | 03.04 | pending | - |
| 03.07 | [Prove recovery against the Anvil server](phases/03-chat/07-chat-integration.md) | 03.05, 03.06 | pending | - |
| 04.01 | [Render streaming and saved Markdown](phases/04-answers/01-markdown.md) | 03.07 | pending | - |
| 04.02 | [Convert validated citations to local links](phases/04-answers/02-citation-parser.md) | 01.03, 04.01 | pending | - |
| 04.03 | [Open the correct source from a citation](phases/04-answers/03-sources.md) | 04.02 | pending | - |
| 04.04 | [Summarize and expand the work behind an answer](phases/04-answers/04-work-timeline.md) | 03.07, 04.01 | pending | - |
| 04.05 | [Finish the answer action row](phases/04-answers/05-answer-actions.md) | 04.03, 04.04 | pending | - |
| 05.01 | [Compute branches from the saved thread](phases/05-history/01-dag.md) | 01.03, 02.05 | pending | - |
| 05.02 | [Switch siblings and start a branch](phases/05-history/02-branch-switch.md) | 05.01, 04.05 | pending | - |
| 05.03 | [Fork a conversation into a new thread](phases/05-history/03-fork.md) | 05.02 | pending | - |
| 05.04 | [Rename and delete threads safely](phases/05-history/04-thread-management.md) | 05.03, 02.03 | pending | - |
| 06.01 | [Manage projects and thread membership](phases/06-memory/01-projects.md) | 05.04 | pending | - |
| 06.02 | [Select the active thread’s memory mode](phases/06-memory/02-memory-mode.md) | 06.01 | pending | - |
| 06.03 | [Inspect applied memory in context](phases/06-memory/03-memory-inspector.md) | 06.02, 04.05 | pending | - |
| 06.04 | [Edit the profile and temporal facts](phases/06-memory/04-profile-facts.md) | 06.03 | pending | - |
| 06.05 | [Manage episodes and memory feedback](phases/06-memory/05-memory-feedback.md) | 06.04 | pending | - |
| 07.01 | [Upload and retrieve attachment bytes](phases/07-attachments/01-attachment-transport.md) | 01.06, 06.05 | pending | - |
| 07.02 | [Accept files from the picker and drop target](phases/07-attachments/02-file-input.md) | 07.01 | pending | - |
| 07.03 | [Manage attachment chips and removal](phases/07-attachments/03-staging.md) | 07.02 | pending | - |
| 07.04 | [Send files with a prompt or steer](phases/07-attachments/04-attachment-send.md) | 07.03, 03.05 | pending | - |
| 08.01 | [Normalize chart data and CSV](phases/08-artifacts/01-chart-data.md) | 01.03, 07.04 | pending | - |
| 08.02 | [Present completed artifacts consistently](phases/08-artifacts/02-artifact-cards.md) | 08.01, 04.05 | pending | - |
| 08.03 | [Display native charts and sortable tables](phases/08-artifacts/03-chart-views.md) | 08.02 | pending | - |
| 08.04 | [Export artifacts and preview safe SVG](phases/08-artifacts/04-artifact-export.md) | 08.03 | pending | - |
| 08.05 | [Provide a safe HTML preview path](phases/08-artifacts/05-html-handoff.md) | 08.04 | pending | - |
| 09.01 | [List and reload MCP servers](phases/09-services/01-mcp-status.md) | 08.05, 03.06 | pending | - |
| 09.02 | [Change server availability and trust](phases/09-services/02-mcp-settings.md) | 09.01 | pending | - |
| 09.03 | [Connect and disconnect GitHub Copilot](phases/09-services/03-copilot.md) | 09.01 | pending | - |
| 09.04 | [Show provider usage and resets](phases/09-services/04-quota.md) | 09.03, 02.04 | pending | - |
| 10.01 | [Run a candidate against a saved answer](phases/10-polish/01-comparison.md) | 05.02, 09.04 | pending | - |
| 10.02 | [Restore or adopt a comparison result](phases/10-polish/02-adopt-result.md) | 10.01 | pending | - |
| 10.03 | [Navigate entirely by keyboard](phases/10-polish/03-shortcuts.md) | 10.02 | pending | - |
| 10.04 | [Persist appearance and server selection](phases/10-polish/04-preferences.md) | 10.03 | pending | - |
| 11.01 | [Measure and tune long conversations](phases/11-release/01-performance.md) | 10.04 | pending | - |
| 11.02 | [Verify keyboard and assistive access](phases/11-release/02-accessibility.md) | 11.01 | pending | - |
| 11.03 | [Supervise an optional local server](phases/11-release/03-server-lifecycle.md) | 11.02 | pending | - |
| 11.04 | [Produce a local Windows distribution](phases/11-release/04-windows-package.md) | 11.03 | pending | - |
| 11.05 | [Qualify the Windows build for handoff](phases/11-release/05-release-check.md) | 11.04 | pending | - |

## Phase reviews

Run the [common review checks](README.md#phase-review) and the scenario below. Only a reviewer changes the phase decision. Reopen a failed task by ID.

| Phase | Decision | Scenario | Evidence or blocker |
| --- | --- | --- | --- |
| 00 · Windows foundation | pending | Reproduce the pinned build and headless captures. Review font decoding, live text quality, math fallback and cold versus warm measurements before committing to Rune. | - |
| 01 · Protocol and transport | pending | Check fixture validation in both languages, unknown events, truncated streams, a rejected steer and the absence of Rune in the client dependency tree. | - |
| 02 · Application shell | pending | Start offline, reconnect to a fixture server and switch A → B → A with delayed responses. Check scoped selection, focus, scrolling and idle wakeups. | - |
| 03 · Streaming chat | pending | Run a scripted local conversation through Anvil. Exercise steering success and conflict, stop, replacement, tool approval and thread switching. Verify the persisted final turn matches the view. | - |
| 04 · Answers and sources | pending | Follow two citations sharing a URL, copy a code block, inspect a work item and replay an unfinished equation. Check the same answer after reload. | - |
| 05 · History and branching | pending | Create sibling branches, switch to their latest leaves, fork and reopen both threads. Confirm the original history and drafts survived. | - |
| 06 · Projects and memory | pending | Switch between two projects and global memory, change mode, edit a fact and submit feedback. Check for stale data after each switch. | - |
| 07 · Attachments | pending | Upload via picker and drop, reject a steer, retry and reopen the committed turn. Confirm only unlinked uploads can be removed. | - |
| 08 · Charts and artifacts | pending | Verify the five chart choices, exported CSV, SVG fallback and untrusted HTML isolation. Match the approved preview behavior in the packaged client. | - |
| 09 · MCP and providers | pending | Use fake services to verify MCP trust changes, Copilot polling, cancellation, disconnect and absent quota. Inspect evidence for secrets. | - |
| 10 · Comparison and preferences | pending | Complete a keyboard-only comparison and adoption, change settings, relaunch and check focus and draft restoration. Review web parity and documented exceptions. | - |
| 11 · Performance and Windows packaging | pending | Review measured regressions and accessibility, then test a clean install on Windows without Bun on PATH. Confirm existing server ownership, offline recovery, upgrade and uninstall safety. | - |

## Evidence log

Append dated entries here when a cell is too short. Use the ID as the heading and link it from the row. Include changed paths, commands and exit codes, test counts, scene observations, remaining gaps and the next safe action. Keep transcripts, secrets and generated images out of Git.
