use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{ModelCatalog, ThreadSummary};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, ResourceKind,
};
use anvil_desktop::worker::{RuntimeState, Transport};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

fn health(version: &str) -> Health {
    Health {
        ok: true,
        version: version.to_owned(),
    }
}

fn catalog(default_model_id: &str) -> ModelCatalog {
    ModelCatalog {
        default_model_id: default_model_id.to_owned(),
        models: vec![ModelProfile {
            id: default_model_id.to_owned(),
            provider: "local".to_owned(),
            tier: Some(ModelTier::Balanced),
            context_window: 128_000,
            effective_context_budget: 96_000,
            capabilities: ModelCapabilities {
                native_reasoning: false,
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

fn project(id: &str) -> Project {
    Project {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        name: format!("Project {id}"),
        description: String::new(),
        custom_instructions: String::new(),
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
    }
}

fn thread(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: format!("Thread {id}"),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: None,
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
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
        let (lock, cv) = &*self.inner;
        *lock.lock().unwrap_or_else(|err| err.into_inner()) = true;
        cv.notify_all();
    }

    fn wait(&self) {
        let (lock, cv) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|err| err.into_inner());
        let _guard = cv
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|err| err.into_inner());
    }
}

struct Step<T> {
    gate: Option<Gate>,
    result: Result<T, &'static str>,
}

impl<T> Step<T> {
    fn ok(value: T) -> Self {
        Self {
            gate: None,
            result: Ok(value),
        }
    }

    fn error(reason: &'static str) -> Self {
        Self {
            gate: None,
            result: Err(reason),
        }
    }

    fn gated(value: T, gate: Gate) -> Self {
        Self {
            gate: Some(gate),
            result: Ok(value),
        }
    }
}

#[derive(Default)]
struct FakeTransport {
    health: Mutex<VecDeque<Step<Health>>>,
    catalog: Mutex<VecDeque<Step<ModelCatalog>>>,
    projects: Mutex<VecDeque<Step<Vec<Project>>>>,
    threads: Mutex<VecDeque<Step<Vec<ThreadSummary>>>>,
    calls: Mutex<HashMap<ResourceKind, usize>>,
}

impl FakeTransport {
    fn new() -> Self {
        Self::default()
    }

    fn push_health(&self, step: Step<Health>) {
        self.health
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push_back(step);
    }

    fn push_catalog(&self, step: Step<ModelCatalog>) {
        self.catalog
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push_back(step);
    }

    fn push_projects(&self, step: Step<Vec<Project>>) {
        self.projects
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push_back(step);
    }

    fn push_threads(&self, step: Step<Vec<ThreadSummary>>) {
        self.threads
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .push_back(step);
    }

    fn calls(&self, kind: ResourceKind) -> usize {
        self.calls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .get(&kind)
            .copied()
            .unwrap_or(0)
    }

    fn total_calls(&self) -> usize {
        self.calls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .values()
            .sum()
    }

    fn next<T>(
        &self,
        kind: ResourceKind,
        queue: &Mutex<VecDeque<Step<T>>>,
        parameter: &'static str,
    ) -> Result<T, ClientError> {
        {
            let mut calls = self.calls.lock().unwrap_or_else(|err| err.into_inner());
            *calls.entry(kind).or_insert(0) += 1;
        }
        let step = queue
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .pop_front()
            .ok_or(ClientError::InvalidRequest {
                parameter,
                reason: "no scripted response",
            })?;
        if let Some(gate) = &step.gate {
            gate.wait();
        }
        step.result
            .map_err(|reason| ClientError::InvalidRequest { parameter, reason })
    }
}

impl std::fmt::Debug for FakeTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FakeTransport")
            .field("total_calls", &self.total_calls())
            .finish()
    }
}

impl Transport for FakeTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.next(ResourceKind::Health, &self.health, "health")
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.next(ResourceKind::Catalog, &self.catalog, "catalog")
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.next(ResourceKind::Projects, &self.projects, "projects")
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.next(ResourceKind::Threads, &self.threads, "threads")
    }
}

fn startup_runtime(fake: Arc<FakeTransport>) -> Runtime<AppState> {
    let mut runtime = RuntimeState::with_transport(fake);
    runtime
        .connect("http://127.0.0.1:3001")
        .expect("connect loopback test endpoint");
    app()
        .with_state(AppState::with_runtime(runtime))
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0))
}

fn press_key(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent {
        key: key.clone(),
        mods: Mods::default(),
    });
    rt.key_up(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

fn wait_for_calls(fake: &FakeTransport, kind: ResourceKind, target: usize) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.calls(kind) < target {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {kind:?} call #{target}, got {}",
            fake.calls(kind)
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn wait_for_applied(rt: &mut Runtime<AppState>, target: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        if rt.state.runtime.applied_messages() >= target {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {target} applied replies, got {}",
            rt.state.runtime.applied_messages()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn shell_shows_before_delayed_replies_and_updates_after_wake() {
    let fake = Arc::new(FakeTransport::new());
    let gate = Gate::new();
    fake.push_health(Step::gated(health("1.0.0"), gate.clone()));
    fake.push_catalog(Step::gated(catalog("test-default"), gate.clone()));
    fake.push_projects(Step::gated(vec![project("proj-1")], gate.clone()));
    fake.push_threads(Step::gated(vec![thread("thr-1")], gate.clone()));

    let mut rt = startup_runtime(fake.clone());
    rt.frame(0.0);
    assert!(
        rt.find_by_role("main", "Anvil Desktop").is_ok(),
        "initial shell must render before on_ready requests dispatch"
    );
    assert!(rt.find("shell-title").is_some());
    assert!(
        rt.find_by_role("region", "Connection status").is_ok(),
        "connection status region must render in the shell"
    );
    assert_eq!(fake.total_calls(), 0);
    assert_eq!(rt.state.health_status, LoadState::Idle);

    rt.frame(1.0 / 60.0);
    wait_for_calls(&fake, ResourceKind::Health, 1);
    assert!(
        rt.find("shell-title").is_some(),
        "shell stays visible while delayed reply blocks the worker"
    );
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    assert_eq!(rt.state.health_status, LoadState::Loading);
    assert_eq!(rt.state.health, None);
    assert_eq!(rt.state.catalog, None);

    gate.open();
    wait_for_applied(&mut rt, 4);
    assert_eq!(rt.state.health, Some(health("1.0.0")));
    assert_eq!(
        rt.state
            .catalog
            .as_ref()
            .map(|value| value.default_model_id.as_str()),
        Some("test-default")
    );
    assert_eq!(
        rt.state.projects.as_ref().map(|items| items[0].id.as_str()),
        Some("proj-1")
    );
    assert_eq!(
        rt.state.threads.as_ref().map(|items| items[0].id.as_str()),
        Some("thr-1")
    );
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);
    assert_eq!(
        rt.state.selected_model,
        Some(ModelSelection::Provider("test-default".to_owned()))
    );
    rt.frame(1.0 / 60.0);
    let tree = rt.a11y_json();
    assert!(tree.contains("Connection: Connected"));
    assert!(tree.contains("Projects: Ready (1 cached)"));
    assert!(tree.contains("Threads: Ready (1 cached)"));
    assert!(rt.overflow_warnings().is_empty());
}

#[test]
fn failed_list_keeps_completed_resources_and_shows_independent_error() {
    let fake = Arc::new(FakeTransport::new());
    fake.push_health(Step::ok(health("2.0.0")));
    fake.push_catalog(Step::ok(catalog("catalog-default")));
    fake.push_projects(Step::error("projects list failed"));
    fake.push_threads(Step::ok(vec![thread("thread-ok")]));

    let mut rt = startup_runtime(fake.clone());
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    wait_for_applied(&mut rt, 4);
    rt.frame(1.0 / 60.0);

    assert_eq!(rt.state.health, Some(health("2.0.0")));
    assert!(rt.state.catalog.is_some());
    assert_eq!(
        rt.state.threads.as_ref().map(|items| items[0].id.as_str()),
        Some("thread-ok")
    );
    assert_eq!(rt.state.projects, None);
    assert!(matches!(rt.state.projects_status, LoadState::Failed(_)));
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);
    assert_eq!(
        rt.state
            .catalog
            .as_ref()
            .map(|value| value.default_model_id.as_str()),
        Some("catalog-default")
    );

    let tree = rt.a11y_json();
    assert!(tree.contains("Connection: Connected"));
    assert!(tree.contains("Health: Ready (v2.0.0"));
    assert!(tree.contains("Catalog: Ready (default catalog-default, 1 models)"));
    assert!(tree.contains("Projects: Error"));
    assert!(tree.contains("projects list failed"));
    assert!(tree.contains("Threads: Ready (1 cached)"));
    assert!(
        !tree.contains("Projects: Ready"),
        "failed projects must not be rendered as loaded"
    );
}

#[test]
fn newer_selection_is_preserved_when_older_catalog_reply_arrives() {
    let fake = Arc::new(FakeTransport::new());
    let catalog_gate = Gate::new();
    fake.push_health(Step::ok(health("3.0.0")));
    fake.push_catalog(Step::gated(catalog("server-default"), catalog_gate.clone()));
    fake.push_projects(Step::ok(vec![project("proj-a")]));
    fake.push_threads(Step::ok(vec![thread("thr-a")]));

    let mut rt = startup_runtime(fake.clone());
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    wait_for_calls(&fake, ResourceKind::Catalog, 1);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.catalog.is_none());
    assert_eq!(rt.state.selected_model, None);

    rt.state
        .select_model(ModelSelection::Provider("user-selected".to_owned()));
    assert_eq!(rt.state.selection_seq, 1);

    catalog_gate.open();
    wait_for_applied(&mut rt, 4);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state
            .catalog
            .as_ref()
            .map(|value| value.default_model_id.as_str()),
        Some("server-default")
    );
    assert_eq!(
        rt.state.selected_model,
        Some(ModelSelection::Provider("user-selected".to_owned())),
        "older catalog reply must not replace a newer user selection"
    );
    assert_eq!(rt.state.selection_seq, 1);
    assert!(rt.a11y_json().contains("Selected model: user-selected"));
}

#[test]
fn retry_button_reconnects_and_rejects_previous_generation_replies() {
    let fake = Arc::new(FakeTransport::new());
    let old_gate = Gate::new();
    let new_gate = Gate::new();

    fake.push_health(Step::gated(health("old-health"), old_gate.clone()));
    fake.push_catalog(Step::gated(catalog("old-default"), old_gate.clone()));
    fake.push_projects(Step::gated(vec![project("old-proj")], old_gate.clone()));
    fake.push_threads(Step::gated(vec![thread("old-thr")], old_gate.clone()));

    fake.push_health(Step::gated(health("new-health"), new_gate.clone()));
    fake.push_catalog(Step::gated(catalog("new-default"), new_gate.clone()));
    fake.push_projects(Step::gated(vec![project("new-proj")], new_gate.clone()));
    fake.push_threads(Step::gated(vec![thread("new-thr")], new_gate.clone()));

    let mut rt = startup_runtime(fake.clone());
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    wait_for_calls(&fake, ResourceKind::Health, 1);
    assert_eq!(rt.state.runtime.generation(), 1);

    // Third tab stop activates the accessible Retry control.
    press_key(&mut rt, Key::Tab);
    press_key(&mut rt, Key::Tab);
    press_key(&mut rt, Key::Tab);
    let retry = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("retry-connection"))
        .expect("retry control present");
    assert!(retry.focused, "third Tab must focus the Retry button");
    press_key(&mut rt, Key::Enter);

    assert_eq!(rt.state.runtime.generation(), 2);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    assert_eq!(rt.state.health_status, LoadState::Loading);
    assert!(rt.state.health.is_none());

    // Release old generation replies first; the new generation stays blocked so
    // old-generation replies are drained and rejected before any new data arrives.
    old_gate.open();
    wait_for_calls(&fake, ResourceKind::Health, 2);
    rt.frame(0.0);
    rt.frame(0.0);
    assert_eq!(rt.state.health, None);
    assert_eq!(rt.state.catalog, None);
    assert_eq!(rt.state.projects, None);
    assert_eq!(rt.state.threads, None);
    assert_eq!(rt.state.runtime.applied_messages(), 0);
    assert_eq!(rt.state.runtime.generation(), 2);

    new_gate.open();
    wait_for_applied(&mut rt, 4);
    assert_eq!(rt.state.health, Some(health("new-health")));
    assert_eq!(
        rt.state
            .catalog
            .as_ref()
            .map(|value| value.default_model_id.as_str()),
        Some("new-default")
    );
    assert_eq!(
        rt.state.projects.as_ref().map(|items| items[0].id.as_str()),
        Some("new-proj")
    );
    assert_eq!(
        rt.state.threads.as_ref().map(|items| items[0].id.as_str()),
        Some("new-thr")
    );
    assert_eq!(rt.state.runtime.generation(), 2);
    assert_eq!(rt.state.runtime.applied_messages(), 4);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);
    assert_eq!(fake.total_calls(), 8);
}

#[test]
fn offline_scene_is_registered_isolated_and_renders_status_and_retry() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "offline"),
        "offline scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "offline"),
        "offline scene must be registered in scenes::SCENES"
    );

    let fake = Arc::new(FakeTransport::new());
    let mut runtime = RuntimeState::with_transport(fake.clone() as Arc<dyn Transport>);
    runtime
        .connect("http://127.0.0.1:3001")
        .expect("seed loopback runtime");
    let mut state = AppState::with_runtime(runtime);
    let math = state.math.clone();
    scenes::offline(&mut state);
    assert!(Arc::ptr_eq(&math.0, &state.math.0));
    assert_eq!(state.runtime.generation(), 1);
    assert!(state.startup_suppressed);

    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert_eq!(
        fake.total_calls(),
        0,
        "offline scene must make zero network requests even with a transport and on_ready"
    );
    let text = all_text(&rt);
    assert!(
        text.contains("Connection: Offline"),
        "missing offline indicator: {text}"
    );
    assert!(text.contains("Server: http://127.0.0.1:3001"));
    assert!(text.contains("Projects: Error"));
    assert!(text.contains("connection refused"));
    assert!(text.contains("Threads: Ready (1 cached)"));
    assert!(text.contains("Catalog: Ready (default local-cached-model, 1 models)"));

    let retry = rt
        .find_by_role("button", "Retry connection")
        .expect("accessible Retry button");
    assert_eq!(retry.key.as_deref(), Some("retry-connection"));
    assert!(retry.focusable);
    assert!(retry.rect[2] > 0.0 && retry.rect[3] > 0.0);

    // Retry remains reachable after the existing shell stops: shell-action, theme-toggle, Retry.
    press_key(&mut rt, Key::Tab);
    press_key(&mut rt, Key::Tab);
    press_key(&mut rt, Key::Tab);
    let focused = rt
        .elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("retry-connection"))
        .expect("retry element present after tabbing");
    assert!(
        focused.focused,
        "third Tab must reach the offline Retry control"
    );
    assert_eq!(fake.total_calls(), 0);

    assert!(
        rt.overflow_warnings().is_empty(),
        "offline scene must not overflow: {:?}",
        rt.overflow_warnings()
    );
}
