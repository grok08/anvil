# Anvil UI audit and design plan

Date: 2026-12-09

## Scope and evidence

Inspected the running app at `http://localhost:5173/` in the in-app preview, at approximately 751 × 561 CSS pixels. Reviewed an existing conversation, the new-chat screen, model selector, memory mode menu, memory inspector, MCP dialog, and collapsed sidebar. The instance already had a server and Vite process on the default ports; this was an inspection of that running instance and its existing data. No message was sent. Clicking New chat created an empty conversation; it was left in place.

This is a focused exploratory audit, not a complete functional, accessibility, browser compatibility, or mobile audit. Streaming, attachments, project creation, destructive actions, keyboard navigation, light theme, and different viewport sizes still need hands-on verification. Findings below distinguish observed defects from design proposals.

## Design direction

Anvil should feel like a quiet, capable workspace for thinking: conversation is the primary material, the composer is the obvious next action, and controls appear at the moment they are useful. Give it the restraint, compact information density, and clear work context of [T3 Code](https://t3.codes/) and [OpenCode Desktop](https://opencode.ai/desktop), adapted to an answer engine rather than copied as a coding IDE. Anvil's distinction should be trustworthy answers, visible sources, understandable memory, and accessible branching.

Use a restrained neutral palette with one warm amber accent for selection and meaningful status. Establish a consistent type scale, spacing rhythm, corner radii, icon sizes, dividers, and interactive states. Spend contrast on content and action, not decorative borders. Keep the interface visually calm at rest and explicit when something is happening or needs attention.

## Prioritized findings and corrections

### P0 — layout and basic trust

1. **The three-column layout breaks at the inspected width.** Opening Memory Inspector alongside the navigation squeezed the main screen to a narrow strip; the heading wrapped word by word and the inspector heading overlapped the top bar. The sidebar and inspector are fixed-width (`Sidebar.tsx`, `MemoryInspector.tsx`). Make the inspector an overlay/drawer below a defined breakpoint, constrain its width, and preserve a usable conversation area. Collapse or overlay navigation at compact widths. Ensure headers and close controls remain visible.
2. **The top bar overflows.** With the sidebar open, model, memory, tool, quota, and theme controls are clipped at the right edge. Establish responsive priorities: retain sidebar toggle and model, consolidate secondary actions into an accessible overflow menu, and never hide a control without an alternative. Test long model names and zoom.
3. **New chat creates persistent clutter immediately.** The count changed from 13 to 14 on clicking New chat, before a message was sent. Keep a transient draft until the first submission, or reuse an existing empty draft; preserve typed draft text across navigation. Avoid changing or deleting existing conversations during the migration.
4. **Composer controls are ambiguous at rest.** The inactive send arrow is gray and the Verify label is unexplained; at this width a vertical bar near Verify looks like a scrollbar. Make send state and keyboard shortcut clear, use a real labeled toggle or compact settings control, explain verification cost/behavior on demand, and make the input the clearest primary action.
5. **Delete actions are visually hidden but still appear in the accessibility tree.** Each chat exposes an opacity-zero Delete chat button. Verify keyboard behavior; keep hidden controls out of focus until revealed, or use an explicit row menu with an accessible name and clear focus state. Confirm behavior and recovery before proposing deletion mechanics.

### P1 — hierarchy and product comprehension

6. **The empty state describes implementation, not user value.** “progressive skills” and “branchable SQLite threads” are internal terms. Replace with one concise promise and a short, useful hint. Make examples realistic, readable, and diverse; the destructive production-database example is a poor default invitation and should be replaced. Examples should show whether selecting them fills the composer or immediately sends.
7. **The header is overloaded and uneven.** A provider badge, memory mode, MCP, memory count, quota, and theme all compete with the model name. Group settings by task, use stable control sizes and consistent icon treatment, and keep status labels understandable without relying on icons or tiny text. Show quota details on demand and define whether the percentage is used or remaining.
8. **Model choice needs faster scanning.** The scrollable menu combines provider names, context sizes, reasoning badges, and connection state in a small floating panel. Give it a clear selected state, search when the list warrants it, provider grouping, readable metadata, and a bounded viewport-aware position. Explain Auto and unavailable models in plain language.
9. **The sidebar lacks a strong navigation hierarchy.** Projects, All Chats, and a long flat list compete at the same visual level; titles truncate heavily and repeated “New chat” rows are indistinguishable. Clarify grouping, selected state, recency, and project context; provide search and a deliberate row action menu. Preserve full names in accessible labels and tooltips.
10. **Conversation actions need progressive disclosure.** The inspected answer shows branch pagination, Copy, Branch, Fork, token counts, and Compare together. Make reading primary; retain frequently used actions near the answer and move specialized branching and diagnostics to a clearly labeled menu. Explain branch versus fork where the user chooses, and give copy feedback. Validate against real long, streaming, source-rich, and error responses.
11. **Memory needs a coherent mental model.** The mode menu's descriptions are helpful, but the mode control and separate numeric inspector button are easy to confuse. Explain whether memory applies to this chat, what the count represents, and where to review/edit it; keep privacy choices explicit. Make the inspector a complete, independently usable panel with a visible heading, close action, tabs, and empty states.
12. **MCP setup is developer-centric.** The empty modal requires editing a JSON file and shows a long example. Offer concise instructions, copyable path/example, and a discoverable connection flow where supported; preserve an advanced configuration route. Show connection, loading, error, and retry states without implying a successful connection.

### P2 — finish and consistency

13. **Typography and contrast need a deliberate system.** Secondary text, metadata, and badges are small and muted in the preview. Set minimum practical text sizes, line heights, and semantic contrast targets in both themes; reserve monospace for technical data. Measure contrast rather than judging from color alone.
14. **Surface and spacing rules vary.** Cards, pills, menus, and composer use similar dark surfaces and many outlines, which flattens hierarchy. Define a small set of semantic surfaces and consistent padding, border, radius, hover, pressed, selected, disabled, and focus treatments. Align top-bar controls, content width, composer, and answer column to a shared grid.
15. **Accessibility needs an end-to-end pass.** The composer appeared as an unnamed text entry in the accessibility tree and the disabled send button was absent there. Add an explicit input label and accessible names/states for icon-only controls. Check tab order, visible focus, Escape handling, focus return/trapping for overlays, screen-reader announcements for streaming/status/errors, touch targets, and reduced motion. Verify rather than assume conformance.
16. **States and failures need a consistent language.** Audit initial loading, offline/reconnect, model unavailable, empty search, failed send, interrupted stream, retry, source failure, and attachment errors. Keep the user's draft and offer a clear next action; avoid layout jumps and silent failures.

## Proposed experience

- **Shell:** a calm navigation rail with a clear New chat action, project/chat grouping, and search; a single central conversation column; contextual drawers that overlay when space is constrained.
- **New chat:** a concise welcome, a generously sized labeled composer, and a few short examples. The draft exists locally until the first message is sent.
- **Conversation:** a readable, width-limited answer column, distinct user prompts, compact activity disclosure, clear source affordances, and contextual message actions. Keep the composer anchored without obscuring content.
- **Composer:** attachment, input, and send as the primary row; model and optional capabilities close by but subordinate. Clearly indicate streaming, stop, errors, and any verification setting.
- **Settings and trust:** one coherent place for model/provider status and advanced settings. Memory mode and source provenance should be understandable in context, with details one action away.

## Delivery sequence and acceptance

1. **Stabilize the shell.** Fix responsive overflow, drawer behavior, focus visibility, and empty-chat persistence. At 320, 375, 768, 1024, and 1440 CSS pixels and 200% zoom, no essential control should be clipped; open panels must remain operable and conversation text must not collapse into a strip. Test mouse, touch, and keyboard.
2. **Rebuild the primary journey.** Refine empty state, composer, navigation, model selection, and message actions. A first-time user should be able to select a model, understand memory mode, compose, send, stop, recover from an error, and find the resulting chat without instruction. Verify with representative users and real response states.
3. **Polish trust surfaces.** Redesign memory, sources, activity, and MCP setup around clear status and next actions. Validate empty, populated, loading, error, and long-content states.
4. **Systematize and validate.** Document tokens and reusable component states; check both themes, keyboard/screen-reader behavior, reduced motion, contrast, long labels, and responsive screenshots. Run repository checks and add focused regression coverage for the shell and critical interaction failures.

## Open validation work

Perform a fresh-session onboarding test, send and interrupt a safe test prompt, inspect response streaming and citations, test attachments and project flows, verify persistence/reload and error recovery, measure actual contrast and target sizes, and inspect mobile and wide-desktop layouts. Review T3 Code and OpenCode directly at matching viewport sizes before finalizing visual details. The current observations should not be treated as proof that untested flows work or fail.
