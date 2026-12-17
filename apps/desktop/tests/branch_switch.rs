mod support;

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, ModelCatalog, ParentTurnId, RevertThreadRequest, StartTurnRequest,
    SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{
    ItemDisplayRole, TurnEnvelope, TurnEvent, TurnItemKind, TurnStartedEvent,
};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::protocol::route::{
    AnswerShape, EffortTier, MemoryDepth, RouteDecision, TaskType,
};
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::answer::{
    branch_counter_key, branch_from_here_key, branch_group_key, branch_next_key, branch_prev_key,
};
use anvil_desktop::views::composer::{
    COMPOSER_INPUT_KEY, COMPOSER_SEND_KEY, branch_banner_key, branch_cancel_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-branch-a";
const THREAD_B: &str = "thread-branch-b";
const ROOT: &str = "turn-branch-root";
const A: &str = "turn-branch-a";
const A1: &str = "turn-branch-a1";
const A2: &str = "turn-branch-a2";
const B: &str = "turn-branch-b";
const B1: &str = "turn-branch-b1";
const C: &str = "turn-branch-c";
const D: &str = "turn-branch-d";
const D1: &str = "turn-branch-d1";
const ACTIVE: &str = "turn-branch-active";

fn lock_branch_test() -> MutexGuard<'static, ()> {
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

fn branch_tree(thread_id: &str, title: &str) -> (ThreadSummary, Vec<TurnRecord>) {
    let summary = thread_summary(thread_id, title, Some(A1));
    let turns = vec![
        turn_record(
            thread_id,
            ROOT,
            None,
            "Root branch prompt",
            "Root answer before sibling branches.",
        ),
        turn_record(
            thread_id,
            A,
            Some(ROOT),
            "First sibling prompt",
            "Branch A answer on the first path.",
        ),
        turn_record(
            thread_id,
            A1,
            Some(A),
            "First sibling leaf prompt",
            "Branch A leaf answer on the initial path.",
        ),
        turn_record(
            thread_id,
            A2,
            Some(A),
            "Alternative nested sibling prompt",
            "Branch A alternate nested sibling answer.",
        ),
        turn_record(
            thread_id,
            B,
            Some(ROOT),
            "Second sibling prompt",
            "Branch B answer on the alternate path.",
        ),
        turn_record(
            thread_id,
            B1,
            Some(B),
            "Second sibling child prompt",
            "Branch B1 answer before nested siblings.",
        ),
        turn_record(
            thread_id,
            C,
            Some(B1),
            "Nested first sibling prompt",
            "Branch C leaf answer after nested switch.",
        ),
        turn_record(
            thread_id,
            D,
            Some(B1),
            "Nested second sibling prompt",
            "Branch D answer before its child.",
        ),
        turn_record(
            thread_id,
            D1,
            Some(D),
            "Nested second sibling leaf prompt",
            "Branch D latest leaf answer reached from B.",
        ),
    ];
    (summary, turns)
}

fn other_thread() -> (ThreadSummary, ThreadSnapshot) {
    let summary = thread_summary(THREAD_B, "Other conversation", Some("turn-other-1"));
    let turns = vec![turn_record(
        THREAD_B,
        "turn-other-1",
        None,
        "Other thread prompt",
        "Other thread answer stays selected during branch replies.",
    )];
    let snapshot = snapshot_with_path(&summary, &turns, &["turn-other-1"]);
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

struct OpenReply {
    events: Vec<u8>,
    snapshot_after: Option<ThreadSnapshot>,
}

struct OpenStep {
    gate: Option<Gate>,
    result: Result<OpenReply, &'static str>,
}

struct RevertStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

struct SnapshotStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

#[derive(Default)]
struct BranchState {
    snapshots: HashMap<String, ThreadSnapshot>,
    open_calls: Vec<(String, StartTurnRequest)>,
    steer_calls: Vec<(String, SteerTurnRequest)>,
    revert_calls: Vec<(String, RevertThreadRequest)>,
    snapshot_calls: Vec<String>,
    open_steps: VecDeque<OpenStep>,
    revert_steps: VecDeque<RevertStep>,
    snapshot_steps: VecDeque<SnapshotStep>,
}

#[derive(Clone, Default)]
struct BranchTransport {
    state: Arc<Mutex<BranchState>>,
}

impl std::fmt::Debug for BranchTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("BranchTransport")
            .field("open_calls", &state.open_calls.len())
            .field("revert_calls", &state.revert_calls.len())
            .field("snapshot_calls", &state.snapshot_calls.len())
            .finish()
    }
}

impl BranchTransport {
    fn new() -> Self {
        Self::default()
    }

    fn seed_snapshot(&self, thread_id: &str, snapshot: ThreadSnapshot) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshots
            .insert(thread_id.to_owned(), snapshot);
    }

    fn push_open(&self, gate: Option<Gate>, result: Result<OpenReply, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_steps
            .push_back(OpenStep { gate, result });
    }

    fn push_revert(&self, gate: Option<Gate>, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .revert_steps
            .push_back(RevertStep { gate, result });
    }

    fn push_snapshot(&self, gate: Option<Gate>, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_steps
            .push_back(SnapshotStep { gate, result });
    }

    fn open_calls(&self) -> Vec<(String, StartTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_calls
            .clone()
    }

    fn steer_calls(&self) -> Vec<(String, SteerTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .steer_calls
            .clone()
    }

    fn revert_calls(&self) -> Vec<(String, RevertThreadRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .revert_calls
            .clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }
}

fn scripted_error(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl Transport for BranchTransport {
    fn health(&self) -> Result<Health, ClientError> {
        Err(scripted_error(
            "health",
            "unexpected branch test health call",
        ))
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        Err(scripted_error(
            "catalog",
            "unexpected branch test catalog call",
        ))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        Err(scripted_error(
            "projects",
            "unexpected branch test projects call",
        ))
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        Err(scripted_error(
            "threads",
            "unexpected branch test threads call",
        ))
    }

    fn create_thread(&self, _request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        Err(scripted_error(
            "create_thread",
            "unexpected branch test create call",
        ))
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.snapshot_calls.push(thread_id.to_owned());
            state.snapshot_steps.pop_front()
        };
        if let Some(step) = step {
            if let Some(gate) = step.gate {
                gate.wait();
            }
            return step
                .result
                .map_err(|reason| scripted_error("snapshot", reason));
        }
        let snapshot = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshots
            .get(thread_id)
            .cloned();
        snapshot.ok_or_else(|| scripted_error("snapshot", "no snapshot for thread"))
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
                .ok_or_else(|| scripted_error("open_turn", "no scripted open step"))?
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
            Err(reason) => Err(scripted_error("open_turn", reason)),
        }
    }

    fn open_steer(
        &self,
        thread_id: &str,
        request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .steer_calls
            .push((thread_id.to_owned(), request.clone()));
        Err(scripted_error(
            "open_steer",
            "unexpected branch test steer call",
        ))
    }

    fn revert_thread(
        &self,
        thread_id: &str,
        request: &RevertThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .revert_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .revert_steps
                .pop_front()
                .ok_or_else(|| scripted_error("revert_thread", "no scripted revert step"))?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        match step.result {
            Ok(snapshot) => {
                self.seed_snapshot(thread_id, snapshot.clone());
                Ok(snapshot)
            }
            Err(reason) => Err(scripted_error("revert_thread", reason)),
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
    transport: Arc<BranchTransport>,
    threads: Vec<ThreadSummary>,
    selected_thread: &str,
    snapshot: ThreadSnapshot,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic branch test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(vec![Project {
        id: "project-1".to_owned(),
        user_id: "local".to_owned(),
        name: "Anvil".to_owned(),
        description: "Branch review project".to_owned(),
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
    // Live headless state keeps deterministic scene startup suppression off so sends dispatch.
    state.startup_suppressed = false;
    (state, clock)
}

fn route() -> RouteDecision {
    RouteDecision {
        task_type: TaskType::DeepResearch,
        effort: EffortTier::Deep,
        answer_shape: AnswerShape::StructuredGuide,
        needs_web_search: false,
        search_queries: Vec::new(),
        needs_code_sandbox: false,
        memory_depth: MemoryDepth::FullCurated,
        candidate_skill_names: Vec::new(),
        should_clarify: false,
    }
}

fn start_active_turn(rt: &mut TestRuntime) {
    rt.rt.update(|state, _tx| {
        state.turn_state.set_clock(state.runtime.clock());
        assert!(
            state
                .turn_state
                .accept_turn(THREAD_A, "Active streamed prompt", MODEL_ID)
        );
        let started = TurnEvent::TurnStarted(TurnStartedEvent {
            envelope: TurnEnvelope {
                thread_id: THREAD_A.to_owned(),
                turn_id: ACTIVE.to_owned(),
            },
            client_message_id: format!("msg-{ACTIVE}"),
            resolved_model_id: Some(MODEL_ID.to_owned()),
            escalated_from_model_id: None,
            route: route(),
        });
        assert!(state.turn_state.apply_event(THREAD_A, 1, &started));
    });
    rt.settle();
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
                    "timed out waiting for {label}; selected={:?} pending_reverts={:?} branch_parent={:?} branch_error={:?} send_error={:?} streams={} snapshots={}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.pending_reverts,
                    self.rt.state.branch_parent,
                    self.rt.state.branch_error,
                    self.rt.state.send_error,
                    self.rt.state.active_streams.len(),
                    self.rt.state.pending_snapshot_refreshes.len(),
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
fn nested_sibling_switching_reverts_to_latest_leaf_and_adopts_returned_snapshot() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Branch switch review");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    let after_b = snapshot_with_path(&summary, &turns, &[ROOT, B, B1, D, D1]);
    let after_c = snapshot_with_path(&summary, &turns, &[ROOT, B, B1, C]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    transport.push_revert(None, Ok(after_b.clone()));
    transport.push_revert(None, Ok(after_c.clone()));

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial);
    let mut rt = TestRuntime::new(state, clock, false);
    viewport_has_no_overflow(&rt.rt, "initial branch view");
    assert_eq!(
        find_by_key(&rt.rt, &branch_group_key(THREAD_A, A))
            .label
            .as_deref(),
        Some("Branch 1 of 2")
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(THREAD_A, A))
            .text
            .as_deref(),
        Some("1 / 2")
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(THREAD_A, A1))
            .text
            .as_deref(),
        Some("1 / 2")
    );
    assert!(all_text(&rt.rt).contains("Branch A leaf answer on the initial path."));

    rt.click_key(&branch_next_key(THREAD_A, A));
    rt.wait_until("nested sibling switch to latest D leaf", |state| {
        state.pending_reverts.is_empty() && state.selected_snapshot.as_ref() == Some(&after_b)
    });
    assert_eq!(
        transport.revert_calls(),
        vec![(
            THREAD_A.to_owned(),
            RevertThreadRequest {
                to_turn_id: Some(D1.to_owned()),
            },
        )]
    );
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branch D latest leaf answer reached from B."),
        "{text}"
    );
    assert!(
        !text.contains("Branch A leaf answer on the initial path."),
        "{text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_group_key(THREAD_A, D))
            .label
            .as_deref(),
        Some("Branch 2 of 2")
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(THREAD_A, D))
            .text
            .as_deref(),
        Some("2 / 2")
    );

    rt.click_key(&branch_prev_key(THREAD_A, D));
    rt.wait_until("switch to nested C sibling leaf", |state| {
        state.pending_reverts.is_empty() && state.selected_snapshot.as_ref() == Some(&after_c)
    });
    assert_eq!(
        transport.revert_calls()[1],
        (
            THREAD_A.to_owned(),
            RevertThreadRequest {
                to_turn_id: Some(C.to_owned()),
            },
        )
    );
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branch C leaf answer after nested switch."),
        "{text}"
    );
    assert!(
        !text.contains("Branch D latest leaf answer reached from B."),
        "{text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(THREAD_A, C))
            .text
            .as_deref(),
        Some("1 / 2")
    );
    assert_eq!(transport.revert_calls().len(), 2);
    viewport_has_no_overflow(&rt.rt, "switched branch view");
}

#[test]
fn branch_from_here_preserves_parent_on_refusal_clears_on_acceptance_and_sends_once() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Branch parent lifecycle");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    let mut accepted_turns = turns.clone();
    accepted_turns.push(turn_record(
        THREAD_A,
        "turn-next-branch",
        Some(A),
        "Retry from branch",
        "Accepted branch answer.",
    ));
    let after_retry = snapshot_with_path(&summary, &accepted_turns, &[ROOT, A, "turn-next-branch"]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    transport.push_open(None, Err("simulated refusal"));
    transport.push_open(
        None,
        Ok(OpenReply {
            events: completed_events(THREAD_A, "turn-next-branch", "Accepted branch answer."),
            snapshot_after: Some(after_retry.clone()),
        }),
    );
    transport.push_open(
        None,
        Ok(OpenReply {
            events: completed_events(THREAD_A, "turn-after-accept", "Unbranched follow up."),
            snapshot_after: None,
        }),
    );

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&branch_from_here_key(THREAD_A, A));
    assert_eq!(
        rt.rt.state.branch_parent,
        Some(ParentTurnId::turn(A)),
        "Branch from here must select the answer's turn as parent"
    );
    let banner = branch_banner_key(Some(THREAD_A));
    assert!(has_key(&rt.rt, &banner));
    assert!(has_key(&rt.rt, &branch_cancel_key(Some(THREAD_A))));
    let text = all_text(&rt.rt);
    assert!(text.contains(&format!("Branching from turn {A}")), "{text}");
    assert!(text.contains("Cancel branching"), "{text}");

    rt.focus_composer();
    rt.type_text("Retry from branch");
    rt.plain_enter();
    rt.wait_until("refused branch submission", |state| {
        state.send_error.is_some()
            && state.pending_submissions.is_empty()
            && state.active_sends.is_empty()
    });
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(
        transport.open_calls()[0].1.parent_turn_id,
        ParentTurnId::turn(A)
    );
    assert!(
        rt.rt
            .state
            .send_error
            .as_deref()
            .is_some_and(|error| error.contains("simulated refusal")),
        "{:?}",
        rt.rt.state.send_error
    );
    assert_eq!(rt.rt.state.branch_parent, Some(ParentTurnId::turn(A)));
    assert!(has_key(&rt.rt, &banner));
    assert_eq!(rt.rt.state.draft.text, "Retry from branch");

    rt.click_visible_key(COMPOSER_SEND_KEY);
    rt.wait_until("accepted branch submission", |state| {
        state.branch_parent.is_none()
            && state.send_error.is_none()
            && state.active_streams.is_empty()
            && state.pending_snapshot_refreshes.is_empty()
            && state.selected_snapshot.as_ref() == Some(&after_retry)
    });
    assert_eq!(transport.open_calls().len(), 2);
    assert_eq!(
        transport.open_calls()[1].1.parent_turn_id,
        ParentTurnId::turn(A),
        "retrying the refused submission must still send the selected parent once"
    );
    assert!(
        !has_key(&rt.rt, &banner),
        "accepted branch banner must clear"
    );
    assert!(!has_key(&rt.rt, &branch_cancel_key(Some(THREAD_A))));

    rt.focus_composer();
    rt.type_text("Normal follow up");
    rt.plain_enter();
    rt.wait_until("post-acceptance submission", |state| {
        state.pending_submissions.is_empty()
            && state.active_streams.is_empty()
            && state.pending_snapshot_refreshes.is_empty()
    });
    assert_eq!(transport.open_calls().len(), 3);
    assert_eq!(
        transport.open_calls()[2].1.parent_turn_id,
        ParentTurnId::Omitted,
        "a cleared branch parent must not stick to later submissions"
    );
}

#[test]
fn intentional_cancel_clears_branch_parent_and_next_submit_omits_it() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Cancel branch parent");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    transport.push_open(
        None,
        Ok(OpenReply {
            events: completed_events(THREAD_A, "turn-cancel-follow", "Unbranched after cancel."),
            snapshot_after: None,
        }),
    );

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&branch_from_here_key(THREAD_A, A));
    assert_eq!(rt.rt.state.branch_parent, Some(ParentTurnId::turn(A)));
    assert!(has_key(&rt.rt, &branch_banner_key(Some(THREAD_A))));

    rt.click_visible_key(&branch_cancel_key(Some(THREAD_A)));
    assert_eq!(rt.rt.state.branch_parent, None);
    assert!(!has_key(&rt.rt, &branch_banner_key(Some(THREAD_A))));
    assert!(!has_key(&rt.rt, &branch_cancel_key(Some(THREAD_A))));

    rt.focus_composer();
    rt.type_text("Send after cancel");
    rt.plain_enter();
    rt.wait_until("submission after cancelling branch parent", |state| {
        state.pending_submissions.is_empty() && state.active_streams.is_empty()
    });
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(
        transport.open_calls()[0].1.parent_turn_id,
        ParentTurnId::Omitted
    );
}

#[test]
fn explicit_root_branch_parent_sends_null_and_clears_after_acceptance() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Root branch parent");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    transport.push_open(
        None,
        Ok(OpenReply {
            events: completed_events(THREAD_A, "turn-root-follow", "New root branch answer."),
            snapshot_after: None,
        }),
    );

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial);
    let mut rt = TestRuntime::new(state, clock, false);
    let changed = std::cell::Cell::new(false);
    let changed_ref = &changed;
    rt.rt.update(|state, _tx| {
        changed_ref.set(state.set_branch_parent(Some(ParentTurnId::Root)));
    });
    rt.settle();
    assert!(changed.get());
    assert_eq!(rt.rt.state.branch_parent, Some(ParentTurnId::Root));
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branch parent is root. Next message starts a new root branch."),
        "{text}"
    );
    assert!(has_key(&rt.rt, &branch_banner_key(Some(THREAD_A))));

    rt.focus_composer();
    rt.type_text("Start a new root branch");
    rt.plain_enter();
    rt.wait_until("explicit root submission accepted", |state| {
        state.branch_parent.is_none()
            && state.pending_submissions.is_empty()
            && state.active_streams.is_empty()
    });
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(
        transport.open_calls()[0].1.parent_turn_id,
        ParentTurnId::Root
    );
    assert!(!has_key(&rt.rt, &branch_banner_key(Some(THREAD_A))));
}

#[test]
fn failed_revert_preserves_snapshot_shows_error_and_retry_succeeds() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Failed branch revert");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    let after_b = snapshot_with_path(&summary, &turns, &[ROOT, B, B1, D, D1]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    transport.push_revert(None, Err("InvalidTurn: target is not reachable"));
    transport.push_revert(None, Ok(after_b.clone()));

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&branch_next_key(THREAD_A, A));
    rt.wait_until("failed revert error", |state| {
        state.pending_reverts.is_empty()
            && state
                .branch_error
                .as_deref()
                .is_some_and(|error| error.contains("InvalidTurn: target is not reachable"))
    });
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&initial),
        "failed revert must preserve the current active path"
    );
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branch A leaf answer on the initial path."),
        "{text}"
    );
    assert!(
        !text.contains("Branch D latest leaf answer reached from B."),
        "{text}"
    );
    let error_text = find_by_key(&rt.rt, "timeline-branch-error")
        .text
        .unwrap_or_default();
    assert!(
        error_text.contains("Could not switch branches:")
            && error_text.contains("InvalidTurn: target is not reachable"),
        "{error_text}"
    );
    assert_eq!(
        transport.revert_calls()[0].1,
        RevertThreadRequest {
            to_turn_id: Some(D1.to_owned()),
        }
    );

    rt.click_key(&branch_next_key(THREAD_A, A));
    rt.wait_until("retry revert success", |state| {
        state.pending_reverts.is_empty()
            && state.branch_error.is_none()
            && state.selected_snapshot.as_ref() == Some(&after_b)
    });
    assert_eq!(transport.revert_calls().len(), 2);
    assert!(!has_key(&rt.rt, "timeline-branch-error"));
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branch D latest leaf answer reached from B."),
        "{text}"
    );
}

#[test]
fn active_stream_guard_blocks_sibling_revert_without_interrupting() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Active stream branch guard");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    transport.push_revert(None, Err("revert must not be dispatched"));

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt.update(|state, _tx| {
        state.turn_state.set_clock(state.runtime.clock());
        state
            .turn_state
            .accept_turn(THREAD_A, "Active streamed prompt", MODEL_ID);
    });
    rt.settle();
    assert!(rt.rt.state.is_selected_streaming());
    assert!(
        rt.rt
            .state
            .branch_switch_blocked_reason(THREAD_A)
            .is_some_and(|reason| reason.contains("active turn"))
    );
    let next = find_by_key(&rt.rt, &branch_next_key(THREAD_A, A));
    assert!(
        next.description
            .as_deref()
            .is_some_and(|description| description.contains("active turn")),
        "{:?}",
        next.description
    );
    let dispatched = std::cell::Cell::new(true);
    let dispatched_ref = &dispatched;
    rt.rt.update(|state, _tx| {
        dispatched_ref.set(state.select_sibling_branch(THREAD_A, B));
    });
    rt.click_key(&branch_next_key(THREAD_A, A));
    rt.settle();
    assert!(!dispatched.get());
    assert!(transport.revert_calls().is_empty());
    assert!(rt.rt.state.pending_reverts.is_empty());
    assert!(rt.rt.state.branch_error.is_none());
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&initial));
}

#[test]
fn active_stream_disables_and_refuses_branch_from_here_without_banner() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Branch from here active stream guard");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    transport.seed_snapshot(THREAD_A, initial.clone());

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial);
    let mut rt = TestRuntime::new(state, clock, false);
    let branch_key = branch_from_here_key(THREAD_A, A);
    assert!(has_key(&rt.rt, &branch_key));
    assert!(!find_by_key(&rt.rt, &branch_key).disabled);

    start_active_turn(&mut rt);
    assert!(rt.rt.state.is_selected_streaming());
    assert!(rt.rt.state.steer_target().is_some());
    let reason = rt
        .rt
        .state
        .branch_switch_blocked_reason(THREAD_A)
        .expect("active turn must block branch selection");
    assert!(reason.contains("active turn"), "{reason}");

    let branch = find_by_key(&rt.rt, &branch_key);
    assert!(branch.disabled, "{branch:?}");
    assert!(!branch.focusable, "{branch:?}");
    assert!(
        branch
            .description
            .as_deref()
            .is_some_and(|description| description.contains(reason)),
        "{branch:?}"
    );

    let accepted = std::cell::Cell::new(true);
    let accepted_ref = &accepted;
    rt.rt.update(|state, _tx| {
        accepted_ref.set(state.branch_from_turn(THREAD_A, A));
    });
    rt.click_key(&branch_key);
    rt.settle();
    assert!(
        !accepted.get(),
        "branch_from_turn must refuse an active turn"
    );
    assert_eq!(rt.rt.state.branch_parent, None);
    assert!(!has_key(&rt.rt, &branch_banner_key(Some(THREAD_A))));
    assert!(transport.open_calls().is_empty());
    assert!(transport.steer_calls().is_empty());
}

#[test]
fn branch_parent_refuses_steer_preserves_draft_and_cancel_restores_steer() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Branch parent active stream refusal");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    transport.seed_snapshot(THREAD_A, initial.clone());

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&branch_from_here_key(THREAD_A, A));
    let parent = ParentTurnId::turn(A);
    assert_eq!(rt.rt.state.branch_parent, Some(parent.clone()));

    // Simulate a stream starting while the branch banner is already selected (for example a
    // retry or follow-up submission that starts a turn without consuming the branch parent).
    start_active_turn(&mut rt);
    assert!(rt.rt.state.is_selected_streaming());
    assert_eq!(
        rt.rt.state.steer_target(),
        Some((THREAD_A.to_owned(), ACTIVE.to_owned()))
    );
    assert_eq!(rt.rt.state.branch_parent, Some(parent.clone()));
    let banner = branch_banner_key(Some(THREAD_A));
    assert!(has_key(&rt.rt, &banner));

    let draft = "Keep this branch draft while steering is refused";
    rt.rt.update(|state, _tx| {
        state.set_draft_text(draft.to_owned());
    });
    rt.settle();
    let next_submit_before = rt.rt.state.next_submit_id;
    let submitted = std::cell::Cell::new(true);
    let submitted_ref = &submitted;
    rt.rt.update(|state, _tx| {
        submitted_ref.set(state.submit_composer());
    });
    assert!(
        !submitted.get(),
        "selected branch parent must refuse steering"
    );
    assert!(rt.rt.state.steer_intents.is_empty());
    assert!(rt.rt.state.last_steer_intent.is_none());
    assert!(rt.rt.state.last_submit_intent.is_none());
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert_eq!(rt.rt.state.next_submit_id, next_submit_before);
    assert_eq!(rt.rt.state.branch_parent, Some(parent.clone()));
    assert_eq!(rt.rt.state.draft.text, draft);
    assert!(has_key(&rt.rt, &banner));
    rt.settle();
    assert!(transport.steer_calls().is_empty());
    assert!(rt.rt.state.steer_intents.is_empty());
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert_eq!(rt.rt.state.branch_parent, Some(parent));
    assert_eq!(rt.rt.state.draft.text, draft);
    assert!(has_key(&rt.rt, &banner));

    rt.click_visible_key(&branch_cancel_key(Some(THREAD_A)));
    assert_eq!(rt.rt.state.branch_parent, None);
    assert!(!has_key(&rt.rt, &banner));
    assert_eq!(rt.rt.state.draft.text, draft);

    let submitted = std::cell::Cell::new(false);
    let submitted_ref = &submitted;
    rt.rt.update(|state, _tx| {
        submitted_ref.set(state.submit_composer());
    });
    assert!(
        submitted.get(),
        "cancelling the branch parent must restore steering"
    );
    let steer = rt
        .rt
        .state
        .last_steer_intent
        .clone()
        .expect("steering intent after cancelling branch parent");
    assert_eq!(steer.thread_id, THREAD_A);
    assert_eq!(steer.expected_turn_id, ACTIVE);
    assert_eq!(steer.prompt, draft);
    assert!(rt.rt.state.last_submit_intent.is_none());
    assert_eq!(rt.rt.state.steer_intents.len(), 1);
    assert_eq!(rt.rt.state.branch_parent, None);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
}

#[test]
fn in_flight_revert_does_not_overwrite_new_selection_and_reopening_shows_server_active_path() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary_a, turns_a) = branch_tree(THREAD_A, "Branch in flight");
    let initial_a = snapshot_with_path(&summary_a, &turns_a, &[ROOT, A, A1]);
    let after_b = snapshot_with_path(&summary_a, &turns_a, &[ROOT, B, B1, D, D1]);
    let (summary_b, snapshot_b) = other_thread();
    transport.seed_snapshot(THREAD_A, initial_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    let gate = Gate::new();
    transport.push_revert(Some(gate.clone()), Ok(after_b.clone()));

    let (state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        initial_a,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&branch_next_key(THREAD_A, A));
    rt.wait_until("revert request in flight", |state| {
        !state.pending_reverts.is_empty()
    });

    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD_B);
    });
    rt.wait_until("thread B snapshot loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.selected_snapshot.as_ref() == Some(&snapshot_b)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    let text_b = all_text(&rt.rt);
    assert!(
        text_b.contains("Other thread answer stays selected during branch replies."),
        "{text_b}"
    );
    assert_eq!(rt.rt.state.pending_reverts.len(), 1);

    gate.open();
    rt.wait_until("gated revert reply applied", |state| {
        state.pending_reverts.is_empty()
    });
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_B));
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&snapshot_b),
        "late branch reply must not overwrite the newly selected thread"
    );
    let text_b = all_text(&rt.rt);
    assert!(
        text_b.contains("Other thread answer stays selected during branch replies."),
        "{text_b}"
    );
    assert!(
        !text_b.contains("Branch D latest leaf answer reached from B."),
        "{text_b}"
    );
    let updated_a = rt
        .rt
        .state
        .threads
        .as_ref()
        .and_then(|threads| threads.iter().find(|thread| thread.id == THREAD_A))
        .expect("thread A summary");
    assert_eq!(updated_a.active_leaf_turn_id.as_deref(), Some(D1));
    assert_eq!(transport.revert_calls().len(), 1);

    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD_A);
    });
    rt.wait_until("reopened thread A shows server active path", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_A)
            && state.selected_snapshot.as_ref() == Some(&after_b)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    let text_a = all_text(&rt.rt);
    assert!(
        text_a.contains("Branch D latest leaf answer reached from B."),
        "{text_a}"
    );
    assert!(
        !text_a.contains("Branch A leaf answer on the initial path."),
        "{text_a}"
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(THREAD_A, D))
            .text
            .as_deref(),
        Some("2 / 2")
    );
    assert_eq!(transport.revert_calls().len(), 1);
}

#[test]
fn same_origin_reconnect_blocks_in_flight_revert_and_reconciles_after_return() {
    let _guard = lock_branch_test();
    let transport = Arc::new(BranchTransport::new());
    let (summary, turns) = branch_tree(THREAD_A, "Branch revert reconnect");
    let initial = snapshot_with_path(&summary, &turns, &[ROOT, A, A1]);
    let after_b = snapshot_with_path(&summary, &turns, &[ROOT, B, B1, D, D1]);
    transport.seed_snapshot(THREAD_A, initial.clone());
    let write_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_revert(Some(write_gate.clone()), Ok(after_b.clone()));
    transport.push_snapshot(None, Ok(initial.clone()));
    transport.push_snapshot(Some(reconcile_gate.clone()), Ok(after_b.clone()));

    let (state, clock) = base_state(transport.clone(), vec![summary], THREAD_A, initial.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&branch_next_key(THREAD_A, A));
    rt.wait_until("revert write gated and in flight", |state| {
        state.pending_reverts.len() == 1 && transport.revert_calls().len() == 1
    });
    let scope = rt.rt.state.draft_key();
    let revert_request = *rt
        .rt
        .state
        .pending_reverts
        .keys()
        .next()
        .expect("in-flight revert request");

    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.wait_until(
        "same-origin reconnect converts in-flight revert to protected recovery",
        |state| {
            state.pending_reverts.is_empty()
                && state.reconcile_blocked_scopes.contains(&scope)
                && state.retiring_writes.get(&scope) == Some(&revert_request)
                && state.send_errors.get(&scope).is_some_and(|diagnostic| {
                    diagnostic.message.contains("request outcome was known")
                })
                && state.snapshot_status == LoadState::Ready
                && transport.snapshot_calls().len() == 1
        },
    );
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&initial));
    assert!(!rt.rt.state.retry_reconciliation_for_selected());

    write_gate.open();
    rt.wait_until("fresh revert reconciliation snapshot dispatched", |state| {
        transport.snapshot_calls().len() == 2
            && state.pending_reconciliations.len() == 1
            && !state.retiring_writes.contains_key(&scope)
    });
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&initial),
        "old-generation revert reply must not be applied"
    );
    assert!(rt.rt.state.reconcile_blocked_scopes.contains(&scope));

    reconcile_gate.open();
    rt.wait_until("revert reconciled from server snapshot", |state| {
        state.pending_reconciliations.is_empty()
            && !state.reconcile_blocked_scopes.contains(&scope)
            && state.selected_snapshot.as_ref() == Some(&after_b)
    });
    assert_eq!(transport.revert_calls().len(), 1);
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branch D latest leaf answer reached from B."),
        "{text}"
    );
    assert!(
        !text.contains("Branch A leaf answer on the initial path."),
        "{text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(THREAD_A, D))
            .text
            .as_deref(),
        Some("2 / 2")
    );
}

fn snapshot_json(thread_id: &str, title: &str) -> String {
    format!(
        r#"{{"thread":{{"id":"{thread_id}","userId":"local","projectId":null,"title":"{title}","memoryMode":"full","activeLeafTurnId":null,"createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:00.000Z"}},"turns":[],"activePathTurnIds":[]}}"#
    )
}

#[test]
fn client_wire_parent_forms_distinguish_explicit_root_from_omitted_parent() {
    let _guard = lock_branch_test();
    let server = TestServer::start_with(vec![
        TestResponse::streaming(200, "text/event-stream", |writer| {
            let _ = writer.finish();
        }),
        TestResponse::streaming(200, "text/event-stream", |writer| {
            let _ = writer.finish();
        }),
        TestResponse::streaming(200, "text/event-stream", |writer| {
            let _ = writer.finish();
        }),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    for parent in [
        ParentTurnId::Omitted,
        ParentTurnId::Root,
        ParentTurnId::turn("turn-parent-explicit"),
    ] {
        let request = StartTurnRequest {
            input: "Branch wire check".to_owned(),
            parent_turn_id: parent,
            client_message_id: None,
            model_id: None,
            read_only_memory: None,
            flags: None,
            attachment_ids: None,
        };
        let stream = client
            .open_turn("thread-http", &request)
            .expect("accepted stream headers");
        drop(stream);
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    for request in &requests {
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/api/threads/thread-http/turns");
    }
    assert_eq!(requests[0].body_text(), r#"{"input":"Branch wire check"}"#);
    assert_eq!(
        requests[1].body_text(),
        r#"{"input":"Branch wire check","parentTurnId":null}"#
    );
    assert_eq!(
        requests[2].body_text(),
        r#"{"input":"Branch wire check","parentTurnId":"turn-parent-explicit"}"#
    );
}

#[test]
fn client_revert_posts_to_turn_id_and_decodes_returned_snapshot() {
    let _guard = lock_branch_test();
    let body = snapshot_json("thread-http", "Revert HTTP");
    let server = TestServer::start(vec![
        CannedResponse::json(200, body.clone()),
        CannedResponse::json(200, body),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let first = client
        .revert_thread(
            "thread-http",
            &RevertThreadRequest {
                to_turn_id: Some("turn-leaf".to_owned()),
            },
        )
        .expect("decode revert snapshot");
    assert_eq!(first.thread.id, "thread-http");
    assert_eq!(first.thread.title, "Revert HTTP");
    assert!(first.turns.is_empty());

    let empty = client
        .revert_thread("thread-http", &RevertThreadRequest { to_turn_id: None })
        .expect("decode explicit root revert null");
    assert_eq!(empty.thread.id, "thread-http");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thread-http/revert");
    assert_eq!(requests[0].body_text(), r#"{"toTurnId":"turn-leaf"}"#);
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/threads/thread-http/revert");
    assert_eq!(requests[1].body_text(), r#"{"toTurnId":null}"#);

    let invalid = client
        .revert_thread(
            "thread-http",
            &RevertThreadRequest {
                to_turn_id: Some(String::new()),
            },
        )
        .expect_err("empty toTurnId is rejected");
    assert!(matches!(
        invalid,
        ClientError::InvalidRequest {
            parameter: "toTurnId",
            ..
        }
    ));
    assert_eq!(server.request_count(), 2);
}

#[test]
fn branches_scene_is_registered_deterministic_isolated_and_renders_controls_and_banner() {
    let _guard = lock_branch_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "branches"),
        "branches scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "branches"),
        "branches scene must be registered in scenes::SCENES"
    );

    let render_scene = || {
        let transport = Arc::new(BranchTransport::new());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::branches(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        assert!(state.selected_snapshot.is_some());
        assert_eq!(
            state.branch_parent,
            Some(ParentTurnId::turn("turn-branches-a"))
        );
        let mut rt = TestRuntime::new(state, clock, false);
        for _ in 0..6 {
            rt.pump();
        }
        rt.settle();
        assert!(transport.open_calls().is_empty());
        assert!(transport.revert_calls().is_empty());
        assert!(transport.snapshot_calls().is_empty());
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
    viewport_has_no_overflow(&rt.rt, "branches scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &branch_group_key("thread-branches", "turn-branches-a")
        )
        .label
        .as_deref(),
        Some("Branch 1 of 2")
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &branch_counter_key("thread-branches", "turn-branches-a")
        )
        .text
        .as_deref(),
        Some("1 / 2")
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &branch_counter_key("thread-branches", "turn-branches-a1")
        )
        .text
        .as_deref(),
        Some("1 / 2")
    );
    assert!(!has_key(
        &rt.rt,
        &branch_group_key("thread-branches", "turn-branches-root")
    ));
    assert!(has_key(
        &rt.rt,
        &branch_from_here_key("thread-branches", "turn-branches-root")
    ));
    assert!(has_key(
        &rt.rt,
        &branch_from_here_key("thread-branches", "turn-branches-a")
    ));
    assert!(has_key(
        &rt.rt,
        &branch_from_here_key("thread-branches", "turn-branches-a1")
    ));
    let banner_key = branch_banner_key(Some("thread-branches"));
    assert!(has_key(&rt.rt, &banner_key));
    assert_eq!(
        find_by_key(&rt.rt, &banner_key).label.as_deref(),
        Some("Branch parent selected")
    );
    assert!(has_key(&rt.rt, &branch_cancel_key(Some("thread-branches"))));
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Branching from turn turn-branches-a."),
        "{text}"
    );
    assert!(text.contains("Cancel branching"), "{text}");
    assert!(
        text.contains("First sibling leaf answer is on the server's active path."),
        "{text}"
    );
    assert!(
        text.contains("Root answer before the conversation splits into sibling branches."),
        "{text}"
    );

    let (_second_rt, second_keys, second_texts) = render_scene();
    assert_eq!(
        keys, second_keys,
        "branches scene keys must be deterministic"
    );
    assert_eq!(
        texts, second_texts,
        "branches scene text must be deterministic"
    );
}
