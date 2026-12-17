//! Task 07.04: ready attachments are snapshotted at submission, sent once on
//! start or steer, and only accepted chips are removed. Rejections preserve
//! draft and chips, uncertain losses reconcile from a fresh snapshot before
//! reuse, saved metadata renders once, and bytes download only on action.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    AttachmentKind, AttachmentRecord, CreateThreadRequest, ModelCatalog, StartTurnRequest,
    SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{AttachmentDownload, AttachmentUpload, ClientError, Health, HttpError};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes;
use anvil_desktop::uploads::AttachmentStageStatus;
use anvil_desktop::views::attachments::{
    saved_attachment_download_key, saved_attachment_key, saved_attachment_status_key,
};
use anvil_desktop::views::composer::composer_attachment_key;
use anvil_desktop::views::sidebar::{LocalDate, draft_key_for};
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream};
use anvil_desktop::{app, app_spec};
use rune::{Env, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-send-a";
const THREAD_B: &str = "thread-send-b";
const THREAD_NEW: &str = "thread-send-new";

fn http_error(status: u16, method: &'static str, path: &str) -> ClientError {
    ClientError::Http(HttpError {
        method,
        path: path.to_owned(),
        status,
        error: None,
        message: None,
        body: String::new(),
        body_truncated: false,
    })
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

impl std::fmt::Debug for Gate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Gate").finish_non_exhaustive()
    }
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

struct OpenStep {
    gate: Option<Arc<Gate>>,
    result: Result<Vec<u8>, ClientError>,
}

struct SnapshotStep {
    gate: Option<Arc<Gate>>,
    result: Result<ThreadSnapshot, ClientError>,
}

#[derive(Default)]
struct TransportState {
    uploads: Vec<String>,
    upload_results: VecDeque<Result<AttachmentRecord, ClientError>>,
    create_calls: Vec<CreateThreadRequest>,
    create_results: VecDeque<Result<ThreadSummary, ClientError>>,
    open_calls: Vec<(String, StartTurnRequest)>,
    open_steps: VecDeque<OpenStep>,
    steer_calls: Vec<(String, SteerTurnRequest)>,
    steer_steps: VecDeque<OpenStep>,
    snapshot_calls: Vec<String>,
    snapshot_steps: VecDeque<SnapshotStep>,
    fallback_snapshots: HashMap<String, ThreadSnapshot>,
    downloads: Vec<String>,
    download_results: VecDeque<Result<AttachmentDownload, ClientError>>,
}

#[derive(Clone, Default)]
struct SendTransport {
    state: Arc<Mutex<TransportState>>,
}

impl std::fmt::Debug for SendTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SendTransport")
            .finish_non_exhaustive()
    }
}

impl SendTransport {
    fn with_uploads(results: Vec<Result<AttachmentRecord, ClientError>>) -> Self {
        let transport = Self::default();
        transport
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .upload_results = results.into();
        transport
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TransportState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn push_create(&self, result: Result<ThreadSummary, ClientError>) {
        self.lock().create_results.push_back(result);
    }

    fn push_open(&self, result: Result<Vec<u8>, ClientError>) {
        self.lock()
            .open_steps
            .push_back(OpenStep { gate: None, result });
    }

    fn push_open_gated(&self, gate: Arc<Gate>, result: Result<Vec<u8>, ClientError>) {
        self.lock().open_steps.push_back(OpenStep {
            gate: Some(gate),
            result,
        });
    }

    fn push_steer(&self, result: Result<Vec<u8>, ClientError>) {
        self.lock()
            .steer_steps
            .push_back(OpenStep { gate: None, result });
    }

    fn push_snapshot(&self, result: Result<ThreadSnapshot, ClientError>) {
        self.lock()
            .snapshot_steps
            .push_back(SnapshotStep { gate: None, result });
    }

    fn push_snapshot_gated(&self, gate: Arc<Gate>, result: Result<ThreadSnapshot, ClientError>) {
        self.lock().snapshot_steps.push_back(SnapshotStep {
            gate: Some(gate),
            result,
        });
    }

    fn set_fallback_snapshot(&self, snapshot: ThreadSnapshot) {
        let thread_id = snapshot.thread.id.clone();
        self.lock().fallback_snapshots.insert(thread_id, snapshot);
    }

    fn push_download(&self, result: Result<AttachmentDownload, ClientError>) {
        self.lock().download_results.push_back(result);
    }

    fn uploads(&self) -> Vec<String> {
        self.lock().uploads.clone()
    }

    fn open_calls(&self) -> Vec<(String, StartTurnRequest)> {
        self.lock().open_calls.clone()
    }

    fn steer_calls(&self) -> Vec<(String, SteerTurnRequest)> {
        self.lock().steer_calls.clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.lock().snapshot_calls.clone()
    }

    fn downloads(&self) -> Vec<String> {
        self.lock().downloads.clone()
    }
}

fn no_step(what: &'static str) -> ClientError {
    ClientError::InvalidRequest {
        parameter: what,
        reason: "no scripted step",
    }
}

impl Transport for SendTransport {
    fn health(&self) -> Result<Health, ClientError> {
        Err(no_step("health"))
    }

    fn upload_attachment(
        &self,
        upload: &AttachmentUpload,
        _thread_id: Option<&str>,
    ) -> Result<AttachmentRecord, ClientError> {
        let mut state = self.lock();
        state.uploads.push(upload.filename.clone());
        match state.upload_results.pop_front() {
            Some(result) => result,
            None => Err(no_step("upload_attachment")),
        }
    }

    fn create_thread(&self, request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        let mut state = self.lock();
        state.create_calls.push(request.clone());
        match state.create_results.pop_front() {
            Some(result) => result,
            None => Err(no_step("create_thread")),
        }
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let step = {
            let mut state = self.lock();
            state
                .open_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .open_steps
                .pop_front()
                .ok_or_else(|| no_step("open_turn"))
        }?;
        if let Some(gate) = &step.gate {
            gate.wait_until_released();
        }
        step.result.map(|bytes| TurnStream::new(Cursor::new(bytes)))
    }

    fn open_steer(
        &self,
        thread_id: &str,
        request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let step = {
            let mut state = self.lock();
            state
                .steer_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .steer_steps
                .pop_front()
                .ok_or_else(|| no_step("open_steer"))
        }?;
        if let Some(gate) = &step.gate {
            gate.wait_until_released();
        }
        step.result.map(|bytes| TurnStream::new(Cursor::new(bytes)))
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let step = {
            let mut state = self.lock();
            state.snapshot_calls.push(thread_id.to_owned());
            state.snapshot_steps.pop_front()
        };
        if let Some(step) = step {
            if let Some(gate) = &step.gate {
                gate.wait_until_released();
            }
            return step.result;
        }
        self.lock()
            .fallback_snapshots
            .get(thread_id)
            .cloned()
            .ok_or_else(|| no_step("get_thread_snapshot"))
    }

    fn download_attachment(&self, attachment_id: &str) -> Result<AttachmentDownload, ClientError> {
        let mut state = self.lock();
        state.downloads.push(attachment_id.to_owned());
        match state.download_results.pop_front() {
            Some(result) => result,
            None => Err(no_step("download_attachment")),
        }
    }
}

fn thread_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        title: format!("Send review {id}"),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: None,
        created_at: "2026-12-17T09:00:00.000Z".to_owned(),
        updated_at: "2026-12-17T10:00:00.000Z".to_owned(),
    }
}

fn record(id: &str, filename: &str, thread_id: Option<&str>) -> AttachmentRecord {
    AttachmentRecord {
        id: id.to_owned(),
        thread_id: thread_id.map(str::to_owned),
        turn_id: None,
        filename: filename.to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes: 10,
        kind: AttachmentKind::Text,
        created_at: "2026-12-17T10:00:00.000Z".to_owned(),
    }
}

fn turn_item(
    id: &str,
    turn_id: &str,
    seq: u32,
    role: ItemDisplayRole,
    kind: TurnItemKind,
    text: &str,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role,
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index: None,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-17T10:00:00.000Z".to_owned(),
    }
}

fn saved_turn(
    thread_id: &str,
    turn_id: &str,
    client_message_id: &str,
    prompt: &str,
    attachments: Vec<AttachmentRecord>,
) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: client_message_id.to_owned(),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-17T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-17T10:00:01.000Z".to_owned()),
        items: vec![
            turn_item(
                &format!("item-{turn_id}-user"),
                turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                prompt,
            ),
            turn_item(
                &format!("item-{turn_id}-answer"),
                turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                "Answer with the files.",
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments,
    }
}

fn snapshot_with_turn(summary: ThreadSummary, turn: TurnRecord) -> ThreadSnapshot {
    let mut summary = summary;
    summary.active_leaf_turn_id = Some(turn.id.clone());
    ThreadSnapshot {
        active_path_turn_ids: vec![turn.id.clone()],
        turns: vec![turn],
        thread: summary,
    }
}

fn empty_snapshot(summary: ThreadSummary) -> ThreadSnapshot {
    ThreadSnapshot {
        active_path_turn_ids: Vec::new(),
        turns: Vec::new(),
        thread: summary,
    }
}

const ROUTE: &str = r#"{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}"#;

fn completed_stream(thread_id: &str, turn_id: &str) -> Vec<u8> {
    let events = [
        format!(
            r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"msg-{turn_id}","route":{ROUTE}}}"#
        ),
        format!(
            r#"{{"type":"item/started","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"itm-{turn_id}-answer","role":"bubble","itemKind":"agentMessage"}}"#
        ),
        format!(
            r#"{{"type":"item/agentMessage/delta","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"itm-{turn_id}-answer","delta":"Answer with the files."}}"#
        ),
        format!(
            r#"{{"type":"turn/completed","threadId":"{thread_id}","turnId":"{turn_id}","status":"completed"}}"#
        ),
    ];
    let mut bytes = Vec::new();
    for event in &events {
        bytes.extend_from_slice(b"data: ");
        bytes.extend_from_slice(event.as_bytes());
        bytes.extend_from_slice(b"\n\n");
    }
    bytes
}

fn base_state(
    transport: Arc<SendTransport>,
    selected_thread: Option<&str>,
    snapshot: Option<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect test runtime");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(ModelCatalog {
        default_model_id: MODEL_ID.to_owned(),
        models: Vec::new(),
        skills: Vec::new(),
        quota: None,
    });
    state.catalog_status = LoadState::Ready;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread_summary(THREAD_A), thread_summary(THREAD_B)]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.selected_project_id = Some("project-1".to_owned());
    state.selected_thread_id = selected_thread.map(str::to_owned);
    state.thread_selection_seq = u64::from(selected_thread.is_some());
    state.selected_snapshot = snapshot;
    state.snapshot_status = if state.selected_snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.local_date = LocalDate::new(2026, 12, 17, 0);
    state.startup_started = true;
    (state, clock)
}

fn thread_a_state(transport: Arc<SendTransport>) -> (AppState, Arc<FakeClock>) {
    base_state(
        transport,
        Some(THREAD_A),
        Some(empty_snapshot(thread_summary(THREAD_A))),
    )
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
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
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if predicate(&self.rt.state) {
                self.settle();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; selected={:?} staged={:?} sends={} steers={} streams={} reconcile_blocked={:?} pending_reconciles={} send_error={:?} snapshot_turns={}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.staged_attachments,
                    self.rt.state.active_sends.len(),
                    self.rt.state.active_steers.len(),
                    self.rt.state.active_streams.len(),
                    self.rt.state.reconcile_blocked_scopes,
                    self.rt.state.pending_attachment_reconciliations.len(),
                    self.rt.state.send_error,
                    self.rt
                        .state
                        .selected_snapshot
                        .as_ref()
                        .map_or(0, |snapshot| snapshot.turns.len()),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn element(&self, key: &str) -> Option<rune::ElementInfo> {
        self.rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
    }

    fn element_count(&self, key: &str) -> usize {
        self.rt
            .elements()
            .into_iter()
            .filter(|element| element.key.as_deref() == Some(key))
            .count()
    }

    fn click_key(&mut self, key: &str) {
        let element = self
            .element(key)
            .unwrap_or_else(|| panic!("expected element with key '{key}'"));
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.pump();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.pump();
        self.settle();
    }

    fn switch_to(&mut self, thread_id: &str) {
        self.rt.state.selected_thread_id = Some(thread_id.to_owned());
        self.rt.state.thread_selection_seq += 1;
        self.pump();
        self.settle();
    }

    fn submit(&mut self) {
        assert!(self.rt.state.submit_composer(), "composer must submit");
        self.pump();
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
            "anvil-att-send-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(relative);
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn stage_ready(
    rt: &mut TestRuntime,
    path: &std::path::Path,
    filename: &str,
    record_id: &str,
) -> String {
    assert!(rt.rt.state.accept_attachment_files(&[path.to_path_buf()]));
    rt.wait_until("staged ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.filename == filename && entry.status == AttachmentStageStatus::Ready)
    });
    let entry = rt
        .rt
        .state
        .staged_attachments_for_current_scope()
        .iter()
        .find(|entry| entry.filename == filename)
        .expect("staged entry")
        .clone();
    assert_eq!(
        entry.record.as_ref().map(|record| record.id.as_str()),
        Some(record_id),
        "{entry:?}"
    );
    entry.local_id
}

fn scope_of(state: &AppState, thread_id: Option<&str>) -> String {
    draft_key_for(
        state.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL),
        thread_id,
        None,
    )
}

#[test]
fn new_chat_sends_snapshot_once_and_saved_attachment_renders_once() {
    let temp = TempDir::new("new-chat");
    let file = temp.write("notes.txt", b"hello notes");
    let transport = SendTransport::with_uploads(vec![Ok(record("att-new", "notes.txt", None))]);
    transport.push_create(Ok(thread_summary(THREAD_NEW)));
    transport.push_open(Ok(completed_stream(THREAD_NEW, "turn-new-1")));
    let mut saved_record = record("att-new", "notes.txt", Some(THREAD_NEW));
    saved_record.turn_id = Some("turn-new-1".to_owned());
    saved_record.size_bytes = 11;
    transport.set_fallback_snapshot(snapshot_with_turn(
        thread_summary(THREAD_NEW),
        saved_turn(
            THREAD_NEW,
            "turn-new-1",
            "msg-turn-new-1",
            "Summarize the notes.",
            vec![saved_record],
        ),
    ));
    let (state, clock) = base_state(Arc::new(transport.clone()), None, None);
    let mut rt = TestRuntime::new(state, clock);

    let local_id = stage_ready(&mut rt, &file, "notes.txt", "att-new");
    rt.rt.state.set_draft_text("Summarize the notes.");
    rt.submit();

    rt.wait_until("saved snapshot installed", |state| {
        state
            .selected_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.turns.iter().any(|turn| turn.id == "turn-new-1"))
    });
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 1, "{opens:?}");
    assert_eq!(opens[0].0, THREAD_NEW);
    assert_eq!(
        opens[0].1.attachment_ids.as_deref(),
        Some(["att-new".to_owned()].as_slice()),
        "the frozen snapshot ID goes out exactly once: {:?}",
        opens[0].1
    );
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some(THREAD_NEW),
        "the created thread becomes selected"
    );
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "accepted chip must be consumed after migration: {:?}",
        rt.rt.state.staged_attachments
    );
    assert!(rt.element(&composer_attachment_key(&local_id)).is_none());

    // Saved metadata renders exactly once, linked to the turn.
    rt.pump();
    rt.settle();
    assert_eq!(
        rt.element_count(&saved_attachment_key("turn-new-1", "att-new")),
        1
    );
    let row = rt
        .element(&saved_attachment_key("turn-new-1", "att-new"))
        .expect("saved row");
    assert!(
        row.label
            .as_deref()
            .is_some_and(|label| label.contains("notes.txt") && label.contains("11 B")),
        "{row:?}"
    );
    assert!(
        transport.downloads().is_empty(),
        "rendering saved metadata must not fetch bytes"
    );
}

#[test]
fn steer_409_preserves_draft_chips_and_running_turn() {
    let temp = TempDir::new("steer-409");
    let file = temp.write("steer-notes.txt", b"steer bytes");
    let transport = SendTransport::with_uploads(vec![Ok(record(
        "att-steer",
        "steer-notes.txt",
        Some(THREAD_A),
    ))]);
    transport.push_steer(Err(http_error(
        409,
        "POST",
        "/api/threads/thread-send-a/steer",
    )));
    let (mut state, clock) = thread_a_state(Arc::new(transport.clone()));
    // Seed a running live turn bound to turn-running-1.
    state
        .turn_state
        .accept_turn(THREAD_A, "Initial prompt.", MODEL_ID);
    let events = b"data: {\"type\":\"turn/started\",\"threadId\":\"thread-send-a\",\"turnId\":\"turn-running-1\",\"clientMessageId\":\"msg-turn-running-1\",\"route\":{\"taskType\":\"quick_fact\",\"effort\":\"instant\",\"answerShape\":\"concise_direct\",\"needsWebSearch\":false,\"searchQueries\":[],\"needsCodeSandbox\":false,\"memoryDepth\":\"none\",\"candidateSkillNames\":[],\"shouldClarify\":false}}\n\ndata: {\"type\":\"turn/completed\",\"threadId\":\"thread-send-a\",\"turnId\":\"turn-running-1\",\"status\":\"completed\"}\n\n";
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event)).expect("seed events parse");
    for (index, event) in decoded.into_iter().take(1).enumerate() {
        state
            .turn_state
            .apply_event(THREAD_A, index as u64 + 1, &event);
    }
    let mut rt = TestRuntime::new(state, clock);

    let local_id = stage_ready(&mut rt, &file, "steer-notes.txt", "att-steer");
    rt.rt.state.set_draft_text("Steer with the file.");
    rt.submit();

    rt.wait_until("steer rejection surfaced", |state| {
        state.send_error.is_some()
            && state.active_steers.is_empty()
            && state.steer_intents.is_empty()
    });
    let steers = transport.steer_calls();
    assert_eq!(steers.len(), 1, "{steers:?}");
    assert_eq!(
        steers[0].1.attachment_ids.as_deref(),
        Some(["att-steer".to_owned()].as_slice()),
        "steer carries the frozen snapshot: {:?}",
        steers[0].1
    );
    assert_eq!(steers[0].1.expected_turn_id, "turn-running-1");
    // Definite rejection: draft and chips preserved, live turn untouched.
    assert_eq!(rt.rt.state.draft.text.trim(), "Steer with the file.");
    let entries = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert_eq!(entries[0].local_id, local_id);
    assert_eq!(entries[0].status, AttachmentStageStatus::Ready);
    assert!(
        rt.rt
            .state
            .turn_state
            .turn(THREAD_A)
            .is_some_and(|live| live.turn_id == "turn-running-1"),
        "409 must keep the running turn current"
    );
    assert!(rt.rt.state.pending_attachment_reconciliations.is_empty());
    assert!(rt.rt.state.reconcile_blocked_scopes.is_empty());
}

#[test]
fn steer_success_sends_snapshot_and_consumes_only_its_chips() {
    let temp = TempDir::new("steer-ok");
    let file = temp.write("steer-ok.txt", b"ok bytes");
    let transport = SendTransport::with_uploads(vec![Ok(record(
        "att-steer-ok",
        "steer-ok.txt",
        Some(THREAD_A),
    ))]);
    transport.push_steer(Ok(completed_stream(THREAD_A, "turn-steered-1")));
    let mut saved_record = record("att-steer-ok", "steer-ok.txt", Some(THREAD_A));
    saved_record.turn_id = Some("turn-steered-1".to_owned());
    transport.set_fallback_snapshot(snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-steered-1",
            "msg-turn-steered-1",
            "Steer it.",
            vec![saved_record],
        ),
    ));
    let (mut state, clock) = thread_a_state(Arc::new(transport.clone()));
    state
        .turn_state
        .accept_turn(THREAD_A, "Initial prompt.", MODEL_ID);
    let events = b"data: {\"type\":\"turn/started\",\"threadId\":\"thread-send-a\",\"turnId\":\"turn-running-1\",\"clientMessageId\":\"msg-turn-running-1\",\"route\":{\"taskType\":\"quick_fact\",\"effort\":\"instant\",\"answerShape\":\"concise_direct\",\"needsWebSearch\":false,\"searchQueries\":[],\"needsCodeSandbox\":false,\"memoryDepth\":\"none\",\"candidateSkillNames\":[],\"shouldClarify\":false}}\n\ndata: {\"type\":\"turn/completed\",\"threadId\":\"thread-send-a\",\"turnId\":\"turn-running-1\",\"status\":\"completed\"}\n\n";
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event)).expect("seed events parse");
    for (index, event) in decoded.into_iter().take(1).enumerate() {
        state
            .turn_state
            .apply_event(THREAD_A, index as u64 + 1, &event);
    }
    let mut rt = TestRuntime::new(state, clock);

    stage_ready(&mut rt, &file, "steer-ok.txt", "att-steer-ok");
    rt.rt.state.set_draft_text("Steer with the file.");
    rt.submit();

    rt.wait_until("steer chip consumed", |state| {
        state.staged_attachments_for_current_scope().is_empty() && state.active_steers.is_empty()
    });
    let steers = transport.steer_calls();
    assert_eq!(steers.len(), 1);
    assert_eq!(
        steers[0].1.attachment_ids.as_deref(),
        Some(["att-steer-ok".to_owned()].as_slice())
    );
    assert!(
        transport.open_calls().is_empty(),
        "a steer must not open a new turn"
    );
    // The steered turn's saved attachment renders once after reconciliation.
    rt.wait_until("steered snapshot installed", |state| {
        state.selected_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot
                .turns
                .iter()
                .any(|turn| turn.id == "turn-steered-1")
        })
    });
    rt.pump();
    rt.settle();
    assert_eq!(
        rt.element_count(&saved_attachment_key("turn-steered-1", "att-steer-ok")),
        1
    );
}

#[test]
fn upload_during_send_is_not_swept_into_the_snapshot() {
    let temp = TempDir::new("during-send");
    let first = temp.write("first.txt", b"first-bytes");
    let second = temp.write("second.txt", b"second-bytes!");
    let transport = SendTransport::with_uploads(vec![
        Ok(record("att-first", "first.txt", Some(THREAD_A))),
        Ok(record("att-second", "second.txt", Some(THREAD_A))),
    ]);
    let gate = Gate::new();
    transport.push_open_gated(
        Arc::clone(&gate),
        Ok(completed_stream(THREAD_A, "turn-during-1")),
    );
    let mut saved_record = record("att-first", "first.txt", Some(THREAD_A));
    saved_record.turn_id = Some("turn-during-1".to_owned());
    transport.set_fallback_snapshot(snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-during-1",
            "msg-turn-during-1",
            "Compare these.",
            vec![saved_record],
        ),
    ));
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    stage_ready(&mut rt, &first, "first.txt", "att-first");
    rt.rt.state.set_draft_text("Compare these.");
    rt.submit();
    assert!(
        gate.wait_started(Duration::from_secs(5)),
        "gated open must be in flight"
    );
    // A new upload completes while the first send is still unaccepted.
    stage_ready(&mut rt, &second, "second.txt", "att-second");
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 1);
    assert_eq!(
        opens[0].1.attachment_ids.as_deref(),
        Some(["att-first".to_owned()].as_slice()),
        "late upload must not join the frozen snapshot: {:?}",
        opens[0].1
    );

    gate.release();
    rt.wait_until("first consumed, second kept", |state| {
        let entries = state.staged_attachments_for_current_scope();
        entries.len() == 1
            && entries[0].filename == "second.txt"
            && entries[0].status == AttachmentStageStatus::Ready
    });
    assert_eq!(transport.uploads().len(), 2);
}

#[test]
fn switched_thread_acceptance_consumes_origin_scope_only() {
    let temp = TempDir::new("switched");
    let file = temp.write("switched.txt", b"switched-bytes");
    let transport = SendTransport::with_uploads(vec![Ok(record(
        "att-switched",
        "switched.txt",
        Some(THREAD_A),
    ))]);
    let gate = Gate::new();
    transport.push_open_gated(
        Arc::clone(&gate),
        Ok(completed_stream(THREAD_A, "turn-switched-1")),
    );
    let mut saved_record = record("att-switched", "switched.txt", Some(THREAD_A));
    saved_record.turn_id = Some("turn-switched-1".to_owned());
    transport.set_fallback_snapshot(snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-switched-1",
            "msg-turn-switched-1",
            "In A.",
            vec![saved_record],
        ),
    ));
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let scope_a = "placeholder";
    let _ = scope_a;
    let mut rt = TestRuntime::new(state, clock);
    let scope_a = scope_of(&rt.rt.state, Some(THREAD_A));

    stage_ready(&mut rt, &file, "switched.txt", "att-switched");
    rt.rt.state.set_draft_text("In A.");
    rt.submit();
    assert!(gate.wait_started(Duration::from_secs(5)));
    rt.switch_to(THREAD_B);
    rt.rt.state.set_draft_text("In B, unsent.");
    gate.release();

    rt.wait_until("A chip consumed while B selected", |state| {
        state
            .staged_attachments
            .get(&scope_a)
            .is_none_or(Vec::is_empty)
            && state.active_sends.is_empty()
    });
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 1);
    assert_eq!(opens[0].0, THREAD_A, "the send stays bound to thread A");
    assert_eq!(
        opens[0].1.attachment_ids.as_deref(),
        Some(["att-switched".to_owned()].as_slice())
    );
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "thread B must never show A's chip"
    );
    assert_eq!(rt.rt.state.draft.text.trim(), "In B, unsent.");
    assert!(
        rt.rt
            .state
            .staged_attachments
            .get(&scope_a)
            .is_none_or(Vec::is_empty),
        "accepted chip left its origin scope even after the switch"
    );
}

#[test]
fn lost_response_after_acceptance_reconciles_snapshot_before_reuse() {
    let temp = TempDir::new("lost-response");
    let file = temp.write("lost.txt", b"lost-bytes!!");
    let transport =
        SendTransport::with_uploads(vec![Ok(record("att-lost", "lost.txt", Some(THREAD_A)))]);
    let gate = Gate::new();
    // The open fails ambiguously (Protocol) even though the server accepted.
    transport.push_open_gated(Arc::clone(&gate), Err(ClientError::ExpectedEventStream));
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    stage_ready(&mut rt, &file, "lost.txt", "att-lost");
    rt.rt.state.set_draft_text("Summarize the lost file.");
    rt.submit();
    assert!(gate.wait_started(Duration::from_secs(5)));
    // While the ambiguous open is gated, read the client message ID the send
    // carries and queue the reconciling snapshot the server would return.
    let client_message_id = rt
        .rt
        .state
        .active_sends
        .values()
        .next()
        .expect("active send while gated")
        .client_message_id
        .clone();
    let mut saved_record = record("att-lost", "lost.txt", Some(THREAD_A));
    saved_record.turn_id = Some("turn-lost-1".to_owned());
    transport.push_snapshot(Ok(snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-lost-1",
            &client_message_id,
            "Summarize the lost file.",
            vec![saved_record],
        ),
    )));
    gate.release();

    rt.wait_until("reconciled and consumed", |state| {
        state.staged_attachments_for_current_scope().is_empty()
            && state.reconcile_blocked_scopes.is_empty()
            && state.pending_attachment_reconciliations.is_empty()
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.iter().any(|turn| turn.id == "turn-lost-1"))
    });
    assert_eq!(transport.snapshot_calls(), vec![THREAD_A.to_owned()]);
    let opens = transport.open_calls();
    assert_eq!(
        opens.len(),
        1,
        "the ambiguous write is never resent automatically"
    );
    assert_eq!(
        opens[0].1.client_message_id.as_deref(),
        Some(client_message_id.as_str())
    );
    rt.pump();
    rt.settle();
    assert_eq!(
        rt.element_count(&saved_attachment_key("turn-lost-1", "att-lost")),
        1
    );
    assert_eq!(
        rt.rt.state.draft.text.trim(),
        "",
        "reconciliation-proven acceptance must clear the acknowledged draft"
    );
    assert!(
        rt.rt.state.scoped_drafts.is_empty(),
        "no stale scoped draft copy may remain after reconciliation"
    );
}

#[test]
fn reselection_snapshot_proves_ambiguous_acceptance_without_reuse() {
    let temp = TempDir::new("reload-proves");
    let file = temp.write("reload.txt", b"reload-bytes!");
    let transport =
        SendTransport::with_uploads(vec![Ok(record("att-reload", "reload.txt", Some(THREAD_A)))]);
    let open_gate = Gate::new();
    // The open fails ambiguously (Protocol) even though the server accepted.
    transport.push_open_gated(
        Arc::clone(&open_gate),
        Err(ClientError::ExpectedEventStream),
    );
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    stage_ready(&mut rt, &file, "reload.txt", "att-reload");
    rt.rt.state.set_draft_text("Summarize the reloaded file.");
    rt.submit();
    assert!(open_gate.wait_started(Duration::from_secs(5)));
    let client_message_id = rt
        .rt
        .state
        .active_sends
        .values()
        .next()
        .expect("active send while gated")
        .client_message_id
        .clone();
    let mut saved_record = record("att-reload", "reload.txt", Some(THREAD_A));
    saved_record.turn_id = Some("turn-reload-1".to_owned());
    let proving_snapshot = snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-reload-1",
            &client_message_id,
            "Summarize the reloaded file.",
            vec![saved_record],
        ),
    );
    // The dedicated reconciliation fetch is gated: it claims this step and
    // blocks, so it cannot be the snapshot that proves acceptance below.
    // A thread re-selection/reload fetch falls back to the same proof.
    let reconcile_gate = Gate::new();
    transport.push_snapshot_gated(Arc::clone(&reconcile_gate), Ok(proving_snapshot.clone()));
    transport.set_fallback_snapshot(proving_snapshot.clone());
    open_gate.release();

    rt.wait_until("ambiguous watch registered", |state| {
        !state.pending_attachment_reconciliations.is_empty()
    });
    assert!(
        reconcile_gate.wait_started(Duration::from_secs(5)),
        "reconciliation fetch must claim the gated snapshot first"
    );
    assert_eq!(
        rt.rt.state.staged_attachments_for_current_scope().len(),
        1,
        "chips stay staged while the outcome is uncertain"
    );
    assert_eq!(
        rt.rt.state.draft.text.trim(),
        "Summarize the reloaded file."
    );

    // Re-selecting the same thread dispatches a fresh snapshot through the
    // `apply_thread_snapshot` reload path (not the reconciliation fetch).
    assert!(rt.rt.state.select_thread(THREAD_A));
    rt.pump();
    rt.settle();
    rt.wait_until(
        "reselection snapshot consumed chips and cleared draft",
        |state| {
            state.staged_attachments_for_current_scope().is_empty()
                && state.pending_attachment_reconciliations.is_empty()
                && state.reconcile_blocked_scopes.is_empty()
                && state.draft.text.trim().is_empty()
                && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.turns.iter().any(|turn| turn.id == "turn-reload-1")
                })
        },
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![THREAD_A.to_owned(), THREAD_A.to_owned()],
        "reconciliation fetch first (still gated), then the reselection reload"
    );
    assert!(
        rt.rt.state.scoped_drafts.is_empty(),
        "no stale scoped draft copy may remain after reselection proof"
    );

    // Releasing the gated reconciliation reply changes nothing: the watch is
    // already resolved and the accepted chips were consumed by the reload.
    reconcile_gate.release();
    rt.pump();
    rt.settle();

    transport.push_open(Ok(completed_stream(THREAD_A, "turn-reload-2")));
    let second_snapshot = {
        let mut snapshot = proving_snapshot;
        let mut turn2 = saved_turn(
            THREAD_A,
            "turn-reload-2",
            "msg-turn-reload-2",
            "Second message.",
            Vec::new(),
        );
        turn2.parent_turn_id = Some("turn-reload-1".to_owned());
        snapshot.turns.push(turn2);
        snapshot.active_path_turn_ids =
            vec!["turn-reload-1".to_owned(), "turn-reload-2".to_owned()];
        snapshot.thread.active_leaf_turn_id = Some("turn-reload-2".to_owned());
        snapshot
    };
    transport.set_fallback_snapshot(second_snapshot);
    rt.rt.state.set_draft_text("Second message.");
    rt.submit();
    rt.wait_until("second send accepted without reuse", |state| {
        state.active_sends.is_empty()
            && state
                .turn_state
                .turn(THREAD_A)
                .is_some_and(|live| live.turn_id == "turn-reload-2")
    });
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 2, "{opens:?}");
    assert_eq!(
        opens[0].1.attachment_ids.as_deref(),
        Some(["att-reload".to_owned()].as_slice())
    );
    assert!(
        opens[1].1.attachment_ids.is_none(),
        "the reload-proven attachment ID must never be reused: {:?}",
        opens[1].1
    );
}

#[test]
fn deleted_attachment_rejection_preserves_chips_and_draft() {
    let temp = TempDir::new("deleted");
    let file = temp.write("gone.txt", b"gone-bytes!!");
    let transport =
        SendTransport::with_uploads(vec![Ok(record("att-gone", "gone.txt", Some(THREAD_A)))]);
    // Server-side the record (or its bytes) are gone: 400 InvalidAttachment.
    transport.push_open(Err(http_error(
        400,
        "POST",
        "/api/threads/thread-send-a/turns",
    )));
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    let local_id = stage_ready(&mut rt, &file, "gone.txt", "att-gone");
    rt.rt.state.set_draft_text("Use the deleted file.");
    rt.submit();

    rt.wait_until("400 rejection surfaced", |state| {
        state.send_error.is_some()
            && state.active_sends.is_empty()
            && state.submit_intents.is_empty()
    });
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 1);
    assert_eq!(
        opens[0].1.attachment_ids.as_deref(),
        Some(["att-gone".to_owned()].as_slice())
    );
    assert_eq!(rt.rt.state.draft.text.trim(), "Use the deleted file.");
    let entries = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(
        entries.len(),
        1,
        "rejection must preserve the chip: {entries:?}"
    );
    assert_eq!(entries[0].local_id, local_id);
    assert_eq!(entries[0].status, AttachmentStageStatus::Ready);
    assert!(
        !rt.rt.state.is_reconcile_blocked_for_selected(),
        "a definite 400 is not ambiguous and must not block the scope"
    );
    assert!(transport.snapshot_calls().is_empty());
}

#[test]
fn accepted_attachment_is_never_reused_by_the_next_message() {
    let temp = TempDir::new("no-reuse");
    let file = temp.write("once.txt", b"once-bytes!!");
    let transport =
        SendTransport::with_uploads(vec![Ok(record("att-once", "once.txt", Some(THREAD_A)))]);
    transport.push_open(Ok(completed_stream(THREAD_A, "turn-once-1")));
    let mut first = record("att-once", "once.txt", Some(THREAD_A));
    first.turn_id = Some("turn-once-1".to_owned());
    transport.set_fallback_snapshot(snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-once-1",
            "msg-turn-once-1",
            "First use.",
            vec![first],
        ),
    ));
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    stage_ready(&mut rt, &file, "once.txt", "att-once");
    rt.rt.state.set_draft_text("First use.");
    rt.submit();
    rt.wait_until("first chip consumed", |state| {
        state.staged_attachments_for_current_scope().is_empty() && state.active_sends.is_empty()
    });
    // Let the first stream finish and its snapshot install so the thread idle.
    rt.wait_until("first turn saved", |state| {
        state
            .selected_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.turns.iter().any(|turn| turn.id == "turn-once-1"))
    });

    transport.push_open(Ok(completed_stream(THREAD_A, "turn-once-2")));
    let second_snapshot = {
        let mut snapshot = transport
            .lock()
            .fallback_snapshots
            .get(THREAD_A)
            .cloned()
            .expect("fallback snapshot");
        let mut turn2 = saved_turn(
            THREAD_A,
            "turn-once-2",
            "msg-turn-once-2",
            "Second use.",
            Vec::new(),
        );
        turn2.parent_turn_id = Some("turn-once-1".to_owned());
        snapshot.turns.push(turn2);
        snapshot.active_path_turn_ids = vec!["turn-once-1".to_owned(), "turn-once-2".to_owned()];
        snapshot.thread.active_leaf_turn_id = Some("turn-once-2".to_owned());
        snapshot
    };
    transport.set_fallback_snapshot(second_snapshot);

    rt.rt.state.set_draft_text("Second use.");
    rt.submit();
    rt.wait_until("second send accepted", |state| {
        state.active_sends.is_empty()
            && state
                .turn_state
                .turn(THREAD_A)
                .is_some_and(|live| live.turn_id == "turn-once-2")
    });
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 2);
    assert_eq!(
        opens[0].1.attachment_ids.as_deref(),
        Some(["att-once".to_owned()].as_slice())
    );
    assert!(
        opens[1].1.attachment_ids.is_none(),
        "an accepted attachment ID must never be reused: {:?}",
        opens[1].1
    );
}

#[test]
fn snapshot_never_exceeds_ten_ids_and_extra_chip_stays() {
    let temp = TempDir::new("ten-cap");
    let mut paths = Vec::new();
    let mut results = Vec::new();
    for index in 0..11 {
        let filename = format!("cap-{index:02}.txt");
        paths.push(temp.write(&filename, b"cap-bytes"));
        results.push(Ok(record(
            &format!("att-cap-{index:02}"),
            &filename,
            Some(THREAD_A),
        )));
    }
    let transport = SendTransport::with_uploads(results);
    let gate = Gate::new();
    transport.push_open_gated(
        Arc::clone(&gate),
        Ok(completed_stream(THREAD_A, "turn-cap-1")),
    );
    let (state, clock) = thread_a_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&paths));
    rt.wait_until("all eleven ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .filter(|entry| entry.status == AttachmentStageStatus::Ready)
            .count()
            == 11
    });
    rt.rt.state.set_draft_text("Too many files.");
    rt.submit();
    assert!(gate.wait_started(Duration::from_secs(5)));
    let opens = transport.open_calls();
    assert_eq!(opens.len(), 1);
    let sent = opens[0].1.attachment_ids.clone().expect("snapshot IDs");
    assert_eq!(sent.len(), 10, "protocol cap: {sent:?}");
    assert!(sent.iter().all(|id| id.starts_with("att-cap-")));

    gate.release();
    rt.wait_until("ten consumed, one remains", |state| {
        state.staged_attachments_for_current_scope().len() == 1 && state.active_sends.is_empty()
    });
    let remaining = &rt.rt.state.staged_attachments_for_current_scope()[0];
    let remaining_id = remaining
        .record
        .as_ref()
        .expect("remaining record")
        .id
        .clone();
    assert!(
        !sent.contains(&remaining_id),
        "the unsent eleventh chip stays staged with its own record"
    );
    assert_eq!(remaining.status, AttachmentStageStatus::Ready);
}

#[test]
fn explicit_download_fetches_bytes_and_missing_content_is_reported() {
    let temp = TempDir::new("download");
    let _ = &temp;
    let kept = record("att-kept", "kept.txt", Some(THREAD_A));
    let mut kept_saved = kept.clone();
    kept_saved.turn_id = Some("turn-dl-1".to_owned());
    let mut missing_saved = record("att-missing", "missing.txt", Some(THREAD_A));
    missing_saved.turn_id = Some("turn-dl-1".to_owned());
    let snapshot = snapshot_with_turn(
        thread_summary(THREAD_A),
        saved_turn(
            THREAD_A,
            "turn-dl-1",
            "msg-turn-dl-1",
            "Download these.",
            vec![kept_saved, missing_saved],
        ),
    );
    let transport = SendTransport::default();
    transport.push_download(Ok(AttachmentDownload {
        bytes: b"kept-bytes".to_vec(),
        mime_type: Some("text/plain".to_owned()),
        filename: Some("kept.txt".to_owned()),
    }));
    transport.push_download(Err(http_error(404, "GET", "/api/attachments/att-missing")));
    let (state, clock) = base_state(Arc::new(transport.clone()), Some(THREAD_A), Some(snapshot));
    let mut rt = TestRuntime::new(state, clock);

    // Metadata renders with its explicit actions; nothing is fetched yet.
    assert!(
        rt.element(&saved_attachment_key("turn-dl-1", "att-kept"))
            .is_some()
    );
    assert!(
        rt.element(&saved_attachment_download_key("turn-dl-1", "att-kept"))
            .is_some()
    );
    assert!(transport.downloads().is_empty());

    rt.click_key(&saved_attachment_download_key("turn-dl-1", "att-kept"));
    rt.wait_until("bytes downloaded", |state| {
        state.downloaded_attachments.contains_key("att-kept")
    });
    assert_eq!(
        rt.rt.state.downloaded_attachments["att-kept"],
        b"kept-bytes".to_vec()
    );
    let status = rt
        .element(&saved_attachment_status_key("turn-dl-1", "att-kept"))
        .expect("downloaded status renders");
    assert!(
        status
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Downloaded")),
        "{status:?}"
    );

    rt.click_key(&saved_attachment_download_key("turn-dl-1", "att-missing"));
    rt.wait_until("missing content reported", |state| {
        state.attachment_download_errors.contains_key("att-missing")
    });
    assert_eq!(
        rt.rt.state.attachment_download_errors["att-missing"],
        "Attachment content is missing"
    );
    let status = rt
        .element(&saved_attachment_status_key("turn-dl-1", "att-missing"))
        .expect("missing status renders");
    assert!(
        status
            .text
            .as_deref()
            .is_some_and(|text| text.contains("missing")),
        "{status:?}"
    );
    assert_eq!(
        transport.downloads().len(),
        2,
        "only the two explicit presses fetch bytes"
    );
}

#[test]
fn attachments_scene_is_registered_and_shows_stored_metadata() {
    assert!(
        scenes::SCENES
            .iter()
            .any(|(name, _)| *name == "attachments"),
        "attachments scene must be registered"
    );
    let _ = app_spec();
    let mut runtime = app()
        .wheel_glide(false)
        .with_state({
            let mut state = AppState::default();
            scenes::attachments(&mut state);
            state
        })
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    runtime.frame(0.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();

    assert!(
        runtime.overflow_warnings().is_empty(),
        "attachments scene must not overflow: {:?}",
        runtime.overflow_warnings()
    );
    let elements = runtime.elements();
    for attachment_id in ["att-saved-notes", "att-saved-budget"] {
        let key = saved_attachment_key("turn-upload-1", attachment_id);
        assert_eq!(
            elements
                .iter()
                .filter(|element| element.key.as_deref() == Some(key.as_str()))
                .count(),
            1,
            "stored attachment {attachment_id} renders once"
        );
        let download_key = saved_attachment_download_key("turn-upload-1", attachment_id);
        let button = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(download_key.as_str()))
            .unwrap_or_else(|| panic!("missing download action for {attachment_id}"));
        assert!(button.focusable && !button.disabled, "{button:?}");
    }
    let texts: Vec<String> = elements
        .iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(
        texts.iter().any(|text| text.contains("notes.txt")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.contains("budget.csv")),
        "{texts:?}"
    );
    assert!(
        runtime.state.downloaded_attachments.is_empty()
            && runtime.state.pending_attachment_downloads.is_empty(),
        "the deterministic scene fetches no bytes"
    );
    // The next message's staged chip is still in the composer scope.
    assert!(
        !runtime
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "scene keeps the unsent staged chips"
    );
}
