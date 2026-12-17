mod support;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, ForkThreadRequest, InterruptTurnRequest, ModelCatalog,
    RevertThreadRequest, StartTurnRequest, SteerTurnRequest, ThreadSnapshot, ThreadSummary,
    TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus, UpdateThreadRequest,
};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, ItemDisplayRole, ItemEnvelope, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, DeleteTarget, LoadState, RenameTarget,
    SceneMode,
};
use anvil_desktop::drafts::{
    APP_DIR_ID, FileDraftRepository, drafts_path_for_dirs, load_drafts_file,
};
use anvil_desktop::theme::AnvilKit;
use anvil_desktop::views::sidebar::{
    LocalDate, draft_key_for, thread_action_error_key, thread_actions_key,
    thread_delete_cancel_key, thread_delete_confirm_key, thread_delete_open_key,
    thread_delete_panel_key, thread_delete_reason_key, thread_menu_key, thread_rename_cancel_key,
    thread_rename_input_key, thread_rename_open_key, thread_rename_panel_key,
    thread_rename_save_key, thread_row_key,
};
use anvil_desktop::worker::{
    BackendMsg, BackendPayload, BackendReply, DEFAULT_SERVER_URL, FakeClock, RuntimeState,
    StreamPacket, Transport, TurnStream,
};
use anvil_desktop::{app, app_spec, scenes};
use rune::dirs::AppDirs;
use rune::{Env, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-manage-alpha";
const THREAD_B: &str = "thread-manage-beta";
const TURN_A: &str = "turn-manage-alpha";
const TURN_B: &str = "turn-manage-beta";

fn lock_thread_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn thread_summary(
    id: &str,
    title: &str,
    updated_at: &str,
    active_leaf_turn_id: Option<&str>,
) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        updated_at: updated_at.to_owned(),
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

fn snapshot_for(
    summary: &ThreadSummary,
    turn_id: &str,
    prompt: &str,
    answer: &str,
) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: summary.clone(),
        turns: vec![turn_record(&summary.id, turn_id, prompt, answer)],
        active_path_turn_ids: vec![turn_id.to_owned()],
    }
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

struct RenameStep {
    gate: Option<Gate>,
    result: Result<ThreadSummary, &'static str>,
}

struct DeleteStep {
    gate: Option<Gate>,
    result: Result<(), &'static str>,
}

struct SnapshotStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

#[derive(Default)]
struct ThreadTransportState {
    threads: Vec<ThreadSummary>,
    snapshots: HashMap<String, ThreadSnapshot>,
    update_calls: Vec<(String, UpdateThreadRequest)>,
    delete_calls: Vec<String>,
    update_steps: VecDeque<RenameStep>,
    delete_steps: VecDeque<DeleteStep>,
    snapshot_calls: Vec<String>,
    snapshot_steps: VecDeque<SnapshotStep>,
    threads_calls: usize,
    threads_gates: VecDeque<Option<Gate>>,
    other_calls: usize,
}

#[derive(Clone, Default)]
struct ThreadTransport {
    state: Arc<Mutex<ThreadTransportState>>,
}

impl std::fmt::Debug for ThreadTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("ThreadTransport")
            .field("update_calls", &state.update_calls.len())
            .field("delete_calls", &state.delete_calls.len())
            .field("threads_calls", &state.threads_calls)
            .finish()
    }
}

impl ThreadTransport {
    fn new(threads: Vec<ThreadSummary>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ThreadTransportState {
                threads,
                ..ThreadTransportState::default()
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

    fn restore_thread(&self, summary: ThreadSummary) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.threads.retain(|thread| thread.id != summary.id);
        state.threads.insert(0, summary);
    }

    fn push_update(&self, gate: Option<Gate>, result: Result<ThreadSummary, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(RenameStep { gate, result });
    }

    fn push_delete(&self, gate: Option<Gate>, result: Result<(), &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_steps
            .push_back(DeleteStep { gate, result });
    }

    fn push_snapshot(&self, gate: Option<Gate>, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_steps
            .push_back(SnapshotStep { gate, result });
    }

    fn push_threads_gate(&self, gate: Option<Gate>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads_gates
            .push_back(gate);
    }

    fn update_calls(&self) -> Vec<(String, UpdateThreadRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_calls
            .clone()
    }

    fn delete_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_calls
            .clone()
    }

    fn threads(&self) -> Vec<ThreadSummary> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads
            .clone()
    }

    fn counts(&self) -> (usize, usize, usize, usize) {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        (
            state.update_calls.len(),
            state.delete_calls.len(),
            state.snapshot_calls.len(),
            state.threads_calls,
        )
    }
}

fn unsupported(parameter: &'static str) -> ClientError {
    ClientError::InvalidRequest {
        parameter,
        reason: "unexpected thread management test transport call",
    }
}

impl Transport for ThreadTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("health"))
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("catalog"))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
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
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("create_thread"))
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
            return step.result.map_err(|reason| ClientError::InvalidRequest {
                parameter: "snapshot",
                reason,
            });
        }
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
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
        _thread_id: &str,
        _request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("open_turn"))
    }

    fn open_steer(
        &self,
        _thread_id: &str,
        _request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("open_steer"))
    }

    fn interrupt_turn(
        &self,
        _thread_id: &str,
        _request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("interrupt_turn"))
    }

    fn revert_thread(
        &self,
        _thread_id: &str,
        _request: &RevertThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("revert_thread"))
    }

    fn fork_thread(
        &self,
        _thread_id: &str,
        _request: &ForkThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("fork_thread"))
    }

    fn update_thread(
        &self,
        thread_id: &str,
        request: &UpdateThreadRequest,
    ) -> Result<ThreadSummary, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .update_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .update_steps
                .pop_front()
                .ok_or_else(|| ClientError::InvalidRequest {
                    parameter: "update_thread",
                    reason: "no scripted rename step",
                })?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        match step.result {
            Ok(summary) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if let Some(existing) = state.threads.iter_mut().find(|item| item.id == summary.id)
                {
                    *existing = summary.clone();
                }
                if let Some(snapshot) = state.snapshots.get_mut(&summary.id) {
                    snapshot.thread = summary.clone();
                }
                Ok(summary)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "update_thread",
                reason,
            }),
        }
    }

    fn delete_thread(&self, thread_id: &str) -> Result<(), ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.delete_calls.push(thread_id.to_owned());
            state
                .delete_steps
                .pop_front()
                .ok_or_else(|| ClientError::InvalidRequest {
                    parameter: "delete_thread",
                    reason: "no scripted delete step",
                })?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        match step.result {
            Ok(()) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.threads.retain(|thread| thread.id != thread_id);
                state.snapshots.remove(thread_id);
                Ok(())
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "delete_thread",
                reason,
            }),
        }
    }
}

fn base_state(
    transport: Arc<ThreadTransport>,
    threads: Vec<ThreadSummary>,
    selected_thread: &str,
    snapshot: ThreadSnapshot,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic thread management test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(vec![Project {
        id: "project-1".to_owned(),
        user_id: "local".to_owned(),
        name: "Anvil".to_owned(),
        description: "Thread management review project".to_owned(),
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
                    "timed out waiting for {label}; selected={:?} pending_renames={:?} pending_deletes={:?} errors={:?} pending_requests={} threads={:?}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.pending_renames,
                    self.rt.state.pending_deletes,
                    self.rt.state.thread_action_errors,
                    self.rt.state.pending_requests.len(),
                    self.rt.state.threads.as_ref().map(|threads| threads
                        .iter()
                        .map(|thread| thread.id.clone())
                        .collect::<Vec<_>>()),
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

    fn set_rename_title(&mut self, text: &str) {
        let text = text.to_owned();
        self.rt.update(|state, _tx| {
            state.rename_title.replace_text(text);
        });
        self.settle();
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "anvil-thread-management-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn drafts_path(&self) -> PathBuf {
        let dirs = AppDirs::rooted(self.path.clone(), APP_DIR_ID);
        drafts_path_for_dirs(&dirs)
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

fn wait_for_saved(rt: &mut TestRuntime, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.pump();
        let store = &rt.rt.state.draft_store;
        if store.latest_revision() > 0 && !store.is_saving() && store.last_error().is_none() {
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

fn standard_pair() -> (ThreadSummary, ThreadSnapshot, ThreadSummary, ThreadSnapshot) {
    let summary_a = thread_summary(
        THREAD_A,
        "Alpha conversation",
        "2026-12-16T10:00:00.000Z",
        Some(TURN_A),
    );
    let snapshot_a = snapshot_for(
        &summary_a,
        TURN_A,
        "Alpha prompt",
        "Alpha secret answer stays only in this thread.",
    );
    let summary_b = thread_summary(
        THREAD_B,
        "Beta conversation",
        "2026-12-16T11:00:00.000Z",
        Some(TURN_B),
    );
    let snapshot_b = snapshot_for(&summary_b, TURN_B, "Beta prompt", "Beta remaining answer.");
    (summary_a, snapshot_a, summary_b, snapshot_b)
}

fn delta_packet(thread_id: &str, seq: u64, delta: &str) -> StreamPacket {
    StreamPacket {
        thread_id: thread_id.to_owned(),
        seq,
        event: TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
            envelope: ItemEnvelope {
                thread_id: thread_id.to_owned(),
                turn_id: "turn-late-stream".to_owned(),
                item_id: "item-late-stream".to_owned(),
            },
            delta: delta.to_owned(),
        }),
    }
}

fn seed_stream_sequence(state: &mut AppState, thread_id: &str) {
    let request_id = state
        .runtime
        .reserve_request()
        .expect("reserve stream request");
    let packet = delta_packet(thread_id, 1, "seeded stream text");
    let message = BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::StreamPacket(packet),
    };
    assert!(state.apply(message), "seeded stream packet must apply");
    assert_eq!(state.runtime.stream_sequence(thread_id), Some(1));
    assert!(state.turn_state.remove_turn(thread_id));
    state.turn_state.cancel_pending(thread_id);
    state.running_thread_ids.remove(thread_id);
}

#[test]
fn rename_validates_empty_and_overlong_titles_and_cancel_leaves_state_untouched() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Keep this draft through invalid and cancelled renames.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_rename_open_key(THREAD_A));
    assert!(has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));
    assert!(has_key(&rt.rt, &thread_rename_input_key(THREAD_A)));
    assert_eq!(rt.rt.state.rename_title.text, "Alpha conversation");

    rt.set_rename_title("   ");
    rt.click_key(&thread_rename_save_key(THREAD_A));
    assert!(
        transport.update_calls().is_empty(),
        "blank title must not send"
    );
    assert!(rt.rt.state.pending_renames.is_empty());
    assert_eq!(
        rt.rt.state.threads.as_ref().unwrap()[0].title,
        "Alpha conversation"
    );
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(
        rt.rt.state.draft.text,
        "Keep this draft through invalid and cancelled renames."
    );
    let blank_error = find_by_key(&rt.rt, &thread_action_error_key(THREAD_A));
    assert_eq!(blank_error.role, "status");
    assert_eq!(
        blank_error.text.as_deref(),
        Some("Title must not be empty.")
    );
    assert!(has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));

    rt.set_rename_title(&"a".repeat(161));
    rt.click_key(&thread_rename_save_key(THREAD_A));
    assert!(
        transport.update_calls().is_empty(),
        "overlong title must not send"
    );
    assert_eq!(
        find_by_key(&rt.rt, &thread_action_error_key(THREAD_A))
            .text
            .as_deref(),
        Some("Title must be 160 characters or fewer.")
    );

    rt.set_rename_title("  Unsaved new title  ");
    rt.click_key(&thread_rename_cancel_key(THREAD_A));
    assert!(
        transport.update_calls().is_empty(),
        "cancel must not send a request"
    );
    assert!(rt.rt.state.pending_renames.is_empty());
    assert_eq!(rt.rt.state.threads.as_ref().unwrap()[0], summary_a);
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(
        rt.rt.state.draft.text,
        "Keep this draft through invalid and cancelled renames."
    );
    assert!(!has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));
    assert!(!has_key(&rt.rt, &thread_action_error_key(THREAD_A)));
    assert!(rt.rt.state.thread_action_error(THREAD_A).is_none());
}

#[test]
fn rename_failure_preserves_threads_selection_and_draft_and_shows_error() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b);
    transport.push_update(None, Err("simulated rename refusal"));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft survives a failed rename.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_rename_open_key(THREAD_A));
    rt.set_rename_title("  Proposed new title  ");
    rt.click_key(&thread_rename_save_key(THREAD_A));
    rt.wait_until("rename refusal error", |state| {
        state.pending_renames.is_empty()
            && state
                .thread_action_error(THREAD_A)
                .is_some_and(|error| error.contains("simulated rename refusal"))
    });
    assert_eq!(
        transport.update_calls(),
        vec![(
            THREAD_A.to_owned(),
            UpdateThreadRequest {
                title: Some("Proposed new title".to_owned()),
                ..UpdateThreadRequest::default()
            },
        )]
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(
        rt.rt.state.threads.as_ref().unwrap()[0],
        summary_a,
        "failed rename must not mutate the rail summary"
    );
    assert_eq!(rt.rt.state.draft.text, "Draft survives a failed rename.");
    let error = find_by_key(&rt.rt, &thread_action_error_key(THREAD_A));
    assert!(
        error
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Could not rename conversation:")
                && text.contains("simulated rename refusal")),
        "{:?}",
        error.text
    );
    assert!(
        find_by_key(&rt.rt, &thread_row_key(THREAD_A))
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Alpha conversation")),
        "rail must keep the original title after a failure"
    );
    assert!(
        !all_text(&rt.rt).contains("Proposed new title\n"),
        "typed editor text must not replace the rail title"
    );
    assert!(has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));

    rt.click_key(&thread_rename_cancel_key(THREAD_A));
    assert!(!has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));
    assert_eq!(rt.rt.state.threads.as_ref().unwrap()[0], summary_a);
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(rt.rt.state.draft.text, "Draft survives a failed rename.");
}

#[test]
fn rename_applies_server_summary_reorders_rail_and_preserves_draft_and_selection() {
    let _guard = lock_thread_test();
    let summary_a = thread_summary(
        THREAD_A,
        "Alpha older title",
        "2026-12-16T10:00:00.000Z",
        Some(TURN_A),
    );
    let snapshot_a = snapshot_for(
        &summary_a,
        TURN_A,
        "Alpha prompt",
        "Alpha answer remains after rename.",
    );
    let summary_b = thread_summary(
        THREAD_B,
        "Beta newer title",
        "2026-12-16T11:00:00.000Z",
        Some(TURN_B),
    );
    let snapshot_b = snapshot_for(&summary_b, TURN_B, "Beta prompt", "Beta answer.");
    let renamed = thread_summary(
        THREAD_A,
        "Renamed conversation",
        "2026-12-16T12:00:00.000Z",
        Some(TURN_A),
    );
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b);
    transport.push_update(None, Ok(renamed.clone()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft A must survive rename.");
    let beta_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    state
        .scoped_drafts
        .insert(beta_key.clone(), "Draft B untouched.".to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    let row_a_before = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    let row_b_before = find_by_key(&rt.rt, &thread_row_key(THREAD_B));
    assert!(
        row_b_before.rect[1] < row_a_before.rect[1],
        "newer Beta must be above older Alpha before rename"
    );

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_rename_open_key(THREAD_A));
    rt.set_rename_title("  Renamed conversation  ");
    rt.click_key(&thread_rename_save_key(THREAD_A));
    rt.wait_until("rename applied from server response", |state| {
        state.pending_renames.is_empty()
            && state
                .threads
                .as_ref()
                .and_then(|threads| threads.iter().find(|thread| thread.id == THREAD_A))
                .is_some_and(|thread| thread == &renamed)
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread == renamed)
    });

    assert_eq!(
        transport.update_calls(),
        vec![(
            THREAD_A.to_owned(),
            UpdateThreadRequest {
                title: Some("Renamed conversation".to_owned()),
                ..UpdateThreadRequest::default()
            },
        )]
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref().unwrap().turns,
        snapshot_a.turns
    );
    assert_eq!(rt.rt.state.draft.text, "Draft A must survive rename.");
    assert_eq!(
        rt.rt.state.scoped_drafts.get(&beta_key).map(String::as_str),
        Some("Draft B untouched.")
    );
    assert!(rt.rt.state.thread_action_error(THREAD_A).is_none());
    assert!(!has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));
    let row_a = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    let row_b = find_by_key(&rt.rt, &thread_row_key(THREAD_B));
    assert!(
        row_a.rect[1] < row_b.rect[1],
        "renamed Alpha's newer updatedAt must move it above Beta in the rail"
    );
    assert!(
        row_a
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Renamed conversation")),
        "{:?}",
        row_a.label
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Renamed conversation"), "{text}");
    assert!(
        text.contains("Alpha answer remains after rename."),
        "{text}"
    );
}

#[test]
fn switching_rename_editor_clears_previous_validation_error_and_opens_destination() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b);
    let (state, clock) = base_state(
        transport.clone(),
        vec![summary_a, summary_b],
        THREAD_A,
        snapshot_a,
    );
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_rename_open_key(THREAD_A));
    rt.set_rename_title("   ");
    rt.click_key(&thread_rename_save_key(THREAD_A));
    assert!(
        transport.update_calls().is_empty(),
        "blank title must not send"
    );
    assert_eq!(
        rt.rt.state.thread_action_error(THREAD_A),
        Some("Title must not be empty.")
    );
    assert!(has_key(&rt.rt, &thread_action_error_key(THREAD_A)));

    rt.click_key(&thread_actions_key(THREAD_B));
    rt.click_key(&thread_rename_open_key(THREAD_B));
    assert!(
        rt.rt.state.thread_action_error(THREAD_A).is_none(),
        "switching rename editors must clear the previous validation error"
    );
    assert!(!rt.rt.state.thread_action_errors.contains_key(THREAD_A));
    assert!(!has_key(&rt.rt, &thread_action_error_key(THREAD_A)));
    assert!(rt.rt.state.thread_action_error(THREAD_B).is_none());
    assert!(!has_key(&rt.rt, &thread_action_error_key(THREAD_B)));
    assert_eq!(rt.rt.state.renaming_thread_id.as_deref(), Some(THREAD_B));
    assert_eq!(rt.rt.state.thread_menu_open, None);
    assert!(!has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));
    assert!(has_key(&rt.rt, &thread_rename_panel_key(THREAD_B)));
    assert_eq!(rt.rt.state.rename_title.text, "Beta conversation");
    assert!(transport.update_calls().is_empty());
}

#[test]
fn delete_guards_active_turn_and_pending_writes_with_disabled_reason() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a,
    );
    state
        .turn_state
        .accept_turn(THREAD_B, "Running prompt", MODEL_ID);
    state.running_thread_ids.insert(THREAD_B.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_B));
    rt.click_key(&thread_delete_open_key(THREAD_B));
    let confirm = find_by_key(&rt.rt, &thread_delete_confirm_key(THREAD_B));
    assert!(
        confirm.disabled,
        "active turn must disable delete confirmation"
    );
    assert_eq!(
        confirm.description.as_deref(),
        Some("Wait for the active turn to finish before deleting")
    );
    assert_eq!(
        find_by_key(&rt.rt, &thread_delete_reason_key(THREAD_B))
            .text
            .as_deref(),
        Some("Wait for the active turn to finish before deleting")
    );
    let refused = std::cell::Cell::new(true);
    let refused_ref = &refused;
    rt.rt.update(|state, _tx| {
        refused_ref.set(state.confirm_delete_thread(THREAD_B));
    });
    assert!(!refused.get());
    assert!(transport.delete_calls().is_empty());
    assert!(rt.rt.state.pending_deletes.is_empty());
    assert_eq!(
        rt.rt.state.delete_thread_blocked_reason(THREAD_B),
        Some("Wait for the active turn to finish before deleting")
    );
    rt.click_key(&thread_delete_cancel_key(THREAD_B));
    assert!(!has_key(&rt.rt, &thread_delete_panel_key(THREAD_B)));
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_B)));

    rt.rt.update(|state, _tx| {
        state.turn_state.cancel_pending(THREAD_B);
        state.running_thread_ids.remove(THREAD_B);
    });
    rt.settle();
    let gate = Gate::new();
    let renamed_a = thread_summary(
        THREAD_A,
        "Alpha renamed in flight",
        "2026-12-16T12:00:00.000Z",
        Some(TURN_A),
    );
    transport.push_update(Some(gate.clone()), Ok(renamed_a));
    rt.rt.update(|state, _tx| {
        assert!(state.rename_thread(THREAD_A, "Alpha renamed in flight"));
    });
    rt.wait_until("rename request in flight", |state| {
        !state.pending_renames.is_empty()
    });
    assert_eq!(
        rt.rt.state.delete_thread_blocked_reason(THREAD_A),
        Some("Wait for the rename to finish before deleting")
    );
    rt.rt.update(|state, _tx| {
        assert!(state.begin_delete_thread(THREAD_A));
    });
    rt.settle();
    let confirm_a = find_by_key(&rt.rt, &thread_delete_confirm_key(THREAD_A));
    assert!(confirm_a.disabled);
    assert_eq!(
        confirm_a.description.as_deref(),
        Some("Wait for the rename to finish before deleting")
    );
    rt.click_key(&thread_delete_confirm_key(THREAD_A));
    assert!(transport.delete_calls().is_empty());
    gate.open();
    rt.wait_until("rename finished", |state| {
        state.pending_renames.is_empty()
            && state
                .threads
                .as_ref()
                .and_then(|threads| threads.iter().find(|thread| thread.id == THREAD_A))
                .is_some_and(|thread| thread.title == "Alpha renamed in flight")
    });
    assert!(rt.rt.state.delete_thread_blocked_reason(THREAD_A).is_none());
}

#[test]
fn delete_failure_preserves_thread_snapshot_selection_and_draft_and_shows_error() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b);
    transport.push_delete(None, Err("simulated delete refusal"));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft survives a failed delete.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_delete_open_key(THREAD_A));
    assert!(!find_by_key(&rt.rt, &thread_delete_confirm_key(THREAD_A)).disabled);
    rt.click_key(&thread_delete_confirm_key(THREAD_A));
    rt.wait_until("delete refusal error", |state| {
        state.pending_deletes.is_empty()
            && state
                .thread_action_error(THREAD_A)
                .is_some_and(|error| error.contains("simulated delete refusal"))
    });
    assert_eq!(transport.delete_calls(), vec![THREAD_A.to_owned()]);
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(rt.rt.state.threads.as_ref().unwrap()[0], summary_a);
    assert_eq!(rt.rt.state.draft.text, "Draft survives a failed delete.");
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let delete_error = find_by_key(&rt.rt, &thread_action_error_key(THREAD_A));
    assert!(
        delete_error
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Could not delete conversation:")
                && text.contains("simulated delete refusal")),
        "{:?}",
        delete_error.text
    );
    assert!(has_key(&rt.rt, &thread_delete_panel_key(THREAD_A)));
    let text = all_text(&rt.rt);
    assert!(text.contains("Alpha secret answer stays only in this thread."));
    rt.click_key(&thread_delete_cancel_key(THREAD_A));
    assert!(!has_key(&rt.rt, &thread_delete_panel_key(THREAD_A)));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(rt.rt.state.draft.text, "Draft survives a failed delete.");
}

#[test]
fn delete_selected_thread_cleans_only_its_state_falls_back_and_ignores_late_replies() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    transport.push_delete(None, Ok(()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft A must be deleted.");
    let beta_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    state.scoped_drafts.insert(
        beta_key.clone(),
        "Draft B stays with the remaining chat.".to_owned(),
    );
    state.session_draft_scopes.insert(beta_key.clone());
    seed_stream_sequence(&mut state, THREAD_A);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_delete_open_key(THREAD_A));
    rt.click_key(&thread_delete_confirm_key(THREAD_A));
    rt.wait_until("selected thread deleted and fallback loaded", |state| {
        state.pending_deletes.is_empty()
            && state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.selected_snapshot.as_ref() == Some(&snapshot_b)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.len() == 1 && threads[0].id == THREAD_B)
    });

    assert_eq!(transport.delete_calls(), vec![THREAD_A.to_owned()]);
    assert_eq!(
        rt.rt.state.draft.text,
        "Draft B stays with the remaining chat."
    );
    let alpha_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    assert!(!rt.rt.state.scoped_drafts.contains_key(&alpha_key));
    assert!(!rt.rt.state.session_draft_scopes.contains(&alpha_key));
    assert!(!rt.rt.state.scoped_drafts.contains_key(&beta_key));
    assert!(rt.rt.state.removed_thread_ids.contains(THREAD_A));
    assert!(rt.rt.state.runtime.stream_sequence(THREAD_A).is_none());
    assert!(rt.rt.state.turn_state.turn(THREAD_A).is_none());
    assert!(rt.rt.state.turn_state.pending_turn(THREAD_A).is_none());
    assert!(!rt.rt.state.thread_orders.contains_key(THREAD_A));
    assert!(
        !rt.rt
            .state
            .thread_snapshot_watermarks
            .contains_key(THREAD_A)
    );
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_A)));
    assert!(!has_key(&rt.rt, &thread_rename_panel_key(THREAD_A)));
    assert!(!has_key(&rt.rt, &thread_delete_panel_key(THREAD_A)));
    let text = all_text(&rt.rt);
    assert!(text.contains("Beta remaining answer."), "{text}");
    assert!(!text.contains("Alpha secret answer stays only in this thread."));
    assert!(!text.contains("Draft A must be deleted."));

    // A stale thread-list reply that still contains the deleted thread must be filtered.
    transport.restore_thread(summary_a.clone());
    let threads_calls_before = transport.counts().3;
    let applied_before = rt.rt.state.runtime.applied_messages();
    rt.rt.update(|state, _tx| {
        state
            .runtime
            .request_threads()
            .expect("request stale threads");
    });
    rt.wait_until("late thread list ignored", |state| {
        transport.counts().3 > threads_calls_before
            && state.runtime.applied_messages() > applied_before
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.len() == 1 && threads[0].id == THREAD_B)
    });
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_A)));
    assert!(!all_text(&rt.rt).contains("Alpha secret answer stays only in this thread."));

    // Late snapshot/rename/delete/stream replies for the removed ID are rejected.
    let late_snapshot_request = rt
        .rt
        .state
        .runtime
        .reserve_request()
        .expect("reserve late snapshot");
    let late_snapshot = BackendMsg {
        generation: rt.rt.state.runtime.generation(),
        request_id: late_snapshot_request,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(snapshot_a.clone()))),
    };
    let snapshot_applied = std::cell::Cell::new(true);
    let snapshot_applied_ref = &snapshot_applied;
    rt.rt.update(|state, _tx| {
        snapshot_applied_ref.set(state.apply(late_snapshot));
    });
    assert!(!snapshot_applied.get());
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_B));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_b));

    let late_rename_request = rt
        .rt
        .state
        .runtime
        .reserve_request()
        .expect("reserve late rename");
    rt.rt.update(|state, _tx| {
        state.pending_renames.insert(
            late_rename_request,
            RenameTarget {
                thread_id: THREAD_A.to_owned(),
            },
        );
    });
    let late_renamed = thread_summary(
        THREAD_A,
        "Revived title",
        "2026-12-16T12:30:00.000Z",
        Some(TURN_A),
    );
    let late_rename = BackendMsg {
        generation: rt.rt.state.runtime.generation(),
        request_id: late_rename_request,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadUpdated(late_renamed))),
    };
    let rename_applied = std::cell::Cell::new(true);
    let rename_applied_ref = &rename_applied;
    rt.rt.update(|state, _tx| {
        rename_applied_ref.set(state.apply(late_rename));
    });
    assert!(!rename_applied.get());
    assert_eq!(
        rt.rt.state.threads.as_ref().unwrap()[0].id,
        THREAD_B,
        "late rename reply must not revive the deleted thread"
    );

    let late_delete_request = rt
        .rt
        .state
        .runtime
        .reserve_request()
        .expect("reserve late delete");
    rt.rt.update(|state, _tx| {
        state.pending_deletes.insert(
            late_delete_request,
            DeleteTarget {
                thread_id: THREAD_A.to_owned(),
            },
        );
    });
    let late_delete = BackendMsg {
        generation: rt.rt.state.runtime.generation(),
        request_id: late_delete_request,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadDeleted {
            thread_id: THREAD_A.to_owned(),
        })),
    };
    let delete_applied = std::cell::Cell::new(true);
    let delete_applied_ref = &delete_applied;
    rt.rt.update(|state, _tx| {
        delete_applied_ref.set(state.apply(late_delete));
    });
    assert!(!delete_applied.get());
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_B));

    let late_stream_request = rt
        .rt
        .state
        .runtime
        .reserve_request()
        .expect("reserve late stream");
    let late_stream = BackendMsg {
        generation: rt.rt.state.runtime.generation(),
        request_id: late_stream_request,
        payload: BackendPayload::StreamPacket(delta_packet(THREAD_A, 2, "late deleted content")),
    };
    let stream_applied = std::cell::Cell::new(true);
    let stream_applied_ref = &stream_applied;
    rt.rt.update(|state, _tx| {
        stream_applied_ref.set(state.apply(late_stream));
    });
    assert!(!stream_applied.get());
    assert!(rt.rt.state.runtime.stream_sequence(THREAD_A).is_none());
    assert!(rt.rt.state.turn_state.turn(THREAD_A).is_none());
    assert!(!all_text(&rt.rt).contains("late deleted content"));
    let reselected = std::cell::Cell::new(true);
    let reselected_ref = &reselected;
    rt.rt.update(|state, _tx| {
        reselected_ref.set(state.select_thread(THREAD_A));
    });
    assert!(
        !reselected.get(),
        "deleted thread IDs must not be selectable"
    );
}

#[test]
fn delete_unselected_thread_preserves_selection_and_cleans_only_its_draft_and_sequence() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b);
    transport.push_delete(None, Ok(()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft A stays active.");
    let beta_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    state
        .scoped_drafts
        .insert(beta_key.clone(), "Draft B removed.".to_owned());
    state.session_draft_scopes.insert(beta_key.clone());
    seed_stream_sequence(&mut state, THREAD_B);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_B));
    rt.click_key(&thread_delete_open_key(THREAD_B));
    rt.click_key(&thread_delete_confirm_key(THREAD_B));
    rt.wait_until("unselected thread deleted", |state| {
        state.pending_deletes.is_empty()
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.len() == 1 && threads[0].id == THREAD_A)
    });

    assert_eq!(transport.delete_calls(), vec![THREAD_B.to_owned()]);
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert_eq!(rt.rt.state.snapshot_status, LoadState::Ready);
    assert_eq!(rt.rt.state.draft.text, "Draft A stays active.");
    assert!(!rt.rt.state.scoped_drafts.contains_key(&beta_key));
    assert!(!rt.rt.state.session_draft_scopes.contains(&beta_key));
    assert!(rt.rt.state.runtime.stream_sequence(THREAD_B).is_none());
    assert!(rt.rt.state.turn_state.turn(THREAD_B).is_none());
    assert!(rt.rt.state.removed_thread_ids.contains(THREAD_B));
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_B)));
    let row_a = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    assert!(
        row_a
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        row_a.label
    );
    assert!(all_text(&rt.rt).contains("Alpha secret answer stays only in this thread."));
    assert!(!all_text(&rt.rt).contains("Draft B removed."));
}

#[test]
fn delete_last_thread_falls_back_to_new_draft_scope() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, _, _) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![summary_a.clone()]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.push_delete(None, Ok(()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone()],
        THREAD_A,
        snapshot_a,
    );
    state.selected_project_id = Some("project-1".to_owned());
    state.set_draft_text("Draft A disappears with the last thread.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_delete_open_key(THREAD_A));
    rt.click_key(&thread_delete_confirm_key(THREAD_A));
    rt.wait_until("last thread deleted into new draft scope", |state| {
        state.pending_deletes.is_empty()
            && state.selected_thread_id.is_none()
            && state.selected_snapshot.is_none()
            && state.threads.as_ref().is_some_and(Vec::is_empty)
    });

    assert_eq!(
        rt.rt.state.draft_key(),
        draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"))
    );
    assert_eq!(rt.rt.state.draft.text, "");
    assert_eq!(rt.rt.state.snapshot_status, LoadState::Idle);
    let alpha_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    assert!(!rt.rt.state.scoped_drafts.contains_key(&alpha_key));
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let text = all_text(&rt.rt);
    assert!(text.contains("What are you working on?"), "{text}");
    assert!(!text.contains("Alpha secret answer stays only in this thread."));
    assert!(!text.contains("Draft A disappears with the last thread."));
}

#[test]
fn delete_selected_thread_falls_back_to_newest_updated_matching_thread_and_scope() {
    let _guard = lock_thread_test();
    let summary_a = thread_summary(
        THREAD_A,
        "Alpha conversation",
        "2026-12-16T08:00:00.000Z",
        Some(TURN_A),
    );
    let snapshot_a = snapshot_for(&summary_a, TURN_A, "Alpha prompt", "Alpha answer.");
    let summary_b = thread_summary(
        THREAD_B,
        "Beta conversation",
        "2026-12-16T10:00:00.000Z",
        Some(TURN_B),
    );
    let snapshot_b = snapshot_for(&summary_b, TURN_B, "Beta prompt", "Beta answer.");
    let gamma_id = "thread-manage-gamma";
    let gamma_turn = "turn-manage-gamma";
    let summary_gamma = thread_summary(
        gamma_id,
        "Gamma conversation",
        "2026-12-16T12:00:00.000Z",
        Some(gamma_turn),
    );
    let snapshot_gamma = snapshot_for(
        &summary_gamma,
        gamma_turn,
        "Gamma prompt",
        "Gamma newest answer.",
    );
    let other_id = "thread-manage-other-project";
    let other_turn = "turn-manage-other-project";
    let mut summary_other = thread_summary(
        other_id,
        "Other project conversation",
        "2026-12-16T13:00:00.000Z",
        Some(other_turn),
    );
    summary_other.project_id = Some("project-2".to_owned());
    let snapshot_other = snapshot_for(
        &summary_other,
        other_turn,
        "Other prompt",
        "Other project answer.",
    );
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
        summary_gamma.clone(),
        summary_other.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    transport.seed_snapshot(gamma_id, snapshot_gamma.clone());
    transport.seed_snapshot(other_id, snapshot_other.clone());
    transport.push_delete(None, Ok(()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![
            summary_a.clone(),
            summary_b.clone(),
            summary_gamma.clone(),
            summary_other,
        ],
        THREAD_A,
        snapshot_a,
    );
    state.selected_project_id = Some("project-1".to_owned());
    state
        .projects
        .as_mut()
        .expect("base state projects")
        .push(Project {
            id: "project-2".to_owned(),
            user_id: "local".to_owned(),
            name: "Other".to_owned(),
            description: "Other project".to_owned(),
            custom_instructions: String::new(),
            created_at: "2026-12-01T00:00:00.000Z".to_owned(),
            updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
        });
    state.set_draft_text("Draft A must be deleted.");
    let beta_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    let gamma_key = draft_key_for(DEFAULT_SERVER_URL, Some(gamma_id), None);
    state.scoped_drafts.insert(
        beta_key.clone(),
        "Draft B stays with older chat.".to_owned(),
    );
    state.scoped_drafts.insert(
        gamma_key.clone(),
        "Draft Gamma belongs to newest chat.".to_owned(),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let row_gamma_before = find_by_key(&rt.rt, &thread_row_key(gamma_id));
    let row_beta_before = find_by_key(&rt.rt, &thread_row_key(THREAD_B));
    assert!(
        row_gamma_before.rect[1] < row_beta_before.rect[1],
        "newer Gamma must be above Beta in the rail despite vector order"
    );
    assert!(
        !has_key(&rt.rt, &thread_row_key(other_id)),
        "project filter must hide the other project's newer thread"
    );

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_delete_open_key(THREAD_A));
    rt.click_key(&thread_delete_confirm_key(THREAD_A));
    rt.wait_until("newest matching fallback loaded", |state| {
        state.pending_deletes.is_empty()
            && state.selected_thread_id.as_deref() == Some(gamma_id)
            && state.selected_snapshot.as_ref() == Some(&snapshot_gamma)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
            && state.removed_thread_ids.contains(THREAD_A)
            && state.threads.as_ref().is_some_and(|threads| {
                threads.len() == 3 && threads.iter().all(|thread| thread.id != THREAD_A)
            })
    });
    assert_eq!(transport.delete_calls(), vec![THREAD_A.to_owned()]);
    assert_eq!(
        rt.rt.state.draft.text,
        "Draft Gamma belongs to newest chat."
    );
    let alpha_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    assert!(!rt.rt.state.scoped_drafts.contains_key(&alpha_key));
    assert!(!rt.rt.state.scoped_drafts.contains_key(&gamma_key));
    assert_eq!(
        rt.rt.state.scoped_drafts.get(&beta_key).map(String::as_str),
        Some("Draft B stays with older chat.")
    );
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let row_gamma = find_by_key(&rt.rt, &thread_row_key(gamma_id));
    let row_beta = find_by_key(&rt.rt, &thread_row_key(THREAD_B));
    assert!(
        row_gamma.rect[1] < row_beta.rect[1],
        "fallback must match the rail's top row"
    );
    assert!(
        row_gamma
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        row_gamma.label
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Gamma newest answer."), "{text}");
    assert!(!text.contains("Alpha answer."), "{text}");
    assert!(!text.contains("Draft A must be deleted."));
}

#[test]
fn delete_in_flight_blocks_other_writes_on_that_thread_until_confirmed() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b);
    let gate = Gate::new();
    transport.push_delete(Some(gate.clone()), Ok(()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a, summary_b],
        THREAD_A,
        snapshot_a,
    );
    state.set_draft_text("Draft while delete is pending.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.rt.update(|state, _tx| {
        assert!(state.begin_delete_thread(THREAD_A));
        assert!(state.confirm_delete_thread(THREAD_A));
    });
    rt.wait_until("delete request in flight", |state| {
        !state.pending_deletes.is_empty()
    });
    assert!(rt.rt.state.submission_busy_for_selected());
    let submitted = std::cell::Cell::new(true);
    let submitted_ref = &submitted;
    rt.rt.update(|state, _tx| {
        submitted_ref.set(state.submit_composer());
    });
    assert!(
        !submitted.get(),
        "sending must be blocked while a delete is pending"
    );
    let forked = std::cell::Cell::new(true);
    let forked_ref = &forked;
    rt.rt.update(|state, _tx| {
        forked_ref.set(state.fork_from_turn(THREAD_A, TURN_A));
    });
    assert!(
        !forked.get(),
        "forking must be blocked while a delete is pending"
    );
    assert_eq!(
        rt.rt.state.branch_switch_blocked_reason(THREAD_A),
        Some("Wait for the delete to finish before switching branches")
    );
    assert_eq!(rt.rt.state.draft.text, "Draft while delete is pending.");
    assert_eq!(transport.counts().0, 0);
    assert_eq!(transport.delete_calls(), vec![THREAD_A.to_owned()]);
    {
        let transport_state = transport
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        assert_eq!(
            transport_state.other_calls, 0,
            "pending delete must block open/fork requests for that thread"
        );
    }

    gate.open();
    rt.wait_until("delete finished and fallback loaded", |state| {
        state.pending_deletes.is_empty()
            && state.removed_thread_ids.contains(THREAD_A)
            && state.selected_thread_id.as_deref() == Some(THREAD_B)
    });
    assert_eq!(rt.rt.state.draft.text, "");
    assert!(!rt.rt.state.submission_busy_for_selected());
}

#[test]
fn deleted_draft_and_absent_thread_persist_after_relaunch() {
    let _guard = lock_thread_test();
    let temp = TempDir::new("relaunch");
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let renamed_b = thread_summary(
        THREAD_B,
        "Beta renamed",
        "2026-12-16T12:00:00.000Z",
        Some(TURN_B),
    );
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    transport.push_update(None, Ok(renamed_b.clone()));
    transport.push_delete(None, Ok(()));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a.clone(),
    );
    attach_file_persistence(&mut state, &temp);
    let alpha_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    let beta_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.rt
        .update(|state, _tx| state.set_draft_text("Draft for Alpha"));
    rt.settle();
    wait_for_saved(&mut rt, "alpha draft");

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread(THREAD_B));
    });
    rt.wait_until("Beta loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.selected_snapshot.as_ref() == Some(&snapshot_b)
            && state.pending_requests.is_empty()
    });
    rt.rt
        .update(|state, _tx| state.set_draft_text("Draft for Beta"));
    rt.settle();
    wait_for_saved(&mut rt, "beta draft");

    rt.rt.update(|state, _tx| {
        assert!(state.rename_thread(THREAD_B, "  Beta renamed  "));
    });
    rt.wait_until("Beta renamed on server", |state| {
        state.pending_renames.is_empty()
            && state
                .threads
                .as_ref()
                .and_then(|threads| threads.iter().find(|thread| thread.id == THREAD_B))
                .is_some_and(|thread| thread == &renamed_b)
    });
    let saved_before_delete = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        saved_before_delete.get(&alpha_key).map(String::as_str),
        Some("Draft for Alpha")
    );
    assert_eq!(
        saved_before_delete.get(&beta_key).map(String::as_str),
        Some("Draft for Beta")
    );

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread(THREAD_A));
    });
    rt.wait_until("Alpha reloaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_A)
            && state.selected_snapshot.as_ref() == Some(&snapshot_a)
            && state.pending_requests.is_empty()
    });
    assert_eq!(rt.rt.state.draft.text, "Draft for Alpha");

    rt.rt.update(|state, _tx| {
        assert!(state.begin_delete_thread(THREAD_A));
        assert!(state.confirm_delete_thread(THREAD_A));
    });
    rt.wait_until("Alpha deleted and Beta fallback loaded", |state| {
        state.pending_deletes.is_empty()
            && state.removed_thread_ids.contains(THREAD_A)
            && state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD_B && snapshot.thread.title == "Beta renamed"
            })
    });
    assert_eq!(rt.rt.state.draft.text, "Draft for Beta");
    wait_for_saved(&mut rt, "deleted draft cleanup");
    let saved_after_delete = load_drafts_file(&temp.drafts_path());
    assert!(!saved_after_delete.contains_key(&alpha_key));
    assert_eq!(
        saved_after_delete.get(&beta_key).map(String::as_str),
        Some("Draft for Beta")
    );
    drop(rt);

    // Relaunch: fresh state and runtime over the same app-data path and server state.
    let saved = load_drafts_file(&temp.drafts_path());
    assert!(!saved.contains_key(&alpha_key));
    assert_eq!(
        saved.get(&beta_key).map(String::as_str),
        Some("Draft for Beta")
    );
    let persisted_threads = transport.threads();
    assert_eq!(persisted_threads.len(), 1);
    assert_eq!(persisted_threads[0].id, THREAD_B);
    assert_eq!(persisted_threads[0].title, "Beta renamed");

    let clock2 = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock2.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect relaunched test server");
    let mut relaunched = AppState::with_runtime(runtime);
    relaunched.scene = SceneMode::Workspace;
    relaunched.connection_status = ConnectionStatus::Connected;
    relaunched.projects = Some(vec![Project {
        id: "project-1".to_owned(),
        user_id: "local".to_owned(),
        name: "Anvil".to_owned(),
        description: "Thread management review project".to_owned(),
        custom_instructions: String::new(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }]);
    relaunched.projects_status = LoadState::Ready;
    relaunched.threads = Some(persisted_threads);
    relaunched.threads_status = LoadState::Ready;
    relaunched.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    relaunched.selection_seq = 1;
    relaunched.local_date = LocalDate::new(2026, 12, 16, 0);
    attach_file_persistence(&mut relaunched, &temp);
    assert!(!relaunched.scoped_drafts.contains_key(&alpha_key));
    assert_eq!(
        relaunched.scoped_drafts.get(&beta_key).map(String::as_str),
        Some("Draft for Beta")
    );
    let mut rt2 = TestRuntime::new(relaunched, clock2, false);
    rt2.rt.update(|state, _tx| {
        assert!(state.select_thread(THREAD_B));
    });
    rt2.wait_until("relaunched Beta snapshot loaded", |state| {
        state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD_B && snapshot.thread.title == "Beta renamed"
            })
            && state.pending_requests.is_empty()
    });
    assert_eq!(rt2.rt.state.draft.text, "Draft for Beta");
    let text = all_text(&rt2.rt);
    assert!(text.contains("Beta remaining answer."), "{text}");
    assert!(!text.contains("Alpha secret answer stays only in this thread."));
    assert!(!text.contains("Draft for Alpha"));
    assert!(!has_key(&rt2.rt, &thread_row_key(THREAD_A)));
}

#[test]
fn same_origin_reconnect_blocks_in_flight_rename_and_reconciles_snapshot_after_return() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let renamed = thread_summary(
        THREAD_A,
        "Renamed after reconnect",
        "2026-12-16T12:00:00.000Z",
        Some(TURN_A),
    );
    let renamed_snapshot = snapshot_for(
        &renamed,
        TURN_A,
        "Alpha prompt",
        "Alpha secret answer stays only in this thread.",
    );
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    let write_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_update(Some(write_gate.clone()), Ok(renamed.clone()));
    transport.push_snapshot(None, Ok(snapshot_a.clone()));
    transport.push_snapshot(Some(reconcile_gate.clone()), Ok(renamed_snapshot.clone()));

    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft A survives rename reconnect.");
    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt.update(|state, _tx| {
        assert!(state.rename_thread(THREAD_A, "Renamed after reconnect"));
    });
    rt.wait_until("rename write gated and in flight", |state| {
        state.pending_renames.len() == 1 && transport.update_calls().len() == 1
    });
    let scope = rt.rt.state.draft_key();
    let rename_request = *rt
        .rt
        .state
        .pending_renames
        .keys()
        .next()
        .expect("in-flight rename request");

    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.wait_until(
        "same-origin reconnect converts in-flight rename to protected recovery",
        |state| {
            state.pending_renames.is_empty()
                && state.reconcile_blocked_scopes.contains(&scope)
                && state.retiring_writes.get(&scope) == Some(&rename_request)
                && state.send_errors.get(&scope).is_some_and(|diagnostic| {
                    diagnostic.message.contains("request outcome was known")
                })
                && state.selected_snapshot.as_ref() == Some(&snapshot_a)
                && state.snapshot_status == LoadState::Ready
                && transport.counts().2 == 1
        },
    );
    assert!(!rt.rt.state.retry_reconciliation_for_selected());

    write_gate.open();
    rt.wait_until("fresh rename reconciliation snapshot dispatched", |state| {
        transport.counts().2 == 2
            && state.pending_reconciliations.len() == 1
            && !state.retiring_writes.contains_key(&scope)
    });
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&snapshot_a),
        "old-generation rename reply must not be applied"
    );
    assert!(
        rt.rt
            .state
            .threads
            .as_ref()
            .and_then(|threads| threads.iter().find(|thread| thread.id == THREAD_A))
            .is_some_and(|thread| thread.title == "Alpha conversation"),
        "old-generation rename reply must not mutate the rail"
    );
    assert!(rt.rt.state.reconcile_blocked_scopes.contains(&scope));

    reconcile_gate.open();
    rt.wait_until("rename reconciled from server snapshot", |state| {
        state.pending_reconciliations.is_empty()
            && !state.reconcile_blocked_scopes.contains(&scope)
            && state.selected_snapshot.as_ref() == Some(&renamed_snapshot)
            && state.threads.as_ref().is_some_and(|threads| {
                threads
                    .iter()
                    .any(|thread| thread.id == THREAD_A && thread == &renamed)
            })
    });
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(rt.rt.state.pending_renames.len(), 0);
    assert_eq!(rt.rt.state.draft.text, "Draft A survives rename reconnect.");
    assert_eq!(transport.update_calls().len(), 1);
    assert_eq!(transport.counts().2, 2);
    let row = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    assert!(
        row.label
            .as_deref()
            .is_some_and(|label| label.contains("Renamed after reconnect")),
        "{:?}",
        row.label
    );
}

#[test]
fn same_origin_reconnect_blocks_in_flight_delete_and_reconciles_thread_list_fallback() {
    let _guard = lock_thread_test();
    let (summary_a, snapshot_a, summary_b, snapshot_b) = standard_pair();
    let transport = Arc::new(ThreadTransport::new(vec![
        summary_a.clone(),
        summary_b.clone(),
    ]));
    transport.seed_snapshot(THREAD_A, snapshot_a.clone());
    transport.seed_snapshot(THREAD_B, snapshot_b.clone());
    let write_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_delete(Some(write_gate.clone()), Ok(()));
    transport.push_threads_gate(None);
    transport.push_threads_gate(Some(reconcile_gate.clone()));

    let (mut state, clock) = base_state(
        transport.clone(),
        vec![summary_a.clone(), summary_b.clone()],
        THREAD_A,
        snapshot_a.clone(),
    );
    state.set_draft_text("Draft A must disappear with the deleted thread.");
    let beta_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_B), None);
    state.scoped_drafts.insert(
        beta_key.clone(),
        "Draft B stays with the fallback.".to_owned(),
    );
    state.session_draft_scopes.insert(beta_key.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt.update(|state, _tx| {
        assert!(state.begin_delete_thread(THREAD_A));
        assert!(state.confirm_delete_thread(THREAD_A));
    });
    rt.wait_until("delete write gated and in flight", |state| {
        state.pending_deletes.len() == 1 && transport.delete_calls().len() == 1
    });
    let scope = rt.rt.state.draft_key();
    let delete_request = *rt
        .rt
        .state
        .pending_deletes
        .keys()
        .next()
        .expect("in-flight delete request");

    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.wait_until(
        "same-origin reconnect converts in-flight delete to protected recovery",
        |state| {
            state.pending_deletes.is_empty()
                && state.reconcile_blocked_scopes.contains(&scope)
                && state.retiring_writes.get(&scope) == Some(&delete_request)
                && state.send_errors.get(&scope).is_some_and(|diagnostic| {
                    diagnostic.message.contains("request outcome was known")
                })
                && state.selected_thread_id.as_deref() == Some(THREAD_A)
                && state.selected_snapshot.as_ref() == Some(&snapshot_a)
                && state.snapshot_status == LoadState::Ready
                && transport.counts().2 == 1
        },
    );
    assert_eq!(transport.counts().3, 1);
    assert!(!rt.rt.state.retry_reconciliation_for_selected());

    write_gate.open();
    rt.wait_until("fresh delete reconciliation list dispatched", |state| {
        transport.counts().3 == 2
            && state.pending_reconciliations.len() == 1
            && !state.retiring_writes.contains_key(&scope)
    });
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some(THREAD_A),
        "old-generation delete reply must not complete selection cleanup"
    );
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&snapshot_a));
    assert!(!rt.rt.state.removed_thread_ids.contains(THREAD_A));
    assert!(
        rt.rt
            .state
            .threads
            .as_ref()
            .is_some_and(|threads| threads.iter().any(|thread| thread.id == THREAD_A)),
        "thread rail waits for the reconciled list"
    );
    assert!(rt.rt.state.reconcile_blocked_scopes.contains(&scope));

    reconcile_gate.open();
    rt.wait_until("delete reconciled and selection falls back", |state| {
        state.pending_reconciliations.is_empty()
            && !state.reconcile_blocked_scopes.contains(&scope)
            && state.removed_thread_ids.contains(THREAD_A)
            && state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.selected_snapshot.as_ref() == Some(&snapshot_b)
            && state.snapshot_status == LoadState::Ready
            && state.pending_requests.is_empty()
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.len() == 1 && threads[0].id == THREAD_B)
    });
    assert_eq!(rt.rt.state.draft.text, "Draft B stays with the fallback.");
    let alpha_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    assert!(!rt.rt.state.scoped_drafts.contains_key(&alpha_key));
    assert!(!rt.rt.state.session_draft_scopes.contains(&alpha_key));
    assert!(!rt.rt.state.scoped_drafts.contains_key(&beta_key));
    assert_eq!(transport.delete_calls().len(), 1);
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_A)));
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_B)));
    let text = all_text(&rt.rt);
    assert!(text.contains("Beta remaining answer."), "{text}");
    assert!(!text.contains("Alpha secret answer stays only in this thread."));
    assert!(!text.contains("Draft A must disappear with the deleted thread."));
}

#[test]
fn client_update_and_delete_threads_round_trip_over_loopback() {
    let _guard = lock_thread_test();
    let server = TestServer::start(vec![
        CannedResponse::json(
            200,
            r#"{"thread":{"id":"thread-http","userId":"local","projectId":null,"title":"Renamed title","memoryMode":"full","activeLeafTurnId":null,"createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:05:00.000Z"}}"#,
        ),
        CannedResponse::json(200, r#"{"deleted":true}"#),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let updated = client
        .update_thread(
            "thread / http",
            &UpdateThreadRequest {
                title: Some("Renamed title".to_owned()),
                ..UpdateThreadRequest::default()
            },
        )
        .expect("decode updated thread summary");
    assert_eq!(updated.id, "thread-http");
    assert_eq!(updated.title, "Renamed title");
    client
        .delete_thread("thread / http")
        .expect("decode deleted response");
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].method, "PATCH");
    assert_eq!(requests[0].target, "/api/threads/thread%20%2F%20http");
    assert_eq!(requests[0].body_text(), r#"{"title":"Renamed title"}"#);
    assert_eq!(requests[1].method, "DELETE");
    assert_eq!(requests[1].target, "/api/threads/thread%20%2F%20http");
}

#[test]
fn threads_scene_is_registered_deterministic_isolated_and_renders_management_controls() {
    let _guard = lock_thread_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "threads"),
        "threads scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "threads"),
        "threads scene must be registered in scenes::SCENES"
    );

    let render_scene = || {
        let transport = Arc::new(ThreadTransport::new(Vec::new()));
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::threads(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        assert_eq!(
            state.selected_thread_id.as_deref(),
            Some("thread-manage-selected")
        );
        assert_eq!(state.threads.as_ref().map(Vec::len), Some(3));
        assert_eq!(
            state.renaming_thread_id.as_deref(),
            Some("thread-manage-selected")
        );
        assert_eq!(
            state.delete_confirmation_thread_id.as_deref(),
            Some("thread-manage-running")
        );
        assert_eq!(state.thread_menu_open, None);
        assert_eq!(state.rename_title.text, "Renamed conversation title");
        assert_eq!(state.draft.text, "Draft preserved through rename.");
        let mut rt = TestRuntime::new(state, clock, false);
        for _ in 0..6 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(transport.counts(), (0, 0, 0, 0));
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
    viewport_has_no_overflow(&rt.rt, "threads scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
    assert!(has_key(
        &rt.rt,
        &thread_rename_panel_key("thread-manage-selected")
    ));
    assert!(has_key(
        &rt.rt,
        &thread_rename_input_key("thread-manage-selected")
    ));
    assert!(!find_by_key(&rt.rt, &thread_rename_save_key("thread-manage-selected")).disabled);
    assert!(!find_by_key(&rt.rt, &thread_rename_cancel_key("thread-manage-selected")).disabled);
    assert_eq!(rt.rt.state.rename_title.text, "Renamed conversation title");
    let confirm = find_by_key(&rt.rt, &thread_delete_confirm_key("thread-manage-running"));
    assert!(confirm.disabled);
    assert_eq!(
        confirm.description.as_deref(),
        Some("Wait for the active turn to finish before deleting")
    );
    let kit = AnvilKit::kit(false);
    assert_eq!(
        confirm.fill, kit.c.surface_disabled,
        "disabled sidebar actions must use the disabled surface fill"
    );
    assert_ne!(confirm.fill, kit.c.bg_button_neutral);
    let cancel = find_by_key(&rt.rt, &thread_delete_cancel_key("thread-manage-running"));
    assert_eq!(
        cancel.fill, kit.c.bg_button_neutral,
        "enabled neutral sidebar actions keep the neutral button fill"
    );
    assert_eq!(
        find_by_key(&rt.rt, &thread_delete_reason_key("thread-manage-running"))
            .text
            .as_deref(),
        Some("Wait for the active turn to finish before deleting")
    );
    assert!(!has_key(&rt.rt, &thread_menu_key("thread-manage-ready")));
    assert!(has_key(&rt.rt, &thread_actions_key("thread-manage-ready")));
    let selected_row = find_by_key(&rt.rt, &thread_row_key("thread-manage-selected"));
    assert!(
        selected_row
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        selected_row.label
    );
    let running_row = find_by_key(&rt.rt, &thread_row_key("thread-manage-running"));
    assert!(
        running_row
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Running")),
        "{:?}",
        running_row.label
    );
    let joined = texts.join("\n");
    assert!(
        joined.contains("Draft preserved through rename."),
        "{joined}"
    );
    assert!(joined.contains("Renamed conversation title"), "{joined}");
    assert!(joined.contains("Active turn guard"), "{joined}");
    assert!(
        keys.iter()
            .any(|key| key == "thread-actions-thread-manage-ready")
    );
    let (_, keys_again, texts_again) = render_scene();
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
}
