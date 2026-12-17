mod support;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateTemporalFactRequest, MemoryInspectorSnapshot, NullableField, UpdateTemporalFactRequest,
    UpdateUserProfileRequest,
};
use anvil_client::protocol::memory::{
    Conciseness, ExpertiseLevel, FactBucket, PartialStylePreferences, Project, StylePreferences,
    TemporalFact, UnitSystem, UserProfile,
};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, app, app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::views::facts::{
    MEMORY_FACT_NEW_CANCEL_KEY, MEMORY_FACT_NEW_ENTITY_KEY, MEMORY_FACT_NEW_OPEN_KEY,
    MEMORY_FACT_NEW_PANEL_KEY, MEMORY_FACT_NEW_PIN_KEY, MEMORY_FACT_NEW_SAVE_KEY,
    MEMORY_FACT_NEW_SCOPE_KEY, MEMORY_FACT_NEW_STATEMENT_KEY, MEMORY_FACTS_ERROR_KEY,
    MEMORY_PROFILE_CANCEL_KEY, MEMORY_PROFILE_CODE_FIRST_KEY, MEMORY_PROFILE_INSTRUCTIONS_KEY,
    MEMORY_PROFILE_NEW_DOMAIN_KEY, MEMORY_PROFILE_OPEN_KEY, MEMORY_PROFILE_SAVE_KEY,
    MEMORY_PROFILE_TONE_KEY, memory_fact_archive_key, memory_fact_delete_cancel_key,
    memory_fact_delete_confirm_key, memory_fact_delete_key, memory_fact_delete_panel_key,
    memory_fact_delete_prompt_key, memory_fact_edit_cancel_key, memory_fact_edit_input_key,
    memory_fact_edit_key, memory_fact_edit_panel_key, memory_fact_edit_save_key,
    memory_fact_new_bucket_key, memory_fact_pin_key, memory_profile_conciseness_key,
    memory_profile_remove_domain_key, memory_profile_units_key,
};
use anvil_desktop::views::memory::{
    MEMORY_INSPECTOR_CLOSE_KEY, MEMORY_INSPECTOR_FACTS_KEY, MEMORY_INSPECTOR_PANEL_KEY,
    MEMORY_INSPECTOR_PROFILE_KEY, MEMORY_INSPECTOR_SAVED_COUNT_KEY, MEMORY_INSPECTOR_SCOPE_KEY,
    memory_fact_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::MEMORY_INSPECTOR_TRIGGER_KEY;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const PROJECT_A: &str = "project-1";
const PROJECT_B: &str = "project-2";

fn lock_profile_facts_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn project(id: &str, name: &str) -> Project {
    Project {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        name: name.to_owned(),
        description: format!("{name} description"),
        custom_instructions: format!("{name} instructions"),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }
}

fn profile(
    instructions: &str,
    conciseness: Conciseness,
    code_first: bool,
    tone: &str,
    units: UnitSystem,
) -> UserProfile {
    UserProfile {
        user_id: "local".to_owned(),
        custom_instructions: instructions.to_owned(),
        expertise_map: BTreeMap::from([
            ("rust".to_owned(), ExpertiseLevel::Expert),
            ("typescript".to_owned(), ExpertiseLevel::Intermediate),
        ]),
        style_preferences: StylePreferences {
            conciseness,
            code_first,
            tone: tone.to_owned(),
            units,
        },
        updated_at: "2026-12-16T09:00:00.000Z".to_owned(),
    }
}

fn default_profile() -> UserProfile {
    profile(
        "Old instructions",
        Conciseness::Terse,
        true,
        "direct",
        UnitSystem::Metric,
    )
}

#[allow(clippy::too_many_arguments)]
fn fact(
    id: &str,
    project_id: Option<&str>,
    bucket: FactBucket,
    entity: &str,
    statement: &str,
    pinned: bool,
    valid_to: Option<&str>,
    superseded_by: Option<&str>,
) -> TemporalFact {
    TemporalFact {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        bucket,
        entity: entity.to_owned(),
        statement: statement.to_owned(),
        confidence: 0.92,
        valid_from: "2026-12-12T09:00:00.000Z".to_owned(),
        valid_to: valid_to.map(str::to_owned),
        superseded_by_id: superseded_by.map(str::to_owned),
        source_turn_id: None,
        pinned,
    }
}

fn snapshot(
    project_id: Option<&str>,
    profile: UserProfile,
    facts: Vec<TemporalFact>,
) -> MemoryInspectorSnapshot {
    MemoryInspectorSnapshot {
        project_id: project_id.map(str::to_owned),
        profile,
        facts,
        episodes: Vec::new(),
        feedback: Vec::new(),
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

struct Scripted<T> {
    gate: Option<Arc<Gate>>,
    result: Result<T, &'static str>,
}

impl<T> Scripted<T> {
    fn ok(value: T) -> Self {
        Self {
            gate: None,
            result: Ok(value),
        }
    }

    fn err(reason: &'static str) -> Self {
        Self {
            gate: None,
            result: Err(reason),
        }
    }

    fn gated_ok(gate: Arc<Gate>, value: T) -> Self {
        Self {
            gate: Some(gate),
            result: Ok(value),
        }
    }
}

#[derive(Default)]
struct FactsTransportState {
    snapshot_steps: VecDeque<Scripted<MemoryInspectorSnapshot>>,
    snapshot_calls: Vec<(Option<String>, bool)>,
    profile_steps: VecDeque<Scripted<UserProfile>>,
    profile_calls: Vec<UpdateUserProfileRequest>,
    create_steps: VecDeque<Scripted<TemporalFact>>,
    create_calls: Vec<CreateTemporalFactRequest>,
    update_steps: VecDeque<Scripted<TemporalFact>>,
    update_calls: Vec<(String, UpdateTemporalFactRequest)>,
    delete_steps: VecDeque<Scripted<()>>,
    delete_calls: Vec<String>,
    other_calls: usize,
}

#[derive(Clone, Default)]
struct FactsTransport {
    state: Arc<Mutex<FactsTransportState>>,
}

impl std::fmt::Debug for FactsTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FactsTransport")
            .field("snapshot_calls", &self.snapshot_calls().len())
            .finish()
    }
}

impl FactsTransport {
    fn push_snapshot(&self, snapshot: MemoryInspectorSnapshot) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_steps
            .push_back(Scripted::ok(snapshot));
    }

    fn push_profile_ok(&self, profile: UserProfile) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .profile_steps
            .push_back(Scripted::ok(profile));
    }

    fn push_profile_gated_ok(&self, gate: Arc<Gate>, profile: UserProfile) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .profile_steps
            .push_back(Scripted::gated_ok(gate, profile));
    }

    fn push_profile_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .profile_steps
            .push_back(Scripted::err(reason));
    }

    fn push_create_ok(&self, fact: TemporalFact) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_steps
            .push_back(Scripted::ok(fact));
    }

    fn push_create_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_steps
            .push_back(Scripted::err(reason));
    }

    fn push_update_ok(&self, fact: TemporalFact) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(Scripted::ok(fact));
    }

    fn push_update_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(Scripted::err(reason));
    }

    fn push_update_gated_ok(&self, gate: Arc<Gate>, fact: TemporalFact) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(Scripted::gated_ok(gate, fact));
    }

    fn push_delete_ok(&self) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_steps
            .push_back(Scripted::ok(()));
    }

    fn snapshot_calls(&self) -> Vec<(Option<String>, bool)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }

    fn profile_calls(&self) -> Vec<UpdateUserProfileRequest> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .profile_calls
            .clone()
    }

    fn create_calls(&self) -> Vec<CreateTemporalFactRequest> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_calls
            .clone()
    }

    fn update_calls(&self) -> Vec<(String, UpdateTemporalFactRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_calls
            .clone()
    }

    fn delete_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_calls
            .clone()
    }

    fn other_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls
    }
}

fn unsupported(parameter: &'static str, reason: &'static str) -> ClientError {
    ClientError::InvalidRequest { parameter, reason }
}

impl Transport for FactsTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("health", "unexpected health call"))
    }

    fn get_memory_snapshot(
        &self,
        project_id: Option<&str>,
        wait_for_extraction: bool,
    ) -> Result<MemoryInspectorSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .snapshot_calls
                .push((project_id.map(str::to_owned), wait_for_extraction));
            state.snapshot_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported(
                "memorySnapshot",
                "no scripted memory snapshot response",
            ));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("memorySnapshot", reason))
    }

    fn update_user_profile(
        &self,
        request: &UpdateUserProfileRequest,
    ) -> Result<UserProfile, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.profile_calls.push(request.clone());
            state.profile_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("updateProfile", "no scripted profile response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("updateProfile", reason))
    }

    fn create_temporal_fact(
        &self,
        request: &CreateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.create_calls.push(request.clone());
            state.create_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("createFact", "no scripted fact response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("createFact", reason))
    }

    fn update_temporal_fact(
        &self,
        fact_id: &str,
        request: &UpdateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .update_calls
                .push((fact_id.to_owned(), request.clone()));
            state.update_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("updateFact", "no scripted fact response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("updateFact", reason))
    }

    fn delete_temporal_fact(&self, fact_id: &str) -> Result<(), ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.delete_calls.push(fact_id.to_owned());
            state.delete_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("deleteFact", "no scripted delete response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("deleteFact", reason))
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
                    "timed out waiting for {label}; status={:?} pending_snapshots={} pending_profile={} pending_create={} pending_update={} pending_delete={} profile_error={:?} fact_error={:?} pending_requests={}",
                    self.rt.state.memory_status_for_current_scope(),
                    self.rt.state.pending_memory_snapshots.len(),
                    self.rt.state.pending_profile_updates.len(),
                    self.rt.state.pending_fact_creates.len(),
                    self.rt.state.pending_fact_updates.len(),
                    self.rt.state.pending_fact_deletes.len(),
                    self.rt.state.profile_error(),
                    self.rt.state.fact_error(),
                    self.rt.state.pending_requests.len(),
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

    fn activate_key(&mut self, key: &str) {
        let key_owned = key.to_owned();
        self.rt.update(move |_state, tx| {
            tx.focus(key_owned, true);
        });
        self.pump();
        self.settle();
        let focused = focused_element(&self.rt).unwrap_or_else(|| panic!("{key} must focus"));
        assert_eq!(focused.key.as_deref(), Some(key));
        self.press_key(Key::Enter);
    }

    fn edit_state(&mut self, edit: impl FnOnce(&mut AppState)) {
        self.rt.update(|state, _tx| edit(state));
        self.settle();
    }
}

fn base_state(
    transport: Arc<FactsTransport>,
    projects: Vec<Project>,
    selected_project_id: Option<&str>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic profile/facts test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(projects);
    state.projects_status = LoadState::Ready;
    state.threads = Some(Vec::new());
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_project_id = selected_project_id.map(str::to_owned);
    state.startup_suppressed = true;
    (state, clock)
}

fn open_inspector(
    transport: &Arc<FactsTransport>,
    projects: Vec<Project>,
    selected_project_id: Option<&str>,
    snapshot: MemoryInspectorSnapshot,
) -> TestRuntime {
    transport.push_snapshot(snapshot);
    let (state, clock) = base_state(Arc::clone(transport), projects, selected_project_id);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    rt.click_key(MEMORY_INSPECTOR_TRIGGER_KEY);
    rt.wait_until("memory inspector ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    rt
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

fn assert_focused_key(rt: &Runtime<AppState>, expected: &str) {
    let focused = focused_element(rt)
        .unwrap_or_else(|| panic!("expected focus on {expected}, but nothing was focused"));
    assert_eq!(
        focused.key.as_deref(),
        Some(expected),
        "expected focus on {expected}, got path {:?}",
        focused.path
    );
}

fn assert_focused_textbox(rt: &Runtime<AppState>, expected_label: &str) {
    let focused =
        focused_element(rt).unwrap_or_else(|| panic!("expected focus on textbox {expected_label}"));
    assert_eq!(focused.role, "textbox");
    assert_eq!(
        focused.label.as_deref(),
        Some(expected_label),
        "expected focus on textbox {expected_label}"
    );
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

fn expect_invalid(error: ClientError, parameter: &str) {
    match error {
        ClientError::InvalidRequest {
            parameter: actual, ..
        } => assert_eq!(actual, parameter),
        other => panic!("expected invalid request for {parameter}, got {other:?}"),
    }
}

#[test]
fn client_profile_fact_routes_send_exact_payloads_and_validate_lengths() {
    let _guard = lock_profile_facts_test();
    let profile_response = r#"{"profile":{"userId":"local","customInstructions":"Prefer tables.","expertiseMap":{"rust":"expert"},"stylePreferences":{"conciseness":"terse","codeFirst":false,"tone":"direct","units":"metric"},"updatedAt":"2026-12-17T10:00:00.000Z"}}"#;
    let created_project = r#"{"id":"fact-new","userId":"local","projectId":"proj-1","bucket":"SAVED_MEMORY","entity":"editor","statement":"Uses Zed","confidence":0.9,"validFrom":"2026-12-17T10:00:00.000Z","validTo":null,"supersededById":null,"sourceTurnId":null,"pinned":true}"#;
    let created_global = r#"{"id":"fact-global","userId":"local","projectId":null,"bucket":"SAVED_MEMORY","entity":"units","statement":"Uses metric","confidence":0.95,"validFrom":"2026-12-17T10:00:00.000Z","validTo":null,"supersededById":null,"sourceTurnId":null,"pinned":false}"#;
    let updated_statement = r#"{"id":"fact/a b","userId":"local","projectId":"proj-1","bucket":"SAVED_MEMORY","entity":"editor","statement":"Updated fact.","confidence":0.9,"validFrom":"2026-12-17T10:00:00.000Z","validTo":null,"supersededById":null,"sourceTurnId":null,"pinned":true}"#;
    let archived_fact = r#"{"id":"fact/a b","userId":"local","projectId":"proj-1","bucket":"SAVED_MEMORY","entity":"editor","statement":"Updated fact.","confidence":0.9,"validFrom":"2026-12-17T10:00:00.000Z","validTo":"2026-12-17T11:00:00.000Z","supersededById":null,"sourceTurnId":null,"pinned":true}"#;
    let server = TestServer::start(vec![
        CannedResponse::json(200, profile_response),
        CannedResponse::json(
            201,
            format!(r#"{{"fact":{created_project},"supersededIds":[]}}"#),
        ),
        CannedResponse::json(
            201,
            format!(r#"{{"fact":{created_global},"supersededIds":[]}}"#),
        ),
        CannedResponse::json(200, format!(r#"{{"fact":{updated_statement}}}"#)),
        CannedResponse::json(200, format!(r#"{{"fact":{updated_statement}}}"#)),
        CannedResponse::json(200, format!(r#"{{"fact":{archived_fact}}}"#)),
        CannedResponse::json(200, r#"{"deleted":true}"#),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");

    let updated_profile = client
        .update_user_profile(&UpdateUserProfileRequest {
            custom_instructions: Some("Prefer tables.".to_owned()),
            expertise_map: None,
            style_preferences: Some(PartialStylePreferences {
                conciseness: None,
                code_first: None,
                tone: Some("direct".to_owned()),
                units: None,
            }),
        })
        .expect("update profile response");
    assert_eq!(updated_profile.custom_instructions, "Prefer tables.");
    assert_eq!(updated_profile.expertise_map.len(), 1);

    let created = client
        .create_temporal_fact(&CreateTemporalFactRequest {
            bucket: FactBucket::SavedMemory,
            project_id: NullableField::Value("proj-1".to_owned()),
            entity: "  editor  ".to_owned(),
            statement: "  Uses Zed  ".to_owned(),
            confidence: 0.9,
            pinned: true,
        })
        .expect("create project fact response");
    assert_eq!(created.id, "fact-new");
    assert_eq!(created.entity, "editor");
    assert_eq!(created.statement, "Uses Zed");

    let global = client
        .create_temporal_fact(&CreateTemporalFactRequest {
            bucket: FactBucket::SavedMemory,
            project_id: NullableField::Null,
            entity: "units".to_owned(),
            statement: "Uses metric".to_owned(),
            confidence: 0.95,
            pinned: false,
        })
        .expect("create global fact response");
    assert_eq!(global.project_id, None);

    let statement_updated = client
        .update_temporal_fact(
            "fact/a b",
            &UpdateTemporalFactRequest {
                statement: Some("  Updated fact.  ".to_owned()),
                ..UpdateTemporalFactRequest::default()
            },
        )
        .expect("update statement response");
    assert_eq!(statement_updated.statement, "Updated fact.");

    let pinned_updated = client
        .update_temporal_fact(
            "fact/a b",
            &UpdateTemporalFactRequest {
                pinned: Some(true),
                ..UpdateTemporalFactRequest::default()
            },
        )
        .expect("pin fact response");
    assert!(pinned_updated.pinned);

    let archived = client
        .update_temporal_fact(
            "fact/a b",
            &UpdateTemporalFactRequest {
                archived: Some(true),
                ..UpdateTemporalFactRequest::default()
            },
        )
        .expect("archive fact response");
    assert!(archived.valid_to.is_some());
    assert_eq!(archived.superseded_by_id, None);

    client
        .delete_temporal_fact("fact/a b")
        .expect("delete fact response");

    expect_invalid(
        client
            .update_user_profile(&UpdateUserProfileRequest {
                custom_instructions: Some("x".repeat(4001)),
                ..UpdateUserProfileRequest::default()
            })
            .unwrap_err(),
        "customInstructions",
    );
    expect_invalid(
        client
            .create_temporal_fact(&CreateTemporalFactRequest {
                bucket: FactBucket::SavedMemory,
                project_id: NullableField::Null,
                entity: "   ".to_owned(),
                statement: "Valid".to_owned(),
                confidence: 0.9,
                pinned: false,
            })
            .unwrap_err(),
        "entity",
    );
    expect_invalid(
        client
            .create_temporal_fact(&CreateTemporalFactRequest {
                bucket: FactBucket::SavedMemory,
                project_id: NullableField::Null,
                entity: "e".repeat(121),
                statement: "Valid".to_owned(),
                confidence: 0.9,
                pinned: false,
            })
            .unwrap_err(),
        "entity",
    );
    expect_invalid(
        client
            .create_temporal_fact(&CreateTemporalFactRequest {
                bucket: FactBucket::SavedMemory,
                project_id: NullableField::Null,
                entity: "editor".to_owned(),
                statement: "   ".to_owned(),
                confidence: 0.9,
                pinned: false,
            })
            .unwrap_err(),
        "statement",
    );
    expect_invalid(
        client
            .create_temporal_fact(&CreateTemporalFactRequest {
                bucket: FactBucket::SavedMemory,
                project_id: NullableField::Null,
                entity: "editor".to_owned(),
                statement: "s".repeat(1001),
                confidence: 0.9,
                pinned: false,
            })
            .unwrap_err(),
        "statement",
    );
    expect_invalid(
        client
            .create_temporal_fact(&CreateTemporalFactRequest {
                bucket: FactBucket::SavedMemory,
                project_id: NullableField::Value(String::new()),
                entity: "editor".to_owned(),
                statement: "Valid".to_owned(),
                confidence: 0.9,
                pinned: false,
            })
            .unwrap_err(),
        "projectId",
    );
    expect_invalid(
        client
            .create_temporal_fact(&CreateTemporalFactRequest {
                bucket: FactBucket::SavedMemory,
                project_id: NullableField::Null,
                entity: "editor".to_owned(),
                statement: "Valid".to_owned(),
                confidence: 1.5,
                pinned: false,
            })
            .unwrap_err(),
        "confidence",
    );
    expect_invalid(
        client
            .update_temporal_fact(
                "",
                &UpdateTemporalFactRequest {
                    pinned: Some(true),
                    ..UpdateTemporalFactRequest::default()
                },
            )
            .unwrap_err(),
        "factId",
    );
    expect_invalid(
        client
            .update_temporal_fact(
                "fact-1",
                &UpdateTemporalFactRequest {
                    statement: Some(" ".to_owned()),
                    ..UpdateTemporalFactRequest::default()
                },
            )
            .unwrap_err(),
        "statement",
    );
    expect_invalid(
        client
            .update_temporal_fact(
                "fact-1",
                &UpdateTemporalFactRequest {
                    statement: Some("s".repeat(1001)),
                    ..UpdateTemporalFactRequest::default()
                },
            )
            .unwrap_err(),
        "statement",
    );
    expect_invalid(
        client
            .update_temporal_fact(
                "fact-1",
                &UpdateTemporalFactRequest {
                    confidence: Some(-0.1),
                    ..UpdateTemporalFactRequest::default()
                },
            )
            .unwrap_err(),
        "confidence",
    );
    expect_invalid(client.delete_temporal_fact("").unwrap_err(), "factId");

    let requests = server.requests();
    assert_eq!(requests.len(), 7, "{requests:?}");
    assert_eq!(requests[0].method, "PUT");
    assert_eq!(requests[0].target, "/api/memory/profile");
    assert_eq!(
        requests[0].body_text(),
        r#"{"customInstructions":"Prefer tables.","stylePreferences":{"tone":"direct"}}"#
    );
    assert!(!requests[0].body_text().contains("userId"));
    assert!(!requests[0].body_text().contains("updatedAt"));

    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/memory/facts");
    assert_eq!(
        requests[1].body_text(),
        r#"{"bucket":"SAVED_MEMORY","projectId":"proj-1","entity":"editor","statement":"Uses Zed","confidence":0.9,"pinned":true}"#
    );
    assert_eq!(requests[2].method, "POST");
    assert_eq!(requests[2].target, "/api/memory/facts");
    assert_eq!(
        requests[2].body_text(),
        r#"{"bucket":"SAVED_MEMORY","projectId":null,"entity":"units","statement":"Uses metric","confidence":0.95,"pinned":false}"#
    );
    assert_eq!(requests[3].method, "PATCH");
    assert_eq!(requests[3].target, "/api/memory/facts/fact%2Fa%20b");
    assert_eq!(requests[3].body_text(), r#"{"statement":"Updated fact."}"#);
    assert_eq!(requests[4].method, "PATCH");
    assert_eq!(requests[4].target, "/api/memory/facts/fact%2Fa%20b");
    assert_eq!(requests[4].body_text(), r#"{"pinned":true}"#);
    assert_eq!(requests[5].method, "PATCH");
    assert_eq!(requests[5].target, "/api/memory/facts/fact%2Fa%20b");
    assert_eq!(requests[5].body_text(), r#"{"archived":true}"#);
    for request in &requests[3..6] {
        let body = request.body_text();
        for read_only in [
            "\"id\"",
            "\"userId\"",
            "\"projectId\"",
            "\"validFrom\"",
            "\"validTo\"",
            "\"supersededById\"",
            "\"sourceTurnId\"",
        ] {
            assert!(
                !body.contains(read_only),
                "PATCH must omit read-only field {read_only}: {body}"
            );
        }
    }
    assert_eq!(requests[6].method, "DELETE");
    assert_eq!(requests[6].target, "/api/memory/facts/fact%2Fa%20b");
    assert!(requests[6].body.is_empty());
}

#[test]
fn profile_partial_edits_validate_preserve_input_and_refetch_scope() {
    let _guard = lock_profile_facts_test();
    let transport = Arc::new(FactsTransport::default());
    let initial = snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![fact(
            "fact-editor",
            Some(PROJECT_A),
            FactBucket::SavedMemory,
            "primary_editor",
            "Primary code editor is Zed.",
            true,
            None,
            None,
        )],
    );
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial.clone(),
    );
    assert!(has_key(&rt.rt, MEMORY_PROFILE_OPEN_KEY));
    rt.activate_key(MEMORY_PROFILE_OPEN_KEY);
    assert_focused_textbox(&rt.rt, "Profile custom instructions");
    assert!(has_key(&rt.rt, MEMORY_PROFILE_INSTRUCTIONS_KEY));
    assert!(has_key(&rt.rt, MEMORY_PROFILE_TONE_KEY));
    assert!(has_key(&rt.rt, MEMORY_PROFILE_SAVE_KEY));

    let too_long = "x".repeat(4001);
    rt.edit_state(|state| {
        state
            .memory_facts
            .profile
            .custom_instructions
            .replace_text(too_long.clone());
    });
    rt.activate_key(MEMORY_PROFILE_SAVE_KEY);
    assert!(transport.profile_calls().is_empty());
    let error = find_by_key(&rt.rt, "memory-profile-error")
        .text
        .unwrap_or_default();
    assert!(
        error.contains("Custom instructions must be 4000 characters or fewer."),
        "{error}"
    );
    assert_eq!(
        rt.rt
            .state
            .memory_facts
            .profile
            .custom_instructions
            .text
            .chars()
            .count(),
        4001,
        "invalid input must be preserved"
    );
    assert!(has_key(&rt.rt, MEMORY_PROFILE_INSTRUCTIONS_KEY));

    rt.edit_state(|state| {
        state
            .memory_facts
            .profile
            .custom_instructions
            .replace_text("Keep answers concise.");
    });
    transport.push_profile_err("simulated profile refusal");
    rt.activate_key(MEMORY_PROFILE_SAVE_KEY);
    rt.wait_until("profile save failure shown", |state| {
        state.pending_profile_updates.is_empty()
            && state
                .profile_error()
                .is_some_and(|error| error.contains("simulated profile refusal"))
    });
    assert_eq!(transport.profile_calls().len(), 1);
    let failed_call = &transport.profile_calls()[0];
    assert_eq!(
        failed_call.custom_instructions.as_deref(),
        Some("Keep answers concise.")
    );
    assert!(failed_call.style_preferences.is_none());
    assert!(failed_call.expertise_map.is_none());
    assert_eq!(
        rt.rt.state.memory_facts.profile.custom_instructions.text, "Keep answers concise.",
        "server failure must preserve form input"
    );
    assert!(
        find_by_key(&rt.rt, "memory-profile-error")
            .text
            .as_deref()
            .is_some_and(|error| error.contains("Could not save profile:")
                && error.contains("simulated profile refusal"))
    );
    assert_eq!(
        rt.rt
            .state
            .memory_snapshot_for_current_scope()
            .map(|snapshot| snapshot.profile.clone()),
        Some(initial.profile.clone()),
        "failed save must not mutate the loaded snapshot"
    );

    let mut server_profile = default_profile();
    server_profile.custom_instructions = "Server normalized instructions.".to_owned();
    transport.push_profile_ok(server_profile.clone());
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        server_profile.clone(),
        initial.facts.clone(),
    ));
    rt.activate_key(MEMORY_PROFILE_SAVE_KEY);
    rt.wait_until("profile saved and scope reloaded", |state| {
        state.pending_profile_updates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot.profile.custom_instructions == "Server normalized instructions."
                })
    });
    assert_eq!(transport.profile_calls().len(), 2);
    let saved_call = &transport.profile_calls()[1];
    assert_eq!(
        saved_call.custom_instructions.as_deref(),
        Some("Keep answers concise.")
    );
    assert!(saved_call.style_preferences.is_none());
    assert!(saved_call.expertise_map.is_none());
    assert_eq!(
        rt.rt.state.memory_facts.profile.custom_instructions.text,
        "Server normalized instructions.",
        "server-returned profile should replace the submitted draft"
    );
    assert!(rt.rt.state.profile_error().is_none());
    assert!(!has_key(&rt.rt, "memory-profile-error"));
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false)
        ],
        "successful profile save must re-fetch the matching scope"
    );

    // A style-only edit sends only the changed style subfield and omits unchanged profile fields.
    rt.edit_state(|state| {
        state.memory_facts.profile.tone.replace_text("friendly");
    });
    let mut tone_profile = server_profile.clone();
    tone_profile.style_preferences.tone = "friendly".to_owned();
    transport.push_profile_ok(tone_profile.clone());
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        tone_profile.clone(),
        initial.facts.clone(),
    ));
    rt.activate_key(MEMORY_PROFILE_SAVE_KEY);
    rt.wait_until("tone edit saved and reloaded", |state| {
        state.pending_profile_updates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| snapshot.profile.style_preferences.tone == "friendly")
    });
    let tone_call = &transport.profile_calls()[2];
    assert!(tone_call.custom_instructions.is_none());
    assert!(tone_call.expertise_map.is_none());
    assert_eq!(
        tone_call.style_preferences,
        Some(PartialStylePreferences {
            conciseness: None,
            code_first: None,
            tone: Some("friendly".to_owned()),
            units: None,
        })
    );
    assert_eq!(
        rt.rt
            .state
            .memory_snapshot_for_current_scope()
            .map(|snapshot| snapshot.profile.clone()),
        Some(tone_profile)
    );
    assert_eq!(transport.other_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "profile editor scene");

    rt.activate_key(MEMORY_PROFILE_CANCEL_KEY);
    assert!(!has_key(&rt.rt, MEMORY_PROFILE_INSTRUCTIONS_KEY));
    assert_focused_key(&rt.rt, MEMORY_PROFILE_OPEN_KEY);
    assert_eq!(
        rt.rt.state.memory_facts.profile.values().tone,
        "friendly",
        "cancelling must discard draft edits and restore the saved profile values"
    );
}

#[test]
fn project_switch_mid_profile_save_discards_stale_reply() {
    let _guard = lock_profile_facts_test();
    let gate = Gate::new();
    let transport = Arc::new(FactsTransport::default());
    let initial = snapshot(Some(PROJECT_A), default_profile(), Vec::new());
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil"), project(PROJECT_B, "Recall")],
        Some(PROJECT_A),
        initial,
    );
    rt.activate_key(MEMORY_PROFILE_OPEN_KEY);
    rt.edit_state(|state| {
        state
            .memory_facts
            .profile
            .custom_instructions
            .replace_text("Mid-save edit");
    });
    let mut stale_profile = default_profile();
    stale_profile.custom_instructions = "Stale project one profile".to_owned();
    transport.push_profile_gated_ok(gate.clone(), stale_profile);
    rt.activate_key(MEMORY_PROFILE_SAVE_KEY);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "profile request must start before switching projects"
    );
    rt.pump();
    assert_eq!(transport.profile_calls().len(), 1);
    assert!(!rt.rt.state.pending_profile_updates.is_empty());

    let project_b_profile = profile(
        "Project two profile",
        Conciseness::Detailed,
        false,
        "calm",
        UnitSystem::Imperial,
    );
    transport.push_snapshot(snapshot(
        Some(PROJECT_B),
        project_b_profile.clone(),
        vec![fact(
            "fact-project-two",
            Some(PROJECT_B),
            FactBucket::GeneralMemory,
            "editor",
            "Project two fact is current.",
            false,
            None,
            None,
        )],
    ));
    rt.edit_state(|state| {
        assert!(state.select_project(Some(PROJECT_B.to_owned())));
    });
    rt.wait_until("project two inspector ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
            && state.memory_scope_key() == format!("project:{PROJECT_B}")
    });
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Project Recall")
    );
    assert!(all_text(&rt.rt).contains("Project two fact is current."));
    assert_eq!(
        rt.rt.state.memory_facts.profile.custom_instructions.text,
        "Project two profile"
    );

    gate.release();
    rt.wait_until("stale profile reply settled", |state| {
        state.pending_profile_updates.is_empty() && state.pending_requests.is_empty()
    });
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_B.to_owned()), false)
        ],
        "stale reply must not re-fetch the old scope over the current inspector"
    );
    assert_eq!(
        rt.rt.state.memory_scope_key(),
        format!("project:{PROJECT_B}")
    );
    assert_eq!(
        rt.rt
            .state
            .memory_snapshot_for_current_scope()
            .map(|snapshot| snapshot.profile.clone()),
        Some(project_b_profile.clone())
    );
    assert_eq!(
        rt.rt.state.memory_facts.profile.custom_instructions.text, "Project two profile",
        "stale reply must not overwrite the new scope's draft"
    );
    assert!(
        rt.rt
            .state
            .memory_snapshot_for_current_scope()
            .is_some_and(|snapshot| {
                snapshot.facts.len() == 1 && snapshot.facts[0].id == "fact-project-two"
            })
    );
    assert!(!all_text(&rt.rt).contains("Stale project one profile"));
    assert!(rt.rt.state.profile_error().is_none());
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn project_switch_mid_fact_save_discards_stale_fact_reply() {
    let _guard = lock_profile_facts_test();
    let gate = Gate::new();
    let transport = Arc::new(FactsTransport::default());
    let first = fact(
        "fact-a",
        Some(PROJECT_A),
        FactBucket::SavedMemory,
        "editor",
        "Project one fact.",
        false,
        None,
        None,
    );
    let initial = snapshot(Some(PROJECT_A), default_profile(), vec![first.clone()]);
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil"), project(PROJECT_B, "Recall")],
        Some(PROJECT_A),
        initial,
    );
    let mut pinned = first;
    pinned.pinned = true;
    transport.push_update_gated_ok(gate.clone(), pinned);
    rt.activate_key(&memory_fact_pin_key("fact-a"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "fact pin request must start before switching projects"
    );
    rt.pump();
    assert_eq!(transport.update_calls().len(), 1);

    transport.push_snapshot(snapshot(
        Some(PROJECT_B),
        default_profile(),
        vec![fact(
            "fact-b",
            Some(PROJECT_B),
            FactBucket::GeneralMemory,
            "shell",
            "Project two fact.",
            false,
            None,
            None,
        )],
    ));
    rt.edit_state(|state| {
        assert!(state.select_project(Some(PROJECT_B.to_owned())));
    });
    rt.wait_until("project two inspector ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
            && state.memory_scope_key() == format!("project:{PROJECT_B}")
    });
    gate.release();
    rt.wait_until("stale fact reply settled", |state| {
        state.pending_fact_updates.is_empty() && state.pending_requests.is_empty()
    });
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_B.to_owned()), false)
        ]
    );
    let current = rt
        .rt
        .state
        .memory_snapshot_for_current_scope()
        .expect("project two snapshot remains current");
    assert_eq!(current.facts.len(), 1);
    assert_eq!(current.facts[0].id, "fact-b");
    assert!(!current.facts[0].pinned);
    assert!(all_text(&rt.rt).contains("Project two fact."));
    assert!(!all_text(&rt.rt).contains("Project one fact."));
    assert!(rt.rt.state.fact_error().is_none());
}

#[test]
fn fact_create_sends_project_context_validates_lengths_and_preserves_failure_input() {
    let _guard = lock_profile_facts_test();
    let transport = Arc::new(FactsTransport::default());
    let initial = snapshot(Some(PROJECT_A), default_profile(), Vec::new());
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial.clone(),
    );
    rt.activate_key(MEMORY_FACT_NEW_OPEN_KEY);
    assert!(has_key(&rt.rt, MEMORY_FACT_NEW_PANEL_KEY));
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACT_NEW_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Project Anvil")
    );
    // (The scene-specific scope label is asserted again in the scene test below.)
    assert!(has_key(&rt.rt, MEMORY_FACT_NEW_ENTITY_KEY));
    assert!(has_key(&rt.rt, MEMORY_FACT_NEW_STATEMENT_KEY));
    assert!(has_key(&rt.rt, MEMORY_FACT_NEW_PIN_KEY));

    rt.edit_state(|state| {
        state.memory_facts.new_entity.replace_text("   ");
        state
            .memory_facts
            .new_statement
            .replace_text("Draft statement kept on failure.");
    });
    rt.activate_key(MEMORY_FACT_NEW_SAVE_KEY);
    assert!(transport.create_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY).text.as_deref(),
        Some("Entity must not be empty.")
    );
    assert_eq!(
        rt.rt.state.memory_facts.new_statement.text,
        "Draft statement kept on failure."
    );
    assert!(has_key(&rt.rt, MEMORY_FACT_NEW_PANEL_KEY));

    rt.edit_state(|state| {
        state.memory_facts.new_entity.replace_text("e".repeat(121));
    });
    rt.activate_key(MEMORY_FACT_NEW_SAVE_KEY);
    assert!(transport.create_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY).text.as_deref(),
        Some("Entity must be 120 characters or fewer.")
    );

    rt.edit_state(|state| {
        state
            .memory_facts
            .new_entity
            .replace_text("  preferred_shell  ");
        state
            .memory_facts
            .new_statement
            .replace_text("s".repeat(1001));
    });
    rt.activate_key(MEMORY_FACT_NEW_SAVE_KEY);
    assert!(transport.create_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY).text.as_deref(),
        Some("Statement must be 1000 characters or fewer.")
    );
    assert_eq!(
        rt.rt.state.memory_facts.new_entity.text,
        "  preferred_shell  "
    );

    rt.edit_state(|state| {
        state
            .memory_facts
            .new_statement
            .replace_text("  Uses PowerShell 5.1.  ");
        assert!(state.toggle_new_fact_pinned());
        assert!(state.set_new_fact_bucket(FactBucket::GeneralMemory));
    });
    transport.push_create_err("simulated fact refusal");
    rt.activate_key(MEMORY_FACT_NEW_SAVE_KEY);
    rt.wait_until("fact create failure shown", |state| {
        state.pending_fact_creates.is_empty()
            && state
                .fact_error()
                .is_some_and(|error| error.contains("simulated fact refusal"))
    });
    assert_eq!(transport.create_calls().len(), 1);
    let failed_request = &transport.create_calls()[0];
    assert_eq!(
        failed_request.project_id,
        NullableField::Value(PROJECT_A.to_owned())
    );
    assert_eq!(failed_request.entity, "preferred_shell");
    assert_eq!(failed_request.statement, "Uses PowerShell 5.1.");
    assert_eq!(failed_request.bucket, FactBucket::GeneralMemory);
    assert!(!failed_request.pinned);
    assert!((failed_request.confidence - 0.95).abs() < f64::EPSILON);
    assert!(has_key(&rt.rt, MEMORY_FACT_NEW_PANEL_KEY));
    assert_eq!(
        rt.rt.state.memory_facts.new_entity.text,
        "  preferred_shell  "
    );
    assert_eq!(
        rt.rt.state.memory_facts.new_statement.text,
        "  Uses PowerShell 5.1.  "
    );
    assert!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY)
            .text
            .as_deref()
            .is_some_and(|error| error.contains("Could not save fact:")
                && error.contains("simulated fact refusal"))
    );

    let created = fact(
        "fact-created",
        Some(PROJECT_A),
        FactBucket::GeneralMemory,
        "preferred_shell",
        "Uses PowerShell 5.1.",
        false,
        None,
        None,
    );
    transport.push_create_ok(created.clone());
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![created.clone()],
    ));
    rt.activate_key(MEMORY_FACT_NEW_SAVE_KEY);
    rt.wait_until("fact created and scope reloaded", |state| {
        state.pending_fact_creates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| snapshot.facts.iter().any(|fact| fact.id == "fact-created"))
    });
    assert_eq!(transport.create_calls().len(), 2);
    assert_eq!(
        transport.create_calls()[1],
        CreateTemporalFactRequest {
            bucket: FactBucket::GeneralMemory,
            project_id: NullableField::Value(PROJECT_A.to_owned()),
            entity: "preferred_shell".to_owned(),
            statement: "Uses PowerShell 5.1.".to_owned(),
            confidence: 0.95,
            pinned: false,
        }
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false)
        ]
    );
    assert!(!rt.rt.state.memory_facts.new_fact_open);
    assert!(!has_key(&rt.rt, MEMORY_FACT_NEW_PANEL_KEY));
    assert!(rt.rt.state.memory_facts.new_entity.text.is_empty());
    assert!(rt.rt.state.memory_facts.new_statement.text.is_empty());
    assert!(rt.rt.state.fact_error().is_none());
    assert!(has_key(&rt.rt, &memory_fact_key("fact-created")));
    assert!(all_text(&rt.rt).contains("Uses PowerShell 5.1."));
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn global_fact_creation_sends_explicit_null_project_context() {
    let _guard = lock_profile_facts_test();
    let transport = Arc::new(FactsTransport::default());
    let initial = snapshot(None, default_profile(), Vec::new());
    let mut rt = open_inspector(&transport, Vec::new(), None, initial);
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Global memory")
    );
    rt.activate_key(MEMORY_FACT_NEW_OPEN_KEY);
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACT_NEW_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Global memory")
    );
    rt.edit_state(|state| {
        state.memory_facts.new_entity.replace_text("units");
        state
            .memory_facts
            .new_statement
            .replace_text("Prefers metric units.");
    });
    let created = fact(
        "fact-global-created",
        None,
        FactBucket::SavedMemory,
        "units",
        "Prefers metric units.",
        true,
        None,
        None,
    );
    transport.push_create_ok(created.clone());
    transport.push_snapshot(snapshot(None, default_profile(), vec![created.clone()]));
    rt.activate_key(MEMORY_FACT_NEW_SAVE_KEY);
    rt.wait_until("global fact created and reloaded", |state| {
        state.pending_fact_creates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot
                        .facts
                        .iter()
                        .any(|fact| fact.id == "fact-global-created")
                })
    });
    assert_eq!(
        transport.create_calls(),
        vec![CreateTemporalFactRequest {
            bucket: FactBucket::SavedMemory,
            project_id: NullableField::Null,
            entity: "units".to_owned(),
            statement: "Prefers metric units.".to_owned(),
            confidence: 0.95,
            pinned: true,
        }]
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![(None, false), (None, false)]
    );
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn fact_edit_pin_archive_and_confirmed_delete_use_exact_patches_and_reload() {
    let _guard = lock_profile_facts_test();
    let transport = Arc::new(FactsTransport::default());
    let editor_fact = fact(
        "fact-editor",
        Some(PROJECT_A),
        FactBucket::SavedMemory,
        "primary_editor",
        "Primary code editor is Zed.",
        false,
        None,
        None,
    );
    let keep_fact = fact(
        "fact-keep",
        Some(PROJECT_A),
        FactBucket::GeneralMemory,
        "units",
        "Prefers metric units.",
        false,
        None,
        None,
    );
    let initial = snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![editor_fact.clone(), keep_fact.clone()],
    );
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial,
    );

    // Statement edit validation preserves input and sends only the statement field.
    rt.activate_key(&memory_fact_edit_key("fact-editor"));
    assert!(has_key(&rt.rt, &memory_fact_edit_panel_key("fact-editor")));
    assert!(has_key(&rt.rt, &memory_fact_edit_input_key("fact-editor")));
    rt.edit_state(|state| {
        state
            .memory_facts
            .editing_statement
            .replace_text("s".repeat(1001));
    });
    rt.activate_key(&memory_fact_edit_save_key("fact-editor"));
    assert!(transport.update_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY).text.as_deref(),
        Some("Statement must be 1000 characters or fewer.")
    );
    assert_eq!(
        rt.rt
            .state
            .memory_facts
            .editing_statement
            .text
            .chars()
            .count(),
        1001
    );
    assert!(has_key(&rt.rt, &memory_fact_edit_panel_key("fact-editor")));

    rt.edit_state(|state| {
        state.memory_facts.editing_statement.replace_text("   ");
    });
    rt.activate_key(&memory_fact_edit_save_key("fact-editor"));
    assert!(transport.update_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY).text.as_deref(),
        Some("Statement must not be empty.")
    );

    let mut edited = editor_fact.clone();
    edited.statement = "Primary editor is Helix.".to_owned();
    transport.push_update_ok(edited.clone());
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![edited.clone(), keep_fact.clone()],
    ));
    rt.edit_state(|state| {
        state
            .memory_facts
            .editing_statement
            .replace_text("  Primary editor is Helix.  ");
    });
    rt.activate_key(&memory_fact_edit_save_key("fact-editor"));
    rt.wait_until("fact statement saved and reloaded", |state| {
        state.pending_fact_updates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot.facts.iter().any(|fact| {
                        fact.id == "fact-editor" && fact.statement == "Primary editor is Helix."
                    })
                })
    });
    assert_eq!(
        transport.update_calls(),
        vec![(
            "fact-editor".to_owned(),
            UpdateTemporalFactRequest {
                statement: Some("Primary editor is Helix.".to_owned()),
                ..UpdateTemporalFactRequest::default()
            },
        )]
    );
    assert!(rt.rt.state.memory_facts.editing_fact_id.is_none());
    assert!(!has_key(&rt.rt, &memory_fact_edit_panel_key("fact-editor")));
    assert!(all_text(&rt.rt).contains("Primary editor is Helix."));
    assert!(rt.rt.state.fact_error().is_none());

    // A failed update keeps the record unchanged and exposes the failure without losing state.
    transport.push_update_err("simulated pin refusal");
    rt.activate_key(&memory_fact_pin_key("fact-editor"));
    rt.wait_until("fact update failure shown", |state| {
        state.pending_fact_updates.is_empty()
            && state
                .fact_error()
                .is_some_and(|error| error.contains("simulated pin refusal"))
    });
    assert!(
        find_by_key(&rt.rt, MEMORY_FACTS_ERROR_KEY)
            .text
            .as_deref()
            .is_some_and(|error| error.contains("Could not update fact:"))
    );
    assert!(
        rt.rt
            .state
            .memory_snapshot_for_current_scope()
            .is_some_and(|snapshot| snapshot
                .facts
                .iter()
                .any(|fact| fact.id == "fact-editor" && !fact.pinned))
    );

    // Pin toggles only pinned and the reloaded snapshot keeps the pinned state.
    let mut pinned = edited.clone();
    pinned.pinned = true;
    transport.push_update_ok(pinned.clone());
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![pinned.clone(), keep_fact.clone()],
    ));
    rt.activate_key(&memory_fact_pin_key("fact-editor"));
    rt.wait_until("fact pinned and reloaded", |state| {
        state.pending_fact_updates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot
                        .facts
                        .iter()
                        .any(|fact| fact.id == "fact-editor" && fact.pinned)
                })
    });
    assert_eq!(transport.update_calls().len(), 3);
    assert_eq!(
        transport.update_calls()[2],
        (
            "fact-editor".to_owned(),
            UpdateTemporalFactRequest {
                pinned: Some(true),
                ..UpdateTemporalFactRequest::default()
            },
        )
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &format!("{}-pinned", memory_fact_key("fact-editor"))
        )
        .text
        .as_deref(),
        Some("Pinned"),
        "pinned state must be visible after reload"
    );
    assert!(
        rt.rt
            .state
            .memory_snapshot_for_current_scope()
            .is_some_and(|snapshot| snapshot
                .facts
                .iter()
                .any(|fact| fact.id == "fact-editor" && fact.pinned))
    );

    // Archive sends archived:true and keeps the record in history instead of deleting it.
    let mut archived = pinned.clone();
    archived.valid_to = Some("2026-12-17T11:00:00.000Z".to_owned());
    transport.push_update_ok(archived.clone());
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![archived.clone(), keep_fact.clone()],
    ));
    rt.activate_key(&memory_fact_archive_key("fact-editor"));
    rt.wait_until("fact archived and reloaded", |state| {
        state.pending_fact_updates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot
                        .facts
                        .iter()
                        .any(|fact| fact.id == "fact-editor" && fact.valid_to.is_some())
                })
    });
    assert_eq!(
        transport.update_calls()[3],
        (
            "fact-editor".to_owned(),
            UpdateTemporalFactRequest {
                archived: Some(true),
                ..UpdateTemporalFactRequest::default()
            },
        )
    );
    assert!(
        transport.delete_calls().is_empty(),
        "archiving must not send DELETE"
    );
    assert!(has_key(&rt.rt, &memory_fact_key("fact-editor")));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &format!("{}-archived", memory_fact_key("fact-editor"))
        )
        .text
        .as_deref(),
        Some("Archived")
    );
    assert!(
        !has_key(&rt.rt, &memory_fact_archive_key("fact-editor")),
        "archived facts no longer offer archive"
    );

    // Delete requires confirmation, cancel sends nothing, and confirm sends DELETE then reloads.
    rt.activate_key(&memory_fact_delete_key("fact-editor"));
    assert!(has_key(
        &rt.rt,
        &memory_fact_delete_panel_key("fact-editor")
    ));
    assert!(has_key(
        &rt.rt,
        &memory_fact_delete_prompt_key("fact-editor")
    ));
    assert!(transport.delete_calls().is_empty());
    rt.activate_key(&memory_fact_delete_cancel_key("fact-editor"));
    assert!(!has_key(
        &rt.rt,
        &memory_fact_delete_panel_key("fact-editor")
    ));
    assert!(transport.delete_calls().is_empty());

    rt.activate_key(&memory_fact_delete_key("fact-editor"));
    assert!(has_key(
        &rt.rt,
        &memory_fact_delete_panel_key("fact-editor")
    ));
    transport.push_delete_ok();
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![keep_fact.clone()],
    ));
    rt.activate_key(&memory_fact_delete_confirm_key("fact-editor"));
    rt.wait_until("fact deleted and reloaded", |state| {
        state.pending_fact_deletes.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot.facts.len() == 1 && snapshot.facts[0].id == "fact-keep"
                })
    });
    assert_eq!(transport.delete_calls(), vec!["fact-editor".to_owned()]);
    assert!(!has_key(&rt.rt, &memory_fact_key("fact-editor")));
    assert!(has_key(&rt.rt, &memory_fact_key("fact-keep")));
    assert!(all_text(&rt.rt).contains("Prefers metric units."));
    assert!(!rt.rt.state.memory_facts.confirming_delete_fact_id.is_some());
    assert_eq!(
        transport.snapshot_calls().len(),
        5,
        "initial load plus one matching-scope reload after each successful mutation"
    );
    assert_eq!(transport.update_calls().len(), 4);
    assert_eq!(transport.delete_calls().len(), 1);
    assert!(rt.rt.state.memory_facts.fact_error.is_none());
    assert_eq!(transport.other_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "facts mutation scene");
}

#[test]
fn dirty_profile_draft_merges_refreshed_untouched_fields_and_saves_only_user_edits() {
    let _guard = lock_profile_facts_test();
    let transport = Arc::new(FactsTransport::default());
    let initial = snapshot(Some(PROJECT_A), default_profile(), Vec::new());
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial,
    );
    rt.activate_key(MEMORY_PROFILE_OPEN_KEY);
    assert_focused_textbox(&rt.rt, "Profile custom instructions");
    rt.edit_state(|state| {
        state
            .memory_facts
            .profile
            .custom_instructions
            .replace_text("My unsaved instructions");
        assert!(state.set_profile_units(UnitSystem::Imperial));
    });

    let mut refreshed_server = profile(
        "Old instructions",
        Conciseness::Detailed,
        false,
        "friendly",
        UnitSystem::Metric,
    );
    refreshed_server.expertise_map = BTreeMap::from([
        ("rust".to_owned(), ExpertiseLevel::Expert),
        ("go".to_owned(), ExpertiseLevel::Intermediate),
    ]);
    transport.push_snapshot(snapshot(
        Some(PROJECT_A),
        refreshed_server.clone(),
        Vec::new(),
    ));
    rt.edit_state(|state| {
        assert!(state.refresh_memory_snapshot(true));
    });
    rt.wait_until(
        "dirty profile draft merged with refreshed snapshot",
        |state| {
            state.pending_memory_snapshots.is_empty()
                && state.memory_status_for_current_scope() == LoadState::Ready
                && state
                    .memory_snapshot_for_current_scope()
                    .is_some_and(|snapshot| snapshot.profile == refreshed_server)
        },
    );
    let draft = rt.rt.state.memory_facts.profile.values();
    assert_eq!(
        draft.custom_instructions, "My unsaved instructions",
        "user-edited instructions must survive a refresh"
    );
    assert_eq!(
        draft.units,
        UnitSystem::Imperial,
        "user-edited units must survive a refresh"
    );
    assert_eq!(
        draft.tone, "friendly",
        "untouched tone must adopt the refreshed server value"
    );
    assert_eq!(
        draft.conciseness,
        Conciseness::Detailed,
        "untouched conciseness must adopt the refreshed server value"
    );
    assert!(
        !draft.code_first,
        "untouched code-first must adopt the refreshed server value"
    );
    assert_eq!(
        draft.expertise_map,
        BTreeMap::from([
            ("go".to_owned(), ExpertiseLevel::Intermediate),
            ("rust".to_owned(), ExpertiseLevel::Expert),
        ]),
        "untouched expertise map must adopt the refreshed server value"
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), true)
        ]
    );

    let mut saved_server = refreshed_server.clone();
    saved_server.custom_instructions = "My unsaved instructions".to_owned();
    saved_server.style_preferences.units = UnitSystem::Imperial;
    transport.push_profile_ok(saved_server.clone());
    transport.push_snapshot(snapshot(Some(PROJECT_A), saved_server.clone(), Vec::new()));
    rt.activate_key(MEMORY_PROFILE_SAVE_KEY);
    rt.wait_until("merged profile saved and reloaded", |state| {
        state.pending_profile_updates.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| snapshot.profile == saved_server)
    });
    assert_eq!(
        transport.profile_calls(),
        vec![UpdateUserProfileRequest {
            custom_instructions: Some("My unsaved instructions".to_owned()),
            expertise_map: None,
            style_preferences: Some(PartialStylePreferences {
                conciseness: None,
                code_first: None,
                tone: None,
                units: Some(UnitSystem::Imperial),
            }),
        }],
        "partial save must send only the user-edited fields and not overwrite refreshed fields"
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), true),
            (Some(PROJECT_A.to_owned()), false)
        ]
    );
    assert!(rt.rt.state.profile_error().is_none());
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn facts_forms_move_focus_into_panels_and_restore_triggers_on_cancel() {
    let _guard = lock_profile_facts_test();
    let transport = Arc::new(FactsTransport::default());
    let initial = snapshot(
        Some(PROJECT_A),
        default_profile(),
        vec![fact(
            "fact-editor",
            Some(PROJECT_A),
            FactBucket::SavedMemory,
            "primary_editor",
            "Primary code editor is Zed.",
            true,
            None,
            None,
        )],
    );
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial,
    );

    rt.activate_key(MEMORY_PROFILE_OPEN_KEY);
    assert_focused_textbox(&rt.rt, "Profile custom instructions");
    rt.activate_key(MEMORY_PROFILE_CANCEL_KEY);
    assert!(!has_key(&rt.rt, MEMORY_PROFILE_INSTRUCTIONS_KEY));
    assert_focused_key(&rt.rt, MEMORY_PROFILE_OPEN_KEY);

    rt.activate_key(MEMORY_FACT_NEW_OPEN_KEY);
    assert_focused_textbox(&rt.rt, "Fact entity");
    rt.activate_key(MEMORY_FACT_NEW_CANCEL_KEY);
    assert!(!has_key(&rt.rt, MEMORY_FACT_NEW_PANEL_KEY));
    assert_focused_key(&rt.rt, MEMORY_FACT_NEW_OPEN_KEY);

    rt.activate_key(&memory_fact_edit_key("fact-editor"));
    assert!(has_key(&rt.rt, &memory_fact_edit_panel_key("fact-editor")));
    assert_focused_textbox(&rt.rt, "Edit fact statement");
    rt.activate_key(&memory_fact_edit_cancel_key("fact-editor"));
    assert!(!has_key(&rt.rt, &memory_fact_edit_panel_key("fact-editor")));
    assert_focused_key(&rt.rt, &memory_fact_edit_key("fact-editor"));

    rt.activate_key(&memory_fact_delete_key("fact-editor"));
    assert!(has_key(
        &rt.rt,
        &memory_fact_delete_panel_key("fact-editor")
    ));
    assert_focused_key(&rt.rt, &memory_fact_delete_confirm_key("fact-editor"));
    rt.activate_key(&memory_fact_delete_cancel_key("fact-editor"));
    assert!(!has_key(
        &rt.rt,
        &memory_fact_delete_panel_key("fact-editor")
    ));
    assert_focused_key(&rt.rt, &memory_fact_delete_key("fact-editor"));
    assert_eq!(transport.other_calls(), 0);
    assert!(transport.delete_calls().is_empty());
    viewport_has_no_overflow(&rt.rt, "facts focus scene");
}

#[test]
fn facts_scene_is_registered_deterministic_isolated_and_bounded() {
    let _guard = lock_profile_facts_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "facts"),
        "facts scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "facts"),
        "facts scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(FactsTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::facts(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.selected_project_id.as_deref(), Some(PROJECT_A));
        assert!(state.memory_inspector.open);
        assert_eq!(state.memory_status_for_current_scope(), LoadState::Ready);
        assert!(state.memory_snapshot_for_current_scope().is_some());
        assert!(state.memory_facts.profile_editing);
        assert!(state.memory_facts.new_fact_open);
        assert_eq!(
            state.memory_facts.editing_fact_id.as_deref(),
            Some("fact-editor")
        );
        assert_eq!(
            state.memory_facts.confirming_delete_fact_id.as_deref(),
            Some("fact-archived")
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.snapshot_calls().len(),
            0,
            "facts scene must make zero memory requests"
        );
        assert_eq!(transport.other_calls(), 0);
        assert_eq!(transport.profile_calls().len(), 0);
        assert_eq!(transport.create_calls().len(), 0);
        assert_eq!(transport.update_calls().len(), 0);
        assert_eq!(transport.delete_calls().len(), 0);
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
    viewport_has_no_overflow(&rt.rt, "facts scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in facts scene: {:?}",
        rt.rt.duplicate_keys()
    );
    let expected_keys = vec![
        MEMORY_INSPECTOR_PANEL_KEY.to_owned(),
        MEMORY_INSPECTOR_CLOSE_KEY.to_owned(),
        MEMORY_INSPECTOR_SCOPE_KEY.to_owned(),
        MEMORY_INSPECTOR_SAVED_COUNT_KEY.to_owned(),
        MEMORY_INSPECTOR_PROFILE_KEY.to_owned(),
        MEMORY_INSPECTOR_FACTS_KEY.to_owned(),
        MEMORY_PROFILE_INSTRUCTIONS_KEY.to_owned(),
        MEMORY_PROFILE_TONE_KEY.to_owned(),
        MEMORY_PROFILE_CODE_FIRST_KEY.to_owned(),
        MEMORY_PROFILE_NEW_DOMAIN_KEY.to_owned(),
        MEMORY_PROFILE_SAVE_KEY.to_owned(),
        MEMORY_PROFILE_CANCEL_KEY.to_owned(),
        memory_profile_conciseness_key(Conciseness::Terse),
        memory_profile_units_key(UnitSystem::Metric),
        memory_profile_remove_domain_key("rust"),
        memory_fact_new_bucket_key(FactBucket::GeneralMemory),
        MEMORY_FACT_NEW_OPEN_KEY.to_owned(),
        MEMORY_FACT_NEW_PANEL_KEY.to_owned(),
        MEMORY_FACT_NEW_ENTITY_KEY.to_owned(),
        MEMORY_FACT_NEW_STATEMENT_KEY.to_owned(),
        MEMORY_FACT_NEW_SCOPE_KEY.to_owned(),
        MEMORY_FACT_NEW_PIN_KEY.to_owned(),
        MEMORY_FACT_NEW_SAVE_KEY.to_owned(),
        MEMORY_FACT_NEW_CANCEL_KEY.to_owned(),
        memory_fact_key("fact-editor"),
        memory_fact_key("fact-shell"),
        memory_fact_key("fact-archived"),
        memory_fact_key("fact-units"),
        format!("{}-pinned", memory_fact_key("fact-editor")),
        format!("{}-archived", memory_fact_key("fact-archived")),
        memory_fact_pin_key("fact-shell"),
        memory_fact_edit_key("fact-shell"),
        memory_fact_archive_key("fact-shell"),
        memory_fact_delete_key("fact-shell"),
        memory_fact_edit_panel_key("fact-editor"),
        memory_fact_edit_input_key("fact-editor"),
        memory_fact_edit_save_key("fact-editor"),
        memory_fact_edit_cancel_key("fact-editor"),
        memory_fact_delete_panel_key("fact-archived"),
        memory_fact_delete_prompt_key("fact-archived"),
        memory_fact_delete_confirm_key("fact-archived"),
        memory_fact_delete_cancel_key("fact-archived"),
    ];
    for key in &expected_keys {
        assert!(has_key(&rt.rt, key), "facts scene missing key {key}");
        assert!(
            keys.iter().any(|item| item == key),
            "key list missing {key}"
        );
    }
    let joined = texts.join("\n");
    for expected in [
        "Scope: Project Anvil",
        "Custom instructions",
        "Save profile",
        "Code-first: On",
        "Expertise map",
        "rust (expert)",
        "Facts (3)",
        "Close form",
        "New temporal fact",
        "Scope: Project Anvil",
        "Pin fact: On",
        "Primary code editor is Zed.",
        "Uses PowerShell 5.1 for Windows scripts.",
        "Prefers metric units for distances.",
        "Archived",
        "Pinned",
        "Edit statement",
        "Delete \"primary_editor\"?",
        "This permanently deletes the fact. Archive keeps it in history instead.",
    ] {
        assert!(
            joined.contains(expected),
            "facts scene missing {expected:?}:\n{joined}"
        );
    }
    let (_, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    let (dark_rt, _, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark facts scene");
    let dark_keys = dark_rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    assert_eq!(dark_keys, keys);

    let transport = Arc::new(FactsTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect compact scene runtime");
    let mut compact_state = AppState::with_runtime(runtime);
    scenes::facts(&mut compact_state);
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
    assert_eq!(transport.snapshot_calls().len(), 0);
    assert_eq!(transport.other_calls(), 0);
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact facts scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    for key in [
        MEMORY_INSPECTOR_PANEL_KEY,
        MEMORY_INSPECTOR_CLOSE_KEY,
        MEMORY_INSPECTOR_SCOPE_KEY,
        MEMORY_INSPECTOR_PROFILE_KEY,
        MEMORY_INSPECTOR_FACTS_KEY,
        MEMORY_PROFILE_INSTRUCTIONS_KEY,
        MEMORY_FACT_NEW_ENTITY_KEY,
    ] {
        let element = find_by_key(&compact_rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay visible with non-zero rect: {:?}",
            element.rect
        );
    }
}
