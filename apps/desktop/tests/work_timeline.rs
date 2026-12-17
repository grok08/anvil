use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, AttemptOutcome, AttemptRecord, AttemptRecordedEvent, AttemptSubsystem,
    ItemDisplayRole, ItemEnvelope, ItemStartedEvent, ReasoningSummaryDeltaEvent,
    ToolOutputDeltaEvent, TurnCompletedEvent, TurnCompletionStatus, TurnEnvelope, TurnError,
    TurnEvent, TurnItemKind, TurnStage, TurnStageEvent, TurnStartedEvent,
};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::protocol::route::{
    AnswerShape, EffortTier, MemoryDepth, RouteDecision, TaskType,
};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, app, app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::theme::AnvilKit;
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::views::work::{
    attempt_key, body_key, collapsed_failure_key, detail_key, effort_key, label_key,
    reset_saved_work_panels, scoped_work_prefix, section_key, skill_key, status_key, summary_key,
    toggle_key, tool_key, work_item_key,
};
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Color, Env, Key, KeyEvent, Mods, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";

fn lock_work_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Default)]
struct CountingTransport {
    calls: AtomicUsize,
}

impl CountingTransport {
    fn bump(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }

    fn total_calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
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
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "work timeline and scene tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "work timeline and scene tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "work timeline and scene tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "work timeline and scene tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "work timeline and scene tests must not perform network calls",
        })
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
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn item_record(
    id: &str,
    turn_id: &str,
    seq: u32,
    role: ItemDisplayRole,
    kind: TurnItemKind,
    text: &str,
    summary_index: Option<u32>,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role,
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn route() -> RouteDecision {
    RouteDecision {
        task_type: TaskType::DeepResearch,
        effort: EffortTier::Deep,
        answer_shape: AnswerShape::StructuredGuide,
        needs_web_search: true,
        search_queries: vec!["work timeline expansion".to_owned()],
        needs_code_sandbox: true,
        memory_depth: MemoryDepth::FullCurated,
        candidate_skill_names: vec!["research-brief".to_owned(), "source-check".to_owned()],
        should_clarify: false,
    }
}

fn base_state(
    thread_id: &str,
    snapshot: ThreadSnapshot,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.dark = dark;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![snapshot.thread.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_thread_id = Some(thread_id.to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = true;
    (state, clock, transport)
}

fn live_state(
    thread_id: &str,
    prompt: &str,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let summary = thread_summary(thread_id, "Live work timeline test", None);
    let snapshot = ThreadSnapshot {
        thread: summary,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let (mut state, clock, transport) = base_state(thread_id, snapshot, dark);
    state.turn_state.accept_turn(thread_id, prompt, MODEL_ID);
    (state, clock, transport)
}

fn saved_state(
    thread_id: &str,
    turn: TurnRecord,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let summary = thread_summary(thread_id, "Saved work timeline test", Some(&turn.id));
    let turn_id = turn.id.clone();
    let snapshot = ThreadSnapshot {
        thread: summary,
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id],
    };
    base_state(thread_id, snapshot, dark)
}

fn item_envelope(thread_id: &str, turn_id: &str, item_id: &str) -> ItemEnvelope {
    ItemEnvelope {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
        item_id: item_id.to_owned(),
    }
}

fn turn_envelope(thread_id: &str, turn_id: &str) -> TurnEnvelope {
    TurnEnvelope {
        thread_id: thread_id.to_owned(),
        turn_id: turn_id.to_owned(),
    }
}

fn ev_turn_started(thread_id: &str, turn_id: &str, route: RouteDecision) -> TurnEvent {
    TurnEvent::TurnStarted(TurnStartedEvent {
        envelope: turn_envelope(thread_id, turn_id),
        client_message_id: format!("msg-{turn_id}"),
        resolved_model_id: Some(MODEL_ID.to_owned()),
        escalated_from_model_id: None,
        route,
    })
}

fn ev_stage(thread_id: &str, turn_id: &str, stage: TurnStage, detail: Option<&str>) -> TurnEvent {
    TurnEvent::TurnStage(TurnStageEvent {
        envelope: turn_envelope(thread_id, turn_id),
        stage,
        detail: detail.map(str::to_owned),
    })
}

fn ev_item_started(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    role: ItemDisplayRole,
    kind: TurnItemKind,
) -> TurnEvent {
    TurnEvent::ItemStarted(ItemStartedEvent {
        envelope: item_envelope(thread_id, turn_id, item_id),
        role,
        item_kind: kind,
    })
}

fn ev_reasoning(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    index: u32,
    delta: &str,
) -> TurnEvent {
    TurnEvent::ReasoningSummaryDelta(ReasoningSummaryDeltaEvent {
        envelope: item_envelope(thread_id, turn_id, item_id),
        summary_index: index,
        delta: delta.to_owned(),
    })
}

fn ev_tool_output(thread_id: &str, turn_id: &str, item_id: &str, delta: &str) -> TurnEvent {
    TurnEvent::ToolOutputDelta(ToolOutputDeltaEvent {
        envelope: item_envelope(thread_id, turn_id, item_id),
        delta: delta.to_owned(),
    })
}

fn ev_answer(thread_id: &str, turn_id: &str, item_id: &str, delta: &str) -> TurnEvent {
    TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: item_envelope(thread_id, turn_id, item_id),
        delta: delta.to_owned(),
    })
}

fn ev_attempt(
    thread_id: &str,
    turn_id: &str,
    subsystem: AttemptSubsystem,
    target: &str,
    outcome: AttemptOutcome,
    reason: Option<&str>,
    duration_ms: f64,
) -> TurnEvent {
    TurnEvent::AttemptRecorded(AttemptRecordedEvent {
        envelope: turn_envelope(thread_id, turn_id),
        attempt: AttemptRecord {
            subsystem,
            target: target.to_owned(),
            outcome,
            reason: reason.map(str::to_owned),
            duration_ms,
        },
    })
}

fn ev_completed(
    thread_id: &str,
    turn_id: &str,
    status: TurnCompletionStatus,
    error: Option<TurnError>,
) -> TurnEvent {
    TurnEvent::TurnCompleted(TurnCompletedEvent {
        envelope: turn_envelope(thread_id, turn_id),
        status,
        usage: None,
        error,
    })
}

fn find_by_key<S: 'static>(rt: &Runtime<S>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn find_by_key_in_scope(rt: &Runtime<AppState>, scope_key: &str, key: &str) -> rune::ElementInfo {
    let scope = find_by_key(rt, scope_key);
    let prefix = format!("{}/", scope.path);
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key) && element.path.starts_with(&prefix))
        .unwrap_or_else(|| panic!("expected '{key}' inside scope '{scope_key}'"))
}

fn has_key<S: 'static>(rt: &Runtime<S>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

fn key_count<S: 'static>(rt: &Runtime<S>, key: &str) -> usize {
    rt.elements()
        .iter()
        .filter(|element| element.key.as_deref() == Some(key))
        .count()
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

fn color_matches(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 1e-3
        && (a.g - b.g).abs() < 1e-3
        && (a.b - b.b).abs() < 1e-3
        && (a.a - b.a).abs() < 1e-3
}

fn is_rect_inside(inner: [f32; 4], outer: [f32; 4]) -> bool {
    let ix0 = inner[0];
    let iy0 = inner[1];
    let ix1 = inner[0] + inner[2];
    let iy1 = inner[1] + inner[3];
    let ox0 = outer[0];
    let oy0 = outer[1];
    let ox1 = outer[0] + outer[2];
    let oy1 = outer[1] + outer[3];
    ix0 >= ox0 - 0.5 && iy0 >= oy0 - 0.5 && ix1 <= ox1 + 0.5 && iy1 <= oy1 + 0.5
}

fn viewport_has_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
    seq: u64,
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
            time: 0.0,
            seq: 0,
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

    fn feed(&mut self, thread_id: &str, event: TurnEvent) -> bool {
        self.seq += 1;
        let seq = self.seq;
        let thread_id = thread_id.to_owned();
        let accepted = std::cell::Cell::new(false);
        let accepted_ref = &accepted;
        self.rt.update(move |state, _tx| {
            accepted_ref.set(state.turn_state.apply_event(&thread_id, seq, &event));
        });
        accepted.get()
    }

    fn pump_until_final(&mut self, thread_id: &str) {
        for _ in 0..600 {
            self.frame();
            if self
                .rt
                .state
                .turn_state
                .turn(thread_id)
                .is_some_and(|live| live.final_status_applied())
            {
                return;
            }
        }
        panic!("live turn did not reach final status");
    }

    fn pump_until_text(&mut self, thread_id: &str, item_id: &str, expected: &str) {
        for _ in 0..600 {
            self.frame();
            let text = self
                .rt
                .state
                .turn_state
                .turn(thread_id)
                .and_then(|live| live.item(item_id))
                .map(|item| item.text.clone())
                .unwrap_or_default();
            if text == expected {
                self.settle();
                return;
            }
        }
        panic!(
            "item {item_id} did not reach expected text; actual={:?}",
            self.rt
                .state
                .turn_state
                .turn(thread_id)
                .and_then(|live| live.item(item_id))
                .map(|item| item.text.clone())
        );
    }

    fn pump_until_tool(&mut self, thread_id: &str, item_id: &str, expected: &str) {
        for _ in 0..600 {
            self.frame();
            let text = self
                .rt
                .state
                .turn_state
                .turn(thread_id)
                .and_then(|live| live.item(item_id))
                .map(|item| item.tool_output.clone())
                .unwrap_or_default();
            if text == expected {
                self.settle();
                return;
            }
        }
        panic!(
            "tool item {item_id} did not reach expected text; actual={:?}",
            self.rt
                .state
                .turn_state
                .turn(thread_id)
                .and_then(|live| live.item(item_id))
                .map(|item| item.tool_output.clone())
        );
    }

    fn focus_in(&mut self, scope: &str, key: &str) {
        let scope = scope.to_owned();
        let key = key.to_owned();
        self.rt
            .update(move |_state, tx| tx.focus_in(scope, key, true));
        self.frame();
        self.settle();
    }

    fn press(&mut self, key: Key) {
        self.rt.key(KeyEvent {
            key: key.clone(),
            mods: Mods::default(),
        });
        self.rt.key_up(KeyEvent {
            key,
            mods: Mods::default(),
        });
        self.frame();
        self.settle();
    }

    fn click_visible_key(&mut self, key: &str) {
        let element = find_by_key(&self.rt, key);
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.settle();
    }

    fn click_key(&mut self, key: &str) {
        let scroll_key = scroll_key_for_scope(&self.rt.state.timeline_scope());
        for _ in 0..40 {
            let element = find_by_key(&self.rt, key);
            let scroller = find_by_key(&self.rt, &scroll_key);
            if is_rect_inside(element.rect, scroller.rect) {
                break;
            }
            let cx = scroller.rect[0] + scroller.rect[2] * 0.5;
            let cy = scroller.rect[1] + scroller.rect[3] * 0.5;
            let dy = if element.rect[1] + element.rect[3] > scroller.rect[1] + scroller.rect[3] {
                -160.0
            } else {
                160.0
            };
            self.rt.wheel(cx, cy, dy);
            self.frame();
            self.rt.settle_all();
            self.frame();
        }
        let element = find_by_key(&self.rt, key);
        let scroller = find_by_key(&self.rt, &scroll_key);
        assert!(
            is_rect_inside(element.rect, scroller.rect),
            "{key} rect {:?} must be inside scroll viewport {:?} before clicking",
            element.rect,
            scroller.rect
        );
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.settle();
    }
}

#[test]
fn stage_changes_without_prose_show_progress_detail_and_header() {
    let _guard = lock_work_test();
    let thread = "thread-work-stage";
    let turn = "turn-work-stage";
    let (state, clock, transport) = live_state(thread, "Stage progress without prose", false);
    let mut rt = TestRuntime::new(state, clock, false);
    let tokens = AnvilKit::tokens(false);

    assert!(rt.feed(
        thread,
        ev_stage(
            thread,
            turn,
            TurnStage::Searching,
            Some("Looking up sources")
        ),
    ));
    rt.settle();

    let toggle = toggle_key(thread, turn);
    let section = section_key(thread, turn);
    let toggle_el = find_by_key(&rt.rt, &toggle);
    assert_eq!(toggle_el.role, "button");
    assert_eq!(
        toggle_el.expanded,
        Some(true),
        "active work must start expanded"
    );
    let label = find_by_key_in_scope(&rt.rt, &section, &toggle);
    assert!(
        label
            .label
            .as_deref()
            .is_some_and(|text| text.contains("Work in progress")
                && text.contains("Searching sources")
                && text.contains("Looking up sources")),
        "accessible header label must carry progress, stage, and detail: {label:?}"
    );
    assert_eq!(
        find_by_key(&rt.rt, &label_key(thread, turn))
            .text
            .as_deref(),
        Some("Searching sources…")
    );
    assert_eq!(
        find_by_key(&rt.rt, &detail_key(thread, turn))
            .text
            .as_deref(),
        Some("Looking up sources")
    );
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn))
            .text
            .as_deref(),
        Some("Running")
    );
    assert!(
        color_matches(
            find_by_key(&rt.rt, &status_key(thread, turn))
                .text_color
                .expect("status color"),
            tokens.brand,
        ),
        "active progress status uses the brand color"
    );
    let indicator = find_by_key(
        &rt.rt,
        &format!("{}-indicator", scoped_work_prefix(thread, turn)),
    );
    assert!(color_matches(indicator.fill, tokens.brand));
    assert!(
        has_key(&rt.rt, &body_key(thread, turn)),
        "active work body is expanded"
    );
    assert_eq!(
        count_matching_answer_items(&rt.rt),
        0,
        "no prose has arrived yet"
    );
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "stage without prose");

    assert!(rt.feed(
        thread,
        ev_stage(
            thread,
            turn,
            TurnStage::RunningCode,
            Some("Running local verification")
        ),
    ));
    rt.settle();
    assert_eq!(
        find_by_key(&rt.rt, &label_key(thread, turn))
            .text
            .as_deref(),
        Some("Running code…")
    );
    assert_eq!(
        find_by_key(&rt.rt, &detail_key(thread, turn))
            .text
            .as_deref(),
        Some("Running local verification")
    );
    assert!(
        !all_text(&rt.rt).contains("Looking up sources"),
        "old stage detail must be replaced, not accumulated"
    );
    assert_eq!(
        key_count(&rt.rt, &toggle),
        1,
        "header is not duplicated across stage updates"
    );
    assert_eq!(
        find_by_key(&rt.rt, &toggle).expanded,
        Some(true),
        "stage update keeps active work expanded"
    );

    assert!(rt.feed(thread, ev_stage(thread, turn, TurnStage::Verifying, None)));
    rt.settle();
    assert_eq!(
        find_by_key(&rt.rt, &label_key(thread, turn))
            .text
            .as_deref(),
        Some("Verifying answer…")
    );
    assert!(!has_key(&rt.rt, &detail_key(thread, turn)));
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn))
            .text
            .as_deref(),
        Some("Running")
    );
    assert!(rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&rt.rt, "stage updates");
}

fn count_matching_answer_items(rt: &Runtime<AppState>) -> usize {
    rt.elements()
        .iter()
        .filter(|element| {
            element
                .key
                .as_deref()
                .is_some_and(|key| key.starts_with("timeline-item-"))
        })
        .count()
}

#[test]
fn multiple_reasoning_summaries_keep_indexes_order_and_keys() {
    let _guard = lock_work_test();
    let thread = "thread-work-summaries";
    let turn = "turn-work-summaries";
    let item = "itm-work-reasoning";
    let (state, clock, _transport) = live_state(thread, "Multiple summaries", false);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.feed(thread, ev_turn_started(thread, turn, route()));
    rt.feed(
        thread,
        ev_item_started(
            thread,
            turn,
            item,
            ItemDisplayRole::Work,
            TurnItemKind::ReasoningSummary,
        ),
    );
    // Arrive out of order to verify summary_index ordering is not arrival order.
    rt.feed(
        thread,
        ev_reasoning(thread, turn, item, 2, "Third summary."),
    );
    rt.feed(
        thread,
        ev_reasoning(thread, turn, item, 0, "First summary."),
    );
    rt.feed(
        thread,
        ev_reasoning(thread, turn, item, 1, "Second summary."),
    );
    rt.feed(thread, ev_reasoning(thread, turn, item, 0, " More first."));
    rt.settle();

    let section = section_key(thread, turn);
    let mut expected_keys = Vec::new();
    for index in 0..=2u32 {
        let key = summary_key(thread, turn, item, Some(index), 0);
        assert_eq!(
            key_count(&rt.rt, &key),
            1,
            "summary {index} must have one scoped block"
        );
        assert_eq!(key_count(&rt.rt, &format!("{key}-text")), 1);
        expected_keys.push(key);
    }
    let mut texts = Vec::new();
    let mut ys = Vec::new();
    for (index, key) in expected_keys.iter().enumerate() {
        let summary = find_by_key_in_scope(&rt.rt, &section, key);
        let text_el = find_by_key_in_scope(&rt.rt, &section, &format!("{key}-text"));
        assert!(
            text_el.path.starts_with(&format!("{}/", summary.path)),
            "summary text stays inside its keyed block"
        );
        let expected_label = format!("Summary {index}");
        assert_eq!(
            find_by_key_in_scope(&rt.rt, &section, &format!("{key}-label"))
                .text
                .as_deref(),
            Some(expected_label.as_str())
        );
        texts.push(text_el.text.clone().expect("summary text"));
        let header = find_by_key_in_scope(&rt.rt, &section, &format!("{key}-label"));
        ys.push(header.rect[1]);
    }
    assert_eq!(
        texts,
        vec![
            "First summary. More first.".to_owned(),
            "Second summary.".to_owned(),
            "Third summary.".to_owned()
        ]
    );
    assert!(
        ys[0] < ys[1] && ys[1] < ys[2],
        "summaries must render in summary_index order: {ys:?}"
    );
    let rendered = all_text(&rt.rt);
    assert!(
        !rendered.contains("Fabricated"),
        "no invented reasoning text"
    );
    assert_eq!(occurrences(&rendered, "First summary."), 1);
    assert_eq!(occurrences(&rendered, "Second summary."), 1);
    assert_eq!(occurrences(&rendered, "Third summary."), 1);
    assert_eq!(
        find_by_key_in_scope(&rt.rt, &section, &effort_key(thread, turn))
            .text
            .as_deref(),
        Some("deep")
    );
    assert_eq!(
        find_by_key_in_scope(&rt.rt, &section, &skill_key(thread, turn))
            .text
            .as_deref(),
        Some("research-brief, source-check")
    );

    // Appending to an existing index updates its text without duplicating blocks or reordering.
    rt.feed(thread, ev_reasoning(thread, turn, item, 1, " Extended."));
    rt.settle();
    let key_one = summary_key(thread, turn, item, Some(1), 0);
    assert_eq!(
        find_by_key_in_scope(&rt.rt, &section, &format!("{key_one}-text"))
            .text
            .as_deref(),
        Some("Second summary. Extended.")
    );
    assert_eq!(key_count(&rt.rt, &key_one), 1);
    assert_eq!(
        find_by_key_in_scope(&rt.rt, &section, &format!("{key_one}-label"))
            .text
            .as_deref(),
        Some("Summary 1")
    );
    assert!(rt.rt.duplicate_keys().is_empty());
}

#[test]
fn rapid_tool_output_batches_updates_without_loss_or_duplication() {
    let _guard = lock_work_test();
    let thread = "thread-work-tool";
    let turn = "turn-work-tool";
    let item = "itm-work-tool-fast";
    let (state, clock, _transport) = live_state(thread, "Rapid tool output", false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.feed(thread, ev_turn_started(thread, turn, route()));
    rt.feed(
        thread,
        ev_item_started(
            thread,
            turn,
            item,
            ItemDisplayRole::Work,
            TurnItemKind::ToolCall,
        ),
    );

    let mut expected = String::new();
    for index in 0..24 {
        let chunk = format!("line-{index:02}: value\n");
        expected.push_str(&chunk);
        rt.feed(thread, ev_tool_output(thread, turn, item, &chunk));
    }
    rt.pump_until_tool(thread, item, &expected);

    let block_key = tool_key(thread, turn, item);
    let text_key = format!("{block_key}-text");
    assert_eq!(
        key_count(&rt.rt, &block_key),
        1,
        "rapid output keeps one work block"
    );
    assert_eq!(
        key_count(&rt.rt, &text_key),
        1,
        "rapid output keeps one text node"
    );
    assert_eq!(
        find_by_key(&rt.rt, &text_key).text.as_deref(),
        Some(expected.as_str()),
        "batched tool output preserves every chunk in order"
    );
    let rendered = all_text(&rt.rt);
    assert_eq!(occurrences(&rendered, "line-00: value"), 1);
    assert_eq!(occurrences(&rendered, "line-23: value"), 1);

    let mut with_tail = expected.clone();
    with_tail.push_str("tail: complete\n");
    rt.feed(
        thread,
        ev_tool_output(thread, turn, item, "tail: complete\n"),
    );
    rt.pump_until_tool(thread, item, &with_tail);
    assert_eq!(key_count(&rt.rt, &block_key), 1);
    assert_eq!(key_count(&rt.rt, &text_key), 1);
    assert_eq!(
        find_by_key(&rt.rt, &text_key).text.as_deref(),
        Some(with_tail.as_str())
    );
    assert_eq!(occurrences(&all_text(&rt.rt), "line-00: value"), 1);
    assert!(rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&rt.rt, "rapid tool output");
}

#[test]
fn completion_auto_collapses_once_and_user_toggles_survive_unrelated_updates() {
    let _guard = lock_work_test();
    let thread = "thread-work-complete";
    let turn = "turn-work-complete";
    let reasoning = "itm-work-complete-reasoning";
    let tool = "itm-work-complete-tool";
    let (state, clock, _transport) = live_state(thread, "Collapse once on completion", false);
    let mut rt = TestRuntime::new(state, clock, false);

    rt.feed(thread, ev_turn_started(thread, turn, route()));
    rt.feed(
        thread,
        ev_item_started(
            thread,
            turn,
            reasoning,
            ItemDisplayRole::Work,
            TurnItemKind::ReasoningSummary,
        ),
    );
    rt.feed(
        thread,
        ev_reasoning(thread, turn, reasoning, 0, "Plan before completing."),
    );
    rt.feed(
        thread,
        ev_item_started(
            thread,
            turn,
            tool,
            ItemDisplayRole::Work,
            TurnItemKind::ToolCall,
        ),
    );
    rt.feed(thread, ev_tool_output(thread, turn, tool, "ready\n"));
    rt.pump_until_tool(thread, tool, "ready\n");

    let section = section_key(thread, turn);
    let toggle = toggle_key(thread, turn);
    let body = body_key(thread, turn);
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(true));
    assert!(has_key(&rt.rt, &body));

    // User collapse while active survives new tool output and stage updates.
    rt.click_key(&toggle);
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(false));
    assert!(!has_key(&rt.rt, &body));
    rt.feed(
        thread,
        ev_stage(thread, turn, TurnStage::Searching, Some("Still working")),
    );
    rt.feed(thread, ev_tool_output(thread, turn, tool, "more\n"));
    rt.pump_until_tool(thread, tool, "ready\nmore\n");
    let answer_item = "itm-work-complete-answer";
    rt.feed(
        thread,
        ev_item_started(
            thread,
            turn,
            answer_item,
            ItemDisplayRole::Bubble,
            TurnItemKind::AgentMessage,
        ),
    );
    rt.feed(
        thread,
        ev_answer(thread, turn, answer_item, "Partial answer prose."),
    );
    rt.pump_until_text(thread, answer_item, "Partial answer prose.");
    assert_eq!(
        find_by_key(&rt.rt, &toggle).expanded,
        Some(false),
        "user collapse must survive unrelated updates"
    );
    assert!(!has_key(&rt.rt, &body));
    assert_eq!(
        occurrences(&all_text(&rt.rt), "Partial answer prose."),
        1,
        "prose stays in the answer bubble, not the work section"
    );
    assert_eq!(
        find_by_key(&rt.rt, &detail_key(thread, turn))
            .text
            .as_deref(),
        Some("Still working")
    );

    // User re-expands while active and new stage output does not close it.
    rt.click_key(&toggle);
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(true));
    assert!(has_key(&rt.rt, &body));
    rt.feed(
        thread,
        ev_stage(thread, turn, TurnStage::RunningCode, Some("Check")),
    );
    rt.settle();
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(true));
    assert!(has_key(&rt.rt, &body));

    // Completion collapses the work section once.
    rt.feed(
        thread,
        ev_completed(thread, turn, TurnCompletionStatus::Completed, None),
    );
    rt.pump_until_final(thread);
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn))
            .text
            .as_deref(),
        Some("Completed")
    );
    assert_eq!(
        find_by_key(&rt.rt, &toggle).expanded,
        Some(false),
        "completed work auto-collapses"
    );
    assert!(!has_key(&rt.rt, &body));
    assert_eq!(
        find_by_key(&rt.rt, &label_key(thread, turn))
            .text
            .as_deref(),
        Some("Thought process")
    );
    let live = rt.rt.state.turn_state.turn(thread).expect("live turn");
    assert!(live.work_panel.auto_collapse_applied);

    // Keyboard re-expansion (Enter) after completion stays expanded across unrelated updates.
    rt.focus_in(&section, &toggle);
    rt.press(Key::Enter);
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(true));
    assert!(has_key(&rt.rt, &body));
    assert!(all_text(&rt.rt).contains("Plan before completing."));
    assert!(all_text(&rt.rt).contains("ready\nmore\n"));
    assert_eq!(
        occurrences(&all_text(&rt.rt), "Partial answer prose."),
        1,
        "completed answer remains in the answer bubble once"
    );

    // Unrelated theme toggle and repeated frames/state re-renders must not re-collapse.
    rt.click_visible_key("theme-toggle");
    assert!(rt.rt.state.dark, "theme toggle still works");
    rt.rt.update(|state, _| {
        state.clicked_link = Some("unrelated-update".to_owned());
    });
    rt.frame();
    rt.settle();
    assert_eq!(
        find_by_key(&rt.rt, &toggle).expanded,
        Some(true),
        "re-expanded completed work must not auto-collapse again"
    );
    assert!(has_key(&rt.rt, &body));
    // A duplicate/late completion event is rejected and cannot re-collapse.
    assert!(!rt.feed(
        thread,
        ev_completed(thread, turn, TurnCompletionStatus::Completed, None),
    ));
    rt.settle();
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(true));
    // Space collapses and stays collapsed across another unrelated frame.
    rt.focus_in(&section, &toggle);
    rt.press(Key::Text(" ".into()));
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(false));
    assert!(!has_key(&rt.rt, &body));
    rt.rt.update(|state, _| state.dark = !state.dark);
    rt.settle();
    assert_eq!(find_by_key(&rt.rt, &toggle).expanded, Some(false));
    assert!(rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&rt.rt, "completion auto-collapse");
}

#[test]
fn attempts_distinguish_outcomes_and_preserve_failures_when_collapsed() {
    let _guard = lock_work_test();
    let thread = "thread-work-attempts";
    let turn = "turn-work-attempts";
    let (state, clock, _transport) = live_state(thread, "Attempt outcomes", false);
    let mut rt = TestRuntime::new(state, clock, false);
    let tokens = AnvilKit::tokens(false);

    rt.feed(thread, ev_turn_started(thread, turn, route()));
    rt.feed(
        thread,
        ev_stage(thread, turn, TurnStage::Searching, Some("Checking sources")),
    );
    let succeeded = ev_attempt(
        thread,
        turn,
        AttemptSubsystem::Search,
        "local index",
        AttemptOutcome::Succeeded,
        None,
        12.5,
    );
    let skipped = ev_attempt(
        thread,
        turn,
        AttemptSubsystem::Fetch,
        "cached manual",
        AttemptOutcome::Skipped,
        Some("Already cached locally"),
        0.0,
    );
    let failed = ev_attempt(
        thread,
        turn,
        AttemptSubsystem::Sandbox,
        "code check",
        AttemptOutcome::Failed,
        Some("Command timed out after 2 retries"),
        245.0,
    );
    rt.feed(thread, succeeded.clone());
    rt.feed(thread, skipped.clone());
    rt.feed(thread, failed.clone());
    rt.settle();

    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn))
            .text
            .as_deref(),
        Some("Running")
    );
    let succeeded_attempt = match succeeded {
        TurnEvent::AttemptRecorded(event) => event.attempt,
        _ => unreachable!(),
    };
    let skipped_attempt = match skipped {
        TurnEvent::AttemptRecorded(event) => event.attempt,
        _ => unreachable!(),
    };
    let failed_attempt = match failed {
        TurnEvent::AttemptRecorded(event) => event.attempt,
        _ => unreachable!(),
    };
    let success_key = attempt_key(thread, turn, 0, &succeeded_attempt);
    let skipped_key = attempt_key(thread, turn, 1, &skipped_attempt);
    let failed_key = attempt_key(thread, turn, 2, &failed_attempt);
    assert_ne!(success_key, skipped_key);
    assert_ne!(skipped_key, failed_key);

    let success_outcome = find_by_key(&rt.rt, &format!("{success_key}-outcome"));
    let skipped_outcome = find_by_key(&rt.rt, &format!("{skipped_key}-outcome"));
    let failed_outcome = find_by_key(&rt.rt, &format!("{failed_key}-outcome"));
    assert_eq!(success_outcome.text.as_deref(), Some("Succeeded"));
    assert_eq!(skipped_outcome.text.as_deref(), Some("Skipped"));
    assert_eq!(failed_outcome.text.as_deref(), Some("Failed"));
    assert!(color_matches(
        success_outcome.text_color.expect("success color"),
        tokens.emerald
    ));
    assert!(color_matches(
        skipped_outcome.text_color.expect("skipped color"),
        tokens.warning
    ));
    assert!(color_matches(
        failed_outcome.text_color.expect("failed color"),
        tokens.destructive
    ));
    let colors = [
        success_outcome.text_color.unwrap(),
        skipped_outcome.text_color.unwrap(),
        failed_outcome.text_color.unwrap(),
    ];
    assert!(!color_matches(colors[0], colors[1]) && !color_matches(colors[1], colors[2]));
    for (key, needle) in [
        (&success_key, "Succeeded"),
        (&skipped_key, "Already cached locally"),
        (&failed_key, "Command timed out after 2 retries"),
    ] {
        let row = find_by_key(&rt.rt, key);
        let description = row.description.as_deref().unwrap_or_default();
        assert!(
            description.contains(needle),
            "attempt description for {key} must include {needle:?}: {row:?}"
        );
    }
    assert_eq!(
        find_by_key(&rt.rt, &format!("{skipped_key}-reason"))
            .text
            .as_deref(),
        Some("Reason: Already cached locally")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{failed_key}-reason"))
            .text
            .as_deref(),
        Some("Failure: Command timed out after 2 retries")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{success_key}-target"))
            .text
            .as_deref(),
        Some("search local index")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{success_key}-duration"))
            .text
            .as_deref(),
        Some("12.5 ms")
    );

    // Collapsing active work keeps the failed attempt failure text visible.
    rt.click_key(&toggle_key(thread, turn));
    assert_eq!(
        find_by_key(&rt.rt, &toggle_key(thread, turn)).expanded,
        Some(false)
    );
    assert!(!has_key(&rt.rt, &body_key(thread, turn)));
    assert!(!has_key(&rt.rt, &format!("{failed_key}-reason")));
    let failure_key = collapsed_failure_key(thread, turn, "attempt-2");
    assert_eq!(
        find_by_key(&rt.rt, &failure_key).text.as_deref(),
        Some("Attempt failed: sandbox code check — Command timed out after 2 retries")
    );

    // Failed completion auto-collapses, preserves attempt failure and turn error text, and can
    // be expanded again by keyboard with all attempt outcomes/reasons visible.
    rt.feed(
        thread,
        ev_completed(
            thread,
            turn,
            TurnCompletionStatus::Failed,
            Some(TurnError {
                code: "provider_error".to_owned(),
                message: "Model failed after retries.".to_owned(),
                retryable: true,
            }),
        ),
    );
    rt.pump_until_final(thread);
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn))
            .text
            .as_deref(),
        Some("Failed")
    );
    assert_eq!(
        find_by_key(&rt.rt, &toggle_key(thread, turn)).expanded,
        Some(false)
    );
    let rendered = all_text(&rt.rt);
    assert!(
        rendered.contains("Command timed out after 2 retries"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Model failed after retries."),
        "{rendered}"
    );
    assert!(has_key(&rt.rt, &format!("timeline-turn-error-{turn}")));

    rt.focus_in(&section_key(thread, turn), &toggle_key(thread, turn));
    rt.press(Key::Enter);
    assert_eq!(
        find_by_key(&rt.rt, &toggle_key(thread, turn)).expanded,
        Some(true)
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Already cached locally"), "{rendered}");
    assert!(
        rendered.contains("Command timed out after 2 retries"),
        "{rendered}"
    );
    assert!(
        rendered.contains("Model failed after retries."),
        "{rendered}"
    );
    assert!(has_key(&rt.rt, &format!("{success_key}-outcome")));
    assert!(rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&rt.rt, "attempt outcomes");
}

#[test]
fn live_and_saved_work_parity_only_for_persisted_fields() {
    let _guard = lock_work_test();
    reset_saved_work_panels();

    let thread = "thread-work-saved";
    let turn_id = "turn-work-saved";
    let route = route();
    let saved_turn = TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread.to_owned(),
        parent_turn_id: None,
        client_message_id: "client-work-saved".to_owned(),
        user_text: "Compare live and saved work fields.".to_owned(),
        status: TurnStatus::Completed,
        route: Some(route.clone()),
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:05.000Z".to_owned()),
        items: vec![
            item_record(
                "item-work-saved-user",
                turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Compare live and saved work fields.",
                None,
            ),
            item_record(
                "item-work-saved-tool",
                turn_id,
                4,
                ItemDisplayRole::Work,
                TurnItemKind::ToolCall,
                "persisted tool output line",
                None,
            ),
            item_record(
                "item-work-saved-reason-2",
                turn_id,
                2,
                ItemDisplayRole::Work,
                TurnItemKind::ReasoningSummary,
                "Second persisted summary.",
                Some(1),
            ),
            item_record(
                "item-work-saved-error",
                turn_id,
                6,
                ItemDisplayRole::Work,
                TurnItemKind::Error,
                "persisted work error",
                None,
            ),
            item_record(
                "item-work-saved-reason-1",
                turn_id,
                3,
                ItemDisplayRole::Work,
                TurnItemKind::ReasoningSummary,
                "First persisted summary.",
                Some(0),
            ),
            item_record(
                "item-work-saved-answer",
                turn_id,
                5,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                "Persisted answer text.",
                None,
            ),
            item_record(
                "item-work-saved-other",
                turn_id,
                7,
                ItemDisplayRole::Work,
                TurnItemKind::WebSearch,
                "persisted web search excerpt",
                None,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let (state, clock, transport) = saved_state(thread, saved_turn, false);
    let mut rt = TestRuntime::new(state, clock, false);
    let saved_section = section_key(thread, turn_id);
    let saved_toggle = toggle_key(thread, turn_id);

    assert_eq!(
        find_by_key(&rt.rt, &saved_toggle).expanded,
        Some(true),
        "saved work summaries start visible to preserve persisted transcript items"
    );
    assert!(has_key(&rt.rt, &body_key(thread, turn_id)));
    assert_eq!(
        find_by_key(&rt.rt, &label_key(thread, turn_id))
            .text
            .as_deref(),
        Some("Thought process")
    );
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn_id))
            .text
            .as_deref(),
        Some("Completed")
    );
    assert_eq!(
        find_by_key(&rt.rt, &effort_key(thread, turn_id))
            .text
            .as_deref(),
        Some("deep")
    );
    assert_eq!(
        find_by_key(&rt.rt, &skill_key(thread, turn_id))
            .text
            .as_deref(),
        Some("research-brief, source-check")
    );
    assert!(
        !has_key(&rt.rt, &detail_key(thread, turn_id)),
        "saved turns have no persisted stage detail"
    );
    let rendered = all_text(&rt.rt);
    assert_eq!(occurrences(&rendered, "Persisted answer text."), 1);
    assert!(
        rendered.contains("persisted work error"),
        "saved error work item text is rendered: {rendered}"
    );
    assert!(rendered.contains("First persisted summary."));

    // Summaries are ordered by summary_index with stable keys.
    let first_key = summary_key(thread, turn_id, "item-work-saved-reason-1", Some(0), 3);
    let second_key = summary_key(thread, turn_id, "item-work-saved-reason-2", Some(1), 2);
    assert_eq!(key_count(&rt.rt, &first_key), 1);
    assert_eq!(key_count(&rt.rt, &second_key), 1);
    assert_eq!(
        find_by_key_in_scope(&rt.rt, &saved_section, &format!("{first_key}-text"))
            .text
            .as_deref(),
        Some("First persisted summary.")
    );
    assert_eq!(
        find_by_key_in_scope(&rt.rt, &saved_section, &format!("{second_key}-text"))
            .text
            .as_deref(),
        Some("Second persisted summary.")
    );
    assert!(
        find_by_key_in_scope(&rt.rt, &saved_section, &format!("{first_key}-label")).rect[1]
            < find_by_key_in_scope(&rt.rt, &saved_section, &format!("{second_key}-label")).rect[1],
        "saved summaries render in summary_index order"
    );
    assert_eq!(
        find_by_key_in_scope(
            &rt.rt,
            &saved_section,
            &format!(
                "{}-text",
                work_item_key(thread, turn_id, "item-work-saved-tool")
            ),
        )
        .text
        .as_deref(),
        Some("persisted tool output line")
    );
    assert_eq!(
        find_by_key_in_scope(
            &rt.rt,
            &saved_section,
            &format!(
                "{}-text",
                work_item_key(thread, turn_id, "item-work-saved-other")
            ),
        )
        .text
        .as_deref(),
        Some("persisted web search excerpt")
    );
    assert_eq!(
        find_by_key_in_scope(
            &rt.rt,
            &saved_section,
            &format!(
                "{}-text",
                work_item_key(thread, turn_id, "item-work-saved-error")
            ),
        )
        .text
        .as_deref(),
        Some("persisted work error")
    );
    let rendered = all_text(&rt.rt);
    assert_eq!(
        occurrences(&rendered, "Persisted answer text."),
        1,
        "answer content must not be duplicated in work details"
    );
    assert!(
        !rendered.contains("Attempts"),
        "saved turns do not fabricate attempts"
    );
    assert!(
        !rendered.contains("Last stage"),
        "saved turns do not fabricate stage"
    );
    for item_id in [
        "item-work-saved-reason-1",
        "item-work-saved-reason-2",
        "item-work-saved-tool",
        "item-work-saved-error",
        "item-work-saved-other",
    ] {
        assert!(
            work_item_key(thread, turn_id, item_id)
                .starts_with(&scoped_work_prefix(thread, turn_id)),
            "work item keys are scoped"
        );
    }

    // Saved expansion survives unrelated updates; Space collapses and keeps error text visible;
    // Enter re-expands.
    rt.rt.update(|state, _| {
        state.clicked_link = Some("saved-unrelated".to_owned());
    });
    rt.frame();
    rt.settle();
    assert_eq!(find_by_key(&rt.rt, &saved_toggle).expanded, Some(true));
    rt.focus_in(&saved_section, &saved_toggle);
    rt.press(Key::Text(" ".into()));
    assert_eq!(find_by_key(&rt.rt, &saved_toggle).expanded, Some(false));
    assert!(!has_key(&rt.rt, &body_key(thread, turn_id)));
    let collapsed = all_text(&rt.rt);
    assert!(
        collapsed.contains("Error: persisted work error"),
        "collapsed saved work preserves error text: {collapsed}"
    );
    assert!(!collapsed.contains("First persisted summary."));
    rt.rt.update(|state, _| state.dark = !state.dark);
    rt.settle();
    assert_eq!(find_by_key(&rt.rt, &saved_toggle).expanded, Some(false));
    rt.focus_in(&saved_section, &saved_toggle);
    rt.press(Key::Enter);
    assert_eq!(find_by_key(&rt.rt, &saved_toggle).expanded, Some(true));
    assert_eq!(transport.total_calls(), 0);

    // Live turn with the same persisted data (route, summaries, tool output, answer).
    let live_thread = "thread-work-live-parity";
    let live_turn = "turn-work-live-parity";
    let (live_state, live_clock, live_transport) =
        live_state(live_thread, "Compare live and saved work fields.", false);
    let mut live_rt = TestRuntime::new(live_state, live_clock, false);
    live_rt.feed(
        live_thread,
        ev_turn_started(live_thread, live_turn, route.clone()),
    );
    live_rt.feed(
        live_thread,
        ev_item_started(
            live_thread,
            live_turn,
            "item-work-saved-tool",
            ItemDisplayRole::Work,
            TurnItemKind::ToolCall,
        ),
    );
    live_rt.feed(
        live_thread,
        ev_tool_output(
            live_thread,
            live_turn,
            "item-work-saved-tool",
            "persisted tool output line",
        ),
    );
    live_rt.pump_until_tool(
        live_thread,
        "item-work-saved-tool",
        "persisted tool output line",
    );
    live_rt.feed(
        live_thread,
        ev_item_started(
            live_thread,
            live_turn,
            "item-work-saved-reason",
            ItemDisplayRole::Work,
            TurnItemKind::ReasoningSummary,
        ),
    );
    live_rt.feed(
        live_thread,
        ev_reasoning(
            live_thread,
            live_turn,
            "item-work-saved-reason",
            1,
            "Second persisted summary.",
        ),
    );
    live_rt.feed(
        live_thread,
        ev_reasoning(
            live_thread,
            live_turn,
            "item-work-saved-reason",
            0,
            "First persisted summary.",
        ),
    );
    live_rt.feed(
        live_thread,
        ev_item_started(
            live_thread,
            live_turn,
            "item-work-saved-answer",
            ItemDisplayRole::Bubble,
            TurnItemKind::AgentMessage,
        ),
    );
    live_rt.feed(
        live_thread,
        ev_answer(
            live_thread,
            live_turn,
            "item-work-saved-answer",
            "Persisted answer text.",
        ),
    );
    live_rt.pump_until_text(
        live_thread,
        "item-work-saved-answer",
        "Persisted answer text.",
    );
    let live_section = section_key(live_thread, live_turn);
    assert_eq!(
        find_by_key(&live_rt.rt, &effort_key(live_thread, live_turn))
            .text
            .as_deref(),
        Some("deep")
    );
    assert_eq!(
        find_by_key(&live_rt.rt, &skill_key(live_thread, live_turn))
            .text
            .as_deref(),
        Some("research-brief, source-check")
    );
    let live_first = summary_key(live_thread, live_turn, "item-work-saved-reason", Some(0), 0);
    let live_second = summary_key(live_thread, live_turn, "item-work-saved-reason", Some(1), 0);
    assert_eq!(
        find_by_key_in_scope(&live_rt.rt, &live_section, &format!("{live_first}-text"))
            .text
            .as_deref(),
        Some("First persisted summary.")
    );
    assert_eq!(
        find_by_key_in_scope(&live_rt.rt, &live_section, &format!("{live_second}-text"))
            .text
            .as_deref(),
        Some("Second persisted summary.")
    );
    assert_eq!(
        find_by_key_in_scope(
            &live_rt.rt,
            &live_section,
            &format!(
                "{}-text",
                tool_key(live_thread, live_turn, "item-work-saved-tool")
            ),
        )
        .text
        .as_deref(),
        Some("persisted tool output line")
    );
    let live_rendered = all_text(&live_rt.rt);
    assert_eq!(occurrences(&live_rendered, "Persisted answer text."), 1);
    assert!(live_rendered.contains("Persisted answer text."));
    assert_eq!(live_transport.total_calls(), 0);

    // Live completion auto-collapses; expanding both live and saved exposes the same persisted
    // work text while live-only fields stay absent from the saved turn.
    live_rt.feed(
        live_thread,
        ev_completed(
            live_thread,
            live_turn,
            TurnCompletionStatus::Completed,
            None,
        ),
    );
    live_rt.pump_until_final(live_thread);
    assert_eq!(
        find_by_key(&live_rt.rt, &toggle_key(live_thread, live_turn)).expanded,
        Some(false)
    );
    live_rt.focus_in(&live_section, &toggle_key(live_thread, live_turn));
    live_rt.press(Key::Enter);
    assert_eq!(
        find_by_key(&live_rt.rt, &toggle_key(live_thread, live_turn)).expanded,
        Some(true)
    );
    assert!(has_key(&live_rt.rt, &detail_key(live_thread, live_turn)));
    assert!(!has_key(&rt.rt, &detail_key(thread, turn_id)));
    assert!(rt.rt.duplicate_keys().is_empty());
    assert!(live_rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&live_rt.rt, "live persisted parity");
}

#[test]
fn work_scene_is_registered_deterministic_isolated_and_renders_details_and_answer() {
    let _guard = lock_work_test();
    reset_saved_work_panels();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "work"),
        "work scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "work"),
        "work scene must be registered in scenes::SCENES"
    );

    let make_state = |dark: bool| {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::work(&mut state);
        assert!(
            Arc::ptr_eq(&math.0, &state.math.0),
            "work scene preserves MathClient"
        );
        assert_eq!(state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 16, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-work"));
        assert_eq!(
            state.selected_model,
            Some(ModelSelection::Provider(MODEL_ID.to_owned()))
        );
        assert_eq!(state.snapshot_status, LoadState::Ready);
        let live = state
            .turn_state
            .turn("thread-work")
            .expect("live work turn");
        assert_eq!(live.turn_id, "turn-work-live");
        assert_eq!(live.status, TurnStatus::Failed);
        assert!(
            live.work_panel_open(),
            "scene shows re-expanded work details"
        );
        assert!(live.work_panel.auto_collapse_applied);
        let route = live.route.as_ref().expect("scene route");
        assert_eq!(route.effort, EffortTier::Deep);
        assert_eq!(
            route.candidate_skill_names,
            vec!["research-brief".to_owned(), "source-check".to_owned()]
        );
        assert_eq!(live.attempts.len(), 3);
        assert_eq!(live.attempts[0].outcome, AttemptOutcome::Succeeded);
        assert_eq!(live.attempts[1].outcome, AttemptOutcome::Skipped);
        assert_eq!(
            live.attempts[1].reason.as_deref(),
            Some("Already cached locally")
        );
        assert_eq!(live.attempts[2].outcome, AttemptOutcome::Failed);
        assert_eq!(
            live.attempts[2].reason.as_deref(),
            Some("Command timed out after 2 retries")
        );
        assert_eq!(
            live.error.as_ref().map(|error| error.message.as_str()),
            Some("Search provider timed out after 2 retries.")
        );
        assert_eq!(
            live.item("itm-work-reasoning")
                .expect("reasoning item")
                .summaries
                .len(),
            2
        );
        assert_eq!(
            live.item("itm-work-tool").expect("tool item").tool_output,
            "tool: search_index\nstatus: ok\n"
        );
        assert_eq!(
            live.item("itm-work-answer").expect("answer item").text,
            "Work is grouped separately from this answer, with failures kept visible."
        );
        state.dark = dark;
        (state, transport, clock)
    };

    let (light_state, light_transport, light_clock) = make_state(false);
    let mut light_rt = TestRuntime::new(light_state, light_clock, false);
    assert_eq!(light_transport.total_calls(), 0);
    viewport_has_no_overflow(&light_rt.rt, "work scene light");

    let thread = "thread-work";
    let turn = "turn-work-live";
    let section = section_key(thread, turn);
    let toggle = toggle_key(thread, turn);
    assert_eq!(find_by_key(&light_rt.rt, &toggle).expanded, Some(true));
    assert!(has_key(&light_rt.rt, &body_key(thread, turn)));
    assert_eq!(
        find_by_key(&light_rt.rt, &status_key(thread, turn))
            .text
            .as_deref(),
        Some("Failed")
    );
    assert_eq!(
        find_by_key(&light_rt.rt, &label_key(thread, turn))
            .text
            .as_deref(),
        Some("Thought process")
    );
    assert_eq!(
        find_by_key(&light_rt.rt, &effort_key(thread, turn))
            .text
            .as_deref(),
        Some("deep")
    );
    assert_eq!(
        find_by_key(&light_rt.rt, &skill_key(thread, turn))
            .text
            .as_deref(),
        Some("research-brief, source-check")
    );
    let light_text = all_text(&light_rt.rt);
    for expected in [
        "Searching sources",
        "Searching the local index for work items",
        "Summary 0",
        "Summary 1",
        "Check the answer bubble and keep work items grouped separately.",
        "Collapse completed work once, then keep user toggles stable.",
        "tool: search_index",
        "status: ok",
        "Succeeded",
        "Skipped",
        "Failed",
        "search local index",
        "fetch cached manual",
        "sandbox code check",
        "Already cached locally",
        "Command timed out after 2 retries",
        "Search provider timed out after 2 retries.",
        "Work is grouped separately from this answer, with failures kept visible.",
    ] {
        assert!(
            light_text.contains(expected),
            "work scene light missing {expected:?}:\n{light_text}"
        );
    }
    assert_eq!(
        occurrences(
            &light_text,
            "Work is grouped separately from this answer, with failures kept visible."
        ),
        1,
        "answer must not be duplicated in work details"
    );
    assert!(!light_text.contains("First summary."));
    assert!(has_key(
        &light_rt.rt,
        &format!("timeline-turn-error-{turn}")
    ));
    assert_eq!(key_count(&light_rt.rt, &toggle), 1);
    assert!(light_rt.rt.duplicate_keys().is_empty());
    let light_keys: Vec<String> = light_rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| key.starts_with(&scoped_work_prefix(thread, turn)))
        .collect();
    assert!(light_keys.len() >= 12);
    assert!(light_keys.iter().any(|key| key.contains("-attempt-0-")));
    assert!(light_keys.iter().any(|key| key.contains("-attempt-1-")));
    assert!(light_keys.iter().any(|key| key.contains("-attempt-2-")));
    assert!(has_key(
        &light_rt.rt,
        &summary_key(thread, turn, "itm-work-reasoning", Some(0), 0)
    ));
    assert!(has_key(
        &light_rt.rt,
        &summary_key(thread, turn, "itm-work-reasoning", Some(1), 0)
    ));
    assert!(has_key(
        &light_rt.rt,
        &tool_key(thread, turn, "itm-work-tool")
    ));

    // Theme toggle preserves expansion and work details in dark mode.
    light_rt.click_visible_key("theme-toggle");
    assert!(light_rt.rt.state.dark);
    let dark_text = all_text(&light_rt.rt);
    assert_eq!(find_by_key(&light_rt.rt, &toggle).expanded, Some(true));
    assert!(
        dark_text.contains("Command timed out after 2 retries"),
        "dark theme toggle lost work details:\n{dark_text}"
    );
    assert!(
        dark_text
            .contains("Work is grouped separately from this answer, with failures kept visible.")
    );
    viewport_has_no_overflow(&light_rt.rt, "work scene after theme toggle");

    let (dark_state, dark_transport, dark_clock) = make_state(true);
    let dark_rt = TestRuntime::new(dark_state, dark_clock, true);
    assert_eq!(dark_transport.total_calls(), 0);
    viewport_has_no_overflow(&dark_rt.rt, "work scene dark");
    assert_eq!(find_by_key(&dark_rt.rt, &toggle).expanded, Some(true));
    assert!(all_text(&dark_rt.rt).contains("Search provider timed out after 2 retries."));
    assert!(
        all_text(&dark_rt.rt)
            .contains("Work is grouped separately from this answer, with failures kept visible.")
    );
    assert!(dark_rt.rt.duplicate_keys().is_empty());

    // Deterministic render across two independent runs.
    let (repeat_state, _repeat_transport, repeat_clock) = make_state(false);
    let repeat_rt = TestRuntime::new(repeat_state, repeat_clock, false);
    let repeat_text = all_text(&repeat_rt.rt);
    for expected in [
        "Searching the local index for work items",
        "Check the answer bubble and keep work items grouped separately.",
        "tool: search_index",
        "Command timed out after 2 retries",
        "Search provider timed out after 2 retries.",
        "Work is grouped separately from this answer, with failures kept visible.",
    ] {
        assert!(
            repeat_text.contains(expected),
            "repeat scene missing {expected:?}"
        );
    }
    let repeat_keys: Vec<String> = repeat_rt
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect();
    assert!(repeat_keys.contains(&section));
}
