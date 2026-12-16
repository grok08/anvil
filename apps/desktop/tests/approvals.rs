mod support;

use std::collections::VecDeque;
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, InterruptTurnRequest, ModelCatalog, ResolveToolApprovalRequest,
    StartTurnRequest, SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnItemContent,
    TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, ToolApprovalDecision, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::answer::{approval_action_key, approval_card_key};
use anvil_desktop::views::composer::COMPOSER_STOP_KEY;
use anvil_desktop::views::sidebar::LocalDate;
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

fn empty_snapshot(summary: ThreadSummary) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: summary,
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
    prompt: &str,
    answer: &str,
    status: TurnStatus,
) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: summary.id.clone(),
        parent_turn_id: None,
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
    summary: &ThreadSummary,
    turn_id: &str,
    prompt: &str,
    answer: &str,
    status: TurnStatus,
) -> ThreadSnapshot {
    let mut summary = summary.clone();
    if status != TurnStatus::Running {
        summary.active_leaf_turn_id = Some(turn_id.to_owned());
    }
    let turn = turn_record(&summary, turn_id, prompt, answer, status);
    ThreadSnapshot {
        thread: summary,
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id.to_owned()],
    }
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
}

struct ApprovalStep {
    gate: Option<Gate>,
    result: Result<bool, &'static str>,
}

struct InterruptStep {
    gate: Option<Gate>,
    result: Result<bool, &'static str>,
}

struct SnapshotStep {
    result: Result<ThreadSnapshot, &'static str>,
}

#[derive(Default)]
struct ScriptedState {
    open_calls: Vec<(String, StartTurnRequest)>,
    approval_calls: Vec<(String, String, ResolveToolApprovalRequest)>,
    interrupt_calls: Vec<(String, InterruptTurnRequest)>,
    snapshot_calls: Vec<String>,
    open_steps: VecDeque<OpenStep>,
    approval_steps: VecDeque<ApprovalStep>,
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
            .field("approval_calls", &state.approval_calls.len())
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
            .push_back(OpenStep { gate: None, result });
    }

    fn push_approval(&self, result: Result<bool, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .approval_steps
            .push_back(ApprovalStep { gate: None, result });
    }

    fn push_approval_gated(&self, gate: Gate, result: Result<bool, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .approval_steps
            .push_back(ApprovalStep {
                gate: Some(gate),
                result,
            });
    }

    fn push_interrupt(&self, result: Result<bool, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .interrupt_steps
            .push_back(InterruptStep { gate: None, result });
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
            .push_back(SnapshotStep { result });
    }

    fn approval_calls(&self) -> Vec<(String, String, ResolveToolApprovalRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .approval_calls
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
}

fn scripted_error(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl Transport for ScriptedTransport {
    fn health(&self) -> Result<Health, ClientError> {
        Err(scripted_error("health", "unexpected health call"))
    }

    fn create_thread(&self, _request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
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
        step.result
            .map(|receiver| TurnStream::new(ChannelReader::new(receiver)))
            .map_err(|reason| scripted_error("open_turn", reason))
    }

    fn open_steer(
        &self,
        _thread_id: &str,
        _request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        Err(scripted_error("open_steer", "no scripted steer step"))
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

    fn resolve_tool_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.approval_calls.push((
                thread_id.to_owned(),
                approval_id.to_owned(),
                request.clone(),
            ));
            state.approval_steps.pop_front().ok_or_else(|| {
                scripted_error("resolve_tool_approval", "no scripted approval step")
            })?
        };
        if let Some(gate) = step.gate {
            gate.wait();
        }
        step.result.map_err(|reason| {
            if reason.contains("returned HTTP 404") {
                ClientError::Http(anvil_client::HttpError {
                    method: "POST",
                    path: "/api/threads/thread-expire/approvals/apr_expired".to_owned(),
                    status: 404,
                    error: None,
                    message: None,
                    body: String::new(),
                    body_truncated: false,
                })
            } else {
                scripted_error("resolve_tool_approval", reason)
            }
        })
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

fn json_escape(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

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
        r#"{{"type":"item/agentMessage/delta","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","delta":"{}"}}"#,
        json_escape(delta)
    )
}

#[allow(clippy::too_many_arguments)]
fn ev_approval_required(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    approval_id: &str,
    server: &str,
    tool_name: &str,
    args_preview: &str,
    reason: &str,
) -> String {
    format!(
        r#"{{"type":"tool/approvalRequired","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","approvalId":"{approval_id}","server":"{}","toolName":"{}","argsPreview":"{}","reason":"{}"}}"#,
        json_escape(server),
        json_escape(tool_name),
        json_escape(args_preview),
        json_escape(reason)
    )
}

fn ev_approval_resolved(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    approval_id: &str,
    decision: &str,
) -> String {
    format!(
        r#"{{"type":"tool/approvalResolved","threadId":"{thread_id}","turnId":"{turn_id}","itemId":"{item_id}","approvalId":"{approval_id}","decision":"{decision}"}}"#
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
                let live = self
                    .rt
                    .state
                    .selected_thread_id
                    .as_deref()
                    .and_then(|thread_id| self.rt.state.turn_state.turn(thread_id));
                panic!(
                    "timed out waiting for {label}; selected={:?} approval_requests={} pending_decisions={:?} live_pending={:?} live_resolving={:?} live_errors={:?} awaiting={:?} send_error={:?}",
                    self.rt.state.selected_thread_id,
                    self.rt.state.pending_approval_decisions.len(),
                    self.rt
                        .state
                        .pending_approval_decisions
                        .values()
                        .map(|target| (
                            target.thread_id.clone(),
                            target.approval_id.clone(),
                            target.decision
                        ))
                        .collect::<Vec<_>>(),
                    live.map(|turn| turn
                        .pending_approvals
                        .iter()
                        .map(|a| a.approval_id.clone())
                        .collect::<Vec<_>>()),
                    live.map(|turn| turn.resolving_approvals.iter().cloned().collect::<Vec<_>>()),
                    live.map(|turn| turn.approval_errors.keys().cloned().collect::<Vec<_>>()),
                    self.rt.state.awaiting_approval_thread_ids,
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
        self.click_key("timeline-composer-input");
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
fn approval_card_shows_details_literal_preview_and_rail_waiting() {
    let transport = Arc::new(ScriptedTransport::new());
    let alpha = thread("thread-alpha", "Approval review", None);
    let beta = thread("thread-beta", "Other conversation", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-alpha"),
        Some(empty_snapshot(alpha.clone())),
        vec![alpha, beta],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-alpha",
        "turn-alpha",
        "itm-answer",
        "Update notes.md with the checklist.",
        "I need permission before writing.",
        &tx,
    );

    let preview = "{\"path\":\"notes.md\",\"note\":\"<draft> & \\\"quoted\\\"\\nline2\"}";
    let reason = "Writes outside the workspace";
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-alpha",
            "turn-alpha",
            "itm-tool",
            "apr_one",
            "filesystem",
            "write_file",
            preview,
            reason,
        )],
    );
    rt.wait_until("approval pending", |rt| {
        rt.state
            .turn_state
            .turn("thread-alpha")
            .is_some_and(|live| live.has_pending_approval("apr_one"))
    });
    rt.settle();

    let card = find_by_key(&rt.rt, &approval_card_key("apr_one"));
    assert_eq!(card.role, "region");
    assert_eq!(
        card.label.as_deref(),
        Some("Tool approval required for filesystem write_file")
    );
    assert_eq!(
        find_by_key(&rt.rt, "timeline-approval-server-apr_one")
            .text
            .as_deref(),
        Some("filesystem")
    );
    assert_eq!(
        find_by_key(&rt.rt, "timeline-approval-tool-apr_one")
            .text
            .as_deref(),
        Some("write_file")
    );
    assert_eq!(
        find_by_key(&rt.rt, "timeline-approval-reason-apr_one")
            .text
            .as_deref(),
        Some(reason)
    );
    assert_eq!(
        find_by_key(&rt.rt, "timeline-approval-args-apr_one")
            .text
            .as_deref(),
        Some(preview),
        "argument preview must be displayed literally, not parsed as markup"
    );

    for (decision, label) in [
        (ToolApprovalDecision::Approve, "Approve"),
        (
            ToolApprovalDecision::AlwaysAllowSession,
            "Always allow in thread",
        ),
        (ToolApprovalDecision::Deny, "Deny"),
    ] {
        let button = find_by_key(&rt.rt, &approval_action_key("apr_one", decision));
        assert_eq!(button.role, "button");
        assert_eq!(button.label.as_deref(), Some(label));
        assert!(button.focusable && !button.disabled, "{decision:?}");
    }

    let row = find_by_key(&rt.rt, "thread-row-thread-alpha");
    let label = row.label.as_deref().unwrap_or_default();
    assert!(label.contains("Selected"), "{label}");
    assert!(label.contains("Running"), "{label}");
    assert!(label.contains("Awaiting approval"), "{label}");
    let beta_row = find_by_key(&rt.rt, "thread-row-thread-beta");
    assert!(
        !beta_row
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Awaiting approval")
    );
    assert!(
        rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-alpha")
    );

    // Duplicate approvalRequired for the same ID keeps the first entry and stays single-card.
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-alpha",
            "turn-alpha",
            "itm-tool",
            "apr_one",
            "other",
            "duplicate_tool",
            "{}",
            "Duplicate must be ignored",
        )],
    );
    rt.pump_frames(4);
    let live = rt.rt.state.turn_state.turn("thread-alpha").unwrap();
    assert_eq!(live.pending_approvals.len(), 1);
    assert_eq!(live.pending_approvals[0].server, "filesystem");
    assert_eq!(live.pending_approvals[0].tool_name, "write_file");
    assert_eq!(
        occurrences(&all_text(&rt.rt), &approval_card_key("apr_one")),
        0,
        "keys are structural, not visible text"
    );
    let text = all_text(&rt.rt);
    assert!(!text.contains("Duplicate must be ignored"), "{text}");
    assert_eq!(
        occurrences(&text, "Writes outside the workspace"),
        1,
        "{text}"
    );
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
    drop(tx);
}

#[test]
fn loopback_http_forwards_all_three_decisions_and_keeps_reader_open() {
    let summary = thread("thread-http", "Loopback approval", None);
    let initial_events = sse_bytes(&[
        ev_started("thread-http", "turn-http"),
        ev_item_started(
            "thread-http",
            "turn-http",
            "itm-http-answer",
            "agentMessage",
        ),
        ev_delta(
            "thread-http",
            "turn-http",
            "itm-http-answer",
            "Waiting for approval.",
        ),
        ev_approval_required(
            "thread-http",
            "turn-http",
            "itm-http-tool-1",
            "apr_loop_1",
            "filesystem",
            "write_file",
            "{\"path\":\"notes.md\"}",
            "Writes outside the workspace",
        ),
        ev_approval_required(
            "thread-http",
            "turn-http",
            "itm-http-tool-2",
            "apr_loop_2",
            "shell",
            "run",
            "{\"cmd\":\"ls\"}",
            "Runs a command",
        ),
        ev_approval_required(
            "thread-http",
            "turn-http",
            "itm-http-tool-3",
            "apr_loop_3",
            "filesystem",
            "delete_file",
            "{\"path\":\"old.md\"}",
            "Deletes a file",
        ),
    ]);
    let finish_events = sse_bytes(&[
        ev_approval_resolved(
            "thread-http",
            "turn-http",
            "itm-http-tool-1",
            "apr_loop_1",
            "approve",
        ),
        ev_delta(
            "thread-http",
            "turn-http",
            "itm-http-answer",
            " Approved and written.",
        ),
        ev_completed("thread-http", "turn-http"),
    ]);
    let finish_gate = Gate::new();
    let finish_handler = finish_gate.clone();
    let server = TestServer::start_with(vec![
        TestResponse::streaming(200, "text/event-stream", move |mut writer| {
            let _ = writer.write_chunk(&initial_events);
            finish_handler.wait();
            let _ = writer.write_chunk(&finish_events);
            let _ = writer.finish();
        }),
        TestResponse::Canned(CannedResponse::json(200, r#"{"resolved":true}"#)),
        TestResponse::Canned(CannedResponse::json(200, r#"{"resolved":true}"#)),
        TestResponse::Canned(CannedResponse::json(200, r#"{"resolved":true}"#)),
        // The completion snapshot refresh may fail without hiding the live answer.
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
    state.threads = Some(vec![summary.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = Some("thread-http".to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(empty_snapshot(summary));
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;

    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Update notes.md with the release checklist.");
    rt.plain_enter();
    rt.wait_until("loopback approvals visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-http")
            .is_some_and(|live| live.pending_approvals.len() == 3)
            && has_key(rt, &approval_card_key("apr_loop_3"))
    });
    rt.settle();
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-http"), Some(6));

    for (approval_id, decision) in [
        ("apr_loop_1", ToolApprovalDecision::Approve),
        ("apr_loop_2", ToolApprovalDecision::AlwaysAllowSession),
        ("apr_loop_3", ToolApprovalDecision::Deny),
    ] {
        rt.click_key(&approval_action_key(approval_id, decision));
        rt.wait_until("loopback approval resolved", |rt| {
            rt.state.pending_approval_decisions.is_empty()
                && !rt
                    .state
                    .turn_state
                    .turn("thread-http")
                    .is_some_and(|live| live.has_pending_approval(approval_id))
        });
        rt.settle();
        assert!(!has_key(&rt.rt, &approval_card_key(approval_id)));
        assert_eq!(
            rt.rt.state.active_streams.len(),
            1,
            "SSE reader must stay open during and after the decision"
        );
    }
    assert!(rt.rt.state.awaiting_approval_thread_ids.is_empty());
    let requests = server.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thread-http/turns");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(
        requests[1].target,
        "/api/threads/thread-http/approvals/apr_loop_1"
    );
    assert_eq!(requests[1].body_text(), r#"{"decision":"approve"}"#);
    assert_eq!(requests[2].method, "POST");
    assert_eq!(
        requests[2].target,
        "/api/threads/thread-http/approvals/apr_loop_2"
    );
    assert_eq!(
        requests[2].body_text(),
        r#"{"decision":"always_allow_session"}"#
    );
    assert_eq!(requests[3].method, "POST");
    assert_eq!(
        requests[3].target,
        "/api/threads/thread-http/approvals/apr_loop_3"
    );
    assert_eq!(requests[3].body_text(), r#"{"decision":"deny"}"#);

    finish_gate.open();
    rt.wait_until("loopback turn finished after decisions", |rt| {
        rt.state.active_streams.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-http")
                .is_some_and(|live| live.final_status_applied())
            && rt
                .state
                .turn_state
                .turn("thread-http")
                .and_then(|live| live.item("itm-http-answer"))
                .is_some_and(|item| item.text.contains("Approved and written."))
    });
    rt.settle();
    let text = all_text(&rt.rt);
    assert!(text.contains("Approved and written."), "{text}");
    assert!(!text.contains("Approval required"), "{text}");
    assert!(rt.rt.state.send_error.is_none());
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    assert!(rt.rt.state.awaiting_approval_thread_ids.is_empty());
    assert_eq!(
        rt.rt.state.runtime.stream_sequence("thread-http"),
        Some(9),
        "SSE deltas after the decision must still be applied"
    );
}

#[test]
fn double_click_sends_one_decision_and_turn_finishes_after_resolution() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-double", "Double click approval", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let approval_gate = Gate::new();
    transport.push_approval_gated(approval_gate.clone(), Ok(true));
    let saved_answer = "Tool approval recorded and the task finished.";
    transport.push_snapshot(Ok(snapshot_of(
        &summary,
        "turn-double",
        "Write the approved file.",
        saved_answer,
        TurnStatus::Completed,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-double"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-double",
        "turn-double",
        "itm-double",
        "Write the approved file.",
        "Waiting before writing.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-double",
            "turn-double",
            "itm-double-tool",
            "apr_double",
            "filesystem",
            "write_file",
            "{\"path\":\"notes.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("approval visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-double")
            .is_some_and(|live| live.has_pending_approval("apr_double"))
            && has_key(rt, &approval_card_key("apr_double"))
    });
    rt.settle();

    rt.click_key(&approval_action_key(
        "apr_double",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("approval request in flight", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-double")
                .is_some_and(|live| live.is_approval_resolving("apr_double"))
    });
    rt.settle();
    let calls = transport.approval_calls();
    assert_eq!(
        calls,
        vec![(
            "thread-double".to_owned(),
            "apr_double".to_owned(),
            ResolveToolApprovalRequest {
                decision: ToolApprovalDecision::Approve,
            },
        )]
    );
    let approve = find_by_key(
        &rt.rt,
        &approval_action_key("apr_double", ToolApprovalDecision::Approve),
    );
    assert!(
        approve.disabled && !approve.focusable,
        "approve disabled while in flight"
    );
    let allow = find_by_key(
        &rt.rt,
        &approval_action_key("apr_double", ToolApprovalDecision::AlwaysAllowSession),
    );
    assert!(
        allow.disabled && !allow.focusable,
        "allow disabled while in flight"
    );
    let deny = find_by_key(
        &rt.rt,
        &approval_action_key("apr_double", ToolApprovalDecision::Deny),
    );
    assert!(
        deny.disabled && !deny.focusable,
        "deny disabled while in flight"
    );
    assert!(all_text(&rt.rt).contains("Submitting decision…"));
    let stream_request = *rt
        .rt
        .state
        .active_streams
        .keys()
        .next()
        .expect("stream binding");

    // Direct repeat decisions and a second pointer click must not post another request.
    rt.rt.update(|state, _tx| {
        assert!(!state.resolve_approval(
            "thread-double",
            "apr_double",
            ToolApprovalDecision::Approve,
        ));
        assert!(
            !state.resolve_approval("thread-double", "apr_double", ToolApprovalDecision::Deny,)
        );
    });
    rt.click_key(&approval_action_key(
        "apr_double",
        ToolApprovalDecision::Approve,
    ));
    rt.pump_frames(4);
    assert_eq!(transport.approval_calls().len(), 1);
    assert_eq!(rt.rt.state.pending_approval_decisions.len(), 1);

    // The existing SSE reader stays open while the decision HTTP call is gated.
    assert!(rt.rt.state.active_streams.contains_key(&stream_request));
    send_events(
        &tx,
        &[ev_delta(
            "thread-double",
            "turn-double",
            "itm-double",
            " Still streaming while deciding.",
        )],
    );
    rt.wait_until("reader still delivers deltas during decision", |rt| {
        rt.state
            .turn_state
            .turn("thread-double")
            .and_then(|live| live.item("itm-double"))
            .is_some_and(|item| item.text.contains("Still streaming while deciding."))
    });
    rt.settle();
    assert_eq!(
        rt.rt.state.runtime.stream_sequence("thread-double"),
        Some(5)
    );

    approval_gate.open();
    rt.wait_until("approved decision resolved", |rt| {
        rt.state.pending_approval_decisions.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-double")
                .is_some_and(|live| !live.has_pending_approval("apr_double"))
    });
    rt.settle();
    let live = rt.rt.state.turn_state.turn("thread-double").unwrap();
    assert!(live.resolving_approvals.is_empty());
    assert!(live.approval_errors.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_double")));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-double")
    );
    assert_eq!(transport.approval_calls().len(), 1);

    send_events(
        &tx,
        &[
            ev_approval_resolved(
                "thread-double",
                "turn-double",
                "itm-double-tool",
                "apr_double",
                "approve",
            ),
            ev_delta(
                "thread-double",
                "turn-double",
                "itm-double",
                " Approved and finished.",
            ),
            ev_completed("thread-double", "turn-double"),
        ],
    );
    drop(tx);
    rt.wait_until("approved turn reconciled", |rt| {
        rt.state.turn_state.turn("thread-double").is_none()
            && selected_snapshot_status(rt, "thread-double", "turn-double")
                == Some(TurnStatus::Completed)
            && rt.state.active_streams.is_empty()
    });
    rt.settle();
    assert_eq!(transport.snapshot_calls(), vec!["thread-double".to_owned()]);
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, saved_answer), 1, "{text}");
    assert!(!text.contains("Approval required"), "{text}");
    assert!(!text.contains("Submitting decision…"), "{text}");
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    assert!(rt.rt.state.send_error.is_none());
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
}

#[test]
fn transient_failure_keeps_approval_actionable_then_retry_clears() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-retry", "Transient approval failure", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    transport.push_approval(Err("gateway timeout (502)"));
    transport.push_approval(Ok(true));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-retry"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-retry",
        "turn-retry",
        "itm-retry",
        "Run the approved command.",
        "Waiting for approval.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-retry",
            "turn-retry",
            "itm-retry-tool",
            "apr_retry",
            "shell",
            "run",
            "{\"cmd\":\"ls\"}",
            "Runs a command",
        )],
    );
    rt.wait_until("approval visible for retry", |rt| {
        rt.state
            .turn_state
            .turn("thread-retry")
            .is_some_and(|live| live.has_pending_approval("apr_retry"))
            && has_key(rt, &approval_card_key("apr_retry"))
    });
    rt.settle();

    rt.click_key(&approval_action_key(
        "apr_retry",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("transient approval failure recorded", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-retry")
                .is_some_and(|live| {
                    !live.is_approval_resolving("apr_retry")
                        && live
                            .approval_error("apr_retry")
                            .is_some_and(|error| !error.expired && error.message.contains("502"))
                })
    });
    rt.settle();
    let live = rt.rt.state.turn_state.turn("thread-retry").unwrap();
    assert!(live.has_pending_approval("apr_retry"));
    assert!(has_key(&rt.rt, &approval_card_key("apr_retry")));
    let error_text = find_by_key(&rt.rt, "timeline-approval-error-apr_retry")
        .text
        .unwrap_or_default();
    assert!(error_text.contains("Approval failed"), "{error_text}");
    assert!(error_text.contains("502"), "{error_text}");
    assert!(
        rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-retry")
    );
    for decision in [
        ToolApprovalDecision::Approve,
        ToolApprovalDecision::AlwaysAllowSession,
        ToolApprovalDecision::Deny,
    ] {
        let button = find_by_key(&rt.rt, &approval_action_key("apr_retry", decision));
        assert!(
            button.focusable && !button.disabled,
            "retry action {decision:?} must be re-enabled"
        );
    }

    // Retry the same decision; success clears the error and pending approval.
    rt.click_key(&approval_action_key(
        "apr_retry",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("approval retry succeeded", |rt| {
        transport.approval_calls().len() == 2
            && rt.state.pending_approval_decisions.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-retry")
                .is_some_and(|live| {
                    !live.has_pending_approval("apr_retry")
                        && live.approval_errors.is_empty()
                        && live.resolving_approvals.is_empty()
                })
    });
    rt.settle();
    let calls = transport.approval_calls();
    assert_eq!(calls.len(), 2);
    for (thread_id, approval_id, request) in &calls {
        assert_eq!(thread_id, "thread-retry");
        assert_eq!(approval_id, "apr_retry");
        assert_eq!(request.decision, ToolApprovalDecision::Approve);
    }
    assert!(!has_key(&rt.rt, &approval_card_key("apr_retry")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_retry"));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-retry")
    );
    assert!(all_text(&rt.rt).contains("Turn running…"));
    drop(tx);
}

#[test]
fn expired_404_removes_only_expired_approval_and_shows_notice() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-expire", "Expired approval", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    transport.push_approval(Err(
        "POST /api/threads/thread-expire/approvals/apr_expired returned HTTP 404",
    ));
    transport.push_approval(Ok(true));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-expire"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-expire",
        "turn-expire",
        "itm-expire",
        "Use two tools.",
        "Waiting on two tools.",
        &tx,
    );
    send_events(
        &tx,
        &[
            ev_approval_required(
                "thread-expire",
                "turn-expire",
                "itm-expire-tool-1",
                "apr_expired",
                "filesystem",
                "write_file",
                "{\"path\":\"old.md\"}",
                "Writes outside the workspace",
            ),
            ev_approval_required(
                "thread-expire",
                "turn-expire",
                "itm-expire-tool-2",
                "apr_keep",
                "shell",
                "run",
                "{\"cmd\":\"ls\"}",
                "Runs a command",
            ),
        ],
    );
    rt.wait_until("two approvals visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-expire")
            .is_some_and(|live| live.pending_approvals.len() == 2)
            && has_key(rt, &approval_card_key("apr_expired"))
            && has_key(rt, &approval_card_key("apr_keep"))
    });
    rt.settle();

    rt.click_key(&approval_action_key(
        "apr_expired",
        ToolApprovalDecision::Deny,
    ));
    rt.wait_until("404 expiry handled", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-expire")
                .is_some_and(|live| {
                    !live.has_pending_approval("apr_expired")
                        && live
                            .approval_error("apr_expired")
                            .is_some_and(|error| error.expired && error.message.contains("404"))
                })
    });
    rt.settle();
    let calls = transport.approval_calls();
    assert_eq!(calls[0].2.decision, ToolApprovalDecision::Deny);
    let live = rt.rt.state.turn_state.turn("thread-expire").unwrap();
    assert_eq!(live.pending_approvals.len(), 1);
    assert!(live.has_pending_approval("apr_keep"));
    assert!(live.resolving_approvals.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_expired")));
    assert!(has_key(&rt.rt, &approval_card_key("apr_keep")));
    let notice = find_by_key(&rt.rt, "timeline-approval-error-apr_expired");
    assert_eq!(notice.role, "status");
    assert!(
        notice
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("Approval expired")
    );
    assert!(notice.text.as_deref().unwrap_or_default().contains("404"));
    assert!(
        rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-expire"),
        "the remaining pending approval keeps the thread awaiting"
    );
    rt.rt.update(|state, _tx| {
        assert!(
            !state.resolve_approval(
                "thread-expire",
                "apr_expired",
                ToolApprovalDecision::Approve
            ),
            "an expired approval cannot be retried"
        );
    });

    // The second approval stays actionable and resolves with always_allow_session.
    rt.click_key(&approval_action_key(
        "apr_keep",
        ToolApprovalDecision::AlwaysAllowSession,
    ));
    rt.wait_until("remaining approval resolved", |rt| {
        transport.approval_calls().len() == 2
            && rt.state.pending_approval_decisions.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-expire")
                .is_some_and(|live| !live.has_pending_approvals())
    });
    rt.settle();
    assert_eq!(
        transport.approval_calls()[1].2.decision,
        ToolApprovalDecision::AlwaysAllowSession
    );
    assert!(!has_key(&rt.rt, &approval_card_key("apr_keep")));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-expire")
    );
    assert!(has_key(&rt.rt, "timeline-approval-error-apr_expired"));

    // Turn end clears approval error notices and pending decisions.
    send_events(&tx, &[ev_completed("thread-expire", "turn-expire")]);
    rt.wait_until("expired notice cleared on turn end", |rt| {
        rt.state
            .turn_state
            .turn("thread-expire")
            .is_some_and(|live| live.final_status_applied())
    });
    rt.settle();
    let live = rt.rt.state.turn_state.turn("thread-expire").unwrap();
    assert!(live.pending_approvals.is_empty());
    assert!(live.resolving_approvals.is_empty());
    assert!(live.approval_errors.is_empty());
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_expired"));
    assert_eq!(transport.approval_calls().len(), 2);
    drop(tx);
}

#[test]
fn switching_threads_preserves_in_flight_approval_and_updates_rail() {
    let transport = Arc::new(ScriptedTransport::new());
    let alpha = thread("thread-alpha", "Alpha approval", None);
    let beta = thread("thread-beta", "Beta selected", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let approval_gate = Gate::new();
    transport.push_approval_gated(approval_gate.clone(), Ok(true));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-alpha"),
        Some(empty_snapshot(alpha.clone())),
        vec![alpha.clone(), beta.clone()],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-alpha",
        "turn-alpha",
        "itm-alpha",
        "Alpha needs approval.",
        "Alpha waiting.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-alpha",
            "turn-alpha",
            "itm-alpha-tool",
            "apr_alpha",
            "filesystem",
            "write_file",
            "{\"path\":\"alpha.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("alpha approval visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-alpha")
            .is_some_and(|live| live.has_pending_approval("apr_alpha"))
    });
    rt.settle();

    rt.click_key(&approval_action_key(
        "apr_alpha",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("alpha decision in flight", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-alpha")
                .is_some_and(|live| live.is_approval_resolving("apr_alpha"))
    });
    rt.settle();

    transport.push_snapshot(Ok(empty_snapshot(beta.clone())));
    rt.click_key("thread-row-thread-beta");
    // Snapshot loading executes independently of the gated approval, so beta can load promptly
    // while alpha's decision is still in flight.
    rt.wait_until(
        "beta selected and loaded while approval is in flight",
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some("thread-beta")
                && rt
                    .state
                    .selected_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.thread.id == "thread-beta")
                && rt.state.snapshot_status == LoadState::Ready
        },
    );
    rt.settle();
    assert!(!has_key(&rt.rt, &approval_card_key("apr_alpha")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_alpha"));
    assert!(!all_text(&rt.rt).contains("Alpha waiting."));
    let alpha_row = find_by_key(&rt.rt, "thread-row-thread-alpha");
    let alpha_label = alpha_row.label.as_deref().unwrap_or_default();
    assert!(alpha_label.contains("Awaiting approval"), "{alpha_label}");
    assert!(!alpha_label.contains("Selected"), "{alpha_label}");
    let beta_row = find_by_key(&rt.rt, "thread-row-thread-beta");
    assert!(
        beta_row
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Selected")
            && !beta_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Awaiting approval")
    );
    assert_eq!(transport.approval_calls().len(), 1);
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn("thread-alpha")
            .map(|live| live.is_approval_resolving("apr_alpha")),
        Some(true),
        "in-flight marker stays on the original thread while viewing beta"
    );

    approval_gate.open();
    rt.wait_until("alpha resolved in background and beta loaded", |rt| {
        rt.state.pending_approval_decisions.is_empty()
            && rt
                .state
                .turn_state
                .turn("thread-alpha")
                .is_some_and(|live| {
                    !live.has_pending_approval("apr_alpha")
                        && live.resolving_approvals.is_empty()
                        && live.approval_errors.is_empty()
                })
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == "thread-beta")
            && rt.state.pending_snapshot_refreshes.is_empty()
    });
    rt.settle();
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some("thread-beta")
    );
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-alpha")
    );
    let alpha_row = find_by_key(&rt.rt, "thread-row-thread-alpha");
    assert!(
        !alpha_row
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Awaiting approval")
    );
    assert_eq!(transport.approval_calls().len(), 1);
    assert_eq!(
        selected_snapshot_status(&rt.rt, "thread-beta", "turn-alpha"),
        None
    );

    transport.push_snapshot(Ok(empty_snapshot(alpha.clone())));
    rt.click_key("thread-row-thread-alpha");
    rt.wait_until("alpha reselected", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-alpha")
            && rt
                .state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == "thread-alpha")
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &approval_card_key("apr_alpha")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_alpha"));
    assert!(all_text(&rt.rt).contains("Alpha waiting."));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-alpha")
    );
    drop(tx);
}

#[test]
fn cancelled_turn_clears_in_flight_approval_without_late_resurrection() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-cancel", "Cancelled approval", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let approval_gate = Gate::new();
    transport.push_approval_gated(approval_gate.clone(), Ok(true));
    let cancelled_answer = "The turn was cancelled while approval was pending.";
    transport.push_snapshot(Ok(snapshot_of(
        &summary,
        "turn-cancel",
        "Cancel this waiting turn.",
        cancelled_answer,
        TurnStatus::Interrupted,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-cancel"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-cancel",
        "turn-cancel",
        "itm-cancel",
        "Cancel this waiting turn.",
        "Waiting for approval.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-cancel",
            "turn-cancel",
            "itm-cancel-tool",
            "apr_cancel",
            "filesystem",
            "write_file",
            "{\"path\":\"cancel.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("approval visible before cancel", |rt| {
        rt.state
            .turn_state
            .turn("thread-cancel")
            .is_some_and(|live| live.has_pending_approval("apr_cancel"))
            && has_key(rt, &approval_card_key("apr_cancel"))
    });
    rt.settle();

    rt.click_key(&approval_action_key(
        "apr_cancel",
        ToolApprovalDecision::Deny,
    ));
    rt.wait_until("approval in flight before cancel", |rt| {
        transport.approval_calls().len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-cancel")
                .is_some_and(|live| live.is_approval_resolving("apr_cancel"))
    });
    rt.settle();
    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));

    // The waiting turn ends interrupted (server/session cancellation) while the decision is gated.
    send_events(
        &tx,
        &[ev_completed_status(
            "thread-cancel",
            "turn-cancel",
            "interrupted",
        )],
    );
    drop(tx);
    rt.wait_until("cancelled turn drained and cleared", |rt| {
        rt.state
            .turn_state
            .turn("thread-cancel")
            .is_some_and(|live| {
                live.status == TurnStatus::Interrupted
                    && live.final_status_applied()
                    && live.pending_approvals.is_empty()
                    && live.resolving_approvals.is_empty()
                    && live.approval_errors.is_empty()
            })
            && rt.state.active_streams.is_empty()
    });
    rt.settle();
    assert!(
        rt.rt.state.pending_approval_decisions.is_empty(),
        "turn end must clear tracked in-flight approval decisions"
    );
    assert!(!has_key(&rt.rt, &approval_card_key("apr_cancel")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_cancel"));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-cancel")
    );
    assert!(all_text(&rt.rt).contains("Turn interrupted"));
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));

    // Releasing the old decision afterwards must not resurrect a card or an error.
    approval_gate.open();
    rt.pump_frames(4);
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    rt.wait_until("cancelled turn reconciled", |rt| {
        rt.state.turn_state.turn("thread-cancel").is_none()
            && selected_snapshot_status(rt, "thread-cancel", "turn-cancel")
                == Some(TurnStatus::Interrupted)
    });
    rt.pump_frames(6);
    assert!(!has_key(&rt.rt, &approval_card_key("apr_cancel")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_cancel"));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-cancel")
    );
    assert_eq!(
        selected_snapshot_status(&rt.rt, "thread-cancel", "turn-cancel"),
        Some(TurnStatus::Interrupted)
    );
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, cancelled_answer), 1, "{text}");
    assert!(!text.contains("Approval required"), "{text}");
    assert!(rt.rt.state.send_error.is_none());
    assert!(rt.rt.state.stop_error.is_none());
    assert_eq!(transport.approval_calls().len(), 1);
    assert!(transport.interrupt_calls().is_empty());
}

#[test]
fn stop_while_approval_pending_cancels_turn_and_clears_card() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-stop-approval", "Stop during approval", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let interrupt_gate = Gate::new();
    transport.push_interrupt_gated(interrupt_gate.clone(), Ok(true));
    let interrupted_answer = "Stopped while the tool approval was waiting.";
    transport.push_snapshot(Ok(snapshot_of(
        &summary,
        "turn-stop-approval",
        "Stop before deciding.",
        interrupted_answer,
        TurnStatus::Interrupted,
    )));

    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-stop-approval"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-stop-approval",
        "turn-stop-approval",
        "itm-stop-approval",
        "Stop before deciding.",
        "Waiting for approval.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-stop-approval",
            "turn-stop-approval",
            "itm-stop-approval-tool",
            "apr_stop",
            "filesystem",
            "write_file",
            "{\"path\":\"stop.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("approval visible before stop", |rt| {
        rt.state
            .turn_state
            .turn("thread-stop-approval")
            .is_some_and(|live| live.has_pending_approval("apr_stop"))
            && has_key(rt, &approval_card_key("apr_stop"))
    });
    rt.settle();

    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("interrupt in flight", |rt| {
        transport.interrupt_calls().len() == 1 && rt.state.pending_interrupts.len() == 1
    });
    assert_eq!(
        transport.interrupt_calls()[0].1.turn_id.as_deref(),
        Some("turn-stop-approval")
    );
    interrupt_gate.open();
    rt.wait_until("interrupt accepted", |rt| {
        rt.state.pending_interrupts.is_empty()
    });
    send_events(
        &tx,
        &[ev_completed_status(
            "thread-stop-approval",
            "turn-stop-approval",
            "interrupted",
        )],
    );
    drop(tx);
    rt.wait_until("stopped waiting turn reconciled", |rt| {
        rt.state.turn_state.turn("thread-stop-approval").is_none()
            && selected_snapshot_status(rt, "thread-stop-approval", "turn-stop-approval")
                == Some(TurnStatus::Interrupted)
            && rt.state.active_streams.is_empty()
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &approval_card_key("apr_stop")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_stop"));
    assert!(
        !rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains("thread-stop-approval")
    );
    assert!(transport.approval_calls().is_empty());
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, interrupted_answer), 1, "{text}");
    assert!(text.contains("Turn interrupted"), "{text}");
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());
}

#[test]
fn stop_executes_while_approval_is_gated_and_completion_drain_prunes_decision() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-concurrent-stop", "Concurrent stop", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let approval_gate = Gate::new();
    transport.push_approval_gated(approval_gate.clone(), Ok(true));
    let interrupt_gate = Gate::new();
    interrupt_gate.open();
    transport.push_interrupt_gated(interrupt_gate, Ok(true));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-concurrent-stop"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-concurrent-stop",
        "turn-concurrent-stop",
        "itm-concurrent-stop",
        "Stop before approving.",
        "Waiting for approval.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-concurrent-stop",
            "turn-concurrent-stop",
            "itm-concurrent-stop-tool",
            "apr_concurrent_stop",
            "filesystem",
            "write_file",
            "{\"path\":\"stop.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("approval card ready before gated decision", |rt| {
        rt.state
            .turn_state
            .turn("thread-concurrent-stop")
            .is_some_and(|live| live.has_pending_approval("apr_concurrent_stop"))
            && has_key(rt, &approval_card_key("apr_concurrent_stop"))
    });
    rt.settle();
    rt.click_key(&approval_action_key(
        "apr_concurrent_stop",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("approval decision gated in worker", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-concurrent-stop")
                .is_some_and(|live| live.is_approval_resolving("apr_concurrent_stop"))
    });
    rt.settle();

    // Stop must reach the transport and resolve while the approval request still holds one
    // blocking command worker.
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("stop accepted independently of gated approval", |rt| {
        transport.interrupt_calls().len() == 1
            && rt.state.pending_interrupts.is_empty()
            && rt
                .state
                .requested_interrupts
                .get("thread-concurrent-stop")
                .is_some_and(|turn| turn == "turn-concurrent-stop")
    });
    assert_eq!(transport.approval_calls().len(), 1);
    assert_eq!(rt.rt.state.pending_approval_decisions.len(), 1);

    // Long buffered prose makes the terminal completion wait for scheduler drain frames; the
    // poll hook prunes the settled in-flight decision once the completion actually finalizes.
    let long = "Prose that drains before the interrupted terminal status applies. ".repeat(4);
    send_events(
        &tx,
        &[
            ev_delta(
                "thread-concurrent-stop",
                "turn-concurrent-stop",
                "itm-concurrent-stop",
                &long,
            ),
            ev_completed_status(
                "thread-concurrent-stop",
                "turn-concurrent-stop",
                "interrupted",
            ),
        ],
    );
    rt.wait_until(
        "completion drain finalizes and prunes approval decision",
        |rt| {
            rt.state
                .turn_state
                .turn("thread-concurrent-stop")
                .is_some_and(|live| live.final_status_applied())
                && rt.state.pending_approval_decisions.is_empty()
        },
    );
    rt.settle();
    let live = rt
        .rt
        .state
        .turn_state
        .turn("thread-concurrent-stop")
        .expect("final live turn");
    assert_eq!(live.status, TurnStatus::Interrupted);
    assert!(live.pending_approvals.is_empty());
    assert!(live.resolving_approvals.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_concurrent_stop")));
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());

    // Releasing the original gated approval reply afterwards cannot resurrect the card/error.
    approval_gate.open();
    rt.pump_frames(4);
    assert_eq!(transport.approval_calls().len(), 1);
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_concurrent_stop")));
    assert!(!has_key(
        &rt.rt,
        "timeline-approval-error-apr_concurrent_stop"
    ));
    drop(tx);
}

#[test]
fn stop_and_completion_drain_proceed_while_approval_http_request_is_gated() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-approval-gated-stop", "Gated approval stop", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let approval_gate = Gate::new();
    transport.push_approval_gated(approval_gate.clone(), Ok(true));
    transport.push_interrupt(Ok(true));
    transport.push_snapshot(Ok(empty_snapshot(summary.clone())));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-approval-gated-stop"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-approval-gated-stop",
        "turn-approval-gated-stop",
        "itm-approval-gated-stop",
        "Stop this approval-gated turn.",
        "Waiting on a gated approval request.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-approval-gated-stop",
            "turn-approval-gated-stop",
            "itm-approval-gated-stop-tool",
            "apr_gated_stop",
            "filesystem",
            "write_file",
            "{\"path\":\"stop.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("gated approval card visible", |rt| {
        rt.state
            .turn_state
            .turn("thread-approval-gated-stop")
            .is_some_and(|live| live.has_pending_approval("apr_gated_stop"))
            && has_key(rt, &approval_card_key("apr_gated_stop"))
    });
    rt.settle();
    rt.click_key(&approval_action_key(
        "apr_gated_stop",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("approval HTTP request gated", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-approval-gated-stop")
                .is_some_and(|live| live.is_approval_resolving("apr_gated_stop"))
    });
    rt.settle();

    // Stop must not wait behind the gated approval command.
    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until("stop accepted while approval remains gated", |rt| {
        transport.interrupt_calls().len() == 1
            && rt.state.pending_interrupts.is_empty()
            && rt
                .state
                .requested_interrupts
                .get("thread-approval-gated-stop")
                .is_some_and(|turn_id| turn_id == "turn-approval-gated-stop")
    });
    assert_eq!(transport.approval_calls().len(), 1);
    assert!(rt.rt.state.pending_approval_decisions.len() == 1);

    // Completion with buffered prose finalizes on poll steps; the settled approval decision request
    // must be pruned at finalization even though no close message has arrived yet.
    send_events(
        &tx,
        &[
            ev_delta(
                "thread-approval-gated-stop",
                "turn-approval-gated-stop",
                "itm-approval-gated-stop",
                "Buffered prose that drains after the interrupt.",
            ),
            ev_completed_status(
                "thread-approval-gated-stop",
                "turn-approval-gated-stop",
                "interrupted",
            ),
        ],
    );
    rt.wait_until(
        "scheduler completion drain finalizes and prunes decision",
        |rt| {
            rt.state
                .turn_state
                .turn("thread-approval-gated-stop")
                .is_some_and(|live| live.final_status_applied())
                && rt.state.pending_approval_decisions.is_empty()
        },
    );
    rt.settle();
    let live = rt
        .rt
        .state
        .turn_state
        .turn("thread-approval-gated-stop")
        .expect("interrupted live turn");
    assert_eq!(live.status, TurnStatus::Interrupted);
    assert!(live.pending_approvals.is_empty());
    assert!(live.resolving_approvals.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_gated_stop")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_gated_stop"));
    assert!(rt.rt.state.stop_error.is_none());
    assert!(rt.rt.state.send_error.is_none());

    // Release the gated decision; the retired request cannot resurrect the approval card/error.
    approval_gate.open();
    rt.pump_frames(4);
    assert_eq!(transport.approval_calls().len(), 1);
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_gated_stop")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_gated_stop"));
    drop(tx);
}

#[test]
fn reconnect_during_gated_approval_retires_turn_state_and_ignores_late_reply() {
    let transport = Arc::new(ScriptedTransport::new());
    let summary = thread("thread-reconnect-approval", "Reconnect approval", None);
    let (tx, rx) = stream_channel();
    transport.push_open(Ok(rx));
    let approval_gate = Gate::new();
    transport.push_approval_gated(approval_gate.clone(), Ok(true));
    let (state, clock) = base_state(
        transport.clone(),
        Some("thread-reconnect-approval"),
        Some(empty_snapshot(summary.clone())),
        vec![summary],
    );
    let mut rt = TestRuntime::new(state, clock);
    start_live_turn(
        &mut rt,
        "thread-reconnect-approval",
        "turn-reconnect-approval",
        "itm-reconnect-approval",
        "Reconnect while approval is gated.",
        "Waiting before reconnect.",
        &tx,
    );
    send_events(
        &tx,
        &[ev_approval_required(
            "thread-reconnect-approval",
            "turn-reconnect-approval",
            "itm-reconnect-approval-tool",
            "apr_reconnect",
            "filesystem",
            "write_file",
            "{\"path\":\"reconnect.md\"}",
            "Writes outside the workspace",
        )],
    );
    rt.wait_until("approval visible before reconnect", |rt| {
        rt.state
            .turn_state
            .turn("thread-reconnect-approval")
            .is_some_and(|live| live.has_pending_approval("apr_reconnect"))
            && has_key(rt, &approval_card_key("apr_reconnect"))
    });
    rt.settle();
    rt.click_key(&approval_action_key(
        "apr_reconnect",
        ToolApprovalDecision::Approve,
    ));
    rt.wait_until("approval decision gated before reconnect", |rt| {
        transport.approval_calls().len() == 1
            && rt.state.pending_approval_decisions.len() == 1
            && rt
                .state
                .turn_state
                .turn("thread-reconnect-approval")
                .is_some_and(|live| live.is_approval_resolving("apr_reconnect"))
    });
    rt.settle();

    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.settle();
    assert_eq!(rt.rt.state.runtime.generation(), 2);
    assert!(rt.rt.state.active_streams.is_empty());
    assert!(rt.rt.state.active_sends.is_empty());
    assert!(rt.rt.state.active_steers.is_empty());
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    assert!(rt.rt.state.turn_state.pending_turns().is_empty());
    assert!(rt.rt.state.running_thread_ids.is_empty());
    assert!(rt.rt.state.awaiting_approval_thread_ids.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_reconnect")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_reconnect"));

    approval_gate.open();
    rt.pump_frames(4);
    send_events(
        &tx,
        &[ev_completed(
            "thread-reconnect-approval",
            "turn-reconnect-approval",
        )],
    );
    rt.pump_frames(3);
    assert_eq!(transport.approval_calls().len(), 1);
    assert!(rt.rt.state.pending_approval_decisions.is_empty());
    assert!(rt.rt.state.turn_state.turns().is_empty());
    assert!(rt.rt.state.turn_state.pending_turns().is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key("apr_reconnect")));
    assert!(!has_key(&rt.rt, "timeline-approval-error-apr_reconnect"));
    drop(tx);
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

    fn resolve_tool_approval(
        &self,
        _thread_id: &str,
        _approval_id: &str,
        _request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        self.bump("resolve_tool_approval")?;
        unreachable!()
    }
}

#[test]
fn approval_scene_is_registered_isolated_and_renders_cards() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "approval"),
        "approval scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "approval"),
        "approval scene must be registered in scenes::SCENES"
    );

    let make_state = |transport: Arc<CountingTransport>| {
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport, clock);
        let mut state = AppState::with_runtime(runtime);
        state.runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let math = state.math.clone();
        scenes::approval(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-approval"));
        assert_eq!(state.thread_selection_seq, 1);
        assert!(
            state
                .awaiting_approval_thread_ids
                .contains("thread-approval")
        );
        assert!(
            state
                .awaiting_approval_thread_ids
                .contains("thread-approval-waiting")
        );
        let live = state
            .turn_state
            .turn("thread-approval")
            .expect("approval scene selected live turn");
        assert_eq!(live.turn_id, "turn-approval-live");
        assert_eq!(live.pending_approvals.len(), 1);
        let approval = &live.pending_approvals[0];
        assert_eq!(approval.approval_id, "apr_scene_write");
        assert_eq!(approval.server, "filesystem");
        assert_eq!(approval.tool_name, "write_file");
        assert_eq!(approval.reason, "Writes outside the workspace");
        assert_eq!(
            approval.args_preview,
            "{\"path\":\"notes.md\",\"note\":\"<draft> & \\\"quoted\\\"\"}"
        );
        let background = state
            .turn_state
            .turn("thread-approval-waiting")
            .expect("approval scene background live turn");
        assert!(background.has_pending_approval("apr_scene_background"));
        assert_eq!(state.pending_approval_decisions.len(), 0);
        state
    };
    let baseline_transport = Arc::new(CountingTransport::default());
    let baseline = render_with_on_ready(make_state(baseline_transport.clone()));
    assert_eq!(baseline_transport.total_calls(), 0);
    let repeat_transport = Arc::new(CountingTransport::default());
    let rendered = render_with_on_ready(make_state(repeat_transport.clone()));
    assert_eq!(repeat_transport.total_calls(), 0);
    assert_eq!(rendered.a11y_json(), baseline.a11y_json());

    let card = find_by_key(&rendered, &approval_card_key("apr_scene_write"));
    assert_eq!(card.role, "region");
    assert_eq!(
        card.label.as_deref(),
        Some("Tool approval required for filesystem write_file")
    );
    assert_eq!(
        find_by_key(&rendered, "timeline-approval-server-apr_scene_write")
            .text
            .as_deref(),
        Some("filesystem")
    );
    assert_eq!(
        find_by_key(&rendered, "timeline-approval-tool-apr_scene_write")
            .text
            .as_deref(),
        Some("write_file")
    );
    assert_eq!(
        find_by_key(&rendered, "timeline-approval-reason-apr_scene_write")
            .text
            .as_deref(),
        Some("Writes outside the workspace")
    );
    assert_eq!(
        find_by_key(&rendered, "timeline-approval-args-apr_scene_write")
            .text
            .as_deref(),
        Some("{\"path\":\"notes.md\",\"note\":\"<draft> & \\\"quoted\\\"\"}")
    );
    for (decision, label) in [
        (ToolApprovalDecision::Approve, "Approve"),
        (
            ToolApprovalDecision::AlwaysAllowSession,
            "Always allow in thread",
        ),
        (ToolApprovalDecision::Deny, "Deny"),
    ] {
        let button = find_by_key(&rendered, &approval_action_key("apr_scene_write", decision));
        assert_eq!(button.label.as_deref(), Some(label));
        assert!(button.focusable && !button.disabled);
    }
    let selected_row = find_by_key(&rendered, "thread-row-thread-approval");
    let selected_label = selected_row.label.as_deref().unwrap_or_default();
    assert!(selected_label.contains("Selected"), "{selected_label}");
    assert!(
        selected_label.contains("Awaiting approval"),
        "{selected_label}"
    );
    let waiting_row = find_by_key(&rendered, "thread-row-thread-approval-waiting");
    let waiting_label = waiting_row.label.as_deref().unwrap_or_default();
    assert!(
        waiting_label.contains("Awaiting approval"),
        "{waiting_label}"
    );
    assert!(
        rendered.overflow_warnings().is_empty(),
        "{:?}",
        rendered.overflow_warnings()
    );
}
