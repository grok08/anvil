mod support;

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    McpServerStatus, McpTransport as WireTransport, McpTrust, ModelCatalog,
    ResolveToolApprovalRequest, ThreadSnapshot, ThreadSummary,
};
use anvil_client::protocol::events::ToolApprovalDecision;
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes;
use anvil_desktop::views::answer::{approval_action_key, approval_card_key};
use anvil_desktop::views::dialogs::mcp::{
    MCP_DIALOG_CLOSE_KEY, MCP_DIALOG_EMPTY_KEY, MCP_DIALOG_ERROR_KEY, MCP_DIALOG_HELP_KEY,
    MCP_DIALOG_KEY, MCP_DIALOG_LIST_KEY, MCP_DIALOG_LOADING_KEY, MCP_DIALOG_RELOAD_KEY,
    MCP_DIALOG_SUMMARY_KEY, MCP_DIALOG_TITLE_KEY, mcp_server_key, mcp_server_toggle_key,
    mcp_server_tool_key, mcp_server_trust_ask_key, mcp_server_trust_auto_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::MCP_SETTINGS_TRIGGER_KEY;
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, FakeClock, HttpTransport, RuntimeState, Transport,
};
use anvil_desktop::{app, app_spec};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_ID: &str = "thread-mcp-settings";
const APPROVAL_ID: &str = "apr_mcp_live";

fn lock_mcp_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn server(
    name: &str,
    transport: WireTransport,
    enabled: bool,
    connected: bool,
    trust: McpTrust,
    tools: &[&str],
    error: Option<&str>,
) -> McpServerStatus {
    McpServerStatus {
        name: name.to_owned(),
        transport,
        enabled,
        connected,
        trust,
        tool_count: tools.len() as u32,
        tools: tools.iter().map(|tool| (*tool).to_owned()).collect(),
        error: error.map(str::to_owned),
    }
}

fn filesystem() -> McpServerStatus {
    server(
        "filesystem",
        WireTransport::Stdio,
        true,
        true,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    )
}

fn thread_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: "MCP settings review".to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: None,
        created_at: "2026-12-18T09:00:00.000Z".to_owned(),
        updated_at: "2026-12-18T09:00:00.000Z".to_owned(),
    }
}

fn empty_snapshot(summary: ThreadSummary) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: summary,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    }
}

fn servers_json(servers: &[McpServerStatus]) -> String {
    let items = servers
        .iter()
        .map(|server| {
            let transport = match server.transport {
                WireTransport::Stdio => "stdio",
                WireTransport::Http => "http",
            };
            let trust = match server.trust {
                McpTrust::Ask => "ask",
                McpTrust::Auto => "auto",
            };
            let tools = server
                .tools
                .iter()
                .map(|tool| format!("\"{tool}\""))
                .collect::<Vec<_>>()
                .join(",");
            let error = match &server.error {
                Some(error) => format!(",\"error\":\"{error}\""),
                None => String::new(),
            };
            format!(
                r#"{{"name":"{}","transport":"{transport}","enabled":{},"connected":{},"trust":"{trust}","toolCount":{},"tools":[{tools}]{error}}}"#,
                server.name, server.enabled, server.connected, server.tool_count
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(r#"{{"servers":[{items}]}}"#)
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

struct McpStep {
    gate: Option<Arc<Gate>>,
    result: Result<Vec<McpServerStatus>, &'static str>,
}

#[derive(Default)]
struct McpTransportState {
    list_steps: VecDeque<McpStep>,
    reload_steps: VecDeque<McpStep>,
    list_calls: usize,
    reload_calls: usize,
    other_calls: usize,
    approval_calls: Vec<(String, String, ResolveToolApprovalRequest)>,
    approval_results: VecDeque<Result<bool, &'static str>>,
}

#[derive(Clone, Default)]
struct McpTransport {
    state: Arc<Mutex<McpTransportState>>,
}

impl std::fmt::Debug for McpTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("McpTransport")
            .field("list_calls", &state.list_calls)
            .field("reload_calls", &state.reload_calls)
            .field("other_calls", &state.other_calls)
            .finish()
    }
}

impl McpTransport {
    fn push_list_ok(&self, servers: Vec<McpServerStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_steps
            .push_back(McpStep {
                gate: None,
                result: Ok(servers),
            });
    }

    fn push_list_gated(&self, gate: Arc<Gate>, result: Result<Vec<McpServerStatus>, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_steps
            .push_back(McpStep {
                gate: Some(gate),
                result,
            });
    }

    fn push_list_error(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_steps
            .push_back(McpStep {
                gate: None,
                result: Err(reason),
            });
    }

    fn push_reload_ok(&self, servers: Vec<McpServerStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .reload_steps
            .push_back(McpStep {
                gate: None,
                result: Ok(servers),
            });
    }

    fn push_reload_gated(
        &self,
        gate: Arc<Gate>,
        result: Result<Vec<McpServerStatus>, &'static str>,
    ) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .reload_steps
            .push_back(McpStep {
                gate: Some(gate),
                result,
            });
    }

    fn push_approval(&self, result: Result<bool, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_results
            .push_back(result);
    }

    fn list_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_calls
    }

    fn reload_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .reload_calls
    }

    fn other_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls
    }

    fn approval_calls(&self) -> Vec<(String, String, ResolveToolApprovalRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_calls
            .clone()
    }
}

fn unsupported(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

fn other_call(state: &mut McpTransportState) -> Result<(), ClientError> {
    state.other_calls += 1;
    Err(unsupported(
        "mcpStatus",
        "unexpected chat/startup transport call",
    ))
}

impl Transport for McpTransport {
    fn health(&self) -> Result<Health, ClientError> {
        other_call(&mut self.state.lock().unwrap_or_else(|error| error.into_inner()))?;
        unreachable!()
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        other_call(&mut self.state.lock().unwrap_or_else(|error| error.into_inner()))?;
        unreachable!()
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        other_call(&mut self.state.lock().unwrap_or_else(|error| error.into_inner()))?;
        unreachable!()
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        other_call(&mut self.state.lock().unwrap_or_else(|error| error.into_inner()))?;
        unreachable!()
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        other_call(&mut self.state.lock().unwrap_or_else(|error| error.into_inner()))?;
        unreachable!()
    }

    fn list_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.list_calls += 1;
            state.list_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("mcpList", "no scripted MCP list response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result.map_err(|reason| unsupported("mcpList", reason))
    }

    fn reload_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.reload_calls += 1;
            state.reload_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("mcpReload", "no scripted MCP reload response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("mcpReload", reason))
    }

    fn resolve_tool_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.approval_calls.push((
            thread_id.to_owned(),
            approval_id.to_owned(),
            request.clone(),
        ));
        state
            .approval_results
            .pop_front()
            .ok_or_else(|| unsupported("resolveToolApproval", "no scripted approval response"))?
            .map_err(|reason| unsupported("resolveToolApproval", reason))
    }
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
                    "timed out waiting for {label}; mcp_open={} mcp_status={:?} pending_mcp={} generation={} servers={}",
                    self.rt.state.mcp_settings.open,
                    self.rt.state.mcp_settings.status,
                    self.rt.state.pending_mcp_requests.len(),
                    self.rt.state.mcp_settings.request_generation,
                    self.rt
                        .state
                        .mcp_settings
                        .servers
                        .as_ref()
                        .map_or(0, Vec::len),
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

fn base_state<T: Transport + 'static>(
    transport: Arc<T>,
    selected_thread: Option<ThreadSummary>,
    snapshot: Option<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic MCP test transport");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    let threads = selected_thread
        .as_ref()
        .map(|summary| vec![summary.clone()])
        .unwrap_or_default();
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    if let Some(summary) = selected_thread {
        state.selected_thread_id = Some(summary.id.clone());
        state.thread_selection_seq = 1;
    }
    if let Some(snapshot) = snapshot {
        state.selected_thread_id = Some(snapshot.thread.id.clone());
        state.thread_selection_seq = 1;
        state.selected_snapshot = Some(snapshot);
        state.snapshot_status = LoadState::Ready;
    }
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

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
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

fn assert_panel_exposes_explicit_controls(rt: &Runtime<AppState>) {
    let panel = find_by_key(rt, MCP_DIALOG_KEY);
    assert_eq!(panel.role, "dialog");
    let prefix = format!("{}/", panel.path);
    let mut button_keys = rt
        .elements()
        .into_iter()
        .filter(|element| element.path.starts_with(&prefix) && element.role == "button")
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    button_keys.sort();
    let mut expected = vec![
        MCP_DIALOG_CLOSE_KEY.to_owned(),
        MCP_DIALOG_RELOAD_KEY.to_owned(),
    ];
    if let Some(servers) = rt.state.mcp_settings.servers.as_ref() {
        for server in servers {
            expected.push(mcp_server_toggle_key(&server.name));
            expected.push(mcp_server_trust_ask_key(&server.name));
            expected.push(mcp_server_trust_auto_key(&server.name));
        }
    }
    expected.sort();
    expected.dedup();
    assert_eq!(
        button_keys, expected,
        "MCP dialog must expose only Close/Reload plus explicit per-server enable and trust controls"
    );
}

fn assert_no_blocking_dialog_overlay(rt: &Runtime<AppState>) {
    assert!(!has_key(rt, MCP_DIALOG_KEY), "closed dialog must unmount");
    assert!(
        rt.elements()
            .iter()
            .all(|element| element.role != "dialog" && element.role != "alertdialog"),
        "closed settings dialog must leave no dialog/overlay role behind"
    );
    assert!(
        rt.elements()
            .iter()
            .filter_map(|element| element.key.as_deref())
            .all(|key| !key.contains("overlay") && !key.contains("backdrop")),
        "closed dialog must not leave an invisible overlay key"
    );
}

fn open_dialog_from_topbar(rt: &mut TestRuntime) {
    rt.focus_in("topbar", MCP_SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
}

fn wait_ready(rt: &mut TestRuntime) {
    rt.wait_until("MCP settings ready", |state| {
        state.mcp_settings.open
            && state.mcp_settings.status == LoadState::Ready
            && state.pending_mcp_requests.is_empty()
    });
}

fn route_to(thread_id: &str, turn_id: &str) -> String {
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"msg-{turn_id}","route":{{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}}}"#
    )
}

fn seed_live_approval(state: &mut AppState, thread_id: &str, turn_id: &str) {
    let raw = format!(
        "data: {}\n\ndata: {{\"type\":\"tool/approvalRequired\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"itemId\":\"itm-mcp-approval-tool\",\"approvalId\":\"{APPROVAL_ID}\",\"server\":\"filesystem\",\"toolName\":\"write_file\",\"argsPreview\":\"write notes.md\",\"reason\":\"Writes outside the workspace\"}}\n\ndata: {{\"type\":\"item/started\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"itemId\":\"itm-mcp-approval-answer\",\"role\":\"bubble\",\"itemKind\":\"agentMessage\"}}\n\ndata: {{\"type\":\"turn/completed\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"status\":\"completed\"}}\n\n",
        route_to(thread_id, turn_id)
    );
    let mut events = Vec::new();
    anvil_client::read_events(raw.as_bytes(), |event| events.push(event))
        .expect("approval seed events parse");
    let keep = events.len().saturating_sub(1);
    let mut seq = 0u64;
    for event in events.into_iter().take(keep) {
        seq += 1;
        state.turn_state.apply_event(thread_id, seq, &event);
    }
    assert!(state.turn_state.turn(thread_id).is_some());
    assert!(state.turn_state.has_pending_approvals(thread_id));
}

#[test]
fn client_mcp_list_and_reload_use_exact_routes_and_never_patch() {
    let _guard = lock_mcp_test();
    let listed = filesystem();
    let reloaded = server(
        "remote-docs",
        WireTransport::Http,
        true,
        false,
        McpTrust::Auto,
        &[],
        Some("offline"),
    );
    let server = TestServer::start(vec![
        CannedResponse::json(200, servers_json(&[listed])),
        CannedResponse::json(200, servers_json(&[reloaded])),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let listed = client.list_mcp_servers().expect("list MCP servers");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "filesystem");
    assert_eq!(listed[0].transport, WireTransport::Stdio);
    assert_eq!(listed[0].trust, McpTrust::Ask);
    assert_eq!(listed[0].tool_count, 2);
    assert_eq!(listed[0].tools, vec!["read_file", "write_file"]);

    let reload = client.reload_mcp_servers().expect("reload MCP servers");
    assert_eq!(reload.len(), 1);
    assert_eq!(reload[0].name, "remote-docs");
    assert_eq!(reload[0].transport, WireTransport::Http);
    assert_eq!(reload[0].trust, McpTrust::Auto);
    assert_eq!(reload[0].error.as_deref(), Some("offline"));

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/mcp/servers");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/mcp/reload");
    assert!(
        requests.iter().all(|request| request.method != "PATCH"
            && request.method != "PUT"
            && request.method != "DELETE"),
        "MCP list/reload must not issue mutation requests: {requests:?}"
    );
}

#[test]
fn loopback_dialog_list_and_reload_use_only_get_and_post_routes() {
    let _guard = lock_mcp_test();
    let updated = server(
        "remote-docs",
        WireTransport::Http,
        true,
        false,
        McpTrust::Auto,
        &["search_docs"],
        None,
    );
    let server = TestServer::start(vec![
        CannedResponse::json(200, servers_json(&[filesystem()])),
        CannedResponse::json(200, servers_json(&[updated])),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let transport = Arc::new(HttpTransport::new(client));
    let (state, clock) = base_state(transport, None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(!has_key(&rt.rt, &mcp_server_key("remote-docs")));

    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    rt.wait_until("loopback MCP reload ready", |state| {
        state.mcp_settings.status == LoadState::Ready
            && state.pending_mcp_requests.is_empty()
            && state
                .mcp_settings
                .servers
                .as_ref()
                .is_some_and(|servers| servers.len() == 1 && servers[0].name == "remote-docs")
    });
    rt.settle();
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert!(!has_key(&rt.rt, &mcp_server_key("filesystem")));
    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/mcp/servers");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/mcp/reload");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "PATCH")
            .count(),
        0,
        "09.01 must never PATCH MCP server state"
    );
    viewport_has_no_overflow(&rt.rt, "loopback MCP dialog");
}

#[test]
fn none_configured_shows_empty_state_only_after_on_demand_list() {
    let _guard = lock_mcp_test();
    let transport = Arc::new(McpTransport::default());
    transport.push_list_ok(Vec::new());
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert_eq!(
        transport.list_calls(),
        0,
        "MCP servers must not load until the dialog is opened"
    );
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.reload_calls(), 0);
    assert_eq!(transport.other_calls(), 0);
    assert!(has_key(&rt.rt, MCP_DIALOG_EMPTY_KEY));
    assert!(!has_key(&rt.rt, MCP_DIALOG_LIST_KEY));
    assert!(!has_key(&rt.rt, MCP_DIALOG_ERROR_KEY));
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_SUMMARY_KEY).text.as_deref(),
        Some("0 / 0 connected")
    );
    let rendered = all_text(&rt.rt);
    assert!(
        rendered.contains("No MCP servers configured yet."),
        "{rendered}"
    );
    assert!(
        rendered.contains("Config file: ~/.anvil/mcp.json"),
        "{rendered}"
    );
    assert_panel_exposes_explicit_controls(&rt.rt);
    viewport_has_no_overflow(&rt.rt, "empty MCP dialog");
}

#[test]
fn disconnected_connected_error_and_disabled_servers_render_required_fields() {
    let _guard = lock_mcp_test();
    let transport = Arc::new(McpTransport::default());
    transport.push_list_ok(vec![
        filesystem(),
        server(
            "remote-docs",
            WireTransport::Http,
            true,
            false,
            McpTrust::Auto,
            &[],
            None,
        ),
        server(
            "issue-tracker",
            WireTransport::Http,
            true,
            false,
            McpTrust::Ask,
            &[],
            Some("spawn failed: command not found"),
        ),
        server(
            "paused-shell",
            WireTransport::Stdio,
            false,
            false,
            McpTrust::Ask,
            &[],
            None,
        ),
    ]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    let rendered = all_text(&rt.rt);
    for expected in [
        "MCP servers",
        "1 / 4 connected",
        "filesystem",
        "Transport: stdio",
        "Enabled",
        "Connected",
        "Trust: ask",
        "Tools: 2",
        "read_file",
        "write_file",
        "remote-docs",
        "Transport: http",
        "Disconnected",
        "Trust: auto",
        "Tools: 0",
        "issue-tracker",
        "Error",
        "Server error: spawn failed: command not found",
        "paused-shell",
        "Disabled",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}:\n{rendered}"
        );
    }
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(has_key(&rt.rt, &mcp_server_tool_key("filesystem", 0)));
    assert!(has_key(&rt.rt, &mcp_server_tool_key("filesystem", 1)));
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert!(has_key(&rt.rt, &mcp_server_key("issue-tracker")));
    assert!(has_key(&rt.rt, &mcp_server_key("paused-shell")));
    assert_eq!(
        subtree_text(
            &rt.rt,
            &format!("{}-connection", mcp_server_key("remote-docs"))
        ),
        "Disconnected"
    );
    assert_eq!(
        subtree_text(
            &rt.rt,
            &format!("{}-connection", mcp_server_key("issue-tracker"))
        ),
        "Error"
    );
    assert_eq!(
        subtree_text(
            &rt.rt,
            &format!("{}-enabled", mcp_server_key("paused-shell"))
        ),
        "Disabled"
    );
    assert!(!has_key(&rt.rt, MCP_DIALOG_EMPTY_KEY));
    assert!(!has_key(&rt.rt, MCP_DIALOG_ERROR_KEY));
    assert_panel_exposes_explicit_controls(&rt.rt);
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.reload_calls(), 0);
    assert_eq!(transport.other_calls(), 0);
    assert!(!has_key(
        &rt.rt,
        &format!("{}-error", mcp_server_key("remote-docs"))
    ));
    assert!(has_key(
        &rt.rt,
        &format!("{}-error", mcp_server_key("issue-tracker"))
    ));
}

#[test]
fn failed_initial_list_shows_error_without_empty_state_and_reload_recovers() {
    let _guard = lock_mcp_test();
    let transport = Arc::new(McpTransport::default());
    transport.push_list_error("mcp list failed");
    transport.push_reload_ok(vec![filesystem()]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    rt.wait_until("initial MCP error visible", |state| {
        state.mcp_settings.open
            && matches!(state.mcp_settings.status, LoadState::Failed(_))
            && state.pending_mcp_requests.is_empty()
    });
    let error_text = find_by_key(&rt.rt, MCP_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(
        error_text.contains("Could not load MCP servers"),
        "{error_text}"
    );
    assert!(error_text.contains("mcp list failed"), "{error_text}");
    assert!(!has_key(&rt.rt, MCP_DIALOG_EMPTY_KEY));
    assert!(!has_key(&rt.rt, MCP_DIALOG_LIST_KEY));
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_SUMMARY_KEY).text.as_deref(),
        Some("Not loaded")
    );
    let reload = find_by_key(&rt.rt, MCP_DIALOG_RELOAD_KEY);
    assert!(reload.focusable && !reload.disabled, "{reload:?}");
    assert_panel_exposes_explicit_controls(&rt.rt);

    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    wait_ready(&mut rt);
    assert!(!has_key(&rt.rt, MCP_DIALOG_ERROR_KEY));
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.reload_calls(), 1);
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn failed_reload_retains_last_usable_list_then_replaces_entire_list_on_success() {
    let _guard = lock_mcp_test();
    let transport = Arc::new(McpTransport::default());
    let remote = server(
        "remote-docs",
        WireTransport::Http,
        true,
        false,
        McpTrust::Auto,
        &[],
        None,
    );
    let replacement = server(
        "docs-only",
        WireTransport::Http,
        true,
        true,
        McpTrust::Auto,
        &["search_docs"],
        None,
    );
    transport.push_list_ok(vec![filesystem(), remote]);
    let gate = Gate::new();
    {
        let mut state = transport
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.reload_steps.clear();
        state.reload_steps.push_back(McpStep {
            gate: Some(gate.clone()),
            result: Err("mcp reload failed"),
        });
        state.reload_steps.push_back(McpStep {
            gate: None,
            result: Ok(vec![replacement.clone()]),
        });
    }
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_SUMMARY_KEY).text.as_deref(),
        Some("1 / 2 connected")
    );

    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "reload request must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Loading);
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_LOADING_KEY).text.as_deref(),
        Some("Refreshing MCP servers…")
    );
    assert!(
        find_by_key(&rt.rt, MCP_DIALOG_RELOAD_KEY).disabled,
        "reload must be disabled while in flight"
    );
    // Retained last usable view while reload is pending.
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));

    gate.release();
    rt.wait_until("MCP reload failure visible", |state| {
        matches!(state.mcp_settings.status, LoadState::Failed(_))
            && state.pending_mcp_requests.is_empty()
    });
    let error_text = find_by_key(&rt.rt, MCP_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(
        error_text.contains("Could not reload MCP servers"),
        "{error_text}"
    );
    assert!(error_text.contains("mcp reload failed"), "{error_text}");
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_SUMMARY_KEY).text.as_deref(),
        Some("1 / 2 connected")
    );
    let reload = find_by_key(&rt.rt, MCP_DIALOG_RELOAD_KEY);
    assert!(reload.focusable && !reload.disabled, "{reload:?}");

    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    rt.wait_until("MCP reload replacement ready", |state| {
        state.mcp_settings.status == LoadState::Ready
            && state.pending_mcp_requests.is_empty()
            && state
                .mcp_settings
                .servers
                .as_ref()
                .is_some_and(|servers| servers.len() == 1 && servers[0].name == "docs-only")
    });
    rt.settle();
    assert!(!has_key(&rt.rt, MCP_DIALOG_ERROR_KEY));
    assert!(has_key(&rt.rt, &mcp_server_key("docs-only")));
    assert!(!has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(!has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_SUMMARY_KEY).text.as_deref(),
        Some("1 / 1 connected")
    );
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.reload_calls(), 2);
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn stale_list_reply_is_ignored_after_close_and_reopen() {
    let _guard = lock_mcp_test();
    let gate = Gate::new();
    let transport = Arc::new(McpTransport::default());
    let stale = server(
        "stale-server",
        WireTransport::Stdio,
        true,
        true,
        McpTrust::Ask,
        &[],
        None,
    );
    let fresh = server(
        "fresh-server",
        WireTransport::Http,
        true,
        true,
        McpTrust::Auto,
        &["lookup"],
        None,
    );
    transport.push_list_gated(gate.clone(), Ok(vec![stale]));
    transport.push_list_ok(vec![fresh]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "first list request must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_LOADING_KEY).text.as_deref(),
        Some("Loading MCP servers…")
    );

    rt.click_key(MCP_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.mcp_settings.open);
    assert_no_blocking_dialog_overlay(&rt.rt);

    open_dialog_from_topbar(&mut rt);
    rt.wait_until(
        "fresh MCP list ready while older request is gated",
        |state| {
            state.mcp_settings.open
                && state.mcp_settings.status == LoadState::Ready
                && state.pending_mcp_requests.len() == 1
                && state
                    .mcp_settings
                    .servers
                    .as_ref()
                    .is_some_and(|servers| servers.len() == 1 && servers[0].name == "fresh-server")
        },
    );
    assert_eq!(transport.list_calls(), 2);
    assert!(has_key(&rt.rt, &mcp_server_key("fresh-server")));
    assert!(!has_key(&rt.rt, &mcp_server_key("stale-server")));

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rt.rt.state.pending_mcp_requests.is_empty() {
        rt.pump();
        assert!(Instant::now() < deadline, "stale list reply did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    assert!(has_key(&rt.rt, &mcp_server_key("fresh-server")));
    assert!(!has_key(&rt.rt, &mcp_server_key("stale-server")));
    assert!(!has_key(&rt.rt, MCP_DIALOG_ERROR_KEY));
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Ready);
    assert_eq!(
        find_by_key(&rt.rt, MCP_DIALOG_SUMMARY_KEY).text.as_deref(),
        Some("1 / 1 connected")
    );
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn late_reload_error_after_close_is_ignored_without_touching_chat_state() {
    let _guard = lock_mcp_test();
    let gate = Gate::new();
    let transport = Arc::new(McpTransport::default());
    transport.push_list_ok(vec![filesystem()]);
    {
        let mut state = transport
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.reload_steps.push_back(McpStep {
            gate: Some(gate.clone()),
            result: Err("late reload failure"),
        });
    }
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "reload request must start"
    );
    rt.pump();
    rt.focus_in(MCP_DIALOG_KEY, MCP_DIALOG_CLOSE_KEY);
    rt.press_key(Key::Escape);
    assert!(!rt.rt.state.mcp_settings.open);
    assert_no_blocking_dialog_overlay(&rt.rt);

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rt.rt.state.pending_mcp_requests.is_empty() {
        rt.pump();
        assert!(
            Instant::now() < deadline,
            "late reload reply did not settle"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    assert_eq!(
        rt.rt.state.connection_status,
        ConnectionStatus::Connected,
        "late MCP error must not be routed into chat connection state"
    );
    assert!(rt.rt.state.last_error.is_none());
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Idle);
    assert!(!has_key(&rt.rt, MCP_DIALOG_KEY));
    assert!(!has_key(&rt.rt, MCP_DIALOG_ERROR_KEY));
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn concurrent_reload_is_prevented_for_duplicate_clicks_and_state_calls() {
    let _guard = lock_mcp_test();
    let gate = Gate::new();
    let transport = Arc::new(McpTransport::default());
    let updated = server(
        "filesystem",
        WireTransport::Stdio,
        true,
        true,
        McpTrust::Ask,
        &["read_file", "write_file", "list_directory"],
        None,
    );
    transport.push_list_ok(vec![filesystem()]);
    transport.push_reload_gated(gate.clone(), Ok(vec![updated]));
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "first reload request must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(transport.reload_calls(), 1);
    assert!(rt.rt.state.mcp_reload_in_flight());
    let button = find_by_key(&rt.rt, MCP_DIALOG_RELOAD_KEY);
    assert!(button.disabled && !button.focusable, "{button:?}");
    assert_eq!(subtree_text(&rt.rt, MCP_DIALOG_RELOAD_KEY), "Reloading…");

    // A second click on the disabled control must not dispatch a request.
    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    assert_eq!(transport.reload_calls(), 1);
    // Direct state calls (the Enter path) are guarded too.
    rt.rt.update(|state, _tx| {
        assert!(!state.reload_mcp_servers());
    });
    rt.pump();
    rt.settle();
    assert_eq!(transport.reload_calls(), 1);

    gate.release();
    rt.wait_until("single reload finished", |state| {
        state.mcp_settings.status == LoadState::Ready
            && state.pending_mcp_requests.is_empty()
            && state
                .mcp_settings
                .servers
                .as_ref()
                .is_some_and(|servers| servers[0].tool_count == 3)
    });
    rt.settle();
    assert_eq!(transport.reload_calls(), 1);
    assert!(has_key(&rt.rt, &mcp_server_tool_key("filesystem", 2)));
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn live_approval_resolves_while_mcp_settings_are_open_and_closed_dialog_leaves_no_overlay() {
    let _guard = lock_mcp_test();
    let transport = Arc::new(McpTransport::default());
    transport.push_list_ok(vec![filesystem()]);
    transport.push_approval(Ok(true));
    let summary = thread_summary(THREAD_ID);
    let snapshot = empty_snapshot(summary.clone());
    let (mut state, clock) = base_state(transport.clone(), Some(summary.clone()), Some(snapshot));
    seed_live_approval(&mut state, THREAD_ID, "turn-mcp-approval");
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert!(
        has_key(&rt.rt, &approval_card_key(APPROVAL_ID)),
        "seeded live approval card must render"
    );

    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    assert!(has_key(&rt.rt, MCP_DIALOG_KEY));
    assert_panel_exposes_explicit_controls(&rt.rt);
    assert!(has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));

    let approve_key = approval_action_key(APPROVAL_ID, ToolApprovalDecision::Approve);
    rt.click_key(&approve_key);
    rt.wait_until("live approval resolves with MCP settings open", |state| {
        state.pending_approval_decisions.is_empty()
            && !state
                .turn_state
                .turn(THREAD_ID)
                .is_some_and(|live| live.has_pending_approval(APPROVAL_ID))
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));
    assert!(has_key(&rt.rt, MCP_DIALOG_KEY));
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Ready);
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    let calls = transport.approval_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, THREAD_ID);
    assert_eq!(calls[0].1, APPROVAL_ID);
    assert_eq!(calls[0].2.decision, ToolApprovalDecision::Approve);
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.reload_calls(), 0);
    assert_eq!(transport.other_calls(), 0);

    // Close with the Close control and prove the chat composer still receives pointer input,
    // so no invisible blocking/screensaver overlay remains after the dialog closes.
    rt.click_key(MCP_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.mcp_settings.open);
    assert_no_blocking_dialog_overlay(&rt.rt);
    rt.click_key("timeline-composer-input");
    let composer = rt
        .rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox remains clickable after close");
    assert!(
        composer.focused,
        "composer must receive pointer focus after close"
    );
}

#[test]
fn keyboard_escape_and_close_control_restore_focus_to_topbar_trigger() {
    let _guard = lock_mcp_test();
    let transport = Arc::new(McpTransport::default());
    transport.push_list_ok(vec![filesystem()]);
    transport.push_list_ok(vec![filesystem()]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.focus_in("topbar", MCP_SETTINGS_TRIGGER_KEY);
    let focused = focused_element(&rt.rt).expect("topbar MCP trigger focused");
    assert_eq!(focused.key.as_deref(), Some(MCP_SETTINGS_TRIGGER_KEY));
    assert_eq!(focused.label.as_deref(), Some("Open MCP servers settings"));
    rt.press_key(Key::Enter);
    wait_ready(&mut rt);
    assert!(has_key(&rt.rt, MCP_DIALOG_KEY));
    assert!(has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert_eq!(transport.list_calls(), 1);

    rt.focus_in("topbar", MCP_SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Escape);
    assert!(!rt.rt.state.mcp_settings.open);
    assert_no_blocking_dialog_overlay(&rt.rt);
    let restored = focused_element(&rt.rt).expect("focus restored to trigger after Escape");
    assert_eq!(restored.key.as_deref(), Some(MCP_SETTINGS_TRIGGER_KEY));

    rt.press_key(Key::Enter);
    wait_ready(&mut rt);
    assert!(has_key(&rt.rt, MCP_DIALOG_KEY));
    assert_eq!(transport.list_calls(), 2);
    rt.focus_in(MCP_DIALOG_KEY, MCP_DIALOG_CLOSE_KEY);
    let focused = focused_element(&rt.rt).expect("close control focused");
    assert_eq!(focused.key.as_deref(), Some(MCP_DIALOG_CLOSE_KEY));
    rt.press_key(Key::Enter);
    assert!(!rt.rt.state.mcp_settings.open);
    assert_no_blocking_dialog_overlay(&rt.rt);
    let restored = focused_element(&rt.rt).expect("focus restored to trigger after Close");
    assert_eq!(restored.key.as_deref(), Some(MCP_SETTINGS_TRIGGER_KEY));
    assert_eq!(transport.reload_calls(), 0);
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn mcp_scene_is_registered_deterministic_isolated_and_light_dark_compact_safe() {
    let _guard = lock_mcp_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "mcp"),
        "mcp scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "mcp"),
        "mcp scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(McpTransport::default());
        let (mut state, clock) = base_state(transport.clone(), None, None);
        let math = state.math.clone();
        scenes::mcp(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert!(state.mcp_settings.open);
        assert!(matches!(state.mcp_settings.status, LoadState::Failed(_)));
        assert_eq!(state.mcp_settings.servers.as_ref().map_or(0, Vec::len), 4);
        assert_eq!(state.mcp_settings.trigger_key, None);
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(transport.list_calls(), 0, "scene must make zero list calls");
        assert_eq!(
            transport.reload_calls(),
            0,
            "scene must make zero reload calls"
        );
        assert_eq!(
            transport.other_calls(),
            0,
            "scene must make zero other calls"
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
    viewport_has_no_overflow(&rt.rt, "mcp scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in mcp scene: {:?}",
        rt.rt.duplicate_keys()
    );
    assert_panel_exposes_explicit_controls(&rt.rt);
    for key in [
        MCP_DIALOG_KEY.to_owned(),
        MCP_DIALOG_TITLE_KEY.to_owned(),
        MCP_DIALOG_SUMMARY_KEY.to_owned(),
        MCP_DIALOG_RELOAD_KEY.to_owned(),
        MCP_DIALOG_CLOSE_KEY.to_owned(),
        MCP_DIALOG_ERROR_KEY.to_owned(),
        MCP_DIALOG_LIST_KEY.to_owned(),
        MCP_DIALOG_HELP_KEY.to_owned(),
        MCP_SETTINGS_TRIGGER_KEY.to_owned(),
        mcp_server_key("filesystem"),
        mcp_server_key("remote-docs"),
        mcp_server_key("issue-tracker"),
        mcp_server_key("paused-shell"),
        mcp_server_tool_key("filesystem", 0),
        mcp_server_tool_key("filesystem", 1),
    ] {
        assert!(has_key(&rt.rt, &key), "mcp scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    assert!(has_key(&rt.rt, MCP_SETTINGS_TRIGGER_KEY));
    assert!(!has_key(&rt.rt, MCP_DIALOG_EMPTY_KEY));
    let joined = texts.join("\n");
    for expected in [
        "MCP servers",
        "1 / 4 connected",
        "Could not reload MCP servers: mcp manager unavailable",
        "filesystem",
        "Transport: stdio",
        "Enabled",
        "Connected",
        "Trust: ask",
        "Tools: 2",
        "read_file",
        "write_file",
        "remote-docs",
        "Transport: http",
        "Disconnected",
        "Trust: auto",
        "Tools: 0",
        "issue-tracker",
        "Error",
        "Server error: Connection refused: https://issues.example.test/mcp",
        "paused-shell",
        "Disabled",
        "Config file: ~/.anvil/mcp.json (or set ANVIL_MCP_CONFIG).",
        "No servers configured? Add one entry and choose Reload.",
    ] {
        assert!(
            joined.contains(expected),
            "mcp scene missing {expected:?}:\n{joined}"
        );
    }
    let (rt_again, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    viewport_has_no_overflow(&rt_again.rt, "deterministic mcp scene");

    let (dark_rt, dark_keys, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark mcp scene");
    assert_eq!(dark_keys, keys);

    let transport = Arc::new(McpTransport::default());
    let (mut compact_state, _) = base_state(transport.clone(), None, None);
    scenes::mcp(&mut compact_state);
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
    assert_eq!(transport.list_calls(), 0);
    assert_eq!(transport.reload_calls(), 0);
    assert_eq!(transport.other_calls(), 0);
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact mcp scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    for key in [
        MCP_DIALOG_KEY,
        MCP_DIALOG_TITLE_KEY,
        MCP_DIALOG_SUMMARY_KEY,
        MCP_DIALOG_RELOAD_KEY,
        MCP_DIALOG_CLOSE_KEY,
        MCP_DIALOG_ERROR_KEY,
        MCP_DIALOG_LIST_KEY,
    ] {
        let element = find_by_key(&compact_rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay visible with non-zero rect: {:?}",
            element.rect
        );
    }
    let first_card = find_by_key(&compact_rt, &mcp_server_key("filesystem"));
    assert!(
        first_card.rect[2] > 0.0 && first_card.rect[3] > 0.0,
        "compact first server card must stay visible: {:?}",
        first_card.rect
    );
}
