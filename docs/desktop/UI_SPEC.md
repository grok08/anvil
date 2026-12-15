# Native UI conventions

[Web composition](../../apps/web/src/App.tsx) · [Components](../../apps/web/src/components/) · [Tokens](../../apps/web/src/styles/index.css) · [UI audit](../UI_AUDIT_AND_DESIGN_PLAN.md)

## Layout and visual hierarchy

Keep the answer and composer dominant. Use the existing web geometry as a starting point. At 16 px per rem the content column is about 736 logical pixels and the rail about 264. Collapse the rail on narrow windows and keep the composer reachable when drawers open. Bound scroll containers with a full-height ancestor and zero minimum height through the flex chain. Preserve manual scrollback. Use stable keys scoped by server, thread, turn and item.

| Token | Light | Dark |
| --- | --- | --- |
| Background / foreground | #ffffff / #171717 | #000000 / #ededed |
| Card / sidebar | #fafafa / #fafafa | #0f0f0f / #0a0a0a |
| Muted / border | #f0f0f0 / #e5e5e5 | #191919 / #262626 |
| Secondary text | #525252 | #b3b3b3 |
| Brand / fill | #245cb4 / #2c67c5 | #52a1ff / #2c67c5 |
| Warning / destructive | #876016 / #b91c1c | #f1ca80 / #f87171 |

Recheck CSS when implementing. Map tokens in one theme adapter. Use system UI sans with Segoe UI on Windows, bundled OpenMono for code and system fallback for missing glyphs. Include the [font license](../../apps/web/public/fonts/openmono-1.001/OFL.txt). Opaque surfaces are the baseline. Optional native material effects must retain contrast.

## Components

| Area | Rune starting point | Required behavior |
| --- | --- | --- |
| Rail | SplitView, Sidebar, SidebarSection, SidebarRow | Project filter and recency groups following [thread-groups.ts](../../apps/web/src/lib/thread-groups.ts). Show active, running and awaiting approval independently |
| Header | Toolbar, Combobox, Menu, Popover | Searchable models grouped by provider, capability and context hints, memory mode and saved count, connection state and settings |
| Empty chat and composer | TextArea backed by TextEdit | Starters populate and focus the draft. Plain Enter submits outside IME preedit. Shift+Enter inserts a newline. Disable invalid actions and preserve unsent edits |
| Transcript | Keyed rows, Markdown, Collapsible, Badge | Group work separately from answer and artifacts. Show stage, effort and errors. Auto-collapse work once on completion. Keep approvals actionable |
| Sources | Link handler and drawer | Rewrite only validated markers into `[1](anvil-cite:1)`. Resolve inside this turn and highlight the source. External navigation requires a separate validated HTTP(S) target |
| Memory | Drawer and segmented sections | Profile, temporal facts, episodes, feedback and links back from applied memory. Reflect scope and availability |
| Artifacts | BarChart, LineChart, Table and SVG | Keep data and raw source accessible. Label area and pie fallback. Preserve CSV flags. Treat model-provided markup as untrusted |
| Settings and comparison | Dialog and focus management | Keep auth and MCP mutations explicit. Original answer stays visible while a sibling streams. Return focus after closing |

## Acceptance for every UI task

- Add the card’s named deterministic scene, isolated from normal network and persistence. Use fixed IDs, clock, catalog and messages. Check both the semantic tree and screenshot. Test at least one interaction in the headless runtime and assert the resulting state.
- Add full-window and compact checks when layout changes. Check focus, clipping, empty and error paths. Keep buttons keyboard accessible and communicate selection and errors without color alone.
- Use one motion layer for streaming. A partial equation may show source. Record whether the finished equation is typeset. For HTML use inert source and explicit export until an isolated preview is proven. Record these limitations in phase evidence.
- Scope draft keys like [drafts.ts](../../apps/web/src/lib/drafts.ts) under the server identity. New chats use project-specific keys. Clear accepted text only if unchanged. Store incognito drafts in memory only.
