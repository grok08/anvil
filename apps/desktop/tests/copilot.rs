mod support;

use std::collections::VecDeque;
use std::fs;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CopilotDeviceFlowPoll, CopilotDeviceFlowStart, CopilotDeviceFlowStatus,
    MemoryInspectorSnapshot, ModelCatalog, ProviderAuthStatus, ThreadSummary,
};
use anvil_client::protocol::memory::Project;
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes::{self, COPILOT_SCENE_DEVICE_CODE};
use anvil_desktop::views::dialogs::copilot::{
    COPILOT_DIALOG_ACCOUNT_KEY, COPILOT_DIALOG_CLOSE_KEY, COPILOT_DIALOG_COPY_KEY,
    COPILOT_DIALOG_DISCONNECT_KEY, COPILOT_DIALOG_ERROR_KEY, COPILOT_DIALOG_FLOW_INSTRUCTIONS_KEY,
    COPILOT_DIALOG_FLOW_KEY, COPILOT_DIALOG_KEY, COPILOT_DIALOG_LOADING_KEY,
    COPILOT_DIALOG_OPEN_GITHUB_KEY, COPILOT_DIALOG_POLL_HELP_KEY, COPILOT_DIALOG_POLL_STATUS_KEY,
    COPILOT_DIALOG_RETRY_KEY, COPILOT_DIALOG_START_KEY, COPILOT_DIALOG_STATE_KEY,
    COPILOT_DIALOG_TITLE_KEY, COPILOT_DIALOG_USER_CODE_KEY, COPILOT_DIALOG_VERIFICATION_URI_KEY,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::{
    ANVIL_LOGO_KEY, COPILOT_TRIGGER_KEY, MCP_SETTINGS_TRIGGER_KEY, MEMORY_INSPECTOR_TRIGGER_KEY,
    MEMORY_MODE_TRIGGER_KEY, MODEL_PICKER_TRIGGER_KEY, SETTINGS_TRIGGER_KEY,
};
use anvil_desktop::worker::{
    BackendReply, Command, CopilotDeviceCode, CopilotDeviceFlowStartReply, DEFAULT_SERVER_URL,
    ExternalOpener, FakeClock, HttpTransport, RecordingOpener, RuntimeState, Transport,
};
use anvil_desktop::{app, app_spec};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, RecordedRequest, TestResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const SENTINEL_DEVICE_CODE: &str = "fixture-device-code-secret-0903";
const SENTINEL_TOKEN: &str = "fixture-token-secret-0903";

fn lock_copilot_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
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

fn flow_start(device_code: &str, interval: u32, expires_in: u32) -> CopilotDeviceFlowStart {
    CopilotDeviceFlowStart {
        device_code: device_code.to_owned(),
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

fn model_catalog() -> ModelCatalog {
    ModelCatalog {
        default_model_id: MODEL_ID.to_owned(),
        models: vec![ModelProfile {
            id: MODEL_ID.to_owned(),
            provider: "opencode-go".to_owned(),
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
        }],
        skills: Vec::new(),
        quota: None,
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
struct CopilotTransportState {
    auth_steps: VecDeque<Step<Vec<ProviderAuthStatus>>>,
    start_steps: VecDeque<Step<CopilotDeviceFlowStart>>,
    poll_steps: VecDeque<Step<CopilotDeviceFlowPoll>>,
    disconnect_steps: VecDeque<Step<()>>,
    health_steps: VecDeque<Step<Health>>,
    catalog_steps: VecDeque<Step<ModelCatalog>>,
    projects_steps: VecDeque<Step<Vec<Project>>>,
    threads_steps: VecDeque<Step<Vec<ThreadSummary>>>,
    auth_calls: usize,
    start_calls: usize,
    poll_calls: usize,
    disconnect_calls: usize,
    poll_codes: Vec<String>,
    catalog_calls: usize,
    startup_calls: usize,
    mcp_list_calls: usize,
    memory_calls: usize,
}

#[derive(Clone, Default)]
struct CopilotTransport {
    state: Arc<Mutex<CopilotTransportState>>,
}

impl std::fmt::Debug for CopilotTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("CopilotTransport")
            .field("auth_calls", &state.auth_calls)
            .field("start_calls", &state.start_calls)
            .field("poll_calls", &state.poll_calls)
            .field("disconnect_calls", &state.disconnect_calls)
            .field("catalog_calls", &state.catalog_calls)
            .finish()
    }
}

fn scripted_error(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl CopilotTransport {
    fn push_auth_ok(&self, providers: Vec<ProviderAuthStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .auth_steps
            .push_back(Step {
                gate: None,
                result: Ok(providers),
            });
    }

    fn push_auth_gated(&self, gate: Arc<Gate>, providers: Vec<ProviderAuthStatus>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .auth_steps
            .push_back(Step {
                gate: Some(gate),
                result: Ok(providers),
            });
    }

    fn push_auth_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .auth_steps
            .push_back(Step {
                gate: None,
                result: Err(reason),
            });
    }

    fn push_start_ok(&self, start: CopilotDeviceFlowStart) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .start_steps
            .push_back(Step {
                gate: None,
                result: Ok(start),
            });
    }

    fn push_start_gated(&self, gate: Arc<Gate>, start: CopilotDeviceFlowStart) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .start_steps
            .push_back(Step {
                gate: Some(gate),
                result: Ok(start),
            });
    }

    fn push_start_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .start_steps
            .push_back(Step {
                gate: None,
                result: Err(reason),
            });
    }

    fn push_poll_ok(&self, poll: CopilotDeviceFlowPoll) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_steps
            .push_back(Step {
                gate: None,
                result: Ok(poll),
            });
    }

    fn push_poll_gated(&self, gate: Arc<Gate>, poll: CopilotDeviceFlowPoll) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_steps
            .push_back(Step {
                gate: Some(gate),
                result: Ok(poll),
            });
    }

    fn push_poll_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_steps
            .push_back(Step {
                gate: None,
                result: Err(reason),
            });
    }

    fn push_disconnect_ok(&self) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect_steps
            .push_back(Step {
                gate: None,
                result: Ok(()),
            });
    }

    fn push_disconnect_gated(&self, gate: Arc<Gate>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect_steps
            .push_back(Step {
                gate: Some(gate),
                result: Ok(()),
            });
    }

    fn push_disconnect_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect_steps
            .push_back(Step {
                gate: None,
                result: Err(reason),
            });
    }

    fn push_catalog_ok(&self, catalog: ModelCatalog) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .catalog_steps
            .push_back(Step {
                gate: None,
                result: Ok(catalog),
            });
    }

    fn push_reconnect_responses(&self, auth: Vec<ProviderAuthStatus>) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.health_steps.push_back(Step {
            gate: None,
            result: Ok(Health {
                ok: true,
                version: "0.1.0".to_owned(),
            }),
        });
        state.catalog_steps.push_back(Step {
            gate: None,
            result: Ok(model_catalog()),
        });
        state.projects_steps.push_back(Step {
            gate: None,
            result: Ok(Vec::new()),
        });
        state.threads_steps.push_back(Step {
            gate: None,
            result: Ok(Vec::new()),
        });
        state.auth_steps.push_back(Step {
            gate: None,
            result: Ok(auth),
        });
    }

    fn auth_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .auth_calls
    }

    fn start_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .start_calls
    }

    fn poll_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_calls
    }

    fn poll_codes(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .poll_codes
            .clone()
    }

    fn disconnect_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .disconnect_calls
    }

    fn catalog_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .catalog_calls
    }

    fn startup_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .startup_calls
    }

    fn mcp_list_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .mcp_list_calls
    }

    fn memory_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .memory_calls
    }
}

impl Transport for CopilotTransport {
    fn health(&self) -> Result<Health, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.startup_calls += 1;
            state.health_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("health", "no scripted health response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("health", reason))
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.catalog_calls += 1;
            state.catalog_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("catalog", "no scripted catalog response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("catalog", reason))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.startup_calls += 1;
            state.projects_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("projects", "no scripted projects response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("projects", reason))
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.startup_calls += 1;
            state.threads_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("threads", "no scripted threads response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("threads", reason))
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
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("providerAuth", reason))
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
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("copilotStart", reason))
    }

    fn poll_copilot_device_flow(
        &self,
        device_code: &str,
    ) -> Result<CopilotDeviceFlowPoll, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.poll_calls += 1;
            state.poll_codes.push(device_code.to_owned());
            state.poll_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(scripted_error("copilotPoll", "no scripted poll response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("copilotPoll", reason))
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
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| scripted_error("copilotDisconnect", reason))
    }

    fn list_mcp_servers(
        &self,
    ) -> Result<Vec<anvil_client::protocol::api::McpServerStatus>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .mcp_list_calls += 1;
        Ok(Vec::new())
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
                    "timed out waiting for {label}; open={} loading={} flow={} error={:?} connected={} pending_auth={} pending_start={} pending_polls={} pending_disconnect={} discarded={} active={} auth_calls={} catalog_calls={} poll_calls={}",
                    self.rt.state.copilot.open,
                    self.rt.state.copilot_auth_loading(),
                    self.rt.state.copilot.flow.is_some(),
                    self.rt.state.copilot.error,
                    self.rt.state.copilot_connected(),
                    self.rt.state.pending_copilot_auth.len(),
                    self.rt.state.pending_copilot_start.len(),
                    self.rt.state.pending_copilot_polls.len(),
                    self.rt.state.pending_copilot_disconnect.len(),
                    self.rt.state.discarded_copilot_requests.len(),
                    self.rt.state.runtime.active_request_count(),
                    self.rt.state.copilot.auth_seq,
                    self.rt.state.catalog_status == LoadState::Ready,
                    self.rt.state.pending_copilot_polls.len(),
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
) -> (AppState, Arc<FakeClock>, Arc<RecordingOpener>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let opener = Arc::new(RecordingOpener::new());
    let opener_handle: Arc<dyn ExternalOpener> = opener.clone();
    let mut runtime =
        RuntimeState::with_transport_and_clock(transport, clock.clone()).with_opener(opener_handle);
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic Copilot test transport");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(Vec::new());
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = true;
    (state, clock, opener)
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

fn assert_secret_absent(rt: &Runtime<AppState>, secret: &str) {
    let debug = format!("{:?}", rt.state);
    assert!(
        !debug.contains(secret),
        "secret leaked in AppState Debug output"
    );
    let a11y = rt.a11y_json();
    assert!(!a11y.contains(secret), "secret leaked in a11y tree");
    for element in rt.elements() {
        assert!(
            !element.role.contains(secret),
            "secret leaked in rendered element role: {}",
            element.role
        );
        for field in [
            element.key.as_deref(),
            element.text.as_deref(),
            element.label.as_deref(),
            element.description.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            assert!(
                !field.contains(secret),
                "secret leaked in rendered element field: {field}"
            );
        }
    }
}

fn open_dialog_from_topbar(rt: &mut TestRuntime) {
    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    rt.press_key(Key::Enter);
}

fn wait_auth_ready(rt: &mut TestRuntime) {
    rt.wait_until("Copilot auth ready", |state| {
        state.copilot.open
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
    });
}

fn open_ready_dialog(rt: &mut TestRuntime) {
    open_dialog_from_topbar(rt);
    wait_auth_ready(rt);
}

fn wait_flow_active(rt: &mut TestRuntime) {
    rt.wait_until("Copilot device flow active", |state| {
        state.copilot.open && state.copilot.flow.is_some()
    });
}

fn flow_due(rt: &Runtime<AppState>) -> f64 {
    rt.state
        .copilot
        .flow
        .as_ref()
        .and_then(|flow| flow.next_poll_at)
        .expect("active flow must publish its next poll deadline")
}

fn wait_discarded_settled(rt: &mut TestRuntime) {
    rt.wait_until("discarded Copilot reply settled", |state| {
        state.runtime.active_request_count() == 0 && state.discarded_copilot_requests.is_empty()
    });
}

fn intersects(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

#[test]
fn client_copilot_routes_use_exact_methods_paths_and_bodies() {
    let _guard = lock_copilot_test();
    let server = TestServer::start(vec![
        CannedResponse::json(
            200,
            r#"{"providers":[{"provider":"opencode-go","connected":true},{"provider":"github-copilot","connected":true,"accountLabel":"Octo Fixture","token":"fixture-token-secret-0903","unknown":{"nested":1}}]}"#,
        ),
        CannedResponse::json(
            200,
            r#"{"deviceCode":"fixture-device-code-secret-0903","userCode":"ABCD-1234","verificationUri":"https://github.com/login/device","expiresIn":900,"interval":5,"token":"fixture-token-secret-0903"}"#,
        ),
        CannedResponse::json(
            200,
            r#"{"status":"slow_down","accountLabel":"Octo Fixture","extra":true}"#,
        ),
        CannedResponse::json(200, r#"{"connected":false}"#),
        CannedResponse::json(503, r#"{"message":"copilot unavailable"}"#),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    assert!(!format!("{client:?}").contains(SENTINEL_TOKEN));

    let providers = client.provider_auth().expect("provider auth envelope");
    assert_eq!(providers.len(), 2);
    let copilot = providers
        .iter()
        .find(|status| status.provider == "github-copilot")
        .expect("copilot status");
    assert!(copilot.connected);
    assert_eq!(copilot.account_label.as_deref(), Some("Octo Fixture"));
    assert!(!format!("{providers:?}").contains(SENTINEL_TOKEN));

    let start = client.start_copilot_device_flow().expect("bare start");
    assert_eq!(start.device_code, SENTINEL_DEVICE_CODE);
    assert_eq!(start.user_code, "ABCD-1234");
    assert_eq!(start.verification_uri, "https://github.com/login/device");
    assert_eq!(start.expires_in, 900);
    assert_eq!(start.interval, 5);
    assert!(!format!("{start:?}").contains(SENTINEL_TOKEN));

    let empty = client
        .poll_copilot_device_flow("")
        .expect_err("empty device code must be rejected before network I/O");
    assert!(matches!(
        empty,
        ClientError::InvalidRequest {
            parameter: "deviceCode",
            ..
        }
    ));
    assert_eq!(server.request_count(), 2);

    let polled = client
        .poll_copilot_device_flow(SENTINEL_DEVICE_CODE)
        .expect("device poll");
    assert_eq!(polled.status, CopilotDeviceFlowStatus::SlowDown);
    assert_eq!(polled.account_label.as_deref(), Some("Octo Fixture"));

    client.disconnect_copilot().expect("confirmed disconnect");
    let failed = client
        .disconnect_copilot()
        .expect_err("failed disconnect must not be confirmed");
    assert!(matches!(
        failed,
        ClientError::Http(ref http) if http.status == 503
    ));

    let requests = server.requests();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/providers/auth");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(
        requests[1].target,
        "/api/providers/github-copilot/device/start"
    );
    assert_eq!(requests[2].method, "POST");
    assert_eq!(
        requests[2].target,
        "/api/providers/github-copilot/device/poll"
    );
    assert_eq!(
        requests[2].body_text(),
        format!(r#"{{"deviceCode":"{SENTINEL_DEVICE_CODE}"}}"#)
    );
    assert_eq!(requests[2].header("Content-Type"), Some("application/json"));
    assert_eq!(requests[3].method, "DELETE");
    assert_eq!(requests[3].target, "/api/providers/github-copilot/auth");
    assert_eq!(requests[4].method, "DELETE");
    assert_eq!(requests[4].target, "/api/providers/github-copilot/auth");
}

#[test]
fn pending_flow_waits_full_interval_displays_code_and_never_polls_early() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Pending, None));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Pending, None));
    let (state, clock, opener) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);

    open_dialog_from_topbar(&mut rt);
    wait_auth_ready(&mut rt);
    assert_eq!(transport.start_calls(), 0, "start must be explicit");
    assert!(has_key(&rt.rt, COPILOT_DIALOG_START_KEY));
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY));

    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    assert_eq!(transport.start_calls(), 1);
    let rendered = all_text(&rt.rt);
    for expected in [
        "Enter this one-time code on GitHub to connect your subscription.",
        "ABCD-1234",
        "https://github.com/login/device",
        "Waiting for GitHub authorization…",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}:\n{rendered}"
        );
    }
    assert_eq!(
        subtree_text(&rt.rt, COPILOT_DIALOG_USER_CODE_KEY),
        "ABCD-1234"
    );
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_VERIFICATION_URI_KEY)
            .text
            .as_deref(),
        Some("https://github.com/login/device")
    );
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_eq!(
        opener.count(),
        0,
        "device flow must never auto-open a browser"
    );

    let due = flow_due(&rt.rt);
    assert!(
        (due - rt.clock.now() - 5.0).abs() < 0.2,
        "first poll deadline must be start interval: due={due} now={}",
        rt.clock.now()
    );
    rt.set_time(due - 0.05);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 0, "must not poll before interval");
    rt.set_time(due);
    rt.wait_until("first pending poll settles", |state| {
        state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .flow
                .as_ref()
                .is_some_and(|flow| flow.last_status == Some(CopilotDeviceFlowStatus::Pending))
    });
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(
        transport.poll_codes(),
        vec![SENTINEL_DEVICE_CODE.to_owned()]
    );
    assert!(rt.rt.state.copilot.flow.is_some());
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);

    let next_due = flow_due(&rt.rt);
    assert!(
        (next_due - rt.clock.now() - 5.0).abs() < 0.05,
        "pending must schedule now + interval: next={next_due} now={}",
        rt.clock.now()
    );
    rt.set_time(next_due - 0.05);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 1);
    rt.set_time(next_due);
    rt.wait_until("second pending poll settles", |state| {
        state.pending_copilot_polls.is_empty() && state.copilot.flow.is_some()
    });
    assert_eq!(transport.poll_calls(), 2);
}

#[test]
fn slow_down_increases_interval_by_five_and_never_polls_early() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::SlowDown, None));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Pending, None));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);

    let due = flow_due(&rt.rt);
    rt.set_time(due);
    rt.wait_until("slow_down reply settles", |state| {
        state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .flow
                .as_ref()
                .is_some_and(|flow| flow.last_status == Some(CopilotDeviceFlowStatus::SlowDown))
    });
    assert_eq!(transport.poll_calls(), 1);
    let flow = rt
        .rt
        .state
        .copilot
        .flow
        .as_ref()
        .expect("flow remains active");
    assert_eq!(flow.interval_secs, 10.0);
    let next_due = flow.next_poll_at.expect("slow_down reschedules");
    assert!(
        (next_due - rt.clock.now() - 10.0).abs() < 0.05,
        "slow_down must schedule now + 5 + 5: next={next_due} now={}",
        rt.clock.now()
    );
    assert!(
        subtree_text(&rt.rt, COPILOT_DIALOG_POLL_STATUS_KEY).contains("slow down"),
        "polling status must explain slow_down without color"
    );
    rt.set_time(next_due - 0.05);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(
        transport.poll_calls(),
        1,
        "must not poll early after slow_down"
    );
    rt.set_time(next_due);
    rt.wait_until("post-slow_down poll settles", |state| {
        state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .flow
                .as_ref()
                .is_some_and(|flow| flow.last_status == Some(CopilotDeviceFlowStatus::Pending))
    });
    assert_eq!(transport.poll_calls(), 2);
}

#[test]
fn authorized_success_refreshes_auth_and_catalog_and_stops_polling() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_ok(poll(
        CopilotDeviceFlowStatus::Authorized,
        Some("Octo Fixture"),
    ));
    transport.push_auth_ok(vec![auth_status(true, Some("Octo Fixture"))]);
    transport.push_catalog_ok(model_catalog());
    let (state, clock, opener) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);

    let due = flow_due(&rt.rt);
    rt.set_time(due);
    rt.wait_until("authorized refresh settles", |state| {
        state.copilot.flow.is_none()
            && state.copilot_connected()
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 1);
    assert_eq!(transport.disconnect_calls(), 0);
    assert_eq!(transport.startup_calls(), 0);
    assert_eq!(opener.count(), 0);
    assert_eq!(rt.rt.state.copilot.error, None);
    assert_eq!(
        rt.rt.state.selected_model,
        Some(ModelSelection::Provider(MODEL_ID.to_owned())),
        "catalog refresh must reuse existing selection semantics"
    );
    assert_eq!(rt.rt.state.model_fallback_notice, None);

    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Connected"), "{rendered}");
    assert!(
        rendered.contains("Connected to GitHub Copilot."),
        "{rendered}"
    );
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: Octo Fixture")
    );
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_STATE_KEY)
            .text
            .as_deref(),
        Some("Connected")
    );
    assert!(has_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY));
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_START_KEY));
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_FLOW_KEY));
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);

    rt.advance(1000.0);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(
        transport.poll_calls(),
        1,
        "no polls after authorized terminal state"
    );
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 1);
}

#[test]
fn denied_is_terminal_with_specific_error_and_no_refresh() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Denied, None));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    rt.wait_until("denied terminal state", |state| {
        state.copilot.flow.is_none()
            && state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("denied"))
    });
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
            .text
            .as_deref(),
        Some("GitHub denied the authorization.")
    );
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert!(has_key(&rt.rt, COPILOT_DIALOG_START_KEY));
    rt.advance(1000.0);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
}

#[test]
fn server_expired_is_terminal_with_specific_error_and_no_refresh() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Expired, None));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    rt.wait_until("server expired terminal state", |state| {
        state.copilot.flow.is_none()
            && state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Request a new code"))
    });
    let error = find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(error.contains("expired"), "{error}");
    assert!(error.contains("Request a new code"), "{error}");
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    rt.advance(1000.0);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
}

#[test]
fn poll_failure_is_terminal_redacts_secret_and_allows_a_new_code() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport
        .push_poll_err("poll failed while sending fixture-device-code-secret-0903 to the provider");
    transport.push_start_ok(flow_start("fixture-device-code-secret-0903-b", 5, 900));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    rt.wait_until("poll failure terminal", |state| {
        state.copilot.flow.is_none()
            && state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Could not check GitHub authorization"))
    });
    let error = find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(error.contains("[redacted]"), "{error}");
    assert!(!error.contains(SENTINEL_DEVICE_CODE), "{error}");
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    let start = find_by_key(&rt.rt, COPILOT_DIALOG_START_KEY);
    assert!(start.focusable && !start.disabled, "{start:?}");

    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    assert_eq!(transport.start_calls(), 2);
    assert_eq!(
        transport.poll_calls(),
        1,
        "new flow must not reuse old poll"
    );
    let new_due = flow_due(&rt.rt);
    assert!(
        new_due > rt.clock.now() + 4.5,
        "new flow honors full interval"
    );
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY));
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_secret_absent(&rt.rt, "fixture-device-code-secret-0903-b");
}

#[test]
fn local_timeout_is_terminal_even_with_gated_poll_and_late_reply_ignored() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 12));
    transport.push_poll_gated(
        gate.clone(),
        poll(CopilotDeviceFlowStatus::Authorized, Some("Stale Account")),
    );
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    assert_eq!(transport.poll_calls(), 1);
    let expires_at = rt.rt.state.copilot.flow.as_ref().unwrap().expires_at;
    assert!(expires_at > rt.clock.now());

    rt.set_time(expires_at);
    rt.wait_until("local expiry terminal", |state| {
        state.copilot.flow.is_none()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("request a new code"))
    });
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
            .text
            .as_deref(),
        Some("The device code expired — request a new code.")
    );

    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert!(rt.rt.state.pending_copilot_polls.is_empty());
    rt.advance(100.0);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 1, "no polls after local expiry");

    gate.release();
    wait_discarded_settled(&mut rt);
    assert!(!rt.rt.state.copilot_connected());
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    assert!(rt.rt.state.copilot.flow.is_none());
    assert!(
        rt.rt
            .state
            .copilot
            .error
            .as_deref()
            .is_some_and(|error| error.contains("expired"))
    );
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
}

#[test]
fn local_timeout_while_waiting_sends_no_poll() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 100, 3));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let expires_at = rt.rt.state.copilot.flow.as_ref().unwrap().expires_at;
    rt.set_time(expires_at);
    rt.wait_until("waiting local expiry", |state| {
        state.copilot.flow.is_none()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("expired"))
    });
    assert_eq!(transport.poll_calls(), 0);
    rt.advance(1000.0);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 0);
    assert_eq!(transport.catalog_calls(), 0);
    assert_eq!(transport.auth_calls(), 1);
}

#[test]
fn stale_poll_reply_after_timeout_and_new_flow_start_is_ignored() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 12));
    transport.push_poll_gated(
        gate.clone(),
        poll(CopilotDeviceFlowStatus::Authorized, Some("Stale Account")),
    );
    transport.push_start_ok(flow_start("fixture-device-code-secret-0903-b", 5, 900));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Pending, None));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    let expires_at = rt.rt.state.copilot.flow.as_ref().unwrap().expires_at;
    rt.set_time(expires_at);
    rt.wait_until("first flow expires locally", |state| {
        state.copilot.flow.is_none()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("expired"))
    });

    // Start a fresh flow while the old gated poll is still in flight.
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    assert_eq!(transport.start_calls(), 2);
    let new_flow_id = rt.rt.state.copilot.flow.as_ref().unwrap().id;
    assert!(rt.rt.state.copilot.error.is_none());
    assert_eq!(transport.poll_calls(), 1);
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_secret_absent(&rt.rt, "fixture-device-code-secret-0903-b");

    gate.release();
    wait_discarded_settled(&mut rt);
    let flow = rt
        .rt
        .state
        .copilot
        .flow
        .as_ref()
        .expect("fresh flow must survive stale reply");
    assert_eq!(flow.id, new_flow_id);
    assert!(!rt.rt.state.copilot_connected());
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    assert_eq!(transport.poll_calls(), 1);
    assert!(!all_text(&rt.rt).contains("Stale Account"));

    let new_due = flow_due(&rt.rt);
    assert!(new_due > rt.clock.now() + 4.0);
    rt.set_time(new_due);
    rt.wait_until("fresh flow poll settles", |state| {
        state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .flow
                .as_ref()
                .is_some_and(|flow| flow.id == new_flow_id)
    });
    assert_eq!(transport.poll_calls(), 2);
    assert_eq!(
        transport.poll_codes(),
        vec![
            SENTINEL_DEVICE_CODE.to_owned(),
            "fixture-device-code-secret-0903-b".to_owned()
        ]
    );
    assert!(rt.rt.state.copilot.flow.is_some());
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_secret_absent(&rt.rt, "fixture-device-code-secret-0903-b");
}

#[test]
fn close_cancels_polling_ignores_gated_authorized_reply_and_reopen_fetches_truth() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_gated(
        gate.clone(),
        poll(CopilotDeviceFlowStatus::Authorized, Some("Stale Account")),
    );
    transport.push_auth_ok(vec![auth_status(true, Some("Truth Account"))]);
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    assert_eq!(transport.poll_calls(), 1);

    rt.click_key(COPILOT_DIALOG_CLOSE_KEY);
    assert!(!rt.rt.state.copilot.open);
    assert!(rt.rt.state.copilot.flow.is_none());
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_KEY));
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
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    rt.advance(1000.0);
    for _ in 0..4 {
        rt.frame_at_current();
    }
    assert_eq!(transport.poll_calls(), 1, "close must cancel polling");

    gate.release();
    wait_discarded_settled(&mut rt);
    assert!(!rt.rt.state.copilot_connected());
    assert!(rt.rt.state.copilot.auth.is_none());
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    assert!(rt.rt.state.copilot.error.is_none());

    open_ready_dialog(&mut rt);
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: Truth Account")
    );
    assert!(has_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY));
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);

    rt.click_key("timeline-composer-input");
    let composer = rt
        .rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox remains clickable after close");
    assert!(composer.focused, "composer must receive pointer focus");
}

#[test]
fn close_discards_late_auth_start_and_disconnect_replies() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);

    // Late auth reply after close.
    let auth_gate = Gate::new();
    transport.push_auth_gated(
        auth_gate.clone(),
        vec![auth_status(true, Some("Late Auth"))],
    );
    open_dialog_from_topbar(&mut rt);
    assert!(auth_gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    assert!(has_key(&rt.rt, COPILOT_DIALOG_LOADING_KEY));
    rt.click_key(COPILOT_DIALOG_CLOSE_KEY);
    auth_gate.release();
    wait_discarded_settled(&mut rt);
    assert!(!rt.rt.state.copilot.open);
    assert!(rt.rt.state.copilot.auth.is_none());
    assert!(!rt.rt.state.copilot_connected());
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);

    // Late start reply after close.
    transport.push_auth_ok(vec![auth_status(false, None)]);
    open_ready_dialog(&mut rt);
    assert_eq!(transport.auth_calls(), 2);
    let start_gate = Gate::new();
    transport.push_start_gated(start_gate.clone(), flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    rt.click_key(COPILOT_DIALOG_START_KEY);
    assert!(start_gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.click_key(COPILOT_DIALOG_CLOSE_KEY);
    start_gate.release();
    wait_discarded_settled(&mut rt);
    assert!(rt.rt.state.copilot.flow.is_none());
    assert!(rt.rt.state.copilot.error.is_none());
    assert_eq!(transport.start_calls(), 1);
    assert_eq!(transport.poll_calls(), 0);
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 0);
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);

    // Late disconnect reply after close.
    transport.push_auth_ok(vec![auth_status(true, Some("Late Disconnect"))]);
    open_ready_dialog(&mut rt);
    assert_eq!(transport.auth_calls(), 3);
    let disconnect_gate = Gate::new();
    transport.push_disconnect_gated(disconnect_gate.clone());
    rt.click_key(COPILOT_DIALOG_DISCONNECT_KEY);
    assert!(disconnect_gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.click_key(COPILOT_DIALOG_CLOSE_KEY);
    disconnect_gate.release();
    wait_discarded_settled(&mut rt);
    assert!(rt.rt.state.copilot.auth.is_none());
    assert!(rt.rt.state.copilot.error.is_none());
    assert_eq!(transport.disconnect_calls(), 1);
    assert_eq!(transport.auth_calls(), 3);
    assert_eq!(transport.catalog_calls(), 0);

    transport.push_auth_ok(vec![auth_status(true, Some("Truth Survived"))]);
    open_ready_dialog(&mut rt);
    assert_eq!(transport.auth_calls(), 4);
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: Truth Survived")
    );
    assert_eq!(transport.catalog_calls(), 0);
}

#[test]
fn start_failure_shows_honest_error_and_retry_succeeds() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_err("copilot unavailable");
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    rt.wait_until("start failure", |state| {
        state.copilot.flow.is_none()
            && state.pending_copilot_start.is_empty()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Could not start GitHub Copilot device flow"))
    });
    let error = find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(error.contains("copilot unavailable"), "{error}");
    assert_eq!(transport.start_calls(), 1);
    assert_eq!(transport.poll_calls(), 0);
    assert_eq!(transport.catalog_calls(), 0);
    assert!(find_by_key(&rt.rt, COPILOT_DIALOG_START_KEY).focusable);

    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    assert_eq!(transport.start_calls(), 2);
    assert!(rt.rt.state.copilot.error.is_none());
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY));
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
}

#[test]
fn failed_auth_fetch_shows_honest_error_and_retry_recovers() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_err("provider registry unavailable");
    transport.push_auth_ok(vec![auth_status(false, None)]);
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_dialog_from_topbar(&mut rt);
    rt.wait_until("auth failure", |state| {
        matches!(state.copilot.auth_status, LoadState::Failed(_))
            && state.pending_copilot_auth.is_empty()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("provider registry unavailable"))
    });
    let error = find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(
        error.contains("Could not load GitHub Copilot status"),
        "{error}"
    );
    assert!(error.contains("provider registry unavailable"), "{error}");
    assert!(rt.rt.state.copilot.auth.is_none());
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_START_KEY));
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY));
    let retry = find_by_key(&rt.rt, COPILOT_DIALOG_RETRY_KEY);
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);

    rt.click_key(COPILOT_DIALOG_RETRY_KEY);
    wait_auth_ready(&mut rt);
    assert_eq!(transport.auth_calls(), 2);
    assert!(rt.rt.state.copilot.error.is_none());
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY));
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_RETRY_KEY));
    assert!(has_key(&rt.rt, COPILOT_DIALOG_START_KEY));
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_STATE_KEY)
            .text
            .as_deref(),
        Some("Not connected")
    );
}

#[test]
fn start_double_click_and_direct_repeat_send_one_request() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_gated(gate.clone(), flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);

    rt.click_key(COPILOT_DIALOG_START_KEY);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.settle();
    assert_eq!(transport.start_calls(), 1);
    let button = find_by_key(&rt.rt, COPILOT_DIALOG_START_KEY);
    assert!(button.disabled && !button.focusable, "{button:?}");
    assert_eq!(subtree_text(&rt.rt, COPILOT_DIALOG_START_KEY), "Starting…");
    rt.click_key(COPILOT_DIALOG_START_KEY);
    rt.rt.update(|state, _tx| {
        assert!(!state.start_copilot_device_flow());
    });
    rt.pump();
    rt.settle();
    assert_eq!(transport.start_calls(), 1);
    assert_eq!(transport.poll_calls(), 0);

    gate.release();
    wait_flow_active(&mut rt);
    assert_eq!(transport.start_calls(), 1);
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
}

#[test]
fn one_poll_in_flight_prevents_concurrent_or_repeated_polls() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_gated(gate.clone(), poll(CopilotDeviceFlowStatus::Pending, None));
    transport.push_poll_ok(poll(CopilotDeviceFlowStatus::Pending, None));
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);

    let due = flow_due(&rt.rt);
    rt.set_time(due);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.settle();
    assert_eq!(transport.poll_calls(), 1);
    assert!(rt.rt.state.copilot_poll_in_flight());
    assert_eq!(
        subtree_text(&rt.rt, COPILOT_DIALOG_POLL_STATUS_KEY),
        "Checking authorization with GitHub…"
    );

    // Jump well beyond the old interval while the poll is still gated.
    rt.advance(50.0);
    for _ in 0..6 {
        rt.frame_at_current();
    }
    assert_eq!(
        transport.poll_calls(),
        1,
        "a second poll must not start while one is in flight"
    );

    gate.release();
    rt.wait_until("gated poll settles to pending", |state| {
        state.pending_copilot_polls.is_empty()
            && state
                .copilot
                .flow
                .as_ref()
                .is_some_and(|flow| flow.last_status == Some(CopilotDeviceFlowStatus::Pending))
    });
    assert_eq!(
        transport.poll_calls(),
        1,
        "pending schedules the next poll, no immediate retry"
    );
    let next_due = flow_due(&rt.rt);
    assert!(
        (next_due - rt.clock.now() - 5.0).abs() < 0.05,
        "pending must schedule from reply time: next={next_due} now={}",
        rt.clock.now()
    );
    rt.set_time(next_due);
    rt.wait_until("second poll settles", |state| {
        state.pending_copilot_polls.is_empty() && state.copilot.flow.is_some()
    });
    assert_eq!(transport.poll_calls(), 2);
}

#[test]
fn confirmed_disconnect_waits_for_server_confirmation_and_refreshes_auth_and_catalog() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(true, Some("Octo Fixture"))]);
    transport.push_disconnect_gated(gate.clone());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_catalog_ok(model_catalog());
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: Octo Fixture")
    );

    rt.click_key(COPILOT_DIALOG_DISCONNECT_KEY);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    rt.settle();
    assert_eq!(transport.disconnect_calls(), 1);
    assert!(
        rt.rt.state.copilot_connected(),
        "still connected before server reply"
    );
    assert!(has_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY));
    let button = find_by_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY);
    assert!(button.disabled && !button.focusable, "{button:?}");
    assert_eq!(
        subtree_text(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY),
        "Disconnecting…"
    );
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);

    // Duplicate click and direct state call must not dispatch another DELETE.
    rt.click_key(COPILOT_DIALOG_DISCONNECT_KEY);
    rt.rt.update(|state, _tx| {
        assert!(!state.disconnect_copilot());
    });
    rt.pump();
    rt.settle();
    assert_eq!(transport.disconnect_calls(), 1);

    gate.release();
    rt.wait_until("disconnect confirmation settles", |state| {
        !state.copilot_connected()
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
            && state.pending_copilot_disconnect.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.disconnect_calls(), 1);
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 1);
    assert_eq!(transport.poll_calls(), 0);
    assert_eq!(rt.rt.state.copilot.error, None);
    assert_eq!(
        rt.rt.state.selected_model,
        Some(ModelSelection::Provider(MODEL_ID.to_owned()))
    );
    assert_eq!(rt.rt.state.model_fallback_notice, None);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Not connected"), "{rendered}");
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY));
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY));
    assert!(has_key(&rt.rt, COPILOT_DIALOG_START_KEY));
    assert_eq!(
        subtree_text(&rt.rt, COPILOT_DIALOG_COPY_KEY),
        "Connect your GitHub Copilot subscription to use Copilot models."
    );
}

#[test]
fn failed_disconnect_keeps_connected_and_error_without_catalog_refresh() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(true, Some("Octo Fixture"))]);
    transport.push_disconnect_err("server refused disconnect");
    transport.push_disconnect_ok();
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_catalog_ok(model_catalog());
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);

    rt.click_key(COPILOT_DIALOG_DISCONNECT_KEY);
    rt.wait_until("disconnect failure shown", |state| {
        state.pending_copilot_disconnect.is_empty()
            && state
                .copilot
                .error
                .as_deref()
                .is_some_and(|error| error.contains("Could not disconnect GitHub Copilot"))
    });
    let error = find_by_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(
        error.contains("Could not disconnect GitHub Copilot"),
        "{error}"
    );
    assert!(error.contains("server refused disconnect"), "{error}");
    assert!(rt.rt.state.copilot_connected());
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: Octo Fixture")
    );
    assert_eq!(transport.disconnect_calls(), 1);
    assert_eq!(transport.auth_calls(), 1);
    assert_eq!(transport.catalog_calls(), 0);
    let button = find_by_key(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY);
    assert!(button.focusable && !button.disabled, "{button:?}");
    assert_eq!(
        subtree_text(&rt.rt, COPILOT_DIALOG_DISCONNECT_KEY),
        "Disconnect"
    );

    rt.click_key(COPILOT_DIALOG_DISCONNECT_KEY);
    rt.wait_until("disconnect retry confirmed", |state| {
        !state.copilot_connected()
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_disconnect.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.disconnect_calls(), 2);
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 1);
    assert!(rt.rt.state.copilot.error.is_none());
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_ERROR_KEY));
}

#[test]
fn reconnect_invalidates_flow_clears_secret_and_reloads_open_dialog_auth() {
    let _guard = lock_copilot_test();
    let gate = Gate::new();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    transport.push_poll_gated(
        gate.clone(),
        poll(CopilotDeviceFlowStatus::Authorized, Some("Stale Account")),
    );
    transport.push_reconnect_responses(vec![auth_status(true, Some("After Reconnect"))]);
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    assert!(gate.wait_started(Duration::from_secs(2)));
    rt.pump();
    assert_eq!(transport.poll_calls(), 1);

    rt.rt.update(|state, _tx| {
        state
            .reconnect(DEFAULT_SERVER_URL)
            .expect("same-origin reconnect");
    });
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.copilot.open);
    assert!(rt.rt.state.copilot.flow.is_none());
    assert!(rt.rt.state.pending_copilot_polls.is_empty());
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    rt.wait_until("reconnect auth reload settles", |state| {
        state.copilot.open
            && state.copilot_connected()
            && state.copilot.auth_status == LoadState::Ready
            && state.pending_copilot_auth.is_empty()
            && state.pending_requests.is_empty()
    });
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(transport.catalog_calls(), 1);
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: After Reconnect")
    );

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rt.rt.state.runtime.active_request_count() > 0 {
        rt.pump();
        assert!(
            Instant::now() < deadline,
            "stale reconnect poll did not settle"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 1);
    assert_eq!(transport.poll_calls(), 1);
    assert_eq!(
        find_by_key(&rt.rt, COPILOT_DIALOG_ACCOUNT_KEY)
            .text
            .as_deref(),
        Some("Account: After Reconnect")
    );
    assert!(!all_text(&rt.rt).contains("Stale Account"));
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
}

#[test]
fn open_github_button_uses_validated_opener_once_and_never_auto_opens() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_start_ok(flow_start(SENTINEL_DEVICE_CODE, 5, 900));
    let (state, clock, opener) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    assert_eq!(opener.count(), 0);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    assert_eq!(
        opener.count(),
        0,
        "starting flow must not auto-open browser"
    );
    rt.click_key(COPILOT_DIALOG_OPEN_GITHUB_KEY);
    assert_eq!(
        opener.calls(),
        vec!["https://github.com/login/device".to_owned()]
    );
    rt.click_key(COPILOT_DIALOG_OPEN_GITHUB_KEY);
    assert_eq!(opener.count(), 2);
    assert!(rt.rt.state.copilot.error.is_none());
}

fn route_copilot_loopback(
    auth_calls: Arc<AtomicUsize>,
    request: RecordedRequest,
    mut stream: TcpStream,
) {
    let response = match (request.method.as_str(), request.target.as_str()) {
        ("GET", "/api/providers/auth") => {
            let call = auth_calls.fetch_add(1, Ordering::SeqCst);
            if call == 1 {
                CannedResponse::json(
                    200,
                    r#"{"providers":[{"provider":"github-copilot","connected":true,"accountLabel":"Octo Fixture","token":"fixture-token-secret-0903"}]}"#,
                )
            } else {
                CannedResponse::json(
                    200,
                    r#"{"providers":[{"provider":"github-copilot","connected":false,"token":"fixture-token-secret-0903"}]}"#,
                )
            }
        }
        ("POST", "/api/providers/github-copilot/device/start") => CannedResponse::json(
            200,
            r#"{"deviceCode":"fixture-device-code-secret-0903","userCode":"ABCD-1234","verificationUri":"https://github.com/login/device","expiresIn":900,"interval":5,"token":"fixture-token-secret-0903"}"#,
        ),
        ("POST", "/api/providers/github-copilot/device/poll") => CannedResponse::json(
            200,
            r#"{"status":"authorized","accountLabel":"Octo Fixture","token":"fixture-token-secret-0903"}"#,
        ),
        ("GET", "/api/models?includeQuota=false") => CannedResponse::json(
            200,
            r#"{"defaultModelId":"opencode-go/deepseek-v4.1-flash","models":[],"skills":[],"quota":null}"#,
        ),
        ("DELETE", "/api/providers/github-copilot/auth") => {
            CannedResponse::json(200, r#"{"connected":false}"#)
        }
        _ => CannedResponse::json(500, r#"{"message":"unexpected loopback request"}"#),
    };
    let _ = support::send_response(&mut stream, &response);
}

#[test]
fn secrets_are_redacted_from_debug_ui_a11y_commands_and_no_persistence_writes() {
    let _guard = lock_copilot_test();
    let dir = std::env::temp_dir().join(format!("anvil-copilot-secrets-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create sentinel dir");
    let drafts_path: PathBuf = dir.join("drafts.v1");
    let config_path: PathBuf = dir.join("config.json");
    let drafts_sentinel = b"fixture-drafts-sentinel\n";
    let config_sentinel = b"{\"fixture\":true}\n";
    fs::write(&drafts_path, drafts_sentinel).expect("write sentinel drafts");
    fs::write(&config_path, config_sentinel).expect("write sentinel config");

    let poll_request = Command::PollCopilotDeviceFlow {
        generation: 1,
        request_id: 1,
        device_code: CopilotDeviceCode::new(SENTINEL_DEVICE_CODE),
    };
    let poll_debug = format!("{poll_request:?}");
    assert!(!poll_debug.contains(SENTINEL_DEVICE_CODE), "{poll_debug}");
    assert!(poll_debug.contains("[redacted]"), "{poll_debug}");
    let start_reply = BackendReply::CopilotDeviceFlowStarted(CopilotDeviceFlowStartReply {
        device_code: CopilotDeviceCode::new(SENTINEL_DEVICE_CODE),
        user_code: "ABCD-1234".to_owned(),
        verification_uri: "https://github.com/login/device".to_owned(),
        expires_in: 900,
        interval: 5,
    });
    let reply_debug = format!("{start_reply:?}");
    assert!(!reply_debug.contains(SENTINEL_DEVICE_CODE), "{reply_debug}");
    assert!(reply_debug.contains("[redacted]"), "{reply_debug}");

    let auth_calls = Arc::new(AtomicUsize::new(0));
    let server = TestServer::start_with(
        (0..12)
            .map(|_| {
                let auth_calls = Arc::clone(&auth_calls);
                TestResponse::handler(move |request, stream| {
                    route_copilot_loopback(auth_calls, request, stream)
                })
            })
            .collect(),
    );
    let client = Client::new(&server.base_url()).expect("loopback client");
    let transport = Arc::new(HttpTransport::new(client));
    let (state, clock, _) = base_state(transport);
    let mut rt = TestRuntime::new(state, clock, false);
    open_ready_dialog(&mut rt);
    rt.click_key(COPILOT_DIALOG_START_KEY);
    wait_flow_active(&mut rt);
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_secret_absent(&rt.rt, SENTINEL_TOKEN);
    let due = flow_due(&rt.rt);
    rt.set_time(due);
    rt.wait_until("authorized over loopback", |state| {
        state.copilot.flow.is_none()
            && state.copilot_connected()
            && state.pending_copilot_auth.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_secret_absent(&rt.rt, SENTINEL_TOKEN);
    rt.click_key(COPILOT_DIALOG_DISCONNECT_KEY);
    rt.wait_until("disconnected over loopback", |state| {
        !state.copilot_connected()
            && state.pending_copilot_disconnect.is_empty()
            && state.pending_copilot_auth.is_empty()
            && state.catalog_status == LoadState::Ready
            && state.pending_requests.is_empty()
    });
    assert_secret_absent(&rt.rt, SENTINEL_DEVICE_CODE);
    assert_secret_absent(&rt.rt, SENTINEL_TOKEN);

    let entries = fs::read_dir(&dir)
        .expect("read sentinel dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect::<Vec<_>>();
    let mut expected = vec![
        std::ffi::OsString::from("drafts.v1"),
        std::ffi::OsString::from("config.json"),
    ];
    expected.sort();
    let mut entries_sorted = entries;
    entries_sorted.sort();
    assert_eq!(
        entries_sorted, expected,
        "Copilot flow must not write files"
    );
    assert_eq!(fs::read(&drafts_path).unwrap(), drafts_sentinel);
    assert_eq!(fs::read(&config_path).unwrap(), config_sentinel);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn topbar_copilot_trigger_coexists_and_right_docks_are_mutually_exclusive() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);
    for key in [
        COPILOT_TRIGGER_KEY,
        MCP_SETTINGS_TRIGGER_KEY,
        MEMORY_INSPECTOR_TRIGGER_KEY,
        "theme-toggle",
        "model-picker-trigger",
    ] {
        assert!(has_key(&rt.rt, key), "topbar missing {key}");
    }

    open_ready_dialog(&mut rt);
    assert!(rt.rt.state.copilot.open);
    assert!(has_key(&rt.rt, COPILOT_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(COPILOT_TRIGGER_KEY.to_owned())
    );

    rt.focus_in("topbar", MCP_SETTINGS_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    rt.wait_until("MCP dock opened", |state| {
        state.mcp_settings.open && state.pending_mcp_requests.is_empty()
    });
    assert!(!rt.rt.state.copilot.open);
    assert!(!rt.rt.state.memory_inspector.open);
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_KEY));
    assert!(has_key(&rt.rt, "mcp-settings-dialog"));
    assert_eq!(transport.mcp_list_calls(), 1);
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(MCP_SETTINGS_TRIGGER_KEY.to_owned()),
        "opening another dock must not steal focus"
    );

    transport.push_auth_ok(vec![auth_status(false, None)]);
    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_auth_ready(&mut rt);
    assert!(rt.rt.state.copilot.open);
    assert!(!rt.rt.state.mcp_settings.open);
    assert!(!has_key(&rt.rt, "mcp-settings-dialog"));
    assert!(has_key(&rt.rt, COPILOT_DIALOG_KEY));
    assert_eq!(
        focused_element(&rt.rt).and_then(|element| element.key),
        Some(COPILOT_TRIGGER_KEY.to_owned())
    );

    rt.rt.update(|state, _tx| {
        let _ = state.open_memory_inspector(
            Some("topbar".to_owned()),
            Some(MEMORY_INSPECTOR_TRIGGER_KEY.to_owned()),
        );
    });
    rt.pump();
    rt.settle();
    assert!(rt.rt.state.memory_inspector.open);
    assert!(!rt.rt.state.copilot.open);
    assert!(!rt.rt.state.mcp_settings.open);
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_KEY));
    assert_eq!(transport.memory_calls(), 1);

    transport.push_auth_ok(vec![auth_status(false, None)]);
    open_ready_dialog(&mut rt);
    assert!(rt.rt.state.copilot.open);
    assert!(!rt.rt.state.memory_inspector.open);
    assert!(!rt.rt.state.mcp_settings.open);
    assert!(has_key(&rt.rt, COPILOT_DIALOG_KEY));
}

#[test]
fn keyboard_escape_and_close_restore_focus_and_closed_dialog_leaves_no_overlay() {
    let _guard = lock_copilot_test();
    let transport = Arc::new(CopilotTransport::default());
    transport.push_auth_ok(vec![auth_status(false, None)]);
    transport.push_auth_ok(vec![auth_status(false, None)]);
    let (state, clock, _) = base_state(transport.clone());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    let focused = focused_element(&rt.rt).expect("topbar Copilot trigger focused");
    assert_eq!(focused.key.as_deref(), Some(COPILOT_TRIGGER_KEY));
    assert_eq!(
        focused.label.as_deref(),
        Some("GitHub Copilot connection settings: not connected")
    );
    rt.press_key(Key::Enter);
    wait_auth_ready(&mut rt);
    assert!(has_key(&rt.rt, COPILOT_DIALOG_KEY));

    rt.focus_in(COPILOT_DIALOG_KEY, COPILOT_DIALOG_CLOSE_KEY);
    rt.press_key(Key::Escape);
    assert!(!rt.rt.state.copilot.open);
    assert!(!has_key(&rt.rt, COPILOT_DIALOG_KEY));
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
    let restored = focused_element(&rt.rt).expect("focus restored after Escape");
    assert_eq!(restored.key.as_deref(), Some(COPILOT_TRIGGER_KEY));

    rt.focus_in("topbar", COPILOT_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    wait_auth_ready(&mut rt);
    rt.focus_in(COPILOT_DIALOG_KEY, COPILOT_DIALOG_CLOSE_KEY);
    rt.press_key(Key::Enter);
    assert!(!rt.rt.state.copilot.open);
    let restored = focused_element(&rt.rt).expect("focus restored after Close");
    assert_eq!(restored.key.as_deref(), Some(COPILOT_TRIGGER_KEY));
    assert_eq!(transport.auth_calls(), 2);
    assert_eq!(transport.catalog_calls(), 0);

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
fn topbar_fits_all_controls_in_one_row_at_480_width_without_overflow() {
    let _guard = lock_copilot_test();
    let controls = [
        ANVIL_LOGO_KEY,
        MODEL_PICKER_TRIGGER_KEY,
        MEMORY_INSPECTOR_TRIGGER_KEY,
        MEMORY_MODE_TRIGGER_KEY,
        MCP_SETTINGS_TRIGGER_KEY,
        COPILOT_TRIGGER_KEY,
        SETTINGS_TRIGGER_KEY,
        "topbar-connection",
        "theme-toggle",
    ];
    for (width, height) in [
        (480.0_f32, 720.0_f32),
        (480.0_f32, 400.0_f32),
        (720.0, 640.0),
    ] {
        let transport = Arc::new(CopilotTransport::default());
        let (state, _, opener) = base_state(transport.clone());
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime((width, height), Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        assert_eq!(transport.auth_calls(), 0);
        assert_eq!(transport.start_calls(), 0);
        assert_eq!(transport.poll_calls(), 0);
        assert_eq!(opener.count(), 0);
        assert!(
            rt.overflow_warnings().is_empty(),
            "{width}x{height} workspace overflowed: {:?}",
            rt.overflow_warnings()
        );
        assert!(
            rt.duplicate_keys().is_empty(),
            "{width}x{height} duplicate keys: {:?}",
            rt.duplicate_keys()
        );

        let topbar = find_by_key(&rt, "topbar").rect;
        let mut rects = Vec::new();
        let mut centers = Vec::new();
        for key in controls {
            let element = find_by_key(&rt, key);
            let rect = element.rect;
            assert!(
                rect[2] > 0.0 && rect[3] > 0.0,
                "{width}x{height} topbar control {key} must have a non-zero rect: {rect:?}"
            );
            assert!(
                rect[0] >= 0.0
                    && rect[1] >= 0.0
                    && rect[0] + rect[2] <= width + 0.5
                    && rect[1] + rect[3] <= height + 0.5,
                "{width}x{height} topbar control {key} escaped viewport: {rect:?}"
            );
            assert!(
                rect[0] >= topbar[0] - 0.5
                    && rect[1] >= topbar[1] - 0.5
                    && rect[0] + rect[2] <= topbar[0] + topbar[2] + 0.5
                    && rect[1] + rect[3] <= topbar[1] + topbar[3] + 0.5,
                "{width}x{height} topbar control {key} escaped topbar {topbar:?}: {rect:?}"
            );
            rects.push((key, rect));
            centers.push(rect[1] + rect[3] * 0.5);
        }
        for first in 0..rects.len() {
            for second in (first + 1)..rects.len() {
                let (first_key, first_rect) = rects[first];
                let (second_key, second_rect) = rects[second];
                assert!(
                    !intersects(first_rect, second_rect),
                    "{width}x{height} topbar controls {first_key} and {second_key} overlap: {first_rect:?} vs {second_rect:?}"
                );
            }
        }
        let min_center = centers.iter().copied().fold(f32::INFINITY, f32::min);
        let max_center = centers.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max_center - min_center <= 2.5,
            "{width}x{height} topbar controls must share one row: centers {min_center}..{max_center}"
        );

        let copilot = find_by_key(&rt, COPILOT_TRIGGER_KEY);
        assert_eq!(
            copilot.label.as_deref(),
            Some("GitHub Copilot connection settings: not connected")
        );
        let theme = find_by_key(&rt, "theme-toggle");
        assert_eq!(
            theme.label.as_deref(),
            Some("Toggle dark theme (Theme: Light)")
        );
        assert_eq!(
            find_by_key(&rt, MEMORY_MODE_TRIGGER_KEY).label.as_deref(),
            Some("Memory mode: Memory on")
        );
        assert_eq!(
            find_by_key(&rt, MEMORY_INSPECTOR_TRIGGER_KEY)
                .label
                .as_deref(),
            Some("Open memory inspector")
        );
        assert_eq!(
            find_by_key(&rt, MCP_SETTINGS_TRIGGER_KEY).label.as_deref(),
            Some("Open MCP servers settings")
        );
        assert_eq!(
            find_by_key(&rt, SETTINGS_TRIGGER_KEY).label.as_deref(),
            Some("Provider usage and settings: closed")
        );
        assert_eq!(
            find_by_key(&rt, "topbar-connection").label.as_deref(),
            Some("Connection: Connected")
        );
        assert!(
            find_by_key(&rt, MODEL_PICKER_TRIGGER_KEY)
                .label
                .as_deref()
                .is_some_and(|label| label.starts_with("Choose model:"))
        );
    }
}

#[test]
fn copilot_scene_is_registered_deterministic_isolated_and_light_dark_compact_safe() {
    let _guard = lock_copilot_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "copilot"),
        "copilot scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "copilot"),
        "copilot scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(CopilotTransport::default());
        let (mut state, clock, opener) = base_state(transport.clone());
        let math = state.math.clone();
        scenes::copilot(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert!(state.copilot.open);
        assert_eq!(state.copilot.auth_status, LoadState::Ready);
        assert!(!state.copilot_connected());
        let flow = state
            .copilot
            .flow
            .as_ref()
            .expect("scene seeds device flow");
        assert_eq!(flow.user_code, "ABCD-1234");
        assert_eq!(flow.verification_uri, "https://github.com/login/device");
        assert_eq!(flow.interval_secs, 5.0);
        assert_eq!(state.copilot.trigger_key, None);
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(transport.auth_calls(), 0);
        assert_eq!(transport.start_calls(), 0);
        assert_eq!(transport.poll_calls(), 0);
        assert_eq!(transport.disconnect_calls(), 0);
        assert_eq!(transport.catalog_calls(), 0);
        assert_eq!(transport.startup_calls(), 0);
        assert_eq!(transport.mcp_list_calls(), 0);
        assert_eq!(transport.memory_calls(), 0);
        assert_eq!(opener.count(), 0, "scene render must not open a browser");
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
    viewport_has_no_overflow(&rt.rt, "copilot scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in copilot scene: {:?}",
        rt.rt.duplicate_keys()
    );
    assert_secret_absent(&rt.rt, COPILOT_SCENE_DEVICE_CODE);
    for key in [
        COPILOT_DIALOG_KEY.to_owned(),
        COPILOT_DIALOG_TITLE_KEY.to_owned(),
        COPILOT_DIALOG_STATE_KEY.to_owned(),
        COPILOT_DIALOG_CLOSE_KEY.to_owned(),
        COPILOT_DIALOG_FLOW_KEY.to_owned(),
        COPILOT_DIALOG_FLOW_INSTRUCTIONS_KEY.to_owned(),
        COPILOT_DIALOG_USER_CODE_KEY.to_owned(),
        COPILOT_DIALOG_VERIFICATION_URI_KEY.to_owned(),
        COPILOT_DIALOG_OPEN_GITHUB_KEY.to_owned(),
        COPILOT_DIALOG_POLL_STATUS_KEY.to_owned(),
        COPILOT_DIALOG_POLL_HELP_KEY.to_owned(),
        COPILOT_TRIGGER_KEY.to_owned(),
    ] {
        assert!(has_key(&rt.rt, &key), "copilot scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    let joined = texts.join("\n");
    for expected in [
        "GitHub Copilot",
        "Not connected — device flow in progress",
        "Enter this one-time code on GitHub to connect your subscription.",
        "ABCD-1234",
        "https://github.com/login/device",
        "Waiting for GitHub authorization…",
        "Close",
        "Open GitHub device activation",
    ] {
        assert!(
            joined.contains(expected),
            "copilot scene missing {expected:?}:\n{joined}"
        );
    }
    for field in labels.iter().chain(descriptions.iter()) {
        assert!(
            !field.contains(COPILOT_SCENE_DEVICE_CODE),
            "scene device code leaked in accessibility text: {field}"
        );
    }
    let panel = find_by_key(&rt.rt, COPILOT_DIALOG_KEY);
    assert_eq!(panel.role, "dialog");
    assert!(
        panel.rect[2] > 0.0 && panel.rect[3] > 0.0,
        "{:?}",
        panel.rect
    );
    let open_rect = find_by_key(&rt.rt, COPILOT_DIALOG_OPEN_GITHUB_KEY).rect;
    let close_rect = find_by_key(&rt.rt, COPILOT_DIALOG_CLOSE_KEY).rect;
    assert!(
        !intersects(open_rect, close_rect),
        "Open GitHub and Close must not overlap: {open_rect:?} {close_rect:?}"
    );

    let (rt_again, keys_again, texts_again, _, _) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    viewport_has_no_overflow(&rt_again.rt, "deterministic copilot scene");

    let (dark_rt, dark_keys, dark_texts, _, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark copilot scene");
    assert_eq!(dark_keys, keys);
    assert_eq!(dark_texts, texts);
    assert!(dark_rt.rt.duplicate_keys().is_empty());
    assert_secret_absent(&dark_rt.rt, COPILOT_SCENE_DEVICE_CODE);

    let transport = Arc::new(CopilotTransport::default());
    let (mut compact_state, _, opener) = base_state(transport.clone());
    scenes::copilot(&mut compact_state);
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
    assert_eq!(transport.auth_calls(), 0);
    assert_eq!(transport.poll_calls(), 0);
    assert_eq!(opener.count(), 0);
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact copilot scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    assert!(
        compact_rt.duplicate_keys().is_empty(),
        "duplicate keys in compact copilot scene: {:?}",
        compact_rt.duplicate_keys()
    );
    for key in [
        COPILOT_DIALOG_KEY,
        COPILOT_DIALOG_TITLE_KEY,
        COPILOT_DIALOG_STATE_KEY,
        COPILOT_DIALOG_CLOSE_KEY,
        COPILOT_DIALOG_FLOW_KEY,
        COPILOT_DIALOG_USER_CODE_KEY,
        COPILOT_DIALOG_VERIFICATION_URI_KEY,
        COPILOT_DIALOG_OPEN_GITHUB_KEY,
        COPILOT_DIALOG_POLL_STATUS_KEY,
        COPILOT_TRIGGER_KEY,
    ] {
        let element = find_by_key(&compact_rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay visible with non-zero rect: {:?}",
            element.rect
        );
    }
    let panel = find_by_key(&compact_rt, COPILOT_DIALOG_KEY).rect;
    let trigger = find_by_key(&compact_rt, COPILOT_TRIGGER_KEY).rect;
    assert!(panel[0] >= 0.0 && panel[0] + panel[2] <= 720.5, "{panel:?}");
    assert!(trigger[0] + trigger[2] <= 720.5, "{trigger:?}");
}
