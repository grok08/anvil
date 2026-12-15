# HTTP and streaming contract

[Source schemas](../../packages/protocol/src/index.ts) · [Routes](../../apps/server/src/app.ts) · [Web requests](../../apps/web/src/api/client.ts) · [Server tests](../../apps/server/test/server.test.ts)

Follow the live Zod schemas for fields and enum values, Hono handlers for envelopes and the web client for expected user behavior. If they disagree, capture the smallest failing fixture and flag the discrepancy before changing a contract. The older architecture sketch omits later events.

## Endpoints

Paths below are relative to `/api`. Percent-encode individual path segments and query values. Read the response status before decoding a success body. Treat a non-JSON error as an HTTP failure with its status. Provider and MCP handlers check browser origins. A native request does not need an invented Origin header.

| Task | Request | Result or detail |
| --- | --- | --- |
| 01.05 | GET `/health` and `/models?includeQuota=false` | Health has ok and version. Catalog has defaultModelId, models, skills and nullable quota |
| 01.05, 06.01 | GET, POST `/projects` and PATCH, DELETE `/projects/:id` | List uses projects. Create and update use project |
| 01.05 | GET, POST `/threads` and GET, PATCH, DELETE `/threads/:id` | List uses threads. Mutations returning a summary use thread. Detail is a bare ThreadSnapshot |
| 01.06 | POST `/threads/:id/turns` or `/threads/:id/steer` | Accepted response streams events. Conflicting requests can return 409 |
| 01.06 | POST `/threads/:id/interrupt` with turnId | Read interrupted even on HTTP 200 |
| 01.06 | POST `/threads/:id/approvals/:approvalId` with decision | Read resolved. A consumed or expired approval can return 404 |
| 05.02, 05.03 | POST `/threads/:id/revert` with toTurnId or `/threads/:id/fork` with fromTurnId and optional title | Both return a bare snapshot. Revert interrupts active work |
| 06.02 | PATCH `/threads/:id/memory-mode` with memoryMode | Updated thread summary inside thread |
| 06.03 | GET `/memory` | Bare inspector snapshot. Use `?projectId=global` for explicit global scope, an encoded project ID for a project, and `wait=1` to wait for extraction |
| 06.04 | PUT `/memory/profile`, POST `/memory/facts`, PATCH or DELETE `/memory/facts/:id` | Profile response wraps profile. Refresh scoped facts after success |
| 06.05 | DELETE `/memory/episodes/:id` or POST `/memory/feedback` | Feedback includes memoryId, verdict and optional turnId and note |
| 07.01 | POST `/attachments`, GET or DELETE `/attachments/:id` | Multipart file and optional threadId. Upload wraps attachment. GET returns bytes. Linked delete returns 409 |
| 09.01, 09.02 | GET `/mcp/servers`, POST `/mcp/reload`, PATCH `/mcp/servers/:name` | All wrap servers. Patch enabled or trust using ask or auto |
| 09.03 | GET `/providers/auth` | Array inside providers |
| 09.03 | POST `/providers/github-copilot/device/start` then POST `/providers/github-copilot/device/poll` with deviceCode | Bare device-flow objects. DELETE `/providers/github-copilot/auth` disconnects |
| 09.04 | GET `/models` | Quota can be null. Read rolling, weekly and monthly usage and resetsAt |

## Schema and fixture rules

- Use [api.ts](../../packages/protocol/src/api.ts) for requests and snapshots, [events.ts](../../packages/protocol/src/events.ts) for event tags, [memory.ts](../../packages/protocol/src/memory.ts) and [artifacts.ts](../../packages/protocol/src/artifacts.ts) for feature types. Include [flags](../../packages/protocol/src/flags.ts), [route](../../packages/protocol/src/route.ts) and [models](../../packages/protocol/src/models.ts). Serialize struct fields in camelCase. For tagged enums map variant names to exact slash tags and rename the variant fields too.
- Omitted parentTurnId follows the current leaf, JSON null creates a root, and a string chooses a specific parent. Use an explicit representation to preserve these three cases. Snapshot items use kind and content. Streamed items use itemKind and deltas. Use activePathTurnIds in order, preserving the complete array of turns for branch navigation.
- Store synthetic JSON fixtures beneath `crates/anvil-client/tests/fixtures/`. The Bun validator and Rust tests must consume the same serialized examples. Validate Rust request output against the shared JSON and the corresponding Zod schema. Keep intentional unknown tags separate from schema-valid samples. Adding a new upstream tag must surface missing fixture coverage.
- Send `input`, optional modelId and clientMessageId, optional attachmentIds and `flags.selectiveVerify=true` only when enabled. The start request can specify parentTurnId and readOnlyMemory. Steer requires expectedTurnId. Attachments have a 20 MiB per-file cap and at most ten IDs per request. A linked attachment cannot be reused by another turn.

## SSE and event handling

Consume `event: turn-event` with JSON in `data:` fields. Read buffered bytes through complete lines, handle CRLF and LF, join multiple data lines with a newline, skip comments including the five-second keep-alive, and flush a pending final block at EOF. Never set a short overall timeout on a healthy long turn. Report malformed known events. Tolerate unrecognized tags without silently accepting corruption. EOF without `turn/completed` is a truncation error, except for an explicitly superseded reader.

| Tags | State transition |
| --- | --- |
| `turn/started`, `turn/stage` | Bind server ID, route, model and escalation. Update progress independently of prose |
| `item/started`, `item/completed` | Track role, kind and item lifetime. Closing one item never closes the turn |
| `item/agentMessage/delta`, `item/agentMessage/replace` | Queue delta. For replace, discard this item’s buffered prose and replace its visible text atomically |
| `item/reasoningSummary/delta`, `item/toolOutput/delta` | Release summaryIndex text immediately. Batch tool text per item every 50 ms even with no prose |
| `item/artifact/delta` | Append by artifactId and retain MIME type and title. Only preview complete artifacts |
| `source/registered`, `memory/applied` | Index sources by numeric ID within the turn and retain the supplied memory citations |
| `attempt/recorded`, `turn/followups` | Preserve the attempt ledger and suggestions when available |
| `tool/approvalRequired`, `tool/approvalResolved` | Track approvalId until resolved or terminal. Offer approve, always_allow_session and deny while the reader stays open |
| `turn/completed` | Drain before displaying completed, interrupted or failed. Save usage and error, then reconcile the snapshot |

Match the [web scheduler](../../apps/web/src/stream/scheduler.ts). Bound queued prose to 20,000 characters, release excess immediately and scale approximately 22 characters per 16.67 ms. Count UTF-16 units for web parity without cutting a Unicode scalar. Flush tool buffers and finish prose within eight drain frames. An empty queue needs no wakeup.

## Steer acceptance is the boundary

1. Preserve the active reader, scheduler, draft, uploads and stream sequence while posting steer on another worker. Closing the old socket fires the server’s abort handler.
2. For a rejection, especially 409, keep the old stream current and display the error. For a lost response reconcile from the snapshot before retrying a write.
3. For HTTP 200 enqueue acceptance before any new packets, advance that thread’s sequence, then retire the old reader. Ignore its late deltas, errors and drain callbacks. Handle a natural completion racing either response.
4. Stop targets a specific turnId. A deliberate stop and a network truncation have different outcomes. Never post two independent active turns to the same thread. For comparison use a completed original, a new sibling, read-only memory and an explicit restore or adoption step.

See [engineering lessons](../ENGINEERING_LESSONS.md) for abort and heartbeat behavior.
