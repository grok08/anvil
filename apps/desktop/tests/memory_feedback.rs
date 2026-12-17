mod support;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateMemoryFeedbackRequest, MemoryInspectorSnapshot, NullableField, ThreadSnapshot,
    ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{
    ItemDisplayRole, MemoryAppliedEvent, TurnEnvelope, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::memory::{
    Conciseness, EpisodicSummaryMeta, ExpertiseLevel, FactBucket, MemoryBucket, MemoryCitation,
    MemoryFeedback, MemoryFeedbackVerdict, Project, StylePreferences, TemporalFact,
    ThreadMemoryMode, UnitSystem, UserProfile,
};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, FeedbackTarget, LoadState, SceneMode, app,
    app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::views::memory::{
    MEMORY_EPISODE_ERROR_KEY, MEMORY_INSPECTOR_CLOSE_KEY, MEMORY_INSPECTOR_EPISODES_KEY,
    MEMORY_INSPECTOR_FACTS_KEY, MEMORY_INSPECTOR_MISSING_KEY, MEMORY_INSPECTOR_PANEL_KEY,
    MEMORY_INSPECTOR_PROFILE_KEY, MEMORY_INSPECTOR_REFRESH_KEY, MEMORY_INSPECTOR_SAVED_COUNT_KEY,
    MEMORY_INSPECTOR_SCOPE_KEY, MEMORY_INSPECTOR_TURN_KEY, episode_delete_cancel_key,
    episode_delete_confirm_key, episode_delete_key, episode_delete_panel_key,
    episode_delete_pending_key, feedback_error_key, feedback_group_key, feedback_note_key,
    feedback_pending_key, feedback_saved_key, feedback_submit_key, feedback_turn_context_key,
    feedback_verdict_key, memory_episode_key, memory_fact_key, turn_citation_pill_key,
    turn_citations_group_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::MEMORY_INSPECTOR_TRIGGER_KEY;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const PROJECT_A: &str = "project-1";
const PROJECT_B: &str = "project-2";
const THREAD_ID: &str = "thread-feedback";
const TURN_ID: &str = "turn-feedback-cited";

fn lock_memory_feedback_test() -> MutexGuard<'static, ()> {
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

fn profile(instructions: &str) -> UserProfile {
    UserProfile {
        user_id: "local".to_owned(),
        custom_instructions: instructions.to_owned(),
        expertise_map: BTreeMap::from([("rust".to_owned(), ExpertiseLevel::Expert)]),
        style_preferences: StylePreferences {
            conciseness: Conciseness::Terse,
            code_first: true,
            tone: "direct".to_owned(),
            units: UnitSystem::Metric,
        },
        updated_at: "2026-12-16T09:00:00.000Z".to_owned(),
    }
}

fn fact(id: &str, project_id: Option<&str>, statement: &str) -> TemporalFact {
    TemporalFact {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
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

fn episode(id: &str, project_id: Option<&str>, summary: &str) -> EpisodicSummaryMeta {
    EpisodicSummaryMeta {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        thread_id: THREAD_ID.to_owned(),
        topic_tags: vec!["memory".to_owned()],
        summary: summary.to_owned(),
        created_at: "2026-12-15T12:00:00.000Z".to_owned(),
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

fn correction(
    id: &str,
    memory_id: &str,
    turn_id: Option<&str>,
    verdict: MemoryFeedbackVerdict,
    note: Option<&str>,
) -> MemoryFeedback {
    MemoryFeedback {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        memory_id: memory_id.to_owned(),
        turn_id: turn_id.map(str::to_owned),
        verdict,
        note: note.map(str::to_owned),
        created_at: "2026-12-17T10:00:00.000Z".to_owned(),
    }
}

fn memory_snapshot(
    project_id: Option<&str>,
    profile: UserProfile,
    facts: Vec<TemporalFact>,
    episodes: Vec<EpisodicSummaryMeta>,
    feedback: Vec<MemoryFeedback>,
) -> MemoryInspectorSnapshot {
    MemoryInspectorSnapshot {
        project_id: project_id.map(str::to_owned),
        profile,
        facts,
        episodes,
        feedback,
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

fn thread_summary(id: &str, project_id: Option<&str>) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        title: "Memory feedback conversation".to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: Some(TURN_ID.to_owned()),
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn turn_record(thread_id: &str, turn_id: &str, citations: Vec<MemoryCitation>) -> TurnRecord {
    let prompt = "Which memories were applied?";
    let answer = "The answer cites applied memory and stays readable after deletion.";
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

fn thread_snapshot(
    thread_id: &str,
    project_id: Option<&str>,
    citations: Vec<MemoryCitation>,
) -> ThreadSnapshot {
    let turn = turn_record(thread_id, TURN_ID, citations);
    ThreadSnapshot {
        thread: thread_summary(thread_id, project_id),
        turns: vec![turn],
        active_path_turn_ids: vec![TURN_ID.to_owned()],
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

    fn gated_err(gate: Arc<Gate>, reason: &'static str) -> Self {
        Self {
            gate: Some(gate),
            result: Err(reason),
        }
    }
}

#[derive(Default)]
struct FeedbackTransportState {
    snapshot_steps: VecDeque<Scripted<MemoryInspectorSnapshot>>,
    snapshot_calls: Vec<(Option<String>, bool)>,
    delete_steps: VecDeque<Scripted<()>>,
    delete_calls: Vec<String>,
    feedback_steps: VecDeque<Scripted<MemoryFeedback>>,
    feedback_calls: Vec<CreateMemoryFeedbackRequest>,
    other_calls: usize,
}

#[derive(Clone, Default)]
struct FeedbackTransport {
    state: Arc<Mutex<FeedbackTransportState>>,
}

impl std::fmt::Debug for FeedbackTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FeedbackTransport")
            .field("snapshot_calls", &self.snapshot_calls().len())
            .field("delete_calls", &self.delete_calls().len())
            .field("feedback_calls", &self.feedback_calls().len())
            .finish()
    }
}

impl FeedbackTransport {
    fn push_snapshot(&self, snapshot: MemoryInspectorSnapshot) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_steps
            .push_back(Scripted::ok(snapshot));
    }

    fn push_delete_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_steps
            .push_back(Scripted::err(reason));
    }

    fn push_delete_gated_ok(&self, gate: Arc<Gate>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_steps
            .push_back(Scripted::gated_ok(gate, ()));
    }

    fn push_feedback_ok(&self, feedback: MemoryFeedback) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .feedback_steps
            .push_back(Scripted::ok(feedback));
    }

    fn push_feedback_gated_ok(&self, gate: Arc<Gate>, feedback: MemoryFeedback) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .feedback_steps
            .push_back(Scripted::gated_ok(gate, feedback));
    }

    fn push_feedback_gated_err(&self, gate: Arc<Gate>, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .feedback_steps
            .push_back(Scripted::gated_err(gate, reason));
    }

    fn snapshot_calls(&self) -> Vec<(Option<String>, bool)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }

    fn delete_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_calls
            .clone()
    }

    fn feedback_calls(&self) -> Vec<CreateMemoryFeedbackRequest> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .feedback_calls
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

impl Transport for FeedbackTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("health", "unexpected health call"))
    }

    fn catalog(&self) -> Result<anvil_client::protocol::api::ModelCatalog, ClientError> {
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
        Err(unsupported("snapshot", "unexpected thread snapshot call"))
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

    fn delete_episode(&self, episode_id: &str) -> Result<(), ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.delete_calls.push(episode_id.to_owned());
            state.delete_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported("deleteEpisode", "no scripted delete response"));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("deleteEpisode", reason))
    }

    fn submit_memory_feedback(
        &self,
        request: &CreateMemoryFeedbackRequest,
    ) -> Result<MemoryFeedback, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.feedback_calls.push(request.clone());
            state.feedback_steps.pop_front()
        };
        let Some(step) = step else {
            return Err(unsupported(
                "submitMemoryFeedback",
                "no scripted feedback response",
            ));
        };
        if let Some(gate) = step.gate {
            gate.wait_until_released();
        }
        step.result
            .map_err(|reason| unsupported("submitMemoryFeedback", reason))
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
                    "timed out waiting for {label}; status={:?} pending_snapshots={} pending_delete={} pending_feedback={} feedback_error={:?} episode_error={:?} pending_requests={}",
                    self.rt.state.memory_status_for_current_scope(),
                    self.rt.state.pending_memory_snapshots.len(),
                    self.rt.state.pending_episode_deletes.len(),
                    self.rt.state.pending_memory_feedback.len(),
                    self.rt.state.feedback_error(),
                    self.rt.state.episode_error(),
                    self.rt.state.pending_requests.len(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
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

    fn focus_in(&mut self, scope: &str, key: &str) {
        let scope = scope.to_owned();
        let key = key.to_owned();
        self.rt
            .update(move |_state, tx| tx.focus_in(scope, key, true));
        self.pump();
        self.settle();
    }

    fn edit_state(&mut self, edit: impl FnOnce(&mut AppState)) {
        self.rt.update(|state, _tx| edit(state));
        self.settle();
    }
}

fn base_state(
    transport: Arc<FeedbackTransport>,
    projects: Vec<Project>,
    selected_project_id: Option<&str>,
    thread: Option<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic memory feedback test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(projects);
    state.projects_status = LoadState::Ready;
    let threads = thread
        .iter()
        .map(|snapshot| snapshot.thread.clone())
        .collect::<Vec<_>>();
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_project_id = selected_project_id.map(str::to_owned);
    if let Some(snapshot) = thread {
        state.selected_thread_id = Some(snapshot.thread.id.clone());
        state.thread_selection_seq = 1;
        state.snapshot_status = LoadState::Ready;
        state.selected_snapshot = Some(snapshot);
    }
    state.startup_suppressed = true;
    (state, clock)
}

fn open_inspector(
    transport: &Arc<FeedbackTransport>,
    projects: Vec<Project>,
    selected_project_id: Option<&str>,
    snapshot: MemoryInspectorSnapshot,
    thread: Option<ThreadSnapshot>,
) -> TestRuntime {
    transport.push_snapshot(snapshot);
    let (state, clock) = base_state(Arc::clone(transport), projects, selected_project_id, thread);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    rt.activate_key(MEMORY_INSPECTOR_TRIGGER_KEY);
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

fn feedback_response_json(
    id: &str,
    memory_id: &str,
    turn_id: Option<&str>,
    verdict: &str,
    note: Option<&str>,
) -> String {
    let turn_json = turn_id
        .map(|value| format!("\"{value}\""))
        .unwrap_or_else(|| "null".to_owned());
    let note_json = note
        .map(|value| format!("\"{value}\""))
        .unwrap_or_else(|| "null".to_owned());
    format!(
        r#"{{"feedback":{{"id":"{id}","userId":"local","memoryId":"{memory_id}","turnId":{turn_json},"verdict":"{verdict}","note":{note_json},"createdAt":"2026-12-17T10:00:00.000Z"}}}}"#
    )
}

#[test]
fn client_episode_delete_and_feedback_routes_exact_payloads_and_validation() {
    let _guard = lock_memory_feedback_test();
    let server = TestServer::start(vec![
        CannedResponse::json(200, r#"{"deleted":true}"#),
        CannedResponse::json(
            201,
            feedback_response_json(
                "mfb-1",
                "fact/editor",
                Some("turn-1"),
                "helpful",
                Some("Useful"),
            ),
        ),
        CannedResponse::json(
            201,
            feedback_response_json("mfb-2", "fact-units", None, "unhelpful", None),
        ),
        CannedResponse::json(
            201,
            feedback_response_json("mfb-3", "fact-units", None, "wrong", None),
        ),
        CannedResponse::json(
            201,
            feedback_response_json(
                "mfb-4",
                "fact-units",
                Some("turn-1"),
                "creepy",
                Some("okay"),
            ),
        ),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");

    client
        .delete_episode("epi/sources 1")
        .expect("delete episode response");

    let first = client
        .submit_memory_feedback(&CreateMemoryFeedbackRequest {
            memory_id: "fact/editor".to_owned(),
            turn_id: NullableField::Value("turn-1".to_owned()),
            verdict: MemoryFeedbackVerdict::Helpful,
            note: NullableField::Value("  Useful  ".to_owned()),
        })
        .expect("helpful feedback response");
    assert_eq!(first.id, "mfb-1");
    assert_eq!(first.memory_id, "fact/editor");
    assert_eq!(first.turn_id.as_deref(), Some("turn-1"));
    assert_eq!(first.verdict, MemoryFeedbackVerdict::Helpful);
    assert_eq!(first.note.as_deref(), Some("Useful"));

    let second = client
        .submit_memory_feedback(&CreateMemoryFeedbackRequest {
            memory_id: "fact-units".to_owned(),
            turn_id: NullableField::Null,
            verdict: MemoryFeedbackVerdict::Unhelpful,
            note: NullableField::Value("   ".to_owned()),
        })
        .expect("unhelpful feedback response");
    assert_eq!(second.turn_id, None);
    assert_eq!(second.note, None);

    let third = client
        .submit_memory_feedback(&CreateMemoryFeedbackRequest {
            memory_id: "fact-units".to_owned(),
            turn_id: NullableField::Omitted,
            verdict: MemoryFeedbackVerdict::Wrong,
            note: NullableField::Omitted,
        })
        .expect("wrong feedback response");
    assert_eq!(third.verdict, MemoryFeedbackVerdict::Wrong);

    let fourth = client
        .submit_memory_feedback(&CreateMemoryFeedbackRequest {
            memory_id: "fact-units".to_owned(),
            turn_id: NullableField::Value("turn-1".to_owned()),
            verdict: MemoryFeedbackVerdict::Creepy,
            note: NullableField::Value("  okay  ".to_owned()),
        })
        .expect("creepy feedback response");
    assert_eq!(fourth.verdict, MemoryFeedbackVerdict::Creepy);
    assert_eq!(fourth.note.as_deref(), Some("okay"));

    expect_invalid(client.delete_episode("").unwrap_err(), "episodeId");
    expect_invalid(client.delete_episode("   ").unwrap_err(), "episodeId");
    expect_invalid(
        client
            .submit_memory_feedback(&CreateMemoryFeedbackRequest {
                memory_id: " ".to_owned(),
                turn_id: NullableField::Null,
                verdict: MemoryFeedbackVerdict::Helpful,
                note: NullableField::Null,
            })
            .unwrap_err(),
        "memoryId",
    );
    expect_invalid(
        client
            .submit_memory_feedback(&CreateMemoryFeedbackRequest {
                memory_id: "fact-editor".to_owned(),
                turn_id: NullableField::Value("   ".to_owned()),
                verdict: MemoryFeedbackVerdict::Helpful,
                note: NullableField::Null,
            })
            .unwrap_err(),
        "turnId",
    );
    expect_invalid(
        client
            .submit_memory_feedback(&CreateMemoryFeedbackRequest {
                memory_id: "fact-editor".to_owned(),
                turn_id: NullableField::Null,
                verdict: MemoryFeedbackVerdict::Helpful,
                note: NullableField::Value("x".repeat(501)),
            })
            .unwrap_err(),
        "note",
    );

    let requests = server.requests();
    assert_eq!(requests.len(), 5, "{requests:?}");
    assert_eq!(requests[0].method, "DELETE");
    assert_eq!(requests[0].target, "/api/memory/episodes/epi%2Fsources%201");
    assert!(requests[0].body.is_empty());

    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/memory/feedback");
    assert_eq!(
        requests[1].body_text(),
        r#"{"memoryId":"fact/editor","turnId":"turn-1","verdict":"helpful","note":"Useful"}"#
    );
    assert_eq!(
        requests[2].body_text(),
        r#"{"memoryId":"fact-units","turnId":null,"verdict":"unhelpful","note":null}"#
    );
    assert_eq!(
        requests[3].body_text(),
        r#"{"memoryId":"fact-units","verdict":"wrong"}"#
    );
    assert_eq!(
        requests[4].body_text(),
        r#"{"memoryId":"fact-units","turnId":"turn-1","verdict":"creepy","note":"okay"}"#
    );
}

#[test]
fn feedback_verdicts_missing_turn_validation_and_historic_citations() {
    let _guard = lock_memory_feedback_test();
    let transport = Arc::new(FeedbackTransport::default());
    let citations = vec![
        citation(
            "fact-editor",
            MemoryBucket::SavedMemory,
            "Primary code editor is Zed.",
        ),
        citation(
            "epi_removed",
            MemoryBucket::PastConversation,
            "Deleted episode citation.",
        ),
        citation(
            "fact-units",
            MemoryBucket::GeneralMemory,
            "Prefers metric units for distances.",
        ),
        citation(
            "profile:tone",
            MemoryBucket::CustomInstructions,
            "Lead with code and keep answers concise.",
        ),
    ];
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        vec![
            fact(
                "fact-editor",
                Some(PROJECT_A),
                "Primary code editor is Zed.",
            ),
            fact("fact-units", None, "Prefers metric units for distances."),
        ],
        vec![episode("epi_keep", Some(PROJECT_A), "Kept episode.")],
        Vec::new(),
    );
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial.clone(),
        Some(thread_snapshot(
            THREAD_ID,
            Some(PROJECT_A),
            citations.clone(),
        )),
    );
    let pill_for_episode = turn_citation_pill_key(THREAD_ID, TURN_ID, 1);
    assert!(has_key(&rt.rt, &pill_for_episode));
    assert!(
        all_text(&rt.rt)
            .contains("The answer cites applied memory and stays readable after deletion.")
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &feedback_turn_context_key(Some(TURN_ID), "fact-editor")
        )
        .text
        .as_deref(),
        Some("Turn context: turn-feedback-cited (sent with feedback)")
    );

    // Helper to submit one verdict from the rendered controls and reload the scripted snapshot.
    let submit_verdict = |rt: &mut TestRuntime,
                          memory_id: &str,
                          verdict: MemoryFeedbackVerdict,
                          note: Option<&str>| {
        rt.activate_key(&feedback_verdict_key(Some(TURN_ID), memory_id, verdict));
        if let Some(note) = note {
            rt.edit_state(|state| {
                state.memory_manage.feedback_note.replace_text(note);
            });
        }
        rt.activate_key(&feedback_submit_key(Some(TURN_ID), memory_id));
        rt.wait_until("feedback saved and scope reloaded", |state| {
            state.pending_memory_feedback.is_empty()
                && state.pending_memory_snapshots.is_empty()
                && state.memory_status_for_current_scope() == LoadState::Ready
        });
    };

    // 1. Helpful with no note: note serializes as explicit null.
    let helpful = correction(
        "fb-helpful",
        "fact-editor",
        Some(TURN_ID),
        MemoryFeedbackVerdict::Helpful,
        None,
    );
    transport.push_feedback_ok(helpful.clone());
    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        initial.facts.clone(),
        initial.episodes.clone(),
        vec![helpful.clone()],
    ));
    submit_verdict(&mut rt, "fact-editor", MemoryFeedbackVerdict::Helpful, None);
    assert_eq!(
        transport.feedback_calls()[0],
        CreateMemoryFeedbackRequest {
            memory_id: "fact-editor".to_owned(),
            turn_id: NullableField::Value(TURN_ID.to_owned()),
            verdict: MemoryFeedbackVerdict::Helpful,
            note: NullableField::Null,
        }
    );
    assert_eq!(
        find_by_key(&rt.rt, &feedback_saved_key(Some(TURN_ID), "fact-editor"))
            .text
            .as_deref(),
        Some("Saved feedback: Helpful")
    );
    assert!(!has_key(
        &rt.rt,
        &feedback_note_key(Some(TURN_ID), "fact-editor")
    ));

    // 2. Unhelpful with a padded note: note is trimmed before dispatch.
    let unhelpful = correction(
        "fb-unhelpful",
        "fact-editor",
        Some(TURN_ID),
        MemoryFeedbackVerdict::Unhelpful,
        Some("Too generic"),
    );
    transport.push_feedback_ok(unhelpful.clone());
    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        initial.facts.clone(),
        initial.episodes.clone(),
        vec![unhelpful.clone(), helpful.clone()],
    ));
    submit_verdict(
        &mut rt,
        "fact-editor",
        MemoryFeedbackVerdict::Unhelpful,
        Some("  Too generic  "),
    );
    assert_eq!(
        transport.feedback_calls()[1],
        CreateMemoryFeedbackRequest {
            memory_id: "fact-editor".to_owned(),
            turn_id: NullableField::Value(TURN_ID.to_owned()),
            verdict: MemoryFeedbackVerdict::Unhelpful,
            note: NullableField::Value("Too generic".to_owned()),
        }
    );
    assert_eq!(
        find_by_key(&rt.rt, &feedback_saved_key(Some(TURN_ID), "fact-editor"))
            .text
            .as_deref(),
        Some("Saved feedback: Unhelpful")
    );

    // 3. Wrong on a missing cited episode: original memory ID stays targetable, notice remains.
    rt.edit_state(|state| {
        state.memory_inspector.highlighted_memory_id = Some("epi_removed".to_owned());
    });
    assert!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY)
            .text
            .as_deref()
            .is_some_and(
                |text| text.contains("Cited memory \"epi_removed\" is not present in this scope.")
            )
    );
    let wrong = correction(
        "fb-wrong",
        "epi_removed",
        Some(TURN_ID),
        MemoryFeedbackVerdict::Wrong,
        None,
    );
    transport.push_feedback_ok(wrong.clone());
    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        initial.facts.clone(),
        initial.episodes.clone(),
        vec![wrong.clone(), unhelpful.clone(), helpful.clone()],
    ));
    submit_verdict(
        &mut rt,
        "epi_removed",
        MemoryFeedbackVerdict::Wrong,
        Some("   "),
    );
    assert_eq!(
        transport.feedback_calls()[2],
        CreateMemoryFeedbackRequest {
            memory_id: "epi_removed".to_owned(),
            turn_id: NullableField::Value(TURN_ID.to_owned()),
            verdict: MemoryFeedbackVerdict::Wrong,
            note: NullableField::Null,
        }
    );
    assert!(has_key(&rt.rt, &pill_for_episode));
    assert!(has_key(
        &rt.rt,
        &feedback_group_key(Some(TURN_ID), "epi_removed")
    ));
    assert!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY)
            .text
            .as_deref()
            .is_some_and(|text| text.contains("epi_removed"))
    );

    // 4. Creepy at the 500-character trimmed boundary.
    let boundary_note = "c".repeat(500);
    let creepy = correction(
        "fb-creepy",
        "fact-units",
        Some(TURN_ID),
        MemoryFeedbackVerdict::Creepy,
        Some(&boundary_note),
    );
    transport.push_feedback_ok(creepy.clone());
    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        initial.facts.clone(),
        initial.episodes.clone(),
        vec![
            creepy.clone(),
            wrong.clone(),
            unhelpful.clone(),
            helpful.clone(),
        ],
    ));
    let padded = format!("  {boundary_note}  ");
    submit_verdict(
        &mut rt,
        "fact-units",
        MemoryFeedbackVerdict::Creepy,
        Some(&padded),
    );
    assert_eq!(
        transport.feedback_calls()[3],
        CreateMemoryFeedbackRequest {
            memory_id: "fact-units".to_owned(),
            turn_id: NullableField::Value(TURN_ID.to_owned()),
            verdict: MemoryFeedbackVerdict::Creepy,
            note: NullableField::Value(boundary_note),
        }
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false),
        ]
    );

    // Missing turn context: still submits, with an explicit null turnId.
    let no_turn = correction(
        "fb-no-turn",
        "fact-units",
        None,
        MemoryFeedbackVerdict::Helpful,
        Some("No turn context"),
    );
    transport.push_feedback_ok(no_turn.clone());
    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        initial.facts.clone(),
        initial.episodes.clone(),
        vec![no_turn.clone(), creepy, wrong, unhelpful, helpful],
    ));
    rt.edit_state(|state| {
        assert!(state.select_memory_feedback_verdict(
            "fact-units",
            None,
            MemoryFeedbackVerdict::Helpful
        ));
        state
            .memory_manage
            .feedback_note
            .replace_text("No turn context");
        assert!(state.submit_memory_feedback());
    });
    rt.wait_until("missing-turn feedback saved", |state| {
        state.pending_memory_feedback.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
    });
    assert_eq!(
        transport.feedback_calls()[4],
        CreateMemoryFeedbackRequest {
            memory_id: "fact-units".to_owned(),
            turn_id: NullableField::Null,
            verdict: MemoryFeedbackVerdict::Helpful,
            note: NullableField::Value("No turn context".to_owned()),
        }
    );

    // Oversized note: client validation error, no request, draft preserved.
    rt.activate_key(&feedback_verdict_key(
        Some(TURN_ID),
        "fact-editor",
        MemoryFeedbackVerdict::Helpful,
    ));
    let kept_note = "n".repeat(501);
    rt.edit_state(|state| {
        state
            .memory_manage
            .feedback_note
            .replace_text(kept_note.clone());
    });
    rt.activate_key(&feedback_submit_key(Some(TURN_ID), "fact-editor"));
    assert_eq!(transport.feedback_calls().len(), 5);
    assert_eq!(
        find_by_key(&rt.rt, &feedback_error_key(Some(TURN_ID), "fact-editor"))
            .text
            .as_deref(),
        Some("Note must be 500 characters or fewer.")
    );
    assert_eq!(rt.rt.state.memory_manage.feedback_note.text, kept_note);
    assert_eq!(
        rt.rt.state.memory_manage.feedback_verdict,
        Some(MemoryFeedbackVerdict::Helpful)
    );

    // Missing verdict and missing/invalid memory ID are rejected without losing draft input.
    rt.edit_state(|state| {
        state.memory_manage.feedback_verdict = None;
        state
            .memory_manage
            .feedback_note
            .replace_text("Keep this draft");
    });
    rt.activate_key(&feedback_submit_key(Some(TURN_ID), "fact-editor"));
    assert_eq!(transport.feedback_calls().len(), 5);
    assert_eq!(
        rt.rt.state.feedback_error(),
        Some("Choose a helpful, unhelpful, wrong or creepy verdict.")
    );
    assert_eq!(
        rt.rt.state.memory_manage.feedback_note.text,
        "Keep this draft"
    );
    rt.edit_state(|state| {
        assert!(!state.select_memory_feedback_verdict(
            "   ",
            Some(TURN_ID),
            MemoryFeedbackVerdict::Helpful,
        ));
    });
    assert_eq!(
        rt.rt.state.feedback_error(),
        Some("Memory ID must not be empty.")
    );
    assert_eq!(
        rt.rt.state.memory_manage.feedback_note.text,
        "Keep this draft"
    );
    assert_eq!(
        find_by_key(&rt.rt, &feedback_error_key(Some(TURN_ID), "fact-editor"))
            .text
            .as_deref(),
        Some("Memory ID must not be empty.")
    );
    rt.edit_state(|state| {
        state.memory_manage.feedback_verdict = Some(MemoryFeedbackVerdict::Helpful);
        state
            .memory_manage
            .feedback_target
            .as_mut()
            .unwrap()
            .memory_id = "   ".to_owned();
        assert!(!state.submit_memory_feedback());
        state
            .memory_manage
            .feedback_target
            .as_mut()
            .unwrap()
            .memory_id = "fact-editor".to_owned();
    });
    assert_eq!(transport.feedback_calls().len(), 5);
    assert_eq!(
        rt.rt.state.feedback_error(),
        Some("Memory ID must not be empty.")
    );
    assert_eq!(
        rt.rt.state.memory_manage.feedback_note.text,
        "Keep this draft"
    );

    // Historic citations stay readable through the reloads above.
    for index in 0..4 {
        assert!(has_key(
            &rt.rt,
            &turn_citation_pill_key(THREAD_ID, TURN_ID, index)
        ));
    }
    assert!(has_key(
        &rt.rt,
        &turn_citations_group_key(THREAD_ID, TURN_ID)
    ));
    let text = all_text(&rt.rt);
    assert!(text.contains("The answer cites applied memory and stays readable after deletion."));
    assert!(text.contains("Cited memory \"epi_removed\" is not present in this scope."));
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn feedback_failure_preserves_draft_and_inflight_blocks_double_submit() {
    let _guard = lock_memory_feedback_test();
    let transport = Arc::new(FeedbackTransport::default());
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Keep answers concise."),
        vec![fact(
            "fact-editor",
            Some(PROJECT_A),
            "Primary code editor is Zed.",
        )],
        Vec::new(),
        Vec::new(),
    );
    let citations = vec![citation(
        "fact-editor",
        MemoryBucket::SavedMemory,
        "Primary code editor is Zed.",
    )];
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        initial,
        Some(thread_snapshot(THREAD_ID, Some(PROJECT_A), citations)),
    );

    rt.activate_key(&feedback_verdict_key(
        Some(TURN_ID),
        "fact-editor",
        MemoryFeedbackVerdict::Helpful,
    ));
    rt.edit_state(|state| {
        state
            .memory_manage
            .feedback_note
            .replace_text("  Keep this draft on failure  ");
    });
    let gate = Gate::new();
    transport.push_feedback_gated_err(gate.clone(), "simulated feedback refusal");
    rt.activate_key(&feedback_submit_key(Some(TURN_ID), "fact-editor"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "feedback request must start before release"
    );
    rt.pump();
    assert_eq!(transport.feedback_calls().len(), 1);
    assert_eq!(rt.rt.state.pending_memory_feedback.len(), 1);
    assert!(has_key(
        &rt.rt,
        &feedback_submit_key(Some(TURN_ID), "fact-editor")
    ));
    assert!(
        find_by_key(&rt.rt, &feedback_pending_key(Some(TURN_ID), "fact-editor"))
            .text
            .as_deref()
            .is_some_and(|text| text.contains("Saving feedback"))
    );
    rt.edit_state(|state| {
        assert!(
            !state.submit_memory_feedback(),
            "in-flight feedback must block duplicate submission"
        );
        assert!(
            !state.select_memory_feedback_verdict(
                "fact-editor",
                Some(TURN_ID),
                MemoryFeedbackVerdict::Wrong,
            ),
            "in-flight feedback must not change draft state"
        );
    });
    assert_eq!(transport.feedback_calls().len(), 1);
    assert_eq!(
        rt.rt.state.memory_manage.feedback_note.text,
        "  Keep this draft on failure  "
    );

    gate.release();
    rt.wait_until("feedback failure shown", |state| {
        state.pending_memory_feedback.is_empty()
            && state
                .feedback_error()
                .is_some_and(|error| error.contains("simulated feedback refusal"))
    });
    assert_eq!(transport.feedback_calls().len(), 1);
    assert_eq!(
        transport.snapshot_calls(),
        vec![(Some(PROJECT_A.to_owned()), false)],
        "failed feedback must not reload the snapshot"
    );
    assert_eq!(
        rt.rt.state.memory_manage.feedback_note.text,
        "  Keep this draft on failure  "
    );
    assert_eq!(
        rt.rt.state.memory_manage.feedback_verdict,
        Some(MemoryFeedbackVerdict::Helpful)
    );
    assert!(
        rt.rt
            .state
            .recorded_feedback_verdict_for("fact-editor", Some(TURN_ID))
            .is_none()
    );
    let feedback_failure = find_by_key(&rt.rt, &feedback_error_key(Some(TURN_ID), "fact-editor"))
        .text
        .unwrap_or_default();
    assert!(
        feedback_failure.starts_with("Could not save feedback:")
            && feedback_failure.contains("simulated feedback refusal"),
        "{feedback_failure}"
    );

    let saved = correction(
        "fb-saved",
        "fact-editor",
        Some(TURN_ID),
        MemoryFeedbackVerdict::Helpful,
        Some("Keep this draft on failure"),
    );
    transport.push_feedback_ok(saved.clone());
    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Keep answers concise."),
        vec![fact(
            "fact-editor",
            Some(PROJECT_A),
            "Primary code editor is Zed.",
        )],
        Vec::new(),
        vec![saved],
    ));
    rt.activate_key(&feedback_submit_key(Some(TURN_ID), "fact-editor"));
    rt.wait_until("feedback retried successfully", |state| {
        state.pending_memory_feedback.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
    });
    assert_eq!(transport.feedback_calls().len(), 2);
    assert_eq!(
        transport.feedback_calls()[1].note,
        NullableField::Value("Keep this draft on failure".to_owned())
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false)
        ]
    );
    assert!(rt.rt.state.feedback_error().is_none());
    assert_eq!(rt.rt.state.memory_manage.feedback_note.text, "");
    assert_eq!(
        find_by_key(&rt.rt, &feedback_saved_key(Some(TURN_ID), "fact-editor"))
            .text
            .as_deref(),
        Some("Saved feedback: Helpful")
    );
    assert_eq!(transport.other_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "feedback failure flow");
}

#[test]
fn project_switch_discards_stale_feedback_reply_without_reloading_new_scope() {
    let _guard = lock_memory_feedback_test();
    let gate = Gate::new();
    let transport = Arc::new(FeedbackTransport::default());
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Project one profile."),
        vec![fact("fact-a", Some(PROJECT_A), "Project one fact.")],
        Vec::new(),
        Vec::new(),
    );
    let citations = vec![citation(
        "fact-a",
        MemoryBucket::SavedMemory,
        "Project one fact.",
    )];
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil"), project(PROJECT_B, "Recall")],
        Some(PROJECT_A),
        initial,
        Some(thread_snapshot(THREAD_ID, Some(PROJECT_A), citations)),
    );
    rt.activate_key(&feedback_verdict_key(
        Some(TURN_ID),
        "fact-a",
        MemoryFeedbackVerdict::Helpful,
    ));
    rt.edit_state(|state| {
        state
            .memory_manage
            .feedback_note
            .replace_text("Stale project one feedback");
    });
    let stale = correction(
        "fb-stale",
        "fact-a",
        Some(TURN_ID),
        MemoryFeedbackVerdict::Helpful,
        Some("Stale project one feedback"),
    );
    transport.push_feedback_gated_ok(gate.clone(), stale);
    rt.activate_key(&feedback_submit_key(Some(TURN_ID), "fact-a"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "feedback request must start before switching projects"
    );
    rt.pump();
    assert_eq!(transport.feedback_calls().len(), 1);
    assert_eq!(rt.rt.state.pending_memory_feedback.len(), 1);

    let project_b = memory_snapshot(
        Some(PROJECT_B),
        profile("Project two profile."),
        vec![fact("fact-b", Some(PROJECT_B), "Project two fact.")],
        Vec::new(),
        Vec::new(),
    );
    transport.push_snapshot(project_b.clone());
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
    assert!(all_text(&rt.rt).contains("Project two fact."));
    assert!(!all_text(&rt.rt).contains("Stale project one feedback"));

    gate.release();
    rt.wait_until("stale feedback reply settled", |state| {
        state.pending_memory_feedback.is_empty() && state.pending_requests.is_empty()
    });
    assert_eq!(transport.feedback_calls().len(), 1);
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_B.to_owned()), false)
        ],
        "stale feedback reply must not re-fetch the old scope"
    );
    let current = rt
        .rt
        .state
        .memory_snapshot_for_current_scope()
        .expect("project two snapshot remains current");
    assert_eq!(current.project_id.as_deref(), Some(PROJECT_B));
    assert_eq!(current.facts.len(), 1);
    assert_eq!(current.facts[0].id, "fact-b");
    assert!(current.feedback.is_empty());
    assert_eq!(
        rt.rt.state.memory_scope_key(),
        format!("project:{PROJECT_B}")
    );
    assert!(rt.rt.state.feedback_error().is_none());
    assert!(rt.rt.state.memory_manage.feedback_target.is_none());
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn project_switch_discards_stale_episode_delete_reply_without_reloading_new_scope() {
    let _guard = lock_memory_feedback_test();
    let gate = Gate::new();
    let transport = Arc::new(FeedbackTransport::default());
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Project one profile."),
        Vec::new(),
        vec![episode("epi-a", Some(PROJECT_A), "Project one episode.")],
        Vec::new(),
    );
    let mut rt = open_inspector(
        &transport,
        vec![project(PROJECT_A, "Anvil"), project(PROJECT_B, "Recall")],
        Some(PROJECT_A),
        initial,
        None,
    );
    rt.activate_key(&episode_delete_key("epi-a"));
    assert!(has_key(&rt.rt, &episode_delete_panel_key("epi-a")));
    transport.push_delete_gated_ok(gate.clone());
    rt.activate_key(&episode_delete_confirm_key("epi-a"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "episode delete must start before switching projects"
    );
    rt.pump();
    assert_eq!(transport.delete_calls(), vec!["epi-a".to_owned()]);
    assert_eq!(rt.rt.state.pending_episode_deletes.len(), 1);

    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_B),
        profile("Project two profile."),
        Vec::new(),
        vec![episode("epi-b", Some(PROJECT_B), "Project two episode.")],
        Vec::new(),
    ));
    rt.edit_state(|state| {
        assert!(state.select_project(Some(PROJECT_B.to_owned())));
    });
    rt.wait_until("project two episodes ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
            && state.memory_scope_key() == format!("project:{PROJECT_B}")
    });
    assert!(all_text(&rt.rt).contains("Project two episode."));
    assert!(!all_text(&rt.rt).contains("Project one episode."));

    gate.release();
    rt.wait_until("stale delete reply settled", |state| {
        state.pending_episode_deletes.is_empty() && state.pending_requests.is_empty()
    });
    assert_eq!(transport.delete_calls(), vec!["epi-a".to_owned()]);
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_B.to_owned()), false)
        ],
        "stale delete reply must not re-fetch the old scope"
    );
    let current = rt
        .rt
        .state
        .memory_snapshot_for_current_scope()
        .expect("project two snapshot remains current");
    assert_eq!(current.episodes.len(), 1);
    assert_eq!(current.episodes[0].id, "epi-b");
    assert!(rt.rt.state.episode_error().is_none());
    assert!(
        rt.rt
            .state
            .memory_manage
            .confirming_delete_episode_id
            .is_none()
    );
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn confirmed_episode_delete_cancel_failure_success_and_historic_citations() {
    let _guard = lock_memory_feedback_test();
    let transport = Arc::new(FeedbackTransport::default());
    let citations = vec![
        citation(
            "epi-one",
            MemoryBucket::PastConversation,
            "Earlier episode about citation drawers.",
        ),
        citation(
            "fact-editor",
            MemoryBucket::SavedMemory,
            "Primary code editor is Zed.",
        ),
    ];
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        vec![fact(
            "fact-editor",
            Some(PROJECT_A),
            "Primary code editor is Zed.",
        )],
        vec![
            episode("epi-one", Some(PROJECT_A), "Episode queued for deletion."),
            episode("epi-two", Some(PROJECT_A), "Episode kept in history."),
        ],
        Vec::new(),
    );
    transport.push_snapshot(initial);
    let (state, clock) = base_state(
        Arc::clone(&transport),
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        Some(thread_snapshot(THREAD_ID, Some(PROJECT_A), citations)),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let turn_scope = format!("timeline-turn-{TURN_ID}");
    let pill = turn_citation_pill_key(THREAD_ID, TURN_ID, 0);
    rt.focus_in(&turn_scope, &pill);
    rt.press_key(Key::Enter);
    rt.wait_until("inspector opened from cited episode pill", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert!(rt.rt.state.memory_inspector.open);
    assert_eq!(
        rt.rt
            .state
            .memory_inspector
            .highlighted_memory_id
            .as_deref(),
        Some("epi-one")
    );
    assert!(has_key(&rt.rt, &memory_episode_key("epi-one")));
    assert!(has_key(&rt.rt, &memory_episode_key("epi-two")));
    assert!(!has_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY));

    rt.edit_state(|state| {
        assert!(!state.confirm_delete_episode("epi-one"));
    });
    assert!(transport.delete_calls().is_empty());
    assert_eq!(
        rt.rt.state.episode_error(),
        Some("Confirm deletion before deleting this episode.")
    );

    // Open confirmation and assert focus moves to the confirm action; cancel sends nothing.
    rt.activate_key(&episode_delete_key("epi-one"));
    assert!(has_key(&rt.rt, &episode_delete_panel_key("epi-one")));
    assert_focused_key(&rt.rt, &episode_delete_confirm_key("epi-one"));
    assert!(transport.delete_calls().is_empty());
    let panel_text = all_text(&rt.rt);
    assert!(panel_text.contains("Delete episode from 2026-12-15?"));
    assert!(panel_text.contains(
        "This permanently deletes the episodic summary. Historic citations stay readable but point to a missing record."
    ));
    rt.activate_key(&episode_delete_cancel_key("epi-one"));
    assert!(!has_key(&rt.rt, &episode_delete_panel_key("epi-one")));
    assert_focused_key(&rt.rt, &episode_delete_key("epi-one"));
    assert!(transport.delete_calls().is_empty());
    assert!(has_key(&rt.rt, &memory_episode_key("epi-one")));
    assert!(rt.rt.state.episode_error().is_none());

    // Reopen and fail: state, episode and confirmation are preserved with a scoped error.
    rt.activate_key(&episode_delete_key("epi-one"));
    transport.push_delete_err("simulated episode refusal");
    rt.activate_key(&episode_delete_confirm_key("epi-one"));
    rt.wait_until("episode delete failure shown", |state| {
        state.pending_episode_deletes.is_empty()
            && state
                .episode_error()
                .is_some_and(|error| error.contains("simulated episode refusal"))
    });
    assert_eq!(transport.delete_calls().len(), 1);
    let delete_error = find_by_key(&rt.rt, MEMORY_EPISODE_ERROR_KEY)
        .text
        .unwrap_or_default();
    assert!(
        delete_error.starts_with("Could not delete episode:")
            && delete_error.contains("simulated episode refusal"),
        "{delete_error}"
    );
    assert!(has_key(&rt.rt, &episode_delete_panel_key("epi-one")));
    assert!(has_key(&rt.rt, &memory_episode_key("epi-one")));
    assert_eq!(
        transport.snapshot_calls(),
        vec![(Some(PROJECT_A.to_owned()), false)]
    );

    // Confirm while gated: duplicate submits are ignored, then success reloads only project A.
    let gate = Gate::new();
    transport.push_delete_gated_ok(gate.clone());
    rt.activate_key(&episode_delete_confirm_key("epi-one"));
    assert!(
        gate.wait_started(Duration::from_secs(2)),
        "confirmed delete must start before release"
    );
    rt.pump();
    assert_eq!(transport.delete_calls().len(), 2);
    assert_eq!(rt.rt.state.pending_episode_deletes.len(), 1);
    assert!(has_key(&rt.rt, &episode_delete_pending_key("epi-one")));
    rt.edit_state(|state| {
        assert!(!state.confirm_delete_episode("epi-one"));
        assert!(!state.begin_delete_episode("epi-one"));
        assert!(!state.cancel_delete_episode());
    });
    assert_eq!(transport.delete_calls().len(), 2);
    assert_eq!(
        rt.rt
            .state
            .memory_manage
            .confirming_delete_episode_id
            .as_deref(),
        Some("epi-one")
    );

    transport.push_snapshot(memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        vec![fact(
            "fact-editor",
            Some(PROJECT_A),
            "Primary code editor is Zed.",
        )],
        vec![episode(
            "epi-two",
            Some(PROJECT_A),
            "Episode kept in history.",
        )],
        Vec::new(),
    ));
    gate.release();
    rt.wait_until("episode deleted and reloaded", |state| {
        state.pending_episode_deletes.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
            && state
                .memory_snapshot_for_current_scope()
                .is_some_and(|snapshot| {
                    snapshot.episodes.len() == 1 && snapshot.episodes[0].id == "epi-two"
                })
    });
    assert_eq!(
        transport.delete_calls(),
        vec!["epi-one".to_owned(), "epi-one".to_owned()]
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false)
        ]
    );
    assert!(!has_key(&rt.rt, &memory_episode_key("epi-one")));
    assert!(!has_key(&rt.rt, &episode_delete_panel_key("epi-one")));
    assert!(has_key(&rt.rt, &memory_episode_key("epi-two")));
    assert!(all_text(&rt.rt).contains("Episode kept in history."));
    assert!(rt.rt.state.episode_error().is_none());
    assert!(
        rt.rt
            .state
            .memory_manage
            .confirming_delete_episode_id
            .is_none()
    );

    // The historic turn citation, answer and inspector stay readable with the existing notice.
    assert!(has_key(
        &rt.rt,
        &turn_citations_group_key(THREAD_ID, TURN_ID)
    ));
    assert!(has_key(&rt.rt, &pill));
    let text = all_text(&rt.rt);
    assert!(text.contains("The answer cites applied memory and stays readable after deletion."));
    assert!(text.contains("Earlier episode about citation drawers."));
    assert!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY)
            .text
            .as_deref()
            .is_some_and(|notice| {
                notice.contains("Cited memory \"epi-one\" is not present in this scope.")
            })
    );
    assert!(has_key(
        &rt.rt,
        &feedback_group_key(Some(TURN_ID), "epi-one")
    ));
    assert_eq!(transport.other_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "episode delete flow");
}

#[test]
fn live_turn_citations_send_live_turn_id_with_original_memory_id() {
    let _guard = lock_memory_feedback_test();
    let transport = Arc::new(FeedbackTransport::default());
    let live_turn_id = "turn-live-feedback";
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        vec![fact("fact-live", Some(PROJECT_A), "Live cited fact.")],
        Vec::new(),
        Vec::new(),
    );
    transport.push_snapshot(initial.clone());
    let (mut state, clock) = base_state(
        Arc::clone(&transport),
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        Some(thread_snapshot(THREAD_ID, Some(PROJECT_A), Vec::new())),
    );
    state
        .turn_state
        .accept_turn(THREAD_ID, "Live prompt", MODEL_ID);
    assert!(state.turn_state.apply_event(
        THREAD_ID,
        1,
        &TurnEvent::MemoryApplied(MemoryAppliedEvent {
            envelope: TurnEnvelope {
                thread_id: THREAD_ID.to_owned(),
                turn_id: live_turn_id.to_owned(),
            },
            citations: vec![citation(
                "fact-live",
                MemoryBucket::SavedMemory,
                "Live turn citation summary.",
            )],
        }),
    ));
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert!(has_key(
        &rt.rt,
        &turn_citation_pill_key(THREAD_ID, live_turn_id, 0)
    ));
    rt.activate_key(MEMORY_INSPECTOR_TRIGGER_KEY);
    rt.wait_until("live turn inspector ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert!(has_key(
        &rt.rt,
        &feedback_group_key(Some(live_turn_id), "fact-live")
    ));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &feedback_turn_context_key(Some(live_turn_id), "fact-live")
        )
        .text
        .as_deref(),
        Some("Turn context: turn-live-feedback (sent with feedback)")
    );
    let saved = correction(
        "fb-live",
        "fact-live",
        Some(live_turn_id),
        MemoryFeedbackVerdict::Wrong,
        None,
    );
    transport.push_feedback_ok(saved.clone());
    let mut reloaded = initial;
    reloaded.feedback = vec![saved];
    transport.push_snapshot(reloaded);
    rt.activate_key(&feedback_verdict_key(
        Some(live_turn_id),
        "fact-live",
        MemoryFeedbackVerdict::Wrong,
    ));
    rt.activate_key(&feedback_submit_key(Some(live_turn_id), "fact-live"));
    rt.wait_until("live turn feedback saved", |state| {
        state.pending_memory_feedback.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
    });
    assert_eq!(
        transport.feedback_calls(),
        vec![CreateMemoryFeedbackRequest {
            memory_id: "fact-live".to_owned(),
            turn_id: NullableField::Value(live_turn_id.to_owned()),
            verdict: MemoryFeedbackVerdict::Wrong,
            note: NullableField::Null,
        }]
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false)
        ]
    );
    assert!(has_key(
        &rt.rt,
        &turn_citation_pill_key(THREAD_ID, live_turn_id, 0)
    ));
    assert_eq!(
        find_by_key(&rt.rt, &feedback_saved_key(Some(live_turn_id), "fact-live"))
            .text
            .as_deref(),
        Some("Saved feedback: Wrong")
    );
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn archived_turn_citations_send_archived_turn_id_with_original_memory_id() {
    let _guard = lock_memory_feedback_test();
    let transport = Arc::new(FeedbackTransport::default());
    let archived_turn_id = "turn-archived-feedback";
    let initial = memory_snapshot(
        Some(PROJECT_A),
        profile("Lead with code."),
        vec![fact(
            "fact-archived",
            Some(PROJECT_A),
            "Archived cited fact.",
        )],
        Vec::new(),
        Vec::new(),
    );
    transport.push_snapshot(initial.clone());
    let (mut state, clock) = base_state(
        Arc::clone(&transport),
        vec![project(PROJECT_A, "Anvil")],
        Some(PROJECT_A),
        Some(thread_snapshot(THREAD_ID, Some(PROJECT_A), Vec::new())),
    );
    state
        .turn_state
        .accept_turn(THREAD_ID, "Archived prompt", MODEL_ID);
    assert!(state.turn_state.apply_event(
        THREAD_ID,
        1,
        &TurnEvent::MemoryApplied(MemoryAppliedEvent {
            envelope: TurnEnvelope {
                thread_id: THREAD_ID.to_owned(),
                turn_id: archived_turn_id.to_owned(),
            },
            citations: vec![citation(
                "fact-archived",
                MemoryBucket::SavedMemory,
                "Archived turn citation summary.",
            )],
        }),
    ));
    let archived = state
        .turn_state
        .turn(THREAD_ID)
        .cloned()
        .expect("live turn before archival");
    state.turn_state.remove_turn(THREAD_ID);
    state
        .unreconciled_terminal_turns
        .insert(THREAD_ID.to_owned(), vec![archived]);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    rt.activate_key(MEMORY_INSPECTOR_TRIGGER_KEY);
    rt.wait_until("archived turn inspector ready", |state| {
        state.memory_status_for_current_scope() == LoadState::Ready
            && state.memory_snapshot_for_current_scope().is_some()
    });
    assert!(has_key(
        &rt.rt,
        &feedback_group_key(Some(archived_turn_id), "fact-archived")
    ));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &feedback_turn_context_key(Some(archived_turn_id), "fact-archived")
        )
        .text
        .as_deref(),
        Some("Turn context: turn-archived-feedback (sent with feedback)")
    );
    let saved = correction(
        "fb-archived",
        "fact-archived",
        Some(archived_turn_id),
        MemoryFeedbackVerdict::Creepy,
        Some("Archived context note"),
    );
    transport.push_feedback_ok(saved.clone());
    let mut reloaded = initial;
    reloaded.feedback = vec![saved];
    transport.push_snapshot(reloaded);
    rt.activate_key(&feedback_verdict_key(
        Some(archived_turn_id),
        "fact-archived",
        MemoryFeedbackVerdict::Creepy,
    ));
    rt.edit_state(|state| {
        state
            .memory_manage
            .feedback_note
            .replace_text("  Archived context note  ");
    });
    rt.activate_key(&feedback_submit_key(
        Some(archived_turn_id),
        "fact-archived",
    ));
    rt.wait_until("archived turn feedback saved", |state| {
        state.pending_memory_feedback.is_empty()
            && state.pending_memory_snapshots.is_empty()
            && state.memory_status_for_current_scope() == LoadState::Ready
    });
    assert_eq!(
        transport.feedback_calls(),
        vec![CreateMemoryFeedbackRequest {
            memory_id: "fact-archived".to_owned(),
            turn_id: NullableField::Value(archived_turn_id.to_owned()),
            verdict: MemoryFeedbackVerdict::Creepy,
            note: NullableField::Value("Archived context note".to_owned()),
        }]
    );
    assert_eq!(
        transport.snapshot_calls(),
        vec![
            (Some(PROJECT_A.to_owned()), false),
            (Some(PROJECT_A.to_owned()), false)
        ]
    );
    assert_eq!(transport.other_calls(), 0);
}

#[test]
fn feedback_scene_is_registered_deterministic_isolated_and_bounded() {
    let _guard = lock_memory_feedback_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "feedback"),
        "feedback scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "feedback"),
        "feedback scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(FeedbackTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect feedback scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::feedback(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.selected_project_id.as_deref(), Some(PROJECT_A));
        assert!(state.memory_inspector.open);
        assert_eq!(state.memory_status_for_current_scope(), LoadState::Ready);
        assert!(state.memory_snapshot_for_current_scope().is_some());
        assert_eq!(
            state.memory_manage.confirming_delete_episode_id.as_deref(),
            Some("epi_delete")
        );
        assert_eq!(
            state.memory_manage.feedback_target,
            Some(FeedbackTarget {
                scope_key: format!("project:{PROJECT_A}"),
                memory_id: "epi_removed".to_owned(),
                turn_id: Some("turn-feedback-cited".to_owned()),
            })
        );
        assert_eq!(
            state.memory_manage.feedback_verdict,
            Some(MemoryFeedbackVerdict::Wrong)
        );
        assert_eq!(
            state.memory_manage.feedback_note.text,
            "This episode is gone, but feedback still targets epi_removed."
        );
        assert_eq!(
            state.memory_inspector.highlighted_memory_id.as_deref(),
            Some("epi_removed")
        );
        assert_eq!(
            state.memory_inspector.inspected_turn_id.as_deref(),
            Some("turn-feedback-cited")
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..4 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.snapshot_calls().len(),
            0,
            "feedback scene must make zero memory snapshot requests"
        );
        assert_eq!(transport.delete_calls().len(), 0);
        assert_eq!(transport.feedback_calls().len(), 0);
        assert_eq!(transport.other_calls(), 0);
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
    viewport_has_no_overflow(&rt.rt, "feedback scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "duplicate keys in feedback scene: {:?}",
        rt.rt.duplicate_keys()
    );
    let turn = Some("turn-feedback-cited");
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
        MEMORY_INSPECTOR_MISSING_KEY.to_owned(),
        episode_delete_key("epi_keep"),
        episode_delete_key("epi_delete"),
        episode_delete_panel_key("epi_delete"),
        episode_delete_confirm_key("epi_delete"),
        episode_delete_cancel_key("epi_delete"),
        memory_episode_key("epi_keep"),
        memory_episode_key("epi_delete"),
        memory_fact_key("fact-editor"),
        memory_fact_key("fact-units"),
        feedback_group_key(turn, "fact-editor"),
        feedback_group_key(turn, "epi_removed"),
        feedback_group_key(turn, "fact-units"),
        feedback_verdict_key(turn, "fact-editor", MemoryFeedbackVerdict::Helpful),
        feedback_verdict_key(turn, "fact-editor", MemoryFeedbackVerdict::Unhelpful),
        feedback_verdict_key(turn, "fact-editor", MemoryFeedbackVerdict::Wrong),
        feedback_verdict_key(turn, "fact-editor", MemoryFeedbackVerdict::Creepy),
        feedback_verdict_key(turn, "epi_removed", MemoryFeedbackVerdict::Wrong),
        feedback_note_key(turn, "epi_removed"),
        feedback_submit_key(turn, "epi_removed"),
        feedback_saved_key(turn, "fact-editor"),
        feedback_turn_context_key(turn, "epi_removed"),
        turn_citations_group_key("thread-feedback", "turn-feedback-cited"),
        turn_citation_pill_key("thread-feedback", "turn-feedback-cited", 0),
        turn_citation_pill_key("thread-feedback", "turn-feedback-cited", 1),
        turn_citation_pill_key("thread-feedback", "turn-feedback-cited", 2),
    ];
    for key in &expected_keys {
        assert!(has_key(&rt.rt, key), "feedback scene missing key {key}");
        assert!(
            keys.iter().any(|item| item == key),
            "key list missing {key}"
        );
    }
    assert_eq!(
        find_by_key(&rt.rt, &feedback_saved_key(turn, "fact-editor"))
            .text
            .as_deref(),
        Some("Saved feedback: Helpful")
    );
    assert_eq!(
        find_by_key(&rt.rt, &feedback_turn_context_key(turn, "epi_removed"))
            .text
            .as_deref(),
        Some("Turn context: turn-feedback-cited (sent with feedback)")
    );
    let wrong = find_by_key(
        &rt.rt,
        &feedback_verdict_key(turn, "epi_removed", MemoryFeedbackVerdict::Wrong),
    );
    assert!(
        wrong
            .description
            .as_deref()
            .is_some_and(|description| description.starts_with("Selected.")),
        "{wrong:?}"
    );
    assert_eq!(
        find_by_key(&rt.rt, MEMORY_INSPECTOR_MISSING_KEY)
            .text
            .as_deref(),
        Some("Cited memory \"epi_removed\" is not present in this scope.")
    );
    let joined = texts.join("\n");
    for expected in [
        "Scope: Project Anvil",
        "Delete episode from 2026-12-15?",
        "This permanently deletes the episodic summary. Historic citations stay readable but point to a missing record.",
        "Kept episode about the Anvil palette review.",
        "Episode queued for confirmed deletion.",
        "Was this memory useful on this turn?",
        "Turn context: turn-feedback-cited (sent with feedback)",
        "Helpful",
        "Unhelpful",
        "Wrong",
        "Creepy",
        "Saved feedback: Helpful",
        "This episode is gone, but feedback still targets epi_removed.",
        "Save feedback",
        "The answer applied a saved fact, a past conversation episode and a general memory. Feedback settles against the original cited IDs.",
    ] {
        assert!(
            joined.contains(expected),
            "feedback scene missing {expected:?}:\n{joined}"
        );
    }

    let (_, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    let (dark_rt, _, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "dark feedback scene");
    let dark_keys = dark_rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    assert_eq!(dark_keys, keys);

    // Compact viewport keeps the drawer, confirmation panel and feedback controls bounded.
    let transport = Arc::new(FeedbackTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect compact scene runtime");
    let mut compact_state = AppState::with_runtime(runtime);
    scenes::feedback(&mut compact_state);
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
        "compact feedback scene overflowed: {:?}",
        compact_rt.overflow_warnings()
    );
    for key in [
        MEMORY_INSPECTOR_PANEL_KEY.to_owned(),
        MEMORY_INSPECTOR_CLOSE_KEY.to_owned(),
        MEMORY_INSPECTOR_SCOPE_KEY.to_owned(),
        MEMORY_INSPECTOR_EPISODES_KEY.to_owned(),
        episode_delete_panel_key("epi_delete"),
        feedback_group_key(turn, "epi_removed"),
        feedback_note_key(turn, "epi_removed"),
        feedback_submit_key(turn, "epi_removed"),
    ] {
        let element = find_by_key(&compact_rt, &key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "compact key {key} must stay bounded with non-zero rect: {:?}",
            element.rect
        );
    }
}
