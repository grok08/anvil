mod support;

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, ForkThreadRequest, ModelCatalog, ParentTurnId, RevertThreadRequest,
    StartTurnRequest, SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnItemContent,
    TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, SourceKind, SourceRecord, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::answer::{fork_key, fork_status_key};
use anvil_desktop::views::composer::COMPOSER_INPUT_KEY;
use anvil_desktop::views::sidebar::{LocalDate, draft_key_for, thread_row_key};
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const SOURCE: &str = "thread-fork-source";
const ROOT: &str = "turn-fork-root";
const MIDDLE: &str = "turn-fork-middle";
const LEAF: &str = "turn-fork-leaf";
const FORK: &str = "thread-fork-copy";
const FORK_ROOT: &str = "turn-fork-copy-root";
const FORK_MIDDLE: &str = "turn-fork-copy-middle";
const FORK_LEAF: &str = "turn-fork-appended-leaf";
const ROOT_FORK: &str = "thread-fork-root-copy";
const OTHER: &str = "thread-fork-other";
const OTHER_TURN: &str = "turn-fork-other-root";

fn lock_fork_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn thread_summary(id: &str, title: &str, active_leaf_turn_id: Option<&str>) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn item_record(
    id: &str,
    turn_id: &str,
    seq: u32,
    kind: TurnItemKind,
    text: &str,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role: ItemDisplayRole::Bubble,
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index: None,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn turn_record(
    thread_id: &str,
    turn_id: &str,
    parent_turn_id: Option<&str>,
    prompt: &str,
    answer: &str,
) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: parent_turn_id.map(str::to_owned),
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:05.000Z".to_owned()),
        items: vec![
            item_record(
                &format!("item-{turn_id}-user"),
                turn_id,
                1,
                TurnItemKind::UserMessage,
                prompt,
            ),
            item_record(
                &format!("item-{turn_id}-answer"),
                turn_id,
                2,
                TurnItemKind::AgentMessage,
                answer,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

fn source_record(url: &str, title: &str) -> SourceRecord {
    SourceRecord {
        id: 1,
        url: url.to_owned(),
        title: title.to_owned(),
        domain: "example.com".to_owned(),
        published_at: Some("2026-12-16".to_owned()),
        snippet: "Source persisted with the turn.".to_owned(),
        extracted_chars: 640,
        kind: SourceKind::Doc,
    }
}

fn snapshot_with_path(
    summary: &ThreadSummary,
    turns: &[TurnRecord],
    active: &[&str],
) -> ThreadSnapshot {
    let mut thread = summary.clone();
    thread.active_leaf_turn_id = active.last().map(|id| (*id).to_owned());
    ThreadSnapshot {
        thread,
        turns: turns.to_vec(),
        active_path_turn_ids: active.iter().map(|id| (*id).to_owned()).collect(),
    }
}

fn source_tree() -> (ThreadSummary, Vec<TurnRecord>) {
    let summary = thread_summary(SOURCE, "Fork history review", Some(LEAF));
    let mut middle = turn_record(
        SOURCE,
        MIDDLE,
        Some(ROOT),
        "Middle question with a citation",
        "Middle answer cites [1] before the fork point.",
    );
    middle.sources = vec![source_record(
        "https://example.com/original",
        "Original Source",
    )];
    let turns = vec![
        turn_record(
            SOURCE,
            ROOT,
            None,
            "Root question before the fork",
            "Root answer shared by the original and fork.",
        ),
        middle,
        turn_record(
            SOURCE,
            LEAF,
            Some(MIDDLE),
            "Original leaf question",
            "Original leaf answer stays only in the source thread.",
        ),
    ];
    (summary, turns)
}

fn fork_middle_snapshot() -> ThreadSnapshot {
    let summary = thread_summary(FORK, "Forked history review", Some(FORK_MIDDLE));
    let mut middle = turn_record(
        FORK,
        FORK_MIDDLE,
        Some(FORK_ROOT),
        "Middle question with a citation",
        "Middle answer cites [1] before the fork point.",
    );
    middle.sources = vec![source_record("https://example.com/fork", "Fork Source")];
    let turns = vec![
        turn_record(
            FORK,
            FORK_ROOT,
            None,
            "Root question before the fork",
            "Root answer shared by the original and fork.",
        ),
        middle,
    ];
    snapshot_with_path(&summary, &turns, &[FORK_ROOT, FORK_MIDDLE])
}

fn other_thread_snapshot() -> (ThreadSummary, ThreadSnapshot) {
    let summary = thread_summary(OTHER, "Another conversation", Some(OTHER_TURN));
    let mut turn = turn_record(
        OTHER,
        OTHER_TURN,
        None,
        "Another question with a citation",
        "Another answer cites [1] in its own thread.",
    );
    turn.sources = vec![source_record("https://example.com/other", "Other Source")];
    let snapshot = snapshot_with_path(&summary, &[turn], &[OTHER_TURN]);
    (summary, snapshot)
}

#[derive(Clone, Default)]
struct Gate {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl Gate {
    fn new() -> Self {
        Self::default()
    }

    fn open(&self) {
        let (lock, ready) = &*self.inner;
        *lock.lock().unwrap_or_else(|error| error.into_inner()) = true;
        ready.notify_all();
    }

    fn wait(&self) {
        let (lock, ready) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let _guard = ready
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|error| error.into_inner());
    }
}

struct ForkStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

struct OpenReply {
    events: Vec<u8>,
    snapshot_after: Option<ThreadSnapshot>,
}

struct OpenStep {
    gate: Option<Gate>,
    result: Result<OpenReply, &'static str>,
}

#[derive(Default)]
struct ForkState {
    snapshots: HashMap<String, ThreadSnapshot>,
    threads: Vec<ThreadSummary>,
    fork_calls: Vec<(String, ForkThreadRequest)>,
    fork_steps: VecDeque<ForkStep>,
    open_calls: Vec<(String, StartTurnRequest)>,
    open_steps: VecDeque<OpenStep>,
    snapshot_calls: Vec<String>,
    threads_calls: usize,
    threads_gates: VecDeque<Option<Gate>>,
}

#[derive(Clone, Default)]
struct ForkTransport {
    state: Arc<Mutex<ForkState>>,
}

impl std::fmt::Debug for ForkTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("ForkTransport")
            .field("fork_calls", &state.fork_calls.len())
            .field("open_calls", &state.open_calls.len())
            .field("threads_calls", &state.threads_calls)
            .finish()
    }
}

impl ForkTransport {
    fn new(threads: Vec<ThreadSummary>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ForkState {
                threads,
                ..ForkState::default()
            })),
        }
    }

    fn seed_snapshot(&self, thread_id: &str, snapshot: ThreadSnapshot) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshots
            .insert(thread_id.to_owned(), snapshot);
    }

    fn push_fork(&self, gate: Option<Gate>, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .fork_steps
            .push_back(ForkStep { gate, result });
    }

    fn push_open(&self, gate: Option<Gate>, result: Result<OpenReply, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_steps
            .push_back(OpenStep { gate, result });
    }

    fn push_threads_gate(&self, gate: Option<Gate>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads_gates
            .push_back(gate);
    }

    fn fork_calls(&self) -> Vec<(String, ForkThreadRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .fork_calls
            .clone()
    }

    fn open_calls(&self) -> Vec<(String, StartTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_calls
            .clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }

    fn threads_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads_calls
    }
}

fn unsupported(parameter: &'static str) -> ClientError {
    ClientError::InvalidRequest {
        parameter,
        reason: "unexpected fork test transport call",
    }
}

impl Transport for ForkTransport {
    fn health(&self) -> Result<Health, ClientError> {
        Err(unsupported("health"))
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        Err(unsupported("catalog"))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        Err(unsupported("projects"))
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let gate = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.threads_calls += 1;
            state.threads_gates.pop_front().flatten()
        };
        if let Some(gate) = gate {
            gate.wait();
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        Ok(state.threads.clone())
    }

    fn create_thread(&self, _request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        Err(unsupported("create_thread"))
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.snapshot_calls.push(thread_id.to_owned());
        state
            .snapshots
            .get(thread_id)
            .cloned()
            .ok_or_else(|| ClientError::InvalidRequest {
                parameter: "snapshot",
                reason: "no snapshot for thread",
            })
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .open_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .open_steps
                .pop_front()
                .ok_or_else(|| ClientError::InvalidRequest {
                    parameter: "open_turn",
                    reason: "no scripted open step",
                })?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        match step.result {
            Ok(reply) => {
                if let Some(snapshot) = reply.snapshot_after {
                    let snapshot_thread = snapshot.thread.id.clone();
                    self.seed_snapshot(&snapshot_thread, snapshot);
                }
                Ok(TurnStream::new(Cursor::new(reply.events)))
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "open_turn",
                reason,
            }),
        }
    }

    fn open_steer(
        &self,
        _thread_id: &str,
        _request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        Err(unsupported("open_steer"))
    }

    fn revert_thread(
        &self,
        _thread_id: &str,
        _request: &RevertThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        Err(unsupported("revert_thread"))
    }

    fn fork_thread(
        &self,
        thread_id: &str,
        request: &ForkThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .fork_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .fork_steps
                .pop_front()
                .ok_or_else(|| ClientError::InvalidRequest {
                    parameter: "fork_thread",
                    reason: "no scripted fork step",
                })?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        match step.result {
            Ok(snapshot) => {
                let fork_id = snapshot.thread.id.clone();
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.snapshots.insert(fork_id.clone(), snapshot.clone());
                state.threads.retain(|thread| thread.id != fork_id);
                state.threads.insert(0, snapshot.thread.clone());
                Ok(snapshot)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "fork_thread",
                reason,
            }),
        }
    }
}

const ROUTE: &str = r#"{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}"#;

fn ev_started(thread_id: &str, turn_id: &str) -> String {
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"msg-{turn_id}","route":{ROUTE}}}"#
    )
}

fn ev_item_started(thread_id: &str, turn_id: &str, item_id: &str) -> String {
    format!(
        r#"{{"type":"item/started","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","role":"bubble","itemKind":"agentMessage"}}"#
    )
}

fn ev_delta(thread_id: &str, turn_id: &str, item_id: &str, delta: &str) -> String {
    format!(
        r#"{{"type":"item/agentMessage/delta","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","delta":"{delta}"}}"#
    )
}

fn ev_completed(thread_id: &str, turn_id: &str) -> String {
    format!(
        r#"{{"type":"turn/completed","threadId":"{thread_id}","turnId":"{turn_id}","status":"completed"}}"#
    )
}

fn sse_bytes(events: &[String]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for event in events {
        bytes.extend_from_slice(b"data: ");
        bytes.extend_from_slice(event.as_bytes());
        bytes.extend_from_slice(b"\n\n");
    }
    bytes
}

fn completed_events(thread_id: &str, turn_id: &str, answer: &str) -> Vec<u8> {
    let item_id = format!("item-{turn_id}-answer");
    sse_bytes(&[
        ev_started(thread_id, turn_id),
        ev_item_started(thread_id, turn_id, &item_id),
        ev_delta(thread_id, turn_id, &item_id, answer),
        ev_completed(thread_id, turn_id),
    ])
}

fn base_state(
    transport: Arc<ForkTransport>,
    threads: Vec<ThreadSummary>,
    selected_thread: &str,
    snapshot: ThreadSnapshot,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic fork test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(vec![Project {
        id: "project-1".to_owned(),
        user_id: "local".to_owned(),
        name: "Anvil".to_owned(),
        description: "Fork review project".to_owned(),
        custom_instructions: String::new(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }]);
    state.projects_status = LoadState::Ready;
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = Some(selected_thread.to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;
    (state, clock)
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn has_key(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn is_rect_inside(inner: [f32; 4], outer: [f32; 4]) -> bool {
    let ix0 = inner[0];
    let iy0 = inner[1];
    let ix1 = inner[0] + inner[2];
    let iy1 = inner[1] + inner[3];
    let ox0 = outer[0];
    let oy0 = outer[1];
    let ox1 = outer[0] + outer[2];
    let oy1 = outer[1] + outer[3];
    ix0 >= ox0 - 0.5 && iy0 >= oy0 - 0.5 && ix1 <= ox1 + 0.5 && iy1 <= oy1 + 0.5
}

fn viewport_has_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>, dark: bool) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        Self {
            rt,
            clock,
            time: 1.0 / 60.0,
        }
    }

    fn pump(&mut self) {
        self.time += 1.0 / 60.0;
        self.clock.set(self.time);
        self.rt.frame(self.time);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.pump();
    }

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if predicate(&self.rt.state) {
                self.settle();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; selected={:?} pending_forks={:?} fork_errors={:?} branch_error={:?} send_error={:?} streams={} snapshots={} pending_requests={}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.pending_forks,
                    self.rt.state.fork_errors,
                    self.rt.state.branch_error,
                    self.rt.state.send_error,
                    self.rt.state.active_streams.len(),
                    self.rt.state.pending_snapshot_refreshes.len(),
                    self.rt.state.pending_requests.len(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn click_key(&mut self, key: &str) {
        let scroll_key = scroll_key_for_scope(&self.rt.state.timeline_scope());
        for _ in 0..40 {
            let element = find_by_key(&self.rt, key);
            let scroller = find_by_key(&self.rt, &scroll_key);
            if is_rect_inside(element.rect, scroller.rect) {
                break;
            }
            let cx = scroller.rect[0] + scroller.rect[2] * 0.5;
            let cy = scroller.rect[1] + scroller.rect[3] * 0.5;
            let dy = if element.rect[1] + element.rect[3] > scroller.rect[1] + scroller.rect[3] {
                -160.0
            } else {
                160.0
            };
            self.rt.wheel(cx, cy, dy);
            self.pump();
            self.rt.settle_all();
            self.pump();
        }
        let element = find_by_key(&self.rt, key);
        let scroller = find_by_key(&self.rt, &scroll_key);
        assert!(
            is_rect_inside(element.rect, scroller.rect),
            "{key} rect {:?} must be inside scroll viewport {:?} before clicking",
            element.rect,
            scroller.rect
        );
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "{key} must have a clickable rect, got {:?}",
            element.rect
        );
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.pump();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.pump();
        self.settle();
    }

    fn click_visible_key(&mut self, key: &str) {
        let element = find_by_key(&self.rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "{key} must have a clickable rect, got {:?}",
            element.rect
        );
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.pump();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.pump();
        self.settle();
    }

    fn focus_composer(&mut self) {
        self.click_visible_key(COMPOSER_INPUT_KEY);
        let composer = self
            .rt
            .find_by_role("textbox", "Message composer")
            .expect("composer textbox");
        assert!(composer.focused, "clicking composer must focus the textbox");
    }

    fn type_text(&mut self, text: &str) {
        self.rt.key(KeyEvent {
            key: Key::Text(text.to_owned()),
            mods: Mods::default(),
        });
        self.pump();
    }

    fn plain_enter(&mut self) {
        self.rt.key(KeyEvent::from(Key::Enter));
        self.pump();
    }
}

#[test]
fn fork_middle_turn_then_append_in_fork_preserves_original_and_separates_drafts_and_sources() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let fork_middle = fork_middle_snapshot();
    let fork_summary = fork_middle.thread.clone();
    let mut fork_turns = fork_middle.turns.clone();
    fork_turns.push(turn_record(
        FORK,
        FORK_LEAF,
        Some(FORK_MIDDLE),
        "Append in the fork",
        "Accepted fork append answer.",
    ));
    let fork_after_append = snapshot_with_path(
        &fork_summary,
        &fork_turns,
        &[FORK_ROOT, FORK_MIDDLE, FORK_LEAF],
    );

    let transport = Arc::new(ForkTransport::new(vec![summary.clone()]));
    transport.seed_snapshot(SOURCE, original.clone());
    transport.push_fork(None, Ok(fork_middle.clone()));
    transport.push_open(
        None,
        Ok(OpenReply {
            events: completed_events(FORK, FORK_LEAF, "Accepted fork append answer."),
            snapshot_after: Some(fork_after_append.clone()),
        }),
    );

    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary.clone()],
        SOURCE,
        original.clone(),
    );
    state.set_draft_text("Original draft stays here.");
    let opened = state.show_sources_for_turn(SOURCE, MIDDLE, Some(1), None, None);
    assert!(opened, "middle turn source drawer must open");
    let original_draft_key = draft_key_for(DEFAULT_SERVER_URL, Some(SOURCE), None);
    let fork_draft_key = draft_key_for(DEFAULT_SERVER_URL, Some(FORK), None);

    let mut rt = TestRuntime::new(state, clock, false);
    viewport_has_no_overflow(&rt.rt, "initial fork view");
    assert_eq!(rt.rt.state.draft.text, "Original draft stays here.");
    assert!(has_key(&rt.rt, &fork_key(SOURCE, MIDDLE)));

    rt.click_key(&fork_key(SOURCE, MIDDLE));
    rt.wait_until("middle turn fork selected and rail refreshed", |state| {
        state.selected_thread_id.as_deref() == Some(FORK)
            && state.selected_snapshot.as_ref() == Some(&fork_middle)
            && state.pending_forks.is_empty()
            && state.pending_requests.is_empty()
            && state.fork_errors.is_empty()
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread.id == FORK))
    });

    assert_eq!(
        transport.fork_calls(),
        vec![(
            SOURCE.to_owned(),
            ForkThreadRequest {
                from_turn_id: Some(MIDDLE.to_owned()),
                title: None,
            },
        )]
    );
    assert!(
        transport.threads_calls() >= 1,
        "successful fork must refresh the thread rail"
    );
    assert_ne!(FORK, SOURCE);
    assert_ne!(FORK_ROOT, ROOT);
    assert_ne!(FORK_MIDDLE, MIDDLE);
    let selected = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("fork snapshot");
    assert_eq!(selected.turns.len(), 2);
    assert_eq!(selected.active_path_turn_ids, vec![FORK_ROOT, FORK_MIDDLE]);
    assert_eq!(selected.turns[0].parent_turn_id, None);
    assert_eq!(selected.turns[1].parent_turn_id.as_deref(), Some(FORK_ROOT));
    assert_eq!(rt.rt.state.draft.text, "");
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some("Original draft stays here."),
        "the original draft must stay in its own scope"
    );
    assert!(
        !rt.rt.state.scoped_drafts.contains_key(&fork_draft_key)
            || rt.rt.state.scoped_drafts[&fork_draft_key].is_empty()
    );
    assert_eq!(
        rt.rt.state.sources_ui,
        Default::default(),
        "source drawer from the original must not carry into the fork"
    );
    let fork_sources = rt.rt.state.sources_for_turn(FORK, FORK_MIDDLE);
    assert_eq!(fork_sources.len(), 1);
    assert_eq!(fork_sources[0].url, "https://example.com/fork");

    let rail_fork = find_by_key(&rt.rt, &thread_row_key(FORK));
    let rail_original = find_by_key(&rt.rt, &thread_row_key(SOURCE));
    assert!(
        rail_fork
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        rail_fork.label
    );
    assert!(
        rail_original
            .label
            .as_deref()
            .is_some_and(|label| !label.contains("Selected")),
        "{:?}",
        rail_original.label
    );
    let fork_text = all_text(&rt.rt);
    assert!(
        fork_text.contains("Middle answer cites 1 before the fork point."),
        "{fork_text}"
    );
    assert!(
        !fork_text.contains("Original leaf answer stays only in the source thread."),
        "{fork_text}"
    );

    rt.focus_composer();
    rt.type_text("Append in the fork");
    rt.plain_enter();
    rt.wait_until("append accepted and refreshed in fork", |state| {
        state.selected_thread_id.as_deref() == Some(FORK)
            && state.selected_snapshot.as_ref() == Some(&fork_after_append)
            && state.pending_submissions.is_empty()
            && state.active_streams.is_empty()
            && state.pending_snapshot_refreshes.is_empty()
    });

    let open_calls = transport.open_calls();
    assert_eq!(open_calls.len(), 1);
    assert_eq!(open_calls[0].0, FORK);
    assert_eq!(open_calls[0].1.input, "Append in the fork");
    assert_eq!(open_calls[0].1.parent_turn_id, ParentTurnId::Omitted);
    let appended = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("appended fork snapshot");
    assert_eq!(
        appended.active_path_turn_ids,
        vec![FORK_ROOT, FORK_MIDDLE, FORK_LEAF]
    );
    assert_eq!(
        appended.turns[2].parent_turn_id.as_deref(),
        Some(FORK_MIDDLE)
    );
    assert_ne!(FORK_LEAF, LEAF);
    let appended_text = all_text(&rt.rt);
    assert!(
        appended_text.contains("Accepted fork append answer."),
        "{appended_text}"
    );
    assert!(
        appended_text.contains("Middle answer cites 1 before the fork point."),
        "{appended_text}"
    );
    assert!(
        !appended_text.contains("Original leaf answer stays only in the source thread."),
        "{appended_text}"
    );

    rt.rt.update(|state, _tx| {
        state.select_thread(SOURCE);
    });
    rt.wait_until("original thread reopened unchanged", |state| {
        state.selected_thread_id.as_deref() == Some(SOURCE)
            && state.selected_snapshot.as_ref() == Some(&original)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(rt.rt.state.draft.text, "Original draft stays here.");
    let original_sources = rt.rt.state.sources_for_turn(SOURCE, MIDDLE);
    assert_eq!(original_sources.len(), 1);
    assert_eq!(original_sources[0].url, "https://example.com/original");
    let reopened_text = all_text(&rt.rt);
    assert!(
        reopened_text.contains("Original leaf answer stays only in the source thread."),
        "{reopened_text}"
    );
    assert!(
        !reopened_text.contains("Accepted fork append answer."),
        "{reopened_text}"
    );
    let original_summary = rt
        .rt
        .state
        .threads
        .as_ref()
        .and_then(|threads| threads.iter().find(|thread| thread.id == SOURCE))
        .expect("original summary retained");
    assert_eq!(original_summary.title, "Fork history review");
    assert_eq!(original_summary.active_leaf_turn_id.as_deref(), Some(LEAF));
    let fork_summary_in_rail = rt
        .rt
        .state
        .threads
        .as_ref()
        .and_then(|threads| threads.iter().find(|thread| thread.id == FORK))
        .expect("fork summary retained");
    assert_eq!(
        fork_summary_in_rail.active_leaf_turn_id.as_deref(),
        Some(FORK_LEAF)
    );
    assert!(!has_key(&rt.rt, &fork_status_key(SOURCE, MIDDLE)));
}

#[test]
fn fork_null_root_creates_empty_fork_and_preserves_original() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let root_summary = thread_summary(ROOT_FORK, "Root fork", None);
    let root_fork = ThreadSnapshot {
        thread: root_summary,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };

    let transport = Arc::new(ForkTransport::new(vec![summary.clone()]));
    transport.seed_snapshot(SOURCE, original.clone());
    transport.push_fork(None, Ok(root_fork.clone()));

    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary.clone()],
        SOURCE,
        original.clone(),
    );
    state.set_draft_text("Source draft before root fork.");
    let original_draft_key = draft_key_for(DEFAULT_SERVER_URL, Some(SOURCE), None);
    let mut rt = TestRuntime::new(state, clock, false);

    let accepted = std::cell::Cell::new(false);
    let accepted_ref = &accepted;
    rt.rt.update(|state, _tx| {
        accepted_ref.set(state.fork_thread(SOURCE, None, Some("Root fork")));
    });
    assert!(accepted.get(), "null-root fork must dispatch");
    rt.wait_until("null-root fork selected", |state| {
        state.selected_thread_id.as_deref() == Some(ROOT_FORK)
            && state.selected_snapshot.as_ref() == Some(&root_fork)
            && state.pending_forks.is_empty()
            && state.pending_requests.is_empty()
    });
    assert_eq!(
        transport.fork_calls(),
        vec![(
            SOURCE.to_owned(),
            ForkThreadRequest {
                from_turn_id: None,
                title: Some("Root fork".to_owned()),
            },
        )]
    );
    let selected = rt.rt.state.selected_snapshot.as_ref().expect("root fork");
    assert!(selected.turns.is_empty());
    assert!(selected.active_path_turn_ids.is_empty());
    assert_eq!(rt.rt.state.draft.text, "");
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some("Source draft before root fork.")
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Root fork"), "{text}");
    assert!(has_key(&rt.rt, &thread_row_key(SOURCE)));

    rt.rt.update(|state, _tx| {
        state.select_thread(SOURCE);
    });
    rt.wait_until("original reopened after root fork", |state| {
        state.selected_thread_id.as_deref() == Some(SOURCE)
            && state.selected_snapshot.as_ref() == Some(&original)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(rt.rt.state.draft.text, "Source draft before root fork.");
    assert!(all_text(&rt.rt).contains("Original leaf answer stays only in the source thread."));
}

#[test]
fn rejected_fork_preserves_original_state_and_shows_scoped_error() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let transport = Arc::new(ForkTransport::new(vec![summary.clone()]));
    transport.seed_snapshot(SOURCE, original.clone());
    transport.push_fork(None, Err("simulated fork refusal"));

    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary.clone()],
        SOURCE,
        original.clone(),
    );
    state.set_draft_text("Keep this draft after refusal.");
    assert!(state.show_sources_for_turn(SOURCE, MIDDLE, Some(1), None, None));
    let sources_before = state.sources_ui.clone();
    let mut rt = TestRuntime::new(state, clock, false);
    let threads_before = rt.rt.state.threads.clone();

    rt.click_key(&fork_key(SOURCE, MIDDLE));
    rt.wait_until("fork rejection error visible", |state| {
        state.pending_forks.is_empty()
            && state
                .fork_error_for_turn(SOURCE, MIDDLE)
                .is_some_and(|error| error.contains("simulated fork refusal"))
    });
    assert_eq!(
        transport.fork_calls(),
        vec![(
            SOURCE.to_owned(),
            ForkThreadRequest {
                from_turn_id: Some(MIDDLE.to_owned()),
                title: None,
            },
        )]
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(SOURCE));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&original));
    assert_eq!(rt.rt.state.draft.text, "Keep this draft after refusal.");
    assert_eq!(rt.rt.state.sources_ui, sources_before);
    assert_eq!(rt.rt.state.threads, threads_before);
    assert!(rt.rt.state.pending_forks.is_empty());
    let error = find_by_key(&rt.rt, &fork_status_key(SOURCE, MIDDLE));
    let error_text = error.text.clone().unwrap_or_default();
    assert!(
        error_text.contains("Could not fork conversation:")
            && error_text.contains("simulated fork refusal"),
        "{error_text}"
    );
    assert_eq!(error.role, "status");
    assert!(!find_by_key(&rt.rt, &fork_key(SOURCE, MIDDLE)).disabled);
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Original leaf answer stays only in the source thread."),
        "{text}"
    );
    assert!(
        !text.contains("Forked history review"),
        "rejected fork must not add a fork summary: {text}"
    );
}

#[test]
fn rapid_double_click_dispatches_one_fork_and_selects_fork_once() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let fork_middle = fork_middle_snapshot();
    let transport = Arc::new(ForkTransport::new(vec![summary.clone()]));
    transport.seed_snapshot(SOURCE, original.clone());
    let gate = Gate::new();
    transport.push_fork(Some(gate.clone()), Ok(fork_middle.clone()));

    let (state, clock) = base_state(
        transport.clone(),
        vec![summary.clone()],
        SOURCE,
        original.clone(),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let key = fork_key(SOURCE, MIDDLE);
    rt.click_key(&key);
    rt.wait_until("first fork request in flight", |state| {
        !state.pending_forks.is_empty()
    });
    assert_eq!(transport.fork_calls().len(), 1);
    assert!(find_by_key(&rt.rt, &key).disabled);
    assert_eq!(
        find_by_key(&rt.rt, &key).description.as_deref(),
        Some("Waiting for the current fork to finish")
    );
    assert_eq!(
        find_by_key(&rt.rt, &fork_status_key(SOURCE, MIDDLE))
            .text
            .as_deref(),
        Some("Forking conversation…")
    );

    rt.click_key(&key);
    let duplicate = std::cell::Cell::new(true);
    let duplicate_ref = &duplicate;
    rt.rt.update(|state, _tx| {
        duplicate_ref.set(state.fork_from_turn(SOURCE, MIDDLE));
    });
    rt.settle();
    assert!(
        !duplicate.get(),
        "duplicate fork dispatches must be ignored"
    );
    assert_eq!(
        transport.fork_calls().len(),
        1,
        "rapid double click must send one fork request"
    );

    gate.open();
    rt.wait_until("single gated fork selected", |state| {
        state.selected_thread_id.as_deref() == Some(FORK)
            && state.selected_snapshot.as_ref() == Some(&fork_middle)
            && state.pending_forks.is_empty()
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.fork_calls().len(), 1);
    let threads = rt.rt.state.threads.as_ref().expect("thread list");
    assert_eq!(threads.len(), 2);
    assert_eq!(threads.iter().filter(|thread| thread.id == FORK).count(), 1);
    assert!(!has_key(&rt.rt, &fork_status_key(SOURCE, MIDDLE)));
}

#[test]
fn fork_reply_preserves_newer_navigation_selection_draft_sources_and_branch_parent() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let (other_summary, other_snapshot) = other_thread_snapshot();
    let fork_middle = fork_middle_snapshot();

    let transport = Arc::new(ForkTransport::new(vec![
        summary.clone(),
        other_summary.clone(),
    ]));
    transport.seed_snapshot(SOURCE, original.clone());
    transport.seed_snapshot(OTHER, other_snapshot.clone());
    let gate = Gate::new();
    transport.push_fork(Some(gate.clone()), Ok(fork_middle.clone()));

    let (state, clock) = base_state(
        transport.clone(),
        vec![summary.clone(), other_summary.clone()],
        SOURCE,
        original.clone(),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(has_key(&rt.rt, &fork_key(SOURCE, MIDDLE)));
    rt.click_key(&fork_key(SOURCE, MIDDLE));
    rt.wait_until("first fork request in flight", |state| {
        !state.pending_forks.is_empty()
    });

    rt.rt.update(|state, _tx| {
        state.select_thread(OTHER);
    });
    rt.wait_until("newer thread selected while fork is gated", |state| {
        state.selected_thread_id.as_deref() == Some(OTHER)
            && state.selected_snapshot.as_ref() == Some(&other_snapshot)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    let other_draft = "Draft on the newly selected thread.";
    let other_draft_key = draft_key_for(DEFAULT_SERVER_URL, Some(OTHER), None);
    rt.rt.update(|state, _tx| {
        state.set_draft_text(other_draft);
        let _ = state.show_sources_for_turn(OTHER, OTHER_TURN, Some(1), None, None);
        let _ = state.set_branch_parent(Some(ParentTurnId::turn(OTHER_TURN)));
    });
    rt.pump();
    let sources_before = rt.rt.state.sources_ui.clone();
    let sources_for_turn_before = rt.rt.state.sources_for_turn(OTHER, OTHER_TURN);
    assert_eq!(sources_for_turn_before.len(), 1);
    assert!(
        !rt.rt.state.pending_forks.is_empty(),
        "fork must still be waiting on the gate"
    );

    gate.open();
    rt.wait_until(
        "gated fork applied without hijacking newer selection",
        |state| {
            state.pending_forks.is_empty()
                && state.pending_requests.is_empty()
                && state.fork_errors.is_empty()
                && state.threads.as_ref().is_some_and(|threads| {
                    threads
                        .iter()
                        .filter(|thread| {
                            thread.id == FORK && thread.title == "Forked history review"
                        })
                        .count()
                        == 1
                })
        },
    );

    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(OTHER));
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&other_snapshot),
        "the fork snapshot must not replace the newer selection"
    );
    assert_eq!(rt.rt.state.draft.text, other_draft);
    assert_eq!(rt.rt.state.draft_key(), other_draft_key);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&other_draft_key)
            .map(String::as_str),
        Some(other_draft)
    );
    assert_eq!(rt.rt.state.sources_ui, sources_before);
    assert_eq!(
        rt.rt.state.sources_for_turn(OTHER, OTHER_TURN),
        sources_for_turn_before
    );
    assert_eq!(
        rt.rt.state.branch_parent,
        Some(ParentTurnId::turn(OTHER_TURN))
    );
    assert!(
        !rt.rt
            .state
            .fork_errors
            .contains_key(&rt.rt.state.draft_key())
    );
    assert!(has_key(&rt.rt, &thread_row_key(FORK)));
    let rail_other = find_by_key(&rt.rt, &thread_row_key(OTHER));
    assert!(
        rail_other
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        rail_other.label
    );
    let rail_fork = find_by_key(&rt.rt, &thread_row_key(FORK));
    assert!(
        rail_fork
            .label
            .as_deref()
            .is_some_and(|label| !label.contains("Selected")),
        "{:?}",
        rail_fork.label
    );
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Another answer cites 1 in its own thread."),
        "{text}"
    );
    assert!(!text.contains("Middle answer cites 1 before the fork point."));
    assert!(
        transport.threads_calls() >= 1,
        "thread list refresh must run"
    );
    assert_eq!(transport.fork_calls().len(), 1);
    assert_eq!(
        transport.fork_calls()[0].1,
        ForkThreadRequest {
            from_turn_id: Some(MIDDLE.to_owned()),
            title: None,
        }
    );
    assert!(
        rt.rt.state.threads.as_ref().is_some_and(|threads| threads
            .iter()
            .any(|thread| thread.id == OTHER && thread.title == "Another conversation")),
        "newer thread summary must stay intact"
    );
}

#[test]
fn fork_reply_preserves_new_chat_draft_when_started_while_fork_in_flight() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let fork_middle = fork_middle_snapshot();

    let transport = Arc::new(ForkTransport::new(vec![summary.clone()]));
    transport.seed_snapshot(SOURCE, original.clone());
    let gate = Gate::new();
    transport.push_fork(Some(gate.clone()), Ok(fork_middle.clone()));

    let (state, clock) = base_state(
        transport.clone(),
        vec![summary.clone()],
        SOURCE,
        original.clone(),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&fork_key(SOURCE, MIDDLE));
    rt.wait_until("first fork request in flight", |state| {
        !state.pending_forks.is_empty()
    });

    let new_chat_draft = "Unsent draft for a brand new chat.";
    let new_chat_key = draft_key_for(DEFAULT_SERVER_URL, None, None);
    rt.rt.update(|state, _tx| {
        state.start_new_chat();
        state.set_draft_text(new_chat_draft);
    });
    rt.pump();
    assert_eq!(rt.rt.state.selected_thread_id, None);
    assert_eq!(rt.rt.state.selected_snapshot, None);
    assert_eq!(rt.rt.state.draft.text, new_chat_draft);
    assert_eq!(rt.rt.state.draft_key(), new_chat_key);
    assert!(
        !rt.rt.state.pending_forks.is_empty(),
        "fork must still be waiting on the gate"
    );

    gate.open();
    rt.wait_until(
        "gated fork applied while new chat draft is active",
        |state| {
            state.pending_forks.is_empty()
                && state.pending_requests.is_empty()
                && state.fork_errors.is_empty()
                && state.threads.as_ref().is_some_and(|threads| {
                    threads
                        .iter()
                        .filter(|thread| {
                            thread.id == FORK && thread.title == "Forked history review"
                        })
                        .count()
                        == 1
                })
        },
    );

    assert_eq!(rt.rt.state.selected_thread_id, None);
    assert_eq!(rt.rt.state.selected_snapshot, None);
    assert_eq!(rt.rt.state.draft.text, new_chat_draft);
    assert_eq!(rt.rt.state.draft_key(), new_chat_key);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&new_chat_key)
            .map(String::as_str),
        Some(new_chat_draft)
    );
    assert_eq!(rt.rt.state.sources_ui, Default::default());
    assert_eq!(rt.rt.state.branch_parent, None);
    assert!(has_key(&rt.rt, &thread_row_key(FORK)));
    let rail_fork = find_by_key(&rt.rt, &thread_row_key(FORK));
    assert!(
        rail_fork
            .label
            .as_deref()
            .is_some_and(|label| !label.contains("Selected")),
        "{:?}",
        rail_fork.label
    );
    let rail_source = find_by_key(&rt.rt, &thread_row_key(SOURCE));
    assert!(
        rail_source
            .label
            .as_deref()
            .is_some_and(|label| !label.contains("Selected")),
        "{:?}",
        rail_source.label
    );
    assert!(
        transport.threads_calls() >= 1,
        "thread list refresh must run"
    );
    assert_eq!(transport.fork_calls().len(), 1);
    let threads = rt.rt.state.threads.as_ref().expect("thread list");
    assert_eq!(threads.iter().filter(|thread| thread.id == FORK).count(), 1);
    assert_eq!(
        threads.iter().filter(|thread| thread.id == SOURCE).count(),
        1
    );
    assert!(
        threads
            .iter()
            .any(|thread| thread.id == FORK && thread.title == "Forked history review")
    );
}

#[test]
fn same_origin_reconnect_blocks_in_flight_fork_and_reconciles_thread_list_after_return() {
    let _guard = lock_fork_test();
    let (summary, turns) = source_tree();
    let original = snapshot_with_path(&summary, &turns, &[ROOT, MIDDLE, LEAF]);
    let fork_middle = fork_middle_snapshot();
    let fork_summary = fork_middle.thread.clone();
    let transport = Arc::new(ForkTransport::new(vec![summary.clone()]));
    transport.seed_snapshot(SOURCE, original.clone());
    let write_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_fork(Some(write_gate.clone()), Ok(fork_middle.clone()));
    transport.push_threads_gate(None);
    transport.push_threads_gate(Some(reconcile_gate.clone()));

    let (state, clock) = base_state(
        transport.clone(),
        vec![summary.clone()],
        SOURCE,
        original.clone(),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&fork_key(SOURCE, MIDDLE));
    rt.wait_until("fork write gated and in flight", |state| {
        state.pending_forks.len() == 1 && transport.fork_calls().len() == 1
    });
    let scope = rt.rt.state.draft_key();
    let fork_request = *rt
        .rt
        .state
        .pending_forks
        .keys()
        .next()
        .expect("in-flight fork request");

    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.wait_until(
        "same-origin reconnect converts in-flight fork to protected recovery",
        |state| {
            state.pending_forks.is_empty()
                && state.reconcile_blocked_scopes.contains(&scope)
                && state.retiring_writes.get(&scope) == Some(&fork_request)
                && state.send_errors.get(&scope).is_some_and(|diagnostic| {
                    diagnostic.message.contains("request outcome was known")
                })
                && state.selected_snapshot.as_ref() == Some(&original)
                && state.snapshot_status == LoadState::Ready
        },
    );
    assert_eq!(transport.threads_calls(), 1);
    assert!(!rt.rt.state.retry_reconciliation_for_selected());

    write_gate.open();
    rt.wait_until("fresh fork reconciliation list dispatched", |state| {
        transport.threads_calls() == 2
            && state.pending_reconciliations.len() == 1
            && !state.retiring_writes.contains_key(&scope)
    });
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(SOURCE));
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&original),
        "old-generation fork reply must not select the fork"
    );
    assert!(
        rt.rt
            .state
            .threads
            .as_ref()
            .is_some_and(|threads| threads.iter().all(|thread| thread.id == SOURCE)),
        "fork must not enter the rail before reconciliation completes"
    );
    assert!(rt.rt.state.reconcile_blocked_scopes.contains(&scope));

    reconcile_gate.open();
    rt.wait_until("fork reconciled from server thread list", |state| {
        state.pending_reconciliations.is_empty()
            && !state.reconcile_blocked_scopes.contains(&scope)
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread == &fork_summary))
    });
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(SOURCE));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&original));
    assert_eq!(transport.fork_calls().len(), 1);
    assert_eq!(transport.snapshot_calls(), vec![SOURCE.to_owned()]);
    assert!(has_key(&rt.rt, &thread_row_key(FORK)));
    assert!(has_key(&rt.rt, &thread_row_key(SOURCE)));
}

fn snapshot_json(thread_id: &str, title: &str) -> String {
    format!(
        r#"{{"thread":{{"id":"{thread_id}","userId":"local","projectId":null,"title":"{title}","memoryMode":"full","activeLeafTurnId":null,"createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:00.000Z"}},"turns":[],"activePathTurnIds":[]}}"#
    )
}

#[test]
fn client_fork_posts_required_from_turn_and_trimmed_title_and_decodes_snapshot() {
    let _guard = lock_fork_test();
    let server = TestServer::start(vec![
        CannedResponse::json(201, snapshot_json("thread-http-fork", "Forked branch")),
        CannedResponse::json(201, snapshot_json("thread-http-root-fork", "Root fork")),
        CannedResponse::json(
            400,
            r#"{"error":"InvalidTurn","message":"Turn does not belong to thread"}"#,
        ),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let thread_id = "thread / http";

    let forked = client
        .fork_thread(
            thread_id,
            &ForkThreadRequest {
                from_turn_id: Some("turn-middle".to_owned()),
                title: Some("  Forked branch  ".to_owned()),
            },
        )
        .expect("decode forked snapshot");
    assert_eq!(forked.thread.id, "thread-http-fork");
    assert_eq!(forked.thread.title, "Forked branch");
    assert!(forked.turns.is_empty());

    let root_fork = client
        .fork_thread(
            thread_id,
            &ForkThreadRequest {
                from_turn_id: None,
                title: None,
            },
        )
        .expect("decode null root fork snapshot");
    assert_eq!(root_fork.thread.id, "thread-http-root-fork");

    let rejected = client
        .fork_thread(
            thread_id,
            &ForkThreadRequest {
                from_turn_id: Some("turn-missing".to_owned()),
                title: Some("Missing".to_owned()),
            },
        )
        .expect_err("rejected fork must be a typed HTTP error");
    match rejected {
        ClientError::Http(http) => {
            assert_eq!(http.status, 400);
            assert_eq!(http.error.as_deref(), Some("InvalidTurn"));
        }
        other => panic!("expected HTTP error, got {other:?}"),
    }

    let empty_from = client
        .fork_thread(
            thread_id,
            &ForkThreadRequest {
                from_turn_id: Some(String::new()),
                title: None,
            },
        )
        .expect_err("empty fromTurnId is rejected");
    assert!(matches!(
        empty_from,
        ClientError::InvalidRequest {
            parameter: "fromTurnId",
            ..
        }
    ));
    let blank_title = client
        .fork_thread(
            thread_id,
            &ForkThreadRequest {
                from_turn_id: Some("turn-middle".to_owned()),
                title: Some("   ".to_owned()),
            },
        )
        .expect_err("blank title is rejected");
    assert!(matches!(
        blank_title,
        ClientError::InvalidRequest {
            parameter: "title",
            ..
        }
    ));
    let long_title = client
        .fork_thread(
            thread_id,
            &ForkThreadRequest {
                from_turn_id: Some("turn-middle".to_owned()),
                title: Some("a".repeat(161)),
            },
        )
        .expect_err("overlong title is rejected");
    assert!(matches!(
        long_title,
        ClientError::InvalidRequest {
            parameter: "title",
            ..
        }
    ));

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    for request in &requests {
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/api/threads/thread%20%2F%20http/fork");
    }
    assert_eq!(
        requests[0].body_text(),
        r#"{"fromTurnId":"turn-middle","title":"Forked branch"}"#
    );
    assert_eq!(requests[1].body_text(), r#"{"fromTurnId":null}"#);
    assert_eq!(
        requests[2].body_text(),
        r#"{"fromTurnId":"turn-missing","title":"Missing"}"#
    );
}

#[test]
fn fork_scene_is_registered_deterministic_isolated_and_renders_fork_result() {
    let _guard = lock_fork_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "fork"),
        "fork scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "fork"),
        "fork scene must be registered in scenes::SCENES"
    );

    let render_scene = || {
        let transport = Arc::new(ForkTransport::new(Vec::new()));
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::fork(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-forked"));
        let snapshot = state
            .selected_snapshot
            .as_ref()
            .expect("selected fork snapshot");
        assert_eq!(
            snapshot
                .turns
                .iter()
                .map(|turn| turn.id.as_str())
                .collect::<Vec<_>>(),
            vec!["turn-forked-root", "turn-forked-middle", "turn-forked-leaf"]
        );
        assert_eq!(
            snapshot
                .turns
                .iter()
                .map(|turn| turn.parent_turn_id.as_deref())
                .collect::<Vec<_>>(),
            vec![None, Some("turn-forked-root"), Some("turn-forked-middle")]
        );
        assert_eq!(
            snapshot.active_path_turn_ids,
            vec!["turn-forked-root", "turn-forked-middle", "turn-forked-leaf"]
        );
        assert_eq!(state.threads.as_ref().map(Vec::len), Some(2));
        let original_draft_key =
            draft_key_for(DEFAULT_SERVER_URL, Some("thread-fork-original"), None);
        assert_eq!(
            state
                .scoped_drafts
                .get(&original_draft_key)
                .map(String::as_str),
            Some("Draft stays with the original conversation.")
        );
        assert!(state.draft.text.is_empty());
        let mut rt = TestRuntime::new(state, clock, false);
        for _ in 0..6 {
            rt.pump();
        }
        rt.settle();
        assert!(transport.fork_calls().is_empty());
        assert!(transport.open_calls().is_empty());
        assert!(transport.snapshot_calls().is_empty());
        assert_eq!(transport.threads_calls(), 0);
        let keys = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .collect::<Vec<_>>();
        let texts = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>();
        (rt, keys, texts)
    };

    let (rt, keys, texts) = render_scene();
    viewport_has_no_overflow(&rt.rt, "fork scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
    for turn_id in ["turn-forked-root", "turn-forked-middle", "turn-forked-leaf"] {
        let key = fork_key("thread-forked", turn_id);
        assert!(has_key(&rt.rt, &key), "missing fork action {key}");
        let button = find_by_key(&rt.rt, &key);
        assert_eq!(button.label.as_deref(), Some("Fork as a new chat"));
        assert!(!button.disabled);
    }
    let fork_row = find_by_key(&rt.rt, &thread_row_key("thread-forked"));
    let original_row = find_by_key(&rt.rt, &thread_row_key("thread-fork-original"));
    assert!(
        fork_row.label.as_deref().is_some_and(
            |label| label.contains("Forked history review") && label.contains("Selected")
        ),
        "{:?}",
        fork_row.label
    );
    assert!(
        original_row.label.as_deref().is_some_and(
            |label| label.contains("Fork history review") && !label.contains("Selected")
        ),
        "{:?}",
        original_row.label
    );
    let text = all_text(&rt.rt);
    assert!(
        text.contains(
            "The fork copies ancestor turns with fresh turn IDs while the original stays unchanged."
        ),
        "{text}"
    );
    assert!(
        text.contains(
            "Middle answer cites 1 and is copied into the fork without sharing the original drawer."
        ),
        "{text}"
    );
    assert!(
        text.contains("A new follow-up was appended in the fork while the original conversation stayed untouched."),
        "{text}"
    );
    assert!(
        text.contains("Forked history review") && text.contains("Fork history review"),
        "{text}"
    );

    let (_second_rt, second_keys, second_texts) = render_scene();
    assert_eq!(keys, second_keys, "fork scene keys must be deterministic");
    assert_eq!(texts, second_texts, "fork scene text must be deterministic");
}
