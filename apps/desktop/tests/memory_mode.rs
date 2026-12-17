mod support;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, ModelCatalog, NullableField, StartTurnRequest, ThreadSnapshot,
    ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
    UpdateThreadMemoryModeRequest,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::drafts::{DraftMap, FileDraftRepository, load_drafts_file, save_drafts_file};
use anvil_desktop::views::composer::{COMPOSER_INPUT_KEY, COMPOSER_NOTE_KEY};
use anvil_desktop::views::sidebar::{LocalDate, draft_key_for};
use anvil_desktop::views::topbar::{
    MEMORY_MODE_ERROR_KEY, MEMORY_MODE_MENU_KEY, MEMORY_MODE_NOTE_KEY, MEMORY_MODE_STATUS_KEY,
    MEMORY_MODE_TRIGGER_KEY, memory_mode_description, memory_mode_label, memory_mode_option_key,
};
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-memory-a";
const THREAD_B: &str = "thread-memory-b";

fn lock_memory_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn thread_summary(id: &str, title: &str, mode: ThreadMemoryMode) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: title.to_owned(),
        memory_mode: mode,
        active_leaf_turn_id: Some(format!("turn-{id}")),
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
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
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
    }
}

fn turn_record(thread_id: &str, turn_id: &str, prompt: &str, answer: &str) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T09:00:05.000Z".to_owned()),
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

fn snapshot_for(thread: &ThreadSummary, prompt: &str, answer: &str) -> ThreadSnapshot {
    let turn_id = thread
        .active_leaf_turn_id
        .clone()
        .unwrap_or_else(|| format!("turn-{}", thread.id));
    ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn_record(&thread.id, &turn_id, prompt, answer)],
        active_path_turn_ids: vec![turn_id],
    }
}

fn unsupported(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

#[derive(Default)]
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
            inner: Mutex::new(GateInner::default()),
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

#[derive(Default)]
struct MemoryModeStep {
    gate: Option<Arc<Gate>>,
    error: Option<&'static str>,
}

#[derive(Default)]
struct MemoryTransportState {
    threads: Vec<ThreadSummary>,
    snapshots: HashMap<String, ThreadSnapshot>,
    memory_steps: VecDeque<MemoryModeStep>,
    create_steps: VecDeque<Result<ThreadSummary, &'static str>>,
    create_thread_calls: Vec<CreateThreadRequest>,
    memory_mode_calls: Vec<(String, ThreadMemoryMode)>,
    open_turn_calls: Vec<(String, StartTurnRequest)>,
    snapshot_calls: Vec<String>,
    list_threads_calls: usize,
    other_calls: usize,
}

#[derive(Clone, Default)]
struct MemoryTransport {
    state: Arc<Mutex<MemoryTransportState>>,
}

impl std::fmt::Debug for MemoryTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MemoryTransport")
            .field("total_calls", &self.total_calls())
            .finish()
    }
}

impl MemoryTransport {
    fn new(threads: Vec<ThreadSummary>, snapshots: Vec<ThreadSnapshot>) -> Self {
        let transport = Self::default();
        {
            let mut state = transport
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            for snapshot in snapshots {
                state.snapshots.insert(snapshot.thread.id.clone(), snapshot);
            }
            state.threads = threads;
        }
        transport
    }

    fn push_memory_mode_gate(&self, gate: Arc<Gate>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .memory_steps
            .push_back(MemoryModeStep {
                gate: Some(gate),
                error: None,
            });
    }

    fn push_memory_mode_error(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .memory_steps
            .push_back(MemoryModeStep {
                gate: None,
                error: Some(reason),
            });
    }

    fn push_create_thread_ok(&self, thread: ThreadSummary) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_steps
            .push_back(Ok(thread));
    }

    fn memory_mode_calls(&self) -> Vec<(String, ThreadMemoryMode)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .memory_mode_calls
            .clone()
    }

    fn create_thread_calls(&self) -> Vec<CreateThreadRequest> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_thread_calls
            .clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }

    fn stored_thread(&self, thread_id: &str) -> Option<ThreadSummary> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .cloned()
    }

    fn total_calls(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.create_thread_calls.len()
            + state.memory_mode_calls.len()
            + state.open_turn_calls.len()
            + state.snapshot_calls.len()
            + state.list_threads_calls
            + state.other_calls
    }
}

impl Transport for MemoryTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("health", "unexpected health call"))
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("catalog", "unexpected catalog call"))
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.list_threads_calls += 1;
        Ok(state.threads.clone())
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.snapshot_calls.push(thread_id.to_owned());
        state
            .snapshots
            .get(thread_id)
            .cloned()
            .ok_or_else(|| unsupported("threadSnapshot", "no scripted snapshot"))
    }

    fn create_thread(&self, request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.create_thread_calls.push(request.clone());
            state.create_steps.pop_front()
        };
        match step {
            Some(Ok(thread)) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.threads.retain(|item| item.id != thread.id);
                state.threads.insert(0, thread.clone());
                Ok(thread)
            }
            Some(Err(reason)) => Err(unsupported("createThread", reason)),
            None => Err(unsupported("createThread", "no scripted create response")),
        }
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state
            .open_turn_calls
            .push((thread_id.to_owned(), request.clone()));
        Err(unsupported("openTurn", "scripted open_turn refusal"))
    }

    fn update_thread_memory_mode(
        &self,
        thread_id: &str,
        request: &UpdateThreadMemoryModeRequest,
    ) -> Result<ThreadSummary, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .memory_mode_calls
                .push((thread_id.to_owned(), request.memory_mode));
            state.memory_steps.pop_front().unwrap_or_default()
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        if let Some(reason) = step.error {
            return Err(unsupported("memoryMode", reason));
        }
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        let Some(thread) = state
            .threads
            .iter_mut()
            .find(|thread| thread.id == thread_id)
        else {
            return Err(unsupported("threadId", "scripted thread not found"));
        };
        thread.memory_mode = request.memory_mode;
        let summary = thread.clone();
        if let Some(snapshot) = state.snapshots.get_mut(thread_id) {
            snapshot.thread = summary.clone();
        }
        Ok(summary)
    }
}

fn base_state(
    transport: Arc<MemoryTransport>,
    threads: Vec<ThreadSummary>,
    selected_thread_id: Option<&str>,
    snapshot: Option<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic memory-mode test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = selected_thread_id.map(str::to_owned);
    state.thread_selection_seq = u64::from(selected_thread_id.is_some());
    state.snapshot_status = if snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.selected_snapshot = snapshot;
    state.startup_suppressed = true;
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

fn trigger_label(rt: &Runtime<AppState>) -> String {
    find_by_key(rt, MEMORY_MODE_TRIGGER_KEY)
        .label
        .unwrap_or_default()
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "anvil-memory-mode-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn drafts_path(&self) -> PathBuf {
        self.path.join("drafts.v1")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn attach_file_persistence(state: &mut AppState, temp: &TempDir) {
    state.attach_draft_repository(Arc::new(FileDraftRepository::new(temp.drafts_path())));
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

    fn settle_frames(&mut self, frames: usize) {
        for _ in 0..frames {
            self.pump();
        }
        self.settle();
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
                    "timed out waiting for {label}; mode={:?} pending_modes={} errors={:?} selected_thread={:?} calls_pending={}",
                    self.rt.state.active_memory_mode(),
                    self.rt.state.pending_memory_modes.len(),
                    self.rt.state.memory_mode_errors,
                    self.rt.state.selected_thread_id,
                    self.rt.state.pending_requests.len(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn wait_for_draft_revision(&mut self, label: &str, min_revision: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            let store = &self.rt.state.draft_store;
            if store.latest_revision() >= min_revision
                && !store.is_saving()
                && store.acked_revision() == store.latest_revision()
                && store.last_error().is_none()
            {
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for draft save ({label}): latest={} acked={} saving={} error={:?}",
                    store.latest_revision(),
                    store.acked_revision(),
                    store.is_saving(),
                    store.last_error()
                );
            }
            std::thread::sleep(Duration::from_millis(5));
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

    fn focus_composer(&mut self) {
        self.click_key(COMPOSER_INPUT_KEY);
        let composer = self
            .rt
            .find_by_role("textbox", "Message composer")
            .expect("composer textbox");
        assert!(composer.focused, "clicking composer must focus its textbox");
    }

    fn type_text(&mut self, text: &str) {
        self.rt.key(KeyEvent {
            key: Key::Text(text.to_owned()),
            mods: rune::Mods::default(),
        });
        self.pump();
    }

    fn plain_enter(&mut self) {
        self.rt.key(KeyEvent::from(Key::Enter));
        self.pump();
    }

    fn press_key(&mut self, key: Key) {
        self.rt.key(KeyEvent {
            key: key.clone(),
            mods: rune::Mods::default(),
        });
        self.rt.key_up(KeyEvent {
            key,
            mods: rune::Mods::default(),
        });
        self.pump();
    }
}

fn render(state: AppState, clock: Arc<FakeClock>, size: (f32, f32), dark: bool) -> TestRuntime {
    let mut rt = TestRuntime::new(state, clock, dark);
    rt.settle_frames(2);
    let _ = size;
    rt
}

fn base_thread_and_snapshot(mode: ThreadMemoryMode) -> (ThreadSummary, ThreadSnapshot) {
    let thread = thread_summary(THREAD_A, "Memory review", mode);
    let snapshot = snapshot_for(
        &thread,
        "How is memory handled?",
        "Memory mode test answer.",
    );
    (thread, snapshot)
}

fn open_memory_menu(rt: &mut TestRuntime) {
    if !rt.rt.state.memory_mode_menu_open {
        rt.click_key(MEMORY_MODE_TRIGGER_KEY);
        assert!(has_key(&rt.rt, MEMORY_MODE_MENU_KEY));
    }
}

fn choose_mode_from_ui(rt: &mut TestRuntime, mode: ThreadMemoryMode) {
    open_memory_menu(rt);
    rt.click_key(&memory_mode_option_key(mode));
}

#[test]
fn client_memory_mode_route_round_trips_all_modes_and_encodes_thread() {
    let thread = r#"{"id":"thread/a b","userId":"local","projectId":null,"title":"Thread","memoryMode":"read_only","activeLeafTurnId":null,"createdAt":"2026-12-17T10:00:00.000Z","updatedAt":"2026-12-17T10:05:00.000Z"}"#;
    let incognito = thread.replace("read_only", "incognito");
    let full = thread.replace("read_only", "full");
    let server = TestServer::start(vec![
        CannedResponse::json(200, format!(r#"{{"thread":{thread}}}"#)),
        CannedResponse::json(200, format!(r#"{{"thread":{incognito}}}"#)),
        CannedResponse::json(200, format!(r#"{{"thread":{full}}}"#)),
        CannedResponse::json(404, r#"{"error":"NotFound","message":"Thread not found"}"#),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");

    for (mode, expected) in [
        (ThreadMemoryMode::ReadOnly, ThreadMemoryMode::ReadOnly),
        (ThreadMemoryMode::Incognito, ThreadMemoryMode::Incognito),
        (ThreadMemoryMode::Full, ThreadMemoryMode::Full),
    ] {
        let updated = client
            .update_thread_memory_mode(
                "thread/a b",
                &UpdateThreadMemoryModeRequest { memory_mode: mode },
            )
            .expect("memory mode response");
        assert_eq!(updated.id, "thread/a b");
        assert_eq!(updated.memory_mode, expected);
    }
    let missing = client
        .update_thread_memory_mode(
            "thread/a b",
            &UpdateThreadMemoryModeRequest {
                memory_mode: ThreadMemoryMode::Full,
            },
        )
        .expect_err("404 must fail");
    match missing {
        ClientError::Http(http) => assert_eq!(http.status, 404),
        other => panic!("expected HTTP 404 error, got {other:?}"),
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    for (index, wire) in ["read_only", "incognito", "full"].iter().enumerate() {
        assert_eq!(requests[index].method, "PATCH");
        assert_eq!(
            requests[index].target,
            "/api/threads/thread%2Fa%20b/memory-mode"
        );
        assert_eq!(
            requests[index].body_text(),
            format!(r#"{{"memoryMode":"{wire}"}}"#)
        );
    }
}

#[test]
fn existing_thread_all_modes_use_memory_route_and_apply_acknowledged_mode() {
    let _guard = lock_memory_test();
    let (thread, snapshot) = base_thread_and_snapshot(ThreadMemoryMode::Full);
    let other = thread_summary(THREAD_B, "Other thread", ThreadMemoryMode::Full);
    let transport = Arc::new(MemoryTransport::new(
        vec![thread.clone(), other.clone()],
        vec![
            snapshot.clone(),
            snapshot_for(&other, "Other prompt", "Other answer."),
        ],
    ));
    let (state, clock) = base_state(
        transport.clone(),
        vec![thread.clone(), other.clone()],
        Some(THREAD_A),
        Some(snapshot.clone()),
    );
    let mut rt = render(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Memory on");
    assert!(!has_key(&rt.rt, MEMORY_MODE_MENU_KEY));

    open_memory_menu(&mut rt);
    for mode in [
        ThreadMemoryMode::Full,
        ThreadMemoryMode::ReadOnly,
        ThreadMemoryMode::Incognito,
    ] {
        let key = memory_mode_option_key(mode);
        assert!(has_key(&rt.rt, &key), "missing option {key}");
        let option = find_by_key(&rt.rt, &key);
        assert!(
            option
                .label
                .as_deref()
                .is_some_and(|label| label.contains(memory_mode_label(mode))),
            "option label for {mode:?}: {:?}",
            option.label
        );
        assert!(
            option
                .description
                .as_deref()
                .is_some_and(|text| text.contains(memory_mode_description(mode))),
            "option description for {mode:?}: {:?}",
            option.description
        );
    }
    let menu_text = all_text(&rt.rt);
    assert!(menu_text.contains("Memory for this chat"), "{menu_text}");
    assert!(
        menu_text.contains("Server chat history is separate"),
        "{menu_text}"
    );
    let initial_text = rt.rt.state.active_memory_mode();
    assert_eq!(initial_text, ThreadMemoryMode::Full);

    rt.click_key(&memory_mode_option_key(ThreadMemoryMode::ReadOnly));
    rt.wait_until("read_only acknowledged", |state| {
        state.active_memory_mode() == ThreadMemoryMode::ReadOnly
            && state.pending_memory_modes.is_empty()
            && transport.memory_mode_calls().len() == 1
    });
    assert_eq!(
        transport.memory_mode_calls(),
        vec![(THREAD_A.to_owned(), ThreadMemoryMode::ReadOnly)]
    );
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Read-only");
    assert!(
        find_by_key(&rt.rt, MEMORY_MODE_TRIGGER_KEY).focused,
        "choosing a memory mode must return focus to the memory-mode trigger"
    );
    assert_eq!(
        transport.stored_thread(THREAD_A).unwrap().memory_mode,
        ThreadMemoryMode::ReadOnly
    );
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .thread
            .memory_mode,
        ThreadMemoryMode::ReadOnly
    );
    assert_eq!(
        rt.rt
            .state
            .threads
            .as_ref()
            .unwrap()
            .iter()
            .find(|thread| thread.id == THREAD_B)
            .unwrap()
            .memory_mode,
        ThreadMemoryMode::Full,
        "other threads must not change"
    );
    assert!(!has_key(&rt.rt, MEMORY_MODE_MENU_KEY));

    choose_mode_from_ui(&mut rt, ThreadMemoryMode::Full);
    rt.wait_until("full acknowledged", |state| {
        state.active_memory_mode() == ThreadMemoryMode::Full
            && state.pending_memory_modes.is_empty()
            && transport.memory_mode_calls().len() == 2
    });
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Memory on");
    assert_eq!(
        transport.memory_mode_calls().last().cloned(),
        Some((THREAD_A.to_owned(), ThreadMemoryMode::Full))
    );

    choose_mode_from_ui(&mut rt, ThreadMemoryMode::Incognito);
    rt.wait_until("incognito acknowledged", |state| {
        state.active_memory_mode() == ThreadMemoryMode::Incognito
            && state.pending_memory_modes.is_empty()
            && transport.memory_mode_calls().len() == 3
    });
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Incognito");
    assert!(
        rt.rt.state.is_draft_incognito(),
        "acknowledged incognito must protect the thread draft scope"
    );
    let note = all_text(&rt.rt);
    assert!(
        note.contains("Incognito draft · kept in memory only · server history is separate"),
        "{note}"
    );
    assert!(!has_key(&rt.rt, MEMORY_MODE_STATUS_KEY));
    assert!(!has_key(&rt.rt, MEMORY_MODE_ERROR_KEY));

    open_memory_menu(&mut rt);
    assert!(has_key(&rt.rt, MEMORY_MODE_MENU_KEY));
    rt.press_key(Key::Escape);
    rt.settle_frames(2);
    assert!(!rt.rt.state.memory_mode_menu_open);
    assert!(
        find_by_key(&rt.rt, MEMORY_MODE_TRIGGER_KEY).focused,
        "Escape must close the memory menu and return focus to the trigger"
    );
}

#[test]
fn rejected_memory_mode_preserves_label_summary_and_draft_and_shows_error() {
    let _guard = lock_memory_test();
    let (thread, snapshot) = base_thread_and_snapshot(ThreadMemoryMode::Full);
    let transport = Arc::new(MemoryTransport::new(
        vec![thread.clone()],
        vec![snapshot.clone()],
    ));
    let temp = TempDir::new("reject");
    save_drafts_file(
        &temp.drafts_path(),
        &DraftMap::from([(
            draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None),
            "Draft survives rejection.".to_owned(),
        )]),
    )
    .unwrap();
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![thread.clone()],
        Some(THREAD_A),
        Some(snapshot.clone()),
    );
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(rt.rt.state.draft.text, "Draft survives rejection.");
    transport.push_memory_mode_error("simulated memory mode refusal");

    choose_mode_from_ui(&mut rt, ThreadMemoryMode::Incognito);
    rt.wait_until("memory mode rejection shown", |state| {
        state.pending_memory_modes.is_empty()
            && state
                .memory_mode_error()
                .is_some_and(|error| error.contains("simulated memory mode refusal"))
    });
    assert_eq!(rt.rt.state.active_memory_mode(), ThreadMemoryMode::Full);
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Memory on");
    assert!(!rt.rt.state.is_draft_incognito());
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .thread
            .memory_mode,
        ThreadMemoryMode::Full
    );
    assert_eq!(
        rt.rt.state.threads.as_ref().unwrap()[0].memory_mode,
        ThreadMemoryMode::Full
    );
    assert_eq!(
        rt.rt.state.draft.text, "Draft survives rejection.",
        "rejection must preserve the in-memory draft"
    );
    assert_eq!(
        load_drafts_file(&temp.drafts_path())
            .get(&draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None))
            .map(String::as_str),
        Some("Draft survives rejection."),
        "rejection must not drop the persisted draft"
    );
    let error_element = find_by_key(&rt.rt, MEMORY_MODE_ERROR_KEY);
    assert_eq!(error_element.role, "status");
    assert!(
        error_element
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Could not change memory mode:")
                && text.contains("simulated memory mode refusal")),
        "{:?}",
        error_element.text
    );

    choose_mode_from_ui(&mut rt, ThreadMemoryMode::ReadOnly);
    rt.wait_until("retry after rejection succeeds", |state| {
        state.active_memory_mode() == ThreadMemoryMode::ReadOnly
            && state.pending_memory_modes.is_empty()
            && state.memory_mode_error().is_none()
    });
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Read-only");
    assert!(!has_key(&rt.rt, MEMORY_MODE_ERROR_KEY));
}

#[test]
fn new_chat_all_modes_carry_on_first_send_and_incognito_never_persists() {
    let _guard = lock_memory_test();
    for mode in [
        ThreadMemoryMode::Full,
        ThreadMemoryMode::ReadOnly,
        ThreadMemoryMode::Incognito,
    ] {
        let temp = TempDir::new(mode_wire(mode));
        let transport = Arc::new(MemoryTransport::new(Vec::new(), Vec::new()));
        let created_summary = thread_summary(
            &format!("thread-created-{}", mode_wire(mode)),
            "Created from new chat",
            mode,
        );
        transport.push_create_thread_ok(created_summary.clone());
        let (mut state, clock) = base_state(transport.clone(), Vec::new(), None, None);
        state.startup_suppressed = false;
        attach_file_persistence(&mut state, &temp);
        let mut rt = render(state, clock, DEFAULT_WINDOW_SIZE, false);
        assert_eq!(trigger_label(&rt.rt), "Memory mode: Memory on");
        assert!(!rt.rt.state.is_draft_incognito());

        choose_mode_from_ui(&mut rt, mode);
        rt.settle_frames(2);
        assert_eq!(rt.rt.state.active_memory_mode(), mode);
        assert_eq!(
            trigger_label(&rt.rt),
            format!("Memory mode: {}", memory_mode_label(mode))
        );
        assert!(
            find_by_key(&rt.rt, MEMORY_MODE_TRIGGER_KEY).focused,
            "selecting a new-chat memory mode must return focus to the trigger"
        );
        assert_eq!(
            rt.rt.state.is_draft_incognito(),
            mode == ThreadMemoryMode::Incognito
        );
        assert!(
            transport.memory_mode_calls().is_empty(),
            "new chat mode selection must not PATCH an existing thread"
        );
        assert!(
            transport.create_thread_calls().is_empty(),
            "new chat mode selection must not create a thread"
        );

        let prompt = format!("First prompt for {}", mode_wire(mode));
        let draft_revision_before = rt.rt.state.draft_store.latest_revision();
        rt.focus_composer();
        rt.type_text(&prompt);
        rt.settle_frames(2);
        if mode == ThreadMemoryMode::Incognito {
            assert!(
                all_text(&rt.rt).contains("server history is separate"),
                "{}",
                all_text(&rt.rt)
            );
            assert_eq!(
                rt.rt.state.draft_store.latest_revision(),
                draft_revision_before,
                "incognito new-chat typing must not queue persistence"
            );
            let raw = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
            assert!(
                !raw.contains(&prompt) && !raw.contains("incognito"),
                "incognito new-chat text leaked to disk: {raw}"
            );
        }
        rt.plain_enter();
        rt.wait_until("created thread from first send", |state| {
            state.selected_thread_id.as_deref() == Some(created_summary.id.as_str())
                && !transport.create_thread_calls().is_empty()
                && state.active_sends.is_empty()
                && state.pending_memory_modes.is_empty()
        });

        let create_calls = transport.create_thread_calls();
        assert_eq!(create_calls.len(), 1, "one create request for {mode:?}");
        assert_eq!(create_calls[0].title, None);
        assert_eq!(create_calls[0].memory_mode, Some(mode));
        assert_eq!(create_calls[0].project_id, NullableField::Null);
        assert!(
            transport.memory_mode_calls().is_empty(),
            "creating a thread carries the mode instead of PATCHing"
        );
        assert_eq!(
            trigger_label(&rt.rt),
            format!("Memory mode: {}", memory_mode_label(mode))
        );
        let created_key = draft_key_for(DEFAULT_SERVER_URL, Some(&created_summary.id), None);
        assert_eq!(rt.rt.state.draft_key(), created_key);
        if mode == ThreadMemoryMode::Incognito {
            assert!(rt.rt.state.is_draft_incognito());
            let raw = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
            assert!(
                !raw.contains(&prompt) && !raw.contains("First prompt for incognito"),
                "incognito first-send text leaked to disk: {raw}"
            );
            assert_eq!(
                rt.rt.state.draft_store.latest_revision(),
                draft_revision_before,
                "incognito first send must not queue draft persistence"
            );
        } else if mode == ThreadMemoryMode::ReadOnly {
            assert!(!rt.rt.state.is_draft_incognito());
            rt.wait_for_draft_revision(
                "read_only draft persists before send",
                draft_revision_before + 1,
            );
        }
    }
}

fn mode_wire(mode: ThreadMemoryMode) -> &'static str {
    match mode {
        ThreadMemoryMode::Full => "full",
        ThreadMemoryMode::ReadOnly => "read_only",
        ThreadMemoryMode::Incognito => "incognito",
    }
}

#[test]
fn inactive_thread_memory_mode_response_cannot_alter_current_label() {
    let _guard = lock_memory_test();
    let (thread_a, snapshot_a) = base_thread_and_snapshot(ThreadMemoryMode::Full);
    let thread_b = thread_summary(THREAD_B, "Private thread", ThreadMemoryMode::Incognito);
    let snapshot_b = snapshot_for(&thread_b, "Private prompt", "Private answer.");
    let transport = Arc::new(MemoryTransport::new(
        vec![thread_a.clone(), thread_b.clone()],
        vec![snapshot_a.clone(), snapshot_b.clone()],
    ));
    let (state, clock) = base_state(
        transport.clone(),
        vec![thread_a.clone(), thread_b.clone()],
        Some(THREAD_A),
        Some(snapshot_a.clone()),
    );
    let mut rt = render(state, clock, DEFAULT_WINDOW_SIZE, false);

    let gate = Gate::new();
    transport.push_memory_mode_gate(gate.clone());
    choose_mode_from_ui(&mut rt, ThreadMemoryMode::ReadOnly);
    assert!(
        gate.wait_started(Duration::from_secs(5)),
        "memory mode request must reach transport"
    );
    rt.wait_until("read_only pending visible", |state| {
        state.memory_mode_pending_for_selected() == Some(ThreadMemoryMode::ReadOnly)
            && state.active_memory_mode() == ThreadMemoryMode::Full
    });
    assert_eq!(
        trigger_label(&rt.rt),
        "Memory mode: Memory on",
        "label must not change optimistically before acknowledgement"
    );
    assert!(
        all_text(&rt.rt).contains("Updating memory mode to Read-only"),
        "{}",
        all_text(&rt.rt)
    );

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread(THREAD_B));
    });
    rt.settle_frames(2);
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_B));
    assert_eq!(
        rt.rt.state.active_memory_mode(),
        ThreadMemoryMode::Incognito,
        "selected thread B keeps its acknowledged mode while A is in flight"
    );
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Incognito");
    assert!(!has_key(&rt.rt, MEMORY_MODE_STATUS_KEY));

    gate.release();
    rt.wait_until("inactive thread A response applied to its scope", |state| {
        state.pending_memory_modes.is_empty()
            && transport.memory_mode_calls().len() == 1
            && state.threads.as_ref().is_some_and(|threads| {
                threads.iter().any(|thread| {
                    thread.id == THREAD_A && thread.memory_mode == ThreadMemoryMode::ReadOnly
                })
            })
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD_B
                    && snapshot.thread.memory_mode == ThreadMemoryMode::Incognito
            })
    });
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some(THREAD_B),
        "late response must not change selection"
    );
    assert_eq!(
        rt.rt.state.active_memory_mode(),
        ThreadMemoryMode::Incognito
    );
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Incognito");
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .thread
            .memory_mode,
        ThreadMemoryMode::Incognito,
        "inactive response cannot alter the current snapshot header"
    );
    assert_eq!(
        transport.memory_mode_calls(),
        vec![(THREAD_A.to_owned(), ThreadMemoryMode::ReadOnly)]
    );
    assert!(
        transport.snapshot_calls().iter().any(|id| id == THREAD_B),
        "selecting B must load B's snapshot after A's blocked request releases: {:?}",
        transport.snapshot_calls()
    );
    assert!(rt.rt.state.memory_mode_errors.is_empty() && !has_key(&rt.rt, MEMORY_MODE_ERROR_KEY));
}

#[test]
fn switching_modes_during_inflight_request_applies_latest_acknowledged_mode() {
    let _guard = lock_memory_test();
    let (thread, snapshot) = base_thread_and_snapshot(ThreadMemoryMode::Full);
    let transport = Arc::new(MemoryTransport::new(
        vec![thread.clone()],
        vec![snapshot.clone()],
    ));
    let (state, clock) = base_state(
        transport.clone(),
        vec![thread.clone()],
        Some(THREAD_A),
        Some(snapshot.clone()),
    );
    let mut rt = render(state, clock, DEFAULT_WINDOW_SIZE, false);

    let gate = Gate::new();
    transport.push_memory_mode_gate(gate.clone());
    choose_mode_from_ui(&mut rt, ThreadMemoryMode::ReadOnly);
    assert!(gate.wait_started(Duration::from_secs(5)));
    rt.wait_until("first mode request pending", |state| {
        state.memory_mode_pending_for_selected() == Some(ThreadMemoryMode::ReadOnly)
    });

    choose_mode_from_ui(&mut rt, ThreadMemoryMode::Incognito);
    rt.settle_frames(2);
    assert_eq!(
        rt.rt.state.memory_mode_pending_for_selected(),
        Some(ThreadMemoryMode::Incognito),
        "latest pending mode must be shown while older request remains in flight"
    );
    assert_eq!(
        rt.rt.state.queued_memory_modes.get(THREAD_A),
        Some(&ThreadMemoryMode::Incognito),
        "switching during an active request must queue the latest mode"
    );
    assert_eq!(transport.memory_mode_calls().len(), 1);
    assert_eq!(rt.rt.state.active_memory_mode(), ThreadMemoryMode::Full);
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Memory on");
    assert_eq!(
        rt.rt.state.pending_memory_modes.len(),
        1,
        "only one memory-mode request may be in flight for a thread"
    );

    gate.release();
    rt.wait_until("both acknowledgements applied in order", |state| {
        state.pending_memory_modes.is_empty()
            && transport.memory_mode_calls().len() == 2
            && state.active_memory_mode() == ThreadMemoryMode::Incognito
    });
    assert_eq!(
        transport.memory_mode_calls(),
        vec![
            (THREAD_A.to_owned(), ThreadMemoryMode::ReadOnly),
            (THREAD_A.to_owned(), ThreadMemoryMode::Incognito),
        ]
    );
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Incognito");
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .unwrap()
            .thread
            .memory_mode,
        ThreadMemoryMode::Incognito
    );
}

#[test]
fn incognito_thread_mode_removes_saved_draft_copy_and_relaunch_has_no_secret_text() {
    let _guard = lock_memory_test();
    let temp = TempDir::new("incognito-relaunch");
    let (thread_a, snapshot_a) = base_thread_and_snapshot(ThreadMemoryMode::Full);
    let thread_b = thread_summary(THREAD_B, "Normal thread", ThreadMemoryMode::Full);
    let snapshot_b = snapshot_for(&thread_b, "Normal prompt", "Normal answer.");
    let scope_a = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    let scope_b = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    save_drafts_file(
        &temp.drafts_path(),
        &DraftMap::from([
            (scope_a.clone(), "Saved thread A secret".to_owned()),
            (scope_b.clone(), "Normal thread B draft".to_owned()),
        ]),
    )
    .unwrap();
    let transport = Arc::new(MemoryTransport::new(
        vec![thread_a.clone(), thread_b.clone()],
        vec![snapshot_a.clone(), snapshot_b.clone()],
    ));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![thread_a.clone(), thread_b.clone()],
        Some(THREAD_A),
        Some(snapshot_a.clone()),
    );
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(rt.rt.state.draft.text, "Saved thread A secret");

    rt.rt.update(|state, _tx| {
        state.set_draft_text("Saved thread A secret plus incognito only detail");
    });
    rt.wait_for_draft_revision("pre-incognito draft saved", 1);
    let raw_before = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
    assert!(raw_before.contains("Saved thread A secret plus incognito only detail"));
    assert!(raw_before.contains("Normal thread B draft"));

    choose_mode_from_ui(&mut rt, ThreadMemoryMode::Incognito);
    rt.wait_until("incognito acknowledged and saved copy removed", |state| {
        state.active_memory_mode() == ThreadMemoryMode::Incognito
            && state.pending_memory_modes.is_empty()
            && state.is_draft_incognito()
            && state.draft_store.acked_revision() == state.draft_store.latest_revision()
            && !state.draft_store.is_saving()
            && !load_drafts_file(&temp.drafts_path()).contains_key(&scope_a)
    });
    let revision_after_cleanup = rt.rt.state.draft_store.latest_revision();
    assert!(
        revision_after_cleanup >= 2,
        "removing the saved incognito copy must schedule a persistence rewrite"
    );
    assert_eq!(
        rt.rt.state.draft.text, "Saved thread A secret plus incognito only detail",
        "session draft text stays in memory only"
    );
    assert!(
        all_text(&rt.rt)
            .contains("Incognito draft · kept in memory only · server history is separate"),
        "{}",
        all_text(&rt.rt)
    );
    let raw_after = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
    assert!(!raw_after.contains("Saved thread A secret"), "{raw_after}");
    assert!(!raw_after.contains("incognito only detail"), "{raw_after}");
    assert!(
        !raw_after.contains(&scope_a),
        "incognito scope key leaked: {raw_after}"
    );
    assert!(raw_after.contains("Normal thread B draft"), "{raw_after}");
    assert!(
        load_drafts_file(&temp.drafts_path()).contains_key(&scope_b),
        "normal drafts must survive incognito cleanup"
    );

    rt.rt.update(|state, _tx| {
        state.set_draft_text("Incognito secret session edit only");
    });
    rt.settle_frames(4);
    assert_eq!(
        rt.rt.state.draft_store.latest_revision(),
        revision_after_cleanup,
        "further incognito edits must not queue any persistence write"
    );
    let raw_edit = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
    assert!(
        !raw_edit.contains("Incognito secret session edit only")
            && !raw_edit.contains("incognito only detail")
            && !raw_edit.contains("Saved thread A secret"),
        "incognito text leaked to draft file: {raw_edit}"
    );
    drop(rt);

    // Relaunch with the server now reporting incognito restores only normal drafts.
    let relaunch_thread_a = {
        let mut thread = thread_summary(THREAD_A, "Memory review", ThreadMemoryMode::Incognito);
        thread.active_leaf_turn_id = Some(format!("turn-{THREAD_A}"));
        thread
    };
    let relaunch_snapshot_a = snapshot_for(
        &relaunch_thread_a,
        "How is memory handled?",
        "Memory mode test answer.",
    );
    let transport2 = Arc::new(MemoryTransport::new(
        vec![relaunch_thread_a.clone(), thread_b.clone()],
        vec![relaunch_snapshot_a.clone(), snapshot_b.clone()],
    ));
    let (mut relaunched, clock2) = base_state(
        transport2.clone(),
        vec![relaunch_thread_a, thread_b.clone()],
        None,
        None,
    );
    attach_file_persistence(&mut relaunched, &temp);
    let mut rt2 = render(relaunched, clock2, DEFAULT_WINDOW_SIZE, false);
    rt2.rt.update(|state, _tx| {
        assert!(state.select_thread(THREAD_A));
    });
    rt2.wait_until("relaunched incognito thread loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_A)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD_A)
    });
    assert_eq!(
        rt2.rt.state.active_memory_mode(),
        ThreadMemoryMode::Incognito
    );
    assert!(rt2.rt.state.is_draft_incognito());
    assert_eq!(
        rt2.rt.state.draft.text, "",
        "incognito draft text must never be restored after relaunch"
    );
    let raw_relaunch = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
    assert!(
        !raw_relaunch.contains("Saved thread A secret"),
        "{raw_relaunch}"
    );
    assert!(!raw_relaunch.contains("incognito"), "{raw_relaunch}");
    assert!(
        raw_relaunch.contains("Normal thread B draft"),
        "{raw_relaunch}"
    );

    rt2.rt.update(|state, _tx| {
        assert!(state.select_thread(THREAD_B));
    });
    rt2.wait_until("normal thread draft restored", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == THREAD_B)
    });
    assert!(!rt2.rt.state.is_draft_incognito());
    assert_eq!(rt2.rt.state.draft.text, "Normal thread B draft");
}

#[test]
fn memory_mode_scene_is_registered_deterministic_isolated_and_renders_modes_and_copy() {
    let _guard = lock_memory_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "memory-mode"),
        "memory-mode scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES
            .iter()
            .any(|(name, _)| *name == "memory-mode"),
        "memory-mode scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(MemoryTransport::new(Vec::new(), Vec::new()));
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::memory_mode(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(
            state.selected_thread_id.as_deref(),
            Some("thread-memory-selected")
        );
        assert!(state.memory_mode_menu_open);
        assert_eq!(state.active_memory_mode(), ThreadMemoryMode::Incognito);
        let mut rt = TestRuntime::new(state, clock, dark);
        rt.settle_frames(6);
        assert_eq!(
            transport.total_calls(),
            0,
            "memory-mode scene must make zero network requests"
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
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "memory-mode scene overflowed: {:?}",
        rt.rt.overflow_warnings()
    );
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in memory-mode scene: {:?}",
        rt.rt.duplicate_keys()
    );
    for key in [
        MEMORY_MODE_TRIGGER_KEY.to_owned(),
        MEMORY_MODE_MENU_KEY.to_owned(),
        MEMORY_MODE_NOTE_KEY.to_owned(),
        "memory-mode-heading".to_owned(),
        "memory-mode-scope".to_owned(),
        memory_mode_option_key(ThreadMemoryMode::Full),
        memory_mode_option_key(ThreadMemoryMode::ReadOnly),
        memory_mode_option_key(ThreadMemoryMode::Incognito),
        COMPOSER_NOTE_KEY.to_owned(),
    ] {
        assert!(has_key(&rt.rt, &key), "memory-mode scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    assert_eq!(trigger_label(&rt.rt), "Memory mode: Incognito");
    assert_eq!(
        find_by_key(&rt.rt, "memory-mode-trigger-label")
            .text
            .as_deref(),
        Some("Incognito")
    );
    for mode in [
        ThreadMemoryMode::Full,
        ThreadMemoryMode::ReadOnly,
        ThreadMemoryMode::Incognito,
    ] {
        let key = memory_mode_option_key(mode);
        let option = find_by_key(&rt.rt, &key);
        assert!(
            option
                .label
                .as_deref()
                .is_some_and(|label| label.contains(memory_mode_label(mode))),
            "{mode:?} option label: {:?}",
            option.label
        );
        assert!(has_key(&rt.rt, &format!("{key}-title")));
        assert!(has_key(&rt.rt, &format!("{key}-description")));
        assert!(
            has_key(&rt.rt, &format!("{key}-selected")) == (mode == ThreadMemoryMode::Incognito),
            "selected marker must appear only on incognito: {mode:?}"
        );
        assert_eq!(
            find_by_key(&rt.rt, &format!("{key}-title")).text.as_deref(),
            Some(if mode == ThreadMemoryMode::Incognito {
                "Incognito · Selected"
            } else {
                memory_mode_label(mode)
            })
        );
    }
    let joined = texts.join("\n");
    for expected in [
        "Memory for this chat",
        "Server chat history is separate",
        "Incognito drafts are kept in memory only",
        "No personal memory is read or saved",
        "Memory on",
        "Read-only",
        "Incognito",
        "Incognito draft · kept in memory only · server history is separate",
    ] {
        assert!(
            joined.contains(expected),
            "memory-mode scene missing {expected:?}:\n{joined}"
        );
    }
    let composer_note = find_by_key(&rt.rt, COMPOSER_NOTE_KEY);
    assert_eq!(
        composer_note.text.as_deref(),
        Some("Incognito draft · kept in memory only · server history is separate")
    );
    let (_, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    let (dark_rt, _, _) = render_scene(true);
    assert!(
        dark_rt.rt.overflow_warnings().is_empty(),
        "dark memory-mode scene overflowed: {:?}",
        dark_rt.rt.overflow_warnings()
    );
    let dark_keys = dark_rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    assert_eq!(dark_keys, keys);

    // Compact viewport check keeps the top-bar memory menu bounded and warning-free.
    let compact_transport = Arc::new(MemoryTransport::new(Vec::new(), Vec::new()));
    let compact_clock = Arc::new(FakeClock::new(0.0));
    let mut compact_runtime =
        RuntimeState::with_transport_and_clock(compact_transport.clone(), compact_clock.clone());
    compact_runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect compact scene runtime");
    let mut compact_state = AppState::with_runtime(compact_runtime);
    scenes::memory_mode(&mut compact_state);
    let mut compact_rt = app()
        .wheel_glide(false)
        .with_state(compact_state)
        .headless_runtime((720.0, 640.0), Env::new(false, 1.0));
    compact_rt.frame(0.0);
    compact_rt.settle_all();
    compact_rt.frame(1.0 / 60.0);
    for _ in 0..6 {
        compact_rt.frame(1.0 / 60.0);
    }
    compact_rt.settle_all();
    compact_rt.frame(1.0 / 60.0);
    assert_eq!(
        compact_transport.total_calls(),
        0,
        "compact memory-mode scene must make zero network requests"
    );
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact memory-mode scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    for key in [
        MEMORY_MODE_TRIGGER_KEY,
        MEMORY_MODE_MENU_KEY,
        MEMORY_MODE_NOTE_KEY,
        COMPOSER_NOTE_KEY,
    ] {
        assert!(
            has_key(&compact_rt, key),
            "compact memory-mode scene missing key {key}"
        );
    }
    for mode in [
        ThreadMemoryMode::Full,
        ThreadMemoryMode::ReadOnly,
        ThreadMemoryMode::Incognito,
    ] {
        let key = memory_mode_option_key(mode);
        let option = find_by_key(&compact_rt, &key);
        assert!(
            option.rect[2] > 0.0 && option.rect[3] > 0.0,
            "compact option {key} must stay visible with a clickable rect: {:?}",
            option.rect
        );
    }
    assert_eq!(trigger_label(&compact_rt), "Memory mode: Incognito");
}
