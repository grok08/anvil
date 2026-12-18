mod support;

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    AttachmentKind, AttachmentRecord, CreateThreadRequest, ForkThreadRequest, InterruptTurnRequest,
    ModelCatalog, ParentTurnId, ResolveToolApprovalRequest, RevertThreadRequest, StartTurnRequest,
    SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{
    ItemDisplayRole, TokenUsage, ToolApprovalDecision, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::flags::PartialExperimentFlags;
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::{ClientError, Health, HttpError};
use anvil_desktop::app::{
    AppState, ComparisonPhase, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode,
};
use anvil_desktop::views::answer::compare_key;
use anvil_desktop::views::dialogs::compare::{
    COMPARE_ATTACHMENTS_NOTICE_KEY, COMPARE_CANDIDATE_ESCALATION_KEY, COMPARE_CANDIDATE_KEY,
    COMPARE_CANDIDATE_MODEL_KEY, COMPARE_CANDIDATE_STATUS_KEY, COMPARE_CANDIDATE_USAGE_KEY,
    COMPARE_CLOSE_KEY, COMPARE_DIALOG_KEY, COMPARE_ERROR_KEY, COMPARE_MODELS_KEY,
    COMPARE_ORIGINAL_KEY, COMPARE_ORIGINAL_MODEL_KEY, COMPARE_ORIGINAL_USAGE_KEY, COMPARE_RUN_KEY,
    COMPARE_STATUS_KEY, COMPARE_TITLE_KEY, COMPARE_VERIFY_KEY, compare_approval_action_key,
    compare_approval_card_key, compare_model_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::worker::{
    BackendMsg, BackendPayload, DEFAULT_SERVER_URL, FakeClock, HttpTransport, RuntimeState,
    StreamPacket, Transport, TurnStream,
};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{TestResponse, TestServer};

const ORIGINAL_MODEL: &str = "opencode-go/deepseek-v4.1-flash";
const CANDIDATE_MODEL: &str = "opencode-go/glm-5";
const RESOLVED_MODEL: &str = "github-copilot/gpt-5.1";
const THREAD_ROOT: &str = "thread-compare-root";
const ROOT_TURN: &str = "turn-compare-root";
const THREAD_NESTED: &str = "thread-compare-nested";
const NESTED_ROOT: &str = "turn-compare-nested-root";
const NESTED_ORIGINAL: &str = "turn-compare-nested-original";
const CANDIDATE_TURN: &str = "turn-compare-candidate";
const THREAD_OTHER: &str = "thread-compare-other";
const OTHER_TURN: &str = "turn-compare-other-root";
const APPROVAL_ID: &str = "apr-compare-1";

fn lock_comparison_test() -> MutexGuard<'static, ()> {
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

fn attachment(id: &str, turn_id: &str, filename: &str) -> AttachmentRecord {
    AttachmentRecord {
        id: id.to_owned(),
        thread_id: None,
        turn_id: Some(turn_id.to_owned()),
        filename: filename.to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes: 42,
        kind: AttachmentKind::Text,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn root_fixture() -> ThreadSnapshot {
    let thread = thread_summary(THREAD_ROOT, "Root comparison review", Some(ROOT_TURN));
    let mut root = turn_record(
        THREAD_ROOT,
        ROOT_TURN,
        None,
        "Root prompt question about SQLite WAL mode.",
        "Root answer stays visible while the candidate streams.",
    );
    root.usage = Some(TokenUsage {
        input_tokens: 600,
        output_tokens: 120,
        reasoning_tokens: None,
        cached_input_tokens: None,
        total_tokens: 720,
        cost_usd: None,
    });
    ThreadSnapshot {
        thread,
        turns: vec![root],
        active_path_turn_ids: vec![ROOT_TURN.to_owned()],
    }
}

fn nested_fixture() -> ThreadSnapshot {
    let thread = thread_summary(
        THREAD_NESTED,
        "Nested comparison review",
        Some(NESTED_ORIGINAL),
    );
    let root = turn_record(
        THREAD_NESTED,
        NESTED_ROOT,
        None,
        "Set the database context.",
        "Root context answer for the nested comparison.",
    );
    let mut original = turn_record(
        THREAD_NESTED,
        NESTED_ORIGINAL,
        Some(NESTED_ROOT),
        "Nested prompt asks about Windows WAL behavior.",
        "Nested original answer remains visible.",
    );
    original.usage = Some(TokenUsage {
        input_tokens: 400,
        output_tokens: 80,
        reasoning_tokens: None,
        cached_input_tokens: None,
        total_tokens: 480,
        cost_usd: None,
    });
    ThreadSnapshot {
        thread,
        turns: vec![root, original],
        active_path_turn_ids: vec![NESTED_ROOT.to_owned(), NESTED_ORIGINAL.to_owned()],
    }
}

fn nested_snapshot_with_candidate() -> ThreadSnapshot {
    let mut snapshot = nested_fixture();
    let mut candidate = turn_record(
        THREAD_NESTED,
        CANDIDATE_TURN,
        Some(NESTED_ROOT),
        "Nested prompt asks about Windows WAL behavior.",
        "Candidate final answer from the comparison.",
    );
    candidate.model_id = CANDIDATE_MODEL.to_owned();
    candidate.client_message_id = "desktop-compare-candidate".to_owned();
    candidate.usage = Some(TokenUsage {
        input_tokens: 1234,
        output_tokens: 567,
        reasoning_tokens: Some(89),
        cached_input_tokens: None,
        total_tokens: 1801,
        cost_usd: None,
    });
    snapshot.turns.push(candidate);
    snapshot.thread.active_leaf_turn_id = Some(CANDIDATE_TURN.to_owned());
    snapshot.active_path_turn_ids = vec![NESTED_ROOT.to_owned(), CANDIDATE_TURN.to_owned()];
    snapshot
}

fn other_fixture() -> ThreadSnapshot {
    let thread = thread_summary(THREAD_OTHER, "Other conversation", Some(OTHER_TURN));
    let turn = turn_record(
        THREAD_OTHER,
        OTHER_TURN,
        None,
        "Other conversation prompt.",
        "Other conversation answer.",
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

enum OpenReply {
    Channel(Receiver<Vec<u8>>),
}

enum OpenFailure {
    Conflict,
}

struct OpenStep {
    gate: Option<Arc<Gate>>,
    result: Result<OpenReply, OpenFailure>,
}

#[derive(Default)]
struct ComparisonTransportState {
    threads: Vec<ThreadSummary>,
    snapshots: HashMap<String, ThreadSnapshot>,
    open_calls: Vec<(String, StartTurnRequest)>,
    open_steps: VecDeque<OpenStep>,
    snapshot_calls: Vec<String>,
    approval_calls: Vec<(String, String, ResolveToolApprovalRequest)>,
    approval_steps: VecDeque<Result<bool, &'static str>>,
    interrupt_calls: Vec<(String, InterruptTurnRequest)>,
    health_calls: usize,
    catalog_calls: usize,
    projects_calls: usize,
    threads_calls: usize,
}

#[derive(Clone, Default)]
struct ComparisonTransport {
    state: Arc<Mutex<ComparisonTransportState>>,
}

impl std::fmt::Debug for ComparisonTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("ComparisonTransport")
            .field("open_calls", &state.open_calls.len())
            .field("snapshot_calls", &state.snapshot_calls.len())
            .finish()
    }
}

impl ComparisonTransport {
    fn new(snapshots: Vec<ThreadSnapshot>) -> Self {
        let mut state = ComparisonTransportState::default();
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
        state
            .threads
            .retain(|thread| thread.id != snapshot.thread.id);
        state.threads.push(snapshot.thread.clone());
        state.snapshots.insert(snapshot.thread.id.clone(), snapshot);
    }

    fn push_open(&self, gate: Option<Arc<Gate>>, result: Result<OpenReply, OpenFailure>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .open_steps
            .push_back(OpenStep { gate, result });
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

    fn approval_calls(&self) -> Vec<(String, String, ResolveToolApprovalRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_calls
            .clone()
    }

    fn interrupt_calls(&self) -> Vec<(String, InterruptTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .interrupt_calls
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
            + state.approval_calls.len()
            + state.interrupt_calls.len()
    }
}

fn unsupported(parameter: &'static str) -> ClientError {
    ClientError::InvalidRequest {
        parameter,
        reason: "unexpected comparison test transport call",
    }
}

impl Transport for ComparisonTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .health_calls += 1;
        Ok(Health {
            ok: true,
            version: "comparison-test".to_owned(),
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
            description: "Comparison review project".to_owned(),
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
            gate.wait_until_released();
        }
        match step.result {
            Ok(OpenReply::Channel(receiver)) => Ok(TurnStream::new(ChannelReader::new(receiver))),
            Err(OpenFailure::Conflict) => Err(ClientError::Http(HttpError {
                method: "POST",
                path: format!("/api/threads/{thread_id}/turns"),
                status: 409,
                error: Some("ActiveTurnError".to_owned()),
                message: Some("A turn is already running in this conversation.".to_owned()),
                body: "{\"error\":\"ActiveTurnError\",\"message\":\"A turn is already running in this conversation.\"}".to_owned(),
                body_truncated: false,
            })),
        }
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
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.approval_calls.push((
                thread_id.to_owned(),
                approval_id.to_owned(),
                request.clone(),
            ));
            state.approval_steps.pop_front()
        };
        match step {
            Some(Ok(resolved)) => Ok(resolved),
            Some(Err(reason)) => Err(ClientError::InvalidRequest {
                parameter: "resolve_tool_approval",
                reason,
            }),
            None => Ok(true),
        }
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
                    "timed out waiting for {label}; comparison_open={} phase={:?} request={:?} error={:?} active_streams={} pending={} live={} active_requests={} stream_regs={} snapshot_calls={}",
                    self.rt.state.comparison.open,
                    self.rt.state.comparison.phase,
                    self.rt.state.comparison.request_id,
                    self.rt.state.comparison.error,
                    self.rt.state.active_streams.len(),
                    self.rt
                        .state
                        .turn_state
                        .pending_turn(
                            &self
                                .rt
                                .state
                                .comparison
                                .thread_id
                                .clone()
                                .unwrap_or_default()
                        )
                        .is_some(),
                    self.rt
                        .state
                        .turn_state
                        .turn(
                            &self
                                .rt
                                .state
                                .comparison
                                .thread_id
                                .clone()
                                .unwrap_or_default()
                        )
                        .is_some(),
                    self.rt.state.runtime.active_request_count(),
                    self.rt.state.runtime.stream_registration_count(),
                    self.rt.state.runtime.applied_messages(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn click_key(&mut self, key: &str) {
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
    transport: Arc<ComparisonTransport>,
    snapshot: ThreadSnapshot,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic comparison transport");
    (populate_state(runtime, snapshot), clock)
}

fn populate_state(runtime: RuntimeState, snapshot: ThreadSnapshot) -> AppState {
    let thread_id = snapshot.thread.id.clone();
    let active_running_turn = snapshot
        .thread
        .active_leaf_turn_id
        .as_deref()
        .and_then(|active| {
            snapshot
                .turns
                .iter()
                .find(|turn| turn.id == active && turn.status == TurnStatus::Running)
                .map(|turn| turn.id.clone())
        });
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
        description: "Comparison review project".to_owned(),
        custom_instructions: String::new(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }]);
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![snapshot.thread.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_project_id = Some("project-1".to_owned());
    state.selected_thread_id = Some(thread_id.clone());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = true;
    if let Some(active_turn) = active_running_turn {
        state
            .authoritative_running_turns
            .insert(thread_id, active_turn);
    }
    state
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

const ROUTE: &str = r#"{"taskType":"quick_fact","effort":"grounded","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}"#;

fn ev_started(
    thread_id: &str,
    turn_id: &str,
    client_message_id: &str,
    resolved_model: Option<&str>,
    escalated_from: Option<&str>,
) -> String {
    let mut extra = String::new();
    if let Some(model) = resolved_model {
        extra.push_str(&format!(r#","resolvedModelId":"{model}""#));
    }
    if let Some(model) = escalated_from {
        extra.push_str(&format!(r#","escalatedFromModelId":"{model}""#));
    }
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"{client_message_id}","route":{ROUTE}{extra}}}"#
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

fn ev_approval_required(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    approval_id: &str,
) -> String {
    format!(
        r#"{{"type":"tool/approvalRequired","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","approvalId":"{approval_id}","server":"filesystem","toolName":"write_file","argsPreview":"{{\"path\":\"comparison.md\"}}","reason":"Writes a comparison report"}}"#
    )
}

fn ev_completed(thread_id: &str, turn_id: &str, usage: Option<&str>) -> String {
    match usage {
        Some(usage) => format!(
            r#"{{"type":"turn/completed","threadId":"{thread_id}","turnId":"{turn_id}","status":"completed","usage":{usage}}}"#
        ),
        None => format!(
            r#"{{"type":"turn/completed","threadId":"{thread_id}","turnId":"{turn_id}","status":"completed"}}"#
        ),
    }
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

fn decode_event(thread_id: &str, turn_id: &str, event_json: &str) -> TurnEvent {
    let completed = ev_completed(thread_id, turn_id, None);
    let payload = format!("data: {event_json}\n\ndata: {completed}\n\n");
    let mut decoded = Vec::new();
    anvil_client::read_events(payload.as_bytes(), |event| decoded.push(event))
        .expect("comparison test fixture event must parse");
    decoded.into_iter().next().expect("one decoded event")
}

#[test]
fn root_candidate_payload_uses_explicit_null_parent_and_keeps_original_visible_while_streaming() {
    let _guard = lock_comparison_test();
    let transport = Arc::new(ComparisonTransport::new(vec![root_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(None, Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), root_fixture());
    let mut rt = TestRuntime::new(state, clock, false);

    assert_eq!(transport.total_calls(), 0);
    let trigger = compare_key(THREAD_ROOT, ROOT_TURN);
    assert!(has_key(&rt.rt, &trigger));
    rt.click_key(&trigger);
    assert!(
        rt.rt.state.comparison.open,
        "Compare action must open split view"
    );
    assert_eq!(
        rt.rt.state.comparison.original_turn_id.as_deref(),
        Some(ROOT_TURN)
    );
    assert_eq!(
        rt.rt.state.comparison.prior_active_leaf.as_deref(),
        Some(ROOT_TURN)
    );
    assert_eq!(
        transport.total_calls(),
        0,
        "opening comparison must not send a request"
    );
    assert!(has_key(&rt.rt, COMPARE_DIALOG_KEY));

    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("root candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD_ROOT).is_some()
    });
    let calls = transport.open_calls();
    assert_eq!(
        calls.len(),
        1,
        "exactly one live candidate request expected"
    );
    let (thread_id, request) = &calls[0];
    assert_eq!(thread_id, THREAD_ROOT);
    assert_eq!(request.input, "Root prompt question about SQLite WAL mode.");
    assert_eq!(
        request.parent_turn_id,
        ParentTurnId::Root,
        "root candidate must send an explicit null parentTurnId"
    );
    assert_eq!(
        request.model_id,
        Some(ModelSelection::Provider(CANDIDATE_MODEL.to_owned()))
    );
    assert_eq!(request.read_only_memory, Some(true));
    let client_message_id = request
        .client_message_id
        .as_deref()
        .expect("clientMessageId present")
        .to_owned();
    assert!(
        client_message_id.starts_with("desktop-"),
        "{client_message_id}"
    );
    assert_eq!(request.flags, None, "verify off omits flags");
    assert_eq!(request.attachment_ids, None, "attachments are never reused");

    sender
        .send(sse_chunk(&[
            ev_started(
                THREAD_ROOT,
                "turn-compare-candidate-root",
                &client_message_id,
                Some(CANDIDATE_MODEL),
                None,
            ),
            ev_item_started(
                THREAD_ROOT,
                "turn-compare-candidate-root",
                "itm-root-candidate",
            ),
            ev_delta(
                THREAD_ROOT,
                "turn-compare-candidate-root",
                "itm-root-candidate",
                "Candidate partial root answer.",
            ),
        ]))
        .expect("send candidate delta");
    rt.wait_until("root candidate streaming text", |state| {
        state.turn_state.turn(THREAD_ROOT).is_some_and(|live| {
            live.turn_id == "turn-compare-candidate-root" && live.status == TurnStatus::Running
        })
    });
    rt.advance(1.0);
    rt.settle();
    let original_text = subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY);
    assert!(
        original_text.contains("Root answer stays visible while the candidate streams."),
        "original answer must remain visible while streaming: {original_text}"
    );
    assert!(original_text.contains("Model: opencode-go/deepseek-v4.1-flash"));
    assert!(original_text.contains("Tokens: 600 in · 120 out"));
    let candidate_text = subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY);
    assert!(
        candidate_text.contains("Candidate partial root answer."),
        "candidate streaming text must be visible: {candidate_text}"
    );
    assert!(candidate_text.contains("Model: opencode-go/glm-5"));
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Streaming (streaming).")
    );
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(run.disabled, "Run must be disabled while candidate streams");
    assert!(
        run.description.as_deref().is_some_and(
            |description| description.contains("Wait for the current comparison candidate")
        ),
        "disabled Run must explain concurrency: {:?}",
        run.description
    );
    assert_eq!(transport.open_calls().len(), 1);
    assert!(
        !rt.rt.state.start_comparison_candidate(),
        "duplicate candidate start must be rejected"
    );
    assert_eq!(transport.open_calls().len(), 1);
    rt.advance(1.0);
    viewport_has_no_overflow(&rt.rt, "root comparison streaming");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys: {:?}",
        rt.rt.duplicate_keys()
    );
    drop(sender);
}

#[test]
fn nested_candidate_uses_original_parent_routes_approval_and_shows_resolved_model_and_usage() {
    let _guard = lock_comparison_test();
    let transport = Arc::new(ComparisonTransport::new(vec![nested_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(None, Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), nested_fixture());
    let mut rt = TestRuntime::new(state, clock, false);

    assert!(rt.rt.state.open_comparison(
        THREAD_NESTED,
        NESTED_ORIGINAL,
        Some(COMPARE_DIALOG_KEY.to_owned()),
        Some(COMPARE_RUN_KEY.to_owned()),
    ));
    rt.settle();
    assert_eq!(
        rt.rt.state.comparison.prior_active_leaf.as_deref(),
        Some(NESTED_ORIGINAL)
    );
    assert!(has_key(&rt.rt, COMPARE_DIALOG_KEY));

    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("nested candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD_NESTED).is_some()
    });
    let calls = transport.open_calls();
    assert_eq!(calls.len(), 1, "exactly one live candidate request");
    let (thread_id, request) = &calls[0];
    assert_eq!(thread_id, THREAD_NESTED);
    assert_eq!(
        request.parent_turn_id,
        ParentTurnId::turn(NESTED_ROOT),
        "nested candidate must send the original turn's explicit parent"
    );
    assert_eq!(
        request.input,
        "Nested prompt asks about Windows WAL behavior."
    );
    assert_eq!(
        request.model_id,
        Some(ModelSelection::Provider(CANDIDATE_MODEL.to_owned()))
    );
    assert_eq!(request.read_only_memory, Some(true));
    let client_message_id = request
        .client_message_id
        .as_deref()
        .expect("clientMessageId present")
        .to_owned();
    assert!(client_message_id.starts_with("desktop-"));

    sender
        .send(sse_chunk(&[
            ev_started(
                THREAD_NESTED,
                CANDIDATE_TURN,
                &client_message_id,
                Some(RESOLVED_MODEL),
                Some(CANDIDATE_MODEL),
            ),
            ev_item_started(THREAD_NESTED, CANDIDATE_TURN, "itm-candidate-answer"),
            ev_delta(
                THREAD_NESTED,
                CANDIDATE_TURN,
                "itm-candidate-answer",
                "Candidate answer draft.",
            ),
            ev_approval_required(
                THREAD_NESTED,
                CANDIDATE_TURN,
                "itm-candidate-tool",
                APPROVAL_ID,
            ),
        ]))
        .expect("send nested candidate events");
    rt.wait_until("nested candidate approval", |state| {
        state
            .turn_state
            .turn(THREAD_NESTED)
            .is_some_and(|live| live.has_pending_approval(APPROVAL_ID))
    });
    rt.advance(1.0);
    rt.settle();
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_MODEL_KEY)
            .text
            .as_deref(),
        Some("Model: github-copilot/gpt-5.1")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_ESCALATION_KEY)
            .text
            .as_deref(),
        Some("Escalated from opencode-go/glm-5")
    );
    assert!(
        subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY)
            .contains("Nested original answer remains visible.")
    );
    assert!(has_key(&rt.rt, &compare_approval_card_key(APPROVAL_ID)));

    let approve_key = compare_approval_action_key(APPROVAL_ID, ToolApprovalDecision::Approve);
    rt.focus_in(COMPARE_DIALOG_KEY, &approve_key);
    rt.press_key(Key::Enter);
    rt.wait_until("candidate approval resolved", |state| {
        !state
            .turn_state
            .turn(THREAD_NESTED)
            .is_some_and(|live| live.has_pending_approval(APPROVAL_ID))
            && state.pending_approval_decisions.is_empty()
    });
    let approval_calls = transport.approval_calls();
    assert_eq!(
        approval_calls.len(),
        1,
        "approval must use existing decision path"
    );
    assert_eq!(approval_calls[0].0, THREAD_NESTED);
    assert_eq!(approval_calls[0].1, APPROVAL_ID);
    assert_eq!(
        approval_calls[0].2,
        ResolveToolApprovalRequest {
            decision: ToolApprovalDecision::Approve,
        }
    );

    transport.seed_snapshot(nested_snapshot_with_candidate());
    sender
        .send(sse_chunk(&[ev_delta(
            THREAD_NESTED,
            CANDIDATE_TURN,
            "itm-candidate-answer",
            " Final completion text.",
        )]))
        .expect("send final delta");
    sender
        .send(sse_chunk(&[ev_completed(
            THREAD_NESTED,
            CANDIDATE_TURN,
            Some(
                r#"{"inputTokens":1234,"outputTokens":567,"reasoningTokens":89,"totalTokens":1801}"#,
            ),
        )]))
        .expect("send completion");
    drop(sender);
    rt.wait_until("nested candidate completion refresh installed", |state| {
        state.comparison.phase == ComparisonPhase::Completed
            && state.turn_state.turn(THREAD_NESTED).is_none()
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.iter().any(|turn| turn.id == CANDIDATE_TURN))
    });
    rt.advance(1.0);
    rt.settle();
    assert_eq!(
        transport.open_calls().len(),
        1,
        "exactly one live request total"
    );
    assert!(
        transport
            .snapshot_calls()
            .iter()
            .any(|thread| thread == THREAD_NESTED)
    );
    let state = &rt.rt.state;
    assert_eq!(state.comparison.phase, ComparisonPhase::Completed);
    assert_eq!(
        state.comparison.prior_active_leaf.as_deref(),
        Some(NESTED_ORIGINAL)
    );
    assert_eq!(
        state
            .selected_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.thread.active_leaf_turn_id.as_deref()),
        Some(CANDIDATE_TURN)
    );
    assert!(
        subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY)
            .contains("Nested original answer remains visible.")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_ORIGINAL_MODEL_KEY)
            .text
            .as_deref(),
        Some("Model: opencode-go/deepseek-v4.1-flash")
    );
    assert!(has_key(&rt.rt, COMPARE_ORIGINAL_USAGE_KEY));
    let candidate_text = subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY);
    assert!(
        candidate_text.contains("Candidate final answer from the comparison."),
        "{candidate_text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_MODEL_KEY)
            .text
            .as_deref(),
        Some("Model: github-copilot/gpt-5.1")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_ESCALATION_KEY)
            .text
            .as_deref(),
        Some("Escalated from opencode-go/glm-5")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_USAGE_KEY)
            .text
            .as_deref(),
        Some("Tokens: 1,234 in · 567 out · 89 reasoning")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_STATUS_KEY)
            .text
            .as_deref(),
        Some("Candidate Completed.")
    );
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(
        run.disabled,
        "finished comparison must not run another candidate"
    );
    assert_eq!(transport.open_calls().len(), 1);
    assert!(!state.is_selected_streaming());
    assert!(!state.submission_busy_for_selected());
    assert!(transport.interrupt_calls().is_empty());
    assert!(!rt.rt.state.start_comparison_candidate());
    assert_eq!(transport.open_calls().len(), 1);
    viewport_has_no_overflow(&rt.rt, "completed nested comparison");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys: {:?}",
        rt.rt.duplicate_keys()
    );
}

#[test]
fn snapshot_retirement_before_stream_close_settles_comparison_without_stuck_busy_state() {
    let _guard = lock_comparison_test();
    let transport = Arc::new(ComparisonTransport::new(vec![nested_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(None, Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), nested_fixture());
    let mut rt = TestRuntime::new(state, clock, false);

    assert!(rt.rt.state.open_comparison(
        THREAD_NESTED,
        NESTED_ORIGINAL,
        Some(COMPARE_DIALOG_KEY.to_owned()),
        Some(COMPARE_RUN_KEY.to_owned()),
    ));
    assert!(rt.rt.state.start_comparison_candidate());
    rt.wait_until("candidate streaming before snapshot race", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD_NESTED).is_some()
    });
    let calls = transport.open_calls();
    let client_message_id = calls[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    transport.seed_snapshot(nested_snapshot_with_candidate());
    sender
        .send(sse_chunk(&[
            ev_started(
                THREAD_NESTED,
                CANDIDATE_TURN,
                &client_message_id,
                Some(RESOLVED_MODEL),
                Some(CANDIDATE_MODEL),
            ),
            ev_item_started(THREAD_NESTED, CANDIDATE_TURN, "itm-candidate-answer"),
            ev_delta(
                THREAD_NESTED,
                CANDIDATE_TURN,
                "itm-candidate-answer",
                "Candidate final answer from the comparison.",
            ),
            ev_completed(
                THREAD_NESTED,
                CANDIDATE_TURN,
                Some(
                    r#"{"inputTokens":1234,"outputTokens":567,"reasoningTokens":89,"totalTokens":1801}"#,
                ),
            ),
        ]))
        .expect("send candidate completion without closing stream");

    rt.wait_until("completion snapshot retires stream before close", |state| {
        state
            .selected_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.turns.iter().any(|turn| turn.id == CANDIDATE_TURN))
            && state.turn_state.turn(THREAD_NESTED).is_none()
    });
    rt.advance(1.0);
    rt.settle();
    let state = &rt.rt.state;
    assert_eq!(
        state.comparison.phase,
        ComparisonPhase::Completed,
        "snapshot-driven stream retirement must not leave comparison streaming"
    );
    assert!(
        state.comparison.request_id.is_none(),
        "retired comparison reader must clear its request id"
    );
    assert!(
        !state.comparison.run_active(),
        "retired comparison must not stay busy"
    );
    assert!(!state.submission_busy_for_selected());
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(
        state.comparison.candidate_turn_id.as_deref(),
        Some(CANDIDATE_TURN)
    );
    let candidate_text = subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY);
    assert!(
        candidate_text.contains("Candidate final answer from the comparison."),
        "{candidate_text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_STATUS_KEY)
            .text
            .as_deref(),
        Some("Candidate Completed.")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_MODEL_KEY)
            .text
            .as_deref(),
        Some("Model: github-copilot/gpt-5.1")
    );
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_CANDIDATE_USAGE_KEY)
            .text
            .as_deref(),
        Some("Tokens: 1,234 in · 567 out · 89 reasoning")
    );
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(run.disabled, "finished comparison must disable Run");

    // The real StreamClosed for the retired reader arrives later and must be ignored.
    drop(sender);
    rt.advance(0.5);
    assert_eq!(rt.rt.state.comparison.phase, ComparisonPhase::Completed);
    assert!(!rt.rt.state.submission_busy_for_selected());
    assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
    viewport_has_no_overflow(&rt.rt, "snapshot-retired comparison");
    assert!(rt.rt.duplicate_keys().is_empty());
}

#[test]
fn conflict_409_surfaces_visible_error_without_stuck_busy_state_and_allows_retry() {
    let _guard = lock_comparison_test();
    let transport = Arc::new(ComparisonTransport::new(vec![root_fixture()]));
    transport.push_open(None, Err(OpenFailure::Conflict));
    let (sender, receiver) = stream_channel();
    transport.push_open(None, Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), root_fixture());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD_ROOT, ROOT_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("409 comparison error visible", |state| {
        state.comparison.phase == ComparisonPhase::Idle
            && state.comparison.error.is_some()
            && state.pending_approval_decisions.is_empty()
    });
    let error = find_by_key(&rt.rt, COMPARE_ERROR_KEY);
    assert_eq!(error.role, "alert");
    let message = error.text.as_deref().unwrap_or_default();
    assert!(message.contains("409"), "{message}");
    assert!(message.contains("conflict"), "{message}");
    assert_eq!(transport.open_calls().len(), 1);
    let state = &rt.rt.state;
    assert_eq!(state.comparison.phase, ComparisonPhase::Idle);
    assert!(state.comparison.request_id.is_none());
    assert!(state.active_streams.is_empty());
    assert!(state.turn_state.pending_turn(THREAD_ROOT).is_none());
    assert!(state.turn_state.turn(THREAD_ROOT).is_none());
    assert_eq!(state.runtime.active_request_count(), 0);
    assert!(!state.submission_busy_for_selected());
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(
        !run.disabled,
        "Run must be enabled again after a 409 rejection"
    );

    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_VERIFY_KEY);
    rt.press_key(Key::Enter);
    assert!(rt.rt.state.comparison.verify);
    assert!(
        find_by_key(&rt.rt, COMPARE_VERIFY_KEY)
            .description
            .as_deref()
            .is_some_and(|description| description.contains("Verify is enabled")),
        "Verify toggle must explain its selected state"
    );
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("retry candidate accepted", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    assert_eq!(
        transport.open_calls().len(),
        2,
        "retry should send a new request"
    );
    let retry_calls = transport.open_calls();
    assert_eq!(
        retry_calls[1].1.flags,
        Some(PartialExperimentFlags::selective_verify_only())
    );
    assert!(retry_calls[0].1.client_message_id != retry_calls[1].1.client_message_id);
    let retry_message_id = retry_calls[1]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    sender
        .send(sse_chunk(&[
            ev_started(
                THREAD_ROOT,
                "turn-compare-candidate-retry",
                &retry_message_id,
                Some(CANDIDATE_MODEL),
                None,
            ),
            ev_completed(THREAD_ROOT, "turn-compare-candidate-retry", None),
        ]))
        .expect("send retry stream");
    drop(sender);
    rt.wait_until("retry stream closed", |state| {
        state.comparison.request_id.is_none()
    });
    assert_eq!(transport.open_calls().len(), 2);
}

#[test]
fn attachment_prompt_blocks_candidate_with_clear_notice_and_no_request() {
    let _guard = lock_comparison_test();
    let mut snapshot = root_fixture();
    snapshot.turns[0].attachments = vec![attachment("att-compare-1", ROOT_TURN, "notes.md")];
    let transport = Arc::new(ComparisonTransport::new(vec![snapshot.clone()]));
    let (state, clock) = base_state(transport.clone(), snapshot);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD_ROOT, ROOT_TURN));
    rt.settle();
    assert!(rt.rt.state.comparison.open);
    let notice = find_by_key(&rt.rt, COMPARE_ATTACHMENTS_NOTICE_KEY);
    assert_eq!(notice.role, "alert");
    let notice_text = subtree_text(&rt.rt, COMPARE_ATTACHMENTS_NOTICE_KEY);
    assert!(notice_text.contains("cannot be reused"), "{notice_text}");
    assert!(notice_text.contains("notes.md"), "{notice_text}");
    assert!(!notice_text.is_empty());
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(
        run.disabled,
        "Run must be disabled when attachments cannot be reused"
    );
    assert!(
        run.description.as_deref().is_some_and(
            |description| description.contains("Attachments linked to the original prompt")
        ),
        "{:?}",
        run.description
    );
    assert!(!rt.rt.state.start_comparison_candidate());
    assert!(transport.open_calls().is_empty());
    assert_eq!(transport.total_calls(), 0);
    assert!(rt.rt.state.turn_state.pending_turn(THREAD_ROOT).is_none());
    viewport_has_no_overflow(&rt.rt, "attachment-blocked comparison");
    assert!(rt.rt.duplicate_keys().is_empty());
}

#[test]
fn invalid_concurrent_runs_are_disabled_and_active_turn_blocks_compare_action() {
    let _guard = lock_comparison_test();
    let mut active_state = root_fixture();
    let mut running = turn_record(
        THREAD_ROOT,
        "turn-root-active",
        Some(ROOT_TURN),
        "Follow-up still running.",
        "",
    );
    running.status = TurnStatus::Running;
    running.completed_at = None;
    active_state.turns.push(running);
    active_state.thread.active_leaf_turn_id = Some("turn-root-active".to_owned());
    active_state
        .active_path_turn_ids
        .push("turn-root-active".to_owned());
    let transport = Arc::new(ComparisonTransport::new(vec![active_state.clone()]));
    let (state, clock) = base_state(transport.clone(), active_state);
    let mut rt = TestRuntime::new(state, clock, false);
    let compare_button = find_by_key(&rt.rt, &compare_key(THREAD_ROOT, ROOT_TURN));
    assert!(
        compare_button.disabled,
        "Compare must be disabled while a turn is active"
    );
    assert!(
        compare_button
            .description
            .as_deref()
            .is_some_and(|description| description.contains("Wait for the active turn")),
        "{:?}",
        compare_button.description
    );
    assert!(
        !rt.rt
            .state
            .open_comparison(THREAD_ROOT, ROOT_TURN, None, None)
    );
    assert!(transport.open_calls().is_empty());

    let transport = Arc::new(ComparisonTransport::new(vec![root_fixture()]));
    let gate = Gate::new();
    let (sender, receiver) = stream_channel();
    transport.push_open(Some(Arc::clone(&gate)), Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), root_fixture());
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&compare_key(THREAD_ROOT, ROOT_TURN));
    assert!(
        rt.rt
            .state
            .open_comparison(THREAD_ROOT, ROOT_TURN, None, None)
    );
    assert!(rt.rt.state.start_comparison_candidate());
    rt.settle();
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.wait_until("gated candidate starting", |state| {
        state.comparison.phase == ComparisonPhase::Starting
    });
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(
        run.disabled,
        "Run must be disabled while candidate open is in flight"
    );
    assert_eq!(transport.open_calls().len(), 1);
    assert!(!rt.rt.state.start_comparison_candidate());
    rt.rt.update(|state, _| {
        state.draft.replace_text("Concurrent composer text");
    });
    assert!(
        !rt.rt.state.submit_composer(),
        "composer submission must be blocked while comparison is starting"
    );
    assert_eq!(transport.open_calls().len(), 1);

    let escape_key = COMPARE_CLOSE_KEY;
    rt.focus_in(COMPARE_DIALOG_KEY, escape_key);
    rt.press_key(Key::Escape);
    rt.settle();
    assert!(!rt.rt.state.comparison.open);
    assert!(!rt.rt.state.comparison_run_active());
    assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.rt.state.runtime.stream_registration_count() != 0 && Instant::now() < deadline {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
    assert_eq!(transport.open_calls().len(), 1);
    drop(sender);
}

#[test]
fn closing_during_stream_cancels_cleanly_restores_focus_and_ignores_late_packets() {
    let _guard = lock_comparison_test();
    let transport = Arc::new(ComparisonTransport::new(vec![root_fixture()]));
    let (sender, receiver) = stream_channel();
    transport.push_open(None, Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), root_fixture());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&compare_key(THREAD_ROOT, ROOT_TURN));
    rt.focus_in(COMPARE_DIALOG_KEY, COMPARE_RUN_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("streaming before close", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD_ROOT).is_some()
    });
    let request_id = rt
        .rt
        .state
        .comparison
        .request_id
        .expect("active request id");
    let calls = transport.open_calls();
    let client_message_id = calls[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    sender
        .send(sse_chunk(&[
            ev_started(
                THREAD_ROOT,
                "turn-compare-close",
                &client_message_id,
                Some(CANDIDATE_MODEL),
                None,
            ),
            ev_item_started(THREAD_ROOT, "turn-compare-close", "itm-close-candidate"),
            ev_delta(
                THREAD_ROOT,
                "turn-compare-close",
                "itm-close-candidate",
                "Candidate streaming before close.",
            ),
        ]))
        .expect("send streaming chunk");
    rt.wait_until("live candidate before close", |state| {
        state.turn_state.turn(THREAD_ROOT).is_some_and(|live| {
            live.turn_id == "turn-compare-close" && live.status == TurnStatus::Running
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
    assert!(state.turn_state.pending_turn(THREAD_ROOT).is_none());
    assert!(state.turn_state.turn(THREAD_ROOT).is_none());
    assert_eq!(state.runtime.active_request_count(), 0);
    assert!(!state.submission_busy_for_selected());
    assert!(!has_key(&rt.rt, COMPARE_DIALOG_KEY));
    let restored = focused_element(&rt.rt).expect("focus restored after Escape");
    assert!(
        restored.key.as_deref() == Some(compare_key(THREAD_ROOT, ROOT_TURN).as_str()),
        "Escape must restore comparison trigger focus"
    );
    let deadline = Instant::now() + Duration::from_secs(2);
    while transport.interrupt_calls().is_empty() && Instant::now() < deadline {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    let interrupts = transport.interrupt_calls();
    assert_eq!(
        interrupts.len(),
        1,
        "closing during a live stream must send exactly one targeted interrupt"
    );
    assert_eq!(interrupts[0].0, THREAD_ROOT);
    assert_eq!(
        interrupts[0].1.turn_id.as_deref(),
        Some("turn-compare-close"),
        "interrupt must target the bound candidate turn id, never the original turn"
    );

    let generation = rt.rt.state.runtime.generation();
    let late_event = decode_event(
        THREAD_ROOT,
        "turn-compare-close",
        &ev_delta(
            THREAD_ROOT,
            "turn-compare-close",
            "itm-close-candidate",
            "Late stale text.",
        ),
    );
    let changed = rt.rt.state.apply(BackendMsg {
        generation,
        request_id,
        payload: BackendPayload::StreamPacket(StreamPacket {
            thread_id: THREAD_ROOT.to_owned(),
            seq: 9,
            event: late_event,
        }),
    });
    assert!(!changed, "late packet after close must be ignored");
    assert!(rt.rt.state.turn_state.turn(THREAD_ROOT).is_none());
    drop(sender);
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.rt.state.runtime.stream_registration_count() != 0 && Instant::now() < deadline {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
    assert_eq!(transport.open_calls().len(), 1);
}

#[test]
fn thread_switch_dismisses_comparison_and_ignores_late_packets() {
    let _guard = lock_comparison_test();
    let transport = Arc::new(ComparisonTransport::new(vec![
        root_fixture(),
        other_fixture(),
    ]));
    let (sender, receiver) = stream_channel();
    transport.push_open(None, Ok(OpenReply::Channel(receiver)));
    let (state, clock) = base_state(transport.clone(), root_fixture());
    let mut rt = TestRuntime::new(state, clock, false);

    assert!(
        rt.rt
            .state
            .open_comparison(THREAD_ROOT, ROOT_TURN, None, None)
    );
    assert!(rt.rt.state.start_comparison_candidate());
    rt.wait_until("streaming before thread switch", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
            && state.turn_state.pending_turn(THREAD_ROOT).is_some()
    });
    let request_id = rt.rt.state.comparison.request_id.expect("active request");
    let calls = transport.open_calls();
    let client_message_id = calls[0]
        .1
        .client_message_id
        .clone()
        .expect("client message id");
    sender
        .send(sse_chunk(&[
            ev_started(
                THREAD_ROOT,
                "turn-compare-switch",
                &client_message_id,
                Some(CANDIDATE_MODEL),
                None,
            ),
            ev_delta(
                THREAD_ROOT,
                "turn-compare-switch",
                "itm-switch-candidate",
                "Candidate streaming before thread switch.",
            ),
        ]))
        .expect("send switch chunk");
    rt.wait_until("live candidate before switch", |state| {
        state
            .turn_state
            .turn(THREAD_ROOT)
            .is_some_and(|live| live.turn_id == "turn-compare-switch")
    });
    rt.advance(1.0);
    rt.settle();

    rt.rt.update(|state, _| {
        state.select_thread(THREAD_OTHER);
    });
    rt.wait_until("other thread snapshot loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_OTHER)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD_OTHER)
            && state.snapshot_status == LoadState::Ready
    });
    rt.settle();
    let state = &rt.rt.state;
    assert!(!state.comparison.open);
    assert!(!state.comparison_run_active());
    assert!(state.active_streams.is_empty());
    assert!(state.turn_state.pending_turn(THREAD_ROOT).is_none());
    assert!(state.turn_state.turn(THREAD_ROOT).is_none());
    assert!(!has_key(&rt.rt, COMPARE_DIALOG_KEY));
    assert_eq!(state.selected_thread_id.as_deref(), Some(THREAD_OTHER));
    assert!(state.selected_snapshot.is_some());
    assert_eq!(state.runtime.active_request_count(), 0);

    let generation = state.runtime.generation();
    let late_event = decode_event(
        THREAD_ROOT,
        "turn-compare-switch",
        &ev_delta(
            THREAD_ROOT,
            "turn-compare-switch",
            "itm-switch-candidate",
            "Late stale after switch.",
        ),
    );
    assert!(!rt.rt.state.apply(BackendMsg {
        generation,
        request_id,
        payload: BackendPayload::StreamPacket(StreamPacket {
            thread_id: THREAD_ROOT.to_owned(),
            seq: 11,
            event: late_event,
        }),
    }));
    assert!(rt.rt.state.turn_state.turn(THREAD_ROOT).is_none());
    drop(sender);
    let deadline = Instant::now() + Duration::from_secs(2);
    while rt.rt.state.runtime.stream_registration_count() != 0 && Instant::now() < deadline {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
    assert_eq!(transport.open_calls().len(), 1);
}

fn capture_loopback_payload(
    snapshot: ThreadSnapshot,
    thread_id: &'static str,
    turn_id: &'static str,
) -> String {
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let event_chunk = sse_chunk(&[
        ev_started(
            thread_id,
            "turn-loopback-candidate",
            "msg-loopback-candidate",
            Some(CANDIDATE_MODEL),
            None,
        ),
        ev_item_started(
            thread_id,
            "turn-loopback-candidate",
            "itm-loopback-candidate",
        ),
        ev_delta(
            thread_id,
            "turn-loopback-candidate",
            "itm-loopback-candidate",
            "Loopback candidate streaming.",
        ),
    ]);
    let server = TestServer::start_with(vec![TestResponse::streaming(
        200,
        "text/event-stream",
        move |mut writer| {
            let _ = writer.write_chunk(&event_chunk);
            let _ = release_rx.recv();
        },
    )]);
    let url = server.base_url();
    let clock = Arc::new(FakeClock::new(0.0));
    let transport = Arc::new(HttpTransport::from_url(&url).expect("loopback transport"));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(&url)
        .expect("connect loopback comparison runtime");
    let mut state = populate_state(runtime, snapshot);
    state.runtime.set_clock(clock.clone());
    state.turn_state.set_clock(clock.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(
        rt.rt.state.open_comparison(
            thread_id,
            turn_id,
            Some(COMPARE_DIALOG_KEY.to_owned()),
            Some(COMPARE_RUN_KEY.to_owned()),
        ),
        "open loopback comparison"
    );
    assert!(rt.rt.state.start_comparison_candidate());
    rt.wait_until("loopback candidate accepted and streaming", |state| {
        state.comparison.phase == ComparisonPhase::Streaming
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    let body = loop {
        let requests = server.requests();
        if let Some(request) = requests
            .iter()
            .find(|request| request.method == "POST" && request.target.ends_with("/turns"))
        {
            break request.body_text();
        }
        if Instant::now() > deadline {
            panic!("timed out waiting for loopback POST payload; requests={requests:?}");
        }
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    };
    let request_id = rt
        .rt
        .state
        .comparison
        .request_id
        .expect("loopback request id");
    assert!(rt.rt.state.dismiss_comparison().is_some());
    drop(release_tx);
    let deadline = Instant::now() + Duration::from_secs(3);
    while (rt.rt.state.runtime.active_request_count() != 0
        || rt.rt.state.runtime.stream_registration_count() != 0)
        && Instant::now() < deadline
    {
        rt.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
    assert_eq!(rt.rt.state.runtime.stream_registration_count(), 0);
    let _ = request_id;
    drop(server);
    body
}

#[test]
fn candidate_post_wire_json_preserves_explicit_null_root_and_nested_parent_id() {
    let _guard = lock_comparison_test();
    let root_body = capture_loopback_payload(root_fixture(), THREAD_ROOT, ROOT_TURN);
    assert!(
        root_body.contains("\"parentTurnId\":null"),
        "root POST must contain explicit parentTurnId null: {root_body}"
    );
    assert!(
        root_body.contains("\"input\":\"Root prompt question about SQLite WAL mode.\""),
        "{root_body}"
    );
    assert!(
        root_body.contains("\"modelId\":\"opencode-go/glm-5\""),
        "{root_body}"
    );
    assert!(root_body.contains("\"readOnlyMemory\":true"), "{root_body}");
    assert!(
        root_body.contains("\"clientMessageId\":\"desktop-"),
        "{root_body}"
    );
    assert!(!root_body.contains("\"flags\""), "{root_body}");
    assert!(!root_body.contains("\"attachmentIds\""), "{root_body}");

    let nested_body = capture_loopback_payload(nested_fixture(), THREAD_NESTED, NESTED_ORIGINAL);
    assert!(
        nested_body.contains("\"parentTurnId\":\"turn-compare-nested-root\""),
        "nested POST must contain the original parent turn ID: {nested_body}"
    );
    assert!(
        nested_body.contains("\"input\":\"Nested prompt asks about Windows WAL behavior.\""),
        "{nested_body}"
    );
    assert!(
        nested_body.contains("\"modelId\":\"opencode-go/glm-5\""),
        "{nested_body}"
    );
    assert!(
        nested_body.contains("\"readOnlyMemory\":true"),
        "{nested_body}"
    );
    assert!(
        nested_body.contains("\"clientMessageId\":\"desktop-"),
        "{nested_body}"
    );
    assert!(!nested_body.contains("\"flags\""), "{nested_body}");
}

fn scene_state(transport: Arc<ComparisonTransport>) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic scene runtime");
    let mut state = AppState::with_runtime(runtime);
    scenes::compare(&mut state);
    (state, clock)
}

#[test]
fn compare_scene_is_registered_deterministic_isolated_and_light_dark_compact_safe() {
    let _guard = lock_comparison_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "compare"),
        "compare scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "compare"),
        "compare scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(ComparisonTransport::default());
        let (state, clock) = scene_state(transport.clone());
        let math = state.math.clone();
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert!(state.comparison.open);
        assert_eq!(state.comparison.phase, ComparisonPhase::Streaming);
        assert_eq!(
            state.comparison.prior_active_leaf.as_deref(),
            Some("turn-compare-original")
        );
        assert_eq!(
            state.comparison.candidate_turn_id.as_deref(),
            Some("turn-compare-candidate")
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.total_calls(),
            0,
            "compare scene must issue zero transport calls"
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
    viewport_has_no_overflow(&rt.rt, "compare scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in compare scene: {:?}",
        rt.rt.duplicate_keys()
    );
    for key in [
        COMPARE_DIALOG_KEY.to_owned(),
        COMPARE_TITLE_KEY.to_owned(),
        COMPARE_STATUS_KEY.to_owned(),
        COMPARE_ORIGINAL_KEY.to_owned(),
        COMPARE_ORIGINAL_MODEL_KEY.to_owned(),
        COMPARE_ORIGINAL_USAGE_KEY.to_owned(),
        COMPARE_MODELS_KEY.to_owned(),
        compare_model_key(CANDIDATE_MODEL),
        COMPARE_RUN_KEY.to_owned(),
        COMPARE_CLOSE_KEY.to_owned(),
        COMPARE_CANDIDATE_KEY.to_owned(),
        COMPARE_CANDIDATE_MODEL_KEY.to_owned(),
        COMPARE_CANDIDATE_ESCALATION_KEY.to_owned(),
        COMPARE_CANDIDATE_STATUS_KEY.to_owned(),
        compare_approval_card_key("apr_scene_compare"),
        compare_approval_action_key("apr_scene_compare", ToolApprovalDecision::Approve),
    ] {
        assert!(has_key(&rt.rt, &key), "compare scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    assert!(!has_key(&rt.rt, COMPARE_ATTACHMENTS_NOTICE_KEY));
    let joined = texts.join("\n");
    for expected in [
        "Compare models",
        "Original answer",
        "Model: opencode-go/deepseek-v4.1-flash",
        "Tokens: 1,280 in · 342 out · 64 reasoning",
        "The comparison candidate is streaming a Windows-focused bun:sqlite answer beside the saved original.",
        "Model: github-copilot/gpt-5.1",
        "Escalated from opencode-go/glm-5",
        "Approval required",
        "The candidate wants to write a comparison report.",
        "Running candidate…",
        "Close",
    ] {
        assert!(
            joined.contains(expected),
            "compare scene missing {expected:?}:\n{joined}"
        );
    }
    let original_subtree = subtree_text(&rt.rt, COMPARE_ORIGINAL_KEY);
    assert!(original_subtree.contains("Original answer:"));
    assert!(
        original_subtree
            .contains("keeps the comparison focused on Windows backup and WAL behavior.")
    );
    let candidate_subtree = subtree_text(&rt.rt, COMPARE_CANDIDATE_KEY);
    assert!(candidate_subtree.contains("The comparison candidate is streaming a Windows-focused bun:sqlite answer beside the saved original."));
    assert!(candidate_subtree.contains("Model: github-copilot/gpt-5.1"));
    assert!(candidate_subtree.contains("Escalated from opencode-go/glm-5"));
    assert_eq!(
        find_by_key(&rt.rt, COMPARE_STATUS_KEY).text.as_deref(),
        Some("Candidate Streaming (streaming).")
    );
    let run = find_by_key(&rt.rt, COMPARE_RUN_KEY);
    assert!(run.disabled);
    assert!(
        run.description.as_deref().is_some_and(
            |description| description.contains("Wait for the current comparison candidate")
        ),
        "{:?}",
        run.description
    );
    let panel = find_by_key(&rt.rt, COMPARE_DIALOG_KEY);
    assert_eq!(panel.role, "dialog");
    assert!(panel.rect[2] > 0.0 && panel.rect[3] > 0.0);
    let a11y = rt.rt.accessibility_json().to_string();
    for expected in [
        "Compare models",
        "Original answer",
        "Candidate answer",
        "Candidate tool approval required",
    ] {
        assert!(
            a11y.contains(expected),
            "compare accessibility tree missing {expected:?}"
        );
    }

    let (rt_again, keys_again, texts_again) = render_scene(false);
    viewport_has_no_overflow(&rt_again.rt, "deterministic compare scene");
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);

    let (dark_rt, dark_keys, dark_texts) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark compare scene");
    assert_eq!(dark_keys, keys);
    assert_eq!(dark_texts, texts);
    assert!(dark_rt.rt.duplicate_keys().is_empty());

    for size in [(720.0_f32, 640.0_f32), (480.0_f32, 720.0_f32)] {
        let transport = Arc::new(ComparisonTransport::default());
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
            "compact {size:?} compare scene overflowed: {:?}",
            compact_rt.overflow_warnings()
        );
        assert!(
            compact_rt.duplicate_keys().is_empty(),
            "duplicate keys in compact {size:?} compare scene: {:?}",
            compact_rt.duplicate_keys()
        );
        for key in [
            COMPARE_DIALOG_KEY,
            COMPARE_TITLE_KEY,
            COMPARE_STATUS_KEY,
            COMPARE_CLOSE_KEY,
            COMPARE_ORIGINAL_KEY,
            COMPARE_CANDIDATE_KEY,
        ] {
            let element = find_by_key(&compact_rt, key);
            assert!(
                element.rect[2] > 0.0 && element.rect[3] > 0.0,
                "compact {size:?} key {key} must stay visible with non-zero rect: {:?}",
                element.rect
            );
            assert!(
                element.rect[0] >= -0.5 && element.rect[0] + element.rect[2] <= size.0 + 0.5,
                "compact {size:?} key {key} must stay inside viewport: {:?}",
                element.rect
            );
        }
        let panel = find_by_key(&compact_rt, COMPARE_DIALOG_KEY).rect;
        assert!(
            panel[0] >= 0.0 && panel[0] + panel[2] <= size.0 + 0.5,
            "compact {size:?} compare panel must fit: {panel:?}"
        );
        let close_rect = find_by_key(&compact_rt, COMPARE_CLOSE_KEY).rect;
        assert!(
            close_rect[0] >= panel[0] - 0.5
                && close_rect[0] + close_rect[2] <= panel[0] + panel[2] + 0.5,
            "compact {size:?} Close must stay inside the panel: close={close_rect:?} panel={panel:?}"
        );
    }
}
