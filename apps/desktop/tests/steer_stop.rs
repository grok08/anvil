mod support;

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, InterruptTurnRequest, ModelCatalog, StartTurnRequest, SteerTurnRequest,
    ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::flags::PartialExperimentFlags;
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::composer::{
    COMPOSER_INPUT_KEY, COMPOSER_NOTE_KEY, COMPOSER_SEND_KEY, COMPOSER_STOP_KEY,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::RECONCILE_RETRY_KEY;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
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

fn turn_record(
    summary: &ThreadSummary,
    turn_id: &str,
    parent_turn_id: Option<&str>,
    prompt: &str,
    answer: &str,
    status: TurnStatus,
) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: summary.id.clone(),
        parent_turn_id: parent_turn_id.map(str::to_owned),
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: (status != TurnStatus::Running)
            .then(|| "2026-12-16T10:00:05.000Z".to_owned()),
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
    }
}

fn snapshot_of(
    mut summary: ThreadSummary,
    turns: Vec<TurnRecord>,
    active_path_turn_ids: Vec<String>,
) -> ThreadSnapshot {
    summary.active_leaf_turn_id = active_path_turn_ids.last().cloned();
    ThreadSnapshot {
        thread: summary,
        turns,
        active_path_turn_ids,
    }
}

fn completed_snapshot(
    summary: ThreadSummary,
    turn_id: &str,
    prompt: &str,
    answer: &str,
) -> ThreadSnapshot {
    let turn = turn_record(
        &summary,
        turn_id,
        None,
        prompt,
        answer,
        TurnStatus::Completed,
    );
    snapshot_of(summary, vec![turn], vec![turn_id.to_owned()])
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

struct OpenStep {
    gate: Option<Gate>,
    result: Result<Receiver<Vec<u8>>, &'static str>,
    protocol_error: bool,
}

struct InterruptStep {
    gate: Option<Gate>,
    result: Result<bool, &'static str>,
}

struct SnapshotStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

#[derive(Default)]
struct ScriptedState {
    create_calls: Vec<CreateThreadRequest>,
    open_calls: Vec<(String, StartTurnRequest)>,
    steer_calls: Vec<(String, SteerTurnRequest)>,
    interrupt_calls: Vec<(String, InterruptTurnRequest)>,
    snapshot_calls: Vec<String>,
    open_steps: VecDeque<OpenStep>,
    steer_steps: VecDeque<OpenStep>,
    interrupt_steps: VecDeque<InterruptStep>,
    snapshot_steps: VecDeque<SnapshotStep>,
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
            .field("open_calls", &state.open_calls.len())
            .field("steer_calls", &state.steer_calls.len())
            .field("interrupt_calls", &state.interrupt_calls.len())
            .field("snapshot_calls", &state.snapshot_calls.len())
            .finish()
    }
}

impl ScriptedTransport {
    fn new() -> Self {
        Self::default()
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

    fn push_steer(&self, result: Result<Receiver<Vec<u8>>, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .steer_steps
            .push_back(OpenStep {
                gate: None,
                result,
                protocol_error: false,
            });
    }

    fn push_steer_lost_response(&self) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .steer_steps
            .push_back(OpenStep {
                gate: None,
                result: Err("lost steer response"),
                protocol_error: true,
            });
    }

    fn push_steer_gated(&self, gate: Gate, result: Result<Receiver<Vec<u8>>, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .steer_steps
            .push_back(OpenStep {
                gate: Some(gate),
                result,
                protocol_error: false,
            });
    }

    fn push_interrupt_gated(&self, gate: Gate, result: Result<bool, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .interrupt_steps
            .push_back(InterruptStep {
                gate: Some(gate),
                result,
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

    fn steer_calls(&self) -> Vec<(String, SteerTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .steer_calls
            .clone()
    }

    fn interrupt_calls(&self) -> Vec<(String, InterruptTurnRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .interrupt_calls
            .clone()
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot_calls
            .clone()
    }

    fn open_calls_len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .open_calls
            .len()
    }

    fn create_calls_len(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .create_calls
            .len()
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
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .create_calls
            .push(request.clone());
        Err(scripted_error("create_thread", "unexpected create call"))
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

    fn open_steer(
        &self,
        thread_id: &str,
        request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state
                .steer_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .steer_steps
                .pop_front()
                .ok_or_else(|| scripted_error("open_steer", "no scripted steer step"))?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        if step.protocol_error {
            return Err(ClientError::ExpectedEventStream);
        }
        step.result
            .map(|receiver| TurnStream::new(ChannelReader::new(receiver)))
            .map_err(|reason| scripted_error("open_steer", reason))
    }

    fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state
                .interrupt_calls
                .push((thread_id.to_owned(), request.clone()));
            state
                .interrupt_steps
                .pop_front()
                .ok_or_else(|| scripted_error("interrupt_turn", "no scripted interrupt step"))?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        step.result
            .map_err(|reason| scripted_error("interrupt_turn", reason))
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

fn ev_completed_status(thread_id: &str, turn_id: &str, status: &str) -> String {
    format!(
        r#"{{"type":"turn/completed","threadId":"{thread_id}","turnId":"{turn_id}","status":"{status}"}}"#
    )
}

fn ev_completed(thread_id: &str, turn_id: &str) -> String {
    ev_completed_status(thread_id, turn_id, "completed")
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
                    "timed out waiting for {label}; selected={:?} sends={} steers={} streams={} interrupts={} pending={:?} live={:?} send_error={:?} stop_error={:?}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.active_sends.len(),
                    self.rt.state.active_steers.len(),
                    self.rt.state.active_streams.len(),
                    self.rt.state.pending_interrupts.len(),
                    self.rt
                        .state
                        .turn_state
                        .pending_turns()
                        .keys()
                        .collect::<Vec<_>>(),
                    self.rt.state.turn_state.turns().keys().collect::<Vec<_>>(),
                    self.rt.state.send_error,
                    self.rt.state.stop_error,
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

    fn pump_frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame();
            std::thread::sleep(Duration::from_millis(2));
        }
        self.settle();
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

fn start_live_turn(
    rt: &mut TestRuntime,
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    prompt: &str,
    initial_answer: &str,
    tx: &Sender<Vec<u8>>,
) {
    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until("initial stream accepted", |rt| {
        rt.state.active_streams.len() == 1 && rt.state.turn_state.pending_turn(thread_id).is_some()
    });
    send_events(
        tx,
        &[
            ev_started(thread_id, turn_id),
            ev_item_started(thread_id, turn_id, item_id, "agentMessage"),
            ev_delta(thread_id, turn_id, item_id, initial_answer),
        ],
    );
    rt.wait_until("initial prose visible", |rt| {
        rt.state
            .turn_state
            .turn(thread_id)
            .and_then(|live| live.item(item_id))
            .is_some_and(|item| item.text == initial_answer)
    });
    rt.settle();
}

fn selected_snapshot_status(
    rt: &Runtime<AppState>,
    thread_id: &str,
    turn_id: &str,
) -> Option<TurnStatus> {
    rt.state
        .selected_snapshot
        .as_ref()
        .filter(|snapshot| snapshot.thread.id == thread_id)
        .and_then(|snapshot| snapshot.turns.iter().find(|turn| turn.id == turn_id))
        .map(|turn| turn.status)
}

#[test]
fn steer_conflict_409_preserves_prior_reader_sequence_and_draft_then_old_output_renders() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-steer", "Steer conflict review", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let steer_gate = Gate::new();
    transport.push_steer_gated(steer_gate.clone(), Err("conflict (409)"));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-steer"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-steer",
        "turn-old",
        "itm-old",
        "Compare SQLite and Postgres.",
        "Old partial",
        &tx,
    );
    assert!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.turns.is_empty())
    );
    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));
    let stop = find_by_key(&rt.rt, COMPOSER_STOP_KEY);
    assert_eq!(stop.label.as_deref(), Some("Stop generating"));
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send steering input"));
    assert!(send.disabled, "empty steering draft cannot be submitted");
    assert!(all_text(&rt.rt).contains("Steer"));

    rt.click_key("composer-verify");
    assert!(rt.rt.state.verify);
    rt.focus_composer();
    rt.type_text("Focus the comparison on Windows.");
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(send.focusable && !send.disabled);
    let sequence_before = rt.rt.state.runtime.stream_sequence("thread-steer");
    assert_eq!(sequence_before, Some(3));
    rt.plain_enter();

    rt.wait_until("gated steer request", |rt| {
        transport.steer_calls().len() == 1 && rt.state.active_steers.len() == 1
    });
    let calls = transport.steer_calls();
    assert_eq!(calls.len(), 1);
    let (steer_thread, steer_request) = &calls[0];
    assert_eq!(steer_thread, "thread-steer");
    assert_eq!(steer_request.expected_turn_id, "turn-old");
    assert_eq!(steer_request.input, "Focus the comparison on Windows.");
    assert_eq!(
        steer_request.model_id,
        Some(ModelSelection::Provider(MODEL_ID.to_owned()))
    );
    assert_eq!(
        steer_request.flags,
        Some(PartialExperimentFlags::selective_verify_only())
    );
    assert!(
        steer_request
            .client_message_id
            .as_deref()
            .is_some_and(|id| id.starts_with("desktop-"))
    );
    assert_eq!(steer_request.attachment_ids, None);
    assert!(rt.rt.state.active_sends.is_empty());

    // Before acceptance the old reader, its sequence and the draft stay intact.
    assert_eq!(rt.rt.state.draft.text, "Focus the comparison on Windows.");
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert_eq!(rt.rt.state.pending_interrupts.len(), 0);
    let old_binding = rt
        .rt
        .state
        .active_streams
        .iter()
        .map(|(id, binding)| (*id, binding.thread_id.clone()))
        .collect::<Vec<_>>();
    assert_eq!(old_binding.len(), 1);
    assert_eq!(old_binding[0].1, "thread-steer");
    assert_eq!(
        rt.rt.state.runtime.stream_sequence("thread-steer"),
        sequence_before
    );
    send_events(
        &tx,
        &[ev_delta(
            "thread-steer",
            "turn-old",
            "itm-old",
            " plus output while steer pending",
        )],
    );
    rt.wait_until("old output before steer decision", |rt| {
        rt.state
            .turn_state
            .turn("thread-steer")
            .and_then(|live| live.item("itm-old"))
            .is_some_and(|item| item.text.contains("output while steer pending"))
    });
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-steer"), Some(4));

    // Replay the 409 refusal; the prior reader and draft remain usable for later old output.
    steer_gate.open();
    rt.wait_until("steer conflict error", |rt| rt.state.send_error.is_some());
    rt.settle();
    assert!(
        rt.state_error_contains("409"),
        "{:?}",
        rt.rt.state.send_error
    );
    assert!(rt.rt.state.active_steers.is_empty());
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert_eq!(rt.rt.state.draft.text, "Focus the comparison on Windows.");
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    assert_eq!(
        rt.rt
            .state
            .active_streams
            .iter()
            .map(|(id, binding)| (*id, binding.thread_id.clone()))
            .collect::<Vec<_>>(),
        old_binding
    );
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-steer"), Some(4));
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn("thread-steer")
            .map(|live| live.status),
        Some(TurnStatus::Running)
    );

    send_events(
        &tx,
        &[ev_delta(
            "thread-steer",
            "turn-old",
            "itm-old",
            " and more old output after refusal",
        )],
    );
    rt.wait_until("old output after 409", |rt| {
        rt.state
            .turn_state
            .turn("thread-steer")
            .and_then(|live| live.item("itm-old"))
            .is_some_and(|item| item.text.contains("more old output after refusal"))
    });
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-steer"), Some(5));
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Send failed:") && text.contains("409"),
        "{text}"
    );
    assert_eq!(
        occurrences(&text, "Focus the comparison on Windows."),
        1,
        "{text}"
    );

    let saved_answer =
        "Old partial plus output while steer pending and more old output after refusal.";
    transport.push_snapshot(Ok(completed_snapshot(
        summary,
        "turn-old",
        "Compare SQLite and Postgres.",
        saved_answer,
    )));
    send_events(&tx, &[ev_completed("thread-steer", "turn-old")]);
    drop(tx);
    rt.wait_until("old turn reconciled", |rt| {
        rt.state.turn_state.turn("thread-steer").is_none()
            && selected_snapshot_status(rt, "thread-steer", "turn-old")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    assert_eq!(transport.snapshot_calls(), vec!["thread-steer".to_owned()]);
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, saved_answer), 1, "{text}");
    assert!(!text.contains("New answer after steering"), "{text}");
    assert_eq!(
        rt.rt.state.draft.text, "Focus the comparison on Windows.",
        "draft remains after a refused steer and later completion"
    );
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
}

impl TestRuntime {
    fn state_error_contains(&self, needle: &str) -> bool {
        self.rt
            .state
            .send_error
            .as_deref()
            .is_some_and(|error| error.contains(needle))
    }
}

#[test]
fn accepted_steer_installs_new_sequence_and_discards_late_old_completion() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-steer", "Accepted steer review", None);
    let (old_tx, old_rx) = stream_channel();
    let (new_tx, new_rx) = stream_channel();
    transport.push_open(Ok(old_rx));
    let steer_gate = Gate::new();
    transport.push_steer_gated(steer_gate.clone(), Ok(new_rx));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-steer"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-steer",
        "turn-old",
        "itm-old",
        "Initial question",
        "Old provisional answer",
        &old_tx,
    );
    let old_request_id = *rt
        .rt
        .state
        .active_streams
        .keys()
        .next()
        .expect("old stream binding");

    rt.focus_composer();
    rt.type_text("Use bun:sqlite instead.");
    rt.plain_enter();
    rt.wait_until("gated steer acceptance", |rt| {
        transport.steer_calls().len() == 1 && rt.state.active_steers.len() == 1
    });
    let (_, steer_request) = transport.steer_calls().remove(0);
    assert_eq!(steer_request.expected_turn_id, "turn-old");
    assert_eq!(steer_request.input, "Use bun:sqlite instead.");
    assert_eq!(steer_request.flags, None);
    assert_eq!(rt.rt.state.draft.text, "Use bun:sqlite instead.");
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);

    // Until acceptance the old stream still owns the thread and keeps rendering output.
    send_events(
        &old_tx,
        &[ev_delta(
            "thread-steer",
            "turn-old",
            "itm-old",
            " plus pending detail",
        )],
    );
    rt.wait_until("old output before acceptance", |rt| {
        rt.state
            .turn_state
            .turn("thread-steer")
            .and_then(|live| live.item("itm-old"))
            .is_some_and(|item| item.text.contains("plus pending detail"))
    });
    assert!(rt.rt.state.active_streams.contains_key(&old_request_id));
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-steer"), Some(4));
    assert!(all_text(&rt.rt).contains("plus pending detail"));
    assert!(!has_key(&rt.rt, "timeline-pending-turn-thread-steer"));

    steer_gate.open();
    rt.wait_until("steer accepted and new sequence installed", |rt| {
        rt.state.active_steers.is_empty()
            && rt.state.active_streams.len() == 1
            && rt
                .state
                .turn_state
                .pending_turn("thread-steer")
                .is_some_and(|pending| pending.prompt == "Use bun:sqlite instead.")
    });
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, "");
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert!(!rt.rt.state.active_streams.contains_key(&old_request_id));
    let new_watermark = rt
        .rt
        .state
        .runtime
        .stream_sequence("thread-steer")
        .expect("installed steer sequence base");
    assert!(
        new_watermark >= 1u64 << 32,
        "steer acceptance must install a fresh sequence epoch, got {new_watermark}"
    );
    assert!(rt.rt.state.turn_state.turn("thread-steer").is_none());
    assert_eq!(rt.rt.state.running_thread_ids.len(), 1);
    assert!(rt.rt.state.running_thread_ids.contains("thread-steer"));
    let text = all_text(&rt.rt);
    assert!(text.contains("You: Use bun:sqlite instead."), "{text}");
    assert!(text.contains("Turn running…"), "{text}");
    assert!(!text.contains("Old provisional answer"), "{text}");

    // Late old output and completion on the superseded reader are discarded completely.
    send_events(
        &old_tx,
        &[
            ev_delta("thread-steer", "turn-old", "itm-old", " STALE_OLD"),
            ev_completed("thread-steer", "turn-old"),
        ],
    );
    drop(old_tx);
    rt.pump_frames(24);
    assert_eq!(
        rt.rt.state.runtime.stream_sequence("thread-steer"),
        Some(new_watermark),
        "stale reader packets must not advance the installed sequence"
    );
    assert!(transport.snapshot_calls().is_empty());
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    assert!(
        rt.rt
            .state
            .active_streams
            .contains_key(rt.rt.state.active_streams.keys().next().unwrap())
    );
    assert!(rt.rt.state.send_error.is_none());
    let text = all_text(&rt.rt);
    assert!(!text.contains("STALE_OLD"), "{text}");
    assert!(!text.contains("Old provisional answer"), "{text}");

    // The new steer reader is the one that completes and reconciles the saved snapshot.
    let new_answer = "New answer after steering.";
    transport.push_snapshot(Ok(completed_snapshot(
        summary,
        "turn-new",
        "Use bun:sqlite instead.",
        new_answer,
    )));
    send_events(
        &new_tx,
        &[
            ev_started("thread-steer", "turn-new"),
            ev_item_started("thread-steer", "turn-new", "itm-new", "agentMessage"),
            ev_delta("thread-steer", "turn-new", "itm-new", new_answer),
            ev_completed("thread-steer", "turn-new"),
        ],
    );
    drop(new_tx);
    rt.wait_until("new steer turn reconciled", |rt| {
        rt.state.turn_state.turn("thread-steer").is_none()
            && selected_snapshot_status(rt, "thread-steer", "turn-new")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    assert_eq!(transport.snapshot_calls(), vec!["thread-steer".to_owned()]);
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(!rt.rt.state.running_thread_ids.contains("thread-steer"));
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, new_answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Use bun:sqlite instead."),
        1,
        "{text}"
    );
    assert!(!text.contains("Old provisional answer"), "{text}");
    assert!(!text.contains("STALE_OLD"), "{text}");
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
}

#[test]
fn stop_twice_targets_turn_id_and_false_result_reconciles_running_turn() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-stop", "Stop review", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let first_stop_gate = Gate::new();
    transport.push_interrupt_gated(first_stop_gate.clone(), Ok(false));
    let second_stop_gate = Gate::new();
    transport.push_interrupt_gated(second_stop_gate.clone(), Ok(true));
    transport.push_snapshot(Ok(snapshot_of(
        summary.clone(),
        vec![turn_record(
            &summary,
            "turn-stop",
            None,
            "Long running prompt",
            "Still running",
            TurnStatus::Running,
        )],
        vec!["turn-stop".to_owned()],
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-stop"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-stop",
        "turn-stop",
        "itm-stop",
        "Long running prompt",
        "Old partial",
        &tx,
    );
    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));

    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("first interrupt request", |rt| {
        transport.interrupt_calls().len() == 1 && rt.state.pending_interrupts.len() == 1
    });
    let calls = transport.interrupt_calls();
    assert_eq!(calls[0].0, "thread-stop");
    assert_eq!(calls[0].1.turn_id.as_deref(), Some("turn-stop"));
    assert!(rt.rt.state.is_stopping_selected());
    assert_eq!(
        find_by_key(&rt.rt, COMPOSER_STOP_KEY).label.as_deref(),
        Some("Stopping turn")
    );
    assert!(all_text(&rt.rt).contains("Stopping…"));

    // A second stop press while the first is in flight must not post another request.
    rt.click_key(COMPOSER_STOP_KEY);
    rt.rt.update(|state, _tx| {
        assert!(
            !state.request_stop_selected(),
            "repeat stop while in flight must be ignored"
        );
    });
    rt.pump_frames(4);
    assert_eq!(transport.interrupt_calls().len(), 1);

    first_stop_gate.open();
    rt.wait_until("false interrupt reconciled", |rt| {
        rt.state.pending_interrupts.is_empty() && transport.snapshot_calls().len() == 1
    });
    rt.settle();
    assert!(!rt.rt.state.is_stopping_selected());
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn("thread-stop")
            .map(|live| live.status),
        Some(TurnStatus::Running),
        "a false interrupt result must not terminate a still-running turn"
    );
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-stop"), Some(3));

    // After a false result the user can stop again; the same actual turn ID is targeted.
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("second interrupt request", |rt| {
        transport.interrupt_calls().len() == 2 && rt.state.pending_interrupts.len() == 1
    });
    let calls = transport.interrupt_calls();
    assert_eq!(calls.len(), 2);
    for (thread_id, request) in &calls {
        assert_eq!(thread_id, "thread-stop");
        assert_eq!(request.turn_id.as_deref(), Some("turn-stop"));
    }
    rt.click_key(COMPOSER_STOP_KEY);
    rt.pump_frames(2);
    assert_eq!(transport.interrupt_calls().len(), 2);
    second_stop_gate.open();
    rt.wait_until("accepted stop result", |rt| {
        rt.state.pending_interrupts.is_empty()
    });
    rt.settle();
    assert!(rt.rt.state.is_stopping_selected());

    let interrupted_answer = "Old partial";
    let interrupted_snapshot = snapshot_of(
        summary.clone(),
        vec![turn_record(
            &summary,
            "turn-stop",
            None,
            "Long running prompt",
            interrupted_answer,
            TurnStatus::Interrupted,
        )],
        vec!["turn-stop".to_owned()],
    );
    transport.push_snapshot(Ok(interrupted_snapshot));
    send_events(
        &tx,
        &[ev_completed_status(
            "thread-stop",
            "turn-stop",
            "interrupted",
        )],
    );
    drop(tx);
    rt.wait_until("late interrupted completion reconciled", |rt| {
        rt.state.turn_state.turn("thread-stop").is_none()
            && selected_snapshot_status(rt, "thread-stop", "turn-stop")
                == Some(TurnStatus::Interrupted)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, interrupted_answer), 1, "{text}");
    assert!(text.contains("Turn interrupted"), "{text}");
    assert!(!text.contains("Turn running…"), "{text}");
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert!(!rt.rt.state.running_thread_ids.contains("thread-stop"));
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-stop"), Some(4));
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());
}

#[test]
fn false_interrupt_with_terminal_snapshot_reconciles_live_turn() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-reconcile", "False interrupt review", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let stop_gate = Gate::new();
    transport.push_interrupt_gated(stop_gate.clone(), Ok(false));
    let final_answer = "Server-finished answer without a streamed completion event.";
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-reconcile",
        "Reconcile this turn",
        final_answer,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-reconcile"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-reconcile",
        "turn-reconcile",
        "itm-reconcile",
        "Reconcile this turn",
        "Partial before stop",
        &tx,
    );
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("interrupt request in flight", |_rt| {
        transport.interrupt_calls().len() == 1
    });
    stop_gate.open();
    rt.wait_until("terminal snapshot reconciled live turn", |rt| {
        rt.state.turn_state.turn("thread-reconcile").is_none()
            && selected_snapshot_status(rt, "thread-reconcile", "turn-reconcile")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, final_answer), 1, "{text}");
    assert!(!text.contains("Partial before stop"), "{text}");
    assert!(!text.contains("Turn running…"), "{text}");
    assert!(rt.rt.state.send_error.is_none());
    assert!(rt.rt.state.stop_error.is_none());
    assert!(!rt.rt.state.running_thread_ids.contains("thread-reconcile"));
    drop(tx);
}

#[test]
fn stop_during_thread_switch_targets_original_thread_without_mutating_selection() {
    let transport = Arc::new(ScriptedTransport::new());
    let alpha = thread("thread-a", "Alpha running", None);
    let beta = thread("thread-b", "Beta selected", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let stop_gate = Gate::new();
    transport.push_interrupt_gated(stop_gate.clone(), Ok(true));
    // snapshot for selecting beta
    transport.push_snapshot(Ok(empty_snapshot(beta.clone())));
    // snapshot for alpha's completion refresh in the background
    let alpha_interrupted = snapshot_of(
        alpha.clone(),
        vec![turn_record(
            &alpha,
            "turn-a",
            None,
            "Alpha question",
            "Alpha interrupted answer",
            TurnStatus::Interrupted,
        )],
        vec!["turn-a".to_owned()],
    );
    transport.push_snapshot(Ok(alpha_interrupted.clone()));
    // snapshot when returning to alpha
    transport.push_snapshot(Ok(alpha_interrupted));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-a"),
        Some(empty_snapshot(alpha.clone())),
        vec![alpha, beta],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-a",
        "turn-a",
        "itm-a",
        "Alpha question",
        "Alpha partial",
        &tx,
    );
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("alpha interrupt in flight", |rt| {
        transport.interrupt_calls().len() == 1 && rt.state.pending_interrupts.len() == 1
    });
    assert_eq!(
        transport.interrupt_calls()[0].1.turn_id.as_deref(),
        Some("turn-a")
    );
    assert_eq!(rt.rt.state.draft.text, "");

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-b"));
    });
    rt.wait_until("beta selected", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-b")
    });
    rt.pump_frames(4);
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(rt.rt.state.pending_interrupts.len(), 1);
    assert!(!rt.rt.state.is_selected_streaming());
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));

    stop_gate.open();
    rt.wait_until("beta loaded and alpha stop reply reconciled", |rt| {
        rt.state.pending_interrupts.is_empty()
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == "thread-b")
    });
    rt.pump_frames(6);
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .map(|snapshot| snapshot.thread.id.as_str()),
        Some("thread-b")
    );
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());
    assert!(rt.rt.state.running_thread_ids.contains("thread-a"));
    assert!(rt.rt.state.requested_interrupts.contains_key("thread-a"));

    send_events(
        &tx,
        &[ev_completed_status("thread-a", "turn-a", "interrupted")],
    );
    drop(tx);
    rt.wait_until("background alpha completion refreshed", |rt| {
        rt.state.turn_state.turn("thread-a").is_none()
            && rt.state.threads.as_ref().is_some_and(|threads| {
                threads
                    .iter()
                    .find(|thread| thread.id == "thread-a")
                    .is_some_and(|thread| thread.active_leaf_turn_id.as_deref() == Some("turn-a"))
            })
    });
    rt.settle();
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    let text = all_text(&rt.rt);
    assert!(!text.contains("Alpha partial"), "{text}");
    assert!(!text.contains("Alpha interrupted answer"), "{text}");

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-a"));
    });
    rt.wait_until("alpha reloaded", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-a")
            && selected_snapshot_status(rt, "thread-a", "turn-a") == Some(TurnStatus::Interrupted)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Alpha interrupted answer"), 1, "{text}");
    assert!(text.contains("Turn interrupted"), "{text}");
    assert!(!rt.rt.state.running_thread_ids.contains("thread-a"));
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert_eq!(
        transport
            .snapshot_calls()
            .iter()
            .filter(|thread_id| thread_id.as_str() == "thread-a")
            .count(),
        2
    );
}

#[test]
fn turn_ending_during_steer_rejection_preserves_completed_turn_and_draft() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-ending", "Turn ending during steer", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let steer_gate = Gate::new();
    transport.push_steer_gated(steer_gate.clone(), Err("conflict (409)"));
    let saved_answer = "Completed answer before steer decision.";
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-ending",
        "Initial prompt",
        saved_answer,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-ending"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-ending",
        "turn-ending",
        "itm-ending",
        "Initial prompt",
        "Partial old answer",
        &tx,
    );
    rt.focus_composer();
    rt.type_text("Course correct after it ends.");
    rt.plain_enter();
    rt.wait_until("steer gated while turn running", |rt| {
        transport.steer_calls().len() == 1 && rt.state.active_steers.len() == 1
    });
    assert_eq!(transport.steer_calls()[0].1.expected_turn_id, "turn-ending");

    // The old turn finishes naturally while the steer open is still waiting. Its completion
    // drain applies on the reader while the snapshot refresh queues behind the gated steer.
    send_events(&tx, &[ev_completed("thread-ending", "turn-ending")]);
    drop(tx);
    rt.wait_until("turn completed during steer", |rt| {
        rt.state
            .turn_state
            .turn("thread-ending")
            .is_some_and(|live| live.status == TurnStatus::Completed && live.final_status_applied())
    });
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, "Course correct after it ends.");
    assert_eq!(rt.rt.state.active_steers.len(), 1);
    assert!(rt.rt.state.active_streams.is_empty());

    steer_gate.open();
    rt.wait_until("steer rejected after turn end", |rt| {
        rt.state.send_error.is_some() && rt.state.active_steers.is_empty()
    });
    rt.wait_until("queued completion snapshot applied after rejection", |rt| {
        transport.snapshot_calls().len() == 1
            && rt.state.turn_state.turn("thread-ending").is_none()
            && selected_snapshot_status(rt, "thread-ending", "turn-ending")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    assert!(
        rt.state_error_contains("409"),
        "{:?}",
        rt.rt.state.send_error
    );
    assert_eq!(rt.rt.state.draft.text, "Course correct after it ends.");
    assert!(rt.rt.state.pending_submissions.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    assert!(rt.rt.state.turn_state.pending_turns().is_empty());
    assert!(rt.rt.state.active_streams.is_empty());
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, saved_answer), 1, "{text}");
    assert!(!text.contains("Turn running…"), "{text}");
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert_eq!(
        occurrences(&text, "Course correct after it ends."),
        1,
        "draft stays in composer once"
    );
    assert_eq!(transport.snapshot_calls().len(), 1);
}

#[test]
fn turn_ending_during_steer_acceptance_installs_new_sequence_after_completion() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-ending", "Accepted steer after end", None);
    let (old_tx, old_rx) = stream_channel();
    let (new_tx, new_rx) = stream_channel();
    transport.push_open(Ok(old_rx));
    let steer_gate = Gate::new();
    transport.push_steer_gated(steer_gate.clone(), Ok(new_rx));
    let old_answer = "Old turn completed while steer pending.";
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-old",
        "Initial prompt",
        old_answer,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-ending"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-ending",
        "turn-old",
        "itm-old",
        "Initial prompt",
        "Old partial",
        &old_tx,
    );
    rt.focus_composer();
    rt.type_text("Steer after completion.");
    rt.plain_enter();
    rt.wait_until("gated steer open", |rt| {
        transport.steer_calls().len() == 1 && rt.state.active_steers.len() == 1
    });
    send_events(&old_tx, &[ev_completed("thread-ending", "turn-old")]);
    drop(old_tx);
    rt.wait_until("old completion applied during steer", |rt| {
        rt.state
            .turn_state
            .turn("thread-ending")
            .is_some_and(|live| live.status == TurnStatus::Completed && live.final_status_applied())
    });
    rt.settle();
    let old_watermark = rt.rt.state.runtime.stream_sequence("thread-ending");
    assert_eq!(old_watermark, Some(4));

    steer_gate.open();
    rt.wait_until("steer accepted after old turn completed", |rt| {
        rt.state.active_steers.is_empty()
            && rt
                .state
                .turn_state
                .pending_turn("thread-ending")
                .is_some_and(|pending| pending.prompt == "Steer after completion.")
    });
    rt.wait_until("queued old snapshot applied after acceptance", |rt| {
        transport.snapshot_calls().len() == 1
            && selected_snapshot_status(rt, "thread-ending", "turn-old")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, "");
    let new_watermark = rt
        .rt
        .state
        .runtime
        .stream_sequence("thread-ending")
        .expect("new sequence base");
    assert!(
        new_watermark >= 1u64 << 32 && new_watermark > old_watermark.unwrap(),
        "accepted steer must install a fresh sequence above {old_watermark:?}, got {new_watermark}"
    );
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, old_answer), 1, "{text}");
    assert!(text.contains("You: Steer after completion."), "{text}");
    assert!(text.contains("Turn running…"), "{text}");
    assert!(!text.contains("Old partial"), "{text}");

    let new_answer = "New continuation after completion.";
    let both = snapshot_of(
        summary,
        vec![
            turn_record(
                &thread("thread-ending", "Accepted steer after end", None),
                "turn-old",
                None,
                "Initial prompt",
                old_answer,
                TurnStatus::Completed,
            ),
            turn_record(
                &thread("thread-ending", "Accepted steer after end", None),
                "turn-new",
                Some("turn-old"),
                "Steer after completion.",
                new_answer,
                TurnStatus::Completed,
            ),
        ],
        vec!["turn-old".to_owned(), "turn-new".to_owned()],
    );
    transport.push_snapshot(Ok(both));
    send_events(
        &new_tx,
        &[
            ev_started("thread-ending", "turn-new"),
            ev_item_started("thread-ending", "turn-new", "itm-new", "agentMessage"),
            ev_delta("thread-ending", "turn-new", "itm-new", new_answer),
            ev_completed("thread-ending", "turn-new"),
        ],
    );
    drop(new_tx);
    rt.wait_until("new turn after completion reconciled", |rt| {
        transport.snapshot_calls().len() == 2
            && rt.state.turn_state.turn("thread-ending").is_none()
            && selected_snapshot_status(rt, "thread-ending", "turn-new")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, old_answer), 1, "{text}");
    assert_eq!(occurrences(&text, new_answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "You: Steer after completion."),
        1,
        "{text}"
    );
    assert_eq!(transport.snapshot_calls().len(), 2);
}

fn loopback_snapshot_json(status: &str, completed_at: &str, answer: &str) -> String {
    format!(
        r#"{{"thread":{{"id":"thread-http","userId":"local","projectId":null,"title":"Loopback steer","memoryMode":"full","activeLeafTurnId":"turn-http","createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:00.000Z"}},"turns":[{{"id":"turn-http","threadId":"thread-http","parentTurnId":null,"clientMessageId":"client-turn-http","userText":"Initial loopback prompt","status":"{status}","route":null,"modelId":"{MODEL_ID}","usage":null,"error":null,"createdAt":"2026-12-16T10:00:00.000Z","completedAt":{completed_at},"items":[{{"id":"item-turn-http-user","turnId":"turn-http","seq":1,"role":"bubble","kind":"userMessage","content":{{"text":"Initial loopback prompt"}},"createdAt":"2026-12-16T10:00:00.000Z"}},{{"id":"item-turn-http-answer","turnId":"turn-http","seq":2,"role":"bubble","kind":"agentMessage","content":{{"text":"{answer}"}},"createdAt":"2026-12-16T10:00:01.000Z"}}],"sources":[],"memoryCitations":[],"attachments":[]}}],"activePathTurnIds":["turn-http"]}}"#
    )
}

#[test]
fn steer_and_interrupt_loopback_http_send_expected_turn_id_and_turn_id_bodies() {
    let thread_json = thread("thread-http", "Loopback steer", Some("turn-http"));

    let continue_gate = Gate::new();
    let finish_gate = Gate::new();
    let continue_gate_handler = continue_gate.clone();
    let finish_gate_handler = finish_gate.clone();
    let initial_events = sse_bytes(&[
        ev_started("thread-http", "turn-http"),
        ev_item_started("thread-http", "turn-http", "itm-http", "agentMessage"),
        ev_delta("thread-http", "turn-http", "itm-http", "Old partial"),
    ]);
    let more_events = sse_bytes(&[ev_delta(
        "thread-http",
        "turn-http",
        "itm-http",
        " and more old output",
    )]);
    let completion_events = sse_bytes(&[ev_completed("thread-http", "turn-http")]);
    let server = TestServer::start_with(vec![
        // 0: initial POST /turns streaming response held open across steer/interrupt requests
        TestResponse::streaming(200, "text/event-stream", move |mut writer| {
            let _ = writer.write_chunk(&initial_events);
            continue_gate_handler.wait();
            let _ = writer.write_chunk(&more_events);
            finish_gate_handler.wait();
            let _ = writer.write_chunk(&completion_events);
            let _ = writer.finish();
        }),
        // 1: targeted interrupt returns interrupted:false
        TestResponse::Canned(CannedResponse::json(200, r#"{"interrupted":false}"#)),
        // 2: false interrupt reconciliation snapshot still reports the turn running
        TestResponse::Canned(CannedResponse::json(
            200,
            loopback_snapshot_json("running", "null", "Old partial"),
        )),
        // 3: steer conflict 409
        TestResponse::Canned(CannedResponse::json(
            409,
            r#"{"error":"SteerConflictError","message":"Steer expected turn does not match active turn"}"#,
        )),
        // 4: completion refresh after old stream finishes
        TestResponse::Canned(CannedResponse::json(
            200,
            loopback_snapshot_json(
                "completed",
                "\"2026-12-16T10:00:05.000Z\"",
                "Loopback old partial and more old output",
            ),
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
    state.threads = Some(vec![thread_json.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = Some("thread-http".to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(empty_snapshot(thread_json));
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;

    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Initial loopback prompt");
    rt.plain_enter();
    rt.wait_until("loopback initial partial visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-http")
            .and_then(|live| live.item("itm-http"))
            .is_some_and(|item| item.text == "Old partial")
    });
    rt.settle();
    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));

    // Targeted stop forwards {"turnId":"..."} and a false result reconciles via snapshot.
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("loopback interrupt and reconciliation snapshot", |rt| {
        rt.state.pending_interrupts.is_empty()
            && rt.state.pending_snapshot_refreshes.is_empty()
            && server.request_count() >= 3
    });
    rt.pump_frames(4);
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn("thread-http")
            .map(|live| live.status),
        Some(TurnStatus::Running)
    );
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());

    rt.focus_composer();
    rt.type_text("Focus on Windows.");
    rt.plain_enter();
    rt.wait_until("loopback steer conflict", |rt| {
        rt.state.send_error.is_some() && server.request_count() >= 4
    });
    rt.settle();
    assert!(
        rt.state_error_contains("409"),
        "{:?}",
        rt.rt.state.send_error
    );
    assert_eq!(rt.rt.state.draft.text, "Focus on Windows.");
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-http"), Some(3));

    // The original loopback SSE connection is still alive after the 409 and streams more output.
    continue_gate.open();
    rt.wait_until("old loopback output after 409", |rt| {
        rt.state
            .turn_state
            .turn("thread-http")
            .and_then(|live| live.item("itm-http"))
            .is_some_and(|item| item.text.contains("and more old output"))
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Focus on Windows."), 1, "{text}");
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-http"), Some(4));

    finish_gate.open();
    rt.wait_until("loopback old turn reconciled", |rt| {
        rt.state.turn_state.turn("thread-http").is_none()
            && selected_snapshot_status(rt, "thread-http", "turn-http")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(
        occurrences(&text, "Loopback old partial and more old output"),
        1,
        "{text}"
    );
    assert!(
        rt.state_error_contains("409"),
        "the unresolved steer conflict remains visible: {:?}",
        rt.rt.state.send_error
    );
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));

    let requests = server.requests();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thread-http/turns");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/threads/thread-http/interrupt");
    assert_eq!(requests[1].body_text(), r#"{"turnId":"turn-http"}"#);
    assert_eq!(requests[2].method, "GET");
    assert_eq!(requests[2].target, "/api/threads/thread-http");
    assert_eq!(requests[3].method, "POST");
    assert_eq!(requests[3].target, "/api/threads/thread-http/steer");
    let body = requests[3].body_text();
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
            r#"{{"expectedTurnId":"turn-http","input":"Focus on Windows.","clientMessageId":"{client_id}","modelId":"{MODEL_ID}"}}"#
        )
    );
    assert_eq!(requests[4].method, "GET");
    assert_eq!(requests[4].target, "/api/threads/thread-http");
}

#[test]
fn steer_scene_is_registered_isolated_and_renders_stop_and_steer_controls() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "steer"),
        "steer scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "steer"),
        "steer scene must be registered in scenes::SCENES"
    );

    let make_state = |transport: Arc<CountingTransport>| {
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport, clock);
        let mut state = AppState::with_runtime(runtime);
        state.runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let math = state.math.clone();
        scenes::steer(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        let live = state
            .turn_state
            .turn("thread-steer")
            .expect("steer scene live turn");
        assert_eq!(live.turn_id, "turn-steer-live");
        assert_eq!(live.status, TurnStatus::Running);
        assert!(!live.final_status_applied());
        assert_eq!(
            live.user_text,
            "Use bun:sqlite and focus the comparison on Windows."
        );
        assert_eq!(
            state
                .selected_snapshot
                .as_ref()
                .map(|snapshot| snapshot.turns.len()),
            Some(1)
        );
        assert!(state.steer_target().is_some());
        state
    };

    let transport_for_baseline = Arc::new(CountingTransport::default());
    let baseline = render_with_on_ready(make_state(transport_for_baseline.clone())).a11y_json();
    assert_eq!(transport_for_baseline.total_calls(), 0);
    assert_eq!(
        render_with_on_ready(make_state(Arc::new(CountingTransport::default()))).a11y_json(),
        baseline,
        "steer scene must be deterministic across runs"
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
        assert_eq!(transport.total_calls(), 0, "steer scene must stay offline");
        assert!(
            rt.overflow_warnings().is_empty(),
            "steer scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Steer and stop review",
            "Compare SQLite and Postgres for a local-first desktop app.",
            "SQLite keeps local setup simple, while Postgres offers richer concurrency.",
            "Use bun:sqlite and focus the comparison on Windows.",
            "With bun:sqlite, the comparison now focuses on Windows backup and WAL behavior.",
            "Turn running…",
            "Anvil is responding. Type to steer it, or stop and edit your message.",
        ] {
            assert!(
                text.contains(expected),
                "steer scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        let stop = find_by_key(&rt, COMPOSER_STOP_KEY);
        assert_eq!(stop.label.as_deref(), Some("Stop generating"));
        assert!(stop.focusable && !stop.disabled);
        let send = find_by_key(&rt, COMPOSER_SEND_KEY);
        assert_eq!(send.label.as_deref(), Some("Send steering input"));
        assert!(send.focusable && !send.disabled);
        assert!(text.lines().any(|line| line == "Stop"), "{text}");
        assert!(text.lines().any(|line| line == "Steer"), "{text}");
        assert_eq!(
            find_by_key(&rt, COMPOSER_NOTE_KEY).text.as_deref(),
            Some("Anvil is responding. Type to steer it, or stop and edit your message.")
        );
        let textbox = rt
            .find_by_role("textbox", "Message composer")
            .expect("steer composer textbox");
        assert_eq!(
            textbox.text.as_deref(),
            Some("Mention WAL mode and backup safety.")
        );
        let live_row = find_by_key(&rt, "thread-row-thread-steer");
        assert!(
            live_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Running")
        );
        assert!(has_key(&rt, "timeline-turn-turn-steer-live"));
        assert!(has_key(&rt, "timeline-item-itm-steer-answer"));
        assert!(!text.contains("Mention WAL mode and backup safety.\nTurn running"));
        assert_eq!(
            occurrences(
                &text,
                "With bun:sqlite, the comparison now focuses on Windows backup and WAL behavior."
            ),
            1
        );
    }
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

    fn open_steer(
        &self,
        _thread_id: &str,
        _request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.bump("open_steer")?;
        unreachable!()
    }

    fn interrupt_turn(
        &self,
        _thread_id: &str,
        _request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.bump("interrupt_turn")?;
        unreachable!()
    }
}

#[test]
fn turn_finishing_during_pending_steer_blocks_duplicate_send_until_rejection() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-steer", "Pending steer finish", None);
    let (old_tx, old_rx) = stream_channel();
    let steer_gate = Gate::new();
    transport.push_open(Ok(old_rx));
    transport.push_steer_gated(steer_gate.clone(), Err("steer refused (409)"));
    let old_answer = "Initial partial answer before finish.";
    transport.push_snapshot(Ok(completed_snapshot(
        summary.clone(),
        "turn-old",
        "Initial question",
        old_answer,
    )));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-steer"),
        Some(empty_snapshot(summary.clone())),
        vec![summary.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-steer",
        "turn-old",
        "itm-old",
        "Initial question",
        "Initial partial answer ",
        &old_tx,
    );
    rt.focus_composer();
    rt.type_text("Pending steer while turn ends");
    rt.plain_enter();
    rt.wait_until("steer gated before old turn finishes", |rt| {
        transport.steer_calls().len() == 1
            && rt.state.active_steers.len() == 1
            && rt.state.pending_submissions.len() == 1
    });
    let initial_submit_id = rt
        .state
        .last_submit_intent
        .as_ref()
        .map(|intent| intent.submit_id);

    send_events(&old_tx, &[ev_completed("thread-steer", "turn-old")]);
    drop(old_tx);
    rt.wait_until("old turn reconciled while steer is pending", |rt| {
        rt.state.active_steers.len() == 1
            && rt.state.turn_state.turn("thread-steer").is_none()
            && selected_snapshot_status(rt, "thread-steer", "turn-old")
                == Some(TurnStatus::Completed)
    });
    rt.settle();
    assert!(rt.state.turn_state.turn("thread-steer").is_none());
    assert_eq!(rt.state.draft.text, "Pending steer while turn ends");
    assert!(rt.state.submission_busy_for_selected());
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(
        send.disabled && !send.focusable,
        "Send must stay disabled while a steer is pending"
    );
    let open_calls_before = transport.open_calls_len();
    let create_calls_before = transport.create_calls_len();
    rt.plain_enter();
    rt.settle();
    assert_eq!(rt.state.active_steers.len(), 1);
    assert_eq!(rt.state.pending_submissions.len(), 1);
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        initial_submit_id,
        "no duplicate submit intent may be emitted while steer is pending"
    );
    assert_eq!(transport.open_calls_len(), open_calls_before);
    assert_eq!(transport.create_calls_len(), create_calls_before);

    steer_gate.open();
    rt.wait_until("steer rejection handled", |rt| {
        rt.state.active_steers.is_empty()
            && rt
                .state
                .send_error
                .as_deref()
                .is_some_and(|error| error.contains("409"))
    });
    rt.settle();
    assert_eq!(rt.state.draft.text, "Pending steer while turn ends");
    assert!(rt.state.pending_submissions.is_empty());
    assert_eq!(transport.open_calls_len(), open_calls_before);
    assert_eq!(transport.create_calls_len(), create_calls_before);
    assert!(
        all_text(&rt.rt).contains("Send failed:"),
        "{}",
        all_text(&rt.rt)
    );
}

#[test]
fn steering_executes_while_unrelated_snapshot_request_is_gated() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-live", "Steer beside snapshot", None);
    let (old_tx, old_rx) = stream_channel();
    let (new_tx, new_rx) = stream_channel();
    let snapshot_gate = Gate::new();
    transport.push_open(Ok(old_rx));
    transport.push_steer(Ok(new_rx));
    transport.push_snapshot_gated(snapshot_gate.clone(), Ok(empty_snapshot(summary.clone())));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-live"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-live",
        "turn-old",
        "itm-old",
        "Initial question",
        "Initial partial ",
        &old_tx,
    );

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-live"));
    });
    rt.wait_until("snapshot request gated in worker", |rt| {
        transport.snapshot_calls().len() == 1 && rt.state.snapshot_status == LoadState::Loading
    });
    rt.focus_composer();
    rt.type_text("Steer without waiting for snapshot");
    rt.plain_enter();
    rt.wait_until("steer accepted while snapshot stays blocked", |rt| {
        transport.steer_calls().len() == 1
            && rt.state.active_steers.is_empty()
            && rt
                .state
                .turn_state
                .pending_turn("thread-live")
                .is_some_and(|pending| pending.prompt == "Steer without waiting for snapshot")
    });
    assert_eq!(rt.state.snapshot_status, LoadState::Loading);
    assert_eq!(rt.state.active_streams.len(), 1);
    assert!(rt.state.draft.text.is_empty());

    snapshot_gate.open();
    rt.wait_until("delayed snapshot finishes after steer acceptance", |rt| {
        rt.state.snapshot_status == LoadState::Ready && rt.state.pending_requests.is_empty()
    });
    rt.settle();
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-live"));
    drop(old_tx);
    drop(new_tx);
}

#[test]
fn stop_diagnostics_are_scoped_to_origin_thread_turn_across_switches() {
    let transport = Arc::new(ScriptedTransport::new());
    let alpha = thread("thread-a", "Alpha stop failure", None);
    let beta = thread("thread-b", "Beta selected stop", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let interrupt_gate = Gate::new();
    transport.push_interrupt_gated(interrupt_gate.clone(), Err("interrupt service unavailable"));
    transport.push_snapshot(Ok(empty_snapshot(beta.clone())));
    transport.push_snapshot(Ok(empty_snapshot(alpha.clone())));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-a"),
        Some(empty_snapshot(alpha.clone())),
        vec![alpha.clone(), beta.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-a",
        "turn-alpha-stop",
        "itm-alpha-stop",
        "Stop this failing turn.",
        "Partial before failed stop.",
        &tx,
    );
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("stop request in flight", |rt| {
        transport.interrupt_calls().len() == 1 && rt.state.pending_interrupts.len() == 1
    });

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-b"));
    });
    rt.wait_until("beta loaded while stop is in flight", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-b")
            && rt.state.snapshot_status == LoadState::Ready
    });
    interrupt_gate.open();
    rt.wait_until("background stop failure recorded on alpha", |rt| {
        rt.state.pending_interrupts.is_empty()
            && rt
                .state
                .stop_errors
                .contains_key(&format!("{DEFAULT_SERVER_URL}|thread:thread-a"))
    });
    rt.settle();
    assert_eq!(rt.rt.state.stop_error, None);
    let beta_text = all_text(&rt.rt);
    assert!(!beta_text.contains("Stop failed:"), "{beta_text}");

    rt.rt.update(|state, _tx| {
        assert!(state.select_thread("thread-a"));
    });
    rt.wait_until("alpha restored with its own stop diagnostic", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-a")
            && rt.state.snapshot_status == LoadState::Ready
            && rt
                .state
                .stop_error
                .as_deref()
                .is_some_and(|error| error.contains("interrupt service unavailable"))
    });
    rt.settle();
    let alpha_text = all_text(&rt.rt);
    assert!(alpha_text.contains("Stop failed:"), "{alpha_text}");
    assert!(
        alpha_text.contains("interrupt service unavailable"),
        "{alpha_text}"
    );
    assert!(rt.rt.state.turn_state.turn("thread-a").is_some_and(|live| {
        live.turn_id == "turn-alpha-stop" && live.status == TurnStatus::Running
    }));
    drop(tx);
}

#[test]
fn dispatched_steer_intents_are_consumed_and_duplicate_enters_do_not_accumulate() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-steer-intent", "Steer intent retention", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-steer-intent"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-steer-intent",
        "turn-steer-intent",
        "itm-steer-intent",
        "Initial live prompt",
        "Initial live output.",
        &tx,
    );
    rt.rt.update(|state, _tx| {
        state.startup_suppressed = true;
    });
    rt.focus_composer();
    rt.type_text("First queued steer");
    rt.plain_enter();
    assert!(
        rt.rt.state.steer_intents.is_empty(),
        "dispatched steer intents must be consumed even when dispatch is suppressed"
    );
    let first = rt
        .rt
        .state
        .last_steer_intent
        .as_ref()
        .expect("steer intent retained as bounded last record")
        .submit_id;
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    rt.plain_enter();
    assert!(rt.rt.state.steer_intents.is_empty());
    assert_eq!(
        rt.rt
            .state
            .last_steer_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(first),
        "duplicate steering submit while pending must not enqueue another intent"
    );
    assert!(rt.rt.state.active_steers.is_empty());
    drop(tx);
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
fn pre_write_selection_snapshot_cannot_resolve_ambiguous_steering() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-steer-min-order";
    let summary = thread(thread_id, "Steer min order", None);
    let stale = completed_snapshot(
        summary.clone(),
        "turn-old",
        "Old saved prompt",
        "Old saved answer.",
    );
    let authoritative = snapshot_of(
        thread(thread_id, "Reconciled after lost steer", None),
        Vec::new(),
        Vec::new(),
    );
    let (old_tx, old_rx) = stream_channel();
    let selection_gate = Gate::new();
    let reconcile_gate = Gate::new();
    transport.push_open(Ok(old_rx));
    transport.push_steer_lost_response();
    transport.push_snapshot_gated(selection_gate.clone(), Ok(stale.clone()));
    transport.push_snapshot_gated(reconcile_gate.clone(), Ok(authoritative.clone()));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        thread_id,
        "turn-steer-root",
        "itm-steer-root",
        "Initial root prompt",
        "Initial root partial.",
        &old_tx,
    );
    rt.rt.update(|state, _tx| {
        assert!(state.select_thread(thread_id));
    });
    rt.wait_until("pre-write steering selection snapshot gated", |_rt| {
        transport.snapshot_calls().len() == 1
    });

    rt.focus_composer();
    rt.type_text("Lost steer prompt");
    rt.plain_enter();
    let scope = rt.state.draft_key();
    rt.wait_until(
        "ambiguous steering blocks and dispatches reconciliation",
        |rt| {
            rt.state.reconcile_blocked_scopes.contains(&scope)
                && rt.state.pending_reconciliations.len() == 1
                && rt.state.active_steers.is_empty()
                && transport.steer_calls().len() == 1
                && transport.snapshot_calls().len() == 2
        },
    );
    let reconcile_request = *rt
        .state
        .pending_reconciliations
        .keys()
        .next()
        .expect("reconciliation request");

    selection_gate.open();
    rt.wait_until("pre-write steering selection snapshot applied", |rt| {
        rt.state.selected_snapshot.as_ref() == Some(&stale)
    });
    rt.settle();
    assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
    assert!(
        rt.state
            .pending_reconciliations
            .contains_key(&reconcile_request)
    );
    assert!(rt.state.runtime.is_request_active(reconcile_request));

    reconcile_gate.open();
    rt.wait_until("post-steer reconciliation resolves block", |rt| {
        !rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt.state.pending_reconciliations.is_empty()
            && rt.state.selected_snapshot.as_ref() == Some(&authoritative)
    });
    rt.settle();
    assert_eq!(transport.steer_calls().len(), 1);
    assert_eq!(transport.snapshot_calls().len(), 2);
    drop(old_tx);
}

#[test]
fn delayed_reconciliation_stale_snapshot_cannot_erase_intervening_terminal_completion() {
    for include_stale_running_turn in [true, false] {
        let transport = Arc::new(ScriptedTransport::new());
        let thread_id = "thread-stale-reconcile";
        let summary = thread(thread_id, "Stale reconciliation", None);
        let initial = empty_snapshot(summary.clone());
        let stale_snapshot = if include_stale_running_turn {
            snapshot_of(
                thread(thread_id, "Stale running snapshot title", None),
                vec![turn_record(
                    &summary,
                    "turn-root",
                    None,
                    "Initial root prompt",
                    "Partial root answer.",
                    TurnStatus::Running,
                )],
                vec!["turn-root".to_owned()],
            )
        } else {
            snapshot_of(
                thread(thread_id, "Stale missing snapshot title", None),
                Vec::new(),
                Vec::new(),
            )
        };
        let reconcile_gate = Gate::new();
        let refresh_gate = Gate::new();
        let (old_tx, old_rx) = stream_channel();
        transport.push_open(Ok(old_rx));
        transport.push_steer_lost_response();
        transport.push_snapshot_gated(reconcile_gate.clone(), Ok(stale_snapshot.clone()));
        transport.push_snapshot_gated(refresh_gate.clone(), Err("completion refresh failed"));
        let (state, clock) = base_state(
            transport.clone(),
            Some(thread_id),
            Some(initial.clone()),
            vec![summary],
        );
        let mut rt = TestRuntime::new(state, clock);
        start_live_turn(
            &mut rt,
            thread_id,
            "turn-root",
            "itm-root",
            "Initial root prompt",
            "Partial root answer.",
            &old_tx,
        );
        rt.focus_composer();
        rt.type_text("Steer prompt whose response is lost");
        rt.plain_enter();
        let scope = rt.state.draft_key();
        rt.wait_until("ambiguous steer reconciliation snapshot gated", |rt| {
            rt.state.reconcile_blocked_scopes.contains(&scope)
                && rt.state.pending_reconciliations.len() == 1
                && transport.snapshot_calls().len() == 1
        });

        send_events(&old_tx, &[ev_completed(thread_id, "turn-root")]);
        drop(old_tx);
        rt.wait_until(
            "intervening completion terminal and failed refresh dispatched",
            |rt| {
                rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                    live.turn_id == "turn-root"
                        && live.status == TurnStatus::Completed
                        && live.final_status_applied()
                }) && rt.state.pending_snapshot_refreshes.len() == 1
                    && transport.snapshot_calls().len() == 2
            },
        );
        rt.settle();
        assert!(all_text(&rt.rt).contains("Partial root answer."));

        // Older reconciliation captured before completion must neither replace the selected
        // snapshot with running/missing data nor erase the completed live answer.
        reconcile_gate.open();
        rt.wait_until("stale reconciliation reply consumed", |rt| {
            rt.state.pending_reconciliations.is_empty()
        });
        rt.settle();
        assert_eq!(rt.state.selected_snapshot.as_ref(), Some(&initial));
        assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
        assert!(rt.state.turn_state.turn(thread_id).is_some_and(|live| {
            live.turn_id == "turn-root"
                && live.status == TurnStatus::Completed
                && live.final_status_applied()
        }));
        let text = all_text(&rt.rt);
        assert_eq!(occurrences(&text, "Partial root answer."), 1, "{text}");
        assert!(!text.contains("Stale running snapshot title"), "{text}");
        assert!(!text.contains("Stale missing snapshot title"), "{text}");
        assert!(!text.contains("Turn running."), "{text}");

        // The subsequent completion refresh fails, so the completed live answer must remain.
        refresh_gate.open();
        rt.wait_until("failed completion refresh settled", |rt| {
            rt.state.pending_snapshot_refreshes.is_empty()
        });
        rt.settle();
        assert_eq!(rt.state.selected_snapshot.as_ref(), Some(&initial));
        assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
        assert!(rt.state.turn_state.turn(thread_id).is_some_and(|live| {
            live.turn_id == "turn-root"
                && live.status == TurnStatus::Completed
                && live.final_status_applied()
        }));
        let text = all_text(&rt.rt);
        assert_eq!(occurrences(&text, "Partial root answer."), 1, "{text}");
        assert!(!text.contains("Turn running."), "{text}");
        assert!(has_key(&rt.rt, RECONCILE_RETRY_KEY));
    }
}

fn root_stream(transport: Arc<ScriptedTransport>) -> (TestRuntime, Sender<Vec<u8>>) {
    let summary = thread("chat", "Recovery", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let (state, clock) = base_state(
        transport,
        Some("chat"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(&mut rt, "chat", "a", "item", "Original", "Partial", &tx);
    (rt, tx)
}

fn branch(status: TurnStatus) -> ThreadSnapshot {
    let summary = thread("chat", "Recovery", None);
    snapshot_of(
        summary.clone(),
        vec![
            turn_record(
                &summary,
                "a",
                None,
                "Original",
                "Saved root",
                TurnStatus::Interrupted,
            ),
            turn_record(&summary, "b", Some("a"), "Steer", "Saved child", status),
        ],
        vec!["a".into(), "b".into()],
    )
}

#[test]
fn selection_or_completion_refresh_can_find_remote_running_before_recovery_get() {
    for completion in [false, true] {
        let transport = Arc::new(ScriptedTransport::new());
        let delayed = Gate::new();
        transport.push_steer_lost_response();
        transport.push_snapshot_gated(delayed.clone(), Ok(branch(TurnStatus::Completed)));
        transport.push_snapshot(Ok(branch(TurnStatus::Running)));
        transport.push_snapshot(Ok(branch(TurnStatus::Completed)));
        let (mut rt, tx) = root_stream(transport.clone());
        rt.type_text("Steer");
        rt.plain_enter();
        rt.wait_until("first recovery read blocked", |_| {
            transport.snapshot_calls().len() == 1
        });
        if completion {
            send_events(&tx, &[ev_completed("chat", "a")]);
        } else {
            rt.rt.update(|state, _| {
                state.select_thread("chat");
            });
        }
        rt.wait_until("other GET shows active child", |rt| {
            selected_snapshot_status(rt, "chat", "b") == Some(TurnStatus::Running)
        });
        assert!(rt.state.is_reconcile_blocked_for_selected());
        assert!(rt.state.stop_target_for_selected().is_none());
        assert!(rt.state.steer_target().is_none());
        assert!(rt.state.active_streams.is_empty());
        assert!(!rt.state.submit_composer());
        delayed.open();
        rt.wait_until("stale recovery returned", |rt| {
            rt.state.pending_reconciliations.is_empty()
        });
        rt.settle();
        assert!(!find_by_key(&rt.rt, RECONCILE_RETRY_KEY).disabled);
        rt.click_key(RECONCILE_RETRY_KEY);
        rt.wait_until("fresh terminal child", |rt| {
            !rt.state.is_reconcile_blocked_for_selected()
        });
        assert_eq!(
            selected_snapshot_status(&rt.rt, "chat", "b"),
            Some(TurnStatus::Completed)
        );
        assert_eq!(transport.steer_calls().len(), 1);
        assert_eq!(transport.snapshot_calls().len(), 3);
    }
}

#[test]
fn terminal_branch_retires_old_reader_before_its_terminal_event() {
    let transport = Arc::new(ScriptedTransport::new());
    transport.push_steer_lost_response();
    transport.push_snapshot(Ok(branch(TurnStatus::Completed)));
    let (mut rt, tx) = root_stream(transport.clone());
    rt.type_text("Steer");
    rt.plain_enter();
    rt.wait_until("branch arrived before EOF", |rt| {
        selected_snapshot_status(rt, "chat", "b") == Some(TurnStatus::Completed)
    });
    assert!(rt.state.active_streams.is_empty());
    assert!(rt.state.turn_state.turn("chat").is_none());
    assert!(rt.state.stop_target_for_selected().is_none());
    assert!(rt.state.steer_target().is_none());
    assert!(!rt.state.submission_busy_for_selected());
    let _ = tx.send(sse_bytes(&[ev_completed("chat", "a")]));
    drop(tx);
    rt.settle();
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Saved root"), 1);
    assert_eq!(occurrences(&text, "Saved child"), 1);
    assert!(text.find("Saved root") < text.find("Saved child"));
    assert!(!text.contains("Partial"));
    assert_eq!(transport.snapshot_calls().len(), 1);
}

#[test]
fn accepted_steer_supersedes_cached_and_delayed_running_snapshots() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("chat", "Recovery", None);
    let running = snapshot_of(
        summary.clone(),
        vec![turn_record(
            &summary,
            "a",
            None,
            "Original",
            "Partial",
            TurnStatus::Running,
        )],
        vec!["a".into()],
    );
    let delayed = Gate::new();
    transport.push_snapshot(Ok(running.clone()));
    transport.push_snapshot_gated(delayed.clone(), Ok(running));
    let (tx, rx) = stream_channel();
    transport.push_steer(Ok(rx));
    transport.push_steer(Err("second steer"));
    let (mut rt, _old) = root_stream(transport.clone());
    rt.rt.update(|state, _| {
        state.select_thread("chat");
    });
    rt.wait_until("running root cached", |rt| {
        rt.state.authoritative_running_turns.contains_key("chat")
    });
    rt.rt.update(|state, _| {
        state.select_thread("chat");
    });
    rt.wait_until("older snapshot gated", |_| {
        transport.snapshot_calls().len() == 2
    });
    rt.focus_composer();
    rt.type_text("Steer");
    rt.plain_enter();
    rt.wait_until("accepted", |rt| {
        rt.state.turn_state.pending_turn("chat").is_some()
    });
    send_events(&tx, &[ev_started("chat", "b")]);
    rt.wait_until("new reader bound", |rt| rt.state.steer_target().is_some());
    delayed.open();
    rt.wait_until("stale running response consumed", |rt| {
        rt.state.snapshot_status == LoadState::Ready
    });
    assert_eq!(
        rt.state.stop_target_for_selected(),
        Some(("chat".into(), "b".into()))
    );
    assert!(!rt.state.submission_busy_for_selected());
    rt.focus_composer();
    rt.type_text("Again");
    rt.plain_enter();
    rt.wait_until("second steer posted", |_| {
        transport.steer_calls().len() == 2
    });
    assert_eq!(transport.steer_calls()[1].1.expected_turn_id, "b");
}

#[test]
fn reader_acceptance_resolves_running_child_observed_while_steer_is_pending() {
    let transport = Arc::new(ScriptedTransport::new());
    let gate = Gate::new();
    let (tx, rx) = stream_channel();
    transport.push_steer_gated(gate.clone(), Ok(rx));
    transport.push_snapshot(Ok(branch(TurnStatus::Running)));
    let (mut rt, _old) = root_stream(transport.clone());
    rt.type_text("Steer");
    rt.plain_enter();
    rt.wait_until("steer in flight", |_| transport.steer_calls().len() == 1);
    rt.rt.update(|state, _| {
        state.select_thread("chat");
    });
    rt.wait_until("snapshot precedes reader", |rt| {
        selected_snapshot_status(rt, "chat", "b") == Some(TurnStatus::Running)
    });
    assert!(rt.state.is_reconcile_blocked_for_selected());
    gate.open();
    send_events(&tx, &[ev_started("chat", "b")]);
    rt.wait_until("reader bound", |rt| {
        rt.state.steer_target() == Some(("chat".into(), "b".into()))
    });
    assert!(!rt.state.is_reconcile_blocked_for_selected());
    assert!(!rt.state.submission_busy_for_selected());
    assert!(rt.state.send_error.is_none());
}

#[test]
fn saved_steer_prompt_renders_once_on_either_side_of_acceptance() {
    for before in [true, false] {
        let transport = Arc::new(ScriptedTransport::new());
        let gate = Gate::new();
        let (tx, rx) = stream_channel();
        transport.push_steer_gated(gate.clone(), Ok(rx));
        let (mut rt, _old) = root_stream(transport.clone());
        rt.type_text("Steer");
        rt.plain_enter();
        rt.wait_until("steer posted", |_| transport.steer_calls().len() == 1);
        let mut saved = branch(TurnStatus::Running);
        let client_id = transport.steer_calls()[0]
            .1
            .client_message_id
            .clone()
            .unwrap();
        let root_id = transport.state.lock().unwrap().open_calls[0]
            .1
            .client_message_id
            .clone()
            .unwrap();
        assert_ne!(root_id, client_id);
        saved.turns[1].client_message_id = client_id;
        transport.push_snapshot(Ok(saved.clone()));
        if !before {
            gate.open();
            rt.wait_until("accepted", |rt| {
                rt.state.turn_state.pending_turn("chat").is_some()
            });
        }
        rt.rt.update(|state, _| {
            state.select_thread("chat");
        });
        rt.wait_until("child saved", |rt| {
            rt.state.selected_snapshot.as_ref() == Some(&saved)
        });
        if before {
            gate.open();
            rt.wait_until("accepted", |rt| {
                rt.state.turn_state.pending_turn("chat").is_some()
            });
        }
        assert_eq!(occurrences(&all_text(&rt.rt), "You: Steer"), 1);
        assert!(!rt.state.is_reconcile_blocked_for_selected());
        send_events(&tx, &[ev_started("chat", "b")]);
        rt.wait_until("child bound", |rt| {
            rt.state.steer_target() == Some(("chat".into(), "b".into()))
        });
        assert_eq!(occurrences(&all_text(&rt.rt), "You: Steer"), 1);
    }
}

#[test]
fn accepted_steer_finishes_buffered_predecessor_before_disposal() {
    let transport = Arc::new(ScriptedTransport::new());
    let gate = Gate::new();
    let (tx, rx) = stream_channel();
    transport.push_steer_gated(gate.clone(), Ok(rx));
    transport.push_snapshot(Err("refresh unavailable"));
    let (mut rt, old) = root_stream(transport.clone());
    rt.type_text("Steer");
    rt.plain_enter();
    rt.wait_until("steering pending", |_| transport.steer_calls().len() == 1);
    let tail = " buffered".repeat(100);
    send_events(
        &old,
        &[
            ev_delta("chat", "a", "item", &tail),
            ev_completed("chat", "a"),
        ],
    );
    // Pump the inbox without advancing the scheduler's fake clock.
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rt
        .state
        .turn_state
        .turn("chat")
        .unwrap()
        .completion_received()
    {
        assert!(Instant::now() < deadline);
        let time = rt.time;
        rt.rt.frame(time);
        std::thread::yield_now();
    }
    assert!(
        !rt.state
            .turn_state
            .turn("chat")
            .unwrap()
            .final_status_applied()
    );
    gate.open();
    while rt.state.turn_state.pending_turn("chat").is_none() {
        assert!(Instant::now() < deadline);
        let time = rt.time;
        rt.rt.frame(time);
        std::thread::yield_now();
    }
    let archived = &rt.state.unreconciled_terminal_turns["chat"];
    assert_eq!(archived.len(), 1);
    assert!(archived[0].final_status_applied());
    assert_eq!(
        archived[0].item("item").unwrap().text,
        format!("Partial{tail}")
    );
    send_events(&tx, &[ev_started("chat", "b"), ev_completed("chat", "b")]);
    rt.wait_until("child refresh failed", |rt| {
        transport.snapshot_calls().len() == 1 && rt.state.pending_snapshot_refreshes.is_empty()
    });
    assert_eq!(occurrences(&all_text(&rt.rt), &format!("Partial{tail}")), 1);
}

#[test]
fn reconnect_during_steer_ignores_early_snapshot_until_transport_returns() {
    let transport = Arc::new(ScriptedTransport::new());
    let gate = Gate::new();
    let (_tx, rx) = stream_channel();
    transport.push_steer_gated(gate.clone(), Ok(rx));
    transport.push_snapshot(Ok(empty_snapshot(thread("chat", "Early", None))));
    transport.push_snapshot(Ok(branch(TurnStatus::Completed)));
    let (mut rt, _old) = root_stream(transport.clone());
    rt.type_text("Steer");
    rt.plain_enter();
    rt.wait_until("steer executing", |_| transport.steer_calls().len() == 1);
    rt.rt.update(|state, _| {
        state.reconnect(DEFAULT_SERVER_URL).unwrap();
    });
    rt.wait_until("early snapshot installed", |rt| {
        rt.state.snapshot_status == LoadState::Ready
    });
    assert!(rt.state.is_reconcile_blocked_for_selected());
    assert!(!rt.state.submit_composer());
    gate.open();
    rt.wait_until("fresh recovery after steer", |rt| {
        !rt.state.is_reconcile_blocked_for_selected()
    });
    assert_eq!(
        selected_snapshot_status(&rt.rt, "chat", "b"),
        Some(TurnStatus::Completed)
    );
    assert_eq!(transport.steer_calls().len(), 1);
    assert_eq!(transport.snapshot_calls().len(), 2);
}

#[test]
fn lost_steer_running_snapshot_blocks_obsolete_target_until_terminal_retry() {
    let transport = Arc::new(ScriptedTransport::new());
    let thread_id = "thread-lost-steer-running";
    let summary = thread(thread_id, "Lost steer running leaf", None);
    let running_snapshot = snapshot_of(
        summary.clone(),
        vec![
            turn_record(
                &summary,
                "turn-root",
                None,
                "Initial prompt",
                "Root interrupted answer.",
                TurnStatus::Interrupted,
            ),
            turn_record(
                &summary,
                "turn-steered-running",
                Some("turn-root"),
                "Steer prompt",
                "Steered partial while running.",
                TurnStatus::Running,
            ),
        ],
        vec!["turn-root".to_owned(), "turn-steered-running".to_owned()],
    );
    let terminal_snapshot = snapshot_of(
        summary.clone(),
        vec![
            turn_record(
                &summary,
                "turn-root",
                None,
                "Initial prompt",
                "Root interrupted answer.",
                TurnStatus::Interrupted,
            ),
            turn_record(
                &summary,
                "turn-steered-running",
                Some("turn-root"),
                "Steer prompt",
                "Steered completed after retry.",
                TurnStatus::Completed,
            ),
        ],
        vec!["turn-root".to_owned(), "turn-steered-running".to_owned()],
    );
    let (old_tx, old_rx) = stream_channel();
    let running_gate = Gate::new();
    let retry_gate = Gate::new();
    transport.push_open(Ok(old_rx));
    transport.push_steer_lost_response();
    transport.push_snapshot_gated(running_gate.clone(), Ok(running_snapshot.clone()));
    transport.push_snapshot_gated(retry_gate.clone(), Ok(terminal_snapshot.clone()));
    let (state, clock) = base_state(
        transport.clone(),
        Some(thread_id),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        thread_id,
        "turn-root",
        "itm-root",
        "Initial prompt",
        "Root partial before steer.",
        &old_tx,
    );
    rt.focus_composer();
    rt.type_text("Steer prompt");
    rt.plain_enter();
    let scope = rt.state.draft_key();
    rt.wait_until("ambiguous steer dispatches gated running recovery", |rt| {
        rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt.state.pending_reconciliations.len() == 1
            && transport.steer_calls().len() == 1
            && transport.snapshot_calls().len() == 1
    });

    running_gate.open();
    rt.wait_until("running active leaf keeps steer recovery active", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && rt.state.selected_snapshot.as_ref() == Some(&running_snapshot)
            && rt
                .state
                .authoritative_running_turns
                .get(thread_id)
                .map(String::as_str)
                == Some("turn-steered-running")
            && rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt
                .state
                .send_error
                .as_deref()
                .is_some_and(|error| error.contains("still running"))
            && rt.state.active_streams.is_empty()
            && rt.state.turn_state.turn(thread_id).is_none()
    });
    rt.settle();
    assert!(
        rt.state.steer_target().is_none(),
        "no obsolete steer target"
    );
    assert!(rt.state.submission_busy_for_selected());
    assert!(rt.state.is_reconcile_blocked_for_selected());
    let retry = find_by_key(&rt.rt, RECONCILE_RETRY_KEY);
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    assert_eq!(transport.steer_calls().len(), 1);

    rt.click_key(RECONCILE_RETRY_KEY);
    rt.wait_until(
        "manual refresh for steered running leaf dispatched",
        |_rt| transport.snapshot_calls().len() == 2,
    );
    retry_gate.open();
    rt.wait_until("terminal steered snapshot recovers conversation", |rt| {
        rt.state.pending_reconciliations.is_empty()
            && !rt.state.reconcile_blocked_scopes.contains(&scope)
            && rt.state.selected_snapshot.as_ref() == Some(&terminal_snapshot)
            && !rt.state.authoritative_running_turns.contains_key(thread_id)
            && rt.state.send_error.is_none()
    });
    rt.settle();
    assert!(!rt.state.submission_busy_for_selected());
    assert!(!rt.state.is_reconcile_blocked_for_selected());
    assert!(!has_key(&rt.rt, RECONCILE_RETRY_KEY));
    assert_eq!(transport.steer_calls().len(), 1);
    assert_eq!(transport.open_calls_len(), 1);
    assert_eq!(transport.snapshot_calls().len(), 2);
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Root interrupted answer."), 1, "{text}");
    assert_eq!(
        occurrences(&text, "Steered completed after retry."),
        1,
        "{text}"
    );
    assert!(!text.contains("Turn running."), "{text}");
    drop(old_tx);
}

#[test]
fn same_origin_reconnect_preserves_ambiguous_steer_recovery_and_replans_read() {
    for replacement_fails in [false, true] {
        let transport = Arc::new(ScriptedTransport::new());
        let thread_id = "thread-steer-reconnect";
        let summary = thread(thread_id, "Steer reconnect recovery", None);
        let scope = format!("{DEFAULT_SERVER_URL}|thread:{thread_id}");
        let old_snapshot = completed_snapshot(
            summary.clone(),
            "turn-old",
            "Old prompt",
            "Old generation stale answer.",
        );
        let terminal_snapshot = snapshot_of(
            summary.clone(),
            vec![
                turn_record(
                    &summary,
                    "turn-root",
                    None,
                    "Initial prompt",
                    "Root interrupted answer.",
                    TurnStatus::Interrupted,
                ),
                turn_record(
                    &summary,
                    "turn-steered-terminal",
                    Some("turn-root"),
                    "Steer prompt",
                    "Steered recovered answer.",
                    TurnStatus::Completed,
                ),
            ],
            vec!["turn-root".to_owned(), "turn-steered-terminal".to_owned()],
        );
        let (old_tx, old_rx) = stream_channel();
        let old_gate = Gate::new();
        let replacement_gate = Gate::new();
        transport.push_open(Ok(old_rx));
        transport.push_steer_lost_response();
        transport.push_snapshot_gated(old_gate.clone(), Ok(old_snapshot));
        if replacement_fails {
            transport.push_snapshot_gated(
                replacement_gate.clone(),
                Err("steer replacement read failed"),
            );
        } else {
            transport.push_snapshot_gated(replacement_gate.clone(), Ok(terminal_snapshot.clone()));
        }
        let (state, clock) = base_state(
            transport.clone(),
            Some(thread_id),
            Some(empty_snapshot(summary.clone())),
            vec![summary],
        );
        let mut rt = TestRuntime::new(state, clock);
        start_live_turn(
            &mut rt,
            thread_id,
            "turn-root",
            "itm-root",
            "Initial prompt",
            "Root partial before steer.",
            &old_tx,
        );
        rt.focus_composer();
        rt.type_text("Steer prompt");
        rt.plain_enter();
        rt.wait_until("ambiguous steer blocked before reconnect", |rt| {
            rt.state.reconcile_blocked_scopes.contains(&scope)
                && rt.state.pending_reconciliations.len() == 1
                && transport.steer_calls().len() == 1
                && transport.snapshot_calls().len() == 1
        });
        let old_request = *rt
            .state
            .pending_reconciliations
            .keys()
            .next()
            .expect("old steer reconciliation request");
        rt.rt.update(|state, _tx| {
            assert!(state.start_new_chat());
        });
        rt.settle();
        rt.rt.update(|state, _tx| {
            assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
        });
        rt.wait_until(
            "same-origin reconnect preserves steer recovery block",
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
            .expect("steer replacement request");
        assert_ne!(replacement_request, old_request);
        old_gate.open();
        rt.settle();
        assert!(rt.state.reconcile_blocked_scopes.contains(&scope));
        rt.rt.update(|state, _tx| {
            state.set_draft_text("Unrelated after steer reconnect");
            assert!(!state.is_reconcile_blocked_for_selected());
            assert!(!state.submission_busy_for_selected());
        });
        rt.settle();
        replacement_gate.open();
        if replacement_fails {
            rt.wait_until("failed steer replacement keeps recovery protected", |rt| {
                rt.state.pending_reconciliations.is_empty()
                    && rt.state.reconcile_blocked_scopes.contains(&scope)
                    && rt.state.send_errors.get(&scope).is_some_and(|diagnostic| {
                        diagnostic
                            .message
                            .contains("Could not reconcile server state")
                    })
            });
        } else {
            rt.wait_until("successful steer replacement clears recovery block", |rt| {
                rt.state.pending_reconciliations.is_empty()
                    && !rt.state.reconcile_blocked_scopes.contains(&scope)
            });
        }
        rt.settle();
        assert_eq!(
            transport.steer_calls().len(),
            1,
            "steer must not be resubmitted"
        );
        assert_eq!(transport.open_calls_len(), 1);
        assert_eq!(transport.snapshot_calls().len(), 2);
        drop(old_tx);
    }
}

#[test]
fn delayed_old_completion_refresh_does_not_cancel_new_followup_stream_before_first_event() {
    for refresh_fails in [false, true] {
        let transport = Arc::new(ScriptedTransport::new());
        let summary = thread("thread-refresh-race", "Refresh race", None);
        let (old_tx, old_rx) = stream_channel();
        let (new_tx, new_rx) = stream_channel();
        transport.push_open(Ok(old_rx));
        transport.push_open(Ok(new_rx));
        let refresh_gate = Gate::new();
        if refresh_fails {
            transport
                .push_snapshot_gated(refresh_gate.clone(), Err("old completion refresh failed"));
        } else {
            transport.push_snapshot_gated(
                refresh_gate.clone(),
                Ok(completed_snapshot(
                    summary.clone(),
                    "turn-old",
                    "Old prompt",
                    "Old answer.",
                )),
            );
        }
        let final_snapshot = snapshot_of(
            summary.clone(),
            vec![
                turn_record(
                    &summary,
                    "turn-old",
                    None,
                    "Old prompt",
                    "Old answer.",
                    TurnStatus::Completed,
                ),
                turn_record(
                    &summary,
                    "turn-new",
                    Some("turn-old"),
                    "New prompt",
                    "New answer.",
                    TurnStatus::Completed,
                ),
            ],
            vec!["turn-old".to_owned(), "turn-new".to_owned()],
        );
        transport.push_snapshot(Ok(final_snapshot));
        let initial_running_snapshot = snapshot_of(
            summary.clone(),
            vec![turn_record(
                &summary,
                "turn-old",
                None,
                "Old prompt",
                "Old persisted running partial.",
                TurnStatus::Running,
            )],
            vec!["turn-old".to_owned()],
        );
        let (state, clock) = base_state(
            transport.clone(),
            Some("thread-refresh-race"),
            Some(initial_running_snapshot),
            vec![summary],
        );
        let mut rt = TestRuntime::new(state, clock);
        rt.focus_composer();
        rt.type_text("Old prompt");
        rt.plain_enter();
        rt.wait_until("old stream accepted", |rt| {
            rt.state.active_streams.len() == 1
                && rt
                    .state
                    .turn_state
                    .pending_turn("thread-refresh-race")
                    .is_some()
        });
        send_events(
            &old_tx,
            &[
                ev_started("thread-refresh-race", "turn-old"),
                ev_item_started("thread-refresh-race", "turn-old", "itm-old", "agentMessage"),
                ev_delta("thread-refresh-race", "turn-old", "itm-old", "Old answer."),
                ev_completed("thread-refresh-race", "turn-old"),
            ],
        );
        drop(old_tx);
        rt.wait_until("old turn terminal and refresh gated", |rt| {
            rt.state
                .turn_state
                .turn("thread-refresh-race")
                .is_some_and(|live| live.final_status_applied())
                && rt.state.active_streams.is_empty()
                && rt.state.pending_snapshot_refreshes.len() == 1
                && transport.snapshot_calls().len() == 1
        });
        rt.settle();

        rt.focus_composer();
        rt.type_text("New prompt");
        rt.plain_enter();
        rt.wait_until("new follow-up accepted before old refresh replies", |rt| {
            rt.state.active_streams.len() == 1
                && rt
                    .state
                    .turn_state
                    .pending_turn("thread-refresh-race")
                    .is_some_and(|pending| pending.prompt == "New prompt")
        });
        let new_stream_id = *rt
            .rt
            .state
            .active_streams
            .keys()
            .next()
            .expect("new stream binding");

        // Bind the new turn and show its partial answer before the old completion snapshot is
        // released. The prior unreconciled terminal answer must remain in the transcript.
        send_events(
            &new_tx,
            &[
                ev_started("thread-refresh-race", "turn-new"),
                ev_item_started("thread-refresh-race", "turn-new", "itm-new", "agentMessage"),
                ev_delta(
                    "thread-refresh-race",
                    "turn-new",
                    "itm-new",
                    "New partial answer.",
                ),
            ],
        );
        rt.wait_until("new follow-up partial visible before old refresh", |rt| {
            rt.state
                .turn_state
                .turn("thread-refresh-race")
                .and_then(|live| live.item("itm-new"))
                .is_some_and(|item| item.text == "New partial answer.")
                && rt.state.active_streams.contains_key(&new_stream_id)
        });
        rt.settle();
        let streaming_text = all_text(&rt.rt);
        assert_eq!(
            occurrences(&streaming_text, "Old prompt"),
            1,
            "{streaming_text}"
        );
        assert_eq!(
            occurrences(&streaming_text, "New prompt"),
            1,
            "{streaming_text}"
        );
        assert_eq!(
            occurrences(&streaming_text, "Old answer."),
            1,
            "{streaming_text}"
        );
        assert!(
            !streaming_text.contains("Old persisted running partial."),
            "{streaming_text}"
        );
        assert_eq!(
            occurrences(&streaming_text, "New partial answer."),
            1,
            "{streaming_text}"
        );

        refresh_gate.open();
        rt.wait_until("old refresh settles without cancelling new reader", |rt| {
            rt.state.pending_snapshot_refreshes.is_empty()
                && rt.state.active_streams.contains_key(&new_stream_id)
        });
        rt.settle();
        let after_refresh_text = all_text(&rt.rt);
        assert_eq!(
            occurrences(&after_refresh_text, "Old prompt"),
            1,
            "{after_refresh_text}"
        );
        assert_eq!(
            occurrences(&after_refresh_text, "New prompt"),
            1,
            "{after_refresh_text}"
        );
        assert_eq!(
            occurrences(&after_refresh_text, "Old answer."),
            1,
            "{after_refresh_text}"
        );
        assert!(
            !after_refresh_text.contains("Old persisted running partial."),
            "{after_refresh_text}"
        );
        assert_eq!(
            occurrences(&after_refresh_text, "New partial answer."),
            1,
            "{after_refresh_text}"
        );
        for _ in 0..2 {
            rt.settle();
        }
        let still_streaming_text = all_text(&rt.rt);
        assert_eq!(
            occurrences(&still_streaming_text, "Old answer."),
            1,
            "previous completed answer must stay visible while follow-up streams: {still_streaming_text}"
        );

        send_events(&new_tx, &[ev_completed("thread-refresh-race", "turn-new")]);
        drop(new_tx);
        rt.wait_until("new follow-up completes and reconciles", |rt| {
            rt.state.pending_snapshot_refreshes.is_empty()
                && rt.state.turn_state.turn("thread-refresh-race").is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot
                        .turns
                        .iter()
                        .any(|turn| turn.id == "turn-new" && turn.status == TurnStatus::Completed)
                })
        });
        rt.settle();
        let text = all_text(&rt.rt);
        assert_eq!(occurrences(&text, "Old prompt"), 1, "{text}");
        assert_eq!(occurrences(&text, "New prompt"), 1, "{text}");
        assert_eq!(occurrences(&text, "Old answer."), 1, "{text}");
        assert_eq!(occurrences(&text, "New answer."), 1, "{text}");
        assert!(!text.contains("Old persisted running partial."), "{text}");
    }
}

#[test]
fn delayed_old_completion_refresh_does_not_cancel_accepted_steer_stream_before_first_event() {
    for refresh_fails in [false, true] {
        let transport = Arc::new(ScriptedTransport::new());
        let summary = thread("thread-steer-refresh-race", "Steer refresh race", None);
        let (old_tx, old_rx) = stream_channel();
        let (new_tx, new_rx) = stream_channel();
        transport.push_open(Ok(old_rx));
        let steer_gate = Gate::new();
        transport.push_steer_gated(steer_gate.clone(), Ok(new_rx));
        let refresh_gate = Gate::new();
        if refresh_fails {
            transport
                .push_snapshot_gated(refresh_gate.clone(), Err("old completion refresh failed"));
        } else {
            transport.push_snapshot_gated(
                refresh_gate.clone(),
                Ok(completed_snapshot(
                    summary.clone(),
                    "turn-old",
                    "Initial prompt",
                    "Old completed answer.",
                )),
            );
        }
        let final_snapshot = snapshot_of(
            summary.clone(),
            vec![
                turn_record(
                    &summary,
                    "turn-old",
                    None,
                    "Initial prompt",
                    "Old completed answer.",
                    TurnStatus::Completed,
                ),
                turn_record(
                    &summary,
                    "turn-steered",
                    Some("turn-old"),
                    "Steer prompt",
                    "Steered final answer.",
                    TurnStatus::Completed,
                ),
            ],
            vec!["turn-old".to_owned(), "turn-steered".to_owned()],
        );
        transport.push_snapshot(Ok(final_snapshot));
        let (state, clock) = base_state(
            transport.clone(),
            Some("thread-steer-refresh-race"),
            Some(empty_snapshot(summary.clone())),
            vec![summary],
        );
        let mut rt = TestRuntime::new(state, clock);
        start_live_turn(
            &mut rt,
            "thread-steer-refresh-race",
            "turn-old",
            "itm-old",
            "Initial prompt",
            "Old completed answer.",
            &old_tx,
        );
        rt.focus_composer();
        rt.type_text("Steer prompt");
        rt.plain_enter();
        rt.wait_until("gated steer open pending", |rt| {
            transport.steer_calls().len() == 1 && rt.state.active_steers.len() == 1
        });
        send_events(
            &old_tx,
            &[ev_completed("thread-steer-refresh-race", "turn-old")],
        );
        drop(old_tx);
        rt.wait_until("old completion refresh gated", |rt| {
            rt.state
                .turn_state
                .turn("thread-steer-refresh-race")
                .is_some_and(|live| live.final_status_applied())
                && rt.state.pending_snapshot_refreshes.len() == 1
                && transport.snapshot_calls().len() == 1
        });
        rt.settle();

        steer_gate.open();
        rt.wait_until("steer accepted before old refresh replies", |rt| {
            rt.state.active_steers.is_empty()
                && rt.state.active_streams.len() == 1
                && rt
                    .state
                    .turn_state
                    .pending_turn("thread-steer-refresh-race")
                    .is_some_and(|pending| pending.prompt == "Steer prompt")
        });
        let new_stream_id = *rt
            .rt
            .state
            .active_streams
            .keys()
            .next()
            .expect("new steer stream binding");

        // Deliver the new steer turn's first packet and partial answer before letting the old
        // completion refresh reply. The accepted steer must retain the completed predecessor.
        send_events(
            &new_tx,
            &[
                ev_started("thread-steer-refresh-race", "turn-steered"),
                ev_item_started(
                    "thread-steer-refresh-race",
                    "turn-steered",
                    "itm-steered",
                    "agentMessage",
                ),
                ev_delta(
                    "thread-steer-refresh-race",
                    "turn-steered",
                    "itm-steered",
                    "Steered partial answer.",
                ),
            ],
        );
        rt.wait_until("steered partial visible before old refresh", |rt| {
            rt.state
                .turn_state
                .turn("thread-steer-refresh-race")
                .and_then(|live| live.item("itm-steered"))
                .is_some_and(|item| item.text == "Steered partial answer.")
                && rt.state.active_streams.contains_key(&new_stream_id)
        });
        rt.settle();
        let streaming_text = all_text(&rt.rt);
        assert_eq!(
            occurrences(&streaming_text, "Old completed answer."),
            1,
            "{streaming_text}"
        );
        assert_eq!(
            occurrences(&streaming_text, "You: Initial prompt"),
            1,
            "{streaming_text}"
        );
        assert_eq!(
            occurrences(&streaming_text, "You: Steer prompt"),
            1,
            "{streaming_text}"
        );
        assert_eq!(
            occurrences(&streaming_text, "Steered partial answer."),
            1,
            "{streaming_text}"
        );

        refresh_gate.open();
        rt.wait_until(
            "old refresh settles without cancelling accepted steer reader",
            |rt| {
                rt.state.pending_snapshot_refreshes.is_empty()
                    && rt.state.active_streams.contains_key(&new_stream_id)
            },
        );
        rt.settle();
        let after_refresh_text = all_text(&rt.rt);
        assert_eq!(
            occurrences(&after_refresh_text, "Old completed answer."),
            1,
            "{after_refresh_text}"
        );
        assert_eq!(
            occurrences(&after_refresh_text, "Steered partial answer."),
            1,
            "{after_refresh_text}"
        );
        for _ in 0..2 {
            rt.settle();
        }
        assert_eq!(
            occurrences(&all_text(&rt.rt), "Old completed answer."),
            1,
            "accepted steer must keep completed predecessor visible"
        );

        send_events(
            &new_tx,
            &[ev_completed("thread-steer-refresh-race", "turn-steered")],
        );
        drop(new_tx);
        rt.wait_until("accepted steer reader completes and reconciles", |rt| {
            rt.state.pending_snapshot_refreshes.is_empty()
                && rt
                    .state
                    .turn_state
                    .turn("thread-steer-refresh-race")
                    .is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.turns.iter().any(|turn| {
                        turn.id == "turn-steered" && turn.status == TurnStatus::Completed
                    })
                })
        });
        rt.settle();
        let text = all_text(&rt.rt);
        assert_eq!(occurrences(&text, "Old completed answer."), 1, "{text}");
        assert_eq!(occurrences(&text, "Steered final answer."), 1, "{text}");
        assert_eq!(occurrences(&text, "You: Initial prompt"), 1, "{text}");
        assert_eq!(occurrences(&text, "You: Steer prompt"), 1, "{text}");
    }
}
