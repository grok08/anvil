mod support;

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    McpServerStatus, McpTransport as WireTransport, McpTrust, ModelCatalog,
    ResolveToolApprovalRequest, ThreadSnapshot, ThreadSummary, UpdateMcpServerRequest,
};
use anvil_client::protocol::events::ToolApprovalDecision;
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes;
use anvil_desktop::views::answer::{approval_action_key, approval_card_key};
use anvil_desktop::views::dialogs::mcp::{
    MCP_DIALOG_CLOSE_KEY, MCP_DIALOG_KEY, MCP_DIALOG_LIST_KEY, MCP_DIALOG_RELOAD_KEY,
    MCP_DIALOG_SUMMARY_KEY, MCP_DIALOG_TRUST_COPY_KEY, mcp_server_controls_key, mcp_server_key,
    mcp_server_pending_key, mcp_server_toggle_key, mcp_server_trust_ask_key,
    mcp_server_trust_auto_key, mcp_server_update_error_key,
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
const THREAD_ID: &str = "thread-mcp-settings-update";
const APPROVAL_ID: &str = "apr_mcp_settings_live";

fn lock_mcp_settings_test() -> MutexGuard<'static, ()> {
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

fn remote_docs(trust: McpTrust) -> McpServerStatus {
    server(
        "remote-docs",
        WireTransport::Http,
        true,
        false,
        trust,
        &[],
        None,
    )
}

fn thread_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: "MCP settings update review".to_owned(),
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

struct UpdateStep {
    gate: Option<Arc<Gate>>,
    result: Result<Vec<McpServerStatus>, &'static str>,
}

#[derive(Default)]
struct McpSettingsTransportState {
    list_steps: VecDeque<Result<Vec<McpServerStatus>, &'static str>>,
    reload_steps: VecDeque<Result<Vec<McpServerStatus>, &'static str>>,
    update_steps: VecDeque<UpdateStep>,
    list_calls: usize,
    reload_calls: usize,
    update_calls: Vec<(String, UpdateMcpServerRequest)>,
    approval_calls: Vec<(String, String, ResolveToolApprovalRequest)>,
    approval_results: VecDeque<Result<bool, &'static str>>,
    startup_calls: usize,
}

#[derive(Clone, Default)]
struct McpSettingsTransport {
    state: Arc<Mutex<McpSettingsTransportState>>,
}

impl std::fmt::Debug for McpSettingsTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("McpSettingsTransport")
            .field("list_calls", &state.list_calls)
            .field("reload_calls", &state.reload_calls)
            .field("update_calls", &state.update_calls.len())
            .field("approval_calls", &state.approval_calls.len())
            .finish()
    }
}

impl McpSettingsTransport {
    fn push_list_ok(&self, servers: Vec<McpServerStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_steps
            .push_back(Ok(servers));
    }

    fn push_reload_ok(&self, servers: Vec<McpServerStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .reload_steps
            .push_back(Ok(servers));
    }

    fn push_update_ok(&self, servers: Vec<McpServerStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(UpdateStep {
                gate: None,
                result: Ok(servers),
            });
    }

    fn push_update_gated(
        &self,
        gate: Arc<Gate>,
        result: Result<Vec<McpServerStatus>, &'static str>,
    ) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(UpdateStep {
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

    fn update_calls(&self) -> Vec<(String, UpdateMcpServerRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_calls
            .clone()
    }

    fn approval_calls(&self) -> Vec<(String, String, ResolveToolApprovalRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_calls
            .clone()
    }

    fn startup_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .startup_calls
    }
}

fn unsupported(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl Transport for McpSettingsTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .startup_calls += 1;
        Ok(Health {
            ok: true,
            version: "test".to_owned(),
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .startup_calls += 1;
        Ok(ModelCatalog {
            default_model_id: "auto".to_owned(),
            models: Vec::new(),
            skills: Vec::new(),
            quota: None,
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .startup_calls += 1;
        Ok(Vec::new())
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .startup_calls += 1;
        Ok(Vec::new())
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        Err(unsupported(
            "threadSnapshot",
            "unexpected snapshot call in MCP settings test",
        ))
    }

    fn list_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.list_calls += 1;
        match state.list_steps.pop_front() {
            Some(result) => result.map_err(|reason| unsupported("mcpList", reason)),
            None => Err(unsupported("mcpList", "no scripted MCP list response")),
        }
    }

    fn reload_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.reload_calls += 1;
        match state.reload_steps.pop_front() {
            Some(result) => result.map_err(|reason| unsupported("mcpReload", reason)),
            None => Err(unsupported("mcpReload", "no scripted MCP reload response")),
        }
    }

    fn update_mcp_server(
        &self,
        name: &str,
        request: &UpdateMcpServerRequest,
    ) -> Result<Vec<McpServerStatus>, ClientError> {
        let popped = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.update_calls.push((name.to_owned(), request.clone()));
            state.update_steps.pop_front()
        };
        let Some(step) = popped else {
            return Err(unsupported("mcpUpdate", "no scripted MCP update response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("mcpUpdate", reason))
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
                    "timed out waiting for {label}; mcp_open={} mcp_status={:?} pending_loads={} pending_updates={} queued={} errors={:?} generation={} servers={}",
                    self.rt.state.mcp_settings.open,
                    self.rt.state.mcp_settings.status,
                    self.rt.state.pending_mcp_requests.len(),
                    self.rt.state.pending_mcp_updates.len(),
                    self.rt.state.queued_mcp_updates.len(),
                    self.rt.state.mcp_update_errors,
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
        .expect("connect deterministic MCP settings test transport");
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

fn intersects(first: [f32; 4], second: [f32; 4]) -> bool {
    let first_right = first[0] + first[2];
    let first_bottom = first[1] + first[3];
    let second_right = second[0] + second[2];
    let second_bottom = second[1] + second[3];
    first[0] < second_right
        && second[0] < first_right
        && first[1] < second_bottom
        && second[1] < first_bottom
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
            && state.pending_mcp_updates.is_empty()
    });
}

fn wait_updates_idle(rt: &mut TestRuntime) {
    rt.wait_until("MCP settings update idle", |state| {
        state.mcp_settings.open
            && state.mcp_settings.status == LoadState::Ready
            && state.pending_mcp_requests.is_empty()
            && state.pending_mcp_updates.is_empty()
            && state.queued_mcp_updates.is_empty()
    });
}

fn route_to(thread_id: &str, turn_id: &str) -> String {
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"msg-{turn_id}","route":{{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}}}"#
    )
}

fn seed_live_approval(state: &mut AppState, thread_id: &str, turn_id: &str) {
    let raw = format!(
        "data: {}\n\ndata: {{\"type\":\"tool/approvalRequired\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"itemId\":\"itm-mcp-settings-approval-tool\",\"approvalId\":\"{APPROVAL_ID}\",\"server\":\"filesystem\",\"toolName\":\"write_file\",\"argsPreview\":\"write notes.md\",\"reason\":\"Writes outside the workspace\"}}\n\ndata: {{\"type\":\"item/started\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"itemId\":\"itm-mcp-settings-approval-answer\",\"role\":\"bubble\",\"itemKind\":\"agentMessage\"}}\n\ndata: {{\"type\":\"turn/completed\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"status\":\"completed\"}}\n\n",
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
fn client_patch_encodes_server_name_and_serializes_only_selected_field() {
    let _guard = lock_mcp_settings_test();
    let disabled = server(
        "team docs/é?#%v1",
        WireTransport::Http,
        false,
        false,
        McpTrust::Ask,
        &[],
        None,
    );
    let auto = server(
        "team docs/é?#%v1",
        WireTransport::Http,
        false,
        false,
        McpTrust::Auto,
        &[],
        None,
    );
    let server = TestServer::start(vec![
        CannedResponse::json(200, servers_json(std::slice::from_ref(&disabled))),
        CannedResponse::json(200, servers_json(std::slice::from_ref(&auto))),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let name = "team docs/é?#%v1";

    for invalid in [
        UpdateMcpServerRequest::default(),
        UpdateMcpServerRequest {
            enabled: Some(false),
            trust: Some(McpTrust::Auto),
        },
    ] {
        let error = client
            .update_mcp_server(name, &invalid)
            .expect_err("both or neither fields must be rejected before sending");
        assert!(
            matches!(error, ClientError::InvalidRequest { .. }),
            "{error:?}"
        );
    }
    assert!(
        server.requests().is_empty(),
        "invalid update requests must not reach the network"
    );

    let listed = client
        .update_mcp_server(
            name,
            &UpdateMcpServerRequest {
                enabled: Some(false),
                trust: None,
            },
        )
        .expect("disable encoded MCP server");
    assert_eq!(listed, vec![disabled]);
    let listed = client
        .update_mcp_server(
            name,
            &UpdateMcpServerRequest {
                enabled: None,
                trust: Some(McpTrust::Auto),
            },
        )
        .expect("set trust on encoded MCP server");
    assert_eq!(listed, vec![auto]);

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    let expected_target = "/api/mcp/servers/team%20docs%2F%C3%A9%3F%23%25v1";
    for (request, expected_body) in requests
        .iter()
        .zip([r#"{"enabled":false}"#, r#"{"trust":"auto"}"#])
    {
        assert_eq!(request.method, "PATCH");
        assert_eq!(request.target, expected_target);
        assert_eq!(
            request.header("Accept"),
            Some("application/json"),
            "{request:?}"
        );
        assert_eq!(
            request.header("Content-Type"),
            Some("application/json"),
            "{request:?}"
        );
        assert_eq!(request.body_text(), expected_body);
    }
}

#[test]
fn loopback_dialog_disable_and_trust_use_patch_and_apply_returned_list() {
    let _guard = lock_mcp_settings_test();
    let disabled = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    let auto = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Auto,
        &["read_file", "write_file"],
        None,
    );
    let server = TestServer::start(vec![
        CannedResponse::json(200, servers_json(&[filesystem()])),
        CannedResponse::json(200, servers_json(&[disabled])),
        CannedResponse::json(200, servers_json(&[auto])),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let transport = Arc::new(HttpTransport::new(client));
    let (state, clock) = base_state(transport, None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    rt.wait_until("loopback disable applied", |state| {
        state.pending_mcp_updates.is_empty()
            && state
                .mcp_settings
                .servers
                .as_ref()
                .is_some_and(|servers| servers.len() == 1 && !servers[0].enabled)
    });
    rt.settle();
    assert_eq!(
        find_by_key(&rt.rt, &mcp_server_toggle_key("filesystem"))
            .label
            .as_deref(),
        Some("Enable filesystem")
    );
    assert!(all_text(&rt.rt).contains("Disabled"));

    rt.click_key(&mcp_server_trust_auto_key("filesystem"));
    rt.wait_until("loopback trust applied", |state| {
        state.pending_mcp_updates.is_empty()
            && state
                .mcp_settings
                .servers
                .as_ref()
                .is_some_and(|servers| servers.len() == 1 && servers[0].trust == McpTrust::Auto)
    });
    rt.settle();
    assert!(all_text(&rt.rt).contains("Trust: auto"));
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_auto_key("filesystem"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/mcp/servers");
    assert_eq!(requests[1].method, "PATCH");
    assert_eq!(requests[1].target, "/api/mcp/servers/filesystem");
    assert_eq!(requests[1].body_text(), r#"{"enabled":false}"#);
    assert_eq!(requests[2].method, "PATCH");
    assert_eq!(requests[2].target, "/api/mcp/servers/filesystem");
    assert_eq!(requests[2].body_text(), r#"{"trust":"auto"}"#);
    for request in &requests[1..] {
        assert_eq!(request.header("Accept"), Some("application/json"));
        assert_eq!(request.header("Content-Type"), Some("application/json"));
    }
}

#[test]
fn trust_ask_to_auto_and_back_sends_single_field_bodies() {
    let _guard = lock_mcp_settings_test();
    let transport = Arc::new(McpSettingsTransport::default());
    transport.push_list_ok(vec![remote_docs(McpTrust::Ask)]);
    transport.push_update_ok(vec![remote_docs(McpTrust::Auto)]);
    transport.push_update_ok(vec![remote_docs(McpTrust::Ask)]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    assert!(all_text(&rt.rt).contains("Trust: ask"));
    rt.click_key(&mcp_server_trust_auto_key("remote-docs"));
    wait_updates_idle(&mut rt);
    assert_eq!(transport.update_calls().len(), 1);
    assert_eq!(
        transport.update_calls()[0],
        (
            "remote-docs".to_owned(),
            UpdateMcpServerRequest {
                enabled: None,
                trust: Some(McpTrust::Auto),
            },
        )
    );
    assert!(
        all_text(&rt.rt).contains("Trust: auto"),
        "{}",
        all_text(&rt.rt)
    );
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_auto_key("remote-docs"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );
    assert!(
        !find_by_key(&rt.rt, &mcp_server_trust_ask_key("remote-docs"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );

    rt.click_key(&mcp_server_trust_ask_key("remote-docs"));
    wait_updates_idle(&mut rt);
    assert_eq!(transport.update_calls().len(), 2);
    assert_eq!(
        transport.update_calls()[1],
        (
            "remote-docs".to_owned(),
            UpdateMcpServerRequest {
                enabled: None,
                trust: Some(McpTrust::Ask),
            },
        )
    );
    assert!(
        all_text(&rt.rt).contains("Trust: ask"),
        "{}",
        all_text(&rt.rt)
    );
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_ask_key("remote-docs"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );
    for (_, request) in transport.update_calls() {
        assert!(
            request.enabled.is_none(),
            "trust updates must not send enabled"
        );
        assert!(request.trust.is_some());
    }
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.reload_calls(), 0);
}

#[test]
fn failed_disable_rolls_back_to_confirmed_enabled_and_shows_scoped_error() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    transport.push_list_ok(vec![filesystem(), remote_docs(McpTrust::Ask)]);
    transport.push_update_gated(gate.clone(), Err("server refused disable"));
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "disable PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.mcp_server_saving("filesystem"));
    assert!(!rt.rt.state.mcp_server_effective_enabled(&filesystem()));
    assert_eq!(
        find_by_key(&rt.rt, &mcp_server_pending_key("filesystem"))
            .text
            .as_deref(),
        Some("Saving…")
    );
    let toggle = find_by_key(&rt.rt, &mcp_server_toggle_key("filesystem"));
    assert!(toggle.disabled && !toggle.focusable, "{toggle:?}");
    // The other server remains interactive while this server is saving.
    assert!(
        !find_by_key(&rt.rt, &mcp_server_toggle_key("remote-docs")).disabled,
        "another server control must remain available"
    );

    gate.release();
    wait_updates_idle(&mut rt);
    let error = find_by_key(&rt.rt, &mcp_server_update_error_key("filesystem"));
    let error_text = error.text.unwrap_or_default();
    assert!(
        error_text.contains("Could not update MCP server filesystem"),
        "{error_text}"
    );
    assert!(
        error_text.contains("server refused disable"),
        "{error_text}"
    );
    assert_eq!(
        error.role, "alert",
        "failed update must render as a scoped alert"
    );
    assert!(
        !rt.rt.state.mcp_server_saving("filesystem"),
        "no phantom saving state after failure"
    );
    assert!(
        rt.rt.state.mcp_server_effective_enabled(&filesystem()),
        "rejected disable must roll back to the confirmed enabled value"
    );
    assert_eq!(
        rt.rt
            .state
            .mcp_settings
            .servers
            .as_ref()
            .map(|list| list.len()),
        Some(2),
        "rest of the server list must remain intact"
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Enabled"), "{rendered}");
    assert!(rendered.contains("remote-docs"), "{rendered}");
    assert_eq!(
        find_by_key(&rt.rt, &mcp_server_toggle_key("filesystem"))
            .label
            .as_deref(),
        Some("Disable filesystem")
    );
    let toggle = find_by_key(&rt.rt, &mcp_server_toggle_key("filesystem"));
    assert!(!toggle.disabled && toggle.focusable, "{toggle:?}");
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Ready);
    assert_eq!(rt.rt.state.connection_status, ConnectionStatus::Connected);
    assert!(rt.rt.state.last_error.is_none());
    assert_eq!(transport.update_calls().len(), 1);
}

#[test]
fn double_click_and_repeat_enter_send_single_patch_for_same_control() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let disabled = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    transport.push_list_ok(vec![filesystem()]);
    transport.push_update_gated(gate.clone(), Ok(vec![disabled]));
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "first disable PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(transport.update_calls().len(), 1);
    let toggle = find_by_key(&rt.rt, &mcp_server_toggle_key("filesystem"));
    assert!(toggle.disabled && !toggle.focusable, "{toggle:?}");

    // A second pointer click on the disabled toggle must not dispatch.
    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert_eq!(transport.update_calls().len(), 1);
    // Direct state calls (the Enter/repeat path) are deduplicated too.
    rt.rt.update(|state, _tx| {
        assert!(!state.set_mcp_server_enabled("filesystem", false));
        assert!(!state.request_mcp_server_update(
            "filesystem",
            UpdateMcpServerRequest {
                enabled: Some(false),
                trust: None,
            },
        ));
    });
    rt.pump();
    rt.settle();
    assert_eq!(transport.update_calls().len(), 1);

    gate.release();
    wait_updates_idle(&mut rt);
    let confirmed = rt
        .rt
        .state
        .mcp_settings
        .servers
        .as_ref()
        .and_then(|servers| servers.iter().find(|server| server.name == "filesystem"))
        .cloned()
        .expect("filesystem remains in list");
    assert!(
        !rt.rt.state.mcp_server_effective_enabled(&confirmed),
        "confirmed disable must apply once"
    );
    assert_eq!(
        transport.update_calls()[0].1,
        UpdateMcpServerRequest {
            enabled: Some(false),
            trust: None,
        }
    );
}

#[test]
fn live_thread_approval_resolves_while_mcp_update_is_in_flight() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let disabled = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    transport.push_list_ok(vec![filesystem()]);
    transport.push_update_gated(gate.clone(), Ok(vec![disabled]));
    transport.push_approval(Ok(true));
    let summary = thread_summary(THREAD_ID);
    let snapshot = empty_snapshot(summary.clone());
    let (mut state, clock) = base_state(transport.clone(), Some(summary), Some(snapshot));
    seed_live_approval(&mut state, THREAD_ID, "turn-mcp-settings-approval");
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert!(has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));

    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "MCP disable PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.mcp_update_in_flight());
    assert!(has_key(&rt.rt, &mcp_server_pending_key("filesystem")));
    assert!(has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));

    let approve_key = approval_action_key(APPROVAL_ID, ToolApprovalDecision::Approve);
    rt.click_key(&approve_key);
    rt.wait_until("live approval resolves during MCP update", |state| {
        state.pending_approval_decisions.is_empty()
            && !state
                .turn_state
                .turn(THREAD_ID)
                .is_some_and(|live| live.has_pending_approval(APPROVAL_ID))
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));
    assert!(
        rt.rt.state.mcp_update_in_flight(),
        "MCP update must still be pending after approval resolves"
    );
    assert!(has_key(&rt.rt, &mcp_server_pending_key("filesystem")));
    let calls = transport.approval_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, THREAD_ID);
    assert_eq!(calls[0].1, APPROVAL_ID);
    assert_eq!(calls[0].2.decision, ToolApprovalDecision::Approve);

    gate.release();
    wait_updates_idle(&mut rt);
    let confirmed = rt
        .rt
        .state
        .mcp_settings
        .servers
        .as_ref()
        .and_then(|servers| servers.iter().find(|server| server.name == "filesystem"))
        .cloned()
        .expect("filesystem remains in list");
    assert!(
        !rt.rt.state.mcp_server_effective_enabled(&confirmed),
        "MCP update completes after approval"
    );
    assert_eq!(transport.update_calls().len(), 1);
    assert_eq!(transport.approval_calls().len(), 1);
}

#[test]
fn stale_out_of_order_patch_list_does_not_lose_newer_edit() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let disabled_old = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    let remote_auto = remote_docs(McpTrust::Auto);
    transport.push_list_ok(vec![filesystem(), remote_docs(McpTrust::Ask)]);
    // Older filesystem PATCH (order 1) reply is delayed and contains the stale remote-docs trust.
    transport.push_update_gated(
        gate.clone(),
        Ok(vec![disabled_old, remote_docs(McpTrust::Ask)]),
    );
    // Newer remote-docs PATCH (order 2) replies first with the old filesystem state.
    transport.push_update_ok(vec![filesystem(), remote_auto]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "older filesystem PATCH must start"
    );
    rt.pump();
    rt.settle();

    rt.click_key(&mcp_server_trust_auto_key("remote-docs"));
    rt.wait_until(
        "newer remote-docs trust applied while filesystem pending",
        |state| {
            state.mcp_settings.servers.as_ref().is_some_and(|servers| {
                servers
                    .iter()
                    .any(|server| server.name == "remote-docs" && server.trust == McpTrust::Auto)
            }) && state.pending_mcp_updates.len() == 1
        },
    );
    rt.settle();
    assert_eq!(transport.update_calls().len(), 2);
    assert!(
        rt.rt.state.mcp_server_saving("filesystem"),
        "older filesystem update still pending"
    );
    assert!(all_text(&rt.rt).contains("Trust: auto"));

    gate.release();
    wait_updates_idle(&mut rt);
    let servers = rt
        .rt
        .state
        .mcp_settings
        .servers
        .as_ref()
        .expect("server list remains loaded");
    assert_eq!(servers.len(), 2);
    assert!(
        servers
            .iter()
            .any(|server| server.name == "filesystem" && !server.enabled),
        "older reply must still apply its own filesystem change"
    );
    assert!(
        servers
            .iter()
            .any(|server| server.name == "remote-docs" && server.trust == McpTrust::Auto),
        "stale older full list must not clobber newer remote-docs edit"
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Trust: auto"), "{rendered}");
    assert!(
        !rendered.contains("Could not update MCP server"),
        "stale merge must not report an error: {rendered}"
    );
    assert!(rt.rt.state.mcp_update_errors.is_empty());
    assert_eq!(transport.update_calls().len(), 2);
}

#[test]
fn same_server_reedit_and_other_field_while_in_flight_queue_latest_intent() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let disabled_ask = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    let disabled_auto = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Auto,
        &["read_file", "write_file"],
        None,
    );
    transport.push_list_ok(vec![filesystem()]);
    transport.push_update_gated(gate.clone(), Ok(vec![disabled_ask]));
    transport.push_update_ok(vec![disabled_auto]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "first filesystem PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(transport.update_calls().len(), 1);

    // Trust controls for a server with an enable PATCH in flight are still usable and queue
    // behind the single in-flight request instead of clobbering or duplicating it.
    rt.click_key(&mcp_server_trust_auto_key("filesystem"));
    assert_eq!(
        transport.update_calls().len(),
        1,
        "newer edit must queue while one PATCH is in flight"
    );
    assert_eq!(
        rt.rt.state.mcp_server_effective_trust(&filesystem()),
        McpTrust::Auto,
        "queued trust intent must be visible immediately"
    );
    assert!(rt.rt.state.mcp_server_saving("filesystem"));
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_auto_key("filesystem"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );

    gate.release();
    wait_updates_idle(&mut rt);
    assert_eq!(transport.update_calls().len(), 2);
    assert_eq!(
        transport.update_calls()[1],
        (
            "filesystem".to_owned(),
            UpdateMcpServerRequest {
                enabled: None,
                trust: Some(McpTrust::Auto),
            },
        )
    );
    let servers = rt
        .rt
        .state
        .mcp_settings
        .servers
        .as_ref()
        .expect("server list loaded");
    assert_eq!(servers.len(), 1);
    assert!(!servers[0].enabled);
    assert_eq!(servers[0].trust, McpTrust::Auto);
    assert!(!rt.rt.state.mcp_server_saving("filesystem"));
    assert_eq!(rt.rt.state.mcp_update_errors.len(), 0);
}

#[test]
fn same_field_reedit_while_in_flight_delivers_latest_value() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let auto = remote_docs(McpTrust::Auto);
    let ask = remote_docs(McpTrust::Ask);
    transport.push_list_ok(vec![remote_docs(McpTrust::Ask)]);
    transport.push_update_gated(gate.clone(), Ok(vec![auto]));
    transport.push_update_ok(vec![ask]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_trust_auto_key("remote-docs"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "first trust PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(transport.update_calls().len(), 1);
    // Direct state re-edit of the same field queues the latest value while the first runs.
    rt.rt.update(|state, _tx| {
        assert!(state.set_mcp_server_trust("remote-docs", McpTrust::Ask));
    });
    rt.pump();
    rt.settle();
    assert_eq!(transport.update_calls().len(), 1);
    assert_eq!(
        rt.rt
            .state
            .mcp_server_effective_trust(&remote_docs(McpTrust::Ask)),
        McpTrust::Ask
    );

    gate.release();
    wait_updates_idle(&mut rt);
    assert_eq!(transport.update_calls().len(), 2);
    assert_eq!(
        transport.update_calls()[1].1.trust,
        Some(McpTrust::Ask),
        "latest same-field intent must be dispatched after the first reply"
    );
    let servers = rt
        .rt
        .state
        .mcp_settings
        .servers
        .as_ref()
        .expect("server list loaded");
    assert_eq!(servers[0].trust, McpTrust::Ask);
    assert_eq!(rt.rt.state.mcp_update_errors.len(), 0);
}

#[test]
fn no_mutation_controls_act_implicitly_on_open_reload_or_render() {
    let _guard = lock_mcp_settings_test();
    let transport = Arc::new(McpSettingsTransport::default());
    transport.push_list_ok(vec![filesystem()]);
    transport.push_reload_ok(vec![filesystem()]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);

    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    for _ in 0..4 {
        rt.pump();
    }
    rt.settle();
    assert_eq!(transport.list_calls(), 1);
    assert_eq!(transport.update_calls().len(), 0);
    assert!(rt.rt.state.pending_mcp_updates.is_empty());
    assert!(rt.rt.state.queued_mcp_updates.is_empty());
    assert!(rt.rt.state.mcp_update_errors.is_empty());
    assert!(rt.rt.state.pending_mcp_requests.is_empty());
    assert!(!rt.rt.state.mcp_server_saving("filesystem"));

    // Opening and rendering explains ask/auto and exposes explicit choices only.
    let rendered = all_text(&rt.rt);
    assert!(
        rendered.contains("Ask requires your approval before a server writes or acts."),
        "{rendered}"
    );
    assert!(
        rendered.contains("Auto lets the server act without asking for each tool action."),
        "{rendered}"
    );
    for key in [
        mcp_server_toggle_key("filesystem"),
        mcp_server_trust_ask_key("filesystem"),
        mcp_server_trust_auto_key("filesystem"),
    ] {
        let control = find_by_key(&rt.rt, &key);
        assert!(control.focusable && !control.disabled, "{control:?}");
        assert!(
            control
                .description
                .as_deref()
                .is_some_and(|d| !d.is_empty()),
            "{control:?}"
        );
    }

    // Selecting the already-confirmed value is a no-op and never PATCHes.
    rt.rt.update(|state, _tx| {
        assert!(!state.set_mcp_server_enabled("filesystem", true));
        assert!(!state.set_mcp_server_trust("filesystem", McpTrust::Ask));
    });
    rt.pump();
    rt.settle();
    assert_eq!(transport.update_calls().len(), 0);

    // Reload refreshes the list without mutating any server setting.
    rt.click_key(MCP_DIALOG_RELOAD_KEY);
    wait_updates_idle(&mut rt);
    assert_eq!(transport.reload_calls(), 1);
    assert_eq!(transport.update_calls().len(), 0);
    assert!(rt.rt.state.pending_mcp_updates.is_empty());
    assert_eq!(transport.approval_calls().len(), 0);
    assert_eq!(transport.startup_calls(), 0);
}

#[test]
fn close_discards_pending_update_ignores_late_reply_and_reopen_uses_server_truth() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let disabled = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    let truth = remote_docs(McpTrust::Auto);
    transport.push_list_ok(vec![filesystem()]);
    transport.push_update_gated(gate.clone(), Ok(vec![disabled]));
    transport.push_list_ok(vec![truth]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "disable PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.mcp_server_saving("filesystem"));

    rt.click_key(MCP_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.mcp_settings.open);
    assert!(
        rt.rt.state.pending_mcp_updates.is_empty(),
        "close must clear pending updates"
    );
    assert!(rt.rt.state.queued_mcp_updates.is_empty());
    assert!(rt.rt.state.mcp_update_errors.is_empty());
    assert!(
        !rt.rt.state.mcp_server_saving("filesystem"),
        "no phantom pending state while closed"
    );

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.pump();
        if rt.rt.state.discarded_mcp_requests.is_empty() && !rt.rt.state.mcp_update_in_flight() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "late update reply did not settle"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    assert_eq!(rt.rt.state.connection_status, ConnectionStatus::Connected);
    assert!(rt.rt.state.last_error.is_none());
    assert!(rt.rt.state.mcp_update_errors.is_empty());
    assert!(!rt.rt.state.mcp_settings.open);
    assert!(!has_key(&rt.rt, MCP_DIALOG_KEY));
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Ready);

    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    assert_eq!(transport.list_calls(), 2);
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert!(!has_key(&rt.rt, &mcp_server_key("filesystem")));
    assert!(all_text(&rt.rt).contains("Trust: auto"));
    assert!(!has_key(&rt.rt, &mcp_server_pending_key("remote-docs")));
    assert_eq!(transport.update_calls().len(), 1);
}

#[test]
fn reconnect_clears_pending_update_ignores_late_reply_and_reloads_open_dialog() {
    let _guard = lock_mcp_settings_test();
    let gate = Gate::new();
    let transport = Arc::new(McpSettingsTransport::default());
    let disabled = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Ask,
        &["read_file", "write_file"],
        None,
    );
    let truth = remote_docs(McpTrust::Auto);
    transport.push_list_ok(vec![filesystem()]);
    transport.push_update_gated(gate.clone(), Ok(vec![disabled]));
    transport.push_list_ok(vec![truth]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);

    rt.click_key(&mcp_server_toggle_key("filesystem"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "disable PATCH must start"
    );
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.mcp_update_in_flight());

    rt.rt.update(|state, _tx| {
        state
            .reconnect(DEFAULT_SERVER_URL)
            .expect("reconnect deterministic transport");
    });
    wait_ready(&mut rt);
    assert!(rt.rt.state.pending_mcp_updates.is_empty());
    assert!(rt.rt.state.queued_mcp_updates.is_empty());
    assert!(rt.rt.state.mcp_update_errors.is_empty());
    assert!(rt.rt.state.discarded_mcp_requests.is_empty());
    assert!(rt.rt.state.mcp_settings.open);
    assert_eq!(transport.list_calls(), 2);
    assert!(has_key(&rt.rt, &mcp_server_key("remote-docs")));
    assert!(all_text(&rt.rt).contains("Trust: auto"));

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rt.rt.state.runtime.active_request_count() > 0 {
        rt.pump();
        assert!(
            Instant::now() < deadline,
            "late old-generation update reply did not settle"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Trust: auto"), "{rendered}");
    assert!(!rendered.contains("filesystem"), "{rendered}");
    assert!(
        !rendered.contains("Could not update MCP server"),
        "{rendered}"
    );
    assert!(rt.rt.state.mcp_update_errors.is_empty());
    assert_eq!(rt.rt.state.mcp_settings.status, LoadState::Ready);
    assert_eq!(transport.update_calls().len(), 1);
}

#[test]
fn zero_config_file_writes_during_explicit_mcp_updates() {
    let _guard = lock_mcp_settings_test();
    let dir =
        std::env::temp_dir().join(format!("anvil-mcp-settings-config-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create sentinel config dir");
    let sentinel_path: PathBuf = dir.join("mcp.json");
    let sentinel = b"{\"servers\":{\"filesystem\":{\"enabled\":true,\"trust\":\"ask\"}}}\n";
    fs::write(&sentinel_path, sentinel).expect("write sentinel config");

    let disabled = server(
        "filesystem",
        WireTransport::Stdio,
        false,
        false,
        McpTrust::Auto,
        &["read_file", "write_file"],
        None,
    );
    let transport = Arc::new(McpSettingsTransport::default());
    transport.push_list_ok(vec![filesystem()]);
    transport.push_update_ok(vec![disabled]);
    let (state, clock) = base_state(transport.clone(), None, None);
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    wait_ready(&mut rt);
    rt.click_key(&mcp_server_toggle_key("filesystem"));
    wait_updates_idle(&mut rt);
    assert_eq!(transport.update_calls().len(), 1);

    let entries = fs::read_dir(&dir)
        .expect("read sentinel config dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect::<Vec<_>>();
    assert_eq!(
        entries,
        vec![std::ffi::OsString::from("mcp.json")],
        "desktop MCP updates must not create or remove config files"
    );
    assert_eq!(
        fs::read(&sentinel_path).expect("read sentinel config"),
        sentinel,
        "desktop MCP updates must not rewrite MCP config files"
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn mcp_settings_scene_is_registered_deterministic_isolated_and_light_dark_compact_safe() {
    let _guard = lock_mcp_settings_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "mcp-settings"),
        "mcp-settings scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES
            .iter()
            .any(|(name, _)| *name == "mcp-settings"),
        "mcp-settings scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(McpSettingsTransport::default());
        let (mut state, clock) = base_state(transport.clone(), None, None);
        let math = state.math.clone();
        scenes::mcp_settings(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert!(state.mcp_settings.open);
        assert_eq!(state.mcp_settings.status, LoadState::Ready);
        assert_eq!(state.mcp_settings.servers.as_ref().map_or(0, Vec::len), 4);
        assert_eq!(state.pending_mcp_updates.len(), 1);
        assert_eq!(state.mcp_update_errors.len(), 1);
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
            transport.update_calls().len(),
            0,
            "scene must make zero update calls"
        );
        assert_eq!(transport.startup_calls(), 0);
        assert_eq!(transport.approval_calls().len(), 0);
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
    viewport_has_no_overflow(&rt.rt, "mcp-settings scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in mcp-settings scene: {:?}",
        rt.rt.duplicate_keys()
    );
    for key in [
        MCP_DIALOG_KEY.to_owned(),
        MCP_DIALOG_SUMMARY_KEY.to_owned(),
        MCP_DIALOG_RELOAD_KEY.to_owned(),
        MCP_DIALOG_CLOSE_KEY.to_owned(),
        MCP_DIALOG_LIST_KEY.to_owned(),
        MCP_DIALOG_TRUST_COPY_KEY.to_owned(),
        MCP_SETTINGS_TRIGGER_KEY.to_owned(),
        mcp_server_key("filesystem"),
        mcp_server_key("remote-docs"),
        mcp_server_key("issue-tracker"),
        mcp_server_key("paused-shell"),
        mcp_server_controls_key("filesystem"),
        mcp_server_toggle_key("filesystem"),
        mcp_server_trust_ask_key("filesystem"),
        mcp_server_trust_auto_key("filesystem"),
        mcp_server_pending_key("remote-docs"),
        mcp_server_update_error_key("paused-shell"),
    ] {
        assert!(
            has_key(&rt.rt, &key),
            "mcp-settings scene missing key {key}"
        );
        assert!(keys.contains(&key), "key list missing {key}");
    }
    let joined = texts.join("\n");
    for expected in [
        "MCP servers",
        "1 / 4 connected",
        "Trust and approvals",
        "Ask requires your approval before a server writes or acts.",
        "Auto lets the server act without asking for each tool action.",
        "filesystem",
        "Transport: stdio",
        "Enabled",
        "Connected",
        "Trust: ask",
        "Tools: 2",
        "read_file",
        "write_file",
        "remote-docs",
        "Trust: auto",
        "Disabled",
        "issue-tracker",
        "paused-shell",
        "Saving…",
        "Could not update MCP server paused-shell: change rejected by server",
        "Config file: ~/.anvil/mcp.json (or set ANVIL_MCP_CONFIG).",
        "No servers configured? Add one entry and choose Reload.",
    ] {
        assert!(
            joined.contains(expected),
            "mcp-settings scene missing {expected:?}:\n{joined}"
        );
    }
    // Explicit controls are present and selected states are visible on the scene.
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_ask_key("filesystem"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_auto_key("filesystem"))
            .description
            .as_deref()
            .is_some_and(|description| !description.starts_with("Selected."))
    );
    // The pending trust edit on remote-docs shows the queued/optimistic Ask selection.
    assert!(
        find_by_key(&rt.rt, &mcp_server_trust_ask_key("remote-docs"))
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected."))
    );
    assert!(
        find_by_key(&rt.rt, &mcp_server_toggle_key("paused-shell"))
            .label
            .as_deref()
            == Some("Disable paused-shell")
    );
    assert_eq!(
        find_by_key(&rt.rt, &mcp_server_toggle_key("issue-tracker"))
            .label
            .as_deref(),
        Some("Enable issue-tracker")
    );

    let (rt_again, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    viewport_has_no_overflow(&rt_again.rt, "deterministic mcp-settings scene");

    let (dark_rt, dark_keys, dark_texts) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark mcp-settings scene");
    assert_eq!(dark_keys, keys);
    assert_eq!(dark_texts, texts);
    assert!(dark_rt.rt.duplicate_keys().is_empty());

    let transport = Arc::new(McpSettingsTransport::default());
    let (mut compact_state, _) = base_state(transport.clone(), None, None);
    scenes::mcp_settings(&mut compact_state);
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
    assert_eq!(transport.update_calls().len(), 0);
    assert_eq!(transport.startup_calls(), 0);
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact mcp-settings scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    assert!(
        compact_rt.duplicate_keys().is_empty(),
        "duplicate keys in compact mcp-settings scene: {:?}",
        compact_rt.duplicate_keys()
    );
    let mut compact_keys = vec![
        MCP_DIALOG_KEY.to_owned(),
        MCP_DIALOG_SUMMARY_KEY.to_owned(),
        MCP_DIALOG_RELOAD_KEY.to_owned(),
        MCP_DIALOG_CLOSE_KEY.to_owned(),
        MCP_DIALOG_LIST_KEY.to_owned(),
        MCP_DIALOG_TRUST_COPY_KEY.to_owned(),
        mcp_server_key("filesystem"),
        mcp_server_controls_key("filesystem"),
        mcp_server_toggle_key("filesystem"),
        mcp_server_trust_ask_key("filesystem"),
        mcp_server_trust_auto_key("filesystem"),
    ];
    compact_keys.sort();
    compact_keys.dedup();
    for key in &compact_keys {
        let element = find_by_key(&compact_rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay visible with non-zero rect: {:?}",
            element.rect
        );
    }
    let toggle = find_by_key(&compact_rt, &mcp_server_toggle_key("filesystem")).rect;
    let ask = find_by_key(&compact_rt, &mcp_server_trust_ask_key("filesystem")).rect;
    let auto = find_by_key(&compact_rt, &mcp_server_trust_auto_key("filesystem")).rect;
    assert!(
        !intersects(toggle, ask) && !intersects(toggle, auto) && !intersects(ask, auto),
        "compact MCP controls must not overlap: toggle={toggle:?} ask={ask:?} auto={auto:?}"
    );
    let first_card = find_by_key(&compact_rt, &mcp_server_key("filesystem")).rect;
    assert!(
        first_card[2] > 0.0 && first_card[3] > 0.0,
        "compact first server card must stay visible: {first_card:?}"
    );
}
