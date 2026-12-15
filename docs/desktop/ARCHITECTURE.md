# Desktop architecture and ownership

[Workflow](README.md) · [Repository architecture](../ARCHITECTURE.md) · [Wire contract](PROTOCOL.md)

These are proposed interfaces for the future client. Follow the repository’s existing engine and server boundary. Keep the Rust workspace self-contained under `apps/desktop/` without a package.json.

## Ownership

| Owner | Responsibilities | Inputs and outputs |
| --- | --- | --- |
| Existing Bun server | Engine, SQLite, DAG persistence, provider secrets, memory extraction, tools, canonical approvals | REST and POST responses streamed as SSE |
| `crates/anvil-client` | Rust library for DTOs, blocking transport, framing and pure DAG, citation and chart helpers | Serde values and typed results. Forbid unsafe code. No Rune, GPU, DB, engine or GUI types |
| `anvil-desktop` library | State transitions, scheduler, worker bridge, views, persistence of local UI preferences and drafts | Rune AppSpec, testable reducer, command and reply values |
| `anvil-desktop` binary | Parse application options, preserve Rune tooling flags, start the app | Library entry point shared with headless tests |
| `src/server_process.rs` in 11.03 | Optional standalone backend lifecycle | Only manages a child the app started |

Use direct Rune and rune-kit dependencies. Leave OpenCode’s coding-session model and plugin runtime outside Anvil. The web client stays available for browser use and sandboxed artifacts. A second frontend means maintaining two presentation layers.

## Planned Rust interfaces

These names describe application contracts, not exported Rune APIs. Add them when their owning tasks arrive. Keep integration tests on the public library boundary.

| Contract | Owner | Required behavior |
| --- | --- | --- |
| `Client::new(base_url)`, `ClientError` | 01.05 | Validate endpoint. Separate transport, HTTP status and body, schema and truncated-stream failures. Never include credentials in diagnostics |
| `Client::open_turn(thread, request)` and `open_steer(thread, request)` | 01.06 | Return a movable accepted response or an error before consuming events. Reader owns the body. Allow a separate control request concurrently |
| `read_events(reader, emit)` | 01.04 | Buffered input and ordered TurnEvent callback. Require terminal completion for a successful read |
| `Command` → `BackendMsg` | 02.01 | An owned command enters a worker. Every reply carries connection generation and request ID. Stream packets also carry thread ID and stream sequence |
| `AppState`, `apply(message)` | 02.01 | UI owns selections, per-scope drafts, snapshots, pending requests, dialogs and view state. Reject stale replies before mutation. Return effects and visible changes |
| `TurnState`, `apply_event(event)` | 03.03 | One live turn per thread. Key items by ID, preserve order, pending decisions and buffered artifacts. Keep comparison output separate from the original |
| `StreamScheduler` | 03.02 | Per-stream queue with push, discard, step, next deadline, flush and completion barrier. Inject the clock. Keep scheduling independent of Rune |
| `view(state, cx)` and `poll(state, now, tx)` | 00.02 and 02.01 | Views render and emit intents. Poll drains the inbox and advances due work. Return true only for a visible change |

## Worker and selection rules

1. Start with an empty shell. Initialize the channel and waker through Rune setup. Load the first catalog after the first frame. Skip network startup for deterministic scenes. Add feature-specific loads in their owning phases.
2. Use workers for network, disk and uploads. Use a dedicated reader for each open SSE response. Send typed replies over a channel and call the Rune waker after enqueueing. Keep interrupt, steer and approval requests independent of the blocked reader. Bound outstanding work without dropping ordered events.
3. Accept snapshot replies by server, thread and request generation. A background turn continues on selection change. A late snapshot cannot replace a newer live turn. Retire sequence numbers monotonically even after thread deletion or reconnect.
4. Schedule the earliest pending prose, tool flush or other explicit deadline using Rune clock seconds. No recurring idle timer. A temporarily hidden app flushes buffered content. Avoid double pacing by disabling Markdown’s streaming motion.
5. Use `--server`, then `ANVIL_SERVER_URL`, then the saved preference, then `http://127.0.0.1:3001`. Start with loopback HTTP. Treat remote connectivity, TLS and authentication as a separate design decision. Reject unsupported addresses clearly. Keep the selected server in each draft/cache key. Never read the user’s server database directly.
6. Phase 11 distinguishes external and managed modes. An explicit endpoint stays external. A packaged server needs a writable data location, health and ownership checks, bounded startup and clean shutdown. Sharing persisted snapshots does not imply live synchronization between clients.

## Testing boundary

Use fake clocks and injected reply queues for ordering tests, loopback HTTP for transport and an isolated Bun server factory for the integration scenario. The Bun fixture imports the existing workspace sources by relative paths and uses an in-memory database, isolated uploads, ephemeral port and scripted model. Close streams and child processes on every exit path. Keep test helpers out of production startup. Use `*.ts` helper names that Bun does not discover as workspace tests.
