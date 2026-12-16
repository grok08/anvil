mod support;

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateThreadRequest, InterruptTurnRequest, ModelCatalog, ResolveToolApprovalRequest,
    StartTurnRequest, SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnStatus,
};
use anvil_client::protocol::events::{ToolApprovalDecision, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::answer::{approval_action_key, approval_card_key};
use anvil_desktop::views::composer::{
    COMPOSER_INPUT_KEY, COMPOSER_NOTE_KEY, COMPOSER_SEND_KEY, COMPOSER_STOP_KEY,
    COMPOSER_VERIFY_KEY,
};
use anvil_desktop::views::sidebar::{LocalDate, thread_row_key};
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, FakeClock, HttpTransport, RuntimeState, Transport, TurnStream,
};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestResponse, TestServer, send_response};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";

// ---------------------------------------------------------------------------
// Isolated Bun server fixture process
// ---------------------------------------------------------------------------

struct StopReport {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

static FIXTURE_GATE: Mutex<()> = Mutex::new(());

struct BunChatFixture {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_handle: Option<JoinHandle<String>>,
    stderr_handle: Option<JoinHandle<String>>,
    base_url: String,
    stopped: bool,
}

impl BunChatFixture {
    fn start() -> Self {
        let _startup = FIXTURE_GATE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let script = manifest_dir
            .join("tests")
            .join("fixtures")
            .join("chat")
            .join("fixture.ts");
        let repo_root = manifest_dir
            .join("..")
            .join("..")
            .canonicalize()
            .expect("repository root");
        assert!(
            script.is_file(),
            "chat fixture script must exist at {}",
            script.display()
        );
        let mut child = Command::new("bun")
            .arg(&script)
            .current_dir(&repo_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("spawn Bun chat fixture {}: {error}", script.display()));
        let stdin = child.stdin.take().expect("fixture stdin pipe");
        let stdout = child.stdout.take().expect("fixture stdout pipe");
        let stderr = child.stderr.take().expect("fixture stderr pipe");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        let stdout_handle = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut captured = String::new();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if let Some(url) = line.strip_prefix("ANVIL_CHAT_FIXTURE ") {
                    let _ = ready_tx.send(url.trim().to_owned());
                    captured.push_str(&line);
                    captured.push('\n');
                } else {
                    captured.push_str(&line);
                    captured.push('\n');
                }
            }
            captured
        });
        let stderr_handle = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            let mut captured = String::new();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        });
        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(base_url) => Self {
                child,
                stdin: Some(stdin),
                stdout_handle: Some(stdout_handle),
                stderr_handle: Some(stderr_handle),
                base_url,
                stopped: false,
            },
            Err(error) => {
                let _ = child.kill();
                let status = child.wait();
                let stdout = stdout_handle.join().unwrap_or_default();
                let stderr = stderr_handle.join().unwrap_or_default();
                panic!(
                    "Bun chat fixture did not become ready ({error}); status={status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn stop_inner(&mut self) -> StopReport {
        if self.stopped {
            panic!("Bun chat fixture stopped twice");
        }
        self.stopped = true;
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "shutdown");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match self.child.try_wait().expect("poll Bun chat fixture") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    break self.child.wait().expect("reap killed Bun chat fixture");
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        };
        let stdout = self
            .stdout_handle
            .take()
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = self
            .stderr_handle
            .take()
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        StopReport {
            status,
            stdout,
            stderr,
        }
    }

    fn continue_stream(&mut self) {
        let stdin = self.stdin.as_mut().expect("fixture stdin open");
        writeln!(stdin, "continue").expect("send continue to Bun chat fixture");
        stdin.flush().expect("flush fixture continue command");
    }

    fn stop(mut self) -> StopReport {
        self.stop_inner()
    }
}

impl Drop for BunChatFixture {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop_inner();
        }
    }
}

fn assert_clean_stop(report: StopReport) {
    assert!(
        report.status.success(),
        "Bun chat fixture must exit cleanly: status={:?}\nstdout:\n{}\nstderr:\n{}",
        report.status,
        report.stdout,
        report.stderr
    );
    assert!(
        !report.stderr.to_ascii_lowercase().contains("panic"),
        "Bun chat fixture stderr must not report a panic:\n{}",
        report.stderr
    );
}

// ---------------------------------------------------------------------------
// Headless UI harness helpers
// ---------------------------------------------------------------------------

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>) -> Self {
        Self::from_runtime(
            app()
                .wheel_glide(false)
                .with_state(state)
                .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0)),
            clock,
        )
    }

    fn with_on_ready(state: AppState, clock: Arc<FakeClock>) -> Self {
        let mut rt = Self::from_runtime(
            app()
                .wheel_glide(false)
                .with_state(state)
                .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0)),
            clock,
        );
        rt.settle();
        rt
    }

    fn from_runtime(mut rt: Runtime<AppState>, clock: Arc<FakeClock>) -> Self {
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

    fn wait_until(
        &mut self,
        label: &str,
        timeout: Duration,
        mut predicate: impl FnMut(&Runtime<AppState>) -> bool,
    ) {
        let deadline = Instant::now() + timeout;
        loop {
            self.frame();
            if predicate(&self.rt) {
                return;
            }
            if Instant::now() > deadline {
                let selected = self.rt.state.selected_thread_id.clone();
                let live = selected
                    .as_deref()
                    .and_then(|thread_id| self.rt.state.turn_state.turn(thread_id))
                    .map(|live| {
                        (
                            live.turn_id.clone(),
                            live.status,
                            live.completion_received(),
                            live.final_status_applied(),
                            live.items
                                .iter()
                                .map(|item| (item.id.clone(), item.text.clone()))
                                .collect::<Vec<_>>(),
                        )
                    });
                panic!(
                    "timed out waiting for {label}; selected={selected:?} connection={:?} health={:?} catalog={:?} projects={:?} threads={:?} snapshot_status={:?} sends={} steers={} streams={} pending_submissions={} pending_turns={:?} live={live:?} send_error={:?} stop_error={:?}",
                    self.rt.state.connection_status,
                    self.rt.state.health_status,
                    self.rt.state.catalog_status,
                    self.rt.state.projects_status,
                    self.rt.state.threads_status,
                    self.rt.state.snapshot_status,
                    self.rt.state.active_sends.len(),
                    self.rt.state.active_steers.len(),
                    self.rt.state.active_streams.len(),
                    self.rt.state.pending_submissions.len(),
                    self.rt
                        .state
                        .turn_state
                        .pending_turns()
                        .keys()
                        .collect::<Vec<_>>(),
                    self.rt.state.send_error,
                    self.rt.state.stop_error,
                );
            }
            thread::sleep(Duration::from_millis(2));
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

fn wait_for_recorded_requests(rt: &mut TestRuntime, server: &TestServer, at_least: usize) {
    rt.wait_until(
        "recorded loopback requests",
        Duration::from_secs(10),
        |_| server.request_count() >= at_least,
    );
}

fn live_agent_text(rt: &Runtime<AppState>, thread_id: &str) -> String {
    rt.state
        .turn_state
        .turn(thread_id)
        .map(|live| {
            live.items
                .iter()
                .filter(|item| item.kind == Some(TurnItemKind::AgentMessage))
                .map(|item| item.text.as_str())
                .collect::<String>()
        })
        .unwrap_or_default()
}

fn selected_snapshot_turn_status(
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

fn live_state(base_url: &str, verify: bool) -> (AppState, Arc<FakeClock>) {
    let client = Client::new(base_url).expect("loopback fixture client");
    let transport = Arc::new(HttpTransport::new(client));
    let (mut state, clock) = live_state_with_transport(base_url, transport);
    state.verify = verify;
    (state, clock)
}

fn live_state_with_transport(
    base_url: &str,
    transport: Arc<dyn Transport>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime.connect(base_url).expect("connect loopback fixture");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.verify = false;
    state.startup_suppressed = false;
    (state, clock)
}

fn wait_live_startup(rt: &mut TestRuntime) {
    rt.wait_until(
        "workspace startup against Bun fixture",
        Duration::from_secs(10),
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.selected_model.is_some()
        },
    );
    rt.settle();
}

fn start_live_ui_with_transport(
    fixture: BunChatFixture,
    transport: Arc<dyn Transport>,
) -> (BunChatFixture, TestRuntime, Client) {
    let base_url = fixture.base_url().to_owned();
    let (state, clock) = live_state_with_transport(&base_url, transport);
    let mut rt = TestRuntime::with_on_ready(state, clock);
    wait_live_startup(&mut rt);
    let client = Client::new(&base_url).expect("direct client");
    (fixture, rt, client)
}

fn start_live_ui() -> (BunChatFixture, TestRuntime, Client) {
    let fixture = BunChatFixture::start();
    let base_url = fixture.base_url().to_owned();
    let (state, clock) = live_state(&base_url, false);
    let mut rt = TestRuntime::with_on_ready(state, clock);
    wait_live_startup(&mut rt);
    let client = Client::new(&base_url).expect("direct client");
    (fixture, rt, client)
}

#[derive(Clone)]
struct StaleSteerTransport {
    inner: Arc<HttpTransport>,
    rewrite_expected_turn: Arc<Mutex<bool>>,
    steer_calls: Arc<Mutex<usize>>,
}

impl std::fmt::Debug for StaleSteerTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StaleSteerTransport")
            .field(
                "steer_calls",
                &self.steer_calls.lock().map(|v| *v).unwrap_or(0),
            )
            .finish()
    }
}

impl StaleSteerTransport {
    fn new(inner: Arc<HttpTransport>) -> Self {
        Self {
            inner,
            rewrite_expected_turn: Arc::new(Mutex::new(true)),
            steer_calls: Arc::new(Mutex::new(0)),
        }
    }

    fn steer_calls(&self) -> usize {
        *self
            .steer_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

impl Transport for StaleSteerTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.inner.health()
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.inner.catalog()
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.inner.list_projects()
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.inner.list_threads()
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.inner.get_thread_snapshot(thread_id)
    }

    fn create_thread(&self, request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        self.inner.create_thread(request)
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.inner.open_turn(thread_id, request)
    }

    fn open_steer(
        &self,
        thread_id: &str,
        request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        *self
            .steer_calls
            .lock()
            .unwrap_or_else(|error| error.into_inner()) += 1;
        let mut request = request.clone();
        let mut rewrite = self
            .rewrite_expected_turn
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *rewrite {
            *rewrite = false;
            request.expected_turn_id = "trn_stale_desktop_wrapper".to_owned();
        }
        drop(rewrite);
        self.inner.open_steer(thread_id, &request)
    }

    fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.inner.interrupt_turn(thread_id, request)
    }

    fn resolve_tool_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        self.inner
            .resolve_tool_approval(thread_id, approval_id, request)
    }
}

// ---------------------------------------------------------------------------
// Server-backed chat integration cases
// ---------------------------------------------------------------------------

#[test]
fn success_against_isolated_bun_server_shows_visible_deltas_and_matching_saved_state() {
    let (mut fixture, mut rt, direct) = start_live_ui();
    let first_delta = "Visible delta before completion ";
    let full_answer = "Visible delta before completion and saved final answer.";
    let prompt = "SUCCESS_TURN Describe the saved chat result.";

    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "success turn accepted and first delta visible",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live.user_text == prompt
                    && live_agent_text(rt, thread_id) == first_delta
            })
        },
    );
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("created thread selected");
    let live_turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("live turn")
        .turn_id
        .clone();
    assert!(rt.rt.state.active_streams.len() == 1);
    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));
    let visible = all_text(&rt.rt);
    assert!(visible.contains(first_delta), "{visible}");
    assert!(!visible.contains("and saved final answer."), "{visible}");
    assert!(visible.contains("Turn running…"), "{visible}");
    assert!(
        occurrences(&visible, &format!("You: {prompt}")) == 1,
        "{visible}"
    );

    // A newer draft typed while the response streams must survive completion refresh.
    let newer_draft = "Newer draft typed while the answer streams.";
    rt.focus_composer();
    rt.type_text(newer_draft);
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    fixture.continue_stream();

    rt.wait_until(
        "success completion refresh reconciled",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == thread_id
                    && snapshot.turns.iter().any(|turn| {
                        turn.id == live_turn_id
                            && turn.status == TurnStatus::Completed
                            && turn.items.iter().any(|item| {
                                item.kind == TurnItemKind::AgentMessage
                                    && item.content.text == full_answer
                            })
                    })
            }) && rt.state.turn_state.turn(&thread_id).is_none()
        },
    );
    rt.settle();

    let saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("fetch saved success snapshot from Bun fixture");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved));
    assert_eq!(saved.turns.len(), 1);
    assert_eq!(saved.turns[0].id, live_turn_id);
    assert_eq!(saved.turns[0].status, TurnStatus::Completed);
    assert_eq!(saved.active_path_turn_ids, vec![live_turn_id.clone()]);
    assert_eq!(
        saved.thread.active_leaf_turn_id.as_deref(),
        Some(live_turn_id.as_str())
    );
    assert_eq!(saved.turns[0].user_text, prompt);
    assert!(saved.turns[0].items.iter().any(|item| {
        item.kind == TurnItemKind::AgentMessage && item.content.text == full_answer
    }));

    assert_eq!(rt.rt.state.send_error, None);
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    assert!(!rt.rt.state.is_selected_streaming());
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert!(send.focusable && !send.disabled);
    let textbox = rt
        .rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox");
    assert_eq!(textbox.text.as_deref(), Some(newer_draft));
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, full_answer), 1, "{text}");
    assert_eq!(occurrences(&text, &format!("You: {prompt}")), 1, "{text}");
    assert!(!text.contains("Turn running…"), "{text}");
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );

    assert_clean_stop(fixture.stop());
}

#[test]
fn steer_refusal_and_success_against_isolated_bun_server_match_saved_branch() {
    let (mut fixture, mut rt, direct) = start_live_ui();
    let initial_prompt = "SLOW_TURN initial request before steering";
    let steer_prompt = "STEER_CONTINUE Use sqlite for the recovery branch.";
    let steered_prefix = "Steered continuation partial ";
    let steered_answer = "Steered continuation partial and completed steering branch.";
    let newer_draft = "Newer draft preserved across steering completion.";

    rt.focus_composer();
    rt.type_text(initial_prompt);
    rt.plain_enter();
    rt.wait_until(
        "slow turn bound with visible partial before steering",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                !live.turn_id.trim().is_empty()
                    && live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live_agent_text(rt, thread_id) == "Slow partial answer before "
            })
        },
    );
    rt.settle();
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("thread selected after initial send");
    let root_turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("running root turn")
        .turn_id
        .clone();

    // Real client request with a stale expected turn ID is refused with typed HTTP 409
    // and leaves the active UI turn/reader untouched.
    let refused = direct.open_steer(
        &thread_id,
        &SteerTurnRequest {
            expected_turn_id: "trn_wrong_expected".to_owned(),
            input: "Steer with a stale turn ID".to_owned(),
            client_message_id: None,
            model_id: Some(ModelSelection::Provider(MODEL_ID.to_owned())),
            flags: None,
            attachment_ids: None,
        },
    );
    match refused {
        Err(ClientError::Http(error)) => {
            assert_eq!(error.status, 409, "{error:?}");
            assert_eq!(error.error.as_deref(), Some("SteerConflictError"));
            assert!(
                error
                    .message
                    .as_deref()
                    .unwrap_or_default()
                    .contains("expected active turn"),
                "{error:?}"
            );
        }
        other => panic!("expected typed HTTP 409 steer refusal, got {other:?}"),
    }
    assert_eq!(rt.rt.state.send_error, None);
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    let sequence_before_refusal = rt
        .rt
        .state
        .runtime
        .stream_sequence(&thread_id)
        .expect("initial stream sequence");
    rt.wait_until(
        "refused direct steer keeps old partial",
        Duration::from_secs(2),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(thread_id.as_str())
                && live_agent_text(rt, &thread_id) == "Slow partial answer before "
        },
    );
    assert_eq!(
        rt.rt.state.runtime.stream_sequence(&thread_id),
        Some(sequence_before_refusal)
    );
    let before_success = direct
        .get_thread_snapshot(&thread_id)
        .expect("snapshot before valid steer");
    assert_eq!(before_success.turns.len(), 1);
    assert_eq!(before_success.turns[0].id, root_turn_id);
    assert_eq!(before_success.turns[0].status, TurnStatus::Running);

    // Headless UI steers the running turn; acceptance retires the old reader and commits the
    // steering draft.
    rt.focus_composer();
    rt.type_text(steer_prompt);
    rt.plain_enter();
    rt.wait_until(
        "steered continuation bound and partial visible",
        Duration::from_secs(10),
        |rt| {
            rt.state.turn_state.turn(&thread_id).is_some_and(|live| {
                live.turn_id != root_turn_id
                    && live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live_agent_text(rt, &thread_id) == steered_prefix
            })
        },
    );
    let steered_turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("live steered turn")
        .turn_id
        .clone();
    assert_ne!(steered_turn_id, root_turn_id);
    assert_eq!(rt.rt.state.draft.text, "");
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    assert!(rt.rt.state.active_steers.is_empty());
    let visible = all_text(&rt.rt);
    assert!(visible.contains(steered_prefix), "{visible}");
    assert!(
        !visible.contains("and completed steering branch."),
        "{visible}"
    );
    assert!(visible.contains("Turn running…"), "{visible}");
    assert!(
        occurrences(&visible, &format!("You: {steer_prompt}")) == 1,
        "{visible}"
    );

    rt.focus_composer();
    rt.type_text(newer_draft);
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    fixture.continue_stream();

    rt.wait_until(
        "steered branch reconciled after completion",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == thread_id
                    && snapshot.active_path_turn_ids
                        == vec![root_turn_id.clone(), steered_turn_id.clone()]
                    && snapshot.turns.iter().any(|turn| {
                        turn.id == steered_turn_id
                            && turn.status == TurnStatus::Completed
                            && turn.parent_turn_id.as_deref() == Some(root_turn_id.as_str())
                            && turn.items.iter().any(|item| {
                                item.kind == TurnItemKind::AgentMessage
                                    && item.content.text == steered_answer
                            })
                    })
            }) && rt.state.turn_state.turn(&thread_id).is_none()
        },
    );
    rt.settle();

    let saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("fetch saved steered branch from Bun fixture");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved));
    assert_eq!(
        saved.active_path_turn_ids,
        vec![root_turn_id.clone(), steered_turn_id.clone()]
    );
    assert_eq!(saved.turns.len(), 2);
    let saved_root = saved
        .turns
        .iter()
        .find(|turn| turn.id == root_turn_id)
        .expect("saved interrupted root turn");
    assert_eq!(saved_root.status, TurnStatus::Interrupted);
    assert_eq!(saved_root.user_text, initial_prompt);
    let saved_steer = saved
        .turns
        .iter()
        .find(|turn| turn.id == steered_turn_id)
        .expect("saved completed steered turn");
    assert_eq!(saved_steer.status, TurnStatus::Completed);
    assert_eq!(
        saved_steer.parent_turn_id.as_deref(),
        Some(root_turn_id.as_str())
    );
    assert_eq!(saved_steer.user_text, steer_prompt);
    assert!(saved_steer.items.iter().any(|item| {
        item.kind == TurnItemKind::AgentMessage && item.content.text == steered_answer
    }));
    assert_eq!(
        saved.thread.active_leaf_turn_id.as_deref(),
        Some(steered_turn_id.as_str())
    );

    assert_eq!(rt.rt.state.send_error, None);
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    assert!(!rt.rt.state.is_selected_streaming());
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert!(send.focusable && !send.disabled);
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, steered_answer), 1, "{text}");
    assert_eq!(
        occurrences(&text, "Slow partial answer before "),
        1,
        "{text}"
    );
    assert_eq!(
        occurrences(&text, &format!("You: {initial_prompt}")),
        1,
        "{text}"
    );
    assert_eq!(
        occurrences(&text, &format!("You: {steer_prompt}")),
        1,
        "{text}"
    );
    assert!(text.contains("Turn interrupted"), "{text}");
    assert!(!text.contains("Turn running…"), "{text}");

    assert_clean_stop(fixture.stop());
}

#[test]
fn stop_against_isolated_bun_server_targets_turn_and_matches_saved_state() {
    let (fixture, mut rt, direct) = start_live_ui();
    let prompt = "SLOW_TURN stop request waits for interrupt";
    let partial = "Slow partial answer before ";

    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "running turn visible before stop",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                !live.turn_id.trim().is_empty()
                    && live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live_agent_text(rt, thread_id) == partial
            })
        },
    );
    rt.settle();
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("thread selected");
    let turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("running turn")
        .turn_id
        .clone();
    let running = direct
        .get_thread_snapshot(&thread_id)
        .expect("running snapshot");
    assert_eq!(running.turns.len(), 1);
    assert_eq!(running.turns[0].id, turn_id);
    assert_eq!(running.turns[0].status, TurnStatus::Running);
    let stop = find_by_key(&rt.rt, COMPOSER_STOP_KEY);
    assert_eq!(stop.label.as_deref(), Some("Stop generating"));
    assert!(stop.focusable && !stop.disabled);

    rt.click_key(COMPOSER_STOP_KEY);
    rt.wait_until(
        "interrupted turn refreshed from server",
        Duration::from_secs(10),
        |rt| {
            rt.state.turn_state.turn(&thread_id).is_none()
                && selected_snapshot_turn_status(rt, &thread_id, &turn_id)
                    == Some(TurnStatus::Interrupted)
        },
    );
    rt.settle();

    let saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("fetch saved interrupted snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved));
    assert_eq!(saved.turns.len(), 1);
    assert_eq!(saved.turns[0].id, turn_id);
    assert_eq!(saved.turns[0].status, TurnStatus::Interrupted);
    assert_eq!(saved.active_path_turn_ids, vec![turn_id.clone()]);
    assert_eq!(
        saved.thread.active_leaf_turn_id.as_deref(),
        Some(turn_id.as_str())
    );
    assert!(
        saved.turns[0].items.iter().any(|item| {
            item.kind == TurnItemKind::AgentMessage && item.content.text == partial
        })
    );

    assert_eq!(rt.rt.state.send_error, None);
    assert_eq!(rt.rt.state.stop_error, None);
    assert!(!rt.rt.state.is_selected_streaming());
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    let text = all_text(&rt.rt);
    assert!(text.contains("Turn interrupted"), "{text}");
    assert_eq!(occurrences(&text, partial), 1, "{text}");
    assert_eq!(occurrences(&text, &format!("You: {prompt}")), 1, "{text}");
    assert!(!text.contains("Turn running…"), "{text}");

    // The composer is unlocked after the stop and accepts a follow-up draft.
    let follow_up = "Follow-up draft after stopping the turn.";
    rt.focus_composer();
    rt.type_text(follow_up);
    assert_eq!(rt.rt.state.draft.text, follow_up);
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert!(send.focusable && !send.disabled);

    assert_clean_stop(fixture.stop());
}

#[test]
fn approval_against_isolated_bun_server_resolves_and_persists_answer() {
    let (fixture, mut rt, direct) = start_live_ui();
    let prompt = "APPROVAL_TURN Use the notes tool to save approved fixture content.";

    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "approval card visible for live turn",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state
                .turn_state
                .turn(thread_id)
                .is_some_and(|live| !live.turn_id.is_empty() && live.pending_approvals.len() == 1)
        },
    );
    rt.settle();
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("thread selected");
    let turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("live approval turn")
        .turn_id
        .clone();
    let approval = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("live approval turn")
        .pending_approvals[0]
        .clone();
    assert_eq!(approval.server, "notes");
    assert_eq!(approval.tool_name, "write_note");
    assert!(
        approval.reason.contains("requires approval"),
        "{:?}",
        approval.reason
    );
    assert!(
        approval.args_preview.contains("approved-by-desktop"),
        "{:?}",
        approval.args_preview
    );
    assert!(
        rt.rt
            .state
            .awaiting_approval_thread_ids
            .contains(&thread_id)
    );
    let card = find_by_key(&rt.rt, &approval_card_key(&approval.approval_id));
    assert_eq!(card.role, "region");
    assert!(
        card.label
            .as_deref()
            .unwrap_or_default()
            .contains("Tool approval required for notes write_note"),
        "{:?}",
        card.label
    );
    for decision in [
        ToolApprovalDecision::Approve,
        ToolApprovalDecision::AlwaysAllowSession,
        ToolApprovalDecision::Deny,
    ] {
        let button = find_by_key(
            &rt.rt,
            &approval_action_key(&approval.approval_id, decision),
        );
        assert!(button.focusable && !button.disabled, "{decision:?}");
    }

    let approve_key = approval_action_key(&approval.approval_id, ToolApprovalDecision::Approve);
    rt.click_key(&approve_key);
    rt.wait_until(
        "approved tool turn completed and persisted",
        Duration::from_secs(10),
        |rt| {
            rt.state.turn_state.turn(&thread_id).is_none()
                && selected_snapshot_turn_status(rt, &thread_id, &turn_id)
                    == Some(TurnStatus::Completed)
        },
    );
    rt.settle();

    let saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("fetch saved approved snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved));
    assert_eq!(saved.turns.len(), 1);
    assert_eq!(saved.turns[0].id, turn_id);
    assert_eq!(saved.turns[0].status, TurnStatus::Completed);
    let answer = saved.turns[0]
        .items
        .iter()
        .filter(|item| item.kind == TurnItemKind::AgentMessage)
        .map(|item| item.content.text.as_str())
        .collect::<String>();
    assert!(answer.contains("Approval completed:"), "{answer}");
    assert!(answer.contains("approved-by-desktop"), "{answer}");

    // Resolving the consumed approval again is a typed HTTP 404.
    let duplicate = direct.resolve_tool_approval(
        &thread_id,
        &approval.approval_id,
        &ResolveToolApprovalRequest {
            decision: ToolApprovalDecision::Approve,
        },
    );
    match duplicate {
        Err(ClientError::Http(error)) => assert_eq!(error.status, 404, "{error:?}"),
        other => panic!("expected HTTP 404 for consumed approval, got {other:?}"),
    }

    assert_eq!(rt.rt.state.send_error, None);
    assert!(rt.rt.state.awaiting_approval_thread_ids.is_empty());
    assert!(!has_key(&rt.rt, &approval_card_key(&approval.approval_id)));
    assert!(!has_key(&rt.rt, &approve_key));
    assert!(!rt.rt.state.is_selected_streaming());
    let text = all_text(&rt.rt);
    assert!(text.contains("Approval completed:"), "{text}");
    assert_eq!(occurrences(&text, &answer), 1, "{text}");
    assert_eq!(occurrences(&text, &format!("You: {prompt}")), 1, "{text}");
    assert!(!text.contains("Turn running…"), "{text}");

    assert_clean_stop(fixture.stop());
}

// ---------------------------------------------------------------------------
// Loopback test-double truncation recovery case
// ---------------------------------------------------------------------------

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

fn sse_bytes(events: &[String]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for event in events {
        bytes.extend_from_slice(b"data: ");
        bytes.extend_from_slice(event.as_bytes());
        bytes.extend_from_slice(b"\n\n");
    }
    bytes
}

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

fn saved_reload_snapshot_json() -> String {
    format!(
        r#"{{"thread":{{"id":"thread-trunc","userId":"local","projectId":null,"title":"Truncated stream recovery","memoryMode":"full","activeLeafTurnId":"turn-saved","createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:05.000Z"}},"turns":[{{"id":"turn-saved","threadId":"thread-trunc","parentTurnId":null,"clientMessageId":"client-turn-saved","userText":"Previously saved question","status":"completed","route":null,"modelId":"{MODEL_ID}","usage":null,"error":null,"createdAt":"2026-12-16T10:00:00.000Z","completedAt":"2026-12-16T10:00:05.000Z","items":[{{"id":"item-turn-saved-user","turnId":"turn-saved","seq":0,"role":"bubble","kind":"userMessage","content":{{"text":"Previously saved question"}},"createdAt":"2026-12-16T10:00:00.000Z"}},{{"id":"item-turn-saved-answer","turnId":"turn-saved","seq":1,"role":"bubble","kind":"agentMessage","content":{{"text":"Previously saved answer after reload."}},"createdAt":"2026-12-16T10:00:01.000Z"}}],"sources":[],"memoryCitations":[],"attachments":[]}}],"activePathTurnIds":["turn-saved"]}}"#
    )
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

fn truncated_base_state(base_url: &str) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let client = Client::new(base_url).expect("loopback test double client");
    let transport = Arc::new(HttpTransport::new(client));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(base_url)
        .expect("connect loopback test double");
    let summary = thread("thread-trunc", "Truncated stream recovery", None);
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
    state.selected_thread_id = Some("thread-trunc".to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(ThreadSnapshot {
        thread: summary,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    });
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;
    (state, clock)
}

#[test]
fn truncated_loopback_stream_surfaces_error_unlocks_composer_and_reloads_saved_state() {
    let partial = "Partial delta before EOF ";
    let gate = Gate::new();
    let handler_gate = gate.clone();
    let partial_events = sse_bytes(&[
        ev_started("thread-trunc", "turn-trunc"),
        ev_item_started("thread-trunc", "turn-trunc", "itm-trunc", "agentMessage"),
        ev_delta("thread-trunc", "turn-trunc", "itm-trunc", partial),
    ]);
    let server = TestServer::start_with(vec![
        // 0: accepted turn response that ends cleanly at EOF without turn/completed.
        TestResponse::streaming(200, "text/event-stream", move |mut writer| {
            let _ = writer.write_chunk(&partial_events);
            handler_gate.wait();
            let _ = writer.finish();
        }),
        // 1: automatic post-failure refresh returns saved state that does not yet include the
        // unpersisted truncated turn, so the terminal failed live turn stays visible.
        TestResponse::Canned(CannedResponse::json(200, saved_reload_snapshot_json())),
        // 2: explicit reload after the server saved state is available.
        TestResponse::Canned(CannedResponse::json(200, saved_reload_snapshot_json())),
    ]);
    let base_url = server.base_url();
    let (state, clock) = truncated_base_state(&base_url);
    let mut rt = TestRuntime::new(state, clock);

    let prompt = "TRUNCATED_TURN Stream a partial answer then end.";
    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "truncated stream partial delta visible before EOF",
        Duration::from_secs(10),
        |rt| {
            rt.state
                .turn_state
                .turn("thread-trunc")
                .is_some_and(|live| {
                    live.status == TurnStatus::Running
                        && !live.completion_received()
                        && live_agent_text(rt, "thread-trunc") == partial
                })
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    assert!(has_key(&rt.rt, COMPOSER_STOP_KEY));
    let partial_text = all_text(&rt.rt);
    assert!(partial_text.contains(partial), "{partial_text}");
    assert!(partial_text.contains("Turn running…"), "{partial_text}");

    let newer_draft = "Newer draft typed before the stream ended.";
    rt.focus_composer();
    rt.type_text(newer_draft);
    assert_eq!(rt.rt.state.draft.text, newer_draft);

    // Cleanly ending the SSE body without turn/completed is a truncation error.
    gate.open();
    rt.wait_until(
        "truncated EOF surface actionable error and failed live turn",
        Duration::from_secs(10),
        |rt| {
            rt.state.send_error.as_deref().is_some_and(|error| {
                error.contains("event stream ended before `turn/completed`")
                    && error.contains("after 3 event(s)")
            }) && rt.state.active_streams.is_empty()
                && rt
                    .state
                    .turn_state
                    .turn("thread-trunc")
                    .is_some_and(|live| {
                        live.status == TurnStatus::Failed && live.final_status_applied()
                    })
        },
    );
    rt.settle();

    let error_message = rt.rt.state.send_error.clone().expect("truncation error");
    assert_eq!(
        error_message,
        "event stream ended before `turn/completed` after 3 event(s)"
    );
    assert!(!rt.rt.state.is_selected_streaming());
    assert!(rt.rt.state.running_thread_ids.is_empty());
    assert!(rt.rt.state.active_streams.is_empty());
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-trunc"), Some(3));
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert!(send.focusable && !send.disabled);
    assert_eq!(
        find_by_key(&rt.rt, COMPOSER_NOTE_KEY).text.as_deref(),
        Some("Enter to send · Shift+Enter for a new line")
    );
    let textbox = rt
        .rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox");
    assert_eq!(textbox.text.as_deref(), Some(newer_draft));
    let text = all_text(&rt.rt);
    assert!(
        text.contains(&format!("Send failed: {error_message}")),
        "{text}"
    );
    assert!(
        text.contains(&format!("Error (stream_error): {error_message}")),
        "{text}"
    );
    assert!(!text.contains("Turn running…"), "{text}");

    // The automatic post-failure refresh settles without replacing the terminal failed turn
    // because the reloaded snapshot does not contain the truncated turn yet.
    rt.wait_until(
        "automatic refresh settles without clearing failed turn",
        Duration::from_secs(10),
        |rt| {
            rt.state.pending_snapshot_refreshes.is_empty()
                && server.requests().len() == 2
                && rt
                    .state
                    .turn_state
                    .turn("thread-trunc")
                    .is_some_and(|live| {
                        live.status == TurnStatus::Failed && live.final_status_applied()
                    })
        },
    );

    // Re-selecting the conversation reloads the server's saved state instead of keeping the
    // terminal failed live turn.
    rt.click_key("thread-row-thread-trunc");
    rt.wait_until(
        "saved state reloaded after truncation",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == "thread-trunc"
                    && snapshot.active_path_turn_ids == vec!["turn-saved".to_owned()]
                    && snapshot.turns.iter().any(|turn| {
                        turn.id == "turn-saved"
                            && turn.status == TurnStatus::Completed
                            && turn.items.iter().any(|item| {
                                item.kind == TurnItemKind::AgentMessage
                                    && item.content.text == "Previously saved answer after reload."
                            })
                    })
            }) && rt.state.turn_state.turn("thread-trunc").is_none()
        },
    );
    rt.settle();

    let saved_text = all_text(&rt.rt);
    assert!(
        saved_text.contains("Previously saved answer after reload."),
        "{saved_text}"
    );
    assert_eq!(
        occurrences(&saved_text, "Previously saved answer after reload."),
        1,
        "{saved_text}"
    );
    assert_eq!(
        occurrences(&saved_text, "You: Previously saved question"),
        1,
        "{saved_text}"
    );
    assert!(!saved_text.contains(partial), "{saved_text}");
    assert!(
        saved_text.contains(&format!("Send failed: {error_message}")),
        "actionable error stays visible during recovery: {saved_text}"
    );
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    assert_eq!(rt.rt.state.runtime.stream_sequence("thread-trunc"), Some(3));
    assert!(!rt.rt.state.is_selected_streaming());
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert!(send.focusable && !send.disabled);
    assert!(!has_key(&rt.rt, COMPOSER_STOP_KEY));
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thread-trunc/turns");
    assert!(
        requests[0].body_text().contains(prompt),
        "{}",
        requests[0].body_text()
    );
    for request in &requests[1..] {
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/api/threads/thread-trunc");
    }
}

// ---------------------------------------------------------------------------
// Deterministic chat-recovery scene
// ---------------------------------------------------------------------------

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

fn render_scene_with_on_ready(state: AppState, dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

#[test]
fn chat_recovery_scene_is_registered_isolated_and_renders_recovery_state() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "chat-recovery"),
        "chat-recovery scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES
            .iter()
            .any(|(name, _)| *name == "chat-recovery"),
        "chat-recovery scene must be registered in scenes::SCENES"
    );

    let make_state = |transport: Arc<CountingTransport>| {
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport, clock);
        let mut state = AppState::with_runtime(runtime);
        state.runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let math = state.math.clone();
        scenes::chat_recovery(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&state.math.0, &math.0));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-recovery"));
        assert_eq!(state.thread_selection_seq, 1);
        assert_eq!(
            state
                .selected_snapshot
                .as_ref()
                .map(|snapshot| snapshot.active_path_turn_ids.clone()),
            Some(vec![
                "turn-recovery-root".to_owned(),
                "turn-recovery-steered".to_owned()
            ])
        );
        assert_eq!(
            state
                .selected_snapshot
                .as_ref()
                .map(|snapshot| snapshot.turns.len()),
            Some(2)
        );
        assert_eq!(
            state.send_error.as_deref(),
            Some("event stream ended before `turn/completed` after 3 event(s)")
        );
        assert_eq!(
            state.draft.text,
            "Newer draft kept after the truncated response."
        );
        assert!(state.turn_state.turns().is_empty());
        assert!(!state.is_selected_streaming());
        assert!(state.running_thread_ids.is_empty());
        assert!(state.awaiting_approval_thread_ids.is_empty());
        state
    };

    let baseline_transport = Arc::new(CountingTransport::default());
    let baseline =
        render_scene_with_on_ready(make_state(baseline_transport.clone()), false).a11y_json();
    assert_eq!(baseline_transport.total_calls(), 0);
    assert_eq!(
        render_scene_with_on_ready(make_state(Arc::new(CountingTransport::default())), false)
            .a11y_json(),
        baseline,
        "chat-recovery scene must be deterministic across runs"
    );

    let root_answer = "Initial partial answer before steering was interrupted.";
    let steered_answer = "The saved steering branch is reconciled after recovery, the newer draft stays in the composer, and Send is enabled after the truncated stream ended.";
    let draft_text = "Newer draft kept after the truncated response.";
    let error_text = "Send failed: event stream ended before `turn/completed` after 3 event(s)";

    for dark in [false, true] {
        let transport = Arc::new(CountingTransport::default());
        let state = make_state(transport.clone());
        let rt = render_scene_with_on_ready(state, dark);
        assert_eq!(
            transport.total_calls(),
            0,
            "chat-recovery scene must stay offline"
        );
        assert!(
            rt.overflow_warnings().is_empty(),
            "chat-recovery scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Chat recovery review",
            "Prepare the chat recovery checklist for a running stream.",
            root_answer,
            "Keep the saved branch and newer draft after the truncated response.",
            steered_answer,
            "Turn interrupted",
            error_text,
            "Enter to send · Shift+Enter for a new line",
        ] {
            assert!(
                text.contains(expected),
                "chat-recovery scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        assert_eq!(occurrences(&text, root_answer), 1, "{text}");
        assert_eq!(occurrences(&text, steered_answer), 1, "{text}");
        assert_eq!(occurrences(&text, error_text), 1, "{text}");
        assert!(!text.contains("Turn running…"), "{text}");
        let root_pos = text
            .find("You: Prepare the chat recovery checklist for a running stream.")
            .expect("root prompt rendered");
        let steered_pos = text
            .find("You: Keep the saved branch and newer draft after the truncated response.")
            .expect("steered prompt rendered");
        assert!(
            root_pos < steered_pos,
            "active branch order must follow the saved path:\n{text}"
        );
        assert!(has_key(&rt, "timeline-turn-turn-recovery-root"));
        assert!(has_key(&rt, "timeline-turn-turn-recovery-steered"));
        let error = find_by_key(&rt, "timeline-send-error");
        assert_eq!(error.role, "status");
        assert_eq!(error.text.as_deref(), Some(error_text));
        let send = find_by_key(&rt, COMPOSER_SEND_KEY);
        assert_eq!(send.label.as_deref(), Some("Send message"));
        assert!(
            send.focusable && !send.disabled,
            "chat-recovery composer Send must be unlocked at dark={dark}"
        );
        assert!(
            !has_key(&rt, COMPOSER_STOP_KEY),
            "chat-recovery scene must not show a Stop control"
        );
        let textbox = rt
            .find_by_role("textbox", "Message composer")
            .expect("recovery composer textbox");
        assert_eq!(textbox.text.as_deref(), Some(draft_text));
        assert_eq!(
            find_by_key(&rt, COMPOSER_NOTE_KEY).text.as_deref(),
            Some("Enter to send · Shift+Enter for a new line")
        );
    }
}

#[test]
fn desktop_steer_conflict_reconciles_then_replaces_branch_and_thread_switch_keeps_both_saved() {
    let fixture = BunChatFixture::start();
    let base_url = fixture.base_url().to_owned();
    let inner = Arc::new(HttpTransport::new(
        Client::new(&base_url).expect("loopback fixture client"),
    ));
    let wrapper = Arc::new(StaleSteerTransport::new(inner));
    let (mut fixture, mut rt, direct) = start_live_ui_with_transport(fixture, wrapper.clone());

    let prompt = "SLOW_TURN initial conflict conversation.";
    let steer_prompt = "STEER_CONTINUE Use sqlite after the desktop conflict.";
    let steered_answer = "Steered continuation partial and completed steering branch.";
    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "slow root turn partial visible before conflict",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live_agent_text(rt, thread_id) == "Slow partial answer before "
            })
        },
    );
    rt.settle();
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("root thread selected");
    let root_turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("root live turn")
        .turn_id
        .clone();
    let old_stream_id = *rt
        .rt
        .state
        .active_streams
        .keys()
        .next()
        .expect("old stream binding");
    let sequence_before_conflict = rt
        .rt
        .state
        .runtime
        .stream_sequence(&thread_id)
        .expect("initial sequence");

    // The desktop UI posts steer through the wrapper, which sends a stale expectedTurnId to the
    // isolated server; the real 409 must flow through the desktop rejection handler.
    rt.focus_composer();
    rt.type_text(steer_prompt);
    rt.plain_enter();
    rt.wait_until(
        "desktop-originated steering conflict visible",
        Duration::from_secs(10),
        |rt| {
            rt.state
                .send_error
                .as_deref()
                .is_some_and(|error| error.contains("409"))
                && rt.state.active_steers.is_empty()
                && rt.state.active_streams.len() == 1
                && rt.state.active_streams.contains_key(&old_stream_id)
                && rt.state.draft.text == steer_prompt
        },
    );
    rt.settle();
    assert_eq!(wrapper.steer_calls(), 1);
    assert_eq!(
        rt.rt.state.runtime.stream_sequence(&thread_id),
        Some(sequence_before_conflict),
        "409 refusal must keep the original stream sequence"
    );
    assert!(rt.rt.state.pending_submissions.is_empty());
    let visible_error = all_text(&rt.rt);
    assert!(
        visible_error.contains("Send failed:") && visible_error.contains("409"),
        "{visible_error}"
    );
    assert_eq!(occurrences(&visible_error, steer_prompt), 1);

    // Additional old output after the refusal still arrives on the preserved reader and sequence.
    fixture.continue_stream();
    rt.wait_until(
        "old reader keeps delivering after desktop conflict",
        Duration::from_secs(10),
        |rt| {
            live_agent_text(rt, &thread_id)
                == "Slow partial answer before additional old output after conflict "
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.active_streams.len(), 1);
    assert!(rt.rt.state.active_streams.contains_key(&old_stream_id));
    assert_eq!(rt.rt.state.draft.text, steer_prompt);
    assert!(rt.rt.state.runtime.stream_sequence(&thread_id).unwrap() > sequence_before_conflict);
    let conflict_text = all_text(&rt.rt);
    assert!(
        conflict_text.contains("additional old output after conflict "),
        "{conflict_text}"
    );
    assert!(conflict_text.contains("409"), "{conflict_text}");

    // A valid desktop steer replaces the reader and branch; its persisted branch must match the
    // rendered transcript after completion.
    rt.focus_composer();
    rt.plain_enter();
    rt.wait_until(
        "valid steering replacement accepted",
        Duration::from_secs(10),
        |rt| {
            rt.state.active_streams.len() == 1
                && !rt.state.active_streams.contains_key(&old_stream_id)
                && rt.state.turn_state.turn(&thread_id).is_some_and(|live| {
                    live.turn_id != root_turn_id
                        && live.status == TurnStatus::Running
                        && live_agent_text(rt, &thread_id) == "Steered continuation partial "
                })
        },
    );
    assert_eq!(wrapper.steer_calls(), 2);
    assert!(rt.rt.state.draft.text.is_empty());
    assert!(rt.rt.state.send_error.is_none());

    let newer_draft = "Draft kept on the replacement branch.";
    rt.focus_composer();
    rt.type_text(newer_draft);
    fixture.continue_stream();
    rt.wait_until(
        "replacement branch reconciled with server",
        Duration::from_secs(10),
        |rt| {
            rt.state.turn_state.turn(&thread_id).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == thread_id
                        && snapshot.active_path_turn_ids.len() == 2
                        && snapshot.turns.iter().any(|turn| {
                            turn.id != root_turn_id
                                && turn.status == TurnStatus::Completed
                                && turn.items.iter().any(|item| {
                                    item.kind == TurnItemKind::AgentMessage
                                        && item.content.text == steered_answer
                                })
                        })
                })
        },
    );
    rt.settle();
    let saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved branch from isolated server");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved));
    assert_eq!(
        saved.active_path_turn_ids,
        vec![root_turn_id.clone(), {
            let steered = saved
                .turns
                .iter()
                .find(|turn| turn.id != root_turn_id)
                .expect("saved steered turn");
            steered.id.clone()
        }]
    );
    let saved_root = saved
        .turns
        .iter()
        .find(|turn| turn.id == root_turn_id)
        .expect("saved root turn");
    let saved_steered = saved
        .turns
        .iter()
        .find(|turn| turn.id != root_turn_id)
        .expect("saved steered turn");
    assert_eq!(saved_root.status, TurnStatus::Interrupted);
    assert_eq!(saved_steered.status, TurnStatus::Completed);
    assert_eq!(
        saved_steered.parent_turn_id.as_deref(),
        Some(root_turn_id.as_str())
    );
    assert_eq!(saved_steered.user_text, steer_prompt);
    assert!(saved_steered.items.iter().any(|item| {
        item.kind == TurnItemKind::AgentMessage && item.content.text == steered_answer
    }));
    let rendered = all_text(&rt.rt);
    assert_eq!(occurrences(&rendered, steered_answer), 1, "{rendered}");
    assert_eq!(
        occurrences(&rendered, &format!("You: {steer_prompt}")),
        1,
        "{rendered}"
    );
    assert_eq!(
        occurrences(&rendered, &format!("You: {prompt}")),
        1,
        "{rendered}"
    );
    for saved_turn in [saved_root, saved_steered] {
        for item in saved_turn
            .items
            .iter()
            .filter(|item| item.kind != TurnItemKind::UserMessage && !item.content.text.is_empty())
        {
            assert!(
                rendered.contains(&item.content.text),
                "rendered transcript must include persisted item {:?}:\n{rendered}",
                item.content.text
            );
        }
    }
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    assert!(!rt.rt.state.is_selected_streaming());
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(send.focusable && !send.disabled);

    // Real thread switching: create a second thread from the UI, then move between both saved
    // conversations; each thread must reload its own persisted transcript and draft.
    rt.click_key("new-chat");
    rt.wait_until("new chat selected", Duration::from_secs(10), |rt| {
        rt.state.selected_thread_id.is_none()
            && rt.state.selected_snapshot.is_none()
            && !rt.state.is_selected_streaming()
    });
    rt.focus_composer();
    rt.type_text("FAST_TURN create the second saved thread");
    rt.plain_enter();
    rt.wait_until(
        "second real thread completed and selected",
        Duration::from_secs(10),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            selected != thread_id
                && rt.state.turn_state.turn(selected).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot.turns.iter().any(|turn| {
                            turn.status == TurnStatus::Completed
                                && turn.items.iter().any(|item| {
                                    item.kind == TurnItemKind::AgentMessage
                                        && item.content.text
                                            == "Fast completed answer for the second thread."
                                })
                        })
                })
        },
    );
    rt.settle();
    let second_thread = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("second thread selected");
    let saved_second = direct
        .get_thread_snapshot(&second_thread)
        .expect("second saved snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved_second));
    let second_text = all_text(&rt.rt);
    assert_eq!(
        occurrences(&second_text, "Fast completed answer for the second thread."),
        1,
        "{second_text}"
    );
    assert!(!second_text.contains(steered_answer), "{second_text}");

    rt.click_key(&thread_row_key(&thread_id));
    rt.wait_until(
        "first real thread reloaded",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(thread_id.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&saved)
                && rt.state.turn_state.turn(&thread_id).is_none()
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, newer_draft);
    let first_text = all_text(&rt.rt);
    assert_eq!(occurrences(&first_text, steered_answer), 1, "{first_text}");
    assert!(!first_text.contains("Fast completed answer for the second thread."));

    rt.click_key(&thread_row_key(&second_thread));
    rt.wait_until(
        "second real thread reloaded",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(second_thread.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&saved_second)
        },
    );
    rt.settle();
    let second_reloaded = all_text(&rt.rt);
    assert_eq!(
        occurrences(
            &second_reloaded,
            "Fast completed answer for the second thread."
        ),
        1,
        "{second_reloaded}"
    );
    assert!(!second_reloaded.contains(steered_answer));
    assert_clean_stop(fixture.stop());
}

#[test]
fn reconnect_switches_production_transport_between_two_loopback_bun_servers() {
    let fixture_a = BunChatFixture::start();
    let fixture_b = BunChatFixture::start();
    let base_a = fixture_a.base_url().to_owned();
    let base_b = fixture_b.base_url().to_owned();
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_clock(clock.clone());
    runtime
        .connect(&base_a)
        .expect("connect production transport to server A");
    assert!(!runtime.has_transport() || runtime.has_transport());
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.startup_suppressed = false;
    let mut rt = TestRuntime::with_on_ready(state, clock);
    wait_live_startup(&mut rt);
    assert_eq!(rt.rt.state.runtime.server_url(), Some(base_a.as_str()));

    rt.focus_composer();
    rt.type_text("FAST_TURN create thread on server A");
    rt.plain_enter();
    rt.wait_until(
        "first thread completed on server A",
        Duration::from_secs(10),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(selected).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot.turns.iter().any(|turn| {
                            turn.status == TurnStatus::Completed
                                && turn.items.iter().any(|item| {
                                    item.kind == TurnItemKind::AgentMessage
                                        && item.content.text
                                            == "Fast completed answer for the second thread."
                                })
                        })
                })
        },
    );
    rt.settle();
    let thread_a = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("thread A selected");
    let key_a = format!("{base_a}|thread:{thread_a}");
    rt.focus_composer();
    rt.type_text("Draft owned by server A");
    assert_eq!(rt.rt.state.draft_key(), key_a);
    assert_eq!(
        rt.rt.state.scoped_drafts.get(&key_a).map(String::as_str),
        Some("Draft owned by server A")
    );

    // Switching origins rebuilds the production HTTP transport and restarts the worker, resets
    // server-specific caches/selection, and preserves the old server's draft under its old key.
    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(&base_b).is_ok());
    });
    rt.wait_until(
        "server B startup ready after origin switch",
        Duration::from_secs(10),
        |rt| {
            rt.state.runtime.server_url() == Some(base_b.as_str())
                && rt.state.runtime.generation() == 2
                && rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.selected_model.is_some()
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.selected_thread_id, None);
    assert_eq!(rt.rt.state.selected_snapshot, None);
    assert!(
        rt.rt
            .state
            .threads
            .as_ref()
            .is_some_and(|threads| threads.is_empty()),
        "server B must expose its own empty thread list, not server A's cache"
    );
    assert_eq!(rt.rt.state.draft.text, "");
    assert_eq!(
        rt.rt.state.scoped_drafts.get(&key_a).map(String::as_str),
        Some("Draft owned by server A")
    );

    rt.focus_composer();
    rt.type_text("FAST_TURN create thread on server B");
    rt.plain_enter();
    rt.wait_until(
        "first thread completed on server B",
        Duration::from_secs(10),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            selected != thread_a
                && rt.state.turn_state.turn(selected).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot
                            .turns
                            .iter()
                            .any(|turn| turn.status == TurnStatus::Completed)
                })
        },
    );
    rt.settle();
    let thread_b = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("thread B selected");
    let direct_a = Client::new(&base_a).expect("direct client A");
    let direct_b = Client::new(&base_b).expect("direct client B");
    let threads_a = direct_a.list_threads().expect("server A threads");
    let threads_b = direct_b.list_threads().expect("server B threads");
    assert_eq!(threads_a.len(), 1, "{threads_a:?}");
    assert_eq!(threads_a[0].id, thread_a);
    assert_eq!(threads_b.len(), 1, "{threads_b:?}");
    assert_eq!(threads_b[0].id, thread_b);

    // Reconnecting back to A restores A's thread list and its origin-scoped draft in memory.
    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(&base_a).is_ok());
    });
    rt.wait_until(
        "server A startup ready after reconnect",
        Duration::from_secs(10),
        |rt| {
            rt.state.runtime.server_url() == Some(base_a.as_str())
                && rt.state.runtime.generation() == 3
                && rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.threads_status == LoadState::Ready
                && rt
                    .state
                    .threads
                    .as_ref()
                    .is_some_and(|threads| threads.iter().any(|thread| thread.id == thread_a))
                && rt.state.selected_model.is_some()
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.selected_thread_id, None);
    assert_eq!(rt.rt.state.draft.text, "");
    rt.click_key(&thread_row_key(&thread_a));
    rt.wait_until(
        "thread A reloaded from server A",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(thread_a.as_str())
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == thread_a && snapshot.turns.len() == 1
                })
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, "Draft owned by server A");
    assert!(
        all_text(&rt.rt).contains("Fast completed answer for the second thread."),
        "{}",
        all_text(&rt.rt)
    );
    assert_clean_stop(fixture_a.stop());
    assert_clean_stop(fixture_b.stop());
}

fn lost_send_snapshot_json() -> String {
    r#"{"thread":{"id":"thread-lost-send","userId":"local","projectId":null,"title":"Lost response send","memoryMode":"full","activeLeafTurnId":"turn-lost-send","createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:05.000Z"},"turns":[{"id":"turn-lost-send","threadId":"thread-lost-send","parentTurnId":null,"clientMessageId":"client-turn-lost-send","userText":"Lost response prompt","status":"completed","route":null,"modelId":"__MODEL__","usage":null,"error":null,"createdAt":"2026-12-16T10:00:00.000Z","completedAt":"2026-12-16T10:00:05.000Z","items":[{"id":"item-lost-send-user","turnId":"turn-lost-send","seq":0,"role":"bubble","kind":"userMessage","content":{"text":"Lost response prompt"},"createdAt":"2026-12-16T10:00:00.000Z"},{"id":"item-lost-send-answer","turnId":"turn-lost-send","seq":1,"role":"bubble","kind":"agentMessage","content":{"text":"Saved answer after lost response."},"createdAt":"2026-12-16T10:00:01.000Z"}],"sources":[],"memoryCitations":[],"attachments":[]}],"activePathTurnIds":["turn-lost-send"]}"#.replace("__MODEL__", MODEL_ID)
}

fn lost_steer_snapshot_json() -> String {
    r#"{"thread":{"id":"thread-lost-steer","userId":"local","projectId":null,"title":"Lost response steer","memoryMode":"full","activeLeafTurnId":"turn-lost-steered","createdAt":"2026-12-16T10:00:00.000Z","updatedAt":"2026-12-16T10:00:06.000Z"},"turns":[{"id":"turn-lost-root","threadId":"thread-lost-steer","parentTurnId":null,"clientMessageId":"client-turn-lost-root","userText":"Initial slow root prompt","status":"interrupted","route":null,"modelId":"__MODEL__","usage":null,"error":null,"createdAt":"2026-12-16T10:00:00.000Z","completedAt":"2026-12-16T10:00:03.000Z","items":[{"id":"item-lost-root-user","turnId":"turn-lost-root","seq":0,"role":"bubble","kind":"userMessage","content":{"text":"Initial slow root prompt"},"createdAt":"2026-12-16T10:00:00.000Z"},{"id":"item-lost-root-answer","turnId":"turn-lost-root","seq":1,"role":"bubble","kind":"agentMessage","content":{"text":"Old partial before lost steer "},"createdAt":"2026-12-16T10:00:01.000Z"}],"sources":[],"memoryCitations":[],"attachments":[]},{"id":"turn-lost-steered","threadId":"thread-lost-steer","parentTurnId":"turn-lost-root","clientMessageId":"client-turn-lost-steered","userText":"Steer prompt lost in transit","status":"completed","route":null,"modelId":"__MODEL__","usage":null,"error":null,"createdAt":"2026-12-16T10:00:04.000Z","completedAt":"2026-12-16T10:00:06.000Z","items":[{"id":"item-lost-steered-user","turnId":"turn-lost-steered","seq":0,"role":"bubble","kind":"userMessage","content":{"text":"Steer prompt lost in transit"},"createdAt":"2026-12-16T10:00:04.000Z"},{"id":"item-lost-steered-answer","turnId":"turn-lost-steered","seq":1,"role":"bubble","kind":"agentMessage","content":{"text":"Saved steered branch after lost response."},"createdAt":"2026-12-16T10:00:05.000Z"}],"sources":[],"memoryCitations":[],"attachments":[]}],"activePathTurnIds":["turn-lost-root","turn-lost-steered"]}"#.replace("__MODEL__", MODEL_ID)
}

fn configure_loopback_thread(state: &mut AppState, thread_id: &str, title: &str) {
    let summary = thread(thread_id, title, None);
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
    state.selected_snapshot = Some(ThreadSnapshot {
        thread: summary,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    });
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = false;
}

fn loopback_transport_for(base_url: &str) -> Arc<dyn Transport> {
    let client = Client::new(base_url).expect("loopback client");
    Arc::new(HttpTransport::new(client))
}

#[test]
fn lost_send_response_reconciles_without_auto_resubmit_and_allows_manual_retry() {
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_handler = Arc::clone(&accepted);
    let reconcile_gate = Gate::new();
    let reconcile_handler = reconcile_gate.clone();
    let snapshot_json = lost_send_snapshot_json();
    let snapshot_handler_json = snapshot_json.clone();
    let server = TestServer::start_with(vec![
        TestResponse::handler(move |_request, stream| {
            accepted_handler.store(true, Ordering::SeqCst);
            drop(stream);
        }),
        TestResponse::handler(move |_request, mut stream| {
            reconcile_handler.wait();
            let _ = send_response(
                &mut stream,
                &CannedResponse::json(200, snapshot_handler_json.clone()),
            );
        }),
        TestResponse::Canned(CannedResponse::json(
            409,
            r#"{"error":"ConflictError","message":"Manual retry refused"}"#,
        )),
    ]);
    let base_url = server.base_url();
    let transport = loopback_transport_for(&base_url);
    let (mut state, clock) = live_state_with_transport(&base_url, transport);
    configure_loopback_thread(&mut state, "thread-lost-send", "Lost response send");
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Lost response prompt");
    rt.plain_enter();

    rt.wait_until(
        "ambiguous send failure blocks for reconciliation",
        Duration::from_secs(10),
        |rt| {
            rt.state.send_error.is_some()
                && rt
                    .state
                    .reconcile_blocked_scopes
                    .contains(&rt.state.draft_key())
                && !rt.state.pending_reconciliations.is_empty()
        },
    );
    wait_for_recorded_requests(&mut rt, &server, 2);
    rt.settle();
    assert!(accepted.load(Ordering::SeqCst));
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thread-lost-send/turns");
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, "/api/threads/thread-lost-send");
    assert_eq!(rt.rt.state.draft.text, "Lost response prompt");
    assert!(rt.rt.state.pending_submissions.is_empty());
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(send.disabled && !send.focusable);
    let last_submit = rt
        .rt
        .state
        .last_submit_intent
        .as_ref()
        .map(|intent| intent.submit_id);
    rt.plain_enter();
    rt.settle();
    assert_eq!(
        server.request_count(),
        2,
        "blocked duplicates send no write"
    );
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        last_submit
    );

    reconcile_gate.open();
    rt.wait_until(
        "reconciled saved answer unblocks send",
        Duration::from_secs(10),
        |rt| {
            !rt.state
                .reconcile_blocked_scopes
                .contains(&rt.state.draft_key())
                && rt.state.pending_reconciliations.is_empty()
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.turns.iter().any(|turn| {
                        turn.id == "turn-lost-send" && turn.status == TurnStatus::Completed
                    })
                })
        },
    );
    rt.settle();
    assert_eq!(server.request_count(), 2, "never auto-resubmit the prompt");
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        1
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Saved answer after lost response."), "{text}");
    assert!(text.contains("Send failed:"), "{text}");
    assert_eq!(rt.rt.state.draft.text, "Lost response prompt");
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(!send.disabled && send.focusable);

    rt.focus_composer();
    rt.type_text(" manual retry");
    rt.plain_enter();
    rt.wait_until(
        "manual retry definite 409 visible",
        Duration::from_secs(10),
        |rt| {
            rt.state
                .send_error
                .as_deref()
                .is_some_and(|error| error.contains("409"))
        },
    );
    wait_for_recorded_requests(&mut rt, &server, 3);
    rt.settle();
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.method == "POST")
            .count(),
        2
    );
    assert_eq!(server.request_count(), 3);
    assert!(rt.rt.state.reconcile_blocked_scopes.is_empty());
    assert_eq!(rt.rt.state.draft.text, "Lost response prompt manual retry");
}

#[test]
fn lost_steer_response_reconciles_branch_without_auto_resubmit_and_keeps_draft() {
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_handler = Arc::clone(&accepted);
    let reconcile_gate = Gate::new();
    let reconcile_handler = reconcile_gate.clone();
    let reconcile_handler_second = reconcile_gate.clone();
    let old_stream_release = Gate::new();
    let old_handler = old_stream_release.clone();
    let old_release_steer = old_stream_release.clone();
    let partial = "Old partial before lost steer ";
    let initial_events = sse_bytes(&[
        ev_started("thread-lost-steer", "turn-lost-root"),
        ev_item_started(
            "thread-lost-steer",
            "turn-lost-root",
            "itm-lost-root",
            "agentMessage",
        ),
        ev_delta(
            "thread-lost-steer",
            "turn-lost-root",
            "itm-lost-root",
            partial,
        ),
    ]);
    let terminal_event = sse_bytes(&[
        r#"{"type":"turn/completed","threadId":"thread-lost-steer","turnId":"turn-lost-root","status":"interrupted"}"#.to_owned(),
    ]);
    let snapshot_json = lost_steer_snapshot_json();
    let snapshot_reconcile_json = snapshot_json.clone();
    let snapshot_refresh_json = snapshot_json.clone();
    let server = TestServer::start_with(vec![
        TestResponse::streaming(200, "text/event-stream", move |mut writer| {
            let _ = writer.write_chunk(&initial_events);
            old_handler.wait();
            let _ = writer.write_chunk(&terminal_event);
            let _ = writer.finish();
        }),
        TestResponse::handler(move |_request, stream| {
            accepted_handler.store(true, Ordering::SeqCst);
            old_release_steer.open();
            drop(stream);
        }),
        TestResponse::handler(move |_request, mut stream| {
            reconcile_handler.wait();
            let _ = send_response(
                &mut stream,
                &CannedResponse::json(200, snapshot_reconcile_json.clone()),
            );
        }),
        TestResponse::handler(move |_request, mut stream| {
            reconcile_handler_second.wait();
            let _ = send_response(
                &mut stream,
                &CannedResponse::json(200, snapshot_refresh_json.clone()),
            );
        }),
    ]);
    let base_url = server.base_url();
    let transport = loopback_transport_for(&base_url);
    let (mut state, clock) = live_state_with_transport(&base_url, transport);
    configure_loopback_thread(&mut state, "thread-lost-steer", "Lost response steer");
    let mut rt = TestRuntime::new(state, clock);
    rt.focus_composer();
    rt.type_text("Initial slow root prompt");
    rt.plain_enter();
    rt.wait_until(
        "slow root partial visible before lost steer",
        Duration::from_secs(10),
        |rt| {
            rt.state
                .turn_state
                .turn("thread-lost-steer")
                .is_some_and(|live| {
                    live.turn_id == "turn-lost-root"
                        && live.status == TurnStatus::Running
                        && !live.completion_received()
                        && live_agent_text(rt, "thread-lost-steer") == partial
                })
        },
    );
    rt.settle();
    let old_stream_id = *rt
        .rt
        .state
        .active_streams
        .keys()
        .next()
        .expect("old stream request");
    let sequence_before = rt
        .rt
        .state
        .runtime
        .stream_sequence("thread-lost-steer")
        .expect("old sequence");

    let steer_prompt = "Steer prompt lost in transit";
    rt.focus_composer();
    rt.type_text(steer_prompt);
    rt.plain_enter();
    rt.wait_until(
        "lost steer response blocked for reconciliation",
        Duration::from_secs(10),
        |rt| {
            rt.state.send_error.is_some()
                && rt.state.active_steers.is_empty()
                && rt
                    .state
                    .reconcile_blocked_scopes
                    .contains(&rt.state.draft_key())
                && !rt.state.pending_reconciliations.is_empty()
        },
    );
    wait_for_recorded_requests(&mut rt, &server, 4);
    rt.settle();
    assert!(accepted.load(Ordering::SeqCst));
    let requests = server.requests();
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thread-lost-steer/turns");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/threads/thread-lost-steer/steer");
    assert!(
        requests[1]
            .body_text()
            .contains(r#""expectedTurnId":"turn-lost-root""#)
    );
    assert_eq!(requests[2].method, "GET");
    assert_eq!(requests[2].target, "/api/threads/thread-lost-steer");
    assert_eq!(rt.rt.state.draft.text, steer_prompt);
    assert!(rt.rt.state.pending_submissions.is_empty());
    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert!(send.disabled && !send.focusable);
    rt.plain_enter();
    rt.settle();
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.target.ends_with("/steer"))
            .count(),
        1,
        "no steer is automatically resubmitted while blocked"
    );
    assert_eq!(server.request_count(), 4);

    reconcile_gate.open();
    rt.wait_until(
        "lost steer reconciliation settles branch",
        Duration::from_secs(10),
        |rt| {
            !rt.state
                .reconcile_blocked_scopes
                .contains(&rt.state.draft_key())
                && rt.state.pending_reconciliations.is_empty()
                && rt.state.pending_snapshot_refreshes.is_empty()
                && rt.state.turn_state.turn("thread-lost-steer").is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == "thread-lost-steer"
                        && snapshot.active_path_turn_ids
                            == vec!["turn-lost-root".to_owned(), "turn-lost-steered".to_owned()]
                        && snapshot.turns.iter().any(|turn| {
                            turn.id == "turn-lost-steered"
                                && turn.status == TurnStatus::Completed
                                && turn.items.iter().any(|item| {
                                    item.kind == TurnItemKind::AgentMessage
                                        && item.content.text
                                            == "Saved steered branch after lost response."
                                })
                        })
                })
        },
    );
    rt.settle();
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Saved steered branch after lost response."),
        "{text}"
    );
    assert_eq!(
        occurrences(&text, "Saved steered branch after lost response."),
        1,
        "{text}"
    );
    assert_eq!(rt.rt.state.draft.text, steer_prompt);
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.target.ends_with("/steer"))
            .count(),
        1,
        "reconciliation never resubmits steering automatically"
    );
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|request| request.target.ends_with("/turns"))
            .count(),
        1
    );
    assert!(
        rt.rt
            .state
            .runtime
            .stream_sequence("thread-lost-steer")
            .unwrap()
            >= sequence_before
    );
    let _ = old_stream_id;
}

#[test]
fn answer_replacement_against_isolated_bun_server_discards_provisional_and_matches_saved_state() {
    let (mut fixture, mut rt, direct) = start_live_ui();
    rt.click_key(COMPOSER_VERIFY_KEY);
    assert!(
        rt.rt.state.verify,
        "verification must be enabled for repair"
    );
    let prompt =
        "REPLACE_TURN Give a comprehensive replacement answer for the architecture review.";
    let corrected = "Corrected final answer after genuine replacement.";
    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "provisional draft visible before replacement verification",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live_agent_text(rt, thread_id)
                        .contains("Provisional draft that must disappear after replacement.")
            })
        },
    );
    rt.settle();
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("thread selected for replacement");
    let live_turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("live provisional turn")
        .turn_id
        .clone();
    let provisional_text = all_text(&rt.rt);
    assert!(
        provisional_text.contains("Provisional draft that must disappear after replacement."),
        "{provisional_text}"
    );
    assert!(
        !provisional_text.contains("STALE_SUFFIX"),
        "{provisional_text}"
    );

    fixture.continue_stream();
    rt.wait_until(
        "genuine replacement reconciled with saved state",
        Duration::from_secs(10),
        |rt| {
            rt.state.turn_state.turn(&thread_id).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == thread_id
                        && snapshot.turns.iter().any(|turn| {
                            turn.id == live_turn_id
                                && turn.status == TurnStatus::Completed
                                && turn.items.iter().any(|item| {
                                    item.kind == TurnItemKind::AgentMessage
                                        && item.content.text == corrected
                                })
                        })
                })
        },
    );
    rt.settle();
    // Advance enough frames that any old scheduled prose that was not discarded would reappear.
    for _ in 0..80 {
        rt.frame();
    }
    rt.settle();

    let saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("fetch saved replaced snapshot from Bun fixture");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved));
    let saved_turn = saved
        .turns
        .iter()
        .find(|turn| turn.id == live_turn_id)
        .expect("saved replaced turn");
    assert_eq!(saved_turn.status, TurnStatus::Completed);
    assert!(
        saved_turn.items.iter().any(|item| {
            item.kind == TurnItemKind::AgentMessage && item.content.text == corrected
        })
    );
    for item in &saved_turn.items {
        assert!(
            !item.content.text.contains("Provisional draft")
                && !item.content.text.contains("STALE_SUFFIX"),
            "saved replaced turn must not retain provisional prose: {:?}",
            item.content.text
        );
    }
    let rendered = all_text(&rt.rt);
    assert_eq!(occurrences(&rendered, corrected), 1, "{rendered}");
    assert!(!rendered.contains("Provisional draft"), "{rendered}");
    assert!(!rendered.contains("STALE_SUFFIX"), "{rendered}");
    assert!(!rendered.contains("Turn running…"), "{rendered}");
    assert!(!rt.rt.state.is_selected_streaming());
    assert_clean_stop(fixture.stop());
}

#[test]
fn thread_switch_while_real_turn_streams_preserves_background_completion_and_both_saved_states() {
    let (mut fixture, mut rt, direct) = start_live_ui();
    let first_prompt = "Background streaming prompt for the first thread.";
    let first_answer = "Visible delta before completion and saved final answer.";
    let second_prompt = "FAST_TURN create second thread while the first is still streaming.";
    let second_answer = "Fast completed answer for the second thread.";
    rt.focus_composer();
    rt.type_text(first_prompt);
    rt.plain_enter();
    rt.wait_until(
        "first real turn streaming partial before switch",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live_agent_text(rt, thread_id) == "Visible delta before completion "
            })
        },
    );
    rt.settle();
    let first_thread = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("first thread selected");
    let first_turn = rt
        .rt
        .state
        .turn_state
        .turn(&first_thread)
        .expect("first live turn")
        .turn_id
        .clone();

    rt.click_key("new-chat");
    rt.wait_until(
        "new chat selected while first turn continues streaming",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.is_none()
                && rt.state.turn_state.turn(&first_thread).is_some_and(|live| {
                    live.turn_id == first_turn && live.status == TurnStatus::Running
                })
        },
    );
    rt.focus_composer();
    rt.type_text(second_prompt);
    rt.plain_enter();
    rt.wait_until(
        "second thread completes while first turn still streams",
        Duration::from_secs(10),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            selected != first_thread
                && rt.state.turn_state.turn(&first_thread).is_some_and(|live| {
                    live.turn_id == first_turn && live.status == TurnStatus::Running
                })
                && rt.state.turn_state.turn(selected).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot.turns.iter().any(|turn| {
                            turn.status == TurnStatus::Completed
                                && turn.items.iter().any(|item| {
                                    item.kind == TurnItemKind::AgentMessage
                                        && item.content.text == second_answer
                                })
                        })
                })
        },
    );
    rt.settle();
    let second_thread = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("second thread selected");
    let saved_second = direct
        .get_thread_snapshot(&second_thread)
        .expect("saved second snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved_second));

    fixture.continue_stream();
    rt.wait_until(
        "background first thread completes and reconciles while second remains selected",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(second_thread.as_str())
                && rt.state.turn_state.turn(&first_thread).is_none()
                && rt.state.pending_snapshot_refreshes.is_empty()
        },
    );
    rt.settle();
    let while_second = all_text(&rt.rt);
    assert_eq!(
        occurrences(&while_second, second_answer),
        1,
        "{while_second}"
    );
    assert!(
        !while_second.contains("and saved final answer."),
        "{while_second}"
    );
    let saved_first = direct
        .get_thread_snapshot(&first_thread)
        .expect("saved first snapshot after background completion");
    let saved_first_turn = saved_first
        .turns
        .iter()
        .find(|turn| turn.id == first_turn)
        .expect("saved first turn");
    assert_eq!(saved_first_turn.status, TurnStatus::Completed);
    assert!(saved_first_turn.items.iter().any(|item| {
        item.kind == TurnItemKind::AgentMessage && item.content.text == first_answer
    }));

    rt.click_key(&thread_row_key(&first_thread));
    rt.wait_until(
        "first thread reloaded after streaming switch",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(first_thread.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&saved_first)
                && rt.state.turn_state.turn(&first_thread).is_none()
        },
    );
    rt.settle();
    let first_text = all_text(&rt.rt);
    assert_eq!(occurrences(&first_text, first_answer), 1, "{first_text}");
    assert_eq!(
        occurrences(&first_text, &format!("You: {first_prompt}")),
        1,
        "{first_text}"
    );
    assert!(!first_text.contains(second_answer), "{first_text}");

    rt.click_key(&thread_row_key(&second_thread));
    rt.wait_until(
        "second thread reloaded after switching back",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(second_thread.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&saved_second)
        },
    );
    rt.settle();
    let second_text = all_text(&rt.rt);
    assert_eq!(occurrences(&second_text, second_answer), 1, "{second_text}");
    assert_eq!(
        occurrences(&second_text, &format!("You: {second_prompt}")),
        1,
        "{second_text}"
    );
    assert!(!second_text.contains(first_answer), "{second_text}");
    assert_clean_stop(fixture.stop());
}
