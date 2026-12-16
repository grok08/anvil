mod support;

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, ModelCatalog, NullableField, ParentTurnId, StartTurnRequest,
    ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::flags::PartialExperimentFlags;
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, PendingRequest, ReconcileKind,
    ReconcileRequest, ResourceKind, SceneMode, SendStage,
};
use anvil_desktop::drafts::{DraftMap, DraftRepository};
use anvil_desktop::views::composer::{COMPOSER_INPUT_KEY, COMPOSER_SEND_KEY, COMPOSER_VERIFY_KEY};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::RECONCILE_RETRY_KEY;
use anvil_desktop::worker::{
    BackendError, BackendMsg, BackendPayload, BackendReply, COMMAND_QUEUE_CAPACITY, Command,
    DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream,
};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime, Waker};
use support::{CannedResponse, TestResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";

fn thread(id: &str, title: &str, active_leaf_turn_id: Option<&str>) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn empty_snapshot(thread: ThreadSummary) -> ThreadSnapshot {
    ThreadSnapshot {
        thread,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    }
}

fn item(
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
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn completed_snapshot(
    summary: ThreadSummary,
    turn_id: &str,
    prompt: &str,
    answer: &str,
) -> ThreadSnapshot {
    let mut summary = summary;
    summary.active_leaf_turn_id = Some(turn_id.to_owned());
    let turn = TurnRecord {
        id: turn_id.to_owned(),
        thread_id: summary.id.clone(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:01.000Z".to_owned()),
        items: vec![
            item(
                &format!("item-{turn_id}-user"),
                turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                prompt,
            ),
            item(
                &format!("item-{turn_id}-answer"),
                turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                answer,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    ThreadSnapshot {
        thread: summary,
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id.to_owned()],
    }
}

fn running_snapshot(
    mut summary: ThreadSummary,
    turn_id: &str,
    prompt: &str,
    partial: &str,
) -> ThreadSnapshot {
    summary.active_leaf_turn_id = Some(turn_id.to_owned());
    let turn = TurnRecord {
        id: turn_id.to_owned(),
        thread_id: summary.id.clone(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Running,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: None,
        items: vec![
            item(
                &format!("item-{turn_id}-user"),
                turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                prompt,
            ),
            item(
                &format!("item-{turn_id}-answer"),
                turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                partial,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    ThreadSnapshot {
        thread: summary,
        turns: vec![turn],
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
        *lock.lock().unwrap_or_else(|err| err.into_inner()) = true;
        ready.notify_all();
    }

    fn wait(&self) {
        let (lock, ready) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|err| err.into_inner());
        let _guard = ready
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|err| err.into_inner());
    }
}

struct CreateStep {
    gate: Option<Gate>,
    result: Result<ThreadSummary, &'static str>,
    protocol_error: bool,
}

struct OpenStep {
    gate: Option<Gate>,
    result: Result<Receiver<Vec<u8>>, &'static str>,
    protocol_error: bool,
}

struct SnapshotStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

struct ThreadsStep {
    gate: Option<Gate>,
    result: Result<Vec<ThreadSummary>, &'static str>,
}

#[derive(Default)]
struct ScriptedState {
    create_calls: Vec<CreateThreadRequest>,
    open_calls: Vec<(String, StartTurnRequest)>,
    snapshot_calls: Vec<String>,
    threads_calls: usize,
    create_steps: VecDeque<CreateStep>,
    open_steps: VecDeque<OpenStep>,
    snapshot_steps: VecDeque<SnapshotStep>,
    threads_steps: VecDeque<ThreadsStep>,
}

#[derive(Clone, Default)]
struct ScriptedTransport {
    state: Arc<Mutex<ScriptedState>>,
}

impl std::fmt::Debug for ScriptedTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|err| err.into_inner());
        formatter
            .debug_struct("ScriptedTransport")
            .field("create_calls", &state.create_calls.len())
            .field("open_calls", &state.open_calls.len())
            .field("snapshot_calls", &state.snapshot_calls.len())
            .finish()
    }
}

impl ScriptedTransport {
    fn new() -> Self {
        Self::default()
    }

    fn push_create(&self, result: Result<ThreadSummary, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .create_steps
            .push_back(CreateStep {
                gate: None,
                result,
                protocol_error: false,
            });
    }

    fn push_create_lost_response(&self) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .create_steps
            .push_back(CreateStep {
                gate: None,
                result: Err("lost create response"),
                protocol_error: true,
            });
    }

    fn push_create_gated(&self, gate: Gate, result: Result<ThreadSummary, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .create_steps
            .push_back(CreateStep {
                gate: Some(gate),
                result,
                protocol_error: false,
            });
    }

    fn push_open(&self, result: Result<Receiver<Vec<u8>>, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .open_steps
            .push_back(OpenStep {
                gate: None,
                result,
                protocol_error: false,
            });
    }

    fn push_open_lost_response(&self) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .open_steps
            .push_back(OpenStep {
                gate: None,
                result: Err("lost open response"),
                protocol_error: true,
            });
    }

    fn push_open_gated(&self, gate: Gate, result: Result<Receiver<Vec<u8>>, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .open_steps
            .push_back(OpenStep {
                gate: Some(gate),
                result,
                protocol_error: false,
            });
    }

    fn push_snapshot(&self, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot_steps
            .push_back(SnapshotStep { gate: None, result });
    }

    fn push_snapshot_gated(&self, gate: Gate, result: Result<ThreadSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot_steps
            .push_back(SnapshotStep {
                gate: Some(gate),
                result,
            });
    }

    fn push_threads_gated(&self, gate: Gate, result: Result<Vec<ThreadSummary>, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .threads_steps
            .push_back(ThreadsStep {
                gate: Some(gate),
                result,
            });
    }

    fn threads_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .threads_calls
    }

    fn create_calls(&self) -> Vec<CreateThreadRequest> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .create_calls
            .clone()
    }

    fn open_calls(&self) -> Vec<(String, StartTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .open_calls
            .clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot_calls
            .clone()
    }
}

fn scripted_error(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl Transport for ScriptedTransport {
    fn health(&self) -> Result<Health, ClientError> {
        Err(scripted_error("health", "unexpected health call"))
    }

    fn create_thread(&self, request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.create_calls.push(request.clone());
            state
                .create_steps
                .pop_front()
                .ok_or_else(|| scripted_error("create_thread", "no scripted create step"))?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        if step.protocol_error {
            return Err(ClientError::ExpectedEventStream);
        }
        step.result
            .map_err(|reason| scripted_error("create_thread", reason))
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.threads_calls += 1;
            state
                .threads_steps
                .pop_front()
                .ok_or_else(|| scripted_error("list_threads", "no scripted threads step"))?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        step.result
            .map_err(|reason| scripted_error("list_threads", reason))
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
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
        if step.protocol_error {
            return Err(ClientError::ExpectedEventStream);
        }
        step.result
            .map(|receiver| TurnStream::new(ChannelReader::new(receiver)))
            .map_err(|reason| scripted_error("open_turn", reason))
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.snapshot_calls.push(thread_id.to_owned());
            state
                .snapshot_steps
                .pop_front()
                .ok_or_else(|| scripted_error("get_thread_snapshot", "no scripted snapshot step"))?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        step.result
            .map_err(|reason| scripted_error("get_thread_snapshot", reason))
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

fn stream_channel() -> (Sender<Vec<u8>>, Receiver<Vec<u8>>) {
    mpsc::channel()
}

const ROUTE: &str = r#"{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}"#;

fn ev_started(thread_id: &str, turn_id: &str) -> String {
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"msg-{turn_id}","route":{ROUTE}}}"#
    )
}

fn ev_item_started(thread_id: &str, turn_id: &str, item_id: &str, kind: &str) -> String {
    format!(
        r#"{{"type":"item/started","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","role":"bubble","itemKind":"{kind}"}}"#
    )
}

fn ev_delta(thread_id: &str, turn_id: &str, item_id: &str, delta: &str) -> String {
    format!(
        r#"{{"type":"item/agentMessage/delta","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","delta":"{delta}"}}"#
    )
}

fn ev_replace(thread_id: &str, turn_id: &str, item_id: &str, text: &str) -> String {
    format!(
        r#"{{"type":"item/agentMessage/replace","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","text":"{text}"}}"#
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

fn send_events(tx: &Sender<Vec<u8>>, events: &[String]) {
    tx.send(sse_bytes(events)).expect("send sse chunk");
}

fn base_state(
    transport: Arc<ScriptedTransport>,
    selected_thread: Option<&str>,
    snapshot: Option<ThreadSnapshot>,
    threads: Vec<ThreadSummary>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::<Project>::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = selected_thread.map(str::to_owned);
    state.thread_selection_seq = u64::from(selected_thread.is_some());
    state.snapshot_status = if snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.selected_snapshot = snapshot;
    // Live headless state keeps deterministic scene startup suppression off so sends dispatch.
    state.startup_suppressed = false;
    (state, clock)
}

fn loopback_selected_state(
    server: &TestServer,
    summary: ThreadSummary,
) -> (AppState, Arc<FakeClock>) {
    let base_url = server.base_url();
    let clock = Arc::new(FakeClock::new(0.0));
    let client = anvil_client::Client::new(&base_url).expect("loopback client");
    let transport = Arc::new(anvil_desktop::worker::HttpTransport::new(client));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime.connect(&base_url).expect("connect loopback server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![summary.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = Some(summary.id.clone());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(empty_snapshot(summary));
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;
    (state, clock)
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl std::ops::Deref for TestRuntime {
    type Target = Runtime<AppState>;

    fn deref(&self) -> &Self::Target {
        &self.rt
    }
}

impl std::ops::DerefMut for TestRuntime {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.rt
    }
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        Self {
            rt,
            clock,
            time: 0.0,
        }
    }

    fn frame(&mut self) {
        self.time += 1.0 / 60.0;
        self.clock.set(self.time);
        self.rt.frame(self.time);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.frame();
    }

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&Runtime<AppState>) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.frame();
            if predicate(&self.rt) {
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; selected={:?} sends={} streams={} pending={:?} live={:?} error={:?}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.active_sends.len(),
                    self.rt.state.active_streams.len(),
                    self.rt
                        .state
                        .turn_state
                        .pending_turns()
                        .keys()
                        .collect::<Vec<_>>(),
                    self.rt.state.turn_state.turns().keys().collect::<Vec<_>>(),
                    self.rt.state.send_error,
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
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.rt.settle_all();
        self.frame();
    }

    fn focus_composer(&mut self) {
        self.click_key(COMPOSER_INPUT_KEY);
        let composer = self
            .rt
            .find_by_role("textbox", "Message composer")
            .expect("composer textbox");
        assert!(composer.focused, "clicking composer must focus textbox");
    }

    fn type_text(&mut self, text: &str) {
        self.rt.key(KeyEvent {
            key: Key::Text(text.to_owned()),
            mods: Mods::default(),
        });
        self.frame();
    }

    fn plain_enter(&mut self) {
        self.rt.key(KeyEvent::from(Key::Enter));
        self.frame();
    }

    fn select_all_and_delete(&mut self) {
        self.rt.key(KeyEvent {
            key: Key::Command('a'),
            mods: Mods {
                cmd: true,
                ctrl: true,
                ..Mods::default()
            },
        });
        self.frame();
        self.rt.key(KeyEvent::from(Key::Backspace));
        self.frame();
    }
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

fn occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

#[test]
fn first_send_creates_thread_opens_turn_commits_draft_and_sets_verify() {
    let transport = Arc::new(ScriptedTransport::new());
    let created = thread("thread-first", "New chat", None);
    let answer = "First streamed answer completes after acceptance.";
    transport.push_create(Ok(created.clone()));
    let open_gate = Gate::new();
    let (tx, rx) = stream_channel();
    transport.push_open_gated(open_gate.clone(), Ok(rx));
    transport.push_snapshot(Ok(completed_snapshot(
        created.clone(),
        "turn-first",
        "First streaming prompt",
        answer,
    )));

    let (state, clock) = base_state(transport.clone(), None, None, Vec::new());
    let mut rt = TestRuntime::new(state, clock);
    rt.click_key(COMPOSER_VERIFY_KEY);
    assert!(rt.rt.state.verify);
    rt.focus_composer();
    rt.type_text("First streaming prompt");
    rt.plain_enter();

    rt.wait_until("gated open call", |rt| {
        !rt.state.active_sends.is_empty()
            && rt
                .state
                .active_sends
                .values()
                .any(|send| send.stage == SendStage::OpeningTurn)
            && rt.state.turn_state.pending_turn("thread-first").is_none()
    });
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 1);
    let created_request = &transport.create_calls()[0];
    assert_eq!(created_request.title, None);
    assert_eq!(created_request.memory_mode, Some(ThreadMemoryMode::Full));
    assert_eq!(created_request.project_id, NullableField::Null);
    let (open_thread, open_request) = &transport.open_calls()[0];
    assert_eq!(open_thread, "thread-first");
    assert_eq!(open_request.input, "First streaming prompt");
    assert_eq!(
        open_request.model_id,
        Some(ModelSelection::Provider(MODEL_ID.to_owned()))
    );
    assert_eq!(
        open_request.flags,
        Some(PartialExperimentFlags::selective_verify_only())
    );
    assert_eq!(open_request.parent_turn_id, ParentTurnId::Omitted);
    assert!(
        open_request
            .client_message_id
            .as_deref()
            .is_some_and(|id| id.starts_with("desktop-"))
    );
    assert_eq!(open_request.read_only_memory, None);
    assert_eq!(open_request.attachment_ids, None);

    // Acceptance has not happened while open is gated: the draft still holds the prompt.
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some("thread-first")
    );
    assert_eq!(rt.rt.state.draft.text, "First streaming prompt");
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert!(!has_key(&rt.rt, "timeline-pending-turn-thread-first"));

    open_gate.open();
    rt.wait_until("turn acceptance", |rt| {
        rt.state.turn_state.pending_turn("thread-first").is_some()
            && rt.state.active_streams.len() == 1
    });
    rt.settle();

    // Only acceptance commits the matching draft and removes the pending submission.
    assert_eq!(rt.rt.state.draft.text, "");
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert!(rt.rt.state.scoped_drafts.is_empty());
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some("thread-first")
    );
    assert!(
        rt.rt
            .state
            .threads
            .as_ref()
            .is_some_and(|threads| threads[0].id == "thread-first")
    );
    assert!(rt.rt.state.running_thread_ids.contains("thread-first"));
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .pending_turn("thread-first")
            .map(|pending| pending.prompt.as_str()),
        Some("First streaming prompt")
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("You: First streaming prompt"), "{text}");
    assert!(text.contains("Turn running…"), "{text}");

    // Complete the dedicated reader stream; the refresh snapshot replaces the live turn.
    send_events(
        &tx,
        &[
            ev_started("thread-first", "turn-first"),
            ev_item_started("thread-first", "turn-first", "itm-first", "agentMessage"),
            ev_delta("thread-first", "turn-first", "itm-first", answer),
            ev_completed("thread-first", "turn-first"),
        ],
    );
    drop(tx);
    rt.wait_until("completion snapshot refresh", |rt| {
        rt.state.turn_state.turn("thread-first").is_none()
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.len() == 1)
    });
    rt.settle();
    assert_eq!(transport.snapshot_calls(), vec!["thread-first".to_owned()]);
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: First streaming prompt"),
        1,
        "{text}"
    );
    assert_eq!(rt.rt.state.send_error, None);
    assert!(!rt.rt.state.running_thread_ids.contains("thread-first"));
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
}

#[test]
fn failed_create_keeps_draft_and_shows_error() {
    let transport = Arc::new(ScriptedTransport::new());
    transport.push_create(Err("validation failed"));
    let (state, clock) = base_state(transport.clone(), None, None, Vec::new());
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Unsent after failed create");
    rt.plain_enter();

    rt.wait_until("failed create error", |rt| rt.state.send_error.is_some());
    rt.settle();
    assert_eq!(transport.create_calls().len(), 1);
    assert!(transport.open_calls().is_empty());
    assert!(transport.snapshot_calls().is_empty());
    let error = rt.rt.state.send_error.clone().unwrap();
    assert!(error.contains("validation failed"), "{error}");
    assert_eq!(rt.rt.state.draft.text, "Unsent after failed create");
    assert_eq!(rt.rt.state.selected_thread_id, None);
    assert!(rt.rt.state.active_sends.is_empty());
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    let text = all_text(&rt.rt);
    assert!(text.contains("Send failed:"), "{text}");
    assert!(text.contains("validation failed"), "{text}");
    let textbox = rt
        .rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox stays rendered after failed create");
    assert_eq!(textbox.text.as_deref(), Some("Unsent after failed create"));
    assert!(textbox.focused);
}

#[test]
fn refused_open_keeps_existing_draft_clear_of_verify_flags() {
    let transport = Arc::new(ScriptedTransport::new());
    transport.push_open(Err("turn refused (409)"));
    let summary = thread("thread-a", "Existing conversation", None);
    let snapshot = empty_snapshot(summary.clone());
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-a"),
        Some(snapshot),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Existing prompt kept after refusal");
    rt.plain_enter();

    rt.wait_until("refused open error", |rt| rt.state.send_error.is_some());
    rt.settle();
    let calls = transport.open_calls();
    assert_eq!(calls.len(), 1);
    assert!(transport.create_calls().is_empty());
    let (thread_id, request) = &calls[0];
    assert_eq!(thread_id, "thread-a");
    assert_eq!(request.input, "Existing prompt kept after refusal");
    assert_eq!(
        request.flags, None,
        "verify=false must omit flags like the web client"
    );
    assert!(request.attachment_ids.is_none());
    assert!(
        rt.rt
            .state
            .send_error
            .as_deref()
            .unwrap()
            .contains("turn refused (409)")
    );
    assert_eq!(rt.rt.state.draft.text, "Existing prompt kept after refusal");
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some("thread-a"));
    assert!(rt.rt.state.active_sends.is_empty());
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    assert!(rt.rt.state.turn_state.pending_turns().is_empty());
    let text = all_text(&rt.rt);
    assert!(text.contains("Send failed:"), "{text}");
    assert!(text.contains("turn refused (409)"), "{text}");
    assert_eq!(
        occurrences(&text, "Existing prompt kept after refusal"),
        1,
        "{text}"
    );
}

#[test]
fn text_typed_during_open_is_preserved_after_acceptance() {
    let transport = Arc::new(ScriptedTransport::new());
    let created = thread("thread-open", "New chat", None);
    let final_answer = "Accepted answer after edited draft.";
    transport.push_create(Ok(created.clone()));
    let open_gate = Gate::new();
    let (tx, rx) = stream_channel();
    transport.push_open_gated(open_gate.clone(), Ok(rx));
    transport.push_snapshot(Ok(completed_snapshot(
        created,
        "turn-open",
        "Original prompt sent to server",
        final_answer,
    )));

    let (state, clock) = base_state(transport.clone(), None, None, Vec::new());
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Original prompt sent to server");
    rt.plain_enter();
    rt.wait_until("gated open for created thread", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-open")
            && !rt.state.active_sends.is_empty()
            && transport.open_calls().len() == 1
    });

    // The new thread is active and the draft moved with it while open is still gated.
    assert_eq!(rt.rt.state.draft.text, "Original prompt sent to server");
    rt.focus_composer();
    rt.select_all_and_delete();
    rt.type_text("Edited during open");
    assert_eq!(rt.rt.state.draft.text, "Edited during open");
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&format!("{DEFAULT_SERVER_URL}|thread:thread-open"))
            .map(String::as_str),
        Some("Edited during open")
    );

    open_gate.open();
    rt.wait_until("acceptance with edited draft", |rt| {
        rt.state.turn_state.pending_turn("thread-open").is_some()
            && rt.state.active_streams.len() == 1
    });
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, "Edited during open");
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .pending_turn("thread-open")
            .map(|pending| pending.prompt.as_str()),
        Some("Original prompt sent to server")
    );
    assert_eq!(
        transport.open_calls()[0].1.input,
        "Original prompt sent to server"
    );

    send_events(
        &tx,
        &[
            ev_started("thread-open", "turn-open"),
            ev_item_started("thread-open", "turn-open", "itm-open", "agentMessage"),
            ev_delta("thread-open", "turn-open", "itm-open", final_answer),
            ev_completed("thread-open", "turn-open"),
        ],
    );
    drop(tx);
    rt.wait_until("edited draft survives refresh", |rt| {
        rt.state.turn_state.turn("thread-open").is_none()
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.len() == 1)
    });
    assert_eq!(rt.rt.state.draft.text, "Edited during open");
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, final_answer), 1, "{text}");
}

#[test]
fn background_delivery_updates_hidden_thread_and_selection_while_viewing_another() {
    let transport = Arc::new(ScriptedTransport::new());
    let alpha = thread("thread-a", "Alpha background", None);
    let beta = thread("thread-b", "Beta selected", None);
    let alpha_snapshot = empty_snapshot(alpha.clone());
    let beta_snapshot = empty_snapshot(beta.clone());
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    transport.push_snapshot(Ok(beta_snapshot.clone()));
    let answer = "Alpha background answer arrives while beta stays selected.";
    transport.push_snapshot(Ok(completed_snapshot(
        alpha.clone(),
        "turn-alpha",
        "Alpha background question",
        answer,
    )));
    transport.push_snapshot(Ok(completed_snapshot(
        alpha.clone(),
        "turn-alpha",
        "Alpha background question",
        answer,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-a"),
        Some(alpha_snapshot),
        vec![alpha, beta],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Alpha background question");
    rt.plain_enter();
    rt.wait_until("alpha accepted", |rt| {
        rt.state.active_streams.len() == 1 && rt.state.turn_state.pending_turn("thread-a").is_some()
    });

    // Navigate to beta while alpha's dedicated reader keeps streaming.
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-b"));
    });
    rt.wait_until("beta snapshot loaded", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-b")
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == "thread-b")
    });
    send_events(
        &tx,
        &[
            ev_started("thread-a", "turn-alpha"),
            ev_item_started("thread-a", "turn-alpha", "itm-alpha", "agentMessage"),
            ev_delta("thread-a", "turn-alpha", "itm-alpha", answer),
        ],
    );
    rt.wait_until("alpha prose delivered in background", |rt| {
        rt.state
            .turn_state
            .turn("thread-a")
            .and_then(|live| live.item("itm-alpha"))
            .is_some_and(|item| item.text == answer)
    });
    rt.settle();
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert!(rt.rt.state.running_thread_ids.contains("thread-a"));
    assert!(!rt.rt.state.running_thread_ids.contains("thread-b"));
    let text = all_text(&rt.rt);
    assert!(!text.contains(answer), "{text}");
    assert!(!text.contains("Alpha background question"), "{text}");
    let row = find_by_key(&rt.rt, "thread-row-thread-a");
    assert!(
        row.label.as_deref().unwrap_or_default().contains("Running"),
        "{:?}",
        row.label
    );

    // Completing in the background refreshes alpha's saved snapshot without touching beta's view.
    send_events(&tx, &[ev_completed("thread-a", "turn-alpha")]);
    drop(tx);
    rt.wait_until("background refresh reconciled", |rt| {
        rt.state.turn_state.turn("thread-a").is_none() && transport.snapshot_calls().len() >= 2
    });
    rt.settle();
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .map(|snapshot| snapshot.thread.id.as_str()),
        Some("thread-b")
    );
    assert!(!rt.rt.state.running_thread_ids.contains("thread-a"));
    let text = all_text(&rt.rt);
    assert!(!text.contains(answer), "{text}");

    // Selecting alpha back fetches the saved completed snapshot and shows the answer once.
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-a"));
    });
    rt.wait_until("alpha reloaded", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-a")
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.len() == 1)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Alpha background question"),
        1,
        "{text}"
    );
}

#[test]
fn stream_replacement_discards_provisional_text_and_renders_corrected_answer_once() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-correction", "Correction review", None);
    let snapshot = empty_snapshot(summary.clone());
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let corrected = "Corrected answer after correction";
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-correction",
        "Replace the draft answer",
        corrected,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-correction"),
        Some(snapshot),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Replace the draft answer");
    rt.plain_enter();
    rt.wait_until("correction stream accepted", |rt| {
        rt.state.active_streams.len() == 1
    });

    send_events(
        &tx,
        &[
            ev_started("thread-correction", "turn-correction"),
            ev_item_started(
                "thread-correction",
                "turn-correction",
                "itm-correction",
                "agentMessage",
            ),
            ev_delta(
                "thread-correction",
                "turn-correction",
                "itm-correction",
                "Provisional draft should disappear completely",
            ),
        ],
    );
    rt.wait_until("provisional prose visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-correction")
            .and_then(|live| live.item("itm-correction"))
            .is_some_and(|item| item.text.starts_with("Provisional"))
    });
    let text = all_text(&rt.rt);
    assert!(text.contains("Provisional"), "{text}");

    send_events(
        &tx,
        &[
            ev_replace(
                "thread-correction",
                "turn-correction",
                "itm-correction",
                "Corrected answer",
            ),
            ev_delta(
                "thread-correction",
                "turn-correction",
                "itm-correction",
                " after correction",
            ),
            ev_completed("thread-correction", "turn-correction"),
        ],
    );
    drop(tx);
    rt.wait_until("corrected final reconciled", |rt| {
        rt.state.turn_state.turn("thread-correction").is_none()
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.len() == 1)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert!(!text.contains("Provisional"), "{text}");
    assert_eq!(occurrences(&text, corrected), 1, "{text}");
}

#[test]
fn answer_is_visible_before_final_chunk() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-stream", "Streaming visibility", None);
    let snapshot = empty_snapshot(summary.clone());
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let first_chunk = "The answer begins streaming before the final chunk arrives.";
    let final_answer = "The answer begins streaming before the final chunk arrives. FINAL_TAIL";
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-stream",
        "Show the streaming answer",
        final_answer,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-stream"),
        Some(snapshot),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Show the streaming answer");
    rt.plain_enter();
    rt.wait_until("stream accepted", |rt| rt.state.active_streams.len() == 1);

    send_events(
        &tx,
        &[
            ev_started("thread-stream", "turn-stream"),
            ev_item_started("thread-stream", "turn-stream", "itm-stream", "agentMessage"),
            ev_delta("thread-stream", "turn-stream", "itm-stream", first_chunk),
        ],
    );
    rt.wait_until("first chunk visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-stream")
            .and_then(|live| live.item("itm-stream"))
            .is_some_and(|item| item.text == first_chunk)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert!(text.contains(first_chunk), "{text}");
    assert!(!text.contains("FINAL_TAIL"), "{text}");
    assert!(text.contains("Turn running…"), "{text}");
    assert!(
        rt.rt.state.active_streams.len() == 1,
        "stream is still open"
    );

    send_events(
        &tx,
        &[
            ev_delta("thread-stream", "turn-stream", "itm-stream", " FINAL_TAIL"),
            ev_completed("thread-stream", "turn-stream"),
        ],
    );
    drop(tx);
    rt.wait_until("final chunk reconciled", |rt| {
        rt.state.turn_state.turn("thread-stream").is_none()
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.len() == 1)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, final_answer), 1, "{text}");
    assert!(!text.contains("Turn running…"), "{text}");
}

#[test]
fn delayed_snapshot_keeps_live_answer_visible_and_applies_without_duplicates_after_reload() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-delay", "Delayed snapshot review", None);
    let initial_snapshot = empty_snapshot(summary.clone());
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let answer = "The streamed answer is visible before its snapshot arrives.";
    let snapshot_gate = Gate::new();
    transport.push_snapshot_gated(
        snapshot_gate.clone(),
        Ok(completed_snapshot(
            summary.clone(),
            "turn-delay",
            "Delay the snapshot refresh",
            answer,
        )),
    );

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-delay"),
        Some(initial_snapshot),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Delay the snapshot refresh");
    rt.plain_enter();
    rt.wait_until("delayed stream accepted", |rt| {
        rt.state.active_streams.len() == 1
    });
    send_events(
        &tx,
        &[
            ev_started("thread-delay", "turn-delay"),
            ev_item_started("thread-delay", "turn-delay", "itm-delay", "agentMessage"),
            ev_delta("thread-delay", "turn-delay", "itm-delay", answer),
            ev_completed("thread-delay", "turn-delay"),
        ],
    );
    drop(tx);

    // The refresh request is in flight and blocked; the completed live turn stays visible once.
    rt.wait_until("gated snapshot refresh", |rt| {
        transport.snapshot_calls().len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-delay")
                .is_some_and(|live| live.final_status_applied())
    });
    rt.settle();
    assert_eq!(rt.rt.state.turn_state.pending_turns().len(), 0);
    assert!(
        rt.rt
            .state
            .turn_state
            .turn("thread-delay")
            .is_some_and(|live| live.final_status_applied())
    );
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .map(|snapshot| snapshot.turns.len()),
        Some(0),
        "saved snapshot has not been refreshed yet"
    );
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Delay the snapshot refresh"),
        1,
        "{text}"
    );

    snapshot_gate.open();
    rt.wait_until("delayed snapshot applied", |rt| {
        rt.state.turn_state.turn("thread-delay").is_none()
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.turns.len() == 1)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Delay the snapshot refresh"),
        1,
        "{text}"
    );

    // Simulated reload: a fresh state renders the saved snapshot and the answer appears once.
    let mut reloaded = AppState {
        scene: SceneMode::Workspace,
        local_date: LocalDate::new(2026, 12, 16, 0),
        projects: Some(Vec::new()),
        projects_status: LoadState::Ready,
        threads: Some(vec![summary.clone()]),
        threads_status: LoadState::Ready,
        selected_thread_id: Some("thread-delay".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(completed_snapshot(
            summary,
            "turn-delay",
            "Delay the snapshot refresh",
            answer,
        )),
        snapshot_status: LoadState::Ready,
        startup_suppressed: true,
        ..AppState::default()
    };
    reloaded.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    let mut reload_rt = app()
        .with_state(reloaded)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    reload_rt.frame(0.0);
    reload_rt.settle_all();
    reload_rt.frame(1.0 / 60.0);
    let text = all_text(&reload_rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Delay the snapshot refresh"),
        1,
        "{text}"
    );
    assert!(!text.contains("Turn running…"), "{text}");
}

#[test]
fn first_send_loopback_http_forwards_request_bodies_and_streams_sse() {
    let thread_json = r#"{"thread":{"id":"thread-http","userId":"local","projectId":null,"title":"New chat","memoryMode":"full","activeLeafTurnId":null,"createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:00.000Z"}}"#;
    let thread_id = "thread-http";
    let turn_id = "turn-http";
    let answer = "Loopback HTTP streamed answer.";
    let events = sse_bytes(&[
        ev_started(thread_id, turn_id),
        ev_item_started(thread_id, turn_id, "itm-http", "agentMessage"),
        ev_delta(thread_id, turn_id, "itm-http", answer),
        ev_completed(thread_id, turn_id),
    ]);
    let server = TestServer::start_with(vec![
        TestResponse::Canned(CannedResponse::json(201, thread_json)),
        TestResponse::streaming(200, "text/event-stream", move |mut writer| {
            let _ = writer.write_chunk(&events);
            let _ = writer.finish();
        }),
        // The completion snapshot refresh may receive a server error without hiding the answer.
        TestResponse::Canned(CannedResponse::json(
            500,
            r#"{"error":"InternalServerError","message":"scripted snapshot failure"}"#,
        )),
    ]);
    let base_url = server.base_url();
    let clock = Arc::new(FakeClock::new(0.0));
    let client = anvil_client::Client::new(&base_url).expect("loopback client");
    let transport = Arc::new(anvil_desktop::worker::HttpTransport::new(client));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime.connect(&base_url).expect("connect loopback server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(Vec::new());
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.verify = true;
    state.startup_suppressed = false;

    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Loopback streaming prompt");
    rt.plain_enter();
    rt.wait_until("loopback answer streamed", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-http")
            && rt
                .state
                .turn_state
                .turn("thread-http")
                .and_then(|live| live.item("itm-http"))
                .is_some_and(|item| item.text == answer)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Loopback streaming prompt"),
        1,
        "{text}"
    );

    let requests = server.requests();
    assert!(requests.len() >= 2, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads");
    assert_eq!(
        requests[0].body_text(),
        r#"{"memoryMode":"full","projectId":null}"#
    );
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/threads/thread-http/turns");
    let body = requests[1].body_text();
    let client_id = body
        .split_once(r#""clientMessageId":""#)
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    assert!(client_id.starts_with("desktop-"));
    assert_eq!(
        body,
        format!(
            r#"{{"input":"Loopback streaming prompt","clientMessageId":"{client_id}","modelId":"{MODEL_ID}","flags":{{"selectiveVerify":true}}}}"#
        )
    );
}

fn loopback_single_turn_runtime(
    thread_id: &str,
    prompt: &str,
    events: Vec<u8>,
) -> (TestRuntime, TestServer) {
    let server = TestServer::start_with(vec![
        TestResponse::streaming(200, "text/event-stream", move |mut writer| {
            let _ = writer.write_chunk(&events);
            let _ = writer.finish();
        }),
        TestResponse::Canned(CannedResponse::json(
            500,
            r#"{"error":"InternalServerError","message":"scripted snapshot failure"}"#,
        )),
    ]);
    let summary = thread(thread_id, "Loopback EOF validation", None);
    let (state, clock) = loopback_selected_state(&server, summary);
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    (rt, server)
}

#[test]
fn completed_reader_ignores_foreign_turn_packets_before_advancing_sequence() {
    let id = "one-reader";
    for foreign in [
        ev_delta(id, "b", "other", "Phantom"),
        ev_started(id, "b"),
        ev_completed(id, "b"),
    ] {
        let events = sse_bytes(&[ev_started(id, "a"), ev_completed(id, "a"), foreign]);
        let (mut rt, _server) = loopback_single_turn_runtime(id, "One request", events);
        rt.wait_until("original reader closed", |rt| {
            rt.state.active_streams.is_empty() && rt.state.turn_state.turn(id).is_some()
        });
        let live = rt.state.turn_state.turn(id).unwrap();
        assert_eq!(live.turn_id, "a");
        assert_eq!(live.status, TurnStatus::Completed);
        assert_eq!(rt.state.runtime.stream_sequence(id), Some(2));
        assert!(rt.state.unreconciled_terminal_turns.is_empty());
        assert!(rt.state.send_error.is_none());
        assert!(!all_text(&rt.rt).contains("Phantom"));
    }
}

#[test]
fn truncated_reader_protects_running_turn_until_read_only_recovery() {
    for cached in [true, false] {
        let transport = Arc::new(ScriptedTransport::new());
        let id = "truncated";
        let summary = thread(id, "Truncated", None);
        let running = running_snapshot(summary.clone(), "a", "Sent", "Older text");
        let (tx, rx) = stream_channel();
        transport.push_open(Ok(rx));
        let (state, clock) = base_state(
            transport.clone(),
            Some(id),
            Some(empty_snapshot(summary.clone())),
            vec![summary.clone()],
        );
        let mut rt = TestRuntime::new(state, clock);
        rt.focus_composer();
        rt.type_text("Sent");
        rt.plain_enter();
        send_events(
            &tx,
            &[
                ev_started(id, "a"),
                ev_item_started(id, "a", "item", "agentMessage"),
                ev_delta(id, "a", "item", "Keep the partial"),
            ],
        );
        rt.wait_until("reader bound", |rt| rt.state.steer_target().is_some());
        if cached {
            transport.push_snapshot(Ok(running.clone()));
            rt.rt.update(|state, _| {
                state.select_thread(id);
            });
            rt.wait_until("cached while streaming", |rt| {
                rt.state.selected_snapshot.as_ref() == Some(&running)
            });
            assert!(!rt.state.is_reconcile_blocked_for_selected());
            transport.push_snapshot(Err("offline"));
        } else {
            transport.push_snapshot(Ok(running.clone()));
        }
        drop(tx);
        let reads = if cached { 2 } else { 1 };
        rt.wait_until("automatic check after truncation", |rt| {
            transport.snapshot_calls().len() == reads
                && rt.state.pending_snapshot_refreshes.is_empty()
        });
        rt.focus_composer();
        rt.type_text("New draft");
        assert!(rt.state.is_reconcile_blocked_for_selected());
        assert!(!rt.state.submit_composer());
        assert!(has_key(&rt.rt, RECONCILE_RETRY_KEY));
        assert!(all_text(&rt.rt).contains("Keep the partial"));
        assert!(all_text(&rt.rt).contains("stream_error"));
        transport.push_snapshot(Ok(running.clone()));
        rt.rt.update(|state, _| {
            state.select_thread(id);
        });
        rt.wait_until("reloaded running turn", |rt| {
            transport.snapshot_calls().len() == reads + 1
                && rt.state.snapshot_status == LoadState::Ready
        });
        assert!(rt.state.is_reconcile_blocked_for_selected());
        let gate = Gate::new();
        transport.push_snapshot_gated(gate.clone(), Ok(running));
        rt.click_key(RECONCILE_RETRY_KEY);
        rt.wait_until("retry dispatched", |_| {
            transport.snapshot_calls().len() == reads + 2
        });
        assert!(!rt.state.submit_composer());
        gate.open();
        rt.wait_until("retry still running", |rt| {
            rt.state.pending_reconciliations.is_empty()
        });
        assert!(rt.state.is_reconcile_blocked_for_selected());
        assert!(all_text(&rt.rt).contains("Keep the partial"));
        transport.push_snapshot(Ok(completed_snapshot(summary, "a", "Sent", "Saved result")));
        rt.click_key(RECONCILE_RETRY_KEY);
        rt.wait_until("terminal result recovered", |rt| {
            !rt.state.is_reconcile_blocked_for_selected()
        });
        assert!(rt.state.turn_state.turn(id).is_none());
        assert!(all_text(&rt.rt).contains("Saved result"));
        assert!(!has_key(&rt.rt, RECONCILE_RETRY_KEY));
        assert_eq!(rt.state.draft.text, "New draft");
        assert_eq!(transport.open_calls().len(), 1);
    }
}

#[test]
fn matching_saved_submission_renders_once_before_first_event_even_for_repeated_text() {
    for mode in ["bind", "eof", "saved"] {
        let transport = Arc::new(ScriptedTransport::new());
        let id = "repeated";
        let summary = thread(id, "Repeated", None);
        let previous = completed_snapshot(summary.clone(), "prev", "Repeat", "Earlier answer");
        let (tx, rx) = stream_channel();
        transport.push_open(Ok(rx));
        let (state, clock) = base_state(
            transport.clone(),
            Some(id),
            Some(previous.clone()),
            vec![summary.clone()],
        );
        let mut rt = TestRuntime::new(state, clock);
        rt.focus_composer();
        rt.type_text("Repeat");
        rt.plain_enter();
        rt.wait_until("pending prompt", |rt| {
            rt.state.turn_state.pending_turn(id).is_some()
        });
        assert_eq!(occurrences(&all_text(&rt.rt), "You: Repeat"), 2);
        let mut saved = running_snapshot(summary, "a", "Repeat", "Saved partial");
        saved.turns[0].client_message_id = transport.open_calls()[0]
            .1
            .client_message_id
            .clone()
            .unwrap();
        saved.turns[0].parent_turn_id = Some("prev".into());
        saved.turns.insert(0, previous.turns[0].clone());
        saved.active_path_turn_ids.insert(0, "prev".into());
        transport.push_snapshot(Ok(saved.clone()));
        rt.rt.update(|state, _| {
            state.select_thread(id);
        });
        rt.wait_until("saved pending prompt", |rt| {
            rt.state.selected_snapshot.as_ref() == Some(&saved)
        });
        assert_eq!(occurrences(&all_text(&rt.rt), "You: Repeat"), 2);
        assert!(!rt.state.is_reconcile_blocked_for_selected());
        if mode == "eof" {
            transport.push_snapshot(Err("offline"));
            drop(tx);
            rt.wait_until("pending EOF checked", |rt| {
                transport.snapshot_calls().len() == 2 && rt.state.pending_reconciliations.is_empty()
            });
            assert!(rt.state.is_reconcile_blocked_for_selected());
            assert!(has_key(&rt.rt, RECONCILE_RETRY_KEY));
            assert!(rt.state.draft.text.is_empty());
        } else {
            saved.turns[1].status = TurnStatus::Completed;
            transport.push_snapshot(Ok(saved.clone()));
            if mode == "bind" {
                send_events(&tx, &[ev_started(id, "a")]);
                rt.wait_until("bound", |rt| rt.state.steer_target().is_some());
                assert_eq!(occurrences(&all_text(&rt.rt), "You: Repeat"), 2);
                send_events(&tx, &[ev_completed(id, "a")]);
            } else {
                rt.rt.update(|state, _| {
                    state.select_thread(id);
                });
            }
            rt.wait_until("saved terminal", |rt| {
                rt.state.selected_snapshot.as_ref() == Some(&saved)
                    && rt.state.active_streams.is_empty()
            });
            assert!(rt.state.turn_state.pending_turn(id).is_none());
            assert!(rt.state.send_error.is_none());
        }
        assert_eq!(occurrences(&all_text(&rt.rt), "You: Repeat"), 2);
        assert_eq!(transport.open_calls().len(), 1);
    }
}

#[test]
fn clean_eof_without_matching_completion_fails_and_preserves_buffered_content() {
    for (case, completion) in [
        (
            "wrong-thread",
            ev_completed("thread-other-eof", "turn-other-eof"),
        ),
        (
            "wrong-turn",
            ev_completed("thread-eof-validation", "turn-other-eof"),
        ),
    ] {
        let thread_id = "thread-eof-validation";
        let partial = format!("Buffered content before {case} completion.");
        let events = sse_bytes(&[
            ev_started(thread_id, "turn-eof-validation"),
            ev_item_started(
                thread_id,
                "turn-eof-validation",
                "itm-eof-validation",
                "agentMessage",
            ),
            ev_delta(
                thread_id,
                "turn-eof-validation",
                "itm-eof-validation",
                &partial,
            ),
            completion,
        ]);
        let (mut rt, server) =
            loopback_single_turn_runtime(thread_id, &format!("Loopback {case} prompt"), events);
        rt.wait_until(
            "mismatched completion EOF surfaces protocol failure and releases state",
            |rt| {
                rt.state.active_streams.is_empty()
                    && rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                        live.status == TurnStatus::Failed && live.final_status_applied()
                    })
                    && rt
                        .state
                        .send_error
                        .as_deref()
                        .is_some_and(|error| error.contains("without a matching `turn/completed`"))
            },
        );
        rt.settle();
        let text = all_text(&rt.rt);
        assert_eq!(occurrences(&text, &partial), 1, "{text}");
        assert!(!text.contains("Turn running."), "{text}");
        assert!(!rt.state.is_selected_streaming());
        assert!(!rt.state.is_reconcile_blocked_for_selected());
        assert!(!rt.state.submission_busy_for_selected());
        assert!(rt.state.authoritative_running_turns.is_empty());
        rt.focus_composer();
        rt.type_text("Follow-up after protocol failure");
        assert!(
            rt.state.can_submit_composer() && !rt.state.submission_busy_for_selected(),
            "composer must be released after clean EOF protocol failure"
        );
        assert_eq!(
            server
                .requests()
                .iter()
                .filter(|request| request.method == "POST")
                .count(),
            1,
            "protocol failure must not automatically resubmit a write"
        );
    }
}

#[test]
fn matching_completion_with_buffered_prose_releases_without_failure() {
    let thread_id = "thread-eof-matching";
    let prompt = "Matching completion prompt";
    let answer = "Matching buffered completion answer stays visible exactly once.";
    let events = sse_bytes(&[
        ev_started(thread_id, "turn-matching"),
        ev_item_started(thread_id, "turn-matching", "itm-matching", "agentMessage"),
        ev_delta(thread_id, "turn-matching", "itm-matching", answer),
        ev_completed(thread_id, "turn-matching"),
    ]);
    let (mut rt, server) = loopback_single_turn_runtime(thread_id, prompt, events);
    rt.wait_until(
        "matching completion drains buffered prose to terminal",
        |rt| {
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                live.turn_id == "turn-matching"
                    && live.status == TurnStatus::Completed
                    && live.final_status_applied()
                    && live
                        .item("itm-matching")
                        .is_some_and(|item| item.text == answer)
            })
        },
    );
    rt.settle();
    assert_eq!(rt.state.send_error, None);
    assert!(!rt.state.is_selected_streaming());
    assert!(!rt.state.is_reconcile_blocked_for_selected());
    assert!(!rt.state.submission_busy_for_selected());
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, answer), 1, "{text}");
    assert!(!text.contains("Turn running."), "{text}");
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1
    );
}

#[test]
fn clean_eof_wrong_completion_before_first_event_restores_pending_prompt() {
    let thread_id = "thread-eof-before-first";
    let prompt = "Prompt before mismatched first completion";
    let events = sse_bytes(&[ev_completed("thread-other-first", "turn-other-first")]);
    let (mut rt, server) = loopback_single_turn_runtime(thread_id, prompt, events);
    rt.wait_until(
        "mismatched first completion EOF restores prompt and releases pending turn",
        |rt| {
            rt.state.active_streams.is_empty()
                && rt.state.turn_state.turn(thread_id).is_none()
                && rt.state.turn_state.pending_turn(thread_id).is_none()
                && rt.state.draft.text == prompt
                && rt
                    .state
                    .send_error
                    .as_deref()
                    .is_some_and(|error| error.contains("without a matching `turn/completed`"))
        },
    );
    rt.settle();
    assert!(!rt.state.is_selected_streaming());
    assert!(!rt.state.submission_busy_for_selected());
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1
    );
}

#[test]
fn clean_eof_wrong_completion_after_deltas_restores_pending_prompt() {
    let thread_id = "thread-eof-wrong-after";
    let prompt = "Prompt with deltas then wrong completion";
    let partial = "Partial delta before wrong terminal.";
    let events = sse_bytes(&[
        ev_started(thread_id, "turn-a"),
        ev_item_started(thread_id, "turn-a", "itm-a", "agentMessage"),
        ev_delta(thread_id, "turn-a", "itm-a", partial),
        ev_completed("thread-other-after", "turn-other-after"),
    ]);
    let (mut rt, server) = loopback_single_turn_runtime(thread_id, prompt, events);
    rt.wait_until(
        "wrong completion after deltas fails live turn and keeps partial content",
        |rt| {
            rt.state.active_streams.is_empty()
                && rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                    live.turn_id == "turn-a"
                        && live.status == TurnStatus::Failed
                        && live.final_status_applied()
                        && live.item("itm-a").is_some_and(|item| item.text == partial)
                })
                && rt
                    .state
                    .send_error
                    .as_deref()
                    .is_some_and(|error| error.contains("without a matching `turn/completed`"))
        },
    );
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, partial), 1, "{text}");
    assert!(!text.contains("Turn running."), "{text}");
    assert!(!rt.state.is_selected_streaming());
    assert!(!rt.state.submission_busy_for_selected());
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1
    );
}

#[derive(Default)]
struct CountingTransport {
    calls: Mutex<usize>,
}

impl CountingTransport {
    fn bump(&self, parameter: &'static str) -> Result<(), ClientError> {
        *self.calls.lock().unwrap_or_else(|err| err.into_inner()) += 1;
        Err(ClientError::InvalidRequest {
            parameter,
            reason: "deterministic scenes must not perform network calls",
        })
    }

    fn total_calls(&self) -> usize {
        *self.calls.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl std::fmt::Debug for CountingTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CountingTransport")
            .field("calls", &self.total_calls())
            .finish()
    }
}

impl Transport for CountingTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.bump("health")?;
        unreachable!()
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump("catalog")?;
        unreachable!()
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump("list_projects")?;
        unreachable!()
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump("list_threads")?;
        unreachable!()
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump("get_thread_snapshot")?;
        unreachable!()
    }

    fn create_thread(&self, _request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        self.bump("create_thread")?;
        unreachable!()
    }

    fn open_turn(
        &self,
        _thread_id: &str,
        _request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.bump("open_turn")?;
        unreachable!()
    }
}

fn render_with_on_ready(state: AppState) -> Runtime<AppState> {
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

#[test]
fn streaming_scene_is_registered_isolated_and_renders_live_answer() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "streaming"),
        "streaming scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "streaming"),
        "streaming scene must be registered in scenes::SCENES"
    );

    let make_state = |transport: Arc<CountingTransport>| {
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport, clock);
        let mut state = AppState::with_runtime(runtime);
        state.runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let math = state.math.clone();
        scenes::streaming(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        let live = state
            .turn_state
            .turn("thread-streaming")
            .expect("streaming scene live turn");
        assert_eq!(live.turn_id, "turn-streaming-live");
        assert_eq!(live.status, TurnStatus::Running);
        assert!(!live.final_status_applied());
        assert_eq!(
            live.user_text,
            "Show the first streaming answer in the timeline."
        );
        assert_eq!(state.runtime.generation(), 1);
        state
    };
    let transport_for_baseline = Arc::new(CountingTransport::default());
    let baseline = render_with_on_ready(make_state(transport_for_baseline.clone())).a11y_json();
    assert_eq!(transport_for_baseline.total_calls(), 0);
    assert_eq!(
        render_with_on_ready(make_state(Arc::new(CountingTransport::default()))).a11y_json(),
        baseline,
        "streaming scene must be deterministic across runs"
    );

    for dark in [false, true] {
        let transport = Arc::new(CountingTransport::default());
        let state = make_state(transport.clone());
        let mut rt = app()
            .with_state(state)
            .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        assert_eq!(
            transport.total_calls(),
            0,
            "streaming scene must stay offline"
        );
        assert!(
            rt.overflow_warnings().is_empty(),
            "streaming scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Streaming answer review",
            "How does a completed answer appear after reload?",
            "The saved snapshot renders the completed turn once after reconciliation.",
            "Show the first streaming answer in the timeline.",
            "The first part of the answer is already visible in the timeline while the rest is still streaming.",
            "Turn running…",
        ] {
            assert!(
                text.contains(expected),
                "streaming scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        assert_eq!(
            occurrences(
                &text,
                "The first part of the answer is already visible in the timeline while the rest is still streaming."
            ),
            1
        );
        assert!(has_key(&rt, "timeline-turn-turn-streaming-1"));
        assert!(has_key(&rt, "timeline-turn-turn-streaming-live"));
        assert!(has_key(&rt, "timeline-user-turn-streaming-live"));
        assert!(has_key(&rt, "timeline-item-itm-streaming-answer"));
        assert!(has_key(&rt, "timeline-turn-status-turn-streaming-live"));
        let row = find_by_key(&rt, "thread-row-thread-streaming");
        assert!(row.label.as_deref().unwrap_or_default().contains("Running"));
    }
}

#[test]
fn duplicate_submission_stays_blocked_during_gated_creation_and_opening() {
    let transport = Arc::new(ScriptedTransport::new());
    let created = thread("thread-created", "Created during gated send", None);
    let create_gate = Gate::new();
    let open_gate = Gate::new();
    let (tx, rx) = stream_channel();
    transport.push_create_gated(create_gate.clone(), Ok(created.clone()));
    transport.push_open_gated(open_gate.clone(), Ok(rx));
    let (state, clock) = base_state(transport.clone(), None, None, Vec::new());
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Create once");
    rt.plain_enter();
    rt.wait_until("gated creation active", |rt| {
        transport.create_calls().len() == 1 && rt.state.active_sends.len() == 1
    });
    rt.settle();
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(
        send.disabled && !send.focusable,
        "Send must be disabled while creating"
    );
    let first_id = rt
        .rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("created submit intent")
        .submit_id;

    // Newer edits remain allowed while creation is pending, but another submit is not.
    rt.type_text(" edited");
    assert_eq!(rt.rt.state.draft.text, "Create once edited");
    rt.plain_enter();
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 0);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert!(rt.rt.state.submit_intents.is_empty());
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(first_id)
    );

    create_gate.open();
    rt.wait_until("created thread opens gated", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-created")
            && transport.open_calls().len() == 1
            && rt.state.active_sends.len() == 1
    });
    rt.settle();
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(
        send.disabled && !send.focusable,
        "Send must be disabled while opening"
    );
    rt.type_text(" more");
    rt.plain_enter();
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert_eq!(rt.rt.state.draft.text, "Create once edited more");

    open_gate.open();
    rt.wait_until("first turn accepted with newer edit", |rt| {
        rt.state.active_streams.len() == 1
            && rt.state.turn_state.pending_turn("thread-created").is_some()
    });
    rt.settle();
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 1);
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert_eq!(rt.rt.state.draft.text, "Create once edited more");
    drop(tx);
}

#[test]
fn duplicate_submission_stays_blocked_while_existing_thread_open_is_gated() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-open", "Existing open", None);
    let (tx, rx) = stream_channel();
    let open_gate = Gate::new();
    transport.push_open_gated(open_gate.clone(), Ok(rx));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-open"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Open once");
    rt.plain_enter();
    rt.wait_until("gated open active", |rt| {
        transport.open_calls().len() == 1 && rt.state.active_sends.len() == 1
    });
    rt.settle();
    assert!(find_by_key(&rt.rt, COMPOSER_SEND_KEY).disabled);
    let first_id = rt
        .rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("open submit intent")
        .submit_id;
    rt.type_text(" plus newer edit");
    rt.plain_enter();
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(first_id)
    );
    open_gate.open();
    rt.wait_until("gated open accepted", |rt| {
        rt.state.active_streams.len() == 1
            && rt.state.turn_state.pending_turn("thread-open").is_some()
    });
    rt.settle();
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(rt.rt.state.draft.text, "Open once plus newer edit");
    drop(tx);
}

#[test]
fn reconnect_retires_live_stream_and_pending_acceptance_without_stranding_turns() {
    // Streaming live turn: reconnect retires live state and rejects late old packets.
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-reconnect", "Reconnect stream", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    transport.push_snapshot(Ok(empty_snapshot(summary.clone())));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-reconnect"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Stream before reconnect");
    rt.plain_enter();
    rt.wait_until("streaming live before reconnect", |rt| {
        rt.state.active_streams.len() == 1
    });
    send_events(
        &tx,
        &[
            ev_started("thread-reconnect", "turn-reconnect"),
            ev_item_started(
                "thread-reconnect",
                "turn-reconnect",
                "itm-reconnect",
                "agentMessage",
            ),
            ev_delta(
                "thread-reconnect",
                "turn-reconnect",
                "itm-reconnect",
                "Partial ",
            ),
        ],
    );
    rt.wait_until("live turn bound before reconnect", |rt| {
        rt.state
            .turn_state
            .turn("thread-reconnect")
            .is_some_and(|live| !live.items.is_empty())
    });
    rt.type_text("Newer draft kept across reconnect");
    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.settle();
    assert_eq!(rt.rt.state.runtime.generation(), 2);
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.active_sends.is_empty());
    assert!(rt.rt.state.active_steers.is_empty());
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    assert!(rt.rt.state.turn_state.pending_turns().is_empty());
    assert!(rt.rt.state.running_thread_ids.is_empty());
    assert_eq!(rt.rt.state.draft.text, "Newer draft kept across reconnect");
    send_events(
        &tx,
        &[
            ev_delta(
                "thread-reconnect",
                "turn-reconnect",
                "itm-reconnect",
                "late old",
            ),
            ev_completed("thread-reconnect", "turn-reconnect"),
        ],
    );
    drop(tx);
    rt.settle();
    assert!(rt.rt.state.turn_state.turn("thread-reconnect").is_none());
    assert!(rt.rt.state.active_streams.is_empty());

    // Pending acceptance: reconnect retires the open and preserves edits without resending.
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-pending", "Pending acceptance", None);
    let gate = Gate::new();
    let (tx2, rx2) = stream_channel();
    transport.push_open_gated(gate.clone(), Ok(rx2));
    transport.push_snapshot(Ok(empty_snapshot(summary.clone())));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-pending"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Pending prompt");
    rt.plain_enter();
    rt.wait_until("pending open gated", |rt| {
        transport.open_calls().len() == 1 && rt.state.active_sends.len() == 1
    });
    rt.type_text(" plus newer edit");
    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.settle();
    assert_eq!(rt.rt.state.runtime.generation(), 2);
    assert!(rt.rt.state.active_sends.is_empty());
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert_eq!(rt.rt.state.draft.text, "Pending prompt plus newer edit");
    gate.open();
    rt.settle();
    rt.frame();
    assert_eq!(transport.open_calls().len(), 1);
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    assert!(rt.rt.state.turn_state.pending_turns().is_empty());
    drop(tx2);
}

#[test]
fn pre_first_event_eof_restores_prompt_without_overwriting_newer_edits() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-pre-first", "Pre first event", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-pre-first"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Recoverable prompt");
    rt.plain_enter();
    rt.wait_until("pending turn before first event", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-pre-first")
                .is_some()
            && rt.state.draft.text.is_empty()
    });
    drop(tx);
    rt.wait_until("pre-first-event failure handled", |rt| {
        rt.state
            .send_error
            .as_deref()
            .is_some_and(|error| error.contains("turn/completed"))
            && rt.state.active_streams.is_empty()
            && rt
                .state
                .turn_state
                .pending_turn("thread-pre-first")
                .is_none()
            && rt.state.turn_state.turn("thread-pre-first").is_none()
    });
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, "Recoverable prompt");
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(
        !send.disabled && send.focusable,
        "restored prompt can be sent again"
    );
    assert!(all_text(&rt.rt).contains("Send failed:"));

    // Newer edits typed after acceptance must not be overwritten by recovery.
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-pre-edit", "Pre first edit", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-pre-edit"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Original prompt");
    rt.plain_enter();
    rt.wait_until("pending turn for edited recovery", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-pre-edit")
                .is_some()
    });
    rt.type_text(" newer edit");
    drop(tx);
    rt.wait_until("pre-first-event failure keeps newer edit", |rt| {
        rt.state.send_error.is_some()
            && rt.state.active_streams.is_empty()
            && rt
                .state
                .turn_state
                .pending_turn("thread-pre-edit")
                .is_none()
    });
    assert_eq!(rt.rt.state.draft.text, " newer edit");
}

#[test]
fn scoped_send_error_survives_switch_and_unrelated_success() {
    let transport = Arc::new(ScriptedTransport::new());
    let alpha = thread("thread-a", "Alpha failure", None);
    let beta = thread("thread-b", "Beta independent", None);
    let (alpha_tx, alpha_rx) = stream_channel();
    let (beta_tx, beta_rx) = stream_channel();
    transport.push_open(Ok(alpha_rx));
    transport.push_snapshot(Ok(empty_snapshot(beta.clone())));
    transport.push_open(Ok(beta_rx));
    transport.push_snapshot(Ok(empty_snapshot(alpha.clone())));
    transport.push_snapshot(Ok(empty_snapshot(alpha.clone())));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-a"),
        Some(empty_snapshot(alpha.clone())),
        vec![alpha.clone(), beta.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Alpha prompt");
    rt.plain_enter();
    rt.wait_until("alpha streaming", |rt| {
        rt.state.active_streams.len() == 1 && rt.state.turn_state.pending_turn("thread-a").is_some()
    });
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-b"));
    });
    rt.wait_until("beta loaded while alpha streams", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-b")
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == "thread-b")
    });
    let alpha_scope = format!("{DEFAULT_SERVER_URL}|thread:thread-a");
    drop(alpha_tx);
    rt.wait_until(
        "background alpha failure stored only on alpha scope",
        |rt| rt.state.send_errors.contains_key(&alpha_scope) && rt.state.active_streams.is_empty(),
    );
    rt.settle();
    assert_eq!(rt.rt.state.send_error, None);
    assert!(!all_text(&rt.rt).contains("Send failed:"));

    // A successful independent send on beta does not clear alpha's scoped diagnostic.
    rt.focus_composer();
    rt.type_text("Beta independent prompt");
    rt.plain_enter();
    rt.wait_until("beta send accepted", |rt| {
        rt.state.active_streams.len() == 1 && rt.state.turn_state.pending_turn("thread-b").is_some()
    });
    rt.settle();
    assert_eq!(rt.rt.state.send_error, None);
    assert!(rt.rt.state.send_errors.contains_key(&alpha_scope));
    assert!(
        !rt.rt
            .state
            .send_errors
            .contains_key(&format!("{DEFAULT_SERVER_URL}|thread:thread-b"))
    );

    // Returning to alpha restores its own failure banner and keeps it visible.
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-a"));
    });
    rt.wait_until("alpha reloaded with its scoped failure", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-a")
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == "thread-a")
            && rt.state.send_error.is_some()
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert!(text.contains("Send failed:"), "{text}");
    assert!(
        rt.rt
            .state
            .send_error
            .as_deref()
            .is_some_and(|error| error.contains("turn/completed")),
        "{:?}",
        rt.rt.state.send_error
    );
    drop(beta_tx);
}

#[test]
fn sustained_streaming_preserves_order_across_bounded_inbox_backpressure() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-flood", "Sustained stream", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-flood"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock.clone());
    rt.focus_composer();
    rt.type_text("Flood this turn");
    rt.plain_enter();
    rt.wait_until("flood turn accepted", |rt| {
        rt.state.active_streams.len() == 1
            && rt.state.turn_state.pending_turn("thread-flood").is_some()
    });
    let mut events = vec![
        ev_started("thread-flood", "turn-flood"),
        ev_item_started("thread-flood", "turn-flood", "itm-flood", "agentMessage"),
    ];
    let expected: String = (0..1500)
        .map(|index| char::from(b'0' + (index % 10) as u8))
        .collect();
    for ch in expected.chars() {
        events.push(ev_delta(
            "thread-flood",
            "turn-flood",
            "itm-flood",
            &ch.to_string(),
        ));
    }
    send_events(&tx, &events);
    rt.wait_until("all sustained deltas applied in order", |rt| {
        rt.state
            .turn_state
            .turn("thread-flood")
            .and_then(|live| live.item("itm-flood"))
            .is_some_and(|item| item.text == expected)
    });
    let live = rt
        .rt
        .state
        .turn_state
        .turn("thread-flood")
        .expect("flood live turn");
    assert_eq!(live.item("itm-flood").expect("flood item").text, expected);
    assert_eq!(
        live.stream_seq, 1502,
        "all accepted packets retain monotonic sequence numbers"
    );
    rt.clock.advance(anvil_desktop::DEFAULT_FRAME_DURATION_SECS);
    rt.frame();
    assert_eq!(
        rt.rt.state.turn_state.next_deadline(),
        None,
        "a fully drained prose queue must not arm an idle timer"
    );
    drop(tx);
}

#[test]
fn hidden_window_flushes_buffered_output_and_restores_real_pacing() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-hidden", "Hidden window", None);
    let (tx, rx) = stream_channel();
    let refresh_gate = Gate::new();
    transport.push_open(Ok(rx));
    transport.push_snapshot_gated(
        refresh_gate.clone(),
        Ok(completed_snapshot(
            summary.clone(),
            "turn-hidden",
            "Hidden prompt",
            "Final saved hidden answer.",
        )),
    );
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-hidden"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Hidden prompt");
    rt.plain_enter();
    rt.wait_until("hidden test stream accepted", |rt| {
        rt.state.active_streams.len() == 1
            && rt.state.turn_state.pending_turn("thread-hidden").is_some()
    });
    let buffered = "B".repeat(400);
    let tool_delta = r#"{"type":"item/toolOutput/delta","threadId":"thread-hidden","turnId":"turn-hidden","itemId":"itm-hidden-tool","delta":"flushed tool output"}"#.to_owned();
    send_events(
        &tx,
        &[
            ev_started("thread-hidden", "turn-hidden"),
            ev_item_started(
                "thread-hidden",
                "turn-hidden",
                "itm-hidden-answer",
                "agentMessage",
            ),
            ev_item_started(
                "thread-hidden",
                "turn-hidden",
                "itm-hidden-tool",
                "toolCall",
            ),
            ev_delta(
                "thread-hidden",
                "turn-hidden",
                "itm-hidden-answer",
                &buffered,
            ),
            tool_delta,
        ],
    );
    rt.wait_until("buffered output queued while visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-hidden")
            .is_some_and(|live| live.item("itm-hidden-answer").is_some())
    });
    rt.rt.set_live_visible(false);
    rt.settle();
    assert!(rt.rt.state.turn_state.is_hidden());
    let live = rt
        .rt
        .state
        .turn_state
        .turn("thread-hidden")
        .expect("hidden live turn");
    assert_eq!(
        live.item("itm-hidden-answer")
            .map(|item| item.text.as_str()),
        Some(buffered.as_str()),
        "hiding flushes pending prose immediately"
    );
    assert_eq!(
        live.item("itm-hidden-tool")
            .map(|item| item.tool_output.as_str()),
        Some("flushed tool output"),
        "hiding flushes pending tool output immediately"
    );
    assert_eq!(rt.rt.state.turn_state.next_deadline(), None);

    rt.rt.set_live_visible(true);
    rt.settle();
    assert!(!rt.rt.state.turn_state.is_hidden());
    send_events(
        &tx,
        &[
            ev_delta("thread-hidden", "turn-hidden", "itm-hidden-answer", " tail"),
            ev_completed("thread-hidden", "turn-hidden"),
        ],
    );
    rt.wait_until("visible completion drains and finalizes", |rt| {
        rt.state
            .turn_state
            .turn("thread-hidden")
            .is_some_and(|live| live.final_status_applied())
    });
    let live = rt
        .rt
        .state
        .turn_state
        .turn("thread-hidden")
        .expect("completed live turn");
    assert_eq!(
        live.item("itm-hidden-answer")
            .map(|item| item.text.as_str()),
        Some(format!("{buffered} tail").as_str())
    );
    assert_eq!(live.status, TurnStatus::Completed);
    refresh_gate.open();
    drop(tx);
    rt.wait_until("hidden turn reconciled after refresh", |rt| {
        rt.state.turn_state.turn("thread-hidden").is_none()
            && rt.state.snapshot_status == LoadState::Ready
    });
    rt.settle();
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.turns.first())
            .map(|turn| turn.status),
        Some(TurnStatus::Completed)
    );
}

#[test]
fn stale_selection_snapshot_requested_before_completion_cannot_erase_terminal_live_turn() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-stale-snapshot", "Fresh thread title", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let snapshot_gate = Gate::new();
    let stale = ThreadSnapshot {
        thread: thread("thread-stale-snapshot", "Stale snapshot title", None),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    transport.push_snapshot_gated(snapshot_gate.clone(), Ok(stale));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-stale-snapshot"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Prompt before stale snapshot");
    rt.plain_enter();
    rt.wait_until("live turn waiting before stale snapshot", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-stale-snapshot")
                .is_some()
    });
    send_events(
        &tx,
        &[
            ev_started("thread-stale-snapshot", "turn-stale-snapshot"),
            ev_item_started(
                "thread-stale-snapshot",
                "turn-stale-snapshot",
                "itm-stale-snapshot",
                "agentMessage",
            ),
            ev_delta(
                "thread-stale-snapshot",
                "turn-stale-snapshot",
                "itm-stale-snapshot",
                "Partial answer before stale snapshot",
            ),
        ],
    );
    rt.wait_until("live answer visible before stale snapshot", |rt| {
        rt.state
            .turn_state
            .turn("thread-stale-snapshot")
            .and_then(|live| live.item("itm-stale-snapshot"))
            .is_some_and(|item| item.text == "Partial answer before stale snapshot")
    });
    rt.settle();

    // Dispatch a selection snapshot that stays gated while the live turn completes.
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-stale-snapshot"));
    });
    rt.settle();
    send_events(
        &tx,
        &[ev_completed("thread-stale-snapshot", "turn-stale-snapshot")],
    );
    rt.wait_until("live turn finalizes while old snapshot is gated", |rt| {
        rt.state
            .turn_state
            .turn("thread-stale-snapshot")
            .is_some_and(|live| live.final_status_applied())
    });
    rt.settle();

    snapshot_gate.open();
    rt.settle();
    rt.frame();
    rt.frame();
    assert!(
        rt.rt
            .state
            .turn_state
            .turn("thread-stale-snapshot")
            .is_some_and(|live| live.final_status_applied()),
        "a selection snapshot requested before completion must not erase the terminal live turn"
    );
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .map(|snapshot| snapshot.thread.title.as_str()),
        Some("Fresh thread title"),
        "a stale snapshot reply must not replace selected snapshot data"
    );

    // A fresh selection snapshot dispatched after completion is allowed to recover saved state.
    transport.push_snapshot(Ok(empty_snapshot(summary.clone())));
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-stale-snapshot"));
    });
    rt.wait_until(
        "fresh selection snapshot after completion reconciles",
        |rt| {
            rt.state.turn_state.turn("thread-stale-snapshot").is_none()
                && rt.state.snapshot_status == LoadState::Ready
                && rt
                    .state
                    .selected_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.thread.title == "Fresh thread title")
        },
    );
    drop(tx);
}

#[test]
fn terminal_reconciliation_retires_open_reader_and_ignores_late_packets() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-reconcile-open", "Open reader reconciliation", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-reconcile-open",
        "Prompt to reconcile mid-stream",
        "Saved reconciled answer after terminal snapshot.",
    )));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-reconcile-open"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Prompt to reconcile mid-stream");
    rt.plain_enter();
    rt.wait_until("legacy stream accepted for terminal reconcile", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-reconcile-open")
                .is_some()
    });
    let request_id = *rt
        .rt
        .state
        .active_streams
        .keys()
        .next()
        .expect("accepted request id");
    send_events(
        &tx,
        &[
            ev_started("thread-reconcile-open", "turn-reconcile-open"),
            ev_item_started(
                "thread-reconcile-open",
                "turn-reconcile-open",
                "itm-reconcile-open",
                "agentMessage",
            ),
            ev_delta(
                "thread-reconcile-open",
                "turn-reconcile-open",
                "itm-reconcile-open",
                "Partial before reconcile ",
            ),
            ev_completed("thread-reconcile-open", "turn-reconcile-open"),
        ],
    );
    rt.wait_until(
        "terminal refresh removes live turn while reader remains open",
        |rt| {
            rt.state.turn_state.turn("thread-reconcile-open").is_none()
                && rt.state.active_streams.is_empty()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.turns.iter().any(|turn| {
                        turn.id == "turn-reconcile-open"
                            && turn.status == TurnStatus::Completed
                            && turn.items.iter().any(|item| {
                                item.content.text
                                    == "Saved reconciled answer after terminal snapshot."
                            })
                    })
                })
        },
    );
    rt.settle();
    assert!(!rt.rt.state.runtime.is_request_active(request_id));
    assert_eq!(rt.rt.state.runtime.active_request_count(), 0);
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(
        rt.rt
            .state
            .turn_state
            .turn("thread-reconcile-open")
            .is_none()
    );

    // The superseded reader must not resurrect the turn even if a late chunk was still pending.
    let _ = tx.send(sse_bytes(&[
        ev_delta(
            "thread-reconcile-open",
            "turn-reconcile-open",
            "itm-reconcile-open",
            "LATE should never apply",
        ),
        ev_completed("thread-reconcile-open", "turn-reconcile-open"),
    ]));
    rt.settle();
    rt.frame();
    let text = all_text(&rt.rt);
    assert!(
        !text.contains("LATE should never apply"),
        "late packets after terminal reconciliation must be ignored: {text}"
    );
    assert_eq!(
        occurrences(&text, "Saved reconciled answer after terminal snapshot."),
        1,
        "{text}"
    );
    assert!(
        rt.rt
            .state
            .turn_state
            .turn("thread-reconcile-open")
            .is_none(),
        "late packets must not recreate a reconciled live turn"
    );
    drop(tx);
}

#[test]
fn stale_selection_snapshot_after_completion_refresh_cannot_override_reconciled_state() {
    let transport = Arc::new(ScriptedTransport::new());
    let initial = thread("thread-post-stale", "Initial title", None);
    let fresh_summary = thread(
        "thread-post-stale",
        "Fresh reconciled title",
        Some("turn-post-stale"),
    );
    let fresh = completed_snapshot(
        fresh_summary.clone(),
        "turn-post-stale",
        "Prompt held before stale selection.",
        "Fresh reconciled answer.",
    );
    let stale = ThreadSnapshot {
        thread: thread("thread-post-stale", "Stale selection title", None),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let stale_gate = Gate::new();
    transport.push_snapshot_gated(stale_gate.clone(), Ok(stale));
    transport.push_snapshot(Ok(fresh.clone()));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-post-stale"),
        Some(empty_snapshot(initial.clone())),
        vec![initial],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Prompt held before stale selection.");
    rt.plain_enter();
    rt.wait_until("live turn waiting before stale selection", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-post-stale")
                .is_some()
    });
    send_events(
        &tx,
        &[
            ev_started("thread-post-stale", "turn-post-stale"),
            ev_item_started(
                "thread-post-stale",
                "turn-post-stale",
                "itm-post-stale",
                "agentMessage",
            ),
            ev_delta(
                "thread-post-stale",
                "turn-post-stale",
                "itm-post-stale",
                "Partial before completion.",
            ),
        ],
    );
    rt.wait_until("live partial visible before stale selection", |rt| {
        rt.state
            .turn_state
            .turn("thread-post-stale")
            .and_then(|live| live.item("itm-post-stale"))
            .is_some_and(|item| item.text == "Partial before completion.")
    });
    rt.settle();

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-post-stale"));
    });
    rt.wait_until("stale selection snapshot request dispatched", |rt| {
        transport.snapshot_calls().len() == 1 && !rt.state.pending_requests.is_empty()
    });
    rt.settle();

    send_events(&tx, &[ev_completed("thread-post-stale", "turn-post-stale")]);
    drop(tx);
    rt.wait_until(
        "fresh completion refresh reconciles and removes live state",
        |rt| {
            rt.state.pending_snapshot_refreshes.is_empty()
                && rt.state.turn_state.turn("thread-post-stale").is_none()
                && rt.state.selected_snapshot.as_ref() == Some(&fresh)
                && rt.state.snapshot_status == LoadState::Ready
        },
    );
    rt.settle();

    stale_gate.open();
    rt.wait_until(
        "stale selection reply consumed after reconciliation",
        |rt| rt.state.pending_requests.is_empty(),
    );
    rt.settle();
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&fresh));
    let snapshot = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("reconciled snapshot");
    assert_eq!(snapshot.thread.title, "Fresh reconciled title");
    assert_eq!(
        snapshot.active_path_turn_ids,
        vec!["turn-post-stale".to_owned()]
    );
    assert_eq!(snapshot.turns.len(), 1);
    assert_eq!(snapshot.turns[0].status, TurnStatus::Completed);
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Fresh reconciled answer."), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Prompt held before stale selection."),
        1,
        "{text}"
    );
    assert!(!text.contains("Stale selection title"), "{text}");
}

#[test]
fn reconciliation_snapshot_removes_terminal_live_turn_before_stale_refresh_is_rejected() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-reconcile-terminal";
    let initial = thread(thread_id, "Initial reconcile title", None);
    let fresh_summary = thread(thread_id, "Reconciled branch title", Some("turn-reconcile"));
    let fresh = completed_snapshot(
        fresh_summary.clone(),
        "turn-reconcile",
        "Reconcile terminal prompt.",
        "Reconciled authoritative answer.",
    );
    let stale_refresh = ThreadSnapshot {
        thread: thread(thread_id, "Stale refresh title", None),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let refresh_gate = Gate::new();
    transport.push_snapshot_gated(refresh_gate.clone(), Ok(stale_refresh));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(initial.clone())),
        vec![initial],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Reconcile terminal prompt.");
    rt.plain_enter();
    rt.wait_until("live turn ready for reconciliation", |rt| {
        rt.state.active_streams.len() == 1 && rt.state.turn_state.pending_turn(thread_id).is_some()
    });
    send_events(
        &tx,
        &[
            ev_started(thread_id, "turn-reconcile"),
            ev_item_started(thread_id, "turn-reconcile", "itm-reconcile", "agentMessage"),
            ev_delta(
                thread_id,
                "turn-reconcile",
                "itm-reconcile",
                "Terminal live answer.",
            ),
            ev_completed(thread_id, "turn-reconcile"),
        ],
    );
    rt.wait_until(
        "terminal completion refresh is gated behind older reconciliation snapshot",
        |rt| {
            rt.state
                .turn_state
                .turn(thread_id)
                .is_some_and(|live| live.turn_id == "turn-reconcile" && live.final_status_applied())
                && rt.state.pending_snapshot_refreshes.len() == 1
                && transport.snapshot_calls().len() == 1
        },
    );
    rt.settle();
    let old_stream_id = *rt
        .state
        .active_streams
        .keys()
        .next()
        .expect("terminal stream still open");
    let refresh_order = rt
        .state
        .pending_snapshot_refreshes
        .values()
        .next()
        .expect("gated refresh")
        .order;
    let scope = rt.state.draft_key();
    let reconcile_request = rt
        .state
        .runtime
        .reserve_request()
        .expect("reserve reconciliation request");
    rt.state.reconcile_blocked_scopes.insert(scope.clone());
    rt.state.reconcile_kinds.insert(
        scope.clone(),
        ReconcileKind::ThreadSnapshot(thread_id.to_owned()),
    );
    rt.state.pending_reconciliations.insert(
        reconcile_request,
        ReconcileRequest {
            scope_key: scope.clone(),
            kind: ReconcileKind::ThreadSnapshot(thread_id.to_owned()),
            order: refresh_order + 5,
        },
    );
    let generation = rt.state.runtime.generation();
    let changed = rt.state.apply(BackendMsg {
        generation,
        request_id: reconcile_request,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(fresh.clone()))),
    });
    assert!(changed);
    assert!(rt.state.turn_state.turn(thread_id).is_none());
    assert!(!rt.state.active_streams.contains_key(&old_stream_id));
    assert!(!rt.state.reconcile_blocked_scopes.contains(&scope));
    assert_eq!(rt.state.selected_snapshot.as_ref(), Some(&fresh));
    assert_eq!(
        rt.state
            .selected_snapshot
            .as_ref()
            .map(|s| s.thread.title.as_str()),
        Some("Reconciled branch title")
    );

    refresh_gate.open();
    rt.wait_until(
        "older completion refresh is rejected after authoritative reconciliation",
        |rt| rt.state.pending_snapshot_refreshes.is_empty(),
    );
    rt.settle();
    assert!(rt.state.turn_state.turn(thread_id).is_none());
    assert_eq!(rt.state.selected_snapshot.as_ref(), Some(&fresh));
    let text = all_text(&rt.rt);
    assert!(
        !text.contains("Stale refresh title") && !text.contains("Terminal live answer."),
        "{text}"
    );
    assert_eq!(
        occurrences(&text, "Reconciled authoritative answer."),
        1,
        "{text}"
    );
    drop(tx);
}

#[test]
fn background_created_thread_ambiguous_open_blocks_correct_conversation_across_navigation() {
    let transport = Arc::new(ScriptedTransport::new());
    let created = thread("thread-bg-created", "Background created", None);
    let thread_key = format!("{DEFAULT_SERVER_URL}|thread:{}", created.id);
    let create_gate = Gate::new();
    let reconcile_gate = Gate::new();
    let selection_gate = Gate::new();
    let authoritative = completed_snapshot(
        thread(
            "thread-bg-created",
            "Background recovered",
            Some("turn-bg-created"),
        ),
        "turn-bg-created",
        "Background lost open prompt",
        "Recovered after background creation.",
    );
    transport.push_create_gated(create_gate.clone(), Ok(created.clone()));
    transport.push_open_lost_response();
    transport.push_snapshot_gated(reconcile_gate.clone(), Err("initial recovery read failed"));
    transport.push_snapshot_gated(selection_gate.clone(), Err("selection snapshot failed"));
    transport.push_snapshot(Ok(authoritative.clone()));
    let (mut state, clock) = base_state(transport.clone(), None, None, Vec::new());
    state.threads = None;
    state.threads_status = LoadState::Idle;
    state.startup_started = false;
    state.startup_suppressed = false;
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Background lost open prompt");
    rt.plain_enter();
    rt.wait_until("gated background thread creation", |rt| {
        transport.create_calls().len() == 1 && rt.state.active_sends.len() == 1
    });

    // Navigate away to another project scope before creation finishes.
    rt.rt.update(|state, _tx| {
        assert!(state.select_project(Some("project-1".to_owned())));
    });
    rt.settle();
    create_gate.open();
    rt.wait_until(
        "background-created open loss blocks the real conversation identity",
        |rt| {
            transport.open_calls().len() == 1
                && transport.snapshot_calls().len() == 1
                && rt.state.reconcile_blocked_scopes.contains(&thread_key)
                && rt.state.pending_reconciliations.len() == 1
                && rt.state.active_sends.is_empty()
        },
    );
    let unrelated_scope = rt.state.draft_key();
    assert_ne!(unrelated_scope, thread_key);
    assert!(
        !rt.state.is_reconcile_blocked_for_selected(),
        "the abandoned new-chat scope must not remain blocked"
    );
    rt.focus_composer();
    rt.type_text("Unrelated project draft");
    assert_eq!(rt.state.draft.text, "Unrelated project draft");
    assert!(!rt.state.submission_busy_for_selected());
    assert!(!rt.state.is_reconcile_blocked_for_selected());

    // Selecting the created conversation surfaces recovery there and blocks duplicates.
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-bg-created"));
    });
    rt.wait_until("selection snapshot gated while recovery pending", |_rt| {
        transport.snapshot_calls().len() == 2
    });
    rt.settle();
    assert!(rt.state.is_reconcile_blocked_for_selected());
    assert!(has_key(&rt.rt, RECONCILE_RETRY_KEY));
    assert!(rt.state.send_errors.contains_key(&thread_key));
    assert_eq!(
        rt.state.selected_thread_id.as_deref(),
        Some("thread-bg-created")
    );
    rt.focus_composer();
    rt.type_text("Duplicate attempt while recovery pending");
    assert!(
        !rt.state.submit_composer(),
        "duplicate send must be blocked"
    );
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(transport.snapshot_calls().len(), 2);

    selection_gate.open();
    rt.wait_until("failed selection reply consumed", |rt| {
        rt.state.pending_requests.is_empty()
    });
    reconcile_gate.open();
    rt.wait_until("failed recovery read leaves block actionable", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && rt
                .state
                .send_error
                .as_deref()
                .is_some_and(|error| error.contains("Could not reconcile server state"))
    });
    rt.settle();
    assert!(rt.state.reconcile_blocked_scopes.contains(&thread_key));
    let retry = find_by_key(&rt.rt, RECONCILE_RETRY_KEY);
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    rt.click_key(RECONCILE_RETRY_KEY);
    rt.wait_until("manual recovery refresh clears block", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && !rt.state.reconcile_blocked_scopes.contains(&thread_key)
            && rt.state.selected_snapshot.as_ref() == Some(&authoritative)
    });
    rt.settle();
    assert!(!has_key(&rt.rt, RECONCILE_RETRY_KEY));
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(transport.snapshot_calls().len(), 3);
    let text = all_text(&rt.rt);
    assert_eq!(
        occurrences(&text, "Recovered after background creation."),
        1,
        "{text}"
    );

    // The unrelated project draft is preserved rather than moved or overwritten.
    rt.rt.update(|state, _tx| {
        assert!(state.start_new_chat());
    });
    rt.settle();
    assert_eq!(rt.state.draft.text, "Unrelated project draft");
}

#[test]
fn pre_write_selection_snapshot_cannot_resolve_ambiguous_existing_thread_send() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-pre-write-send";
    let summary = thread(thread_id, "Pre-write selection", None);
    let stale = completed_snapshot(
        summary.clone(),
        "turn-old",
        "Old saved prompt",
        "Old saved answer before lost send.",
    );
    let fresh_summary = thread(thread_id, "Reconciled after lost send", Some("turn-new"));
    let authoritative = completed_snapshot(
        fresh_summary,
        "turn-new",
        "Lost prompt",
        "Reconciled answer after lost send.",
    );
    let selection_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_snapshot_gated(selection_gate.clone(), Ok(stale.clone()));
    transport.push_open_lost_response();
    transport.push_snapshot_gated(reconcile_gate.clone(), Ok(authoritative.clone()));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread(thread_id));
    });
    rt.wait_until("pre-write selection snapshot request gated", |_rt| {
        transport.snapshot_calls().len() == 1
    });

    rt.focus_composer();
    rt.type_text("Lost prompt");
    rt.plain_enter();
    let scope = rt.state.draft_key();
    rt.wait_until(
        "ambiguous existing-thread send blocks and dispatches reconciliation",
        |rt| {
            rt.state.reconcile_blocked_scopes.contains(&scope)
                && rt.state.pending_reconciliations.len() == 1
                && transport.snapshot_calls().len() == 2
                && transport.open_calls().len() == 1
        },
    );
    let reconcile_request = *rt
        .state
        .pending_reconciliations
        .keys()
        .next()
        .expect("reconciliation request");

    // Release the older pre-write selection GET first. It must not clear the block or retire the
    // actual reconciliation request dispatched after the ambiguous POST.
    selection_gate.open();
    rt.wait_until("pre-write selection snapshot applied", |rt| {
        rt.state.pending_requests.is_empty() && rt.state.selected_snapshot.as_ref() == Some(&stale)
    });
    rt.settle();
    assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
    assert!(
        rt.state
            .pending_reconciliations
            .contains_key(&reconcile_request)
    );
    assert!(rt.state.runtime.is_request_active(reconcile_request));
    assert!(
        !all_text(&rt.rt).contains("Reconciled answer after lost send."),
        "pre-write state cannot satisfy reconciliation"
    );

    reconcile_gate.open();
    rt.wait_until("post-write reconciliation resolves block", |rt| {
        !rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt.state.pending_reconciliations.is_empty()
            && rt.state.selected_snapshot.as_ref() == Some(&authoritative)
    });
    rt.settle();
    assert_eq!(
        transport.open_calls().len(),
        1,
        "write must not be resubmitted"
    );
    assert_eq!(transport.snapshot_calls().len(), 2);
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Reconciled answer after lost send."),
        "{text}"
    );
    assert_eq!(occurrences(&text, "Reconciled answer after lost send."), 1);
}

#[test]
fn lost_open_running_reconciliation_blocks_duplicates_until_terminal_retry() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-open-running-recovery";
    let summary = thread(thread_id, "Running open recovery", None);
    let running = running_snapshot(
        summary.clone(),
        "turn-open-running",
        "Lost open prompt",
        "Server partial while running.",
    );
    let terminal = completed_snapshot(
        summary.clone(),
        "turn-open-running",
        "Lost open prompt",
        "Server completed after retry.",
    );
    let running_gate = Gate::new();
    let retry_gate = Gate::new();
    transport.push_open_lost_response();
    transport.push_snapshot_gated(running_gate.clone(), Ok(running.clone()));
    transport.push_snapshot_gated(retry_gate.clone(), Ok(terminal.clone()));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Lost open prompt");
    rt.plain_enter();
    rt.wait_until("lost open response dispatches gated reconciliation", |rt| {
        rt.state
            .reconcile_blocked_scopes
            .contains(&rt.state.draft_key())
            && rt.state.pending_reconciliations.len() == 1
            && transport.open_calls().len() == 1
            && transport.snapshot_calls().len() == 1
    });

    running_gate.open();
    rt.wait_until(
        "running reconciliation snapshot keeps recovery active",
        |rt| {
            rt.state.pending_reconciliations.is_empty()
                && rt.state.selected_snapshot.as_ref() == Some(&running)
                && rt
                    .state
                    .authoritative_running_turns
                    .get(thread_id)
                    .map(String::as_str)
                    == Some("turn-open-running")
                && rt
                    .state
                    .reconcile_blocked_scopes
                    .contains(&rt.state.draft_key())
                && rt
                    .state
                    .send_error
                    .as_deref()
                    .is_some_and(|error| error.contains("still running"))
        },
    );
    rt.settle();
    assert!(rt.state.submission_busy_for_selected());
    assert!(rt.state.is_reconcile_blocked_for_selected());
    let retry = find_by_key(&rt.rt, RECONCILE_RETRY_KEY);
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    assert!(
        !rt.state.submit_composer(),
        "no duplicate POST while server turn is running"
    );
    assert_eq!(transport.open_calls().len(), 1);

    rt.click_key(RECONCILE_RETRY_KEY);
    rt.wait_until("manual refresh for running turn dispatched", |_rt| {
        transport.snapshot_calls().len() == 2
    });
    retry_gate.open();
    rt.wait_until("terminal refresh resolves running recovery", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && !rt
                .state
                .reconcile_blocked_scopes
                .contains(&rt.state.draft_key())
            && rt.state.selected_snapshot.as_ref() == Some(&terminal)
            && !rt.state.authoritative_running_turns.contains_key(thread_id)
    });
    rt.settle();
    assert!(!rt.state.submission_busy_for_selected());
    assert!(!rt.state.is_reconcile_blocked_for_selected());
    assert!(!has_key(&rt.rt, RECONCILE_RETRY_KEY));
    assert_eq!(transport.open_calls().len(), 1);
    assert_eq!(transport.snapshot_calls().len(), 2);
    let text = all_text(&rt.rt);
    assert_eq!(
        occurrences(&text, "Server completed after retry."),
        1,
        "{text}"
    );
}

#[test]
fn stale_startup_thread_list_cannot_resolve_ambiguous_new_thread_creation() {
    let transport = Arc::new(ScriptedTransport::new());
    let old = thread("thread-old-list", "Old startup thread", None);
    let created = thread(
        "thread-created-reconcile",
        "Created during lost response",
        None,
    );
    let threads_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_threads_gated(threads_gate.clone(), Ok(vec![old.clone()]));
    transport.push_create_lost_response();
    transport.push_threads_gated(
        reconcile_gate.clone(),
        Ok(vec![old.clone(), created.clone()]),
    );
    let (mut state, clock) = base_state(transport.clone(), None, None, Vec::new());
    state.threads = None;
    state.threads_status = LoadState::Idle;
    state.startup_started = false;
    state.startup_suppressed = false;
    let mut rt = TestRuntime::new(state, clock);
    rt.rt.update(|state, _tx| {
        assert!(state.begin_startup());
    });
    rt.wait_until("startup thread list gated", |_rt| {
        transport.threads_calls() == 1
    });

    rt.focus_composer();
    rt.type_text("Create a thread whose response is lost");
    rt.plain_enter();
    let scope = rt.state.draft_key();
    rt.wait_until(
        "ambiguous thread creation blocks and dispatches reconciliation list",
        |rt| {
            rt.state.reconcile_blocked_scopes.contains(&scope)
                && rt.state.pending_reconciliations.len() == 1
                && transport.threads_calls() == 2
                && transport.create_calls().len() == 1
        },
    );
    let reconcile_request = *rt
        .state
        .pending_reconciliations
        .keys()
        .next()
        .expect("reconciliation request");

    threads_gate.open();
    rt.wait_until("stale startup thread list applied", |rt| {
        rt.state
            .threads
            .as_ref()
            .is_some_and(|threads| threads.iter().any(|thread| thread.id == old.id))
    });
    rt.settle();
    assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
    assert!(
        rt.state
            .pending_reconciliations
            .contains_key(&reconcile_request)
    );
    assert!(rt.state.runtime.is_request_active(reconcile_request));
    assert!(
        !rt.state
            .threads
            .as_ref()
            .is_some_and(|threads| threads.iter().any(|thread| thread.id == created.id)),
        "stale pre-write list cannot resolve lost thread creation"
    );

    reconcile_gate.open();
    rt.wait_until("post-create reconciliation list resolves block", |rt| {
        !rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt.state.pending_reconciliations.is_empty()
            && rt
                .state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread.id == created.id))
    });
    rt.settle();
    assert_eq!(transport.create_calls().len(), 1);
    assert_eq!(transport.threads_calls(), 2);
}

#[test]
fn same_origin_reconnect_preserves_ambiguous_send_recovery_and_replans_read() {
    for replacement_fails in [false, true] {
        let transport = Arc::new(ScriptedTransport::new());
        let thread_id = "thread-reconnect-reconcile";
        let summary = thread(thread_id, "Reconnect recovery", None);
        let scope = format!("{DEFAULT_SERVER_URL}|thread:{thread_id}");
        let old_authoritative = completed_snapshot(
            thread(thread_id, "Old generation stale snapshot", Some("turn-old")),
            "turn-old",
            "Old prompt",
            "Old generation stale answer.",
        );
        let authoritative = completed_snapshot(
            thread(thread_id, "Replacement recovery", Some("turn-recovered")),
            "turn-recovered",
            "Reconnect lost send prompt",
            "Recovered after same-origin reconnect.",
        );
        let old_gate = Gate::new();
        let replacement_gate = Gate::new();
        transport.push_open_lost_response();
        transport.push_snapshot_gated(old_gate.clone(), Ok(old_authoritative));
        if replacement_fails {
            transport
                .push_snapshot_gated(replacement_gate.clone(), Err("replacement recovery failed"));
        } else {
            transport.push_snapshot_gated(replacement_gate.clone(), Ok(authoritative.clone()));
        }
        let (state, clock) = base_state(
            transport.clone(),
            Some(thread_id),
            Some(empty_snapshot(summary.clone())),
            vec![summary],
        );
        let mut rt = TestRuntime::new(state, clock);
        rt.focus_composer();
        rt.type_text("Reconnect lost send prompt");
        rt.plain_enter();
        rt.wait_until(
            "ambiguous send blocked before same-origin reconnect",
            |rt| {
                rt.state.reconcile_blocked_scopes.contains(&scope)
                    && rt.state.pending_reconciliations.len() == 1
                    && transport.open_calls().len() == 1
                    && transport.snapshot_calls().len() == 1
            },
        );
        let old_request = *rt
            .state
            .pending_reconciliations
            .keys()
            .next()
            .expect("old reconciliation request");
        rt.rt.update(|state, _tx| {
            assert!(state.start_new_chat());
        });
        rt.settle();

        rt.rt.update(|state, _tx| {
            assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
        });
        rt.wait_until(
            "same-origin reconnect preserves block and replans reads",
            |rt| {
                rt.state.reconcile_blocked_scopes.contains(&scope)
                    && rt.state.pending_reconciliations.len() == 1
                    && !rt.state.runtime.is_request_active(old_request)
                    && transport.snapshot_calls().len() == 2
            },
        );
        let replacement_request = *rt
            .state
            .pending_reconciliations
            .keys()
            .next()
            .expect("replacement reconciliation request");
        assert_ne!(replacement_request, old_request);
        old_gate.open();
        rt.settle();
        assert!(rt.state.reconcile_blocked_scopes.contains(&scope));

        // Unrelated new-chat scope remains usable while the affected thread stays protected.
        rt.rt.update(|state, _tx| {
            state.set_draft_text("Unrelated after reconnect");
            assert!(!state.is_reconcile_blocked_for_selected());
            assert!(!state.submission_busy_for_selected());
            assert!(state.can_submit_composer());
        });
        rt.settle();
        assert_eq!(rt.state.draft.text, "Unrelated after reconnect");

        replacement_gate.open();
        if replacement_fails {
            rt.wait_until(
                "failed replacement read keeps ambiguous send protected",
                |rt| {
                    rt.state.pending_reconciliations.is_empty()
                        && rt.state.reconcile_blocked_scopes.contains(&scope)
                        && rt.state.send_errors.get(&scope).is_some_and(|diagnostic| {
                            diagnostic
                                .message
                                .contains("Could not reconcile server state")
                        })
                },
            );
        } else {
            rt.wait_until(
                "successful replacement read clears ambiguous send block",
                |rt| {
                    rt.state.pending_reconciliations.is_empty()
                        && !rt.state.reconcile_blocked_scopes.contains(&scope)
                },
            );
        }
        rt.settle();
        assert_eq!(
            transport.open_calls().len(),
            1,
            "write must not be resubmitted"
        );
        assert_eq!(transport.snapshot_calls().len(), 2);
    }
}

#[test]
fn same_origin_reconnect_blocks_in_flight_send_with_unknown_outcome() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-reconnect-inflight";
    let summary = thread(thread_id, "In-flight reconnect", None);
    let scope = format!("{DEFAULT_SERVER_URL}|thread:{thread_id}");
    let authoritative = completed_snapshot(
        thread(thread_id, "In-flight recovered", Some("turn-inflight")),
        "turn-inflight",
        "In-flight reconnect prompt",
        "Recovered in-flight outcome.",
    );
    let (old_tx, old_rx) = stream_channel();
    let open_gate = Gate::new();
    let replacement_gate = Gate::new();
    transport.push_open_gated(open_gate.clone(), Ok(old_rx));
    transport.push_snapshot(Ok(empty_snapshot(summary.clone())));
    transport.push_snapshot_gated(replacement_gate.clone(), Ok(authoritative.clone()));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("In-flight reconnect prompt");
    rt.plain_enter();
    rt.wait_until("open write gated and in flight", |rt| {
        transport.open_calls().len() == 1 && rt.state.active_sends.len() == 1
    });
    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.wait_until(
        "reconnect converts in-flight send to protected recovery",
        |rt| {
            transport.snapshot_calls().len() == 1
                && rt.state.reconcile_blocked_scopes.contains(&scope)
                && rt.state.retiring_writes.contains_key(&scope)
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.active_sends.is_empty()
                && rt.state.send_errors.get(&scope).is_some_and(|diagnostic| {
                    diagnostic.message.contains("request outcome was known")
                })
        },
    );
    assert!(!rt.state.submit_composer());
    assert!(!rt.state.retry_reconciliation_for_selected());
    open_gate.open();
    rt.wait_until("fresh GET starts after open returns", |_| {
        transport.snapshot_calls().len() == 2
    });
    assert!(rt.state.is_reconcile_blocked_for_selected());
    rt.settle();
    replacement_gate.open();
    rt.wait_until("replacement read resolves in-flight send recovery", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && !rt.state.reconcile_blocked_scopes.contains(&scope)
    });
    rt.settle();
    assert_eq!(
        transport.open_calls().len(),
        1,
        "in-flight write must not be resubmitted"
    );
    assert_eq!(transport.snapshot_calls().len(), 2);
    assert_eq!(rt.state.selected_snapshot.as_ref(), Some(&authoritative));
    assert!(rt.state.active_streams.is_empty());
    assert!(rt.state.turn_state.turn(thread_id).is_none());
    drop(old_tx);
}

#[test]
fn reconnect_during_creation_requires_a_thread_list_after_create_finishes() {
    let transport = Arc::new(ScriptedTransport::new());
    let created = thread("created", "Created during reconnect", None);
    let create = Gate::new();
    let early = Gate::new();
    let fresh = Gate::new();
    transport.push_create_gated(create.clone(), Ok(created.clone()));
    transport.push_threads_gated(early.clone(), Ok(vec![]));
    transport.push_threads_gated(fresh.clone(), Ok(vec![created.clone()]));
    let (state, clock) = base_state(transport.clone(), None, None, vec![]);
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Create once");
    rt.plain_enter();
    rt.wait_until("creation in flight", |_| {
        transport.create_calls().len() == 1
    });
    rt.rt.update(|state, _| {
        state.reconnect(DEFAULT_SERVER_URL).unwrap();
    });
    early.open();
    rt.wait_until("early list consumed", |rt| {
        rt.state.threads_status == LoadState::Ready
    });
    assert!(rt.state.is_reconcile_blocked_for_selected());
    assert!(!rt.state.submit_composer());
    create.open();
    rt.wait_until("fresh list after creation", |_| {
        transport.threads_calls() == 2
    });
    assert!(rt.state.is_reconcile_blocked_for_selected());
    fresh.open();
    rt.wait_until("creation reconciled", |rt| {
        !rt.state.is_reconcile_blocked_for_selected()
    });
    assert_eq!(rt.state.threads.as_deref(), Some([created].as_slice()));
    assert_eq!(transport.create_calls().len(), 1);
    assert!(transport.open_calls().is_empty());
}

#[test]
fn reconnect_before_first_packet_protects_accepted_open_and_newer_edits() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("pending", "Pending reader", None);
    let (_tx, rx) = stream_channel();
    let gate = Gate::new();
    transport.push_open(Ok(rx));
    transport.push_snapshot_gated(
        gate.clone(),
        Ok(completed_snapshot(
            summary.clone(),
            "a",
            "Sent",
            "Recovered",
        )),
    );
    let (state, clock) = base_state(
        transport.clone(),
        Some("pending"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Sent");
    rt.plain_enter();
    rt.wait_until("accepted before first event", |rt| {
        rt.state.turn_state.pending_turn("pending").is_some()
    });
    rt.type_text("New draft");
    rt.rt.update(|state, _| {
        state.reconnect(DEFAULT_SERVER_URL).unwrap();
    });
    assert!(rt.state.is_reconcile_blocked_for_selected());
    assert!(!rt.state.submit_composer());
    gate.open();
    rt.wait_until("accepted write checked", |rt| {
        !rt.state.is_reconcile_blocked_for_selected()
    });
    assert_eq!(rt.state.draft.text, "New draft");
    assert_eq!(transport.open_calls().len(), 1);
    assert!(all_text(&rt.rt).contains("Recovered"));
}

#[test]
fn out_of_order_failed_selection_and_reconciliation_never_clear_block() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-two-failed-reads";
    let summary = thread(thread_id, "Two failed reads", None);
    let reconcile_gate = Gate::new();
    let selection_gate = Gate::new();
    transport.push_open_lost_response();
    transport.push_snapshot_gated(reconcile_gate.clone(), Err("reconciliation read failed"));
    transport.push_snapshot_gated(selection_gate.clone(), Err("selection read failed"));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Prompt whose response is lost before two failed reads");
    rt.plain_enter();
    let scope = rt.state.draft_key();
    rt.wait_until("ambiguous send reconciliation read gated", |rt| {
        rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt.state.pending_reconciliations.len() == 1
            && transport.snapshot_calls().len() == 1
    });
    let reconcile_request = *rt
        .state
        .pending_reconciliations
        .keys()
        .next()
        .expect("reconciliation request");

    // A newer selection request fails first. Failure must not advance the snapshot watermark or
    // resolve the block; the older reconciliation failure must also leave the block retryable.
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread(thread_id));
    });
    rt.wait_until("newer selection read gated", |_rt| {
        transport.snapshot_calls().len() == 2
    });
    selection_gate.open();
    rt.wait_until("newer selection failure applied", |rt| {
        rt.state.pending_requests.is_empty() && rt.state.snapshot_status != LoadState::Ready
    });
    rt.settle();
    assert_eq!(
        rt.state
            .thread_snapshot_watermarks
            .get(thread_id)
            .copied()
            .unwrap_or(0),
        0,
        "failed selection read must not advance the snapshot watermark"
    );
    assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
    assert!(
        rt.state
            .pending_reconciliations
            .contains_key(&reconcile_request)
    );

    reconcile_gate.open();
    rt.wait_until("older reconciliation failure applied", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && rt
                .state
                .send_error
                .as_deref()
                .is_some_and(|error| error.contains("Could not reconcile server state"))
    });
    rt.settle();
    assert!(
        rt.state.reconcile_blocked_scopes.contains(&scope),
        "two failed reads cannot clear an ambiguous-write block"
    );
    assert!(has_key(&rt.rt, RECONCILE_RETRY_KEY));
}

#[test]
fn snapshot_and_reconciliation_ordering_guards_reject_stale_replies_and_errors() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-order", "Current title", Some("turn-final"));
    let fresh = completed_snapshot(
        summary.clone(),
        "turn-final",
        "Saved prompt",
        "Final saved answer.",
    );
    let (mut state, _clock) = base_state(
        transport,
        Some("thread-order"),
        Some(fresh.clone()),
        vec![fresh.thread.clone()],
    );
    state
        .thread_snapshot_watermarks
        .insert("thread-order".to_owned(), 10);
    let scope = state.draft_key();

    // A stale selection error cannot overwrite the newer reconciled snapshot status.
    let request_id = state.runtime.reserve_request().expect("snapshot request");
    state.pending_requests.insert(
        request_id,
        PendingRequest {
            kind: ResourceKind::ThreadSnapshot,
            selection_seq: state.selection_seq,
            thread_id: Some("thread-order".to_owned()),
            snapshot_token: state.thread_selection_seq,
            dispatch_order: 5,
        },
    );
    let changed = state.apply(BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::Reply(Err(BackendError::new("stale selection error"))),
    });
    assert!(!changed);
    assert_eq!(state.snapshot_status, LoadState::Ready);
    assert_eq!(state.selected_snapshot.as_ref(), Some(&fresh));

    // A stale reconciliation snapshot reply cannot overwrite the newer selected snapshot.
    let stale_snapshot = ThreadSnapshot {
        thread: thread("thread-order", "Stale reconcile title", None),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    state.reconcile_blocked_scopes.insert(scope.clone());
    state.reconcile_kinds.insert(
        scope.clone(),
        ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
    );
    state.reconcile_min_orders.insert(scope.clone(), 1);
    let request_id = state
        .runtime
        .reserve_request()
        .expect("stale reconcile request");
    state.pending_reconciliations.insert(
        request_id,
        ReconcileRequest {
            scope_key: scope.clone(),
            kind: ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
            order: 5,
        },
    );
    let changed = state.apply(BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(stale_snapshot))),
    });
    assert!(changed);
    assert!(state.reconcile_blocked_scopes.contains(&scope));
    assert_eq!(state.selected_snapshot.as_ref(), Some(&fresh));

    // A stale reconciliation error is ignored without emitting a stale diagnostic or clearing
    // the block.
    state.reconcile_blocked_scopes.insert(scope.clone());
    state.reconcile_kinds.insert(
        scope.clone(),
        ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
    );
    let request_id = state
        .runtime
        .reserve_request()
        .expect("stale reconcile error request");
    state.pending_reconciliations.insert(
        request_id,
        ReconcileRequest {
            scope_key: scope.clone(),
            kind: ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
            order: 5,
        },
    );
    let changed = state.apply(BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::Reply(Err(BackendError::new("stale reconcile error"))),
    });
    assert!(changed);
    assert!(state.reconcile_blocked_scopes.contains(&scope));
    assert_eq!(state.send_error, None);
    assert_eq!(state.selected_snapshot.as_ref(), Some(&fresh));

    // A valid authoritative reload resolves the matching blocked scope.
    state.reconcile_blocked_scopes.insert(scope.clone());
    state.reconcile_kinds.insert(
        scope.clone(),
        ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
    );
    let request_id = state
        .runtime
        .reserve_request()
        .expect("authoritative reload request");
    state.pending_requests.insert(
        request_id,
        PendingRequest {
            kind: ResourceKind::ThreadSnapshot,
            selection_seq: state.selection_seq,
            thread_id: Some("thread-order".to_owned()),
            snapshot_token: state.thread_selection_seq,
            dispatch_order: 12,
        },
    );
    let changed = state.apply(BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(fresh.clone()))),
    });
    assert!(changed);
    assert!(state.reconcile_blocked_scopes.is_empty());
    assert_eq!(state.selected_snapshot.as_ref(), Some(&fresh));

    // Unexpected reconciliation replies keep the scope blocked for the retry path.
    state.reconcile_blocked_scopes.insert(scope.clone());
    state.reconcile_kinds.insert(
        scope.clone(),
        ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
    );
    state.reconcile_min_orders.insert(scope.clone(), 1);
    let request_id = state
        .runtime
        .reserve_request()
        .expect("unexpected reconcile request");
    state.pending_reconciliations.insert(
        request_id,
        ReconcileRequest {
            scope_key: scope.clone(),
            kind: ReconcileKind::ThreadSnapshot("thread-order".to_owned()),
            order: 13,
        },
    );
    let changed = state.apply(BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::Reply(Ok(BackendReply::Threads(Vec::new()))),
    });
    assert!(changed);
    assert!(state.reconcile_blocked_scopes.contains(&scope));
    assert!(
        state
            .send_errors
            .get(&scope)
            .is_some_and(|diagnostic| diagnostic.message.contains("unexpected response")),
        "{:?}",
        state.send_errors
    );
    assert_eq!(state.selected_snapshot.as_ref(), Some(&fresh));
}

#[test]
fn previous_terminal_turn_does_not_mask_new_pre_first_event_stream_failure() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-terminal-fail", "Terminal failure masking", None);
    let (old_tx, old_rx) = stream_channel();
    let (second_tx, second_rx) = stream_channel();
    let (third_tx, third_rx) = stream_channel();
    transport.push_open(Ok(old_rx));
    transport.push_open(Ok(second_rx));
    transport.push_open(Ok(third_rx));
    let refresh_gate = Gate::new();
    transport.push_snapshot_gated(
        refresh_gate.clone(),
        Ok(completed_snapshot(
            summary.clone(),
            "turn-old",
            "First prompt",
            "Old terminal answer.",
        )),
    );
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-terminal-fail"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("First prompt");
    rt.plain_enter();
    rt.wait_until("first stream accepted", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-terminal-fail")
                .is_some()
    });
    send_events(
        &old_tx,
        &[
            ev_started("thread-terminal-fail", "turn-old"),
            ev_item_started(
                "thread-terminal-fail",
                "turn-old",
                "itm-old",
                "agentMessage",
            ),
            ev_delta(
                "thread-terminal-fail",
                "turn-old",
                "itm-old",
                "Old terminal answer.",
            ),
            ev_completed("thread-terminal-fail", "turn-old"),
        ],
    );
    drop(old_tx);
    rt.wait_until("old terminal turn remains while refresh is gated", |rt| {
        rt.state
            .turn_state
            .turn("thread-terminal-fail")
            .is_some_and(|live| live.final_status_applied())
            && rt.state.pending_snapshot_refreshes.len() == 1
            && rt.state.active_streams.is_empty()
    });
    rt.settle();
    assert!(all_text(&rt.rt).contains("Old terminal answer."));

    // Second accepted send reaches EOF before its first event; the old completed turn must not
    // suppress its failure handling or prompt restoration.
    rt.focus_composer();
    rt.type_text("Second prompt");
    rt.plain_enter();
    rt.wait_until("second pre-first-event stream accepted", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-terminal-fail")
                .is_some_and(|pending| pending.prompt == "Second prompt")
    });
    drop(second_tx);
    rt.wait_until(
        "second pre-first-event EOF fails and restores prompt",
        |rt| {
            rt.state.active_streams.is_empty()
                && rt.state.send_error.is_some()
                && rt
                    .state
                    .turn_state
                    .pending_turn("thread-terminal-fail")
                    .is_none()
                && rt.state.draft.text == "Second prompt"
        },
    );
    rt.settle();
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn("thread-terminal-fail")
            .map(|live| live.turn_id.as_str()),
        Some("turn-old"),
        "the earlier terminal live turn must remain intact"
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Old terminal answer."), "{text}");
    assert!(
        text.contains("Send failed:") && text.contains("turn/completed"),
        "{text}"
    );

    // A newer edit typed before the next EOF survives prompt restoration.
    rt.focus_composer();
    rt.plain_enter();
    rt.wait_until("third pre-first-event stream accepted", |rt| {
        rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-terminal-fail")
                .is_some()
    });
    rt.type_text(" newer edit");
    drop(third_tx);
    rt.wait_until("third pre-first-event EOF keeps newer edit", |rt| {
        rt.state.active_streams.is_empty()
            && rt
                .state
                .turn_state
                .pending_turn("thread-terminal-fail")
                .is_none()
            && rt.state.draft.text == " newer edit"
    });
    rt.settle();
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn("thread-terminal-fail")
            .map(|live| live.turn_id.as_str()),
        Some("turn-old")
    );
    assert!(all_text(&rt.rt).contains("Old terminal answer."));

    refresh_gate.open();
    rt.wait_until("old gated refresh eventually reconciles", |rt| {
        rt.state.pending_snapshot_refreshes.is_empty()
            && rt.state.turn_state.turn("thread-terminal-fail").is_none()
    });
    rt.settle();
}

#[test]
fn stale_startup_thread_list_response_preserves_newly_created_thread() {
    let transport = Arc::new(ScriptedTransport::new());
    let old = thread("thread-old-listed", "Old listed thread", None);
    let created = thread(
        "thread-created-during-list",
        "Created during stale list",
        None,
    );
    let threads_gate = Gate::new();
    transport.push_threads_gated(threads_gate.clone(), Ok(vec![old.clone()]));
    transport.push_create(Ok(created.clone()));
    let (open_tx, open_rx) = stream_channel();
    transport.push_open(Ok(open_rx));
    let (mut state, clock) = base_state(transport.clone(), None, None, Vec::new());
    state.threads = None;
    state.threads_status = LoadState::Idle;
    state.startup_started = false;
    state.startup_suppressed = false;
    let mut rt = TestRuntime::new(state, clock);
    rt.rt.update(|state, _tx| {
        assert!(state.begin_startup());
    });
    rt.wait_until("startup thread-list call gated", |_rt| {
        transport.threads_calls() == 1
    });
    rt.focus_composer();
    rt.type_text("Create a thread while startup list is delayed");
    rt.plain_enter();
    rt.wait_until("created thread accepted from stale-list window", |rt| {
        transport.create_calls().len() == 1
            && rt.state.selected_thread_id.as_deref() == Some(created.id.as_str())
            && rt
                .state
                .threads
                .as_ref()
                .is_some_and(|items| items.iter().any(|item| item.id == created.id))
    });
    let created_order = rt
        .rt
        .state
        .thread_orders
        .get(&created.id)
        .copied()
        .expect("created thread metadata order");
    threads_gate.open();
    rt.wait_until("stale thread list released and applied", |rt| {
        rt.state.threads_status == LoadState::Ready
            && rt
                .state
                .threads
                .as_ref()
                .is_some_and(|items| items.iter().any(|item| item.id == old.id))
            && rt
                .state
                .threads
                .as_ref()
                .is_some_and(|items| items.iter().any(|item| item.id == created.id))
    });
    rt.settle();
    let threads = rt.rt.state.threads.as_ref().expect("merged thread list");
    let retained = threads
        .iter()
        .find(|item| item.id == created.id)
        .expect("new thread preserved across stale list reply");
    assert_eq!(retained.title, "Created during stale list");
    assert_eq!(retained.memory_mode, created.memory_mode);
    assert!(
        created_order > rt.rt.state.thread_orders[&old.id],
        "created thread must stay newer than stale list metadata"
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Created during stale list"), "{text}");
    drop(open_tx);
}

fn completed_snapshot_json(thread_id: &str, title: &str, prompt: &str, answer: &str) -> String {
    format!(
        r#"{{"thread":{{"id":"{thread_id}","userId":"local","projectId":null,"title":"{title}","memoryMode":"full","activeLeafTurnId":"turn-saved","createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:00.000Z"}},"turns":[{{"id":"turn-saved","threadId":"{thread_id}","parentTurnId":null,"clientMessageId":"client-turn-saved","userText":"{prompt}","status":"completed","route":null,"modelId":"{MODEL_ID}","usage":null,"error":null,"createdAt":"2026-12-16T10:00:00.000Z","completedAt":"2026-12-16T10:00:01.000Z","items":[{{"id":"item-turn-saved-user","turnId":"turn-saved","seq":1,"role":"bubble","kind":"userMessage","content":{{"text":"{prompt}"}},"createdAt":"2026-12-16T10:00:00.000Z"}},{{"id":"item-turn-saved-answer","turnId":"turn-saved","seq":2,"role":"bubble","kind":"agentMessage","content":{{"text":"{answer}"}},"createdAt":"2026-12-16T10:00:00.000Z"}}],"sources":[],"memoryCitations":[],"attachments":[]}}],"activePathTurnIds":["turn-saved"]}}"#
    )
}

#[test]
fn failed_reconciliation_is_retryable_and_unchanged_snapshot_unblocks_composer() {
    let thread_id = "thread-reconcile-retry";
    let summary = thread(thread_id, "Reconciliation retry", Some("turn-saved"));
    let saved = completed_snapshot(
        summary.clone(),
        "turn-saved",
        "Previously saved prompt",
        "Saved unchanged answer.",
    );
    let snapshot_json = completed_snapshot_json(
        thread_id,
        "Reconciliation retry",
        "Previously saved prompt",
        "Saved unchanged answer.",
    );
    let server = TestServer::start_with(vec![
        TestResponse::hang_up(),
        TestResponse::hang_up(),
        TestResponse::Canned(CannedResponse::json(200, snapshot_json)),
    ]);
    let base_url = server.base_url();
    let clock = Arc::new(FakeClock::new(0.0));
    let client = anvil_client::Client::new(&base_url).expect("loopback client");
    let transport = Arc::new(anvil_desktop::worker::HttpTransport::new(client));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime.connect(&base_url).expect("connect loopback server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![summary.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = Some(thread_id.to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(saved.clone());
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;

    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Ambiguous prompt");
    rt.plain_enter();
    rt.wait_until(
        "ambiguous send blocked after reconciliation GET transport failure",
        |rt| {
            server.request_count() >= 2
                && rt.state.pending_reconciliations.is_empty()
                && rt
                    .state
                    .reconcile_blocked_scopes
                    .contains(&rt.state.draft_key())
                && rt
                    .state
                    .send_error
                    .as_deref()
                    .is_some_and(|error| error.contains("Could not reconcile server state"))
        },
    );
    rt.settle();
    assert_eq!(server.request_count(), 2);
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(send.disabled && !send.focusable);
    let retry = find_by_key(&rt.rt, RECONCILE_RETRY_KEY);
    assert_eq!(retry.label.as_deref(), Some("Retry server check"));
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    assert_eq!(rt.rt.state.draft.text, "Ambiguous prompt");

    rt.click_key(RECONCILE_RETRY_KEY);
    rt.wait_until(
        "retry succeeds with unchanged snapshot and re-enables Send",
        |rt| {
            server.request_count() >= 3
                && rt.state.pending_reconciliations.is_empty()
                && !rt
                    .state
                    .reconcile_blocked_scopes
                    .contains(&rt.state.draft_key())
                && rt.state.selected_snapshot.as_ref() == Some(&saved)
        },
    );
    rt.settle();
    assert_eq!(server.request_count(), 3);
    assert!(!has_key(&rt.rt, RECONCILE_RETRY_KEY));
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(send.focusable && !send.disabled, "{send:?}");
    assert_eq!(rt.rt.state.draft.text, "Ambiguous prompt");
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(
        requests[0].target,
        "/api/threads/thread-reconcile-retry/turns"
    );
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[2].method, "GET");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1,
        "reconciliation retries only the read and never resubmits the write"
    );
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Saved unchanged answer."), 1, "{text}");
}

#[test]
fn reconciliation_dispatch_queue_failure_stays_blocked_and_actionable() {
    let transport = Arc::new(ScriptedTransport::new());
    let gate = Gate::new();
    for _ in 0..8 {
        transport.push_snapshot_gated(gate.clone(), Err("gated snapshot"));
    }
    let mut runtime =
        RuntimeState::with_transport_and_clock(transport.clone(), Arc::new(FakeClock::new(0.0)));
    assert_eq!(runtime.connect(DEFAULT_SERVER_URL).unwrap(), 1);
    let wake: Waker = Arc::new(|| {});
    runtime.setup(wake);
    let occupied: Vec<_> = (0..8)
        .map(|_| {
            runtime
                .request_thread_snapshot("thread-queue")
                .expect("queue occupied worker request")
        })
        .collect();
    assert_eq!(occupied.len(), 8);
    let deadline = Instant::now() + Duration::from_secs(5);
    while transport.snapshot_calls().len() < 8 {
        assert!(Instant::now() < deadline, "gated snapshot calls must start");
        std::thread::sleep(Duration::from_millis(2));
    }
    for index in 0..COMMAND_QUEUE_CAPACITY {
        runtime
            .try_send(Command::Health {
                generation: 1,
                request_id: 1_000_000 + index as u64,
            })
            .expect("fill bounded command queue");
    }
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.selected_thread_id = Some("thread-queue-full".to_owned());
    state.thread_selection_seq = 1;
    state.startup_suppressed = true;
    let scope = state.draft_key();
    state.reconcile_blocked_scopes.insert(scope.clone());
    state.reconcile_kinds.insert(
        scope.clone(),
        ReconcileKind::ThreadSnapshot("thread-queue-full".to_owned()),
    );
    assert!(state.retry_reconciliation_for_selected());
    assert!(state.pending_reconciliations.is_empty());
    assert!(state.reconcile_blocked_scopes.contains(&scope));
    assert!(
        state
            .send_errors
            .get(&scope)
            .is_some_and(|diagnostic| diagnostic
                .message
                .contains("server state reconciliation could not be started")
                && diagnostic.message.contains("queue is full")),
        "{:?}",
        state.send_errors
    );
    assert!(
        state
            .send_error
            .as_deref()
            .is_some_and(|error| error.contains("queue is full")),
        "{:?}",
        state.send_error
    );
    gate.open();
    drop(state);
    std::thread::sleep(Duration::from_millis(20));
}

#[derive(Debug, Default)]
struct RecordingDraftRepository {
    saves: Mutex<Vec<(u64, DraftMap)>>,
}

impl DraftRepository for RecordingDraftRepository {
    fn load(&self) -> DraftMap {
        DraftMap::new()
    }

    fn save(&self, revision: u64, drafts: &DraftMap) -> Result<(), String> {
        self.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((revision, drafts.clone()));
        Ok(())
    }
}

#[test]
fn first_send_from_local_incognito_requests_incognito_and_keeps_migrated_draft_memory_only() {
    let transport = Arc::new(ScriptedTransport::new());
    let created = thread("thread-incognito-created", "Created incognito thread", None);
    let (open_tx, open_rx) = stream_channel();
    transport.push_create(Ok(created.clone()));
    transport.push_open(Ok(open_rx));
    transport.push_snapshot(Ok(completed_snapshot(
        created.clone(),
        "turn-incognito",
        "First secret prompt",
        "Completed answer.",
    )));
    let (state, clock) = base_state(transport.clone(), None, None, Vec::new());
    let repo = Arc::new(RecordingDraftRepository::default());
    let mut state = state;
    state.attach_draft_repository(repo.clone());
    assert!(state.set_draft_incognito(true));
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("First secret prompt");
    rt.plain_enter();
    rt.wait_until("created thread accepted and draft migrated", |rt| {
        transport.create_calls().len() == 1
            && rt.state.selected_thread_id.as_deref() == Some("thread-incognito-created")
            && rt.state.active_streams.len() == 1
    });
    assert_eq!(
        transport.create_calls()[0].memory_mode,
        Some(ThreadMemoryMode::Incognito)
    );
    assert!(rt.state.is_draft_incognito());

    send_events(
        &open_tx,
        &[
            ev_started("thread-incognito-created", "turn-incognito"),
            ev_item_started(
                "thread-incognito-created",
                "turn-incognito",
                "itm-incognito",
                "agentMessage",
            ),
            ev_delta(
                "thread-incognito-created",
                "turn-incognito",
                "itm-incognito",
                "Completed answer.",
            ),
            ev_completed("thread-incognito-created", "turn-incognito"),
        ],
    );
    drop(open_tx);
    rt.wait_until("created thread completion Full snapshot reconciles", |rt| {
        rt.state.pending_snapshot_refreshes.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-incognito-created")
                .is_none()
            && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot
                    .turns
                    .iter()
                    .any(|turn| turn.id == "turn-incognito" && turn.status == TurnStatus::Completed)
            })
    });
    rt.settle();
    assert!(
        rt.rt.state.is_draft_incognito(),
        "explicit local incognito protection must survive a subsequent Full snapshot"
    );
    rt.focus_composer();
    rt.type_text("Follow-up secret in created thread");
    rt.settle();
    let created_key = format!("{DEFAULT_SERVER_URL}|thread:thread-incognito-created");
    assert!(rt.rt.state.is_draft_incognito());
    assert_eq!(rt.rt.state.draft_key(), created_key);
    drop(rt);
    let saves = repo.saves.lock().unwrap_or_else(|error| error.into_inner());
    for (_, drafts) in saves.iter() {
        for value in drafts.values() {
            assert!(
                !value.contains("secret") && !value.contains("First secret prompt"),
                "incognito draft leaked in persistence write: {drafts:?}"
            );
        }
        assert!(
            !drafts.contains_key(&created_key),
            "migrated thread draft must never persist: {drafts:?}"
        );
    }
    assert!(
        saves.is_empty(),
        "incognito-only flow must not write any persistence snapshot: {saves:?}"
    );
}
