use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, ForkThreadRequest, InterruptTurnRequest, ModelCatalog,
    ResolveToolApprovalRequest, RevertThreadRequest, StartTurnRequest, SteerTurnRequest,
    ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TokenUsage, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ComparisonOutcome, ComparisonPhase, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState,
    SceneMode,
};
use anvil_desktop::views::answer::compare_key;
use anvil_desktop::views::dialogs::compare::{
    COMPARE_ADOPT_CANDIDATE_KEY, COMPARE_ADOPT_UNAVAILABLE_KEY, COMPARE_BRANCH_STATE_KEY,
    COMPARE_CANDIDATE_BRANCH_KEY, COMPARE_CANDIDATE_KEY, COMPARE_CANDIDATE_MODEL_KEY,
    COMPARE_CANDIDATE_USAGE_KEY, COMPARE_CLOSE_KEY, COMPARE_DIALOG_KEY, COMPARE_ERROR_KEY,
    COMPARE_KEEP_ORIGINAL_KEY, COMPARE_ORIGINAL_BRANCH_KEY, COMPARE_ORIGINAL_KEY,
    COMPARE_ORIGINAL_MODEL_KEY, COMPARE_ORIGINAL_USAGE_KEY, COMPARE_RESULT_HEADING_KEY,
    COMPARE_RESULT_KEY, COMPARE_RETRY_RESTORE_KEY, COMPARE_RUN_KEY, COMPARE_STATUS_KEY,
    COMPARE_TITLE_KEY,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::worker::{
    BackendMsg, BackendPayload, DEFAULT_SERVER_URL, FakeClock, RuntimeState, StreamPacket,
    Transport, TurnStream,
};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

const ORIGINAL_MODEL: &str = "opencode-go/deepseek-v4.1-flash";
const CANDIDATE_MODEL: &str = "opencode-go/glm-5";
const RESOLVED_MODEL: &str = "github-copilot/gpt-5.1";
const THREAD: &str = "thread-adopt";
const ORIGINAL_TURN: &str = "turn-adopt-original";
const CANDIDATE_TURN: &str = "turn-adopt-candidate";
const THREAD_OTHER: &str = "thread-adopt-other";
const OTHER_TURN: &str = "turn-adopt-other-root";
const PROMPT: &str = "Compare bun:sqlite WAL behavior with a reviewed candidate.";

fn lock_adopt_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn profile(id: &str, provider: &str) -> ModelProfile {
    ModelProfile {
        id: id.to_owned(),
        provider: provider.to_owned(),
        tier: Some(ModelTier::Balanced),
        context_window: 128_000,
        effective_context_budget: 96_000,
        capabilities: ModelCapabilities {
            native_reasoning: true,
            strict_json_schema: false,
            parallel_tool_calls: false,
            vision: false,
        },
        calibration: ModelCalibration {
            verbosity_bias: VerbosityBias::Balanced,
            needs_explicit_outline_on_deep: false,
            needs_critic_on_deep: false,
            recommended_temperature: 0.2,
            max_tool_schema_depth: 0,
            helper_max_output_tokens: None,
        },
    }
}

fn catalog() -> ModelCatalog {
    ModelCatalog {
        default_model_id: ORIGINAL_MODEL.to_owned(),
        models: vec![
            profile(ORIGINAL_MODEL, "opencode-go"),
            profile(CANDIDATE_MODEL, "opencode-go"),
            profile(RESOLVED_MODEL, "github-copilot"),
        ],
        skills: Vec::new(),
        quota: None,
    }
}

fn thread_summary(id: &str, title: &str, active_leaf_turn_id: Option<&str>) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-18T10:00:00.000Z".to_owned(),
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
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn turn_record(
    thread_id: &str,
    turn_id: &str,
    parent_turn_id: Option<&str>,
    id: &str,
    prompt: &str,
    answer: &str,
) -> TurnRecord {
    TurnRecord {
        id: id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: parent_turn_id.map(str::to_owned),
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: ORIGINAL_MODEL.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:05.000Z".to_owned()),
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

fn original_turn() -> TurnRecord {
    let mut turn = turn_record(
        THREAD,
        ORIGINAL_TURN,
        None,
        ORIGINAL_TURN,
        PROMPT,
        "Original branch answer stays available.",
    );
    turn.usage = Some(TokenUsage {
        input_tokens: 600,
        output_tokens: 120,
        reasoning_tokens: None,
        cached_input_tokens: None,
        total_tokens: 720,
        cost_usd: None,
    });
    turn
}

fn candidate_turn(status: TurnStatus) -> TurnRecord {
    let mut turn = turn_record(
        THREAD,
        CANDIDATE_TURN,
        None,
        CANDIDATE_TURN,
        PROMPT,
        "Candidate branch answer from the completed comparison.",
    );
    turn.status = status;
    turn.model_id = RESOLVED_MODEL.to_owned();
    turn.client_message_id = "desktop-candidate".to_owned();
    turn.usage = Some(TokenUsage {
        input_tokens: 1234,
        output_tokens: 567,
        reasoning_tokens: Some(89),
        cached_input_tokens: None,
        total_tokens: 1801,
        cost_usd: None,
    });
    turn
}

fn original_fixture() -> ThreadSnapshot {
    let thread = thread_summary(THREAD, "Adopt comparison result", Some(ORIGINAL_TURN));
    ThreadSnapshot {
        thread,
        turns: vec![original_turn()],
        active_path_turn_ids: vec![ORIGINAL_TURN.to_owned()],
    }
}

fn snapshot_with_candidate(status: TurnStatus, candidate_active: bool) -> ThreadSnapshot {
    let mut snapshot = original_fixture();
    snapshot.turns.push(candidate_turn(status));
    snapshot.thread.active_leaf_turn_id = Some(
        if candidate_active {
            CANDIDATE_TURN
        } else {
            ORIGINAL_TURN
        }
        .to_owned(),
    );
    snapshot.active_path_turn_ids = vec![
        if candidate_active {
            CANDIDATE_TURN
        } else {
            ORIGINAL_TURN
        }
        .to_owned(),
    ];
    snapshot
}

fn other_fixture() -> ThreadSnapshot {
    let thread = thread_summary(THREAD_OTHER, "Other conversation", Some(OTHER_TURN));
    let turn = turn_record(
        THREAD_OTHER,
        OTHER_TURN,
        None,
        OTHER_TURN,
        "Other prompt.",
        "Other conversation answer remains selected.",
    );
    ThreadSnapshot {
        thread,
        turns: vec![turn],
        active_path_turn_ids: vec![OTHER_TURN.to_owned()],
    }
}

struct GateInner {
    started: bool,
    released: bool,
}

struct Gate {
    inner: Mutex<GateInner>,
    changed: Condvar,
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(GateInner {
                started: false,
                released: false,
            }),
            changed: Condvar::new(),
        })
    }

    fn wait_until_released(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.started = true;
        self.changed.notify_all();
        while !inner.released {
            inner = self
                .changed
                .wait(inner)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    fn wait_started(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        while !inner.started {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .changed
                .wait_timeout(inner, deadline - now)
                .unwrap_or_else(|error| error.into_inner());
            inner = guard;
        }
        true
    }

    fn release(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.released = true;
        self.changed.notify_all();
    }
}

struct ChannelReader {
    receiver: Receiver<Vec<u8>>,
    buffer: Vec<u8>,
    position: usize,
}

impl ChannelReader {
    fn new(receiver: Receiver<Vec<u8>>) -> Self {
        Self {
            receiver,
            buffer: Vec::new(),
            position: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            if self.position < self.buffer.len() {
                let available = self.buffer.len() - self.position;
                let count = available.min(out.len());
                out[..count].copy_from_slice(&self.buffer[self.position..self.position + count]);
                self.position += count;
                if self.position == self.buffer.len() {
                    self.buffer.clear();
                    self.position = 0;
                }
                return Ok(count);
            }
            match self.receiver.recv() {
                Ok(chunk) => {
                    self.buffer = chunk;
                    self.position = 0;
                }
                Err(_) => return Ok(0),
            }
        }
    }
}

struct RevertStep {
    gate: Option<Arc<Gate>>,
    result: Result<ThreadSnapshot, &'static str>,
}

#[derive(Default)]
struct AdoptTransportState {
    threads: Vec<ThreadSummary>,
    snapshots: HashMap<String, ThreadSnapshot>,
    open_calls: Vec<(String, StartTurnRequest)>,
    open_steps: VecDeque<Option<Receiver<Vec<u8>>>>,
    snapshot_calls: Vec<String>,
    revert_calls: Vec<(String, RevertThreadRequest)>,
    revert_steps: VecDeque<RevertStep>,
    interrupt_calls: Vec<(String, InterruptTurnRequest)>,
    health_calls: usize,
    catalog_calls: usize,
    projects_calls: usize,
    threads_calls: usize,
}

#[derive(Clone, Default)]
struct AdoptTransport {
    state: Arc<Mutex<AdoptTransportState>>,
}

impl std::fmt::Debug for AdoptTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("AdoptTransport")
            .field("open_calls", &state.open_calls.len())
            .field("revert_calls", &state.revert_calls.len())
            .field("interrupt_calls", &state.interrupt_calls.len())
            .finish()
    }
}

impl AdoptTransport {
    fn new(snapshots: Vec<ThreadSnapshot>) -> Self {
        let mut state = AdoptTransportState::default();
        for snapshot in snapshots {
            state.threads.push(snapshot.thread.clone());
            state.snapshots.insert(snapshot.thread.id.clone(), snapshot);
        }
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    fn seed_snapshot(&self, snapshot: ThreadSnapshot) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let existing_thread = state
            .threads
            .iter_mut()
            .find(|thread| thread.id == snapshot.thread.id);
        match existing_thread {
            Some(thread) => *thread = snapshot.thread.clone(),
            None => state.threads.push(snapshot.thread.clone()),
        }
        state.snapshots.insert(snapshot.thread.id.clone(), snapshot);
    }

    fn push_open(&self, receiver: Receiver<Vec<u8>>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_steps
            .push_back(Some(receiver));
    }

    fn push_revert(&self, gate: Option<Arc<Gate>>, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .revert_steps
            .push_back(RevertStep { gate, result });
    }

    fn open_calls(&self) -> Vec<(String, StartTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_calls
            .clone()
    }

    fn revert_calls(&self) -> Vec<(String, RevertThreadRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .revert_calls
            .clone()
    }

    fn interrupt_calls(&self) -> Vec<(String, InterruptTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .interrupt_calls
            .clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }

    fn total_calls(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.health_calls
            + state.catalog_calls
            + state.projects_calls
            + state.threads_calls
            + state.open_calls.len()
            + state.snapshot_calls.len()
            + state.revert_calls.len()
            + state.interrupt_calls.len()
    }
}

fn unsupported(parameter: &'static str) -> ClientError {
    ClientError::InvalidRequest {
        parameter,
        reason: "unexpected adopt-result test transport call",
    }
}

impl Transport for AdoptTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .health_calls += 1;
        Ok(Health {
            ok: true,
            version: "adopt-test".to_owned(),
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .catalog_calls += 1;
        Ok(catalog())
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .projects_calls += 1;
        Ok(vec![Project {
            id: "project-1".to_owned(),
            user_id: "local".to_owned(),
            name: "Anvil".to_owned(),
            description: "Adopt result test project".to_owned(),
            custom_instructions: String::new(),
            created_at: "2026-12-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
        }])
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.threads_calls += 1;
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
        let receiver =
            {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state
                    .open_calls
                    .push((thread_id.to_owned(), request.clone()));
                state.open_steps.pop_front().flatten().ok_or_else(|| {
                    ClientError::InvalidRequest {
                        parameter: "open_turn",
                        reason: "no scripted open stream",
                    }
                })?
            };
        Ok(TurnStream::new(ChannelReader::new(receiver)))
    }

    fn open_steer(
        &self,
        _thread_id: &str,
        _request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        Err(unsupported("open_steer"))
    }

    fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .interrupt_calls
            .push((thread_id.to_owned(), request.clone()));
        Ok(true)
    }

    fn resolve_tool_approval(
        &self,
        _thread_id: &str,
        _approval_id: &str,
        _request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        Err(unsupported("resolve_tool_approval"))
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
            state.revert_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("revert_thread"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        match step.result {
            Ok(snapshot) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if let Some(thread) = state
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                {
                    *thread = snapshot.thread.clone();
                }
                state
                    .snapshots
                    .insert(thread_id.to_owned(), snapshot.clone());
                Ok(snapshot)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "revert_thread",
                reason,
            }),
        }
    }

    fn fork_thread(
        &self,
        _thread_id: &str,
        _request: &ForkThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        Err(unsupported("fork_thread"))
    }
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>, dark: bool) -> Self {
        Self::with_size(state, clock, dark, DEFAULT_WINDOW_SIZE)
    }

    fn with_size(state: AppState, clock: Arc<FakeClock>, dark: bool, size: (f32, f32)) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(size, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let mut runtime = Self {
            rt,
            clock,
            time: 1.0 / 60.0,
        };
        runtime.frame_at_current();
        runtime
    }

    fn frame_at_current(&mut self) {
        self.clock.set(self.time);
        self.rt.frame(self.time);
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

    fn advance(&mut self, seconds: f64) {
        self.time += seconds;
        self.clock.set(self.time);
        self.rt.frame(self.time);
        self.rt.settle_all();
        self.rt.frame(self.time);
    }

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.time += 1.0 / 600.0;
            self.clock.set(self.time);
            self.rt.frame(self.time);
            if predicate(&self.rt.state) {
                self.rt.settle_all();
                self.frame_at_current();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; comparison_open={} phase={:?} outcome={:?} request={:?} error={:?} active_streams={} pending_reverts={} pending={} live={} active_requests={} stream_regs={} snapshot_calls={:?}",
                    self.rt.state.comparison.open,
                    self.rt.state.comparison.phase,
                    self.rt.state.comparison.outcome,
                    self.rt.state.comparison.request_id,
                    self.rt.state.comparison.error,
                    self.rt.state.active_streams.len(),
                    self.rt.state.pending_comparison_reverts.len(),
                    self.rt.state.turn_state.pending_turn(THREAD).is_some(),
                    self.rt.state.turn_state.turn(THREAD).is_some(),
                    self.rt.state.runtime.active_request_count(),
                    self.rt.state.runtime.stream_registration_count(),
                    self.rt.state.pending_requests.len(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn click_key(&mut self, key: &str) {
        let element = find_by_key(&self.rt, key);
        assert!(
            !element.disabled,
            "{key} must be enabled to click, description={:?}",
            element.description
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

    fn press_key(&mut self, key: Key) {
        self.rt.key(KeyEvent {
            key: key.clone(),
            mods: Mods::default(),
        });
        self.rt.key_up(KeyEvent {
            key,
            mods: Mods::default(),
        });
        self.pump();
        self.settle();
    }

    fn focus_in(&mut self, scope: &str, key: &str) {
        let scope = scope.to_owned();
        let key = key.to_owned();
        self.rt
            .update(move |_state, tx| tx.focus_in(scope, key, true));
        self.pump();
        self.settle();
    }
}

fn base_state(
    transport: Arc<AdoptTransport>,
    snapshots: Vec<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic adopt transport");
    let selected = snapshots.first().expect("at least one snapshot").clone();
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(catalog());
    state.catalog_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(ORIGINAL_MODEL.to_owned()));
    state.selection_seq = 1;
    state.projects = Some(vec![Project {
        id: "project-1".to_owned(),
        user_id: "local".to_owned(),
        name: "Anvil".to_owned(),
        description: "Adopt result test project".to_owned(),
        custom_instructions: String::new(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }]);
    state.projects_status = LoadState::Ready;
    state.threads = Some(
        snapshots
            .iter()
            .map(|snapshot| snapshot.thread.clone())
            .collect(),
    );
    state.threads_status = LoadState::Ready;
    state.selected_project_id = Some("project-1".to_owned());
    state.selected_thread_id = Some(selected.thread.id.clone());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(selected);
    state.snapshot_status = LoadState::Ready;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = true;
    (state, clock)
}

fn find_by_key<S: 'static>(rt: &Runtime<S>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn has_key<S: 'static>(rt: &Runtime<S>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

fn focused_element(rt: &Runtime<AppState>) -> Option<rune::ElementInfo> {
    rt.elements().into_iter().find(|element| element.focused)
}

fn subtree_text<S: 'static>(rt: &Runtime<S>, key: &str) -> String {
    let root = find_by_key(rt, key);
    let prefix = format!("{}/", root.path);
    rt.elements()
        .into_iter()
        .filter(|element| element.path == root.path || element.path.starts_with(&prefix))
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn viewport_has_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
}

fn ev_started(thread_id: &str, turn_id: &str, client_message_id: &str) -> String {
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"{client_message_id}","resolvedModelId":"{RESOLVED_MODEL}","escalatedFromModelId":"{CANDIDATE_MODEL}","route":{{"taskType":"quick_fact","effort":"grounded","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}}}"#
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

fn ev_completed(thread_id: &str, turn_id: &str, status: &str) -> String {
    format!(
        r#"{{"type":"turn/completed","threadId":"{thread_id}","turnId":"{turn_id}","status":"{status}"}}"#
    )
}

fn sse_chunk(events: &[String]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for event in events {
        bytes.extend_from_slice(b"data: ");
        bytes.extend_from_slice(event.as_bytes());
        bytes.extend_from_slice(b"\n\n");
    }
    bytes
}

fn stream_channel() -> (Sender<Vec<u8>>, Receiver<Vec<u8>>) {
    mpsc::channel()
}

fn decode_event(
    thread_id: &str,
    turn_id: &str,
    event_json: &str,
) -> anvil_client::protocol::events::TurnEvent {
    let completed = ev_completed(thread_id, turn_id, "completed");
    let payload = format!("data: {event_json}\n\ndata: {completed}\n\n");
    let mut decoded = Vec::new();
    anvil_client::read_events(payload.as_bytes(), |event| decoded.push(event))
        .expect("adopt test fixture event must parse");
    decoded.into_iter().next().expect("one decoded event")
}

fn complete_candidate_to_snapshot(
    rt: &mut TestRuntime,
    transport: &AdoptTransport,
    sender: &Sender<Vec<u8>>,
    client_message_id: &str,
    turn_status: TurnStatus,
    saved_status: TurnStatus,
    candidate_active_snapshot: bool,
) {
    let status = match turn_status {
        TurnStatus::Completed => "completed",
        TurnStatus::Interrupted => "interrupted",
        TurnStatus::Failed => "failed",
        TurnStatus::Running => "running",
    };
    sender
        .send(sse_chunk(&[
            ev_started(THREAD, CANDIDATE_TURN, client_message_id),
            ev_item_started(THREAD, CANDIDATE_TURN, "itm-adopt-candidate"),
            ev_delta(
                THREAD,
                CANDIDATE_TURN,
                "itm-adopt-candidate",
                "Candidate branch answer from the completed comparison.",
            ),
        ]))
        .expect("send candidate started events");
    rt.wait_until("candidate turn bound", |state| {
        state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
            && state
                .turn_state
                .turn(THREAD)
                .is_some_and(|live| live.turn_id == CANDIDATE_TURN)
    });
    transport.seed_snapshot(snapshot_with_candidate(
        saved_status,
        candidate_active_snapshot,
    ));
    sender
        .send(sse_chunk(&[ev_completed(THREAD, CANDIDATE_TURN, status)]))
        .expect("send candidate completion");
}

fn wait_for_restored(rt: &mut TestRuntime, expected_active: &str) {
    rt.wait_until("comparison branch result settled", |state| {
        state.comparison.outcome == ComparisonOutcome::Restored
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(expected_active)
            })
    });
}

#[test]
fn keep_original_restores_prior_leaf_preserves_both_branches_and_reopen_confirms() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![
        original_fixture(),
        other_fixture(),
    ]));
    let restored = snapshot_with_candidate(TurnStatus::Completed, false);
    transport.push_revert(None, Ok(restored.clone()));
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture(), other_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD).is_some()
    });
    let calls = transport.open_calls();
    let client_message_id = calls[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    sender
        .send(sse_chunk(&[
            ev_started(THREAD, CANDIDATE_TURN, &client_message_id),
            ev_item_started(THREAD, CANDIDATE_TURN, "itm-adopt-candidate"),
            ev_delta(
                THREAD,
                CANDIDATE_TURN,
                "itm-adopt-candidate",
                "Candidate branch answer from the completed comparison.",
            ),
        ]))
        .expect("send started events");
    rt.wait_until("candidate turn bound", |state| {
        state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
    });
    transport.seed_snapshot(snapshot_with_candidate(TurnStatus::Completed, true));
    sender
        .send(sse_chunk(&[ev_completed(
            THREAD,
            CANDIDATE_TURN,
            "completed",
        )]))
        .expect("send completion");
    wait_for_restored(&mut rt, ORIGINAL_TURN);
    rt.advance(1.0);
    rt.settle();

    let revert_calls = transport.revert_calls();
    assert_eq!(revert_calls.len(), 1, "automatic restore must revert once");
    assert_eq!(revert_calls[0].0, THREAD);
    assert_eq!(
        revert_calls[0].1.to_turn_id.as_deref(),
        Some(ORIGINAL_TURN),
        "automatic restore must target the prior active leaf, not delete the candidate"
    );
    let snapshot = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("restored snapshot");
    assert_eq!(
        snapshot.thread.active_leaf_turn_id.as_deref(),
        Some(ORIGINAL_TURN)
    );
    assert_eq!(
        snapshot.active_path_turn_ids,
        vec![ORIGINAL_TURN.to_owned()]
    );
    assert!(snapshot.turns.iter().any(|turn| turn.id == ORIGINAL_TURN));
    assert!(
        snapshot
            .turns
            .iter()
            .any(|turn| turn.id == CANDIDATE_TURN && turn.status == TurnStatus::Completed),
        "candidate branch must remain in saved snapshot turns"
    );
    assert_eq!(rt.rt.state.comparison.outcome, ComparisonOutcome::Restored);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Original branch active; candidate branch preserved.")
    );
    let keep = find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY);
    assert!(
        keep.disabled,
        "Keep original must be a no-op when already restored"
    );
    assert_eq!(
        keep.description.as_deref(),
        Some("Original branch is already active")
    );
    assert!(
        !rt.rt.state.keep_comparison_original(),
        "explicit Keep original after automatic restore must not send another revert"
    );
    assert_eq!(transport.revert_calls().len(), 1);
    let result_text = subtree_text(&rt.rt, COMPARE_RESULT_KEY);
    assert!(result_text.contains("Original branch · Active"));
    assert!(result_text.contains("Candidate branch · Preserved · Completed"));
    assert!(result_text.contains("Model: github-copilot/gpt-5.1"));
    assert!(
        subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY)
            .contains("Candidate branch answer from the completed comparison.")
    );
    assert!(
        subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY)
            .contains("Original branch answer stays available.")
    );

    // Close, reopen from another conversation and confirm the chosen original path and candidate
    // branch availability from the saved server snapshot.
    rt.click_key(COMPARE_CLOSE_KEY);
    assert!(!rt.rt.state.comparison.open);
    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD_OTHER);
    });
    rt.wait_until("other thread snapshot loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_OTHER)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD_OTHER)
            && state.pending_requests.is_empty()
    });
    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD);
    });
    rt.wait_until("reopened thread snapshot loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD)
            && state.pending_requests.is_empty()
    });
    let reopened = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("reopened snapshot");
    assert_eq!(
        reopened.thread.active_leaf_turn_id.as_deref(),
        Some(ORIGINAL_TURN),
        "reopen must show the restored original active leaf"
    );
    assert_eq!(
        reopened.active_path_turn_ids,
        vec![ORIGINAL_TURN.to_owned()]
    );
    assert!(reopened.turns.iter().any(|turn| turn.id == CANDIDATE_TURN));
    assert!(reopened.turns.iter().any(|turn| turn.id == ORIGINAL_TURN));
    assert!(
        transport
            .snapshot_calls()
            .iter()
            .filter(|thread| *thread == THREAD)
            .count()
            >= 2,
        "reopen/reload must fetch the saved snapshot"
    );
    assert_eq!(transport.revert_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 1);
    viewport_has_no_overflow(&rt.rt, "restored comparison result");
}

#[test]
fn adopt_successful_candidate_reverts_to_candidate_and_keeps_original_branch() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![
        original_fixture(),
        other_fixture(),
    ]));
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Completed, false)),
    );
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Completed, true)),
    );
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture(), other_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    complete_candidate_to_snapshot(
        &mut rt,
        &transport,
        &sender,
        &client_message_id,
        TurnStatus::Completed,
        TurnStatus::Completed,
        true,
    );
    wait_for_restored(&mut rt, ORIGINAL_TURN);
    rt.advance(1.0);
    rt.settle();
    assert_eq!(transport.revert_calls().len(), 1);

    // Explicit Adopt candidate must issue a revert targeting the candidate turn id.
    let adopt = find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY);
    assert!(
        !adopt.disabled,
        "completed candidate must be adoptable: {:?}",
        adopt.description
    );
    rt.click_key(COMPARE_ADOPT_CANDIDATE_KEY);
    rt.wait_until("candidate adopted", |state| {
        state.comparison.outcome == ComparisonOutcome::Adopted
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(CANDIDATE_TURN)
            })
    });
    rt.advance(1.0);
    rt.settle();
    let calls = transport.revert_calls();
    assert_eq!(calls.len(), 2, "adopt must issue one revert after restore");
    assert_eq!(calls[1].0, THREAD);
    assert_eq!(
        calls[1].1.to_turn_id.as_deref(),
        Some(CANDIDATE_TURN),
        "Adopt candidate must revert to the candidate turn id"
    );
    let snapshot = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("adopted snapshot");
    assert_eq!(
        snapshot.thread.active_leaf_turn_id.as_deref(),
        Some(CANDIDATE_TURN)
    );
    assert_eq!(
        snapshot.active_path_turn_ids,
        vec![CANDIDATE_TURN.to_owned()]
    );
    assert!(snapshot.turns.iter().any(|turn| turn.id == ORIGINAL_TURN));
    assert!(snapshot.turns.iter().any(|turn| turn.id == CANDIDATE_TURN));
    assert_eq!(rt.rt.state.comparison.outcome, ComparisonOutcome::Adopted);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Candidate branch active; original branch preserved.")
    );
    let adopt_after = find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY);
    assert!(adopt_after.disabled);
    assert_eq!(
        adopt_after.description.as_deref(),
        Some("Candidate branch is already active")
    );
    let result_text = subtree_text(&rt.rt, COMPARE_RESULT_KEY);
    assert!(result_text.contains("Original branch · Preserved"));
    assert!(result_text.contains("Candidate branch · Active"));
    assert!(
        result_text
            .contains("Original branch · Preserved · Model: opencode-go/deepseek-v4.1-flash")
    );
    assert!(
        result_text
            .contains("Candidate branch · Active · Completed · Model: github-copilot/gpt-5.1")
    );
    assert!(
        subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY)
            .contains("Original branch answer stays available.")
    );
    assert!(
        subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY)
            .contains("Candidate branch answer from the completed comparison.")
    );
    assert!(
        !rt.rt.state.adopt_comparison_candidate(),
        "duplicate adopt must be a no-op"
    );
    assert_eq!(transport.revert_calls().len(), 2);

    // Reopen after switching away; the chosen candidate path and both branches are confirmed.
    rt.click_key(COMPARE_CLOSE_KEY);
    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD_OTHER);
    });
    rt.wait_until("other thread loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_OTHER)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD_OTHER)
            && state.pending_requests.is_empty()
    });
    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD);
    });
    rt.wait_until("adopted thread reopened", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD)
            && state.pending_requests.is_empty()
    });
    let reopened = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("reopened snapshot");
    assert_eq!(
        reopened.thread.active_leaf_turn_id.as_deref(),
        Some(CANDIDATE_TURN)
    );
    assert_eq!(
        reopened.active_path_turn_ids,
        vec![CANDIDATE_TURN.to_owned()]
    );
    assert!(reopened.turns.iter().any(|turn| turn.id == ORIGINAL_TURN));
    assert!(reopened.turns.iter().any(|turn| turn.id == CANDIDATE_TURN));
    assert_eq!(transport.revert_calls().len(), 2);
    viewport_has_no_overflow(&rt.rt, "adopted comparison result");
}

#[test]
fn failed_restore_surfaces_error_preserves_branches_gates_actions_and_retry_succeeds() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    transport.push_revert(None, Err("restore failed for test"));
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Completed, false)),
    );
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    complete_candidate_to_snapshot(
        &mut rt,
        &transport,
        &sender,
        &client_message_id,
        TurnStatus::Completed,
        TurnStatus::Completed,
        true,
    );
    rt.wait_until("restore failure surfaced", |state| {
        state.comparison.outcome == ComparisonOutcome::RestoreFailed
            && state.pending_comparison_reverts.is_empty()
            && state.comparison.error.is_some()
    });
    rt.advance(1.0);
    rt.settle();
    let error = find_by_key(&rt.rt, COMPARE_ERROR_KEY);
    assert_eq!(error.role, "alert");
    let error_text = error.text.as_deref().unwrap_or_default();
    assert!(
        error_text.contains("Could not restore the original branch"),
        "{error_text}"
    );
    assert!(
        error_text.contains("restore failed for test"),
        "{error_text}"
    );
    assert!(error_text.contains("retry"), "{error_text}");
    assert_eq!(
        rt.rt.state.comparison.outcome,
        ComparisonOutcome::RestoreFailed
    );
    assert_eq!(transport.revert_calls().len(), 1);
    let snapshot = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("preserved snapshot");
    assert!(
        snapshot.turns.iter().any(|turn| turn.id == ORIGINAL_TURN),
        "original branch must be preserved after restore failure"
    );
    assert!(
        snapshot.turns.iter().any(|turn| turn.id == CANDIDATE_TURN),
        "candidate branch must be preserved after restore failure"
    );
    assert_eq!(
        snapshot.thread.active_leaf_turn_id.as_deref(),
        Some(CANDIDATE_TURN),
        "failed restore must not fabricate an installed snapshot"
    );
    let adopt = find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY);
    assert!(adopt.disabled, "Adopt must be gated until restore succeeds");
    assert!(
        adopt
            .description
            .as_deref()
            .is_some_and(|description| description.contains("Retry restoring the original branch"))
    );
    let retry = find_by_key(&rt.rt, COMPARE_RETRY_RESTORE_KEY);
    assert!(
        !retry.disabled,
        "explicit retry must be enabled after restore failure"
    );
    assert!(!rt.rt.state.adopt_comparison_candidate());
    assert_eq!(
        transport.revert_calls().len(),
        1,
        "gated Adopt must not dispatch"
    );

    rt.click_key(COMPARE_RETRY_RESTORE_KEY);
    rt.wait_until("retry restored snapshot", |state| {
        state.comparison.outcome == ComparisonOutcome::Restored
            && state.comparison.error.is_none()
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(ORIGINAL_TURN)
            })
    });
    rt.advance(1.0);
    rt.settle();
    assert_eq!(transport.revert_calls().len(), 2);
    assert_eq!(
        transport.revert_calls()[1].1.to_turn_id.as_deref(),
        Some(ORIGINAL_TURN)
    );
    assert!(!has_key(&rt.rt, COMPARE_ERROR_KEY));
    assert!(!has_key(&rt.rt, COMPARE_RETRY_RESTORE_KEY));
    assert!(!find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY).disabled);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Original branch active; candidate branch preserved.")
    );
    let restored = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("restored snapshot");
    assert_eq!(
        restored.thread.active_leaf_turn_id.as_deref(),
        Some(ORIGINAL_TURN)
    );
    assert!(restored.turns.iter().any(|turn| turn.id == CANDIDATE_TURN));
    viewport_has_no_overflow(&rt.rt, "retried restore comparison");
}

#[test]
fn failed_or_interrupted_candidate_cannot_be_adopted_and_keep_original_works() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    transport.push_revert(None, Err("restore blocked for interrupted candidate"));
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Interrupted, false)),
    );
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    complete_candidate_to_snapshot(
        &mut rt,
        &transport,
        &sender,
        &client_message_id,
        TurnStatus::Interrupted,
        TurnStatus::Interrupted,
        true,
    );
    rt.wait_until("interrupted candidate restore failure", |state| {
        state.comparison.phase == ComparisonPhase::Failed
            && state.comparison.outcome == ComparisonOutcome::RestoreFailed
            && state.pending_comparison_reverts.is_empty()
    });
    rt.advance(1.0);
    rt.settle();
    let explanation = find_by_key(&rt.rt, COMPARE_ADOPT_UNAVAILABLE_KEY);
    assert_eq!(explanation.role, "status");
    let explanation_text = explanation.text.as_deref().unwrap_or_default();
    assert!(
        explanation_text.contains("Only a completed candidate can be adopted"),
        "{explanation_text}"
    );
    assert!(
        explanation_text.contains("Interrupted"),
        "{explanation_text}"
    );
    let adopt = find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY);
    assert!(
        adopt.disabled,
        "interrupted candidate must not be adoptable"
    );
    assert!(adopt.description.as_deref().is_some_and(|description| {
        description.contains("Only a completed candidate can be adopted")
    }));
    assert!(!rt.rt.state.adopt_comparison_candidate());
    assert_eq!(transport.revert_calls().len(), 1);
    let keep = find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY);
    assert!(
        !keep.disabled,
        "Keep original must remain available for a failed candidate"
    );

    rt.click_key(COMPARE_KEEP_ORIGINAL_KEY);
    rt.wait_until("keep original restored", |state| {
        state.comparison.outcome == ComparisonOutcome::Restored
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(ORIGINAL_TURN)
            })
    });
    rt.advance(1.0);
    rt.settle();
    assert_eq!(transport.revert_calls().len(), 2);
    assert_eq!(
        transport.revert_calls()[1].1.to_turn_id.as_deref(),
        Some(ORIGINAL_TURN)
    );
    let restored = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("restored snapshot");
    assert_eq!(
        restored.thread.active_leaf_turn_id.as_deref(),
        Some(ORIGINAL_TURN)
    );
    assert!(
        restored
            .turns
            .iter()
            .any(|turn| turn.id == CANDIDATE_TURN && turn.status == TurnStatus::Interrupted)
    );
    assert_eq!(rt.rt.state.comparison.phase, ComparisonPhase::Failed);
    assert!(find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY).disabled);
    assert!(has_key(&rt.rt, COMPARE_ADOPT_UNAVAILABLE_KEY));
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Interrupted. Original branch active; candidate branch preserved.")
    );
    assert!(rt.rt.state.comparison.error.is_none());
    assert!(!has_key(&rt.rt, COMPARE_ERROR_KEY));
    viewport_has_no_overflow(&rt.rt, "interrupted candidate result");
}

#[test]
fn close_or_escape_during_live_stream_sends_exactly_one_targeted_interrupt_and_ignores_late_packets()
 {
    let _guard = lock_adopt_test();
    // Escape path.
    {
        let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
        let (sender, receiver) = stream_channel();
        transport.push_open(receiver);
        let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
        let mut rt = TestRuntime::new(state, clock, false);
        rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
        rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
        rt.press_key(Key::Enter);
        rt.wait_until("candidate accepted", |state| {
            state.comparison.phase == ComparisonPhase::Streaming
                && state.turn_state.pending_turn(THREAD).is_some()
        });
        let request_id = rt.rt.state.comparison.request_id.expect("request id");
        let client_message_id = transport.open_calls()[0]
            .1
            .client_message_id
            .clone()
            .expect("client message id");
        sender
            .send(sse_chunk(&[
                ev_started(THREAD, CANDIDATE_TURN, &client_message_id),
                ev_item_started(THREAD, CANDIDATE_TURN, "itm-adopt-live"),
                ev_delta(
                    THREAD,
                    CANDIDATE_TURN,
                    "itm-adopt-live",
                    "Candidate streaming before Escape close.",
                ),
            ]))
            .expect("send live events");
        rt.wait_until("candidate live", |state| {
            state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
                && state.turn_state.turn(THREAD).is_some_and(|live| {
                    live.turn_id == CANDIDATE_TURN && live.status == TurnStatus::Running
                })
        });
        rt.advance(1.0);
        rt.settle();
        rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_CLOSE_KEY);
        rt.press_key(Key::Escape);
        rt.settle();
        let state = &rt.rt.state;
        assert!(!state.comparison.open);
        assert!(!state.comparison_run_active());
        assert!(state.active_streams.is_empty());
        assert!(state.turn_state.pending_turn(THREAD).is_none());
        assert!(state.turn_state.turn(THREAD).is_none());
        assert_eq!(state.runtime.active_request_count(), 0);
        assert!(!state.submission_busy_for_selected());
        assert!(!has_key(&rt.rt, COMPARE_DIALOG_KEY));
        assert_eq!(
            focused_element(&rt.rt).and_then(|element| element.key),
            Some(compare_key(THREAD, ORIGINAL_TURN))
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while (transport.interrupt_calls().is_empty()
            || rt.rt.state.runtime.active_request_count() != 0)
            && Instant::now() < deadline
        {
            rt.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        let interrupts = transport.interrupt_calls();
        assert_eq!(interrupts.len(), 1, "exactly one targeted interrupt");
        assert_eq!(interrupts[0].0, THREAD);
        assert_eq!(
            interrupts[0].1.turn_id.as_deref(),
            Some(CANDIDATE_TURN),
            "interrupt must target the candidate turn id"
        );
        assert_ne!(
            interrupts[0].1.turn_id.as_deref(),
            Some(ORIGINAL_TURN),
            "interrupt must never target the original turn"
        );
        assert!(
            interrupts[0].1.turn_id.is_some(),
            "interrupt must never be untargeted"
        );
        assert!(rt.rt.state.pending_interrupts.is_empty());
        assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
        // Late packets/late close after cancellation are ignored entirely.
        let generation = rt.rt.state.runtime.generation();
        let late_event = decode_event(
            THREAD,
            CANDIDATE_TURN,
            &ev_delta(
                THREAD,
                CANDIDATE_TURN,
                "itm-adopt-live",
                "Late text after Escape close.",
            ),
        );
        assert!(!rt.rt.state.apply(BackendMsg {
            generation,
            request_id,
            payload: BackendPayload::StreamPacket(StreamPacket {
                thread_id: THREAD.to_owned(),
                seq: 41,
                event: late_event,
            }),
        }));
        assert!(!rt.rt.state.apply(BackendMsg {
            generation,
            request_id,
            payload: BackendPayload::StreamClosed {
                thread_id: THREAD.to_owned(),
                error: None,
            },
        }));
        assert!(rt.rt.state.turn_state.turn(THREAD).is_none());
        assert!(!rt.rt.state.comparison.open);
        drop(sender);
        let deadline = Instant::now() + Duration::from_secs(2);
        while rt.rt.state.runtime.stream_registration_count() != 0 && Instant::now() < deadline {
            rt.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
    }

    // Close button path with a separate candidate stream and fresh bound turn id.
    {
        let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
        let (sender, receiver) = stream_channel();
        transport.push_open(receiver);
        let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
        let mut rt = TestRuntime::new(state, clock, false);
        rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
        rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
        rt.press_key(Key::Enter);
        rt.wait_until("candidate accepted", |state| {
            state.comparison.phase == ComparisonPhase::Streaming
        });
        let request_id = rt.rt.state.comparison.request_id.expect("request id");
        let client_message_id = transport.open_calls()[0]
            .1
            .client_message_id
            .clone()
            .expect("client message id");
        sender
            .send(sse_chunk(&[
                ev_started(THREAD, CANDIDATE_TURN, &client_message_id),
                ev_item_started(THREAD, CANDIDATE_TURN, "itm-adopt-close"),
                ev_delta(
                    THREAD,
                    CANDIDATE_TURN,
                    "itm-adopt-close",
                    "Candidate streaming before Close click.",
                ),
            ]))
            .expect("send live events");
        rt.wait_until("candidate live", |state| {
            state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
                && state.turn_state.turn(THREAD).is_some_and(|live| {
                    live.turn_id == CANDIDATE_TURN && live.status == TurnStatus::Running
                })
        });
        rt.advance(1.0);
        rt.settle();
        rt.click_key(COMPARE_CLOSE_KEY);
        assert!(!rt.rt.state.comparison.open);
        assert!(!has_key(&rt.rt, COMPARE_DIALOG_KEY));
        let deadline = Instant::now() + Duration::from_secs(2);
        while (transport.interrupt_calls().is_empty()
            || rt.rt.state.runtime.active_request_count() != 0)
            && Instant::now() < deadline
        {
            rt.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        let interrupts = transport.interrupt_calls();
        assert_eq!(interrupts.len(), 1);
        assert_eq!(interrupts[0].0, THREAD);
        assert_eq!(interrupts[0].1.turn_id.as_deref(), Some(CANDIDATE_TURN));
        assert!(rt.rt.state.pending_interrupts.is_empty());
        assert!(rt.rt.state.active_streams.is_empty());
        assert!(rt.rt.state.turn_state.turn(THREAD).is_none());
        assert!(rt.rt.state.turn_state.pending_turn(THREAD).is_none());
        assert!(!rt.rt.state.submission_busy_for_selected());
        assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
        let generation = rt.rt.state.runtime.generation();
        let late_event = decode_event(
            THREAD,
            CANDIDATE_TURN,
            &ev_delta(
                THREAD,
                CANDIDATE_TURN,
                "itm-adopt-close",
                "Late text after Close click.",
            ),
        );
        assert!(!rt.rt.state.apply(BackendMsg {
            generation,
            request_id,
            payload: BackendPayload::StreamPacket(StreamPacket {
                thread_id: THREAD.to_owned(),
                seq: 51,
                event: late_event,
            }),
        }));
        assert!(!rt.rt.state.comparison.open);
        assert!(rt.rt.state.turn_state.turn(THREAD).is_none());
        drop(sender);
        let deadline = Instant::now() + Duration::from_secs(2);
        while rt.rt.state.runtime.stream_registration_count() != 0 && Instant::now() < deadline {
            rt.pump();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
    }
}

#[test]
fn close_before_candidate_turn_id_bound_sends_no_untargeted_interrupt() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    let (_sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("starting candidate before turn id", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.comparison.candidate_turn_id.is_none()
            && state.turn_state.pending_turn(THREAD).is_some()
    });
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_CLOSE_KEY);
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.rt.state.comparison.open);
    assert!(
        transport.interrupt_calls().is_empty(),
        "unbound candidate turn must not send untargeted interrupt"
    );
    assert!(rt.rt.state.pending_interrupts.is_empty());
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.turn_state.pending_turn(THREAD).is_none());
    assert!(rt.rt.state.turn_state.turn(THREAD).is_none());
    assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
    assert!(!rt.rt.state.submission_busy_for_selected());
}

#[test]
fn close_after_snapshot_correlation_sends_targeted_interrupt_for_bound_candidate() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted before correlation", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.comparison.candidate_turn_id.is_none()
            && state.turn_state.pending_turn(THREAD).is_some()
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    let mut correlated = snapshot_with_candidate(TurnStatus::Running, true);
    correlated
        .turns
        .iter_mut()
        .find(|turn| turn.id == CANDIDATE_TURN)
        .expect("candidate turn in correlated snapshot")
        .client_message_id = client_message_id;
    transport.seed_snapshot(correlated);
    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD);
    });
    rt.wait_until("snapshot correlated bound candidate turn", |state| {
        state.pending_requests.is_empty()
            && state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
    });
    rt.settle();
    rt.rt.update(|state, _tx| {
        let _ = state.dismiss_comparison();
    });
    rt.settle();
    assert!(!rt.rt.state.comparison.open);
    let deadline = Instant::now() + Duration::from_secs(2);
    while (transport.interrupt_calls().is_empty()
        || rt.rt.state.runtime.active_request_count() != 0)
        && Instant::now() < deadline
    {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    let interrupts = transport.interrupt_calls();
    assert_eq!(
        interrupts.len(),
        1,
        "snapshot-correlated stream close must send exactly one targeted interrupt"
    );
    assert_eq!(interrupts[0].0, THREAD);
    assert_eq!(
        interrupts[0].1.turn_id.as_deref(),
        Some(CANDIDATE_TURN),
        "interrupt must target the turn id bound by snapshot correlation"
    );
    assert!(rt.rt.state.pending_interrupts.is_empty());
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.turn_state.pending_turn(THREAD).is_none());
    assert!(
        !rt.rt.state.authoritative_running_turns.contains_key(THREAD),
        "closed comparison must clear its snapshot-correlated running turn"
    );
    assert!(
        !rt.rt.state.submission_busy_for_selected(),
        "closed comparison must not leave the composer blocked"
    );
    drop(sender);
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.rt.state.runtime.stream_registration_count() != 0 && Instant::now() < deadline {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
}

#[test]
fn thread_switch_during_pending_restore_ignores_stale_revert_reply() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![
        original_fixture(),
        other_fixture(),
    ]));
    let gate = Gate::new();
    transport.push_revert(
        Some(gate.clone()),
        Ok(snapshot_with_candidate(TurnStatus::Completed, false)),
    );
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture(), other_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    complete_candidate_to_snapshot(
        &mut rt,
        &transport,
        &sender,
        &client_message_id,
        TurnStatus::Completed,
        TurnStatus::Completed,
        true,
    );
    rt.wait_until("auto restore revert in flight", |state| {
        state.comparison.outcome == ComparisonOutcome::Restoring
            && !state.pending_comparison_reverts.is_empty()
            && transport.revert_calls().len() == 1
    });
    assert!(gate.wait_started(Duration::from_secs(2)));
    let old_session = rt.rt.state.comparison.session;

    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD_OTHER);
    });
    rt.wait_until("other thread loaded while old revert gated", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_OTHER)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD_OTHER)
            && state.pending_requests.is_empty()
    });
    rt.settle();
    let other_snapshot_before = rt.rt.state.selected_snapshot.clone();
    assert!(!rt.rt.state.comparison.open);
    assert!(rt.rt.state.pending_comparison_reverts.is_empty());
    assert!(rt.rt.state.comparison.revert_request_id.is_none());
    assert_ne!(rt.rt.state.comparison.session, old_session);
    assert!(!has_key(&rt.rt, COMPARE_DIALOG_KEY));

    gate.release();
    // Give the late old-thread revert reply time to arrive and be rejected.
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.rt.state.runtime.active_request_count() != 0 && Instant::now() < deadline {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.pump();
    rt.settle();
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some(THREAD_OTHER)
    );
    assert_eq!(
        rt.rt.state.selected_snapshot, other_snapshot_before,
        "stale revert reply must not mutate the newly selected thread snapshot"
    );
    assert!(
        !rt.rt.state.comparison.open,
        "stale reply must not resurrect the dismissed dialog"
    );
    assert_eq!(rt.rt.state.comparison.outcome, ComparisonOutcome::None);
    assert_eq!(rt.rt.state.comparison.candidate_turn_id, None);
    assert!(!has_key(&rt.rt, COMPARE_DIALOG_KEY));
    assert_eq!(transport.revert_calls().len(), 1);
    // The old thread summary in local state was not switched to the stale reply path.
    let old_summary = rt
        .rt
        .state
        .threads
        .as_ref()
        .and_then(|threads| threads.iter().find(|thread| thread.id == THREAD))
        .expect("old thread summary");
    assert_eq!(
        old_summary.active_leaf_turn_id.as_deref(),
        Some(CANDIDATE_TURN),
        "cancelled comparison restore must not apply the stale reply to local summaries"
    );
    // A fresh explicit reload of the old thread reflects the server-side reconciled snapshot.
    rt.rt.update(|state, _tx| {
        state.select_thread(THREAD);
    });
    rt.wait_until("old thread reloaded after stale reply", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD)
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD
                    && snapshot.thread.active_leaf_turn_id.as_deref() == Some(ORIGINAL_TURN)
            })
            && state.pending_requests.is_empty()
    });
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .thread
            .active_leaf_turn_id
            .as_deref(),
        Some(ORIGINAL_TURN)
    );
}

#[test]
fn pending_restore_and_adopt_block_duplicates_and_conflicting_actions_until_reply_settles() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    let restore_gate = Gate::new();
    let adopt_gate = Gate::new();
    transport.push_revert(
        Some(restore_gate.clone()),
        Ok(snapshot_with_candidate(TurnStatus::Completed, false)),
    );
    transport.push_revert(
        Some(adopt_gate.clone()),
        Ok(snapshot_with_candidate(TurnStatus::Completed, true)),
    );
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Completed, false)),
    );
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&compare_key(THREAD, ORIGINAL_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    complete_candidate_to_snapshot(
        &mut rt,
        &transport,
        &sender,
        &client_message_id,
        TurnStatus::Completed,
        TurnStatus::Completed,
        true,
    );
    rt.wait_until("restore pending", |state| {
        state.comparison.outcome == ComparisonOutcome::Restoring
            && state.pending_comparison_reverts.len() == 1
            && transport.revert_calls().len() == 1
    });
    assert!(restore_gate.wait_started(Duration::from_secs(2)));
    rt.settle();
    assert!(rt.rt.state.comparison_operation_pending());
    assert!(rt.rt.state.submission_busy_for_selected());
    assert_eq!(
        rt.rt.state.branch_switch_blocked_reason(THREAD),
        Some("Wait for the comparison result to reconcile before switching branches")
    );
    assert!(!rt.rt.state.select_sibling_branch(THREAD, CANDIDATE_TURN));
    assert!(!rt.rt.state.fork_thread(THREAD, Some(ORIGINAL_TURN), None));
    assert!(!rt.rt.state.start_comparison_candidate());
    assert!(!rt.rt.state.keep_comparison_original());
    assert!(!rt.rt.state.adopt_comparison_candidate());
    assert!(!rt.rt.state.retry_comparison_restore());
    assert_eq!(
        transport.revert_calls().len(),
        1,
        "duplicate restore must not dispatch"
    );
    assert_eq!(transport.open_calls().len(), 1);
    let close = find_by_key(&rt.rt, COMPARE_CLOSE_KEY);
    assert!(
        close.disabled,
        "Close must be gated while restore is in flight"
    );
    assert!(
        close
            .description
            .as_deref()
            .is_some_and(|description| description.contains("Wait for the comparison result"))
    );
    let keep = find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY);
    assert!(keep.disabled);
    let adopt = find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY);
    assert!(adopt.disabled);
    assert!(find_by_key(&rt.rt, COMPARE_RUN_KEY).disabled);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Restoring the original branch…")
    );
    assert!(has_key(&rt.rt, COMPARE_RESULT_KEY));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_TITLE_KEY);
    rt.press_key(Key::Escape);
    assert!(
        rt.rt.state.comparison.open,
        "Escape must not close while restore is pending"
    );

    restore_gate.release();
    rt.wait_until("restore settled", |state| {
        state.comparison.outcome == ComparisonOutcome::Restored
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(ORIGINAL_TURN)
            })
    });
    rt.advance(1.0);
    rt.settle();
    assert!(!find_by_key(&rt.rt, COMPARE_CLOSE_KEY).disabled);
    assert!(find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY).disabled);
    assert!(!find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY).disabled);

    rt.click_key(COMPARE_ADOPT_CANDIDATE_KEY);
    rt.wait_until("adopt pending", |state| {
        state.comparison.outcome == ComparisonOutcome::Adopting
            && state.pending_comparison_reverts.len() == 1
            && transport.revert_calls().len() == 2
    });
    assert!(adopt_gate.wait_started(Duration::from_secs(2)));
    rt.settle();
    assert_eq!(
        transport.revert_calls()[1].1.to_turn_id.as_deref(),
        Some(CANDIDATE_TURN)
    );
    assert!(rt.rt.state.comparison_operation_pending());
    assert!(
        !rt.rt.state.adopt_comparison_candidate(),
        "duplicate Adopt click must be ignored"
    );
    assert!(!rt.rt.state.keep_comparison_original());
    assert!(!rt.rt.state.retry_comparison_restore());
    assert_eq!(
        transport.revert_calls().len(),
        2,
        "duplicate adopt must not dispatch"
    );
    assert!(find_by_key(&rt.rt, COMPARE_CLOSE_KEY).disabled);
    assert!(find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY).disabled);
    assert!(find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY).disabled);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Adopting the candidate branch…")
    );
    assert_eq!(
        rt.rt.state.branch_switch_blocked_reason(THREAD),
        Some("Wait for the comparison result to reconcile before switching branches")
    );
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_TITLE_KEY);
    rt.press_key(Key::Escape);
    assert!(rt.rt.state.comparison.open);

    adopt_gate.release();
    rt.wait_until("adopt settled", |state| {
        state.comparison.outcome == ComparisonOutcome::Adopted
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(CANDIDATE_TURN)
            })
    });
    rt.advance(1.0);
    rt.settle();
    assert_eq!(transport.revert_calls().len(), 2);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Candidate branch active; original branch preserved.")
    );
    let keep = find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY);
    assert!(
        !keep.disabled,
        "Keep original must be enabled after adopting the candidate"
    );
    rt.click_key(COMPARE_KEEP_ORIGINAL_KEY);
    rt.wait_until("explicit keep original restored", |state| {
        state.comparison.outcome == ComparisonOutcome::Restored
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(ORIGINAL_TURN)
            })
    });
    assert_eq!(transport.revert_calls().len(), 3);
    assert_eq!(
        transport.revert_calls()[2].1.to_turn_id.as_deref(),
        Some(ORIGINAL_TURN)
    );
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .thread
            .active_leaf_turn_id
            .as_deref(),
        Some(ORIGINAL_TURN)
    );
    assert!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .turns
            .iter()
            .any(|turn| turn.id == CANDIDATE_TURN)
    );
    viewport_has_no_overflow(&rt.rt, "pending guard comparison");
}

fn scene_state(transport: Arc<AdoptTransport>) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic adopt scene runtime");
    let mut state = AppState::with_runtime(runtime);
    scenes::adopt(&mut state);
    (state, clock)
}

#[test]
fn adopt_scene_is_registered_zero_network_deterministic_light_dark_and_compact_safe() {
    let _guard = lock_adopt_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "adopt"),
        "adopt scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "adopt"),
        "adopt scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(AdoptTransport::default());
        let (state, clock) = scene_state(transport.clone());
        let math = state.math.clone();
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert!(state.comparison.open);
        assert_eq!(state.comparison.phase, ComparisonPhase::Completed);
        assert_eq!(state.comparison.outcome, ComparisonOutcome::Restored);
        assert_eq!(
            state.comparison.prior_active_leaf.as_deref(),
            Some(ORIGINAL_TURN)
        );
        assert_eq!(
            state.comparison.candidate_turn_id.as_deref(),
            Some(CANDIDATE_TURN)
        );
        assert_eq!(
            state
                .selected_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.thread.active_leaf_turn_id.as_deref()),
            Some(ORIGINAL_TURN)
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.total_calls(),
            0,
            "adopt scene must issue zero transport calls (no completion refresh network)"
        );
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

    let (rt, keys, texts) = render_scene(false);
    viewport_has_no_overflow(&rt.rt, "adopt scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in adopt scene: {:?}",
        rt.rt.duplicate_keys()
    );
    for key in [
        COMPARE_DIALOG_KEY.to_owned(),
        COMPARE_TITLE_KEY.to_owned(),
        COMPARE_STATUS_KEY.to_owned(),
        COMPARE_RESULT_KEY.to_owned(),
        COMPARE_RESULT_HEADING_KEY.to_owned(),
        COMPARE_BRANCH_STATE_KEY.to_owned(),
        COMPARE_ORIGINAL_BRANCH_KEY.to_owned(),
        COMPARE_CANDIDATE_BRANCH_KEY.to_owned(),
        COMPARE_KEEP_ORIGINAL_KEY.to_owned(),
        COMPARE_ADOPT_CANDIDATE_KEY.to_owned(),
        COMPARE_ORIGINAL_KEY.to_owned(),
        COMPARE_ORIGINAL_MODEL_KEY.to_owned(),
        COMPARE_ORIGINAL_USAGE_KEY.to_owned(),
        COMPARE_CANDIDATE_KEY.to_owned(),
        COMPARE_CANDIDATE_MODEL_KEY.to_owned(),
        COMPARE_CANDIDATE_USAGE_KEY.to_owned(),
        COMPARE_CLOSE_KEY.to_owned(),
    ] {
        assert!(has_key(&rt.rt, &key), "adopt scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    assert!(!has_key(&rt.rt, COMPARE_RETRY_RESTORE_KEY));
    assert!(!has_key(&rt.rt, COMPARE_ADOPT_UNAVAILABLE_KEY));
    assert!(!has_key(&rt.rt, COMPARE_ERROR_KEY));
    let panel = find_by_key(&rt.rt, COMPARE_DIALOG_KEY);
    assert_eq!(panel.role, "dialog");
    assert!(panel.rect[2] > 0.0 && panel.rect[3] > 0.0);
    for key in [
        COMPARE_DIALOG_KEY,
        COMPARE_RESULT_KEY,
        COMPARE_BRANCH_STATE_KEY,
        COMPARE_ORIGINAL_BRANCH_KEY,
        COMPARE_CANDIDATE_BRANCH_KEY,
        COMPARE_KEEP_ORIGINAL_KEY,
        COMPARE_ADOPT_CANDIDATE_KEY,
        COMPARE_CLOSE_KEY,
    ] {
        let element = find_by_key(&rt.rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "adopt scene key {key} must have non-zero rect: {:?}",
            element.rect
        );
        assert!(
            element.rect[0] >= -0.5
                && element.rect[1] >= -0.5
                && element.rect[0] + element.rect[2] <= 1024.5
                && element.rect[1] + element.rect[3] <= 720.5,
            "adopt scene key {key} must stay inside the 1024x720 viewport: {:?}",
            element.rect
        );
    }
    let joined = texts.join("\n");
    for expected in [
        "Compare models",
        "Comparison result",
        "Original branch is active. The candidate branch is preserved in the saved conversation.",
        "Original branch · Active · Model: opencode-go/deepseek-v4.1-flash",
        "Candidate branch · Preserved · Completed · Model: github-copilot/gpt-5.1",
        "Keep original",
        "Adopt candidate",
        "Model: opencode-go/deepseek-v4.1-flash",
        "Tokens: 1,280 in · 342 out · 64 reasoning",
        "Model: github-copilot/gpt-5.1",
        "Tokens: 1,234 in · 567 out · 89 reasoning",
        "WAL mode as the shipped default for Windows backup safety.",
        "Candidate answer: completed comparison run with an alternative WAL checkpoint schedule.",
        "Escalated from opencode-go/glm-5",
    ] {
        assert!(
            joined.contains(expected),
            "adopt scene missing {expected:?}:\n{joined}"
        );
    }
    let original_subtree = subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY);
    assert!(
        original_subtree.contains("WAL mode as the shipped default for Windows backup safety.")
    );
    assert!(original_subtree.contains("Model: opencode-go/deepseek-v4.1-flash"));
    let candidate_subtree = subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY);
    assert!(candidate_subtree.contains(
        "Candidate answer: completed comparison run with an alternative WAL checkpoint schedule."
    ));
    assert!(candidate_subtree.contains("Model: github-copilot/gpt-5.1"));
    let result_subtree = subtree_text(&rt.rt, COMPARE_RESULT_KEY);
    assert!(result_subtree.contains("Comparison result"));
    assert!(result_subtree.contains("Keep original"));
    assert!(result_subtree.contains("Adopt candidate"));
    let keep = find_by_key(&rt.rt, COMPARE_KEEP_ORIGINAL_KEY);
    assert!(keep.disabled);
    assert_eq!(
        keep.description.as_deref(),
        Some("Original branch is already active")
    );
    let adopt = find_by_key(&rt.rt, COMPARE_ADOPT_CANDIDATE_KEY);
    assert!(!adopt.disabled);
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Completed. Original branch active; candidate branch preserved.")
    );
    let a11y = rt.rt.accessibility_json().to_string();
    for expected in [
        "Compare models",
        "Comparison result",
        "Keep original",
        "Adopt candidate",
    ] {
        assert!(
            a11y.contains(expected),
            "adopt accessibility tree missing {expected:?}"
        );
    }

    let (rt_again, keys_again, texts_again) = render_scene(false);
    viewport_has_no_overflow(&rt_again.rt, "deterministic adopt scene");
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);

    let (dark_rt, dark_keys, dark_texts) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark adopt scene");
    assert_eq!(dark_keys, keys);
    assert_eq!(dark_texts, texts);
    assert!(dark_rt.rt.duplicate_keys().is_empty());

    for size in [(720.0_f32, 640.0_f32), (480.0_f32, 720.0_f32)] {
        let transport = Arc::new(AdoptTransport::default());
        let (compact_state, _clock) = scene_state(transport.clone());
        let mut compact_rt = app()
            .wheel_glide(false)
            .with_state(compact_state)
            .headless_runtime(size, Env::new(false, 1.0));
        compact_rt.frame(0.0);
        compact_rt.settle_all();
        compact_rt.frame(1.0 / 60.0);
        for _ in 0..6 {
            compact_rt.frame(1.0 / 60.0);
        }
        compact_rt.settle_all();
        compact_rt.frame(1.0 / 60.0);
        assert_eq!(transport.total_calls(), 0);
        assert!(
            compact_rt.overflow_warnings().is_empty(),
            "compact {size:?} adopt scene overflowed: {:?}",
            compact_rt.overflow_warnings()
        );
        assert!(
            compact_rt.duplicate_keys().is_empty(),
            "duplicate keys in compact {size:?} adopt scene: {:?}",
            compact_rt.duplicate_keys()
        );
        for key in [
            COMPARE_DIALOG_KEY,
            COMPARE_TITLE_KEY,
            COMPARE_STATUS_KEY,
            COMPARE_CLOSE_KEY,
            COMPARE_RESULT_KEY,
            COMPARE_BRANCH_STATE_KEY,
            COMPARE_KEEP_ORIGINAL_KEY,
            COMPARE_ADOPT_CANDIDATE_KEY,
        ] {
            let element = find_by_key(&compact_rt, key);
            assert!(
                element.rect[2] > 0.0 && element.rect[3] > 0.0,
                "compact {size:?} key {key} must have non-zero rect: {:?}",
                element.rect
            );
            assert!(
                element.rect[0] >= -0.5 && element.rect[0] + element.rect[2] <= size.0 + 0.5,
                "compact {size:?} key {key} must stay inside viewport width: {:?}",
                element.rect
            );
        }
        let panel = find_by_key(&compact_rt, COMPARE_DIALOG_KEY).rect;
        assert!(
            panel[0] >= 0.0 && panel[0] + panel[2] <= size.0 + 0.5,
            "compact {size:?} adopt panel must fit: {panel:?}"
        );
    }
}

#[test]
fn keyboard_only_comparison_and_adoption_scenario() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![
        original_fixture(),
        other_fixture(),
    ]));
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Completed, false)),
    );
    transport.push_revert(
        None,
        Ok(snapshot_with_candidate(TurnStatus::Completed, true)),
    );
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture(), other_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt
        .update(|state, _tx| state.draft.replace_text("Draft survives"));

    let tab_to = |rt: &mut TestRuntime, target: &str| {
        for _ in 0..96 {
            if focused_element(&rt.rt)
                .and_then(|element| element.key)
                .as_deref()
                == Some(target)
            {
                return;
            }
            rt.press_key(Key::Tab);
        }
        panic!(
            "could not Tab to {target}; focused={:?}",
            focused_element(&rt.rt).map(|element| (element.key, element.label, element.role))
        );
    };

    tab_to(&mut rt, &compare_key(THREAD, ORIGINAL_TURN));
    rt.press_key(Key::Enter);
    rt.settle();
    assert!(rt.rt.state.comparison.open);

    tab_to(&mut rt, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("keyboard candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    complete_candidate_to_snapshot(
        &mut rt,
        &transport,
        &sender,
        &client_message_id,
        TurnStatus::Completed,
        TurnStatus::Completed,
        true,
    );
    wait_for_restored(&mut rt, ORIGINAL_TURN);
    assert!(rt.rt.state.comparison.open);
    assert_eq!(rt.rt.state.draft.text, "Draft survives");
    drop(sender);

    tab_to(&mut rt, COMPARE_ADOPT_CANDIDATE_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("keyboard candidate adopted", |state| {
        state.comparison.outcome == ComparisonOutcome::Adopted
            && state.pending_comparison_reverts.is_empty()
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.active_leaf_turn_id.as_deref() == Some(CANDIDATE_TURN)
            })
    });
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(transport.revert_calls().len(), 2);

    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.rt.state.comparison.open);
    assert_eq!(rt.rt.state.draft.text, "Draft survives");
    let focused = focused_element(&rt.rt).expect("focus survives closing an adopted comparison");
    assert_eq!(focused.role, "textbox");
    assert_eq!(focused.label.as_deref(), Some("Message composer"));
}

#[test]
fn premature_eof_without_persisted_candidate_settles_comparison_and_keeps_close_usable() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(rt.rt.state.open_comparison(
        THREAD,
        ORIGINAL_TURN,
        Some(COMPARE_DIALOG_KEY.to_owned()),
        Some(COMPARE_RUN_KEY.to_owned()),
    ));
    assert!(rt.rt.state.start_comparison_candidate());
    rt.wait_until("candidate accepted before premature eof", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD).is_some()
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    sender
        .send(sse_chunk(&[
            ev_started(THREAD, CANDIDATE_TURN, &client_message_id),
            ev_item_started(THREAD, CANDIDATE_TURN, "itm-eof-missing"),
            ev_delta(
                THREAD,
                CANDIDATE_TURN,
                "itm-eof-missing",
                "Partial candidate before premature EOF.",
            ),
        ]))
        .expect("send events before EOF");
    rt.wait_until("candidate running before premature eof", |state| {
        state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
            && state.turn_state.turn(THREAD).is_some_and(|live| {
                live.turn_id == CANDIDATE_TURN && live.status == TurnStatus::Running
            })
    });

    // The snapshot refresh omits the candidate turn (stream died before persistence).
    drop(sender);
    rt.wait_until(
        "premature eof missing snapshot settles comparison",
        |state| {
            state.comparison.phase == ComparisonPhase::Failed
                && state.comparison.outcome == ComparisonOutcome::Restored
                && state.pending_snapshot_refreshes.is_empty()
                && !state.comparison_operation_pending()
                && state.runtime.stream_registration_count() == 0
        },
    );
    rt.advance(1.0);
    rt.settle();
    let state = &rt.rt.state;
    assert!(!state.comparison_operation_pending());
    assert!(!state.submission_busy_for_selected());
    assert!(
        transport
            .snapshot_calls()
            .iter()
            .any(|thread| thread == THREAD),
        "completion refresh must request the saved snapshot"
    );
    assert!(
        transport.revert_calls().is_empty(),
        "missing candidate must not trigger a revert"
    );
    assert!(state.pending_comparison_reverts.is_empty());
    assert!(state.comparison.revert_request_id.is_none());
    assert!(state.comparison_adopt_blocked_reason().is_some());
    assert!(
        state.comparison.error.is_none()
            || !state
                .comparison
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("Awaiting"),
        "settled comparison must not expose a reconciliation wait as permanent"
    );
    let close = find_by_key(&rt.rt, COMPARE_CLOSE_KEY);
    assert!(
        !close.disabled,
        "Close must be enabled once the missing candidate snapshot settles"
    );
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_CLOSE_KEY);
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.rt.state.comparison.open);
    assert!(rt.rt.state.pending_comparison_reverts.is_empty());
    assert!(rt.rt.state.comparison.revert_request_id.is_none());
    assert!(!rt.rt.state.submission_busy_for_selected());
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
}

#[test]
fn premature_eof_with_running_snapshot_does_not_auto_revert_running_candidate() {
    let _guard = lock_adopt_test();
    let transport = Arc::new(AdoptTransport::new(vec![original_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(receiver);
    let (state, clock) = base_state(transport.clone(), vec![original_fixture()]);
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(rt.rt.state.open_comparison(
        THREAD,
        ORIGINAL_TURN,
        Some(COMPARE_DIALOG_KEY.to_owned()),
        Some(COMPARE_RUN_KEY.to_owned()),
    ));
    assert!(rt.rt.state.start_comparison_candidate());
    rt.wait_until("candidate accepted before running snapshot eof", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD).is_some()
    });
    let client_message_id = transport.open_calls()[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    sender
        .send(sse_chunk(&[
            ev_started(THREAD, CANDIDATE_TURN, &client_message_id),
            ev_item_started(THREAD, CANDIDATE_TURN, "itm-eof-running"),
            ev_delta(
                THREAD,
                CANDIDATE_TURN,
                "itm-eof-running",
                "Partial candidate while server keeps running.",
            ),
        ]))
        .expect("send events before running snapshot EOF");
    rt.wait_until("candidate live before running snapshot eof", |state| {
        state.comparison.candidate_turn_id.as_deref() == Some(CANDIDATE_TURN)
            && state.turn_state.turn(THREAD).is_some_and(|live| {
                live.turn_id == CANDIDATE_TURN && live.status == TurnStatus::Running
            })
    });
    transport.seed_snapshot(snapshot_with_candidate(TurnStatus::Running, true));
    drop(sender);
    rt.wait_until("premature eof running snapshot guarded", |state| {
        state.comparison.phase == ComparisonPhase::Failed
            && state.comparison.outcome == ComparisonOutcome::RestoreFailed
            && state.comparison.revert_request_id.is_none()
            && state.pending_comparison_reverts.is_empty()
            && state.pending_snapshot_refreshes.is_empty()
            && !state.comparison_operation_pending()
            && state.runtime.stream_registration_count() == 0
    });
    rt.advance(1.0);
    rt.settle();
    let state = &rt.rt.state;
    assert!(
        transport.revert_calls().is_empty(),
        "a still-running server candidate must never be auto-reverted"
    );
    assert!(state.pending_comparison_reverts.is_empty());
    assert!(state.comparison.revert_request_id.is_none());
    assert!(
        state
            .comparison
            .error
            .as_deref()
            .is_some_and(|message| message.contains("still running")),
        "explicit still-running explanation required: {:?}",
        state.comparison.error
    );
    assert!(
        state.selected_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.thread.active_leaf_turn_id.as_deref() == Some(CANDIDATE_TURN)
                && snapshot
                    .turns
                    .iter()
                    .any(|turn| turn.id == CANDIDATE_TURN && turn.status == TurnStatus::Running)
        }),
        "saved running candidate snapshot must stay visible"
    );
    assert!(
        state.comparison_adopt_blocked_reason().is_some(),
        "running candidate must not be adoptable"
    );
    let close = find_by_key(&rt.rt, COMPARE_CLOSE_KEY);
    assert!(
        !close.disabled,
        "Close must stay enabled instead of wedging in AwaitingSnapshot"
    );
    let retry = find_by_key(&rt.rt, COMPARE_RETRY_RESTORE_KEY);
    assert!(!retry.disabled, "explicit Retry restore remains available");
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_CLOSE_KEY);
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.rt.state.comparison.open);
    assert!(
        transport.revert_calls().is_empty(),
        "closing after guard still must not auto-revert the running turn"
    );
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
}
