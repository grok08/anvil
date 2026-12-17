mod support;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    MemoryInspectorSnapshot, ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent,
    TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{
    ItemDisplayRole, MemoryAppliedEvent, TurnEnvelope, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::memory::{
    Conciseness, EpisodicSummaryMeta, FactBucket, MemoryBucket, MemoryCitation, Project,
    StylePreferences, TemporalFact, ThreadMemoryMode, UnitSystem, UserProfile,
};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, app, app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::views::memory::{
    MEMORY_INSPECTOR_CLOSE_KEY, MEMORY_INSPECTOR_EMPTY_KEY, MEMORY_INSPECTOR_EPISODES_KEY,
    MEMORY_INSPECTOR_ERROR_KEY, MEMORY_INSPECTOR_FACTS_KEY, MEMORY_INSPECTOR_LOADING_KEY,
    MEMORY_INSPECTOR_MISSING_KEY, MEMORY_INSPECTOR_PANEL_KEY, MEMORY_INSPECTOR_PROFILE_KEY,
    MEMORY_INSPECTOR_REFRESH_KEY, MEMORY_INSPECTOR_RETRY_KEY, MEMORY_INSPECTOR_SAVED_COUNT_KEY,
    MEMORY_INSPECTOR_SCOPE_KEY, MEMORY_INSPECTOR_TURN_EMPTY_KEY, MEMORY_INSPECTOR_TURN_KEY,
    memory_fact_key, turn_citation_pill_key, turn_citations_group_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::MEMORY_INSPECTOR_TRIGGER_KEY;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-memory-inspector";
const TURN_A: &str = "turn-memory-citations";

fn lock_memory_inspector_test() -> MutexGuard<'static, ()> {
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
        created_at: "2026-12-10T09:00:00.000Z".to_owned(),
        updated_at: "2026-12-10T09:00:00.000Z".to_owned(),
    }
}

fn thread_summary(id: &str, project_id: Option<&str>) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        title: "Memory inspector conversation".to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: Some(format!("turn-{id}")),
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn citation(memory_id: &str, bucket: MemoryBucket, summary: &str) -> MemoryCitation {
    MemoryCitation {
        memory_id: memory_id.to_owned(),
        bucket,
        summary: summary.to_owned(),
        confidence: 0.9,
    }
}

fn item_record(
    id: &str,
    turn_id: &str,
    seq: u32,
    kind: TurnItemKind,
    text: &str,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role: ItemDisplayRole::Bubble,
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index: None,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
    }
}

fn turn_record(thread_id: &str, turn_id: &str, citations: Vec<MemoryCitation>) -> TurnRecord {
    let prompt = "Which memories were applied?";
    let answer = "The answer applied memory recorded in this conversation.";
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T09:00:05.000Z".to_owned()),
        items: vec![
            item_record(
                &format!("item-{turn_id}-user"),
                turn_id,
                1,
                TurnItemKind::UserMessage,
                prompt,
            ),
            item_record(
                &format!("item-{turn_id}-answer"),
                turn_id,
                2,
                TurnItemKind::AgentMessage,
                answer,
            ),
        ],
        sources: Vec::new(),
        memory_citations: citations,
        attachments: Vec::new(),
    }
}

fn snapshot_with_turns(
    thread_id: &str,
    project_id: Option<&str>,
    turns: Vec<TurnRecord>,
) -> ThreadSnapshot {
    let active_path_turn_ids = turns.iter().map(|turn| turn.id.clone()).collect();
    let active_leaf = turns.last().map(|turn| turn.id.clone());
    let mut thread = thread_summary(thread_id, project_id);
    thread.active_leaf_turn_id = active_leaf;
    ThreadSnapshot {
        thread,
        turns,
        active_path_turn_ids,
    }
}

fn default_profile() -> UserProfile {
    UserProfile {
        user_id: "local".to_owned(),
        custom_instructions: String::new(),
        expertise_map: BTreeMap::new(),
        style_preferences: StylePreferences {
            conciseness: Conciseness::Balanced,
            code_first: false,
            tone: "neutral".to_owned(),
            units: UnitSystem::Auto,
        },
        updated_at: "2026-12-16T09:00:00.000Z".to_owned(),
    }
}

fn fact(id: &str, statement: &str) -> TemporalFact {
    TemporalFact {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        bucket: FactBucket::SavedMemory,
        entity: "primary_editor".to_owned(),
        statement: statement.to_owned(),
        confidence: 0.92,
        valid_from: "2026-12-12T09:00:00.000Z".to_owned(),
        valid_to: None,
        superseded_by_id: None,
        source_turn_id: None,
        pinned: true,
    }
}

fn episode(id: &str, summary: &str) -> EpisodicSummaryMeta {
    EpisodicSummaryMeta {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        thread_id: "thread-episode".to_owned(),
        topic_tags: vec!["citations".to_owned()],
        summary: summary.to_owned(),
        created_at: "2026-12-15T12:00:00.000Z".to_owned(),
    }
}

fn memory_snapshot(
    project_id: Option<&str>,
    profile: UserProfile,
    facts: Vec<TemporalFact>,
    episodes: Vec<EpisodicSummaryMeta>,
) -> MemoryInspectorSnapshot {
    MemoryInspectorSnapshot {
        project_id: project_id.map(str::to_owned),
        profile,
        facts,
        episodes,
        feedback: Vec::new(),
    }
}

fn snapshot_json(project_id: Option<&str>) -> String {
    format!(
        r#"{{"projectId":{},"profile":{{"userId":"local","customInstructions":"","expertiseMap":{{}},"stylePreferences":{{"conciseness":"balanced","codeFirst":false,"tone":"neutral","units":"auto"}},"updatedAt":"2026-12-16T09:00:00.000Z"}},"facts":[],"episodes":[],"feedback":[]}}"#,
        match project_id {
            Some(id) => format!("\"{id}\""),
            None => "null".to_owned(),
        }
    )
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

struct MemoryStep {
    gate: Option<Arc<Gate>>,
    result: Result<MemoryInspectorSnapshot, &'static str>,
}

#[derive(Default)]
struct MemoryTransportState {
    steps: VecDeque<MemoryStep>,
    calls: Vec<(Option<String>, bool)>,
    other_calls: usize,
}

#[derive(Clone, Default)]
struct MemoryTransport {
    state: Arc<Mutex<MemoryTransportState>>,
}

impl std::fmt::Debug for MemoryTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MemoryTransport")
            .field("calls", &self.calls().len())
            .finish()
    }
}

impl MemoryTransport {
    fn push_ok(&self, snapshot: MemoryInspectorSnapshot) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .steps
            .push_back(MemoryStep {
                gate: None,
                result: Ok(snapshot),
            });
    }

    fn push_gated(&self, gate: Arc<Gate>, result: Result<MemoryInspectorSnapshot, &'static str>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .steps
            .push_back(MemoryStep {
                gate: Some(gate),
                result,
            });
    }

    fn push_error(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .steps
            .push_back(MemoryStep {
                gate: None,
                result: Err(reason),
            });
    }

    fn calls(&self) -> Vec<(Option<String>, bool)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .calls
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

impl Transport for MemoryTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("health", "unexpected health call"))
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("catalog", "unexpected catalog call"))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("projects", "unexpected projects call"))
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("threads", "unexpected threads call"))
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("snapshot", "unexpected snapshot call"))
    }

    fn get_memory_snapshot(
        &self,
        project_id: Option<&str>,
        wait_for_extraction: bool,
    ) -> Result<MemoryInspectorSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .calls
                .push((project_id.map(str::to_owned), wait_for_extraction));
            state.steps.pop_front()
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
                    "timed out waiting for {label}; memory_status={:?} pending={} calls={:?}",
                    self.rt.state.memory_status_for_current_scope(),
                    self.rt.state.pending_memory_snapshots.len(),
                    self.rt.state.memory_inspector.request_generation,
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

fn base_state(
    transport: Arc<MemoryTransport>,
    projects: Vec<Project>,
    selected_project_id: Option<&str>,
    snapshot: Option<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic memory inspector test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(projects);
    state.projects_status = LoadState::Ready;
    state.selected_project_id = selected_project_id.map(str::to_owned);
    let threads = snapshot
        .as_ref()
        .map(|snapshot| vec![snapshot.thread.clone()])
        .unwrap_or_default();
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = snapshot.as_ref().map(|snapshot| snapshot.thread.id.clone());
    state.thread_selection_seq = u64::from(snapshot.is_some());
    state.snapshot_status = if snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.selected_snapshot = snapshot;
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

fn viewport_has_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
}

fn click_memory_trigger(rt: &mut TestRuntime) {
    rt.click_key(MEMORY_INSPECTOR_TRIGGER_KEY);
}

#[test]
fn client_memory_route_uses_documented_scope_query_values_and_wait_only_on_refresh() {
    let _guard = lock_memory_inspector_test();
    let server = TestServer::start(vec![
        CannedResponse::json(200, snapshot_json(None)),
        CannedResponse::json(200, snapshot_json(Some("proj / one"))),
        CannedResponse::json(200, snapshot_json(Some("proj / one"))),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let global = client
        .get_memory_snapshot(None, false)
        .expect("global snapshot");
    assert!(global.project_id.is_none());
    let project = client
        .get_memory_snapshot(Some("proj / one"), false)
        .expect("project snapshot");
    assert_eq!(project.project_id.as_deref(), Some("proj / one"));
    let waiting = client
        .get_memory_snapshot(Some("proj / one"), true)
        .expect("waiting refresh snapshot");
    assert_eq!(waiting.project_id.as_deref(), Some("proj / one"));
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.method, "GET");
    }
    assert_eq!(requests[0].target, "/api/memory?projectId=global");
    assert_eq!(requests[1].target, "/api/memory?projectId=proj%20%2F%20one");
    assert_eq!(
        requests[2].target,
        "/api/memory?projectId=proj%20%2F%20one&wait=1"
    );
    assert!(client.get_memory_snapshot(Some(""), false).is_err());
    assert_eq!(
        server.request_count(),
        3,
        "invalid scope must not hit server"
    );
}

#[test]
fn empty_scope_shows_zero_count_profile_and_explicit_empty_sections() {
    let _guard = lock_memory_inspector_test();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        Vec::new(),
        Vec::new(),
    ));
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, Vec::new())],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    click_memory_trigger(&mut rt);
    rt.wait_until("empty memory snapshot ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert_eq!(
        transport.calls(),
        vec![(Some("project-1".to_owned()), false)]
    );
    assert_eq!(transport.other_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SAVED_COUNT_KEY)
            .text
            .as_deref(),
        Some("Saved facts: 0")
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Project Anvil")
    );
    for key in [
        MEMORY_INSPECTOR_PANEL_KEY,
        MEMORY_INSPECTOR_PROFILE_KEY,
        MEMORY_INSPECTOR_FACTS_KEY,
        MEMORY_INSPECTOR_EPISODES_KEY,
        MEMORY_INSPECTOR_TURN_KEY,
        MEMORY_INSPECTOR_EMPTY_KEY,
        MEMORY_INSPECTOR_TURN_EMPTY_KEY,
    ] {
        assert!(has_key(&rt.rt, key), "empty drawer missing key {key}");
    }
    let rendered = all_text(&rt.rt);
    for expected in [
        "No personal memory saved for this scope yet.",
        "No temporal facts stored for this scope.",
        "No episodic summaries stored yet.",
        "No personal memories were injected on this turn.",
        "Custom instructions: None",
        "Memory inspector",
    ] {
        assert!(
            rendered.contains(expected),
            "missing {expected:?}:\n{rendered}"
        );
    }
    assert!(!has_key(
        &rt.rt,
        &turn_citations_group_key(THREAD_A, TURN_A)
    ));
    viewport_has_no_overflow(&rt.rt, "empty memory inspector");
}

#[test]
fn loading_state_blocks_stale_content_until_snapshot_arrives() {
    let _guard = lock_memory_inspector_test();
    let gate = Gate::new();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_gated(
        gate.clone(),
        Ok(memory_snapshot(
            Some("project-1"),
            default_profile(),
            vec![fact("fact-loaded", "Loaded fact after pending reply.")],
            Vec::new(),
        )),
    );
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, Vec::new())],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    click_memory_trigger(&mut rt);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "memory request must start on open"
    );
    rt.pump();
    rt.settle();
    assert_eq!(
        rt.rt.state.memory_status_for_current_scope(),
        LoadState::Loading
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_LOADING_KEY)
            .text
            .as_deref(),
        Some("Loading memory…")
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SAVED_COUNT_KEY)
            .text
            .as_deref(),
        Some("Saved facts: —")
    );
    let loading_text = all_text(&rt.rt);
    assert!(!loading_text.contains("Loaded fact after pending reply."));
    assert!(!has_key(&rt.rt, &memory_fact_key("fact-loaded")));
    gate.release();
    rt.wait_until("gated snapshot arrives", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SAVED_COUNT_KEY)
            .text
            .as_deref(),
        Some("Saved facts: 1")
    );
    assert!(has_key(&rt.rt, &memory_fact_key("fact-loaded")));
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_LOADING_KEY));
    assert!(all_text(&rt.rt).contains("Loaded fact after pending reply."));
    viewport_has_no_overflow(&rt.rt, "loaded memory inspector");
}

#[test]
fn failure_state_shows_error_without_fabricated_memory_and_can_retry() {
    let _guard = lock_memory_inspector_test();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_error("memory store unavailable");
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        vec![fact("fact-retry", "Fact visible after retry.")],
        vec![episode("epi-retry", "Episode visible after retry.")],
    ));
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, Vec::new())],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    click_memory_trigger(&mut rt);
    rt.wait_until("memory snapshot failure", |state| {
        matches!(
            state.memory_status_for_current_scope(),
            LoadState::Failed(_)
        )
    });
    let error_text = find_by_key(&rt.rt, MEMORY_INSPECTOR_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(error_text.contains("Could not load memory"));
    assert!(error_text.contains("memory store unavailable"));
    assert!(has_key(&rt.rt, MEMORY_INSPECTOR_RETRY_KEY));
    let rendered = all_text(&rt.rt);
    assert!(!rendered.contains("Fact visible after retry."));
    assert!(!rendered.contains("Episode visible after retry."));
    assert!(!has_key(&rt.rt, &memory_fact_key("fact-retry")));
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_EMPTY_KEY));
    rt.click_key(MEMORY_INSPECTOR_RETRY_KEY);
    rt.wait_until("memory snapshot retry ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert_eq!(
        transport.calls(),
        vec![
            (Some("project-1".to_owned()), false),
            (Some("project-1".to_owned()), false)
        ]
    );
    assert!(has_key(&rt.rt, &memory_fact_key("fact-retry")));
    assert!(all_text(&rt.rt).contains("Fact visible after retry."));
    assert!(all_text(&rt.rt).contains("Episode visible after retry."));
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_ERROR_KEY));
}

#[test]
fn missing_cited_record_reports_missing_and_present_record_highlights() {
    let _guard = lock_memory_inspector_test();
    let missing = "fact-missing";
    let present = "fact-present";
    let transport = Arc::new(MemoryTransport::default());
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        vec![fact(present, "Present cited fact.")],
        vec![episode("epi-present", "Present episode.")],
    ));
    let citations = vec![
        citation(missing, MemoryBucket::SavedMemory, "Missing cited summary."),
        citation(
            present,
            MemoryBucket::GeneralMemory,
            "Present cited summary.",
        ),
    ];
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, citations)],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let missing_pill = turn_citation_pill_key(THREAD_A, TURN_A, 0);
    assert!(has_key(&rt.rt, &missing_pill));
    rt.click_key(&missing_pill);
    rt.wait_until("missing cited record snapshot ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert_eq!(
        rt.rt
            .state
            .memory_inspector
            .highlighted_memory_id
            .as_deref(),
        Some(missing)
    );
    assert_eq!(
        rt.rt.state.memory_inspector.inspected_turn_id.as_deref(),
        Some(TURN_A)
    );
    let missing_text = find_by_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY)
        .text
        .unwrap_or_default();
    assert!(missing_text.contains(missing), "{missing_text}");
    assert!(!has_key(&rt.rt, &memory_fact_key(missing)));
    let present_card = find_by_key(&rt.rt, &memory_fact_key(present));
    assert!(
        present_card
            .description
            .as_deref()
            .is_some_and(|text| text.contains("not highlighted")),
        "{present_card:?}"
    );

    let present_pill = turn_citation_pill_key(THREAD_A, TURN_A, 1);
    rt.click_key(&present_pill);
    assert_eq!(
        rt.rt
            .state
            .memory_inspector
            .highlighted_memory_id
            .as_deref(),
        Some(present)
    );
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY));
    let present_card = find_by_key(&rt.rt, &memory_fact_key(present));
    assert!(
        present_card
            .description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited memory")),
        "{present_card:?}"
    );
    assert!(has_key(
        &rt.rt,
        &format!("{}-cited", memory_fact_key(present))
    ));
    assert_eq!(
        transport.calls(),
        vec![(Some("project-1".to_owned()), false)]
    );
}

#[test]
fn delayed_global_reply_is_discarded_after_project_switch() {
    let _guard = lock_memory_inspector_test();
    let gate = Gate::new();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_gated(
        gate.clone(),
        Ok(memory_snapshot(
            None,
            default_profile(),
            vec![fact("fact-global", "Global fact must be discarded.")],
            Vec::new(),
        )),
    );
    transport.push_ok(memory_snapshot(
        Some("project-2"),
        default_profile(),
        vec![fact("fact-project", "Project fact is current.")],
        Vec::new(),
    ));
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, Vec::new())],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![
            project("project-1", "Anvil"),
            project("project-2", "Recall"),
        ],
        None,
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    click_memory_trigger(&mut rt);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "global request must start before switching projects"
    );
    assert_eq!(transport.calls(), vec![(None, false)]);
    rt.pump();
    assert_eq!(
        rt.rt.state.memory_status_for_current_scope(),
        LoadState::Loading
    );
    rt.rt.update(|state, _tx| {
        assert!(state.select_project(Some("project-2".to_owned())));
    });
    rt.pump();
    rt.settle();
    rt.wait_until("project snapshot ready after switch", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert_eq!(
        transport.calls(),
        vec![(None, false), (Some("project-2".to_owned()), false)]
    );
    assert_eq!(
        rt.rt.state.memory_inspector.loaded_scope_key.as_deref(),
        Some("project:project-2")
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Project Recall")
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SAVED_COUNT_KEY)
            .text
            .as_deref(),
        Some("Saved facts: 1")
    );
    assert!(all_text(&rt.rt).contains("Project fact is current."));
    assert!(!all_text(&rt.rt).contains("Global fact must be discarded."));
    assert!(has_key(&rt.rt, &memory_fact_key("fact-project")));
    assert!(!has_key(&rt.rt, &memory_fact_key("fact-global")));

    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rt.rt.state.pending_memory_snapshots.is_empty() {
        rt.pump();
        assert!(
            Instant::now() < deadline,
            "delayed global reply did not settle"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    assert_eq!(
        rt.rt.state.memory_inspector.loaded_scope_key.as_deref(),
        Some("project:project-2")
    );
    let snapshot = rt
        .rt
        .state
        .memory_snapshot_for_current_scope()
        .expect("project snapshot remains current");
    assert_eq!(snapshot.facts.len(), 1);
    assert_eq!(snapshot.facts[0].id, "fact-project");
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SAVED_COUNT_KEY)
            .text
            .as_deref(),
        Some("Saved facts: 1")
    );
    assert!(all_text(&rt.rt).contains("Project fact is current."));
    assert!(!all_text(&rt.rt).contains("Global fact must be discarded."));
    assert!(!has_key(&rt.rt, &memory_fact_key("fact-global")));
}

#[test]
fn explicit_refresh_waits_for_extraction_and_newer_generation_wins() {
    let _guard = lock_memory_inspector_test();
    let gate = Gate::new();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        vec![fact("fact-initial", "Initial fact.")],
        Vec::new(),
    ));
    transport.push_gated(
        gate.clone(),
        Ok(memory_snapshot(
            Some("project-1"),
            default_profile(),
            vec![fact("fact-stale", "Stale refresh fact.")],
            Vec::new(),
        )),
    );
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        vec![fact("fact-latest", "Latest refresh fact.")],
        Vec::new(),
    ));
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, Vec::new())],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    click_memory_trigger(&mut rt);
    rt.wait_until("initial memory ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    rt.click_key(MEMORY_INSPECTOR_REFRESH_KEY);
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "refresh request must start"
    );
    rt.pump();
    rt.settle();
    assert_eq!(
        transport.calls(),
        vec![
            (Some("project-1".to_owned()), false),
            (Some("project-1".to_owned()), true)
        ]
    );
    assert_eq!(
        rt.rt.state.memory_status_for_current_scope(),
        LoadState::Loading
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_LOADING_KEY)
            .text
            .as_deref(),
        Some("Refreshing memory…")
    );
    assert!(all_text(&rt.rt).contains("Initial fact."));

    rt.click_key(MEMORY_INSPECTOR_REFRESH_KEY);
    rt.wait_until("newer refresh ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .and_then(|snapshot| snapshot.facts.first())
                .is_some_and(|fact| fact.id == "fact-latest")
    });
    assert_eq!(
        transport.calls(),
        vec![
            (Some("project-1".to_owned()), false),
            (Some("project-1".to_owned()), true),
            (Some("project-1".to_owned()), true)
        ]
    );
    gate.release();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !rt.rt.state.pending_memory_snapshots.is_empty() {
        rt.pump();
        assert!(Instant::now() < deadline, "stale refresh did not settle");
        std::thread::sleep(Duration::from_millis(2));
    }
    rt.settle();
    let snapshot = rt
        .rt
        .state
        .memory_snapshot_for_current_scope()
        .expect("latest snapshot remains current");
    assert_eq!(snapshot.facts.len(), 1);
    assert_eq!(snapshot.facts[0].id, "fact-latest");
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Latest refresh fact."));
    assert!(!rendered.contains("Stale refresh fact."));
    assert!(!has_key(&rt.rt, &memory_fact_key("fact-stale")));
    assert!(has_key(&rt.rt, &memory_fact_key("fact-latest")));
}

#[test]
fn saved_turn_without_memory_citations_renders_no_pills_or_memory_label() {
    let _guard = lock_memory_inspector_test();
    let transport = Arc::new(MemoryTransport::default());
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, Vec::new())],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert!(!has_key(
        &rt.rt,
        &turn_citations_group_key(THREAD_A, TURN_A)
    ));
    for index in 0..4 {
        assert!(!has_key(
            &rt.rt,
            &turn_citation_pill_key(THREAD_A, TURN_A, index)
        ));
    }
    let rendered = all_text(&rt.rt);
    assert!(!rendered.contains("Memory applied:"));
    assert!(has_key(&rt.rt, MEMORY_INSPECTOR_TRIGGER_KEY));
    assert_eq!(transport.calls().len(), 0);
    assert_eq!(transport.other_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "saved turn without memory citations");
}

#[test]
fn live_turn_citations_open_and_render_in_inspector_before_snapshot_hydration() {
    let _guard = lock_memory_inspector_test();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        vec![fact("fact-live", "Live cited fact.")],
        Vec::new(),
    ));
    let snapshot = snapshot_with_turns(THREAD_A, Some("project-1"), Vec::new());
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let live_turn_id = "turn-live-memory";
    let live_citation = citation(
        "fact-live",
        MemoryBucket::SavedMemory,
        "Live turn citation summary.",
    );
    state
        .turn_state
        .accept_turn(THREAD_A, "Live prompt", MODEL_ID);
    assert!(state.turn_state.apply_event(
        THREAD_A,
        1,
        &TurnEvent::MemoryApplied(MemoryAppliedEvent {
            envelope: TurnEnvelope {
                thread_id: THREAD_A.to_owned(),
                turn_id: live_turn_id.to_owned(),
            },
            citations: vec![live_citation.clone()],
        }),
    ));
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let pill = turn_citation_pill_key(THREAD_A, live_turn_id, 0);
    assert!(has_key(&rt.rt, &pill), "live memory pill must render");

    // Opening the inspector normally must resolve the live turn as the latest rendered turn.
    click_memory_trigger(&mut rt);
    rt.wait_until("live memory snapshot ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert!(rt.rt.state.memory_inspector.open);
    assert_eq!(rt.rt.state.memory_inspector.inspected_turn_id, None);
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_TURN_EMPTY_KEY));
    let rendered = all_text(&rt.rt);
    assert!(
        rendered.contains("Live turn citation summary."),
        "inspector default latest turn must show live citations:\n{rendered}"
    );
    assert_eq!(
        find_by_key(&rt.rt, "memory-turn-heading").text.as_deref(),
        Some("Applied on latest turn")
    );
    rt.click_key(MEMORY_INSPECTOR_CLOSE_KEY);
    assert!(!rt.rt.state.memory_inspector.open);

    rt.click_key(&pill);
    assert!(rt.rt.state.memory_inspector.open);
    rt.wait_until("live citation selected", |state| {
        state.memory_inspector.inspected_turn_id.as_deref() == Some(live_turn_id)
    });
    assert_eq!(
        find_by_key(
            &rt.rt,
            &format!("memory-turn-citation-{live_turn_id}-0-summary")
        )
        .text
        .as_deref(),
        Some(live_citation.summary.as_str()),
        "inspector must show the live turn's applied citation"
    );
    assert!(
        !has_key(&rt.rt, MEMORY_INSPECTOR_TURN_EMPTY_KEY),
        "inspector must not claim no memory was applied while the live turn has citations"
    );
    let fact_card = find_by_key(&rt.rt, &memory_fact_key("fact-live"));
    assert!(
        fact_card
            .description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited memory")),
        "{fact_card:?}"
    );
    assert_eq!(
        transport.calls(),
        vec![(Some("project-1".to_owned()), false)]
    );
}

#[test]
fn focus_returns_to_citation_or_topbar_trigger_when_drawer_closes() {
    let _guard = lock_memory_inspector_test();
    let transport = Arc::new(MemoryTransport::default());
    transport.push_ok(memory_snapshot(
        Some("project-1"),
        default_profile(),
        vec![
            fact("fact-one", "First cited fact."),
            fact("fact-two", "Second cited fact."),
        ],
        vec![episode("epi-one", "Cited episode summary.")],
    ));
    let citations = vec![
        citation(
            "fact-one",
            MemoryBucket::SavedMemory,
            "First cited summary.",
        ),
        citation(
            "epi-one",
            MemoryBucket::PastConversation,
            "Episode cited summary.",
        ),
        citation(
            "profile:tone",
            MemoryBucket::CustomInstructions,
            "Profile instructions applied.",
        ),
    ];
    let snapshot = snapshot_with_turns(
        THREAD_A,
        Some("project-1"),
        vec![turn_record(THREAD_A, TURN_A, citations)],
    );
    let (state, clock) = base_state(
        transport.clone(),
        vec![project("project-1", "Anvil")],
        Some("project-1"),
        Some(snapshot),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let turn_scope = format!("timeline-turn-{TURN_A}");
    let pill_zero = turn_citation_pill_key(THREAD_A, TURN_A, 0);
    rt.focus_in(&turn_scope, &pill_zero);
    let focused = focused_element(&rt.rt).expect("citation pill focused");
    assert_eq!(focused.key.as_deref(), Some(pill_zero.as_str()));
    rt.press_key(Key::Enter);
    rt.wait_until("snapshot ready after pill click", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert!(rt.rt.state.memory_inspector.open);
    assert!(has_key(&rt.rt, MEMORY_INSPECTOR_PANEL_KEY));
    let fact_one = find_by_key(&rt.rt, &memory_fact_key("fact-one"));
    assert!(
        fact_one
            .description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited memory"))
    );
    rt.focus_in(MEMORY_INSPECTOR_PANEL_KEY, MEMORY_INSPECTOR_CLOSE_KEY);
    let focused = focused_element(&rt.rt).expect("close button focused");
    assert_eq!(focused.key.as_deref(), Some(MEMORY_INSPECTOR_CLOSE_KEY));
    rt.press_key(Key::Enter);
    assert!(!rt.rt.state.memory_inspector.open);
    assert!(rt.rt.state.memory_inspector.highlighted_memory_id.is_none());
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_PANEL_KEY));
    let restored = focused_element(&rt.rt).expect("focus restored to citation pill");
    assert_eq!(restored.key.as_deref(), Some(pill_zero.as_str()));
    let turn_path = find_by_key(&rt.rt, &turn_scope).path;
    assert!(
        restored.path.starts_with(&format!("{turn_path}/")),
        "focus returned inside the triggering turn: {} vs {turn_path}",
        restored.path
    );

    // Escape also closes the drawer and restores focus to the pill.
    rt.focus_in(&turn_scope, &pill_zero);
    rt.press_key(Key::Enter);
    assert!(rt.rt.state.memory_inspector.open);
    rt.focus_in(MEMORY_INSPECTOR_PANEL_KEY, MEMORY_INSPECTOR_CLOSE_KEY);
    rt.press_key(Key::Escape);
    assert!(!rt.rt.state.memory_inspector.open);
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_PANEL_KEY));
    let restored = focused_element(&rt.rt).expect("focus restored after Escape");
    assert_eq!(restored.key.as_deref(), Some(pill_zero.as_str()));

    // Opening from the topbar trigger restores focus to that trigger on close.
    rt.focus_in("topbar", MEMORY_INSPECTOR_TRIGGER_KEY);
    rt.press_key(Key::Enter);
    assert!(rt.rt.state.memory_inspector.open);
    assert!(has_key(&rt.rt, MEMORY_INSPECTOR_PANEL_KEY));
    rt.focus_in(MEMORY_INSPECTOR_PANEL_KEY, MEMORY_INSPECTOR_CLOSE_KEY);
    rt.press_key(Key::Enter);
    assert!(!rt.rt.state.memory_inspector.open);
    let restored = focused_element(&rt.rt).expect("focus restored to topbar trigger");
    assert_eq!(restored.key.as_deref(), Some(MEMORY_INSPECTOR_TRIGGER_KEY));
    assert_eq!(
        transport.calls(),
        vec![(Some("project-1".to_owned()), false)]
    );
    viewport_has_no_overflow(&rt.rt, "memory inspector focus flow");
}

#[test]
fn memory_scene_is_registered_deterministic_isolated_and_renders_all_inspector_cases() {
    let _guard = lock_memory_inspector_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "memory"),
        "memory scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "memory"),
        "memory scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(MemoryTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::memory(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.selected_project_id.as_deref(), Some("project-1"));
        assert!(state.memory_inspector.open);
        assert_eq!(state.memory_status_for_current_scope(), LoadState::Ready);
        assert!(state.memory_snapshot_for_current_scope().is_some());
        assert_eq!(
            state.memory_inspector.highlighted_memory_id.as_deref(),
            Some("fact-editor")
        );
        assert_eq!(
            state.memory_inspector.inspected_turn_id.as_deref(),
            Some("turn-memory-cited")
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.calls().len(),
            0,
            "memory scene must make zero memory requests"
        );
        assert_eq!(
            transport.other_calls(),
            0,
            "memory scene must make zero other network requests"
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
    viewport_has_no_overflow(&rt.rt, "memory scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in memory scene: {:?}",
        rt.rt.duplicate_keys()
    );
    let expected_keys = vec![
        MEMORY_INSPECTOR_PANEL_KEY.to_owned(),
        MEMORY_INSPECTOR_CLOSE_KEY.to_owned(),
        MEMORY_INSPECTOR_REFRESH_KEY.to_owned(),
        MEMORY_INSPECTOR_SCOPE_KEY.to_owned(),
        MEMORY_INSPECTOR_SAVED_COUNT_KEY.to_owned(),
        MEMORY_INSPECTOR_PROFILE_KEY.to_owned(),
        MEMORY_INSPECTOR_FACTS_KEY.to_owned(),
        MEMORY_INSPECTOR_EPISODES_KEY.to_owned(),
        MEMORY_INSPECTOR_TURN_KEY.to_owned(),
        memory_fact_key("fact-editor"),
        memory_fact_key("fact-units"),
        memory_fact_key("fact-old-editor"),
        anvil_desktop::views::memory::memory_episode_key("epi_sources"),
        turn_citations_group_key("thread-memory-inspector", "turn-memory-cited"),
        turn_citation_pill_key("thread-memory-inspector", "turn-memory-cited", 0),
        turn_citation_pill_key("thread-memory-inspector", "turn-memory-cited", 1),
        turn_citation_pill_key("thread-memory-inspector", "turn-memory-cited", 2),
        turn_citation_pill_key("thread-memory-inspector", "turn-memory-cited", 3),
    ];
    for key in &expected_keys {
        assert!(has_key(&rt.rt, key), "memory scene missing key {key}");
        assert!(keys.contains(key), "key list missing {key}");
    }
    assert!(!has_key(
        &rt.rt,
        &turn_citations_group_key("thread-memory-inspector", "turn-memory-uncited")
    ));
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SAVED_COUNT_KEY)
            .text
            .as_deref(),
        Some("Saved facts: 2")
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_SCOPE_KEY)
            .text
            .as_deref(),
        Some("Scope: Project Anvil")
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_TRIGGER_KEY)
            .label
            .as_deref(),
        Some("Open memory inspector: 2 saved facts")
    );
    assert_eq!(
        find_by_key(&rt.rt, "memory-inspector-trigger-label")
            .text
            .as_deref(),
        Some("Memory · 2")
    );
    let editor_card = find_by_key(&rt.rt, &memory_fact_key("fact-editor"));
    assert!(
        editor_card
            .description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited memory")),
        "{editor_card:?}"
    );
    let units_card = find_by_key(&rt.rt, &memory_fact_key("fact-units"));
    assert!(
        units_card
            .description
            .as_deref()
            .is_some_and(|text| text.contains("not highlighted")),
        "{units_card:?}"
    );
    let joined = texts.join("\n");
    for expected in [
        "Memory inspector",
        "Scope: Project Anvil",
        "Saved facts: 2",
        "3 facts · 1 episodic summaries",
        "Custom instructions: Lead with code and keep answers concise.",
        "Expertise: rust (expert), typescript (intermediate)",
        "Style: terse · direct · code-first · units metric",
        "Primary code editor is Zed.",
        "Prefers metric units for distances.",
        "Primary code editor was VS Code.",
        "Earlier session compared citation drawers and source highlights.",
        "Applied on latest turn",
        "Memory applied:",
        "Saved",
        "Memory",
        "Past chat",
        "Profile",
        "Cited",
        "Superseded",
        "Earlier answer without any applied memory citations.",
    ] {
        assert!(
            joined.contains(expected),
            "memory scene missing {expected:?}:\n{joined}"
        );
    }
    let uncited_turn = find_by_key(&rt.rt, "timeline-turn-turn-memory-uncited");
    assert!(uncited_turn.rect[2] > 0.0);
    let (_, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    let (dark_rt, _, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark memory scene");
    let dark_keys = dark_rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    assert_eq!(dark_keys, keys);

    // Compact viewport keeps the drawer and all four turn pills bounded and warning-free.
    let transport = Arc::new(MemoryTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect compact scene runtime");
    let mut compact_state = AppState::with_runtime(runtime);
    scenes::memory(&mut compact_state);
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
    assert_eq!(transport.calls().len(), 0);
    assert!(
        compact_rt.overflow_warnings().is_empty(),
        "compact memory scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    for key in [
        MEMORY_INSPECTOR_PANEL_KEY,
        MEMORY_INSPECTOR_CLOSE_KEY,
        MEMORY_INSPECTOR_SCOPE_KEY,
        MEMORY_INSPECTOR_SAVED_COUNT_KEY,
        MEMORY_INSPECTOR_FACTS_KEY,
    ] {
        let element = find_by_key(&compact_rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay visible with non-zero rect: {:?}",
            element.rect
        );
    }
    for index in 0..4 {
        let key = turn_citation_pill_key("thread-memory-inspector", "turn-memory-cited", index);
        let pill = find_by_key(&compact_rt, &key);
        assert!(
            pill.rect[2] > 0.0 && pill.rect[3] > 0.0,
            "compact pill {key} must be visible: {:?}",
            pill.rect
        );
    }
}
