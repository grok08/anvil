mod support;

use std::collections::VecDeque;
use std::net::TcpStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CopilotDeviceFlowPoll, CopilotDeviceFlowStart, CopilotDeviceFlowStatus,
    MemoryInspectorSnapshot, ModelCatalog, ProviderAuthStatus, ProviderQuotaSummary,
    ProviderUsageMeter, ProviderUsageMeterStatus, ResolveToolApprovalRequest, ThreadSnapshot,
    ThreadSummary,
};
use anvil_client::protocol::events::ToolApprovalDecision;
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes;
use anvil_desktop::views::answer::{approval_action_key, approval_card_key};
use anvil_desktop::views::dialogs::settings::{
    RESET_TIME_UNAVAILABLE, SETTINGS_DIALOG_CLOSE_KEY, SETTINGS_DIALOG_ERROR_KEY,
    SETTINGS_DIALOG_KEY, SETTINGS_DIALOG_METERS_KEY, SETTINGS_DIALOG_PROVIDER_KEY,
    SETTINGS_DIALOG_REFRESH_KEY, SETTINGS_DIALOG_STALE_KEY, SETTINGS_DIALOG_STATUS_KEY,
    SETTINGS_DIALOG_TITLE_KEY, SETTINGS_DIALOG_UNAVAILABLE_KEY, format_reset_time, percent_display,
    quota_limit_label, quota_meter_bar_key, quota_meter_fill_key, quota_meter_key,
    quota_meter_limit_key, quota_meter_percent_key, quota_meter_reset_key, quota_meter_status_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::{
    COPILOT_TRIGGER_KEY, MCP_SETTINGS_TRIGGER_KEY, MEMORY_INSPECTOR_TRIGGER_KEY,
    MODEL_PICKER_TRIGGER_KEY, SETTINGS_TRIGGER_KEY,
};
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, FakeClock, HttpTransport, RuntimeState, Transport,
};
use anvil_desktop::{app, app_spec};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, RecordedRequest, TestResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const OTHER_MODEL_ID: &str = "opencode-go/glm-5";
const THREAD_ID: &str = "thread-quota-approval";
const APPROVAL_ID: &str = "apr_quota_live";
const SENTINEL_DEVICE_CODE: &str = "fixture-device-code-secret-0904";

const NO_QUOTA_CATALOG_JSON: &str =
    r#"{"defaultModelId":"opencode-go/deepseek-v4.1-flash","models":[],"skills":[],"quota":null}"#;
const QUOTA_CATALOG_JSON: &str = r#"{"defaultModelId":"opencode-go/deepseek-v4.1-flash","models":[],"skills":[],"quota":{"provider":"opencode-go","rolling":{"status":"ok","percent":12,"resetsAt":"2026-12-18T20:00:00Z"},"weekly":{"status":"rate-limited","percent":100,"resetsAt":"2026-12-21T09:30:00Z"},"monthly":{"status":"ok","percent":42.5,"resetsAt":"2027-01-01T00:00:00Z"}}}"#;

fn lock_quota_test() -> MutexGuard<'static, ()> {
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

fn catalog_with(
    quota: Option<ProviderQuotaSummary>,
    default_model_id: &str,
    models: Vec<ModelProfile>,
) -> ModelCatalog {
    ModelCatalog {
        default_model_id: default_model_id.to_owned(),
        models,
        skills: Vec::new(),
        quota,
    }
}

fn model_catalog() -> ModelCatalog {
    catalog_with(None, MODEL_ID, vec![profile(MODEL_ID, "opencode-go")])
}

fn quota_meter(
    percent: f64,
    status: ProviderUsageMeterStatus,
    resets_at: &str,
) -> ProviderUsageMeter {
    ProviderUsageMeter {
        status,
        percent,
        resets_at: resets_at.to_owned(),
    }
}

fn quota_basic(rolling: f64, weekly: f64, monthly: f64) -> ProviderQuotaSummary {
    ProviderQuotaSummary {
        provider: "opencode-go".to_owned(),
        rolling: quota_meter(
            rolling,
            ProviderUsageMeterStatus::Ok,
            "2026-12-18T20:00:00.000Z",
        ),
        weekly: quota_meter(
            weekly,
            ProviderUsageMeterStatus::Ok,
            "2026-12-21T09:30:00.000Z",
        ),
        monthly: quota_meter(
            monthly,
            ProviderUsageMeterStatus::Ok,
            "2027-01-01T00:00:00.000Z",
        ),
    }
}

fn quota_catalog(quota: Option<ProviderQuotaSummary>) -> ModelCatalog {
    catalog_with(quota, MODEL_ID, vec![profile(MODEL_ID, "opencode-go")])
}

fn auth_status(connected: bool, account_label: Option<&str>) -> ProviderAuthStatus {
    ProviderAuthStatus {
        provider: "github-copilot".to_owned(),
        connected,
        account_label: account_label.map(str::to_owned),
        expires_at: None,
        error: None,
    }
}

fn flow_start(interval: u32, expires_in: u32) -> CopilotDeviceFlowStart {
    CopilotDeviceFlowStart {
        device_code: SENTINEL_DEVICE_CODE.to_owned(),
        user_code: "ABCD-1234".to_owned(),
        verification_uri: "https://github.com/login/device".to_owned(),
        expires_in,
        interval,
    }
}

fn poll(status: CopilotDeviceFlowStatus, account_label: Option<&str>) -> CopilotDeviceFlowPoll {
    CopilotDeviceFlowPoll {
        status,
        account_label: account_label.map(str::to_owned),
    }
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

struct Step<T> {
    gate: Option<Arc<Gate>>,
    result: Result<T, &'static str>,
}

#[derive(Default)]
struct QuotaTransportState {
    quota_steps: VecDeque<Step<ModelCatalog>>,
    catalog_steps: VecDeque<Step<ModelCatalog>>,
    auth_steps: VecDeque<Result<Vec<ProviderAuthStatus>, &'static str>>,
    start_steps: VecDeque<Result<CopilotDeviceFlowStart, &'static str>>,
    poll_steps: VecDeque<Result<CopilotDeviceFlowPoll, &'static str>>,
    disconnect_steps: VecDeque<Result<(), &'static str>>,
    approval_steps: VecDeque<Result<bool, &'static str>>,
    quota_calls: usize,
    catalog_calls: usize,
    auth_calls: usize,
    start_calls: usize,
    poll_calls: usize,
    disconnect_calls: usize,
    approval_calls: usize,
    health_calls: usize,
    projects_calls: usize,
    threads_calls: usize,
    mcp_calls: usize,
    memory_calls: usize,
}

#[derive(Clone, Default)]
struct QuotaTransport {
    state: Arc<Mutex<QuotaTransportState>>,
}

impl std::fmt::Debug for QuotaTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("QuotaTransport")
            .field("quota_calls", &state.quota_calls)
            .field("catalog_calls", &state.catalog_calls)
            .field("auth_calls", &state.auth_calls)
            .field("approval_calls", &state.approval_calls)
            .finish()
    }
}

fn scripted_error(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl QuotaTransport {
    fn push_quota_ok(&self, catalog: ModelCatalog) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .quota_steps
            .push_back(Step {
                gate: None,
                result: Ok(catalog),
            });
    }

    fn push_quota_gated(&self, gate: Arc<Gate>, catalog: ModelCatalog) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .quota_steps
            .push_back(Step {
                gate: Some(gate),
                result: Ok(catalog),
            });
    }

    fn push_quota_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .quota_steps
            .push_back(Step {
                gate: None,
                result: Err(reason),
            });
    }

    fn push_auth_ok(&self, providers: Vec<ProviderAuthStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .auth_steps
            .push_back(Ok(providers));
    }

    fn push_start_ok(&self, start: CopilotDeviceFlowStart) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .start_steps
            .push_back(Ok(start));
    }

    fn push_poll_ok(&self, poll: CopilotDeviceFlowPoll) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_steps
            .push_back(Ok(poll));
    }

    fn push_disconnect_ok(&self) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect_steps
            .push_back(Ok(()));
    }

    fn push_approval(&self, result: Result<bool, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_steps
            .push_back(result);
    }

    fn quota_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .quota_calls
    }

    fn catalog_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .catalog_calls
    }

    fn auth_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .auth_calls
    }

    fn poll_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_calls
    }

    fn disconnect_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect_calls
    }

    fn approval_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_calls
    }

    fn total_calls(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.quota_calls
            + state.catalog_calls
            + state.auth_calls
            + state.start_calls
            + state.poll_calls
            + state.disconnect_calls
            + state.approval_calls
            + state.health_calls
            + state.projects_calls
            + state.threads_calls
            + state.mcp_calls
            + state.memory_calls
    }
}

impl Transport for QuotaTransport {
    fn health(&self) -> Result<Health, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.health_calls += 1;
        Ok(Health {
            ok: true,
            version: "quota-loopback".to_owned(),
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.catalog_calls += 1;
            state.catalog_steps.pop_front()
        };
        let Some(step) = step else {
            return Ok(model_catalog());
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("catalog", reason))
    }

    fn catalog_with_quota(&self) -> Result<ModelCatalog, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.quota_calls += 1;
            state.quota_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("quota", "no scripted quota response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("quota", reason))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .projects_calls += 1;
        Ok(Vec::new())
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads_calls += 1;
        Ok(Vec::new())
    }

    fn list_mcp_servers(
        &self,
    ) -> Result<Vec<anvil_client::protocol::api::McpServerStatus>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .mcp_calls += 1;
        Ok(Vec::new())
    }

    fn provider_auth(&self) -> Result<Vec<ProviderAuthStatus>, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.auth_calls += 1;
            state.auth_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("providerAuth", "no scripted auth response"));
        };
        step.map_err(|reason| scripted_error("providerAuth", reason))
    }

    fn start_copilot_device_flow(&self) -> Result<CopilotDeviceFlowStart, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.start_calls += 1;
            state.start_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("copilotStart", "no scripted start response"));
        };
        step.map_err(|reason| scripted_error("copilotStart", reason))
    }

    fn poll_copilot_device_flow(
        &self,
        _device_code: &str,
    ) -> Result<CopilotDeviceFlowPoll, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.poll_calls += 1;
            state.poll_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("copilotPoll", "no scripted poll response"));
        };
        step.map_err(|reason| scripted_error("copilotPoll", reason))
    }

    fn disconnect_copilot(&self) -> Result<(), ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.disconnect_calls += 1;
            state.disconnect_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error(
                "copilotDisconnect",
                "no scripted disconnect response",
            ));
        };
        step.map_err(|reason| scripted_error("copilotDisconnect", reason))
    }

    fn get_memory_snapshot(
        &self,
        _project_id: Option<&str>,
        _wait_for_extraction: bool,
    ) -> Result<MemoryInspectorSnapshot, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .memory_calls += 1;
        Err(scripted_error("memory", "no scripted memory response"))
    }

    fn resolve_tool_approval(
        &self,
        _thread_id: &str,
        _approval_id: &str,
        _request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.approval_calls += 1;
            state.approval_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error(
                "resolveToolApproval",
                "no scripted approval response",
            ));
        };
        step.map_err(|reason| scripted_error("resolveToolApproval", reason))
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

    fn set_time(&mut self, target: f64) {
        assert!(
            target >= self.time - 1e-9,
            "fake clock cannot move backwards from {} to {target}",
            self.time
        );
        self.time = target;
        self.clock.set(target);
        self.rt.frame(target);
        self.rt.settle_all();
        self.rt.frame(target);
    }

    fn advance(&mut self, seconds: f64) {
        self.set_time(self.time + seconds);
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
                    "timed out waiting for {label}; open={} quota_state={:?} quota_some={} stale={} pending_quota={} discarded_quota={} active={} pending_requests={} catalog_status={:?} copilot_open={} copilot_connected={} pending_auth={} pending_disconnect={} approval_pending={}",
                    self.rt.state.settings.open,
                    self.rt.state.settings.status,
                    self.rt.state.settings.quota.is_some(),
                    self.rt.state.settings.quota_stale,
                    self.rt.state.pending_quota_requests.len(),
                    self.rt.state.discarded_quota_requests.len(),
                    self.rt.state.runtime.active_request_count(),
                    self.rt.state.pending_requests.len(),
                    self.rt.state.catalog_status,
                    self.rt.state.copilot.open,
                    self.rt.state.copilot_connected(),
                    self.rt.state.pending_copilot_auth.len(),
                    self.rt.state.pending_copilot_disconnect.len(),
                    self.rt.state.pending_approval_decisions.len(),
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

fn base_state<T: Transport + 'static>(transport: Arc<T>) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic quota transport");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(model_catalog());
    state.catalog_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(Vec::new());
    state.threads_status = LoadState::Ready;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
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

fn intersects(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

fn open_settings_from_topbar(rt: &mut TestRuntime) {
    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
}

fn wait_quota_ready(rt: &mut TestRuntime) {
    rt.wait_until("provider usage ready", |state| {
        state.settings.open
            && state.settings.status == LoadState::Ready
            && state.pending_quota_requests.is_empty()
    });
}

fn wait_quota_failed(rt: &mut TestRuntime) {
    rt.wait_until("provider usage refresh failed", |state| {
        state.settings.open
            && matches!(state.settings.status, LoadState::Failed(_))
            && state.pending_quota_requests.is_empty()
    });
}

fn wait_quota_settled(rt: &mut TestRuntime) {
    rt.wait_until("quota replies settled", |state| {
        state.pending_quota_requests.is_empty()
            && state.discarded_quota_requests.is_empty()
            && state.runtime.active_request_count() == 0
    });
}

fn route_quota_loopback(request: RecordedRequest, mut stream: TcpStream) {
    let response = match (request.method.as_str(), request.target.as_str()) {
        ("GET", "/api/health") => CannedResponse::json(200, r#"{"ok":true,"version":"loopback"}"#),
        ("GET", "/api/projects") => CannedResponse::json(200, r#"{"projects":[]}"#),
        ("GET", "/api/threads") => CannedResponse::json(200, r#"{"threads":[]}"#),
        ("GET", "/api/models?includeQuota=false") => {
            CannedResponse::json(200, NO_QUOTA_CATALOG_JSON)
        }
        ("GET", "/api/models") => CannedResponse::json(200, QUOTA_CATALOG_JSON),
        _ => CannedResponse::json(
            500,
            r#"{"error":"unexpected","message":"unexpected loopback request"}"#,
        ),
    };
    let _ = support::send_response(&mut stream, &response);
}

fn thread_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: "Provider usage approval review".to_owned(),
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

fn route_to(thread_id: &str, turn_id: &str) -> String {
    format!(
        r#"{{"type":"turn/started","threadId":"{thread_id}","turnId":"{turn_id}","clientMessageId":"msg-{turn_id}","route":{{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}}}"#
    )
}

fn seed_live_approval(state: &mut AppState, thread_id: &str, turn_id: &str) {
    let raw = format!(
        "data: {}\n\ndata: {{\"type\":\"tool/approvalRequired\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"itemId\":\"itm-quota-approval-tool\",\"approvalId\":\"{APPROVAL_ID}\",\"server\":\"filesystem\",\"toolName\":\"write_file\",\"argsPreview\":\"write notes.md\",\"reason\":\"Writes outside the workspace\"}}\n\ndata: {{\"type\":\"item/started\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"itemId\":\"itm-quota-approval-answer\",\"role\":\"bubble\",\"itemKind\":\"agentMessage\"}}\n\ndata: {{\"type\":\"turn/completed\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"status\":\"completed\"}}\n\n",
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
fn client_quota_routes_use_exact_models_request_and_catalog_keeps_include_quota_false() {
    let _guard = lock_quota_test();
    let server = TestServer::start(vec![
        CannedResponse::json(200, NO_QUOTA_CATALOG_JSON),
        CannedResponse::json(200, QUOTA_CATALOG_JSON),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");

    let plain = client.catalog().expect("normal catalog");
    assert!(plain.quota.is_none());
    let with_quota = client
        .catalog_with_quota()
        .expect("quota-inclusive catalog");
    let quota = with_quota
        .quota
        .expect("quota decoded from models response");
    assert_eq!(quota.provider, "opencode-go");
    assert_eq!(quota.rolling.percent, 12.0);
    assert_eq!(quota.weekly.status, ProviderUsageMeterStatus::RateLimited);
    assert_eq!(quota.monthly.percent, 42.5);

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/models?includeQuota=false");
    assert_eq!(requests[0].header("Accept"), Some("application/json"));
    assert_eq!(requests[1].method, "GET");
    assert_eq!(requests[1].target, "/api/models");
    assert_eq!(requests[1].header("Accept"), Some("application/json"));
}

#[test]
fn loopback_startup_keeps_catalog_quota_free_and_opening_settings_requests_models_with_quota() {
    let _guard = lock_quota_test();
    let server = TestServer::start_with(
        (0..16)
            .map(|_| TestResponse::handler(route_quota_loopback))
            .collect(),
    );
    let client = Client::new(&server.base_url()).expect("loopback client");
    let transport = Arc::new(HttpTransport::new(client));
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect loopback runtime");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = false;
    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt.update(|state, _tx| {
        assert!(state.begin_startup());
    });
    rt.pump();
    rt.wait_until("loopback startup settled", |state| {
        state.catalog_status == LoadState::Ready
            && state.health_status == LoadState::Ready
            && state.projects_status == LoadState::Ready
            && state.threads_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.target == "/api/models")
            .count(),
        0,
        "startup must not request provider usage: {requests:?}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.target == "/api/models?includeQuota=false")
            .count(),
        1,
        "{requests:?}"
    );
    assert!(rt.rt.state.settings.quota.is_none());
    assert!(!rt.rt.state.settings.open);
    let original_catalog = rt.rt.state.catalog.clone().expect("startup catalog");
    assert!(original_catalog.quota.is_none());
    let original_selection = rt.rt.state.selected_model.clone();
    assert_eq!(
        original_selection,
        Some(ModelSelection::Provider(MODEL_ID.to_owned()))
    );
    let original_seq = rt.rt.state.selection_seq;

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.method == "GET" && request.target == "/api/models")
            .count(),
        1,
        "opening settings must request quota through GET /api/models: {requests:?}"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.target == "/api/models?includeQuota=false")
            .count(),
        1
    );
    let quota = rt.rt.state.settings.quota.as_ref().expect("quota applied");
    assert_eq!(quota.provider, "opencode-go");
    assert_eq!(
        rt.rt.state.catalog.as_ref(),
        Some(&original_catalog),
        "quota response must not replace the startup catalog"
    );
    assert_eq!(rt.rt.state.selected_model, original_selection);
    assert_eq!(rt.rt.state.selection_seq, original_seq);
    assert!(rt.rt.state.model_fallback_notice.is_none());
    viewport_has_no_overflow(&rt.rt, "quota loopback dialog");
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("OpenCode Go usage"), "{rendered}");
    assert!(rendered.contains("12% used"), "{rendered}");
}

#[test]
fn opening_settings_loads_quota_once_on_demand_and_reopen_loads_fresh_without_polling() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(Some(quota_basic(20.0, 40.0, 60.0))));
    transport.push_quota_ok(quota_catalog(Some(quota_basic(30.0, 50.0, 70.0))));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    rt.advance(120.0);
    for _ in 0..8 {
        rt.frame_at_current();
    }
    rt.settle();
    assert_eq!(
        transport.quota_calls(),
        0,
        "closed settings must not load quota"
    );
    assert_eq!(
        transport.total_calls(),
        0,
        "startup is suppressed in this state"
    );
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 1);
    assert_eq!(
        transport.catalog_calls(),
        0,
        "quota uses its dedicated path"
    );
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("OpenCode Go usage"), "{rendered}");
    assert!(rendered.contains("20% used"), "{rendered}");
    assert!(rendered.contains("Usage refreshed."), "{rendered}");
    viewport_has_no_overflow(&rt.rt, "on-demand quota dialog");

    rt.advance(900.0);
    for _ in 0..12 {
        rt.frame_at_current();
    }
    rt.settle();
    assert_eq!(
        transport.quota_calls(),
        1,
        "no idle polling or recurring quota timer while open"
    );

    rt.click_key(SETTINGS_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.settings.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_UNAVAILABLE_KEY));
    rt.advance(900.0);
    for _ in 0..8 {
        rt.frame_at_current();
    }
    rt.settle();
    assert_eq!(transport.quota_calls(), 1, "closed settings must not poll");

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2, "reopening loads fresh truth");
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("30% used"), "{rendered}");
    assert!(!rendered.contains("20% used"), "{rendered}");
}

#[test]
fn null_quota_renders_unavailable_without_fabricated_meters() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(None));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert!(rt.rt.state.settings.quota.is_none());
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_UNAVAILABLE_KEY));
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_ERROR_KEY));
    for id in ["rolling", "weekly", "monthly"] {
        assert!(
            !has_key(&rt.rt, &quota_meter_key(id)),
            "missing quota must not fabricate {id} meters"
        );
    }
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Usage unavailable"), "{rendered}");
    assert!(!rendered.contains("% used"), "{rendered}");
    assert!(!rendered.contains("Limit reached"), "{rendered}");
    assert_eq!(
        subtree_text(&rt.rt, SETTINGS_DIALOG_STATUS_KEY),
        "Provider usage is unavailable."
    );
    viewport_has_no_overflow(&rt.rt, "unavailable quota dialog");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
}

#[test]
fn zero_hundred_rate_limited_and_near_limit_render_numeric_bars_and_text_indications() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    let quota = ProviderQuotaSummary {
        provider: "opencode-go".to_owned(),
        rolling: quota_meter(
            0.0,
            ProviderUsageMeterStatus::Ok,
            "2026-12-18T20:00:00.000Z",
        ),
        weekly: quota_meter(
            100.0,
            ProviderUsageMeterStatus::RateLimited,
            "2026-12-21T09:30:00.000Z",
        ),
        monthly: quota_meter(
            92.5,
            ProviderUsageMeterStatus::Ok,
            "2027-01-01T00:00:00.000Z",
        ),
    };
    transport.push_quota_ok(quota_catalog(Some(quota)));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);

    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_percent_key("rolling"))
            .text
            .as_deref(),
        Some("0% used")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_percent_key("weekly"))
            .text
            .as_deref(),
        Some("100% used")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_percent_key("monthly"))
            .text
            .as_deref(),
        Some("93% used")
    );

    assert!(!has_key(&rt.rt, &quota_meter_limit_key("rolling")));
    assert!(!has_key(&rt.rt, &quota_meter_status_key("rolling")));
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_limit_key("weekly"))
            .text
            .as_deref(),
        Some("Limit reached")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_status_key("weekly"))
            .text
            .as_deref(),
        Some("Rate limited")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_limit_key("monthly"))
            .text
            .as_deref(),
        Some("Near limit")
    );
    assert!(!has_key(&rt.rt, &quota_meter_status_key("monthly")));

    let rolling_meter = find_by_key(&rt.rt, &quota_meter_key("rolling"));
    assert_eq!(rolling_meter.role, "meter");
    let rolling_a11y = format!(
        "{} {}",
        rolling_meter.label.unwrap_or_default(),
        rolling_meter.description.unwrap_or_default()
    );
    assert!(
        rolling_a11y.contains("5h rolling usage meter"),
        "{rolling_a11y}"
    );
    assert!(rolling_a11y.contains("0% used"), "{rolling_a11y}");
    assert!(rolling_a11y.contains("Within allowance"), "{rolling_a11y}");

    let weekly_meter = find_by_key(&rt.rt, &quota_meter_key("weekly"));
    assert_eq!(weekly_meter.role, "meter");
    let weekly_a11y = format!(
        "{} {}",
        weekly_meter.label.unwrap_or_default(),
        weekly_meter.description.unwrap_or_default()
    );
    for expected in [
        "Weekly usage meter",
        "100% used",
        "Rate limited",
        "Limit reached",
        "Resets 2026-12-21 09:30 UTC",
    ] {
        assert!(
            weekly_a11y.contains(expected),
            "missing {expected:?}: {weekly_a11y}"
        );
    }
    let monthly_meter = find_by_key(&rt.rt, &quota_meter_key("monthly"));
    let monthly_a11y = format!(
        "{} {}",
        monthly_meter.label.unwrap_or_default(),
        monthly_meter.description.unwrap_or_default()
    );
    for expected in ["Monthly usage meter", "93% used", "Near limit"] {
        assert!(
            monthly_a11y.contains(expected),
            "missing {expected:?}: {monthly_a11y}"
        );
    }
    let a11y = rt.rt.accessibility_json().to_string();
    for expected in [
        "Rate limited",
        "Limit reached",
        "Near limit",
        "0% used",
        "100% used",
        "Weekly usage meter",
    ] {
        assert!(
            a11y.contains(expected),
            "accessibility tree missing {expected:?}"
        );
    }

    let rolling_track = find_by_key(&rt.rt, &quota_meter_bar_key("rolling")).rect;
    let weekly_track = find_by_key(&rt.rt, &quota_meter_bar_key("weekly")).rect;
    let monthly_track = find_by_key(&rt.rt, &quota_meter_bar_key("monthly")).rect;
    assert!(rolling_track[2] > 50.0, "{rolling_track:?}");
    assert!((rolling_track[2] - weekly_track[2]).abs() < 0.5);
    assert!((rolling_track[2] - monthly_track[2]).abs() < 0.5);
    let rolling_fill = find_by_key(&rt.rt, &quota_meter_fill_key("rolling")).rect;
    let weekly_fill = find_by_key(&rt.rt, &quota_meter_fill_key("weekly")).rect;
    let monthly_fill = find_by_key(&rt.rt, &quota_meter_fill_key("monthly")).rect;
    assert!(
        rolling_fill[2] <= 1.0,
        "0% fill must remain at zero: {rolling_fill:?}"
    );
    assert!(
        weekly_fill[2] >= weekly_track[2] - 4.5,
        "100% fill must reach the full track: {weekly_fill:?} vs {weekly_track:?}"
    );
    assert!(
        monthly_fill[2] > rolling_fill[2] + 20.0 && monthly_fill[2] < weekly_fill[2] * 0.99,
        "93% fill must be proportional: monthly={monthly_fill:?} weekly={weekly_fill:?}"
    );
    assert!(rolling_fill[0] >= rolling_track[0] - 0.5);
    assert!(weekly_fill[0] + weekly_fill[2] <= weekly_track[0] + weekly_track[2] + 0.5);

    viewport_has_no_overflow(&rt.rt, "quota meters");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
}

#[test]
fn percent_bounds_clamp_for_display_and_bars_safely() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    let quota = ProviderQuotaSummary {
        provider: "opencode-go".to_owned(),
        rolling: quota_meter(
            -25.0,
            ProviderUsageMeterStatus::Ok,
            "2026-12-18T20:00:00.000Z",
        ),
        weekly: quota_meter(
            250.0,
            ProviderUsageMeterStatus::Ok,
            "2026-12-21T09:30:00.000Z",
        ),
        monthly: quota_meter(
            100.4,
            ProviderUsageMeterStatus::Ok,
            "2027-01-01T00:00:00.000Z",
        ),
    };
    transport.push_quota_ok(quota_catalog(Some(quota)));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_percent_key("rolling"))
            .text
            .as_deref(),
        Some("0% used")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_percent_key("weekly"))
            .text
            .as_deref(),
        Some("100% used")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_percent_key("monthly"))
            .text
            .as_deref(),
        Some("100% used")
    );
    assert!(!has_key(&rt.rt, &quota_meter_limit_key("rolling")));
    for id in ["weekly", "monthly"] {
        assert_eq!(
            find_by_key(&rt.rt, &quota_meter_limit_key(id))
                .text
                .as_deref(),
            Some("Limit reached")
        );
    }
    let track = find_by_key(&rt.rt, &quota_meter_bar_key("weekly")).rect;
    let rolling_fill = find_by_key(&rt.rt, &quota_meter_fill_key("rolling")).rect;
    let weekly_fill = find_by_key(&rt.rt, &quota_meter_fill_key("weekly")).rect;
    let monthly_fill = find_by_key(&rt.rt, &quota_meter_fill_key("monthly")).rect;
    assert!(rolling_fill[2] <= 1.0, "{rolling_fill:?}");
    for fill in [weekly_fill, monthly_fill] {
        assert!(fill[2] <= track[2] + 1.0, "{fill:?} vs {track:?}");
        assert!(fill[2] >= track[2] - 4.5, "{fill:?} vs {track:?}");
    }
    viewport_has_no_overflow(&rt.rt, "clamped quota meters");
    assert_eq!(percent_display(-25.0), 0);
    assert_eq!(percent_display(250.0), 100);
    assert_eq!(percent_display(99.6), 100);
    assert_eq!(quota_limit_label(99.6), Some("Limit reached"));
    assert_eq!(quota_limit_label(84.6), Some("Near limit"));
    assert_eq!(quota_limit_label(84.4), None);
}

#[test]
fn valid_and_invalid_reset_times_render_readable_or_safe_fallback() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    let quota = ProviderQuotaSummary {
        provider: "opencode-go".to_owned(),
        rolling: quota_meter(10.0, ProviderUsageMeterStatus::Ok, "not-a-timestamp"),
        weekly: quota_meter(
            20.0,
            ProviderUsageMeterStatus::Ok,
            "2026-12-18T20:05:00.000Z",
        ),
        monthly: quota_meter(30.0, ProviderUsageMeterStatus::Ok, "2026-13-40T25:61:61Z"),
    };
    transport.push_quota_ok(quota_catalog(Some(quota)));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_reset_key("rolling"))
            .text
            .as_deref(),
        Some(RESET_TIME_UNAVAILABLE)
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_reset_key("weekly"))
            .text
            .as_deref(),
        Some("Resets 2026-12-18 20:05 UTC")
    );
    assert_eq!(
        find_by_key(&rt.rt, &quota_meter_reset_key("monthly"))
            .text
            .as_deref(),
        Some(RESET_TIME_UNAVAILABLE)
    );
    assert_eq!(format_reset_time(""), RESET_TIME_UNAVAILABLE);
    assert_eq!(format_reset_time("garbage"), RESET_TIME_UNAVAILABLE);
    assert_eq!(
        format_reset_time("2026-02-29T10:00:00Z"),
        RESET_TIME_UNAVAILABLE
    );
    assert_eq!(
        format_reset_time("2024-02-29T10:00:00Z"),
        "Resets 2024-02-29 10:00 UTC"
    );
    assert_eq!(
        format_reset_time("2026-12-18T22:05:00+02:00"),
        "Resets 2026-12-18 22:05 UTC+02:00"
    );
    viewport_has_no_overflow(&rt.rt, "invalid reset times");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
}

#[test]
fn refresh_error_is_scoped_retains_last_confirmed_quota_and_never_invents_meters() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(Some(quota_basic(25.0, 40.0, 55.0))));
    transport.push_quota_err("provider usage endpoint failed");
    transport.push_quota_err("second provider usage failure");
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert!(all_text(&rt.rt).contains("25% used"));

    rt.click_key(SETTINGS_DIALOG_REFRESH_KEY);
    wait_quota_failed(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    let error = find_by_key(&rt.rt, SETTINGS_DIALOG_ERROR_KEY);
    assert_eq!(error.role, "alert");
    let error_text = error.text.unwrap_or_default();
    assert!(
        error_text.contains("Could not load provider usage"),
        "{error_text}"
    );
    assert!(
        error_text.contains("provider usage endpoint failed"),
        "{error_text}"
    );
    assert_eq!(
        subtree_text(&rt.rt, SETTINGS_DIALOG_STATUS_KEY),
        "Refresh failed; showing last confirmed usage."
    );
    for (id, expected) in [
        ("rolling", "25% used"),
        ("weekly", "40% used"),
        ("monthly", "55% used"),
    ] {
        assert_eq!(
            find_by_key(&rt.rt, &quota_meter_percent_key(id))
                .text
                .as_deref(),
            Some(expected),
            "last confirmed {id} percentage must be retained"
        );
    }
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("25% used"), "{rendered}");
    assert!(rendered.contains("40% used"), "{rendered}");
    assert!(rendered.contains("55% used"), "{rendered}");
    viewport_has_no_overflow(&rt.rt, "retained quota after refresh error");

    rt.click_key(SETTINGS_DIALOG_CLOSE_KEY);
    open_settings_from_topbar(&mut rt);
    wait_quota_failed(&mut rt);
    assert_eq!(transport.quota_calls(), 3);
    assert!(rt.rt.state.settings.quota.is_none());
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_ERROR_KEY));
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_UNAVAILABLE_KEY));
    assert_eq!(
        subtree_text(&rt.rt, SETTINGS_DIALOG_STATUS_KEY),
        "Usage unavailable."
    );
    for id in ["rolling", "weekly", "monthly"] {
        assert!(
            !has_key(&rt.rt, &quota_meter_key(id)),
            "failed initial load must not fabricate {id} meters"
        );
    }
    let rendered = all_text(&rt.rt);
    assert!(!rendered.contains("% used"), "{rendered}");
    assert!(
        rendered.contains("second provider usage failure"),
        "{rendered}"
    );
}

#[test]
fn explicit_refresh_guards_double_clicks_and_allows_one_inflight_request() {
    let _guard = lock_quota_test();
    let gate = Gate::new();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(Some(quota_basic(20.0, 40.0, 60.0))));
    transport.push_quota_gated(
        gate.clone(),
        quota_catalog(Some(quota_basic(50.0, 60.0, 70.0))),
    );
    transport.push_quota_ok(quota_catalog(Some(quota_basic(80.0, 90.0, 95.0))));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 1);

    rt.click_key(SETTINGS_DIALOG_REFRESH_KEY);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "explicit refresh must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(transport.quota_calls(), 2);
    assert!(rt.rt.state.quota_request_in_flight());
    let button = find_by_key(&rt.rt, SETTINGS_DIALOG_REFRESH_KEY);
    assert!(button.disabled && !button.focusable, "{button:?}");
    assert_eq!(
        subtree_text(&rt.rt, SETTINGS_DIALOG_REFRESH_KEY),
        "Refreshing…"
    );
    assert_eq!(
        subtree_text(&rt.rt, SETTINGS_DIALOG_STATUS_KEY),
        "Refreshing provider usage…"
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("20% used"), "{rendered}");

    rt.click_key(SETTINGS_DIALOG_REFRESH_KEY);
    rt.rt.update(|state, _tx| {
        assert!(!state.refresh_quota());
    });
    rt.pump();
    rt.settle();
    assert_eq!(
        transport.quota_calls(),
        2,
        "disabled button and state guard must drop duplicate clicks"
    );
    rt.advance(120.0);
    for _ in 0..8 {
        rt.frame_at_current();
    }
    rt.settle();
    assert_eq!(
        transport.quota_calls(),
        2,
        "no parallel refresh while in flight"
    );

    gate.release();
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    let button = find_by_key(&rt.rt, SETTINGS_DIALOG_REFRESH_KEY);
    assert!(button.focusable && !button.disabled, "{button:?}");
    assert_eq!(
        subtree_text(&rt.rt, SETTINGS_DIALOG_REFRESH_KEY),
        "Refresh usage"
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("50% used"), "{rendered}");
    assert!(!rendered.contains("20% used"), "{rendered}");

    rt.click_key(SETTINGS_DIALOG_REFRESH_KEY);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 3);
    assert!(all_text(&rt.rt).contains("80% used"));
}

#[test]
fn stale_quota_reply_after_close_and_reopen_is_consumed_and_ignored() {
    let _guard = lock_quota_test();
    let gate = Gate::new();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_gated(
        gate.clone(),
        quota_catalog(Some(quota_basic(11.0, 22.0, 33.0))),
    );
    transport.push_quota_ok(quota_catalog(Some(quota_basic(77.0, 66.0, 55.0))));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);

    open_settings_from_topbar(&mut rt);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.settle();
    assert_eq!(transport.quota_calls(), 1);
    assert!(rt.rt.state.quota_request_in_flight());
    assert!(!all_text(&rt.rt).contains("% used"));

    rt.click_key(SETTINGS_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.settings.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(SETTINGS_TRIGGER_KEY.to_owned())
    );
    assert_eq!(rt.rt.state.discarded_quota_requests.len(), 1);
    assert!(rt.rt.state.pending_quota_requests.is_empty());

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("77% used"), "{rendered}");
    assert!(!rendered.contains("11% used"), "{rendered}");

    gate.release();
    wait_quota_settled(&mut rt);
    rt.settle();
    assert_eq!(transport.quota_calls(), 2);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("77% used"), "{rendered}");
    assert!(!rendered.contains("11% used"), "{rendered}");
    assert_eq!(
        rt.rt.state.settings.quota,
        Some(quota_basic(77.0, 66.0, 55.0))
    );
    assert_eq!(rt.rt.state.settings.status, LoadState::Ready);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_ERROR_KEY));
    assert!(rt.rt.state.discarded_quota_requests.is_empty());
}

#[test]
fn reconnect_invalidates_inflight_quota_reply_and_reloads_open_dialog_fresh() {
    let _guard = lock_quota_test();
    let gate = Gate::new();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_gated(
        gate.clone(),
        quota_catalog(Some(quota_basic(15.0, 25.0, 35.0))),
    );
    transport.push_quota_ok(quota_catalog(Some(quota_basic(85.0, 75.0, 65.0))));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.settle();
    assert_eq!(transport.quota_calls(), 1);
    assert!(rt.rt.state.settings.quota.is_none());

    rt.rt.update(|state, _tx| {
        state
            .reconnect(DEFAULT_SERVER_URL)
            .expect("same-origin reconnect");
    });
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.settings.open);
    assert!(rt.rt.state.pending_quota_requests.is_empty());
    rt.wait_until("reconnect quota reload settles", |state| {
        state.settings.open
            && state.settings.quota == Some(quota_basic(85.0, 75.0, 65.0))
            && state.settings.status == LoadState::Ready
            && state.pending_quota_requests.is_empty()
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.quota_calls(), 2);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("85% used"), "{rendered}");
    assert!(!rendered.contains("15% used"), "{rendered}");

    gate.release();
    wait_quota_settled(&mut rt);
    rt.settle();
    assert_eq!(transport.quota_calls(), 2);
    assert_eq!(
        rt.rt.state.settings.quota,
        Some(quota_basic(85.0, 75.0, 65.0))
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("85% used"), "{rendered}");
    assert!(!rendered.contains("15% used"), "{rendered}");
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_ERROR_KEY));
}

#[test]
fn selected_model_and_catalog_are_preserved_across_quota_refresh() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    let mut initial_catalog = model_catalog();
    initial_catalog
        .models
        .push(profile(OTHER_MODEL_ID, "opencode-go"));
    transport.push_quota_ok(catalog_with(
        Some(quota_basic(10.0, 20.0, 30.0)),
        "different/default",
        vec![profile("other/model", "other")],
    ));
    transport.push_quota_ok(catalog_with(
        Some(quota_basic(40.0, 50.0, 60.0)),
        "another/default",
        Vec::new(),
    ));
    let (mut state, clock) = base_state(transport.clone());
    state.catalog = Some(initial_catalog.clone());
    state.selected_model = Some(ModelSelection::Provider(OTHER_MODEL_ID.to_owned()));
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(all_text(&rt.rt).contains("GLM 5"));

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(rt.rt.state.catalog.as_ref(), Some(&initial_catalog));
    assert_eq!(
        rt.rt.state.selected_model,
        Some(ModelSelection::Provider(OTHER_MODEL_ID.to_owned()))
    );
    assert_eq!(rt.rt.state.selection_seq, 1);
    assert!(rt.rt.state.model_fallback_notice.is_none());
    assert_eq!(rt.rt.state.catalog_status, LoadState::Ready);
    assert!(all_text(&rt.rt).contains("10% used"));
    assert!(all_text(&rt.rt).contains("GLM 5"));

    rt.click_key(SETTINGS_DIALOG_REFRESH_KEY);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    assert_eq!(rt.rt.state.catalog.as_ref(), Some(&initial_catalog));
    assert_eq!(
        rt.rt.state.selected_model,
        Some(ModelSelection::Provider(OTHER_MODEL_ID.to_owned()))
    );
    assert_eq!(rt.rt.state.selection_seq, 1);
    assert!(rt.rt.state.model_fallback_notice.is_none());
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("40% used"), "{rendered}");
    assert!(rendered.contains("GLM 5"), "{rendered}");
}

#[test]
fn provider_change_marks_open_usage_stale_without_polling_and_refresh_loads_fresh() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(Some(quota_basic(10.0, 20.0, 30.0))));
    transport.push_quota_ok(quota_catalog(Some(quota_basic(90.0, 80.0, 70.0))));
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 1);

    rt.rt.update(|state, _tx| {
        assert!(state.note_provider_change());
    });
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.settings.quota_stale);
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_STALE_KEY));
    let stale_text = subtree_text(&rt.rt, SETTINGS_DIALOG_STALE_KEY);
    assert!(
        stale_text.contains("provider connection change"),
        "{stale_text}"
    );
    assert!(stale_text.contains("Refresh usage"), "{stale_text}");
    assert_eq!(
        transport.quota_calls(),
        1,
        "provider change marks stale without issuing an automatic request"
    );
    rt.advance(1200.0);
    for _ in 0..12 {
        rt.frame_at_current();
    }
    rt.settle();
    assert_eq!(
        transport.quota_calls(),
        1,
        "stale marking must not create an automatic polling loop"
    );
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_STALE_KEY));

    rt.click_key(SETTINGS_DIALOG_REFRESH_KEY);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    assert!(!rt.rt.state.settings.quota_stale);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_STALE_KEY));
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("90% used"), "{rendered}");
    assert!(!rendered.contains("10% used"), "{rendered}");
}

#[test]
fn copilot_authorized_and_confirmed_disconnect_then_opening_settings_requests_fresh_quota() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(Some(quota_basic(12.0, 34.0, 56.0))));
    transport.push_quota_ok(quota_catalog(Some(quota_basic(78.0, 88.0, 98.0))));
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_auth_ok(vec![auth_status(true, Some("Quota Fixture"))]);
    transport.push_auth_ok(vec![auth_status(true, Some("Quota Fixture"))]);
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(5, 900));
    transport.push_poll_ok(poll(
        CopilotDeviceFlowStatus::Authorized,
        Some("Quota Fixture"),
    ));
    transport.push_disconnect_ok();
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("copilot auth loaded", |state| {
        state.copilot.open
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
    });
    rt.click_key("copilot-start");
    rt.wait_until("copilot flow active", |state| {
        state.copilot.open && state.copilot.flow.is_some()
    });
    let due = rt
        .rt
        .state
        .copilot
        .flow
        .as_ref()
        .and_then(|flow| flow.next_poll_at)
        .expect("flow poll deadline");
    rt.set_time(due);
    rt.wait_until("copilot authorized", |state| {
        state.copilot.open
            && state.copilot.flow.is_none()
            && state.copilot_connected()
            && state.pending_copilot_auth.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 1);
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.quota_calls(), 0);

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert!(!rt.rt.state.copilot.open);
    assert_eq!(transport.quota_calls(), 1);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("12% used"), "{rendered}");
    rt.click_key(SETTINGS_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.settings.open);

    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("copilot reconnect auth loaded", |state| {
        state.copilot.open
            && state.copilot_connected()
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
    });
    rt.click_key("copilot-disconnect");
    rt.wait_until("copilot disconnect confirmed", |state| {
        state.copilot.open
            && !state.copilot_connected()
            && state.pending_copilot_disconnect.is_empty()
            && state.pending_copilot_auth.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.disconnect_calls(), 1);
    assert_eq!(transport.catalog_calls(), 2);

    open_settings_from_topbar(&mut rt);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    assert!(!rt.rt.state.copilot.open);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("78% used"), "{rendered}");
    assert!(!rendered.contains("12% used"), "{rendered}");
    assert_eq!(
        rt.rt.state.selected_model,
        Some(ModelSelection::Provider(MODEL_ID.to_owned()))
    );
    assert!(rt.rt.state.model_fallback_notice.is_none());
}

#[test]
fn topbar_settings_trigger_coexists_and_right_docks_are_mutually_exclusive() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    for percent in [10.0, 20.0, 30.0, 40.0] {
        transport.push_quota_ok(quota_catalog(Some(quota_basic(percent, percent, percent))));
    }
    transport.push_auth_ok(vec![auth_status(false, None)]);
    let (state, clock) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    for key in [
        SETTINGS_TRIGGER_KEY,
        MCP_SETTINGS_TRIGGER_KEY,
        COPILOT_TRIGGER_KEY,
        MEMORY_INSPECTOR_TRIGGER_KEY,
        "theme-toggle",
        MODEL_PICKER_TRIGGER_KEY,
    ] {
        assert!(has_key(&rt.rt, key), "topbar missing {key}");
    }
    let trigger = find_by_key(&rt.rt, SETTINGS_TRIGGER_KEY);
    assert_eq!(trigger.role, "button");
    assert_eq!(
        trigger.label.as_deref(),
        Some("Provider usage and settings: closed")
    );
    assert_eq!(subtree_text(&rt.rt, SETTINGS_TRIGGER_KEY), "Usage");

    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_quota_ready(&mut rt);
    assert!(rt.rt.state.settings.open);
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(SETTINGS_TRIGGER_KEY.to_owned())
    );
    assert_eq!(transport.quota_calls(), 1);

    rt.focus_in("topbar", MCP_SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("MCP dock opened over settings", |state| {
        state.mcp_settings.open && state.pending_mcp_requests.is_empty()
    });
    assert!(!rt.rt.state.settings.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert!(has_key(&rt.rt, "mcp-settings-dialog"));
    assert_eq!(transport.quota_calls(), 1);
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(MCP_SETTINGS_TRIGGER_KEY.to_owned()),
        "opening another dock must not steal focus"
    );

    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    assert!(rt.rt.state.settings.open);
    assert!(!rt.rt.state.mcp_settings.open);
    assert!(!has_key(&rt.rt, "mcp-settings-dialog"));
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(SETTINGS_TRIGGER_KEY.to_owned())
    );

    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("Copilot dock opened over settings", |state| {
        state.copilot.open
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
    });
    assert!(!rt.rt.state.settings.open);
    assert!(rt.rt.state.copilot.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert!(has_key(&rt.rt, "copilot-dialog"));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(COPILOT_TRIGGER_KEY.to_owned())
    );

    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 3);
    assert!(rt.rt.state.settings.open);
    assert!(!rt.rt.state.copilot.open);
    assert!(!has_key(&rt.rt, "copilot-dialog"));
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));

    rt.rt.update(|state, _tx| {
        let _ = state.open_memory_inspector(
            Some("topbar".to_owned()),
            Some(MEMORY_INSPECTOR_TRIGGER_KEY.to_owned()),
        );
    });
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.memory_inspector.open);
    assert!(!rt.rt.state.settings.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));

    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 4);
    assert!(rt.rt.state.settings.open);
    assert!(!rt.rt.state.memory_inspector.open);
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(SETTINGS_TRIGGER_KEY.to_owned())
    );
}

#[test]
fn escape_and_close_restore_focus_leave_no_overlay_and_live_approval_stays_usable() {
    let _guard = lock_quota_test();
    let transport = Arc::new(QuotaTransport::default());
    transport.push_quota_ok(quota_catalog(Some(quota_basic(25.0, 35.0, 45.0))));
    transport.push_quota_ok(quota_catalog(Some(quota_basic(55.0, 65.0, 75.0))));
    transport.push_approval(Ok(true));
    let (mut state, clock) = base_state(transport.clone());
    let summary = thread_summary(THREAD_ID);
    state.threads = Some(vec![summary.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_thread_id = Some(THREAD_ID.to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(empty_snapshot(summary));
    state.snapshot_status = LoadState::Ready;
    seed_live_approval(&mut state, THREAD_ID, "turn-quota-approval");
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));

    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_quota_ready(&mut rt);
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert!(has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));

    rt.click_key("timeline-composer-input");
    let composer = rt
        .rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox remains usable while settings is open");
    assert!(composer.focused, "composer must receive pointer focus");

    let approve_key = approval_action_key(APPROVAL_ID, ToolApprovalDecision::Approve);
    rt.click_key(&approve_key);
    rt.wait_until("live approval resolves while settings is open", |state| {
        state.pending_approval_decisions.is_empty()
            && !state
                .turn_state
                .turn(THREAD_ID)
                .is_some_and(|live| live.has_pending_approval(APPROVAL_ID))
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &approval_card_key(APPROVAL_ID)));
    assert_eq!(transport.approval_calls(), 1);
    assert!(rt.rt.state.settings.open);
    assert!(has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert!(all_text(&rt.rt).contains("25% used"));

    rt.focus_in(SETTINGS_DIALOG_KEY, SETTINGS_DIALOG_CLOSE_KEY);
    rt.press_key(Key::Escape);
    assert!(!rt.rt.state.settings.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert!(
        rt.rt
            .elements()
            .iter()
            .all(|element| element.role != "dialog" && element.role != "alertdialog")
    );
    assert!(
        rt.rt
            .elements()
            .iter()
            .filter_map(|element| element.key.as_deref())
            .all(|key| !key.contains("overlay") && !key.contains("backdrop"))
    );
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(SETTINGS_TRIGGER_KEY.to_owned())
    );

    rt.focus_in("topbar", SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_quota_ready(&mut rt);
    assert_eq!(transport.quota_calls(), 2);
    rt.focus_in(SETTINGS_DIALOG_KEY, SETTINGS_DIALOG_CLOSE_KEY);
    rt.press_key(Key::Enter);
    assert!(!rt.rt.state.settings.open);
    assert!(!has_key(&rt.rt, SETTINGS_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(SETTINGS_TRIGGER_KEY.to_owned())
    );
    assert!(
        rt.rt
            .elements()
            .iter()
            .all(|element| element.role != "dialog" && element.role != "alertdialog")
    );
    assert!(
        rt.rt
            .elements()
            .iter()
            .filter_map(|element| element.key.as_deref())
            .all(|key| !key.contains("overlay") && !key.contains("backdrop"))
    );
}

#[test]
fn quota_scene_is_registered_deterministic_isolated_and_light_dark_compact_safe() {
    let _guard = lock_quota_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "quota"),
        "quota scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "quota"),
        "quota scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(QuotaTransport::default());
        let (mut state, clock) = base_state(transport.clone());
        let math = state.math.clone();
        scenes::quota(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert!(state.settings.open);
        assert_eq!(state.settings.status, LoadState::Ready);
        let quota = state.settings.quota.as_ref().expect("scene quota");
        assert_eq!(quota.provider, "opencode-go");
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.total_calls(),
            0,
            "quota scene must issue zero transport calls"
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
        let labels = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.label)
            .collect::<Vec<_>>();
        let descriptions = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.description)
            .collect::<Vec<_>>();
        (rt, keys, texts, labels, descriptions)
    };

    let (rt, keys, texts, labels, descriptions) = render_scene(false);
    viewport_has_no_overflow(&rt.rt, "quota scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in quota scene: {:?}",
        rt.rt.duplicate_keys()
    );
    for key in [
        SETTINGS_DIALOG_KEY.to_owned(),
        SETTINGS_DIALOG_TITLE_KEY.to_owned(),
        SETTINGS_DIALOG_STATUS_KEY.to_owned(),
        SETTINGS_DIALOG_PROVIDER_KEY.to_owned(),
        SETTINGS_DIALOG_METERS_KEY.to_owned(),
        SETTINGS_DIALOG_REFRESH_KEY.to_owned(),
        SETTINGS_DIALOG_CLOSE_KEY.to_owned(),
        SETTINGS_TRIGGER_KEY.to_owned(),
        quota_meter_key("rolling"),
        quota_meter_key("weekly"),
        quota_meter_key("monthly"),
        quota_meter_percent_key("rolling"),
        quota_meter_percent_key("weekly"),
        quota_meter_percent_key("monthly"),
        quota_meter_limit_key("weekly"),
        quota_meter_limit_key("monthly"),
        quota_meter_status_key("weekly"),
        quota_meter_reset_key("rolling"),
        quota_meter_reset_key("weekly"),
        quota_meter_reset_key("monthly"),
        quota_meter_bar_key("rolling"),
        quota_meter_fill_key("weekly"),
    ] {
        assert!(has_key(&rt.rt, &key), "quota scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    let joined = texts.join("\n");
    for expected in [
        "OpenCode Go usage",
        "5h rolling",
        "Weekly",
        "Monthly",
        "0% used",
        "100% used",
        "93% used",
        "Limit reached",
        "Near limit",
        "Rate limited",
        "Resets 2026-12-18 20:00 UTC",
        "Resets 2026-12-21 09:30 UTC",
        "Resets 2027-01-01 00:00 UTC",
        "Refresh usage",
        "Close",
    ] {
        assert!(
            joined.contains(expected),
            "quota scene missing {expected:?}:\n{joined}"
        );
    }
    assert!(
        !joined.contains(RESET_TIME_UNAVAILABLE),
        "representative scene should show valid reset text"
    );
    let a11y = rt.rt.accessibility_json().to_string();
    for expected in [
        "5h rolling usage meter",
        "100% used",
        "Rate limited",
        "Limit reached",
        "Near limit",
        "Resets 2026-12-21 09:30 UTC",
    ] {
        assert!(
            a11y.contains(expected),
            "quota accessibility tree missing {expected:?}"
        );
    }
    for field in labels.iter().chain(descriptions.iter()) {
        assert!(!field.is_empty());
    }
    let panel = find_by_key(&rt.rt, SETTINGS_DIALOG_KEY);
    assert_eq!(panel.role, "dialog");
    assert!(
        panel.rect[3] > 0.0 && panel.rect[2] > 0.0,
        "{:?}",
        panel.rect
    );
    let refresh_rect = find_by_key(&rt.rt, SETTINGS_DIALOG_REFRESH_KEY).rect;
    let close_rect = find_by_key(&rt.rt, SETTINGS_DIALOG_CLOSE_KEY).rect;
    assert!(
        !intersects(refresh_rect, close_rect),
        "Refresh and Close must not overlap: {refresh_rect:?} {close_rect:?}"
    );
    let rolling_fill = find_by_key(&rt.rt, &quota_meter_fill_key("rolling")).rect;
    let weekly_fill = find_by_key(&rt.rt, &quota_meter_fill_key("weekly")).rect;
    let monthly_fill = find_by_key(&rt.rt, &quota_meter_fill_key("monthly")).rect;
    assert!(rolling_fill[2] <= 1.0, "{rolling_fill:?}");
    assert!(
        weekly_fill[2] > monthly_fill[2],
        "{weekly_fill:?} {monthly_fill:?}"
    );
    assert!(monthly_fill[2] > rolling_fill[2] + 20.0, "{monthly_fill:?}");

    let (rt_again, keys_again, texts_again, labels_again, descriptions_again) = render_scene(false);
    viewport_has_no_overflow(&rt_again.rt, "deterministic quota scene");
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    assert_eq!(labels, labels_again);
    assert_eq!(descriptions, descriptions_again);

    let (dark_rt, dark_keys, dark_texts, _, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark quota scene");
    assert_eq!(dark_keys, keys);
    assert_eq!(dark_texts, texts);
    assert!(dark_rt.rt.duplicate_keys().is_empty());

    let transport = Arc::new(QuotaTransport::default());
    let (mut compact_state, _) = base_state(transport.clone());
    scenes::quota(&mut compact_state);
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
    assert_eq!(transport.total_calls(), 0);
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact quota scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    assert!(
        compact_rt.duplicate_keys().is_empty(),
        "duplicate keys in compact quota scene: {:?}",
        compact_rt.duplicate_keys()
    );
    for key in [
        SETTINGS_DIALOG_KEY,
        SETTINGS_DIALOG_TITLE_KEY,
        SETTINGS_DIALOG_STATUS_KEY,
        SETTINGS_DIALOG_PROVIDER_KEY,
        SETTINGS_DIALOG_METERS_KEY,
        SETTINGS_DIALOG_REFRESH_KEY,
        SETTINGS_DIALOG_CLOSE_KEY,
        SETTINGS_TRIGGER_KEY,
        "theme-toggle",
        MODEL_PICKER_TRIGGER_KEY,
        MCP_SETTINGS_TRIGGER_KEY,
        COPILOT_TRIGGER_KEY,
        MEMORY_INSPECTOR_TRIGGER_KEY,
    ] {
        let element = find_by_key(&compact_rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay visible with non-zero rect: {:?}",
            element.rect
        );
        assert!(
            element.rect[0] >= -0.5 && element.rect[0] + element.rect[2] <= 720.5,
            "compact key {key} must stay inside the viewport: {:?}",
            element.rect
        );
    }
    let panel = find_by_key(&compact_rt, SETTINGS_DIALOG_KEY).rect;
    assert!(
        panel[0] >= 0.0 && panel[0] + panel[2] <= 720.5,
        "compact quota panel must fit: {panel:?}"
    );
    for id in ["rolling", "weekly", "monthly"] {
        let bar = find_by_key(&compact_rt, &quota_meter_bar_key(id)).rect;
        let fill = find_by_key(&compact_rt, &quota_meter_fill_key(id)).rect;
        assert!(bar[2] > 20.0, "compact {id} bar: {bar:?}");
        assert!(
            fill[0] >= bar[0] - 0.5 && fill[0] + fill[2] <= bar[0] + bar[2] + 1.0,
            "compact {id} fill must stay within its track: fill={fill:?} track={bar:?}"
        );
    }
    let topbar_controls = [
        MODEL_PICKER_TRIGGER_KEY,
        MEMORY_INSPECTOR_TRIGGER_KEY,
        MCP_SETTINGS_TRIGGER_KEY,
        COPILOT_TRIGGER_KEY,
        SETTINGS_TRIGGER_KEY,
        "theme-toggle",
    ];
    let rects = topbar_controls
        .iter()
        .map(|key| (key, find_by_key(&compact_rt, key).rect))
        .collect::<Vec<_>>();
    for (index, (key, rect)) in rects.iter().enumerate() {
        for (other_key, other_rect) in rects.iter().skip(index + 1) {
            assert!(
                !intersects(*rect, *other_rect),
                "compact topbar controls {key} and {other_key} overlap: {rect:?} {other_rect:?}"
            );
        }
    }
}
