//! Accessibility integration acceptance target (task 11.02).
//!
//! Audits keyboard-only send, steer, approvals, source drawer navigation, export, modal
//! containment, disabled/hidden control skipping, visible names, long-chat virtualization,
//! compact/wide layouts at default and enlarged text scale, light/dark focus and contrast,
//! reduced motion and non-color status. All fixtures are deterministic and offline.

mod support;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    InterruptTurnRequest, ModelCatalog, ResolveToolApprovalRequest, ThreadSnapshot, ThreadSummary,
    TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{
    ItemDisplayRole, SourceKind, SourceRecord, ToolApprovalDecision, TurnItemKind,
};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::export::{
    ExportFileWriter, ExportFormat, ExportStatus, ExportWriteError, export_button_key,
    export_cancel_overwrite_key, export_overwrite_key, export_scope_key,
};
use anvil_desktop::preferences::{Preferences, ThemePreference};
use anvil_desktop::theme::AnvilKit;
use anvil_desktop::turn::TurnState;
use anvil_desktop::views::answer::{answer_copy_key, approval_action_key};
use anvil_desktop::views::artifacts::{card_prefix, reset_artifact_card_state};
use anvil_desktop::views::composer::{
    COMPOSER_INPUT_KEY, COMPOSER_NOTE_KEY, COMPOSER_SEND_KEY, COMPOSER_STOP_KEY,
    COMPOSER_VERIFY_KEY,
};
use anvil_desktop::views::dialogs::switcher::{
    SWITCHER_CLOSE_KEY, SWITCHER_DIALOG_KEY, SWITCHER_SEARCH_KEY, switcher_option_key,
};
use anvil_desktop::views::markdown::scoped_item_key;
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::sources::{
    drawer_close_key, drawer_panel_key, drawer_toggle_key, source_open_key,
};
use anvil_desktop::views::timeline::RECONCILE_RETRY_KEY;
use anvil_desktop::views::topbar::{
    MCP_SETTINGS_TRIGGER_KEY, MEMORY_MODE_TRIGGER_KEY, MODEL_PICKER_TRIGGER_KEY,
    SETTINGS_TRIGGER_KEY, memory_mode_option_key,
};
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, ExternalOpener, FakeClock, RecordingOpener, RuntimeState, Transport,
};
use anvil_desktop::{app, app_spec, scenes, views};
use rune::{Color, Env, Key, KeyEvent, Mods, PaintCommand, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const FRAME_SECS: f64 = 1.0 / 60.0;

fn lock_accessibility_test() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Default)]
struct CountingTransport {
    calls: Mutex<Vec<String>>,
}

impl CountingTransport {
    fn bump(&self, name: &str) -> Result<(), ClientError> {
        self.calls.lock().unwrap().push(name.to_owned());
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "accessibility fixture must stay offline",
        })
    }

    fn total_calls(&self) -> usize {
        self.calls.lock().unwrap().len()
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
        *lock.lock().unwrap_or_else(|error| error.into_inner()) = true;
        ready.notify_all();
    }

    fn wait(&self) {
        let (lock, ready) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let _guard = ready
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|error| error.into_inner());
    }
}

#[derive(Default)]
struct RecordingState {
    calls: Vec<String>,
    approval_calls: Vec<(String, String, ResolveToolApprovalRequest)>,
    interrupt_calls: Vec<(String, InterruptTurnRequest)>,
    approval_gate: Option<Arc<Gate>>,
}

#[derive(Clone, Default)]
struct RecordingTransport {
    state: Arc<Mutex<RecordingState>>,
}

impl std::fmt::Debug for RecordingTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        formatter
            .debug_struct("RecordingTransport")
            .field("calls", &state.calls.len())
            .field("approval_calls", &state.approval_calls.len())
            .field("interrupt_calls", &state.interrupt_calls.len())
            .finish()
    }
}

impl RecordingTransport {
    fn bump(&self, name: &str) -> Result<(), ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .calls
            .push(name.to_owned());
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unexpected transport call in accessibility fixture",
        })
    }

    fn set_approval_gate(&self, gate: Option<Arc<Gate>>) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_gate = gate;
    }

    fn approval_calls(&self) -> Vec<(String, String, ResolveToolApprovalRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .approval_calls
            .clone()
    }

    fn total_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .calls
            .len()
    }

    fn call_names(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .calls
            .clone()
    }
}

impl Transport for RecordingTransport {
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

    fn resolve_tool_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        let gate = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.approval_calls.push((
                thread_id.to_owned(),
                approval_id.to_owned(),
                request.clone(),
            ));
            state.approval_gate.clone()
        };
        if let Some(gate) = gate {
            gate.wait();
        }
        Ok(true)
    }

    fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .interrupt_calls
            .push((thread_id.to_owned(), request.clone()));
        Ok(true)
    }
}

#[derive(Default)]
struct RecordingWriterState {
    calls: Vec<(PathBuf, Vec<u8>, bool, String)>,
    outcomes: VecDeque<Result<usize, ExportWriteError>>,
}

#[derive(Clone, Default)]
struct RecordingWriter {
    state: Arc<Mutex<RecordingWriterState>>,
}

impl RecordingWriter {
    fn scripted(outcomes: Vec<Result<usize, ExportWriteError>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(RecordingWriterState {
                calls: Vec::new(),
                outcomes: outcomes.into(),
            })),
        }
    }

    fn calls(&self) -> Vec<(PathBuf, Vec<u8>, bool, String)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .calls
            .clone()
    }
}

impl std::fmt::Debug for RecordingWriter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecordingWriter")
            .field("calls", &self.calls().len())
            .finish()
    }
}

impl ExportFileWriter for RecordingWriter {
    fn write_export(
        &self,
        path: &std::path::Path,
        bytes: &[u8],
        overwrite: bool,
    ) -> Result<usize, ExportWriteError> {
        let thread = std::thread::current()
            .name()
            .unwrap_or("unnamed")
            .to_owned();
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state
            .calls
            .push((path.to_owned(), bytes.to_vec(), overwrite, thread));
        match state.outcomes.pop_front() {
            Some(outcome) => outcome,
            None => Ok(bytes.len()),
        }
    }
}

fn thread_summary(id: &str, title: &str, active_turn: Option<&str>) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_turn.map(str::to_owned),
        created_at: "2026-12-19T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-19T10:00:00.000Z".to_owned(),
    }
}

fn text_item(id: &str, turn_id: &str, seq: u32, kind: TurnItemKind, text: &str) -> TurnItemRecord {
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
        created_at: "2026-12-19T10:00:00.000Z".to_owned(),
    }
}

fn artifact_item(
    id: &str,
    turn_id: &str,
    seq: u32,
    artifact_id: &str,
    mime_type: &str,
    title: &str,
    content: &str,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role: ItemDisplayRole::Keep,
        kind: TurnItemKind::Artifact,
        content: TurnItemContent {
            text: content.to_owned(),
            summary_index: None,
            artifact_id: Some(artifact_id.to_owned()),
            mime_type: Some(mime_type.to_owned()),
            title: Some(title.to_owned()),
        },
        created_at: "2026-12-19T10:00:00.000Z".to_owned(),
    }
}

fn source_record(id: u32, url: &str, title: &str, domain: &str, snippet: &str) -> SourceRecord {
    SourceRecord {
        id,
        url: url.to_owned(),
        title: title.to_owned(),
        domain: domain.to_owned(),
        published_at: Some("2026-12-19".to_owned()),
        snippet: snippet.to_owned(),
        extracted_chars: 1024,
        kind: SourceKind::Doc,
    }
}

fn saved_turn(
    thread_id: &str,
    turn_id: &str,
    prompt: &str,
    answer: &str,
    sources: Vec<SourceRecord>,
    artifacts: Vec<TurnItemRecord>,
) -> TurnRecord {
    let mut items = vec![
        text_item(
            &format!("item-{turn_id}-user"),
            turn_id,
            1,
            TurnItemKind::UserMessage,
            prompt,
        ),
        text_item(
            &format!("item-{turn_id}-answer"),
            turn_id,
            2,
            TurnItemKind::AgentMessage,
            answer,
        ),
    ];
    items.extend(artifacts);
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
        created_at: "2026-12-19T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-19T10:00:05.000Z".to_owned()),
        items,
        sources,
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

fn snapshot_of(thread: ThreadSummary, turns: Vec<TurnRecord>) -> ThreadSnapshot {
    let active_path_turn_ids: Vec<String> = turns.iter().map(|turn| turn.id.clone()).collect();
    let mut thread = thread;
    if let Some(last) = active_path_turn_ids.last() {
        thread.active_leaf_turn_id = Some(last.clone());
    }
    ThreadSnapshot {
        thread,
        turns,
        active_path_turn_ids,
    }
}

fn base_state_with_transport(
    transport: Arc<dyn Transport>,
    clock: Arc<FakeClock>,
    thread: Option<ThreadSummary>,
    snapshot: Option<ThreadSnapshot>,
    startup_suppressed: bool,
) -> AppState {
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock);
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic accessibility transport");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(empty_catalog());
    state.catalog_status = LoadState::Ready;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(thread.clone().into_iter().collect());
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 19, 0);
    state.selected_thread_id = thread.as_ref().map(|thread| thread.id.clone());
    state.thread_selection_seq = u64::from(thread.is_some());
    state.selected_snapshot = snapshot;
    state.snapshot_status = if state.selected_snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.startup_suppressed = startup_suppressed;
    state
}

fn empty_catalog() -> ModelCatalog {
    ModelCatalog {
        default_model_id: "auto".to_owned(),
        models: Vec::new(),
        skills: Vec::new(),
        quota: None,
    }
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>, size: (f32, f32), dark: bool) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(size, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(FRAME_SECS);
        Self {
            rt,
            clock,
            time: FRAME_SECS,
        }
    }

    fn frame(&mut self) {
        self.time += FRAME_SECS;
        self.clock.set(self.time);
        self.rt.frame(self.time);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.frame();
    }

    fn press(&mut self, key: Key) {
        self.press_mods(key, Mods::default());
    }

    fn press_mods(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent {
            key: key.clone(),
            mods,
        });
        self.rt.key_up(KeyEvent { key, mods });
        self.frame();
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        self.rt.key(KeyEvent {
            key: Key::Text(text.to_owned()),
            mods: Mods::default(),
        });
        self.frame();
        self.settle();
    }

    fn tab(&mut self) {
        self.key_without_settle(Key::Tab, Mods::default());
    }

    fn shift_tab(&mut self) {
        self.key_without_settle(Key::Tab, Mods::SHIFT);
    }

    fn key_without_settle(&mut self, key: Key, mods: Mods) {
        self.rt.key(KeyEvent {
            key: key.clone(),
            mods,
        });
        self.rt.key_up(KeyEvent { key, mods });
        self.frame();
    }

    fn tab_to(
        &mut self,
        label: &str,
        max_steps: usize,
        predicate: impl Fn(&rune::ElementInfo) -> bool,
    ) -> rune::ElementInfo {
        for _ in 0..max_steps {
            self.tab();
            if let Some(focused) = self.focused()
                && predicate(&focused)
            {
                return focused;
            }
        }
        panic!(
            "could not reach {label} within {max_steps} Tab presses; focused={:?}",
            self.focused().map(|focused| (
                focused.key,
                focused.role,
                focused.label,
                focused.accessible_name
            ))
        );
    }

    fn tab_to_key(&mut self, key: &str, max_steps: usize) -> rune::ElementInfo {
        self.tab_to(key, max_steps, |focused| {
            focused.key.as_deref() == Some(key)
        })
    }

    fn focused(&self) -> Option<rune::ElementInfo> {
        self.rt
            .elements()
            .into_iter()
            .find(|element| element.focused)
    }

    fn find_by_key(&self, key: &str) -> rune::ElementInfo {
        find_by_key(&self.rt, key)
    }

    fn has_key(&self, key: &str) -> bool {
        has_key(&self.rt, key)
    }

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.frame();
            if predicate(&self.rt.state) {
                self.settle();
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {label}; requests={} pending_approvals={} approvals={} active_sends={} statuses={:?}",
                self.rt.state.runtime.active_request_count(),
                self.rt.state.pending_approval_decisions.len(),
                self.rt.state.pending_requests.len(),
                self.rt.state.active_sends.len(),
                self.rt.state.export_statuses
            );
            std::thread::sleep(Duration::from_millis(2));
        }
    }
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

fn colors_close(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 0.01
        && (a.g - b.g).abs() < 0.01
        && (a.b - b.b).abs() < 0.01
        && (a.a - b.a).abs() < 0.01
}

fn relative_luminance(color: Color) -> f64 {
    // Rune colors store linear sRGB channels, so WCAG relative luminance is a direct mix.
    0.2126 * f64::from(color.r) + 0.7152 * f64::from(color.g) + 0.0722 * f64::from(color.b)
}

fn contrast_ratio(first: Color, second: Color) -> f64 {
    let first = relative_luminance(first);
    let second = relative_luminance(second);
    let (high, low) = if first >= second {
        (first, second)
    } else {
        (second, first)
    };
    (high + 0.05) / (low + 0.05)
}

fn assert_button_semantics(element: &rune::ElementInfo, visible_label: &str) {
    assert!(
        !element.disabled,
        "visible control must be enabled: {element:?}"
    );
    assert!(
        element.focusable,
        "visible control must be focusable: {element:?}"
    );
    assert!(
        element
            .accessible_name
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty()),
        "control {visible_label:?} must expose a non-empty accessible name: {element:?}"
    );
}

fn focus_ring_painted(rt: &mut Runtime<AppState>, key: &str, expected: Color) -> bool {
    let elements = rt.elements();
    let Some(index) = elements
        .iter()
        .position(|element| element.key.as_deref() == Some(key))
    else {
        return false;
    };
    let frame = rt.frame_snapshot(0.0);
    frame.snapshot.commands.iter().any(|command| {
        matches!(
            command,
            PaintCommand::Outline {
                element_index: Some(element_index),
                width,
                offset,
                color,
                ..
            } if *element_index == index
                && (*width - 2.0).abs() < 0.1
                && (*offset - 2.0).abs() < 0.1
                && colors_close(*color, expected)
        )
    })
}

#[test]
fn accessibility_scene_is_registered_deterministic_isolated_and_complete() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    views::work::reset_saved_work_panels();
    let spec = app_spec();
    assert!(spec.scenes.iter().any(|(name, _)| *name == "accessibility"));
    assert!(
        scenes::SCENES
            .iter()
            .any(|(name, _)| *name == "accessibility")
    );

    let fresh_state = || {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.0.clone();
        let repo_writes_before = state.export_statuses.len();
        scenes::accessibility(&mut state);
        (state, transport, clock, math, repo_writes_before)
    };

    let (state, _transport, _clock, math, _) = fresh_state();
    assert_eq!(state.scene, SceneMode::Workspace);
    assert!(state.startup_suppressed);
    assert!(Arc::ptr_eq(&math, &state.math.0));
    assert!(!state.draft_store.has_repository());
    assert_eq!(state.export_statuses.len(), 0);
    assert_eq!(
        state.selected_thread_id.as_deref(),
        Some("thread-accessibility")
    );
    assert_eq!(
        state
            .selected_snapshot
            .as_ref()
            .map(|snapshot| snapshot.turns.len()),
        Some(1)
    );
    assert!(state.sources_ui.open);
    assert!(
        state
            .turn_state
            .has_pending_approvals("thread-accessibility")
    );
    assert_eq!(state.draft.text, "Keep the review concise.");

    let run_once = |dark: bool| {
        let (mut state, transport, clock, _, _) = fresh_state();
        state.dark = dark;
        state.preferences.theme = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        let rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, dark);
        assert_eq!(transport.total_calls(), 0, "scene must stay offline");
        (rt, transport)
    };

    let (rt, transport) = run_once(false);
    assert_eq!(transport.total_calls(), 0);
    let baseline_mirror = rt.rt.a11y_json();
    let baseline_tree = rt.rt.accessibility_json();
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );

    let item_key = scoped_item_key(
        DEFAULT_SERVER_URL,
        "thread-accessibility",
        "turn-accessibility-saved",
        "item-turn-accessibility-saved-answer",
    );
    assert!(rt.has_key("timeline-composer-input"));
    assert!(rt.has_key(COMPOSER_STOP_KEY));
    assert!(rt.has_key(COMPOSER_SEND_KEY));
    assert!(rt.has_key("timeline-composer-note"));
    assert!(rt.has_key(&approval_action_key(
        "approval-accessibility-write",
        ToolApprovalDecision::Approve
    )));
    assert!(rt.has_key(&drawer_toggle_key(
        DEFAULT_SERVER_URL,
        "thread-accessibility",
        "turn-accessibility-saved"
    )));
    assert!(rt.has_key(&drawer_panel_key(
        DEFAULT_SERVER_URL,
        "thread-accessibility",
        "turn-accessibility-saved"
    )));
    assert!(rt.has_key(&drawer_close_key(
        DEFAULT_SERVER_URL,
        "thread-accessibility",
        "turn-accessibility-saved"
    )));
    assert!(rt.has_key(&source_open_key(
        DEFAULT_SERVER_URL,
        "thread-accessibility",
        "turn-accessibility-saved",
        1
    )));
    assert!(rt.has_key(&item_key));
    let html_prefix = card_prefix(
        "thread-accessibility",
        "turn-accessibility-saved",
        "art-accessibility-checklist",
    );
    let export_key = export_button_key(&html_prefix, ExportFormat::HtmlSource);
    assert!(rt.has_key(&export_key));

    let send = find_by_key(&rt.rt, COMPOSER_SEND_KEY);
    assert_eq!(send.label.as_deref(), Some("Send steering input"));
    assert!(!send.disabled && send.focusable);
    let stop = find_by_key(&rt.rt, COMPOSER_STOP_KEY);
    assert_eq!(stop.label.as_deref(), Some("Stop generating"));
    let approve = find_by_key(
        &rt.rt,
        &approval_action_key(
            "approval-accessibility-write",
            ToolApprovalDecision::Approve,
        ),
    );
    assert_button_semantics(&approve, "Approve");
    assert_eq!(approve.label.as_deref(), Some("Approve"));
    let export = find_by_key(&rt.rt, &export_key);
    assert_button_semantics(&export, "Export .html");
    assert_eq!(export.label.as_deref(), Some("Export .html"));
    let close_sources = find_by_key(
        &rt.rt,
        &drawer_close_key(
            DEFAULT_SERVER_URL,
            "thread-accessibility",
            "turn-accessibility-saved",
        ),
    );
    assert_button_semantics(&close_sources, "Close");
    assert_eq!(close_sources.label.as_deref(), Some("Close sources"));
    let toggle = find_by_key(
        &rt.rt,
        &drawer_toggle_key(
            DEFAULT_SERVER_URL,
            "thread-accessibility",
            "turn-accessibility-saved",
        ),
    );
    assert_button_semantics(&toggle, "1 source");
    assert_eq!(toggle.expanded, Some(true));
    assert_eq!(toggle.label.as_deref(), Some("1 source"));
    let open_source = find_by_key(
        &rt.rt,
        &source_open_key(
            DEFAULT_SERVER_URL,
            "thread-accessibility",
            "turn-accessibility-saved",
            1,
        ),
    );
    assert_button_semantics(&open_source, "Open source 1");
    assert!(
        open_source
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Desktop Accessibility Checklist")
    );

    let text = all_text(&rt.rt);
    for expected in [
        "Accessibility review",
        "Selected",
        "Running",
        "Awaiting approval",
        "Approval required",
        "Approve",
        "Always allow in thread",
        "Deny",
        "Accessibility checklist",
        "Export .html",
        "Open in Browser is unavailable",
        "Sources used in this answer",
        "Desktop Accessibility Checklist",
        "Complete",
    ] {
        assert!(
            text.contains(expected),
            "scene missing visible text {expected:?}:\n{text}"
        );
    }
    assert!(text.contains("Completed"), "{text}");
    assert!(text.contains("Responding"), "{text}");

    let mirror = rt.rt.a11y_json();
    assert!(mirror.contains("Approval required"));
    assert!(mirror.contains("Accessibility checklist"));
    assert!(mirror.contains("Open source 1"));
    let accessibility = rt.rt.accessibility_json().to_string();
    for expected in [
        "\"role\":\"feed\"",
        "Conversation turns",
        "\"role\":\"article\"",
        "Approve",
        "Export .html",
        "Close sources",
    ] {
        assert!(
            accessibility.contains(expected),
            "scene accessibility tree missing {expected:?}"
        );
    }

    let (again, _) = run_once(false);
    assert_eq!(
        again.rt.a11y_json(),
        baseline_mirror,
        "a11y mirror must be deterministic"
    );
    assert_eq!(
        again.rt.accessibility_json(),
        baseline_tree,
        "accessibility tree must be deterministic"
    );

    let (dark, dark_transport) = run_once(true);
    assert_eq!(dark_transport.total_calls(), 0);
    assert!(
        dark.rt.overflow_warnings().is_empty(),
        "{:?}",
        dark.rt.overflow_warnings()
    );
    assert!(
        dark.rt.duplicate_keys().is_empty(),
        "{:?}",
        dark.rt.duplicate_keys()
    );
    let dark_keys = dark
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    let light_keys = rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect::<Vec<_>>();
    assert_eq!(dark_keys, light_keys);
    assert!(dark.rt.a11y_json().contains("Theme: Dark"));
    assert!(rt.rt.a11y_json().contains("Theme: Light"));
}

fn build_keyboard_send_state(
    startup_suppressed: bool,
) -> (AppState, Arc<FakeClock>, Arc<RecordingTransport>) {
    let transport = Arc::new(RecordingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let thread = thread_summary("thread-keyboard-send", "Keyboard send review", None);
    let snapshot = snapshot_of(
        thread.clone(),
        vec![saved_turn(
            "thread-keyboard-send",
            "turn-keyboard-seed",
            "Seed question",
            "Seed answer for keyboard send.",
            Vec::new(),
            Vec::new(),
        )],
    );
    let state = base_state_with_transport(
        transport.clone(),
        clock.clone(),
        Some(thread),
        Some(snapshot),
        startup_suppressed,
    );
    (state, clock, transport)
}

#[test]
fn keyboard_only_send_types_and_submits_from_the_composer_and_skips_disabled_send() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    let (state, clock, transport) = build_keyboard_send_state(true);
    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(transport.total_calls(), 0);

    // Empty composer: Send is disabled, not focusable and never reached by Tab.
    let send = rt.find_by_key(COMPOSER_SEND_KEY);
    assert!(
        send.disabled && !send.focusable,
        "empty Send must be disabled and unfocusable: {send:?}"
    );
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert_eq!(send.description.as_deref(), Some("Type a message to send"));

    let composer = rt.tab_to("Message composer", 80, |focused| {
        focused.role == "textbox" && focused.accessible_name.as_deref() == Some("Message composer")
    });
    assert!(composer.focused && composer.focus_visible);
    assert!(composer.rect[2] > 0.0 && composer.rect[3] > 0.0);

    // Tab from the composer reaches Attach and Verify and must skip the disabled Send.
    let mut seen = Vec::new();
    for _ in 0..3 {
        rt.tab();
        let focused = rt.focused().expect("focus after Tab");
        assert!(!focused.disabled && focused.focusable && !focused.inert);
        assert!(
            focused
                .accessible_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty()),
            "focused control must expose a name: {focused:?}"
        );
        seen.push(
            focused
                .key
                .clone()
                .or(focused.label.clone())
                .unwrap_or_default(),
        );
    }
    assert!(!seen.iter().any(|key| key == COMPOSER_SEND_KEY));
    assert!(seen.iter().any(|key| key == COMPOSER_VERIFY_KEY));
    assert!(seen.iter().any(|key| key == "composer-attach"));

    // Return to the composer, type via keyboard and confirm Send becomes enabled and named.
    rt.tab_to("Message composer", 80, |focused| {
        focused.role == "textbox" && focused.accessible_name.as_deref() == Some("Message composer")
    });
    rt.type_text("Keyboard only send message");
    assert_eq!(rt.rt.state.draft.text, "Keyboard only send message");
    let send = rt.find_by_key(COMPOSER_SEND_KEY);
    assert!(!send.disabled && send.focusable);
    assert_eq!(send.label.as_deref(), Some("Send message"));
    assert_eq!(send.description.as_deref(), Some("Send message (Enter)"));
    assert_button_semantics(&send, "Send");
    assert!(all_text(&rt.rt).contains("Send"));

    rt.press(Key::Enter);
    let intent = rt
        .rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("Enter in composer must emit one submit intent");
    assert_eq!(intent.prompt, "Keyboard only send message");
    assert_eq!(intent.thread_id.as_deref(), Some("thread-keyboard-send"));
    assert_eq!(intent.model_id, MODEL_ID);
    assert_eq!(
        transport.total_calls(),
        0,
        "startup-suppressed fixture stays offline"
    );
}

#[test]
fn keyboard_only_steer_uses_composer_enter_and_skips_disabled_controls() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    let transport = Arc::new(RecordingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let thread = thread_summary("thread-keyboard-steer", "Keyboard steer review", None);
    let snapshot = snapshot_of(thread.clone(), Vec::new());
    let mut state = base_state_with_transport(
        transport.clone(),
        clock.clone(),
        Some(thread),
        Some(snapshot),
        true,
    );
    let live_clock = Arc::new(FakeClock::new(0.0));
    state.turn_state = TurnState::with_clock(live_clock.clone());
    state
        .turn_state
        .accept_turn("thread-keyboard-steer", "Initial steer prompt", MODEL_ID);
    let raw = br#"data: {"type":"turn/started","threadId":"thread-keyboard-steer","turnId":"turn-keyboard-steer-live","clientMessageId":"msg-keyboard-steer-live","route":{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-keyboard-steer","turnId":"turn-keyboard-steer-live","itemId":"item-keyboard-steer-answer","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-keyboard-steer","turnId":"turn-keyboard-steer-live","itemId":"item-keyboard-steer-answer","delta":"Streaming answer ready for a keyboard steer."}

data: {"type":"turn/completed","threadId":"thread-keyboard-steer","turnId":"turn-keyboard-steer-live","status":"completed"}
"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&raw[..], |event| decoded.push(event))
        .expect("steer fixture events parse");
    let keep = decoded.len().saturating_sub(1);
    for (index, event) in decoded.into_iter().take(keep).enumerate() {
        state
            .turn_state
            .apply_event("thread-keyboard-steer", (index + 1) as u64, &event);
    }
    for _ in 0..64 {
        if state.turn_state.next_deadline().is_none() {
            break;
        }
        live_clock.advance(FRAME_SECS);
        state.turn_state.step();
    }
    state
        .running_thread_ids
        .insert("thread-keyboard-steer".to_owned());

    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    let send = rt.find_by_key(COMPOSER_SEND_KEY);
    assert!(send.disabled && !send.focusable);
    assert_eq!(send.label.as_deref(), Some("Send steering input"));
    assert_eq!(
        send.description.as_deref(),
        Some("Type a steering message to send")
    );
    let stop = rt.find_by_key(COMPOSER_STOP_KEY);
    assert!(!stop.disabled && stop.focusable);
    assert_eq!(stop.label.as_deref(), Some("Stop generating"));

    let composer = rt.tab_to("Message composer", 80, |focused| {
        focused.role == "textbox" && focused.accessible_name.as_deref() == Some("Message composer")
    });
    assert!(composer.focus_visible);

    // Tab through composer actions: Stop is reachable; disabled Steer is skipped.
    let mut focused_keys = Vec::new();
    for _ in 0..3 {
        rt.tab();
        let focused = rt.focused().expect("focus after Tab");
        assert!(!focused.disabled && focused.focusable && !focused.inert);
        assert!(
            focused
                .accessible_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty())
        );
        focused_keys.push(focused.key.clone().unwrap_or_default());
    }
    assert!(focused_keys.iter().any(|key| key == COMPOSER_STOP_KEY));
    assert!(focused_keys.iter().any(|key| key == COMPOSER_VERIFY_KEY));
    assert!(!focused_keys.iter().any(|key| key == COMPOSER_SEND_KEY));

    rt.tab_to("Message composer", 80, |focused| {
        focused.role == "textbox" && focused.accessible_name.as_deref() == Some("Message composer")
    });
    rt.type_text("Steer with keyboard only");
    let send = rt.find_by_key(COMPOSER_SEND_KEY);
    assert!(!send.disabled && send.focusable);
    assert_eq!(send.label.as_deref(), Some("Send steering input"));
    assert_eq!(
        send.description.as_deref(),
        Some("Send steering input (Enter)")
    );
    rt.press(Key::Enter);
    let intent = rt
        .rt
        .state
        .last_steer_intent
        .as_ref()
        .expect("Enter in streaming composer must emit a steer intent");
    assert_eq!(intent.prompt, "Steer with keyboard only");
    assert_eq!(intent.thread_id, "thread-keyboard-steer");
    assert_eq!(intent.expected_turn_id, "turn-keyboard-steer-live");
    assert!(rt.rt.state.last_submit_intent.is_none());
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn keyboard_only_approval_decision_skips_pending_buttons_and_shows_status() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    let transport = Arc::new(RecordingTransport::default());
    let gate = Arc::new(Gate::new());
    transport.set_approval_gate(Some(gate.clone()));
    let clock = Arc::new(FakeClock::new(0.0));
    let thread = thread_summary("thread-keyboard-approval", "Keyboard approval review", None);
    let snapshot = snapshot_of(thread.clone(), Vec::new());
    let mut state = base_state_with_transport(
        transport.clone(),
        clock.clone(),
        Some(thread),
        Some(snapshot),
        false,
    );
    let live_clock = Arc::new(FakeClock::new(0.0));
    state.turn_state = TurnState::with_clock(live_clock.clone());
    state.turn_state.accept_turn(
        "thread-keyboard-approval",
        "Approve the fixture write.",
        MODEL_ID,
    );
    let raw = br#"data: {"type":"turn/started","threadId":"thread-keyboard-approval","turnId":"turn-keyboard-approval-live","clientMessageId":"msg-keyboard-approval-live","route":{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-keyboard-approval","turnId":"turn-keyboard-approval-live","itemId":"item-keyboard-approval-answer","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-keyboard-approval","turnId":"turn-keyboard-approval-live","itemId":"item-keyboard-approval-answer","delta":"Waiting for approval before writing the fixture file."}

data: {"type":"tool/approvalRequired","threadId":"thread-keyboard-approval","turnId":"turn-keyboard-approval-live","itemId":"item-keyboard-approval-tool","approvalId":"approval-keyboard-write","server":"filesystem","toolName":"write_file","argsPreview":"{\"path\":\"keyboard.md\"}","reason":"Writes outside the workspace"}

data: {"type":"turn/completed","threadId":"thread-keyboard-approval","turnId":"turn-keyboard-approval-live","status":"completed"}
"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&raw[..], |event| decoded.push(event))
        .expect("approval fixture events parse");
    let keep = decoded.len().saturating_sub(1);
    for (index, event) in decoded.into_iter().take(keep).enumerate() {
        state
            .turn_state
            .apply_event("thread-keyboard-approval", (index + 1) as u64, &event);
    }
    for _ in 0..64 {
        if state.turn_state.next_deadline().is_none() {
            break;
        }
        live_clock.advance(FRAME_SECS);
        state.turn_state.step();
    }
    state
        .awaiting_approval_thread_ids
        .insert("thread-keyboard-approval".to_owned());

    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    let approve_key = approval_action_key("approval-keyboard-write", ToolApprovalDecision::Approve);
    let allow_key = approval_action_key(
        "approval-keyboard-write",
        ToolApprovalDecision::AlwaysAllowSession,
    );
    let deny_key = approval_action_key("approval-keyboard-write", ToolApprovalDecision::Deny);
    for (key, label) in [
        (&approve_key, "Approve"),
        (&allow_key, "Always allow in thread"),
        (&deny_key, "Deny"),
    ] {
        let button = rt.find_by_key(key);
        assert_button_semantics(&button, label);
        assert_eq!(button.label.as_deref(), Some(label));
    }
    assert!(all_text(&rt.rt).contains("Approval required"));

    let focused = rt.tab_to_key(&approve_key, 120);
    assert!(
        focused.focus_visible,
        "keyboard focus ring must be visible on Approve"
    );
    assert!(focus_ring_painted(
        &mut rt.rt,
        &approve_key,
        AnvilKit::kit(false).c.border_focus
    ));
    rt.press(Key::Enter);

    rt.wait_until("approval request in flight", |state| {
        !state.pending_approval_decisions.is_empty()
            && state
                .turn_state
                .turn("thread-keyboard-approval")
                .is_some_and(|live| live.is_approval_resolving("approval-keyboard-write"))
    });
    for key in [&approve_key, &allow_key, &deny_key] {
        let button = rt.find_by_key(key);
        assert!(
            button.disabled && !button.focusable,
            "pending approval button {key} must be disabled and skipped: {button:?}"
        );
    }
    assert!(all_text(&rt.rt).contains("Submitting decision"));
    let pending_focus = rt.focused();
    if let Some(focused) = pending_focus {
        assert!(
            !focused.disabled && !focused.inert && focused.focusable,
            "pending approval must not keep focus on a disabled control: {focused:?}"
        );
    }
    let calls = transport.approval_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "thread-keyboard-approval");
    assert_eq!(calls[0].1, "approval-keyboard-write");
    assert_eq!(
        calls[0].2,
        ResolveToolApprovalRequest {
            decision: ToolApprovalDecision::Approve
        }
    );

    // Tab while pending must not land on any disabled approval button.
    let mut pending_focus = Vec::new();
    for _ in 0..8 {
        rt.tab();
        if let Some(focused) = rt.focused() {
            assert!(!focused.disabled && focused.focusable && !focused.inert);
            assert!(
                focused
                    .accessible_name
                    .as_deref()
                    .is_some_and(|name| !name.trim().is_empty())
            );
            pending_focus.push(focused.key.unwrap_or_default());
        }
    }
    for key in [&approve_key, &allow_key, &deny_key] {
        assert!(!pending_focus.iter().any(|focused| focused == key));
    }

    gate.open();
    rt.wait_until("approval resolved", |state| {
        state.pending_approval_decisions.is_empty()
            && !state
                .turn_state
                .turn("thread-keyboard-approval")
                .is_some_and(|live| live.has_pending_approval("approval-keyboard-write"))
    });
    assert!(!rt.has_key(&approval_action_key(
        "approval-keyboard-write",
        ToolApprovalDecision::Approve
    )));
    assert!(!all_text(&rt.rt).contains("Approval required"));
    assert_eq!(transport.approval_calls().len(), 1);
    if let Some(focused) = rt.focused() {
        assert!(!focused.disabled && !focused.inert && focused.focusable);
        assert!(
            focused
                .accessible_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty()),
            "focus after approval resolution must stay on a named control: {focused:?}"
        );
    }
}

#[test]
fn keyboard_only_source_drawer_navigation_returns_focus_to_citation_or_toggle() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    let transport = Arc::new(CountingTransport::default());
    let opener = Arc::new(RecordingOpener::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let thread = thread_summary(
        "thread-accessibility-sources",
        "Source keyboard review",
        None,
    );
    let turn_id = "turn-accessibility-sources";
    let snapshot = snapshot_of(
        thread.clone(),
        vec![saved_turn(
            "thread-accessibility-sources",
            turn_id,
            "Which source supports the answer?",
            "See [1] for the documented behavior.",
            vec![source_record(
                1,
                "https://docs.example.org/accessibility",
                "Desktop Accessibility Checklist",
                "docs.example.org",
                "Keyboard source navigation fixture.",
            )],
            Vec::new(),
        )],
    );
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    let opener_handle: Arc<dyn ExternalOpener> = opener.clone();
    runtime = runtime.with_opener(opener_handle);
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect source accessibility fixture");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(empty_catalog());
    state.catalog_status = LoadState::Ready;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 19, 0);
    state.selected_thread_id = Some("thread-accessibility-sources".to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = true;

    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, "thread-accessibility-sources", turn_id);
    let toggle_key = drawer_toggle_key(DEFAULT_SERVER_URL, "thread-accessibility-sources", turn_id);
    let close_key = drawer_close_key(DEFAULT_SERVER_URL, "thread-accessibility-sources", turn_id);
    let open_key = source_open_key(
        DEFAULT_SERVER_URL,
        "thread-accessibility-sources",
        turn_id,
        1,
    );
    assert!(
        !rt.has_key(&panel_key),
        "closed drawer must not expose its panel"
    );
    assert!(!rt.has_key(&close_key));
    assert!(!rt.has_key(&open_key));

    // Tab to the citation link (role link, key anvil-cite:1) and open with Enter.
    let citation = rt.tab_to("citation link", 100, |focused| {
        focused.role == "link" && focused.key.as_deref() == Some("anvil-cite:1")
    });
    assert!(citation.focus_visible);
    rt.press(Key::Enter);
    assert!(rt.rt.state.sources_ui.open);
    assert!(rt.has_key(&panel_key));
    assert_eq!(rt.find_by_key(&toggle_key).expanded, Some(true));

    // Tab through the open drawer: toggle, Close, then Open source. Every stop has a visible name.
    let toggle = rt.tab_to_key(&toggle_key, 8);
    assert_button_semantics(&toggle, "1 source");
    assert_eq!(toggle.expanded, Some(true));
    let close = rt.tab_to_key(&close_key, 8);
    assert_button_semantics(&close, "Close");
    assert_eq!(close.label.as_deref(), Some("Close sources"));
    let open = rt.tab_to_key(&open_key, 8);
    assert_button_semantics(&open, "Open source 1");
    assert!(
        open.label
            .as_deref()
            .unwrap_or_default()
            .contains("Desktop Accessibility Checklist")
    );
    assert_eq!(opener.count(), 0, "keyboard focus must not open a browser");

    // Shift+Tab reverses through the same drawer controls.
    rt.shift_tab();
    let back_close = rt.focused().expect("focus after Shift+Tab");
    assert_eq!(back_close.key.as_deref(), Some(close_key.as_str()));
    assert!(back_close.focus_visible);
    rt.shift_tab();
    let back_toggle = rt.focused().expect("focus after second Shift+Tab");
    assert_eq!(back_toggle.key.as_deref(), Some(toggle_key.as_str()));
    assert!(back_toggle.focus_visible);

    // Escape in the drawer closes it and restores focus to the triggering citation inside its turn.
    rt.tab_to_key(&close_key, 8);
    rt.press(Key::Escape);
    assert!(!rt.rt.state.sources_ui.open);
    assert!(!rt.has_key(&panel_key));
    assert!(!rt.has_key(&open_key));
    let restored = rt
        .focused()
        .expect("focus restored to citation after Escape");
    assert_eq!(restored.role, "link");
    assert_eq!(restored.key.as_deref(), Some("anvil-cite:1"));
    assert!(restored.focus_visible);
    let restored_path = restored.path;

    // Open from the toggle button: Tab reaches it while closed, Enter opens with toggle as trigger.
    let toggle_closed = rt.tab_to_key(&toggle_key, 8);
    assert_eq!(toggle_closed.expanded, Some(false));
    rt.press(Key::Enter);
    assert!(rt.has_key(&panel_key));
    assert_eq!(
        rt.rt.state.sources_ui.trigger_key.as_deref(),
        Some(toggle_key.as_str())
    );
    let close = rt.tab_to_key(&close_key, 8);
    assert_button_semantics(&close, "Close");
    rt.press(Key::Escape);
    assert!(!rt.has_key(&panel_key));
    let restored_toggle = rt
        .focused()
        .expect("focus restored to source toggle after Escape");
    assert_eq!(restored_toggle.key.as_deref(), Some(toggle_key.as_str()));
    assert!(restored_toggle.focus_visible);
    assert_eq!(opener.count(), 0);
    let _ = restored_path;

    // Closing via the Close button also restores the citation trigger.
    rt.tab_to("citation link", 100, |focused| {
        focused.role == "link" && focused.key.as_deref() == Some("anvil-cite:1")
    });
    rt.press(Key::Enter);
    let _close = rt.tab_to_key(&close_key, 8);
    rt.press(Key::Enter);
    assert!(!rt.has_key(&panel_key));
    let restored = rt
        .focused()
        .expect("focus restored to citation after Close");
    assert_eq!(restored.key.as_deref(), Some("anvil-cite:1"));
    assert!(restored.focus_visible);
    assert_eq!(opener.count(), 0);
}

#[test]
fn keyboard_only_export_handles_save_dialog_overwrite_cancel_and_confirm() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    let transport = Arc::new(CountingTransport::default());
    let opener = Arc::new(RecordingOpener::default());
    let writer = RecordingWriter::scripted(vec![
        Err(ExportWriteError::AlreadyExists),
        Err(ExportWriteError::AlreadyExists),
        Ok(30),
    ]);
    let clock = Arc::new(FakeClock::new(0.0));
    let thread = thread_summary(
        "thread-accessibility-export",
        "Export keyboard review",
        None,
    );
    let turn_id = "turn-accessibility-export";
    let html = r#"<div class="checklist"><button type="button">Continue</button></div>"#;
    let snapshot = snapshot_of(
        thread.clone(),
        vec![saved_turn(
            "thread-accessibility-export",
            turn_id,
            "Export the checklist.",
            "The HTML checklist is ready for export.",
            Vec::new(),
            vec![artifact_item(
                "item-turn-accessibility-export-artifact",
                turn_id,
                3,
                "art-accessibility-export",
                "text/html",
                "Accessibility checklist",
                html,
            )],
        )],
    );
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
        .with_export_writer(Arc::new(writer.clone()));
    let opener_handle: Arc<dyn ExternalOpener> = opener.clone();
    runtime = runtime.with_opener(opener_handle);
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect export accessibility fixture");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(empty_catalog());
    state.catalog_status = LoadState::Ready;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 19, 0);
    state.selected_thread_id = Some("thread-accessibility-export".to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = true;

    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    let prefix = card_prefix(
        "thread-accessibility-export",
        turn_id,
        "art-accessibility-export",
    );
    let export_key = export_button_key(&prefix, ExportFormat::HtmlSource);
    let overwrite_key = export_overwrite_key(&prefix, ExportFormat::HtmlSource);
    let cancel_key = export_cancel_overwrite_key(&prefix, ExportFormat::HtmlSource);
    let status_key = anvil_desktop::export::export_status_key(&prefix, ExportFormat::HtmlSource);
    let format_scope = export_scope_key(&prefix, ExportFormat::HtmlSource);

    let export = rt.tab_to_key(&export_key, 120);
    assert_button_semantics(&export, "Export .html");
    assert_eq!(export.label.as_deref(), Some("Export .html"));
    assert!(export.focus_visible);
    assert!(focus_ring_painted(
        &mut rt.rt,
        &export_key,
        AnvilKit::kit(false).c.border_focus
    ));
    rt.press(Key::Enter);
    let (kind, options) = rt
        .rt
        .file_dialog()
        .expect("keyboard export must open the save dialog");
    assert_eq!(kind, rune::FileDialogKind::Save);
    assert_eq!(options.title, "Export HTML source");
    assert_eq!(
        options.file_name.as_deref(),
        Some("accessibility-checklist.html")
    );
    let path = PathBuf::from(r"C:\anvil-test-exports\accessibility-checklist.html");
    rt.rt
        .resolve_file_dialog(Some(path.clone()))
        .expect("resolve save dialog");
    rt.wait_until("overwrite confirmation", |state| {
        matches!(
            state.export_statuses.get(&format_scope),
            Some(ExportStatus::NeedsOverwrite { .. })
        )
    });
    let alert = rt.find_by_key(&status_key);
    assert_eq!(alert.role, "alert");
    assert!(
        alert
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("already exists. Overwrite it?")
    );
    assert_eq!(writer.calls().len(), 1);
    assert!(!writer.calls()[0].2, "first write is exclusive");

    // Cancel is reachable by Tab and returns focus to the export control after its row unmounts.
    let cancel = rt.tab_to_key(&cancel_key, 8);
    assert_button_semantics(&cancel, "Cancel");
    rt.press(Key::Enter);
    assert!(!rt.has_key(&overwrite_key));
    assert!(!rt.has_key(&cancel_key));
    assert!(
        !rt.has_key(&status_key),
        "cancelled overwrite status row must unmount"
    );
    let focused_after_cancel = rt.focused().expect("focus after cancelling overwrite");
    assert_eq!(
        focused_after_cancel.key.as_deref(),
        Some(export_key.as_str()),
        "cancelling overwrite should return focus to Export"
    );

    // Confirm overwrite via keyboard: exact bytes written and status announced.
    rt.press(Key::Enter);
    let _ = rt.rt.file_dialog().expect("second save dialog");
    rt.rt
        .resolve_file_dialog(Some(path.clone()))
        .expect("resolve second save dialog");
    rt.wait_until("overwrite confirmation again", |state| {
        matches!(
            state.export_statuses.get(&format_scope),
            Some(ExportStatus::NeedsOverwrite { .. })
        )
    });
    let overwrite = rt.tab_to_key(&overwrite_key, 8);
    assert_button_semantics(&overwrite, "Overwrite");
    rt.press(Key::Enter);
    rt.wait_until("export written", |state| {
        matches!(
            state.export_statuses.get(&format_scope),
            Some(ExportStatus::Written { .. })
        )
    });
    assert!(rt.rt.state.pending_exports.is_empty());
    let calls = writer.calls();
    assert_eq!(calls.len(), 3);
    assert!(!calls[0].2, "first export attempt is exclusive");
    assert!(
        !calls[1].2,
        "cancelled retry is still exclusive until confirmed"
    );
    assert_eq!(calls[2].0, path);
    assert_eq!(calls[2].1, html.as_bytes());
    assert!(calls[2].2, "confirmed overwrite uses the overwrite path");
    let status_key = anvil_desktop::export::export_status_key(&prefix, ExportFormat::HtmlSource);
    let status = rt.find_by_key(&status_key);
    assert_eq!(status.role, "status");
    assert!(
        status
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("Exported accessibility-checklist.html")
    );
    let focused_after_write = rt.focused().expect("focus after export completes");
    assert_eq!(
        focused_after_write.key.as_deref(),
        Some(export_key.as_str()),
        "confirming overwrite should keep focus on Export"
    );
    assert_eq!(opener.count(), 0, "export must not launch the OS opener");
    assert_eq!(transport.total_calls(), 0);
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
}

fn build_switcher_state() -> (AppState, Arc<FakeClock>, Arc<RecordingTransport>) {
    let transport = Arc::new(RecordingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let selected = thread_summary(
        "thread-switcher-a",
        "Switcher review alpha",
        Some("turn-seed"),
    );
    let snapshot = snapshot_of(
        selected.clone(),
        vec![saved_turn(
            "thread-switcher-a",
            "turn-seed",
            "Seed question",
            "Seed answer for switcher modal review.",
            Vec::new(),
            Vec::new(),
        )],
    );
    let mut state = base_state_with_transport(
        transport.clone(),
        clock.clone(),
        Some(selected),
        Some(snapshot),
        true,
    );
    state.threads = Some(vec![
        thread_summary(
            "thread-switcher-a",
            "Switcher review alpha",
            Some("turn-seed"),
        ),
        thread_summary("thread-switcher-b", "Switcher review beta", None),
        thread_summary("thread-switcher-c", "Other notes", None),
    ]);
    (state, clock, transport)
}

fn open_switcher_from_composer(rt: &mut TestRuntime) {
    rt.tab_to("Message composer", 80, |focused| {
        focused.role == "textbox" && focused.accessible_name.as_deref() == Some("Message composer")
    });
    rt.press_mods(
        Key::Command('k'),
        Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    );
    assert!(rt.rt.state.switcher.open);
}

#[test]
fn quick_switcher_modal_traps_tab_shift_tab_and_escape_restores_focus() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    let (state, clock, transport) = build_switcher_state();
    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert!(
        rt.rt.a11y_json().contains("Message composer"),
        "pre-open composer mirror: {}",
        rt.rt.a11y_json()
    );

    open_switcher_from_composer(&mut rt);
    let dialog = rt.find_by_key(SWITCHER_DIALOG_KEY);
    assert_eq!(dialog.role, "dialog");
    assert_eq!(dialog.label.as_deref(), Some("Quick switcher"));
    let dialog_path = dialog.path.clone();
    let dialog_prefix = format!("{dialog_path}/");
    let focused = rt.focused().expect("switcher search focus");
    assert_eq!(focused.role, "textbox");
    assert_eq!(
        focused.accessible_name.as_deref(),
        Some("Search conversations")
    );
    assert!(
        focused.key.as_deref() == Some(SWITCHER_SEARCH_KEY) || focused.path.ends_with("/input")
    );
    assert!(
        focused.path.starts_with(&dialog_prefix),
        "initial focus must be inside modal dialog: {}",
        focused.path
    );
    let tree = rt.rt.accessibility_json().to_string();
    assert!(tree.contains("Quick switcher"));
    assert!(
        !tree.contains("Message composer"),
        "background workspace must be inert/hidden from assistive tech while modal is open"
    );
    let elements = rt.rt.elements();
    let background_keys = [
        COMPOSER_INPUT_KEY,
        COMPOSER_SEND_KEY,
        COMPOSER_VERIFY_KEY,
        MODEL_PICKER_TRIGGER_KEY,
        MEMORY_MODE_TRIGGER_KEY,
    ];
    for key in background_keys {
        if let Some(element) = elements
            .iter()
            .find(|element| element.key.as_deref() == Some(key))
        {
            // Background elements may still exist for painting but must not be reachable/inert.
            assert!(
                element.inert || !element.focusable,
                "background control {key} must be inert or unfocusable under modal: {element:?}"
            );
        }
    }

    // Tab and Shift+Tab remain inside the modal dialog and never focus background controls.
    let mut tabbed = Vec::new();
    for _ in 0..12 {
        rt.tab();
        let focused = rt.focused().expect("modal focus after Tab");
        assert!(
            focused.path == dialog_path || focused.path.starts_with(&dialog_prefix),
            "Tab escaped modal to {}",
            focused.path
        );
        assert!(!focused.disabled && focused.focusable && !focused.inert);
        assert!(
            focused
                .accessible_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty())
        );
        assert!(focused.focus_visible);
        tabbed.push(focused.key.unwrap_or_default());
    }
    assert!(
        tabbed.iter().any(|key| key == SWITCHER_CLOSE_KEY),
        "Tab cycle must reach the Close button: {tabbed:?}"
    );
    assert!(
        tabbed
            .iter()
            .any(|key| key == SWITCHER_SEARCH_KEY || key == "input"),
        "Tab cycle must include Search: {tabbed:?}"
    );
    for key in &tabbed {
        assert!(
            !background_keys.contains(&key.as_str()),
            "background control {key} received focus under modal"
        );
    }
    let mut back = Vec::new();
    for _ in 0..12 {
        rt.shift_tab();
        let focused = rt.focused().expect("modal focus after Shift+Tab");
        assert!(
            focused.path == dialog_path || focused.path.starts_with(&dialog_prefix),
            "Shift+Tab escaped modal to {}",
            focused.path
        );
        assert!(!focused.disabled && focused.focusable && !focused.inert);
        assert!(focused.focus_visible);
        back.push(focused.key.unwrap_or_default());
    }
    assert!(
        back.iter().any(|key| key == SWITCHER_CLOSE_KEY),
        "Shift+Tab cycle must reach Close: {back:?}"
    );

    // Arrow navigation selects options; Escape dismisses and restores the composer focus.
    rt.press(Key::Down);
    assert_eq!(
        rt.rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-switcher-b")
    );
    let option = rt.find_by_key(&switcher_option_key("thread-switcher-b"));
    assert_eq!(option.role, "option");
    assert!(
        option
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("Selected conversation"),
        "arrow selection must announce the selected option: {option:?}"
    );
    assert!(rt.rt.a11y_json().contains("Selected conversation"));
    rt.press(Key::Escape);
    assert!(!rt.rt.state.switcher.open);
    assert!(!rt.has_key(SWITCHER_DIALOG_KEY));
    let restored = rt.focused().expect("focus returns after Escape");
    assert_eq!(restored.role, "textbox");
    assert_eq!(
        restored.accessible_name.as_deref(),
        Some("Message composer")
    );
    assert!(restored.focus_visible);
    let accesskit_tree = rt.rt.accessibility_json().to_string();
    assert!(
        accesskit_tree.contains("Message composer"),
        "restored native accessibility tree missing composer"
    );
    // Rune's web DOM mirror intentionally omits the actively focused text field so the bridge's
    // active field is the sole textbox; the restored background mirror must still include the
    // workspace and drop the dismissed modal.
    let mirror = rt.rt.a11y_json();
    assert!(
        mirror.contains("Conversation transcript"),
        "mirror={mirror}"
    );
    assert!(
        !mirror.contains("Quick switcher"),
        "dismissed modal remained in mirror: {mirror}"
    );
    assert!(
        rt.rt
            .elements()
            .iter()
            .all(|element| element.role != "dialog" && element.role != "alertdialog")
    );
    assert_eq!(transport.total_calls(), 0);

    // Selecting a thread via keyboard also closes the modal and restores focus to composer.
    open_switcher_from_composer(&mut rt);
    rt.press(Key::Down);
    rt.press(Key::Enter);
    assert!(!rt.rt.state.switcher.open);
    assert_eq!(
        rt.rt.state.selected_thread_id.as_deref(),
        Some("thread-switcher-b")
    );
    let restored = rt.focused().expect("focus returns after Enter selection");
    assert_eq!(restored.role, "textbox");
    assert_eq!(
        restored.accessible_name.as_deref(),
        Some("Message composer")
    );
    assert!(restored.focus_visible);
    assert_eq!(
        transport.call_names(),
        vec!["get_thread_snapshot".to_owned()],
        "selecting a thread may load its snapshot but must not call external services"
    );
}

#[test]
fn disabled_hidden_controls_are_skipped_and_key_controls_have_visible_names() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    views::work::reset_saved_work_panels();
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    let mut state = AppState::with_runtime(runtime);
    scenes::accessibility(&mut state);
    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(transport.total_calls(), 0);

    // Closed overlays and disabled controls are not present/focusable until available.
    let chrome_keys = [
        MODEL_PICKER_TRIGGER_KEY,
        MEMORY_MODE_TRIGGER_KEY,
        MCP_SETTINGS_TRIGGER_KEY,
        SETTINGS_TRIGGER_KEY,
        "theme-toggle",
        "memory-inspector-trigger",
        "copilot-trigger",
    ];
    for key in chrome_keys {
        let element = rt.find_by_key(key);
        assert_button_semantics(&element, key);
        assert!(
            element
                .accessible_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty()),
            "{key} must have a name"
        );
        assert!(element.label.is_some() || element.accessible_name.is_some());
        let _ = element.description;
    }
    assert!(
        rt.find_by_key("theme-toggle")
            .accessible_name
            .as_deref()
            .unwrap_or_default()
            .contains("Theme: Light")
    );
    assert!(
        rt.find_by_key(MODEL_PICKER_TRIGGER_KEY)
            .accessible_name
            .as_deref()
            .unwrap_or_default()
            .contains("Choose model")
    );
    assert!(
        rt.find_by_key(MEMORY_MODE_TRIGGER_KEY)
            .accessible_name
            .as_deref()
            .unwrap_or_default()
            .contains("Memory mode")
    );

    // Collect the first Tab stops and assert every stop is a visible, enabled, named control.
    let mut keys = Vec::new();
    for _ in 0..40 {
        rt.tab();
        let focused = rt.focused().expect("Tab must land on a control");
        assert!(
            focused.focusable,
            "focused control must be focusable: {focused:?}"
        );
        assert!(
            !focused.disabled,
            "disabled control must never receive focus: {focused:?}"
        );
        assert!(
            !focused.inert,
            "inert control must never receive focus: {focused:?}"
        );
        assert!(
            focused.opacity > 0.0,
            "hidden control must not receive focus: {focused:?}"
        );
        assert!(
            focused.rect[2] > 0.0 && focused.rect[3] > 0.0,
            "focused control must have a visible rect: {focused:?}"
        );
        assert!(
            focused
                .accessible_name
                .as_deref()
                .is_some_and(|name| !name.trim().is_empty()),
            "focused control must expose a visible/accessible name: {focused:?}"
        );
        assert!(
            focused.focus_visible,
            "keyboard focus must be visible: {focused:?}"
        );
        keys.push(focused.key.or(focused.label).unwrap_or_default());
    }
    assert!(keys.iter().any(|key| key == MODEL_PICKER_TRIGGER_KEY));
    assert!(
        keys.iter()
            .any(|key| key == "thread-row-thread-accessibility")
    );
    assert!(
        keys.iter()
            .any(|key| key == COMPOSER_INPUT_KEY || key == "input")
    );
    assert!(
        !keys.iter().any(|key| key == RECONCILE_RETRY_KEY),
        "absent reconciliation retry must not be a tab stop"
    );
    assert!(
        rt.rt
            .elements()
            .iter()
            .all(|element| !element.focused || (!element.disabled && !element.inert)),
        "no disabled or inert element may retain focus"
    );
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );

    // Non-color status is present in visible text/labels/descriptions.
    let text = all_text(&rt.rt);
    for expected in [
        "Selected",
        "Running",
        "Awaiting approval",
        "Approval required",
        "Approve",
        "Always allow in thread",
        "Deny",
        "Complete",
        "Export .html",
        "Cited",
        "Sources used in this answer",
        "Open in Browser is unavailable",
    ] {
        assert!(
            text.contains(expected),
            "visible non-color status missing {expected:?}"
        );
    }
    let note = rt.find_by_key(COMPOSER_NOTE_KEY);
    assert_eq!(note.role, "status");
    assert!(
        note.text
            .as_deref()
            .unwrap_or_default()
            .contains("Anvil is responding")
    );
    let verify = rt.find_by_key(COMPOSER_VERIFY_KEY);
    assert_eq!(verify.label.as_deref(), Some("Turn verification on"));
    assert!(
        verify
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("Fact-check pass off")
    );
    assert!(all_text(&rt.rt).contains("Verify: Off"));
    assert!(
        all_text(&rt.rt).contains("Waiting for approval")
            || all_text(&rt.rt).contains("Approval required")
    );
}

#[test]
fn memory_mode_menu_keyboard_open_focuses_selected_option_and_escape_restores_trigger() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    views::work::reset_saved_work_panels();
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    let mut state = AppState::with_runtime(runtime);
    scenes::accessibility(&mut state);
    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);

    let trigger = rt.tab_to_key(MEMORY_MODE_TRIGGER_KEY, 12);
    assert!(trigger.focus_visible);
    rt.press(Key::Enter);
    assert!(rt.rt.state.memory_mode_menu_open);
    let selected_key = memory_mode_option_key(rt.rt.state.active_memory_mode());
    let focused = rt.focused().expect("memory menu focus");
    assert_eq!(
        focused.key.as_deref(),
        Some(selected_key.as_str()),
        "opening the memory mode menu must move focus to the selected option"
    );
    assert!(focused.focus_visible && focused.focusable && !focused.disabled);
    assert!(
        focused
            .accessible_name
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty())
    );

    // Tab and Shift+Tab move through the option buttons, and Escape restores the trigger.
    rt.tab();
    let next = rt.focused().expect("next memory mode option");
    assert_ne!(next.key.as_deref(), Some(selected_key.as_str()));
    assert!(next.focus_visible);
    assert!(
        next.key
            .as_deref()
            .is_some_and(|key| key.starts_with("memory-mode-option-"))
    );
    rt.shift_tab();
    let back = rt.focused().expect("back to selected option");
    assert_eq!(back.key.as_deref(), Some(selected_key.as_str()));
    rt.press(Key::Escape);
    assert!(!rt.rt.state.memory_mode_menu_open);
    let restored = rt.focused().expect("memory trigger restored");
    assert_eq!(restored.key.as_deref(), Some(MEMORY_MODE_TRIGGER_KEY));
    assert!(restored.focus_visible);
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn long_chat_virtualized_accessibility_exposes_feed_positions_and_reachable_tail() {
    let _guard = lock_accessibility_test();
    views::work::reset_saved_work_panels();
    reset_artifact_card_state();
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    let mut state = AppState::with_runtime(runtime);
    scenes::long_chat(&mut state);
    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(transport.total_calls(), 0);
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );

    let mounted = rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| key.starts_with("timeline-turn-turn-thread-perf-long-"))
        .collect::<Vec<_>>();
    assert!(
        !mounted.is_empty() && mounted.len() < 80,
        "mounted rows: {mounted:?}"
    );
    assert!(!rt.has_key("timeline-turn-turn-thread-perf-long-1"));
    assert!(rt.has_key("timeline-turn-turn-thread-perf-long-1000"));
    assert!(rt.has_key("timeline-turn-turn-perf-live"));

    let tree = rt.rt.accessibility_json().to_string();
    assert!(tree.contains("Conversation turns"));
    assert!(tree.contains("\"role\":\"feed\""));
    assert!(tree.contains("\"setSize\":1000"));
    assert!(tree.contains("\"position\":1000"));
    assert!(tree.contains("\"role\":\"article\""));
    let tail_article = rt.find_by_key("timeline-turn-turn-thread-perf-long-1000");
    assert_eq!(tail_article.role, "article");
    let tail_copy = answer_copy_key("thread-perf-long", "turn-thread-perf-long-1000");
    assert_button_semantics(&rt.find_by_key(&tail_copy), "Copy answer");
    assert!(all_text(&rt.rt).contains("Turn 1000 links to"));

    // Tab reaches the mounted tail action and keeps visible keyboard focus/naming.
    let copy = rt.tab_to_key(&tail_copy, 220);
    assert!(copy.focus_visible);
    assert!(!copy.disabled && !copy.inert);
    assert!(
        copy.accessible_name
            .as_deref()
            .is_some_and(|name| !name.trim().is_empty())
    );
    assert_eq!(copy.label.as_deref(), Some("Copy answer"));

    // Jumping deep into history mounts the target row while keeping feed position metadata.
    let deep_key = "timeline-turn-turn-thread-perf-long-100";
    rt.rt
        .update(|_state, tx| tx.scroll_into_view(deep_key.to_owned()));
    for _ in 0..30 {
        rt.frame();
    }
    rt.settle();
    assert!(rt.has_key(deep_key));
    assert!(all_text(&rt.rt).contains("fn turn_100"));
    let tree = rt.rt.accessibility_json().to_string();
    assert!(tree.contains("\"setSize\":1000"));
    assert!(tree.contains("\"position\":100"));
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
}

#[test]
fn layouts_light_dark_default_enlarged_keep_focus_order_visibility_and_no_overflow() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    views::work::reset_saved_work_panels();
    let render_state = |dark: bool, scale: u16| {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        let mut state = AppState::with_runtime(runtime);
        scenes::accessibility(&mut state);
        state.dark = dark;
        state.preferences = Preferences {
            theme: if dark {
                ThemePreference::Dark
            } else {
                ThemePreference::Light
            },
            text_scale_percent: scale,
            server_url: None,
        };
        (state, clock, transport)
    };

    for (size, label) in [
        (DEFAULT_WINDOW_SIZE, "wide 1024x720"),
        ((720.0, 640.0), "compact 720x640"),
        ((480.0, 720.0), "compact 480x720"),
    ] {
        for scale in [100u16, 120u16] {
            for dark in [false, true] {
                let (state, clock, transport) = render_state(dark, scale);
                let mut rt = TestRuntime::new(state, clock, size, dark);
                let case = format!("{label} scale={scale}% dark={dark}");
                assert_eq!(transport.total_calls(), 0, "{case} made network calls");
                assert!(
                    rt.rt.overflow_warnings().is_empty(),
                    "{case} overflowed: {:?}",
                    rt.rt.overflow_warnings()
                );
                assert!(
                    rt.rt.duplicate_keys().is_empty(),
                    "{case} duplicate keys: {:?}",
                    rt.rt.duplicate_keys()
                );
                let zoom = f32::from(scale) / 100.0;
                assert!(
                    (rt.rt.zoom() - zoom).abs() < 0.001,
                    "{case} zoom={}",
                    rt.rt.zoom()
                );
                let logical_width = size.0 / zoom;
                let logical_height = size.1 / zoom;

                // Primary top-bar and composer controls remain inside the logical viewport.
                for key in [
                    MODEL_PICKER_TRIGGER_KEY,
                    MEMORY_MODE_TRIGGER_KEY,
                    SETTINGS_TRIGGER_KEY,
                    "theme-toggle",
                    COMPOSER_INPUT_KEY,
                    COMPOSER_VERIFY_KEY,
                    COMPOSER_SEND_KEY,
                    COMPOSER_STOP_KEY,
                ] {
                    let element = rt.find_by_key(key);
                    assert!(
                        element.rect[2] > 0.0 && element.rect[3] > 0.0,
                        "{case}: {key} must be visible: {:?}",
                        element.rect
                    );
                    assert!(
                        element.rect[0] >= -0.5
                            && element.rect[0] + element.rect[2] <= logical_width + 0.5
                            && element.rect[1] >= -0.5
                            && element.rect[1] + element.rect[3] <= logical_height + 0.5,
                        "{case}: {key} escaped viewport {logical_width}x{logical_height}: {:?}",
                        element.rect
                    );
                }
                let composer = rt.find_by_key("timeline-composer");
                assert!(
                    composer.rect[0] >= -0.5
                        && composer.rect[0] + composer.rect[2] <= logical_width + 0.5,
                    "{case}: composer escaped width {logical_width}: {:?}",
                    composer.rect
                );

                // Focus order is deterministic, keyboard-visible and never lands on hidden controls.
                let mut order = Vec::new();
                for _ in 0..60 {
                    rt.tab();
                    let focused = rt.focused().expect("Tab must focus a control");
                    assert!(
                        !focused.disabled && focused.focusable && !focused.inert,
                        "{case}: {focused:?}"
                    );
                    assert!(
                        focused.focus_visible,
                        "{case}: focus ring not visible on {focused:?}"
                    );
                    assert!(
                        focused
                            .accessible_name
                            .as_deref()
                            .is_some_and(|name| !name.trim().is_empty()),
                        "{case}: focused control has no accessible name: {focused:?}"
                    );
                    assert!(
                        focused.visible[2] > 0.0 && focused.visible[3] > 0.0,
                        "{case}: focused control is clipped/hidden: {focused:?}"
                    );
                    order.push((
                        focused.key.or(focused.label).unwrap_or_default(),
                        focused.role.to_owned(),
                    ));
                }
                assert!(
                    order.iter().any(|(key, _)| key == MODEL_PICKER_TRIGGER_KEY),
                    "{case}"
                );
                assert!(
                    order
                        .iter()
                        .any(|(key, _)| key == COMPOSER_INPUT_KEY || key == "input"),
                    "{case}"
                );
                if size.0 <= 480.0 {
                    assert!(
                        !order.iter().any(|(key, _)| {
                            key == "thread-row-thread-accessibility"
                                || key == "new-chat"
                                || key.starts_with("thread-actions-")
                        }),
                        "{case}: controls in the suppressed sidebar must not receive Tab focus: {order:?}"
                    );
                    let model_title = rt.find_by_key("model-trigger-title");
                    let visible_title = model_title.text.as_deref().unwrap_or_default();
                    assert!(
                        visible_title == "Deepseek" || visible_title == "Deepseek v4.1 Flash",
                        "{case}: compact model trigger must keep a readable visible identity, got {visible_title:?}"
                    );
                    assert!(
                        !model_title.text_cut,
                        "{case}: compact model title must not be cut"
                    );
                    assert!(
                        rt.find_by_key(MODEL_PICKER_TRIGGER_KEY)
                            .accessible_name
                            .as_deref()
                            .unwrap_or_default()
                            .contains("Deepseek v4.1 Flash"),
                        "{case}: full model name must stay in the accessible name"
                    );
                }

                // Light/dark must keep the same focus order for the same layout and scale.
                let (other_dark_state, other_clock, _) = render_state(!dark, scale);
                let mut other = TestRuntime::new(other_dark_state, other_clock, size, !dark);
                let mut other_order = Vec::new();
                for _ in 0..60 {
                    other.tab();
                    let focused = other.focused().expect("Tab must focus a control");
                    other_order.push((
                        focused.key.or(focused.label).unwrap_or_default(),
                        focused.role.to_owned(),
                    ));
                }
                assert_eq!(
                    order, other_order,
                    "{case}: focus order differs between themes"
                );
            }
        }
    }
}

#[test]
fn reduced_motion_settles_without_decorative_animation_frames_and_focus_remains_visible() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    views::work::reset_saved_work_panels();
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    let mut state = AppState::with_runtime(runtime);
    scenes::accessibility(&mut state);
    let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, false);
    rt.rt.set_system_reduced_motion(true);
    rt.frame();
    rt.settle();
    assert!(
        !rt.rt.animating(),
        "reduced motion must not leave animations running"
    );
    assert!(rt.rt.elements().iter().all(|element| !element.revealing));

    // Theme toggle, modal open/close and focus traversal remain immediate and visible.
    let theme = rt.tab_to_key("theme-toggle", 20);
    assert!(theme.focus_visible);
    rt.rt.key(KeyEvent::from(Key::Enter));
    rt.rt.key_up(KeyEvent::from(Key::Enter));
    for frame in 0..12 {
        rt.frame();
        assert!(
            !rt.rt.animating(),
            "theme change under reduced motion animated on frame {frame}"
        );
        assert!(rt.rt.elements().iter().all(|element| !element.revealing));
    }
    rt.settle();
    assert!(rt.rt.state.dark);
    assert!(
        !rt.rt.animating(),
        "theme change under reduced motion must snap"
    );
    assert!(rt.rt.elements().iter().all(|element| !element.revealing));

    let composer = rt.tab_to("Message composer", 100, |focused| {
        focused.role == "textbox" && focused.accessible_name.as_deref() == Some("Message composer")
    });
    assert!(composer.focus_visible);
    let chord = KeyEvent {
        key: Key::Command('k'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    };
    rt.rt.key(chord.clone());
    rt.rt.key_up(chord);
    for frame in 0..12 {
        rt.frame();
        assert!(
            !rt.rt.animating(),
            "modal open under reduced motion animated on frame {frame}"
        );
    }
    assert!(rt.rt.state.switcher.open);
    rt.settle();
    assert!(
        !rt.rt.animating(),
        "modal open under reduced motion must not animate"
    );
    rt.rt.key(KeyEvent::from(Key::Escape));
    rt.rt.key_up(KeyEvent::from(Key::Escape));
    for frame in 0..12 {
        rt.frame();
        assert!(
            !rt.rt.animating(),
            "modal close under reduced motion animated on frame {frame}"
        );
    }
    assert!(!rt.rt.state.switcher.open);
    rt.settle();
    assert!(
        !rt.rt.animating(),
        "modal close under reduced motion must not animate"
    );
    let restored = rt.focused().expect("focus restored");
    assert_eq!(
        restored.accessible_name.as_deref(),
        Some("Message composer")
    );
    assert!(restored.focus_visible);
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn theme_tokens_meet_wcag_contrast_in_light_and_dark() {
    for dark in [false, true] {
        let tokens = AnvilKit::tokens(dark);
        let text_pairs = [
            (
                "foreground/background",
                tokens.foreground,
                tokens.background,
            ),
            ("foreground/card", tokens.foreground, tokens.card),
            (
                "secondary/background",
                tokens.text_secondary,
                tokens.background,
            ),
            ("secondary/card", tokens.text_secondary, tokens.card),
            (
                "secondary/sunken",
                tokens.text_secondary,
                tokens.surface_sunken,
            ),
            (
                "faint/background",
                tokens.muted_foreground,
                tokens.background,
            ),
            ("faint/card", tokens.muted_foreground, tokens.card),
            ("faint/muted", tokens.muted_foreground, tokens.muted),
            (
                "faint/sunken",
                tokens.muted_foreground,
                tokens.surface_sunken,
            ),
            ("brand/background", tokens.brand, tokens.background),
            ("brand/card", tokens.brand, tokens.card),
            ("brand/accent", tokens.brand, tokens.accent),
            (
                "brand_fg/brand_fill",
                tokens.brand_foreground,
                tokens.brand_fill,
            ),
            ("warning/background", tokens.warning, tokens.background),
            ("warning/card", tokens.warning, tokens.card),
            (
                "destructive/background",
                tokens.destructive,
                tokens.background,
            ),
            ("destructive/card", tokens.destructive, tokens.card),
            (
                "destructive_fg/destructive",
                tokens.destructive_foreground,
                tokens.destructive,
            ),
            ("emerald/background", tokens.emerald, tokens.background),
            ("emerald/card", tokens.emerald, tokens.card),
        ];
        for (label, foreground, background) in text_pairs {
            let ratio = contrast_ratio(foreground, background);
            assert!(
                ratio >= 4.5,
                "dark={dark} {label} contrast {ratio:.2} is below 4.5"
            );
        }
        for (label, foreground, background) in [
            ("focus ring/background", tokens.ring, tokens.background),
            ("focus ring/card", tokens.ring, tokens.card),
            ("focus ring/sunken", tokens.ring, tokens.surface_sunken),
            ("border/background", tokens.border, tokens.background),
        ] {
            let ratio = contrast_ratio(foreground, background);
            let minimum = if label.starts_with("focus") { 3.0 } else { 1.2 };
            assert!(
                ratio >= minimum,
                "dark={dark} {label} contrast {ratio:.2} is below {minimum}"
            );
        }
    }
}

#[test]
fn rendered_key_text_and_focus_colors_keep_contrast_and_visible_names() {
    let _guard = lock_accessibility_test();
    reset_artifact_card_state();
    views::work::reset_saved_work_panels();
    for dark in [false, true] {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        let mut state = AppState::with_runtime(runtime);
        scenes::accessibility(&mut state);
        state.dark = dark;
        state.preferences.theme = if dark {
            ThemePreference::Dark
        } else {
            ThemePreference::Light
        };
        let mut rt = TestRuntime::new(state, clock, DEFAULT_WINDOW_SIZE, dark);
        let tokens = AnvilKit::tokens(dark);
        let note = rt.find_by_key(COMPOSER_NOTE_KEY);
        let note_color = note.text_color.expect("composer note text color");
        let note_bg = tokens.card;
        assert!(
            contrast_ratio(note_color, note_bg) >= 4.5,
            "dark={dark} composer note contrast {:.2}",
            contrast_ratio(note_color, note_bg)
        );
        assert!(
            note.accessible_name
                .as_deref()
                .or(note.text.as_deref())
                .is_some()
        );
        let approval_card = rt.find_by_key("timeline-approval-approval-accessibility-write");
        assert!(
            approval_card
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Tool approval required")
        );
        let heading = rt.find_by_key("timeline-approval-heading-approval-accessibility-write");
        let heading_color = heading.text_color.expect("approval heading color");
        assert!(
            contrast_ratio(heading_color, tokens.card) >= 4.5,
            "dark={dark} approval heading contrast {:.2}",
            contrast_ratio(heading_color, tokens.card)
        );
        let model = rt.tab_to_key(MODEL_PICKER_TRIGGER_KEY, 12);
        assert!(model.focus_visible);
        assert!(focus_ring_painted(
            &mut rt.rt,
            MODEL_PICKER_TRIGGER_KEY,
            tokens.ring
        ));
        assert!(rt.rt.a11y_json().contains("Accessibility review"));
    }
}
