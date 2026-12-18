use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::artifacts::ChartType;
use anvil_client::protocol::events::{
    ArtifactDeltaEvent, ItemCompletedEvent, ItemDisplayRole, ItemEnvelope, ItemStartedEvent,
    TurnCompletedEvent, TurnCompletionStatus, TurnEnvelope, TurnEvent, TurnItemKind,
    TurnStartedEvent,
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
use anvil_desktop::views::artifacts::{
    ArtifactCompletion, ArtifactPreviewKind, card_key, card_prefix, copy_key, expand_key,
    expanded_source_key, fallback_key, html_source_key, html_status_key, list_key,
    live_artifact_models, metadata_key, placeholder_key, preview_invocation_count, preview_key,
    preview_kind_for_mime, reset_artifact_card_state, saved_artifact_models, source_key,
    source_toggle_key, status_key, svg_error_key, svg_image_key, take_preview_invocations,
    title_key,
};
use anvil_desktop::views::charts::{
    chart_bar_chart_key, chart_line_chart_key, chart_table_cell_key, chart_table_key,
    chart_type_button_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Env, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const CHART_MIME: &str = "application/vnd.anvil.chart+json";
const SVG_MIME: &str = "image/svg+xml";
const HTML_MIME: &str = "text/html";

fn lock_artifact_test() -> MutexGuard<'static, ()> {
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
            reason: "artifact card tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact card tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact card tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact card tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact card tests must not perform network calls",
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
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-18T10:00:00.000Z".to_owned(),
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
        role: if kind == TurnItemKind::Artifact {
            ItemDisplayRole::Keep
        } else {
            ItemDisplayRole::Bubble
        },
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index: None,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn artifact_item(
    id: &str,
    turn_id: &str,
    seq: u32,
    artifact_id: Option<&str>,
    mime_type: Option<&str>,
    title: Option<&str>,
    content: &str,
) -> TurnItemRecord {
    let mut item = item_record(id, turn_id, seq, TurnItemKind::Artifact, content);
    item.content.artifact_id = artifact_id.map(str::to_owned);
    item.content.mime_type = mime_type.map(str::to_owned);
    item.content.title = title.map(str::to_owned);
    item
}

fn saved_turn(
    thread_id: &str,
    turn_id: &str,
    status: TurnStatus,
    items: Vec<TurnItemRecord>,
) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: "Create an artifact request".to_owned(),
        status,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: (status != TurnStatus::Running)
            .then(|| "2026-12-18T10:00:05.000Z".to_owned()),
        items,
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

fn snapshot_for(thread_id: &str, title: &str, turns: Vec<TurnRecord>) -> ThreadSnapshot {
    let active_path_turn_ids = turns.iter().map(|turn| turn.id.clone()).collect();
    let active_leaf = turns.last().map(|turn| turn.id.clone());
    ThreadSnapshot {
        thread: thread_summary(thread_id, title, active_leaf.as_deref()),
        turns,
        active_path_turn_ids,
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
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.selected_thread_id = Some(thread_id.to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = true;
    (state, clock, transport)
}

fn saved_state(
    thread_id: &str,
    turn: TurnRecord,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let snapshot = snapshot_for(thread_id, "Artifact card saved test", vec![turn]);
    base_state(thread_id, snapshot, dark)
}

fn empty_thread_state(
    thread_id: &str,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let snapshot = ThreadSnapshot {
        thread: thread_summary(thread_id, "Artifact card live test", None),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    base_state(thread_id, snapshot, dark)
}

fn route() -> RouteDecision {
    RouteDecision {
        task_type: TaskType::MathData,
        effort: EffortTier::Grounded,
        answer_shape: AnswerShape::Artifact,
        needs_web_search: false,
        search_queries: Vec::new(),
        needs_code_sandbox: false,
        memory_depth: MemoryDepth::ProfileOnly,
        candidate_skill_names: Vec::new(),
        should_clarify: false,
    }
}

fn ev_turn_started(thread_id: &str, turn_id: &str) -> TurnEvent {
    TurnEvent::TurnStarted(TurnStartedEvent {
        envelope: TurnEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
        },
        client_message_id: format!("msg-{turn_id}"),
        resolved_model_id: Some(MODEL_ID.to_owned()),
        escalated_from_model_id: None,
        route: route(),
    })
}

fn ev_artifact_started(thread_id: &str, turn_id: &str, item_id: &str) -> TurnEvent {
    TurnEvent::ItemStarted(ItemStartedEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        },
        role: ItemDisplayRole::Keep,
        item_kind: TurnItemKind::Artifact,
    })
}

fn ev_artifact_delta(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    artifact_id: &str,
    mime_type: &str,
    title: &str,
    delta: &str,
) -> TurnEvent {
    TurnEvent::ArtifactDelta(ArtifactDeltaEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        },
        artifact_id: artifact_id.to_owned(),
        mime_type: mime_type.to_owned(),
        title: title.to_owned(),
        delta: delta.to_owned(),
    })
}

fn ev_item_completed(thread_id: &str, turn_id: &str, item_id: &str) -> TurnEvent {
    TurnEvent::ItemCompleted(ItemCompletedEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        },
    })
}

fn ev_turn_completed(thread_id: &str, turn_id: &str, status: TurnCompletionStatus) -> TurnEvent {
    TurnEvent::TurnCompleted(TurnCompletedEvent {
        envelope: TurnEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
        },
        status,
        usage: None,
        error: None,
    })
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

fn key_position<S: 'static>(rt: &Runtime<S>, key: &str) -> usize {
    rt.elements()
        .iter()
        .position(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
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
        self.rt.settle_all();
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
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "{key} must have a clickable rect, got {:?}",
            element.rect
        );
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        // Reset hover/hit-test state after layout changes so repeated clicks on
        // a reflowed control dispatch reliably in the headless runtime.
        self.rt.pointer_move(4.0, 4.0);
        self.frame();
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.settle();
    }
}

fn take_copy_request(rt: &mut Runtime<AppState>) -> String {
    let copied = rt.take_copy_request().expect("artifact copy request");
    assert!(rt.take_copy_request().is_none());
    (*copied).to_owned()
}

#[test]
fn interleaved_artifacts_group_stably_and_dispatch_only_after_item_completion() {
    let _guard = lock_artifact_test();
    reset_artifact_card_state();
    let thread = "thread-art-interleave";
    let turn = "turn-art-interleave";
    let (mut state, clock, transport) = empty_thread_state(thread, false);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    let chart_part_a = "{\"type\":\"bar\",\"title\":\"Spend\",";
    let chart_part_b = "\"data\":[{\"q\":\"Q1\",\"v\":12}]}";
    let svg_part_a = "<svg viewBox=\"0 0 10 10\"><path d=\"M0 0";
    let svg_part_b = "L10 10\"/></svg>";

    assert!(rt.feed(thread, ev_turn_started(thread, turn)));
    assert!(rt.feed(thread, ev_artifact_started(thread, turn, "item-a")));
    assert!(rt.feed(thread, ev_artifact_started(thread, turn, "item-b")));
    assert!(rt.feed(
        thread,
        ev_artifact_delta(
            thread,
            turn,
            "item-a",
            "art-a",
            CHART_MIME,
            "Spend Chart",
            chart_part_a
        )
    ));
    assert!(rt.feed(
        thread,
        ev_artifact_delta(
            thread,
            turn,
            "item-b",
            "art-b",
            SVG_MIME,
            "System Map",
            svg_part_a
        )
    ));
    assert!(rt.feed(
        thread,
        ev_artifact_delta(
            thread,
            turn,
            "item-a",
            "art-a",
            CHART_MIME,
            "Spend Chart",
            chart_part_b
        )
    ));
    assert!(rt.feed(
        thread,
        ev_artifact_delta(
            thread,
            turn,
            "item-b",
            "art-b",
            SVG_MIME,
            "System Map",
            svg_part_b
        )
    ));
    rt.settle();
    assert_eq!(transport.total_calls(), 0);

    let chart_content = format!("{chart_part_a}{chart_part_b}");
    let svg_content = format!("{svg_part_a}{svg_part_b}");
    let live = rt
        .rt
        .state
        .turn_state
        .turn(thread)
        .expect("live interleaved turn");
    let models = live_artifact_models(live);
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["art-a", "art-b"],
        "interleaved deltas group by artifact ID in first-seen order"
    );
    assert_eq!(models[0].content, chart_content);
    assert_eq!(models[1].content, svg_content);
    assert_eq!(models[0].completion, ArtifactCompletion::Streaming);
    assert_eq!(models[1].completion, ArtifactCompletion::Streaming);
    assert!(models[0].completed().is_none());
    assert!(models[1].completed().is_none());

    assert!(has_key(&rt.rt, &list_key(thread, turn)));
    assert_eq!(
        find_by_key(&rt.rt, &title_key(thread, turn, "art-a"))
            .text
            .as_deref(),
        Some("Spend Chart")
    );
    assert_eq!(
        find_by_key(&rt.rt, &title_key(thread, turn, "art-b"))
            .text
            .as_deref(),
        Some("System Map")
    );
    assert_eq!(
        find_by_key(&rt.rt, &metadata_key(thread, turn, "art-a"))
            .text
            .as_deref(),
        Some(format!("Chart · {CHART_MIME}").as_str())
    );
    assert_eq!(
        find_by_key(&rt.rt, &metadata_key(thread, turn, "art-b"))
            .text
            .as_deref(),
        Some(format!("SVG · {SVG_MIME}").as_str())
    );
    for id in ["art-a", "art-b"] {
        assert_eq!(
            find_by_key(&rt.rt, &status_key(thread, turn, id))
                .text
                .as_deref(),
            Some("Streaming")
        );
        assert!(has_key(&rt.rt, &placeholder_key(thread, turn, id)));
        assert!(!has_key(&rt.rt, &preview_key(thread, turn, id)));
        assert!(!has_key(&rt.rt, &fallback_key(thread, turn, id)));
        assert_eq!(
            find_by_key(&rt.rt, &placeholder_key(thread, turn, id))
                .text
                .as_deref()
                .map(|text| text.contains("Artifact streaming")),
            Some(true)
        );
    }
    assert!(
        key_position(&rt.rt, &title_key(thread, turn, "art-a"))
            < key_position(&rt.rt, &title_key(thread, turn, "art-b"))
    );
    assert!(
        key_position(&rt.rt, &card_key(thread, turn, "art-a"))
            < key_position(&rt.rt, &card_key(thread, turn, "art-b"))
    );
    let text = all_text(&rt.rt);
    assert!(!text.contains("<svg"), "{text}");
    assert!(!text.contains("\"data\""), "{text}");
    assert!(
        take_preview_invocations().is_empty(),
        "zero preview invocations before item completion"
    );
    assert_eq!(
        preview_kind_for_mime(CHART_MIME),
        Some(ArtifactPreviewKind::Chart)
    );
    assert_eq!(
        preview_kind_for_mime(SVG_MIME),
        Some(ArtifactPreviewKind::Svg)
    );
    assert_eq!(
        preview_kind_for_mime("text/html; charset=utf-8"),
        Some(ArtifactPreviewKind::Html)
    );
    assert_eq!(preview_kind_for_mime("application/x-unknown"), None);

    // Source is inert text; toggling it never dispatches a preview early.
    rt.click_key(&source_toggle_key(thread, turn, "art-a"));
    assert_eq!(
        find_by_key(&rt.rt, &source_key(thread, turn, "art-a"))
            .text
            .as_deref(),
        Some(chart_content.as_str())
    );
    assert!(!has_key(&rt.rt, &preview_key(thread, turn, "art-a")));
    assert!(take_preview_invocations().is_empty());
    rt.click_key(&source_toggle_key(thread, turn, "art-a"));
    assert!(has_key(&rt.rt, &placeholder_key(thread, turn, "art-a")));

    // Completing item A dispatches only artifact A; artifact B stays inert.
    assert!(rt.feed(thread, ev_item_completed(thread, turn, "item-a")));
    rt.settle();
    let log = take_preview_invocations();
    assert!(
        !log.is_empty(),
        "completed artifact must dispatch its child preview"
    );
    assert!(
        log.iter()
            .all(|entry| entry.artifact_id == "art-a" && entry.kind == ArtifactPreviewKind::Chart),
        "{log:?}"
    );
    assert!(has_key(&rt.rt, &preview_key(thread, turn, "art-a")));
    assert!(!has_key(&rt.rt, &placeholder_key(thread, turn, "art-a")));
    assert!(has_key(&rt.rt, &placeholder_key(thread, turn, "art-b")));
    assert!(!has_key(&rt.rt, &preview_key(thread, turn, "art-b")));
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn, "art-a"))
            .text
            .as_deref(),
        Some("Complete")
    );
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn, "art-b"))
            .text
            .as_deref(),
        Some("Streaming")
    );

    assert!(rt.feed(thread, ev_item_completed(thread, turn, "item-b")));
    assert!(rt.feed(
        thread,
        ev_turn_completed(thread, turn, TurnCompletionStatus::Completed)
    ));
    rt.settle();
    let log = take_preview_invocations();
    let ids: Vec<&str> = log.iter().map(|entry| entry.artifact_id.as_str()).collect();
    assert!(ids.contains(&"art-a"), "{log:?}");
    assert!(ids.contains(&"art-b"), "{log:?}");
    assert!(
        log.iter()
            .any(|entry| entry.artifact_id == "art-b" && entry.kind == ArtifactPreviewKind::Svg)
    );
    assert!(
        log.iter()
            .all(|entry| entry.kind != ArtifactPreviewKind::Html)
    );

    for id in ["art-a", "art-b"] {
        assert_eq!(
            find_by_key(&rt.rt, &status_key(thread, turn, id))
                .text
                .as_deref(),
            Some("Complete")
        );
        assert!(has_key(&rt.rt, &preview_key(thread, turn, id)));
        assert!(!has_key(&rt.rt, &placeholder_key(thread, turn, id)));
        assert!(!has_key(&rt.rt, &fallback_key(thread, turn, id)));
    }
    let source_rect = find_by_key(&rt.rt, &source_toggle_key(thread, turn, "art-a")).rect;
    let expand_rect = find_by_key(&rt.rt, &expand_key(thread, turn, "art-a")).rect;
    let copy_rect = find_by_key(&rt.rt, &copy_key(thread, turn, "art-a")).rect;
    assert!(
        source_rect[0] + source_rect[2] <= expand_rect[0] + 0.5,
        "source and expand controls overlap: {source_rect:?} {expand_rect:?}"
    );
    assert!(
        expand_rect[0] + expand_rect[2] <= copy_rect[0] + 0.5,
        "expand and copy controls overlap: {expand_rect:?} {copy_rect:?}"
    );
    let text = all_text(&rt.rt);
    let chart_prefix = card_prefix(thread, turn, "art-a");
    assert!(has_key(
        &rt.rt,
        &chart_type_button_key(&chart_prefix, ChartType::Bar)
    ));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &chart_type_button_key(&chart_prefix, ChartType::Bar)
        )
        .description
        .as_deref(),
        Some("Selected chart type: Bar")
    );
    let native_bar = chart_bar_chart_key(&chart_prefix, "v");
    assert!(has_key(&rt.rt, &native_bar));
    assert_eq!(
        find_by_key(&rt.rt, &format!("{native_bar}-band-0"))
            .label
            .as_deref(),
        Some("Q1: 12")
    );
    assert!(has_key(&rt.rt, &chart_table_key(&chart_prefix)));
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_cell_key(&chart_prefix, 0, "q"))
            .text
            .as_deref(),
        Some("Q1")
    );
    assert!(text.contains("Bar ✓"), "{text}");
    assert!(!text.contains("Chart preview placeholder"), "{text}");
    assert!(!text.contains("SVG preview placeholder"), "{text}");
    let svg_prefix = card_prefix(thread, turn, "art-b");
    assert!(has_key(&rt.rt, &svg_image_key(&svg_prefix)));
    assert!(!has_key(&rt.rt, &svg_error_key(&svg_prefix)));
    assert!(text.contains("Static SVG preview"), "{text}");
    assert!(
        key_position(&rt.rt, &title_key(thread, turn, "art-a"))
            < key_position(&rt.rt, &title_key(thread, turn, "art-b"))
    );

    // Exact copy text per artifact.
    rt.click_key(&copy_key(thread, turn, "art-a"));
    assert_eq!(take_copy_request(&mut rt.rt), chart_content);
    rt.click_key(&copy_key(thread, turn, "art-b"));
    assert_eq!(take_copy_request(&mut rt.rt), svg_content);

    // Expand and collapse reveal/hide the exact inert source.
    assert!(!has_key(
        &rt.rt,
        &expanded_source_key(thread, turn, "art-a")
    ));
    rt.click_key(&expand_key(thread, turn, "art-a"));
    assert_eq!(
        find_by_key(&rt.rt, &expanded_source_key(thread, turn, "art-a"))
            .text
            .as_deref(),
        Some(chart_content.as_str())
    );
    assert_eq!(
        find_by_key(&rt.rt, &expand_key(thread, turn, "art-a"))
            .label
            .as_deref(),
        Some("Collapse")
    );
    rt.click_key(&expand_key(thread, turn, "art-a"));
    assert!(!has_key(
        &rt.rt,
        &expanded_source_key(thread, turn, "art-a")
    ));
    assert_eq!(
        find_by_key(&rt.rt, &expand_key(thread, turn, "art-a"))
            .label
            .as_deref(),
        Some("Expand")
    );
    viewport_has_no_overflow(&rt.rt, "completed interleaved artifact cards");
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn aborted_midway_stays_inert_and_reload_reconstructs_completed_artifacts() {
    let _guard = lock_artifact_test();
    reset_artifact_card_state();
    let thread = "thread-art-abort";
    let turn = "turn-art-abort";
    let (mut state, clock, transport) = empty_thread_state(thread, false);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);

    let partial = "{\"type\":\"bar\",\"data\":[{\"q\":\"Q1\",";
    assert!(rt.feed(thread, ev_turn_started(thread, turn)));
    assert!(rt.feed(thread, ev_artifact_started(thread, turn, "item-abort")));
    assert!(rt.feed(
        thread,
        ev_artifact_delta(
            thread,
            turn,
            "item-abort",
            "art-abort",
            CHART_MIME,
            "Aborted Chart",
            partial
        )
    ));
    rt.settle();
    assert!(take_preview_invocations().is_empty());

    // Abort midway: fail the stream without item completion.
    let aborted = std::cell::Cell::new(false);
    let aborted_ref = &aborted;
    rt.rt.update(|state, _tx| {
        aborted_ref.set(
            state
                .turn_state
                .fail_stream(thread, "truncated before artifact completed"),
        );
    });
    assert!(aborted.get());
    rt.settle();
    assert_eq!(transport.total_calls(), 0);
    assert!(take_preview_invocations().is_empty());
    let live = rt
        .rt
        .state
        .turn_state
        .turn(thread)
        .expect("aborted live turn");
    let aborted_models = live_artifact_models(live);
    assert_eq!(aborted_models.len(), 1);
    assert_eq!(aborted_models[0].completion, ArtifactCompletion::Incomplete);
    assert!(aborted_models[0].completed().is_none());
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, turn, "art-abort"))
            .text
            .as_deref(),
        Some("Incomplete")
    );
    assert_eq!(
        find_by_key(&rt.rt, &placeholder_key(thread, turn, "art-abort"))
            .text
            .as_deref(),
        Some("Artifact incomplete — preview unavailable")
    );
    assert!(!has_key(&rt.rt, &preview_key(thread, turn, "art-abort")));
    assert!(!has_key(&rt.rt, &fallback_key(thread, turn, "art-abort")));
    assert!(!all_text(&rt.rt).contains(partial));
    rt.click_key(&source_toggle_key(thread, turn, "art-abort"));
    assert_eq!(
        find_by_key(&rt.rt, &source_key(thread, turn, "art-abort"))
            .text
            .as_deref(),
        Some(partial)
    );
    assert!(take_preview_invocations().is_empty());
    rt.click_key(&expand_key(thread, turn, "art-abort"));
    assert_eq!(
        find_by_key(&rt.rt, &expanded_source_key(thread, turn, "art-abort"))
            .text
            .as_deref(),
        Some(partial)
    );
    assert!(take_preview_invocations().is_empty());

    // Reload a completed turn: saved artifacts are reconstructed from item content
    // and ordered by item sequence even when items arrive out of seq order.
    reset_artifact_card_state();
    let saved_thread = "thread-art-reload";
    let saved_turn_id = "turn-art-reload";
    let chart_content =
        "{\"type\":\"line\",\"title\":\"Reloaded\",\"data\":[{\"x\":\"A\",\"y\":1}]}";
    let svg_content =
        "<svg xmlns=\"http://www.w3.org/2000/svg\"><rect width=\"4\" height=\"4\"/></svg>";
    let turn_record = saved_turn(
        saved_thread,
        saved_turn_id,
        TurnStatus::Completed,
        vec![
            item_record(
                "item-reload-user",
                saved_turn_id,
                1,
                TurnItemKind::UserMessage,
                "Reload artifacts",
            ),
            item_record(
                "item-reload-answer",
                saved_turn_id,
                2,
                TurnItemKind::AgentMessage,
                "Reloaded answer prose.",
            ),
            // Deliberately out of vector order: seq 4 appears before seq 3.
            artifact_item(
                "item-reload-svg",
                saved_turn_id,
                4,
                Some("art-reload-svg"),
                Some(SVG_MIME),
                Some("Reloaded Diagram"),
                svg_content,
            ),
            artifact_item(
                "item-reload-chart",
                saved_turn_id,
                3,
                Some("art-reload-chart"),
                Some(CHART_MIME),
                Some("Reloaded Chart"),
                chart_content,
            ),
        ],
    );
    let saved_models = saved_artifact_models(&turn_record);
    assert_eq!(
        saved_models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        vec!["art-reload-chart", "art-reload-svg"],
        "saved artifacts reconstruct in item seq order"
    );
    assert_eq!(saved_models[0].content, chart_content);
    assert_eq!(saved_models[1].content, svg_content);
    assert_eq!(saved_models[0].completion, ArtifactCompletion::Complete);
    assert!(saved_models[0].completed().is_some());
    assert_eq!(
        saved_models[0].completed().map(|a| a.kind()),
        Some(ArtifactPreviewKind::Chart)
    );

    let (state, clock, transport) = saved_state(saved_thread, turn_record, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    let log = take_preview_invocations();
    assert!(
        log.iter()
            .any(|entry| entry.artifact_id == "art-reload-chart"
                && entry.kind == ArtifactPreviewKind::Chart)
    );
    assert!(log.iter().any(
        |entry| entry.artifact_id == "art-reload-svg" && entry.kind == ArtifactPreviewKind::Svg
    ));
    assert!(
        key_position(
            &rt.rt,
            &title_key(saved_thread, saved_turn_id, "art-reload-chart")
        ) < key_position(
            &rt.rt,
            &title_key(saved_thread, saved_turn_id, "art-reload-svg")
        )
    );
    for id in ["art-reload-chart", "art-reload-svg"] {
        assert_eq!(
            find_by_key(&rt.rt, &status_key(saved_thread, saved_turn_id, id))
                .text
                .as_deref(),
            Some("Complete")
        );
        assert!(has_key(
            &rt.rt,
            &preview_key(saved_thread, saved_turn_id, id)
        ));
        assert!(!has_key(
            &rt.rt,
            &placeholder_key(saved_thread, saved_turn_id, id)
        ));
        assert!(has_key(
            &rt.rt,
            &source_toggle_key(saved_thread, saved_turn_id, id)
        ));
        assert!(has_key(
            &rt.rt,
            &expand_key(saved_thread, saved_turn_id, id)
        ));
    }
    let text = all_text(&rt.rt);
    assert!(
        !text.contains("<svg"),
        "artifact raw SVG content must not replace its card: {text}"
    );
    assert!(text.contains("Reloaded Diagram"));
    assert!(text.contains("Reloaded Chart"));
    let reload_chart_prefix = card_prefix(saved_thread, saved_turn_id, "art-reload-chart");
    assert!(has_key(
        &rt.rt,
        &chart_type_button_key(&reload_chart_prefix, ChartType::Line)
    ));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &chart_type_button_key(&reload_chart_prefix, ChartType::Line)
        )
        .description
        .as_deref(),
        Some("Selected chart type: Line")
    );
    let reload_line = chart_line_chart_key(&reload_chart_prefix);
    assert!(has_key(&rt.rt, &reload_line));
    assert_eq!(
        find_by_key(&rt.rt, &format!("{reload_line}-band-0"))
            .label
            .as_deref(),
        Some("A: y 1")
    );
    assert!(has_key(&rt.rt, &chart_table_key(&reload_chart_prefix)));
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_cell_key(&reload_chart_prefix, 0, "x"))
            .text
            .as_deref(),
        Some("A")
    );
    assert!(text.contains("Line ✓"), "{text}");
    assert!(!text.contains("Chart preview placeholder"), "{text}");
    assert!(!text.contains("SVG preview placeholder"), "{text}");
    let reload_svg_prefix = card_prefix(saved_thread, saved_turn_id, "art-reload-svg");
    assert!(has_key(&rt.rt, &svg_image_key(&reload_svg_prefix)));
    assert!(!has_key(&rt.rt, &svg_error_key(&reload_svg_prefix)));
    assert!(text.contains("Static SVG preview"), "{text}");
    assert!(!has_key(&rt.rt, "timeline-item-item-reload-chart"));
    assert!(!has_key(&rt.rt, "timeline-item-item-reload-svg"));

    rt.click_key(&copy_key(saved_thread, saved_turn_id, "art-reload-chart"));
    assert_eq!(take_copy_request(&mut rt.rt), chart_content);
    rt.click_key(&copy_key(saved_thread, saved_turn_id, "art-reload-svg"));
    assert_eq!(take_copy_request(&mut rt.rt), svg_content);
    rt.click_key(&expand_key(saved_thread, saved_turn_id, "art-reload-chart"));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &expanded_source_key(saved_thread, saved_turn_id, "art-reload-chart")
        )
        .text
        .as_deref(),
        Some(chart_content)
    );
    viewport_has_no_overflow(&rt.rt, "reloaded completed artifact cards");
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn unknown_content_and_missing_metadata_are_inert_and_labeled() {
    let _guard = lock_artifact_test();
    reset_artifact_card_state();
    let thread = "thread-art-fallback";
    let turn = "turn-art-fallback";
    let unknown_content = "<script>window.__anvil_executed = true</script><div>widget</div>";
    let missing_content = "raw unlabeled payload";
    let turn_record = saved_turn(
        thread,
        turn,
        TurnStatus::Completed,
        vec![
            item_record(
                "item-fallback-user",
                turn,
                1,
                TurnItemKind::UserMessage,
                "Show fallback artifacts",
            ),
            artifact_item(
                "item-fallback-unknown",
                turn,
                2,
                Some("art-unknown"),
                Some("application/x-anvil-widget"),
                Some("Custom Widget"),
                unknown_content,
            ),
            artifact_item(
                "item-fallback-missing",
                turn,
                3,
                None,
                None,
                None,
                missing_content,
            ),
            artifact_item(
                "item-fallback-empty",
                turn,
                4,
                Some("art-empty"),
                Some(CHART_MIME),
                Some("Empty Chart"),
                "",
            ),
        ],
    );
    let models = saved_artifact_models(&turn_record);
    assert_eq!(models.len(), 3);
    assert!(models[0].completed().is_none());
    assert!(models[1].completed().is_none());
    assert!(models[2].completed().is_none());

    let (state, clock, transport) = saved_state(thread, turn_record, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert!(
        take_preview_invocations().is_empty(),
        "unknown, missing-metadata and empty artifacts must not invoke previews"
    );
    assert!(has_key(&rt.rt, &card_key(thread, turn, "art-unknown")));
    assert!(has_key(
        &rt.rt,
        &card_key(thread, turn, "item-fallback-missing")
    ));
    assert!(has_key(&rt.rt, &card_key(thread, turn, "art-empty")));
    assert_eq!(
        find_by_key(&rt.rt, &title_key(thread, turn, "item-fallback-missing"))
            .text
            .as_deref(),
        Some("Untitled artifact")
    );
    let metadata = find_by_key(&rt.rt, &metadata_key(thread, turn, "item-fallback-missing"))
        .text
        .unwrap_or_default();
    assert!(metadata.contains("Missing MIME type"), "{metadata}");
    assert!(metadata.contains("Missing artifact ID"), "{metadata}");
    assert!(metadata.contains("Missing title"), "{metadata}");
    let metadata_unknown = find_by_key(&rt.rt, &metadata_key(thread, turn, "art-unknown"))
        .text
        .unwrap_or_default();
    assert_eq!(
        metadata_unknown,
        "Unknown type · application/x-anvil-widget"
    );
    assert_eq!(
        find_by_key(&rt.rt, &fallback_key(thread, turn, "art-unknown"))
            .text
            .as_deref(),
        Some("Preview unavailable for this unknown artifact type")
    );
    assert_eq!(
        find_by_key(&rt.rt, &fallback_key(thread, turn, "item-fallback-missing"))
            .text
            .as_deref(),
        Some("Preview unavailable: missing MIME type")
    );
    assert_eq!(
        find_by_key(&rt.rt, &fallback_key(thread, turn, "art-empty"))
            .text
            .as_deref(),
        Some("Artifact is empty — preview unavailable")
    );
    for id in ["art-unknown", "item-fallback-missing", "art-empty"] {
        assert!(!has_key(&rt.rt, &preview_key(thread, turn, id)));
        assert_eq!(
            find_by_key(&rt.rt, &status_key(thread, turn, id))
                .text
                .as_deref(),
            Some("Complete")
        );
    }
    let text = all_text(&rt.rt);
    assert!(!text.contains("__anvil_executed</script>"), "{text}");

    // Inert source and exact copy remain available for unknown metadata.
    rt.click_key(&source_toggle_key(thread, turn, "art-unknown"));
    assert_eq!(
        find_by_key(&rt.rt, &source_key(thread, turn, "art-unknown"))
            .text
            .as_deref(),
        Some(unknown_content)
    );
    assert!(take_preview_invocations().is_empty());
    rt.click_key(&copy_key(thread, turn, "art-unknown"));
    assert_eq!(take_copy_request(&mut rt.rt), unknown_content);
    rt.click_key(&copy_key(thread, turn, "item-fallback-missing"));
    assert_eq!(take_copy_request(&mut rt.rt), missing_content);
    viewport_has_no_overflow(&rt.rt, "fallback artifact cards");

    // A saved incomplete turn keeps even recognized content inert on reload.
    reset_artifact_card_state();
    let failed_thread = "thread-art-failed-saved";
    let failed_turn = "turn-art-failed-saved";
    let failed_record = saved_turn(
        failed_thread,
        failed_turn,
        TurnStatus::Failed,
        vec![
            item_record(
                "item-failed-user",
                failed_turn,
                1,
                TurnItemKind::UserMessage,
                "Show failed artifact",
            ),
            artifact_item(
                "item-failed-artifact",
                failed_turn,
                2,
                Some("art-failed"),
                Some(HTML_MIME),
                Some("Interrupted HTML"),
                "<div>partial html</div>",
            ),
        ],
    );
    let failed_models = saved_artifact_models(&failed_record);
    assert_eq!(failed_models.len(), 1);
    assert_eq!(failed_models[0].completion, ArtifactCompletion::Incomplete);
    assert!(failed_models[0].completed().is_none());
    let (state, clock, transport) = saved_state(failed_thread, failed_record, false);
    let rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert!(take_preview_invocations().is_empty());
    assert_eq!(
        find_by_key(
            &rt.rt,
            &placeholder_key(failed_thread, failed_turn, "art-failed")
        )
        .text
        .as_deref(),
        Some("Artifact incomplete — preview unavailable")
    );
    assert!(!has_key(
        &rt.rt,
        &preview_key(failed_thread, failed_turn, "art-failed")
    ));
    viewport_has_no_overflow(&rt.rt, "failed saved artifact card");
}

#[test]
fn artifacts_scene_is_registered_deterministic_and_covers_cards() {
    let _guard = lock_artifact_test();
    reset_artifact_card_state();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "artifacts"),
        "artifacts scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "artifacts"),
        "artifacts scene must be registered in scenes::SCENES"
    );

    let make_state = |dark: bool| {
        reset_artifact_card_state();
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::artifacts(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 18, 0));
        assert_eq!(
            state.selected_thread_id.as_deref(),
            Some("thread-artifacts")
        );
        assert_eq!(state.snapshot_status, LoadState::Ready);
        assert_eq!(
            state
                .completed_refresh_turns
                .get("thread-artifacts")
                .map(String::as_str),
            Some("turn-artifacts-live")
        );
        assert!(state.artifact_copy_states.is_empty());
        let saved = state
            .selected_snapshot
            .as_ref()
            .expect("saved snapshot")
            .turns
            .iter()
            .find(|turn| turn.id == "turn-artifacts-saved")
            .expect("saved artifact turn");
        assert_eq!(saved.status, TurnStatus::Completed);
        assert_eq!(saved_artifact_models(saved).len(), 3);
        let live = state
            .turn_state
            .turn("thread-artifacts")
            .expect("live aborted turn");
        assert_eq!(live.turn_id, "turn-artifacts-live");
        assert_eq!(live.status, TurnStatus::Failed);
        let models = live_artifact_models(live);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "art-live-draft");
        assert_eq!(models[0].completion, ArtifactCompletion::Incomplete);
        assert!(models[0].completed().is_none());
        state.dark = dark;
        (state, transport, clock)
    };

    let (baseline_state, baseline_transport, _) = make_state(false);
    let baseline = TestRuntime::new(baseline_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(baseline_transport.total_calls(), 0);
    let baseline_tree = baseline.rt.a11y_json();
    let baseline_log = take_preview_invocations();
    assert!(!baseline_log.is_empty());
    assert!(
        baseline_log
            .iter()
            .all(|entry| entry.artifact_id == "art-spend" || entry.artifact_id == "art-dashboard")
    );
    assert!(
        baseline_log
            .iter()
            .any(|entry| entry.artifact_id == "art-spend"
                && entry.kind == ArtifactPreviewKind::Chart)
    );
    assert!(baseline_log.iter().any(
        |entry| entry.artifact_id == "art-dashboard" && entry.kind == ArtifactPreviewKind::Html
    ));

    let (repeat_state, repeat_transport, _) = make_state(false);
    let repeat = TestRuntime::new(repeat_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(repeat_transport.total_calls(), 0);
    assert_eq!(
        repeat.rt.a11y_json(),
        baseline_tree,
        "artifacts scene must be deterministic across runs"
    );

    let thread = "thread-artifacts";
    let saved_turn = "turn-artifacts-saved";
    let live_turn = "turn-artifacts-live";
    for dark in [false, true] {
        let (state, transport, clock) = make_state(dark);
        let rt = TestRuntime::new(state, clock, dark);
        assert_eq!(transport.total_calls(), 0);
        viewport_has_no_overflow(&rt.rt, &format!("artifacts scene dark={dark}"));
        assert!(rt.rt.duplicate_keys().is_empty());

        for (id, title, meta) in [
            (
                "art-spend",
                "Quarterly Spend",
                format!("Chart · {CHART_MIME}"),
            ),
            (
                "art-dashboard",
                "Release Dashboard",
                format!("HTML · {HTML_MIME}"),
            ),
        ] {
            assert_eq!(
                find_by_key(&rt.rt, &title_key(thread, saved_turn, id))
                    .text
                    .as_deref(),
                Some(title)
            );
            assert_eq!(
                find_by_key(&rt.rt, &metadata_key(thread, saved_turn, id))
                    .text
                    .as_deref(),
                Some(meta.as_str())
            );
            assert!(has_key(&rt.rt, &preview_key(thread, saved_turn, id)));
            assert!(has_key(&rt.rt, &source_toggle_key(thread, saved_turn, id)));
            assert!(has_key(&rt.rt, &copy_key(thread, saved_turn, id)));
            assert!(has_key(&rt.rt, &expand_key(thread, saved_turn, id)));
        }
        assert_eq!(
            find_by_key(
                &rt.rt,
                &title_key(thread, saved_turn, "item-artifacts-unlabeled")
            )
            .text
            .as_deref(),
            Some("Untitled artifact")
        );
        let meta = find_by_key(
            &rt.rt,
            &metadata_key(thread, saved_turn, "item-artifacts-unlabeled"),
        )
        .text
        .unwrap_or_default();
        assert!(meta.contains("Missing MIME type"), "{meta}");
        assert!(meta.contains("Missing artifact ID"), "{meta}");
        assert!(meta.contains("Missing title"), "{meta}");
        assert!(!has_key(
            &rt.rt,
            &preview_key(thread, saved_turn, "item-artifacts-unlabeled")
        ));
        assert!(has_key(
            &rt.rt,
            &fallback_key(thread, saved_turn, "item-artifacts-unlabeled")
        ));
        assert!(
            key_position(&rt.rt, &title_key(thread, saved_turn, "art-spend"))
                < key_position(&rt.rt, &title_key(thread, saved_turn, "art-dashboard"))
        );
        assert!(
            key_position(&rt.rt, &title_key(thread, saved_turn, "art-dashboard"))
                < key_position(
                    &rt.rt,
                    &title_key(thread, saved_turn, "item-artifacts-unlabeled")
                )
        );
        assert_eq!(
            find_by_key(&rt.rt, &status_key(thread, live_turn, "art-live-draft"))
                .text
                .as_deref(),
            Some("Incomplete")
        );
        assert_eq!(
            find_by_key(
                &rt.rt,
                &placeholder_key(thread, live_turn, "art-live-draft")
            )
            .text
            .as_deref(),
            Some("Artifact incomplete — preview unavailable")
        );
        assert!(!has_key(
            &rt.rt,
            &preview_key(thread, live_turn, "art-live-draft")
        ));
        assert!(
            key_position(
                &rt.rt,
                &title_key(thread, saved_turn, "item-artifacts-unlabeled")
            ) < key_position(&rt.rt, &title_key(thread, live_turn, "art-live-draft"))
        );

        let text = all_text(&rt.rt);
        for expected in [
            "HTML source · inert highlighted text (not rendered or executed)",
            "Open in Browser is unavailable",
            "Missing MIME type",
            "Missing artifact ID",
            "Missing title",
            "Artifact incomplete — preview unavailable",
            "Quarterly Spend",
            "Release Dashboard",
        ] {
            assert!(
                text.contains(expected),
                "artifacts scene dark={dark} missing {expected:?}:\n{text}"
            );
        }
        let scene_chart_prefix = card_prefix(thread, saved_turn, "art-spend");
        assert!(has_key(
            &rt.rt,
            &chart_type_button_key(&scene_chart_prefix, ChartType::Bar)
        ));
        assert_eq!(
            find_by_key(
                &rt.rt,
                &chart_type_button_key(&scene_chart_prefix, ChartType::Bar)
            )
            .description
            .as_deref(),
            Some("Selected chart type: Bar")
        );
        let scene_bar = chart_bar_chart_key(&scene_chart_prefix, "spend");
        assert!(has_key(&rt.rt, &scene_bar));
        assert_eq!(
            find_by_key(&rt.rt, &format!("{scene_bar}-band-0"))
                .label
                .as_deref(),
            Some("Q1: 1200")
        );
        assert_eq!(
            find_by_key(&rt.rt, &format!("{scene_bar}-band-1"))
                .label
                .as_deref(),
            Some("Q2: 1750")
        );
        assert!(has_key(&rt.rt, &chart_table_key(&scene_chart_prefix)));
        assert_eq!(
            find_by_key(
                &rt.rt,
                &chart_table_cell_key(&scene_chart_prefix, 0, "quarter")
            )
            .text
            .as_deref(),
            Some("Q1")
        );
        assert_eq!(
            find_by_key(
                &rt.rt,
                &chart_table_cell_key(&scene_chart_prefix, 0, "spend")
            )
            .text
            .as_deref(),
            Some("1,200")
        );
        assert!(
            text.contains("Bar ✓"),
            "artifacts scene dark={dark}: {text}"
        );
        assert!(
            !text.contains("Chart preview placeholder"),
            "completed chart artifact must not render the old placeholder: {text}"
        );
        // 08.05 replaces the HTML placeholder with inert highlighted source and an
        // explicit handoff note; raw HTML appears only as literal selectable text.
        let dashboard_prefix = card_prefix(thread, saved_turn, "art-dashboard");
        assert_eq!(
            find_by_key(&rt.rt, &html_source_key(&dashboard_prefix))
                .text
                .as_deref(),
            Some(
                "<div class=\"dashboard\"><h1>Release Health</h1><p>All systems nominal.</p></div>"
            )
        );
        assert!(
            find_by_key(&rt.rt, &html_status_key(&dashboard_prefix))
                .text
                .unwrap_or_default()
                .contains("inert highlighted text")
        );
        assert!(
            rt.rt
                .elements()
                .iter()
                .all(|element| element.role != "iframe" && element.role != "webview"),
            "HTML source must not create an embedded browser/webview element"
        );
        assert!(!text.contains("HTML preview placeholder"), "{text}");
        assert!(!text.contains("__anvil_executed"), "{text}");
        let log = take_preview_invocations();
        assert!(!log.is_empty());
        assert!(log.iter().all(|entry| {
            entry.artifact_id == "art-spend" || entry.artifact_id == "art-dashboard"
        }));
    }

    // Interactions in the headless scene: copy exact source, toggle source and expand.
    let (state, transport, clock) = make_state(false);
    let mut rt = TestRuntime::new(state, clock, false);
    let chart_content = "{\"type\":\"bar\",\"title\":\"Quarterly Spend\",\"xKey\":\"quarter\",\"data\":[{\"quarter\":\"Q1\",\"spend\":1200},{\"quarter\":\"Q2\",\"spend\":1750}]}";
    rt.click_key(&copy_key(thread, saved_turn, "art-spend"));
    assert_eq!(take_copy_request(&mut rt.rt), chart_content);
    rt.click_key(&source_toggle_key(thread, saved_turn, "art-dashboard"));
    assert_eq!(
        find_by_key(&rt.rt, &source_key(thread, saved_turn, "art-dashboard"))
            .text
            .as_deref(),
        Some("<div class=\"dashboard\"><h1>Release Health</h1><p>All systems nominal.</p></div>")
    );
    rt.click_key(&expand_key(thread, saved_turn, "art-spend"));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &expanded_source_key(thread, saved_turn, "art-spend")
        )
        .text
        .as_deref(),
        Some(chart_content)
    );
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn repeated_renders_keep_preview_invocations_bounded_and_deduplicated() {
    let _guard = lock_artifact_test();
    reset_artifact_card_state();
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic test server");
    let mut state = AppState::with_runtime(runtime);
    scenes::artifacts(&mut state);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        preview_invocation_count(),
        2,
        "two completed saved artifacts dispatch once each in the scene"
    );

    // Force many view rebuilds without draining the diagnostic log; each scoped
    // card must overwrite its entry rather than appending per render.
    for _ in 0..24 {
        rt.rt.update(|state, _tx| {
            state.activations = state.activations.wrapping_add(1);
        });
        rt.frame();
        rt.rt.settle_all();
        assert_eq!(
            preview_invocation_count(),
            2,
            "repeated renders must stay bounded to one entry per completed card"
        );
    }
    let drained = take_preview_invocations();
    assert_eq!(drained.len(), 2);
    assert_eq!(
        preview_invocation_count(),
        0,
        "taking the log drains the per-card entries"
    );
    let mut ids: Vec<&str> = drained
        .iter()
        .map(|entry| entry.artifact_id.as_str())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec!["art-dashboard", "art-spend"]);
    assert!(drained.iter().all(|entry| {
        entry.artifact_id == "art-spend" && entry.kind == ArtifactPreviewKind::Chart
            || entry.artifact_id == "art-dashboard" && entry.kind == ArtifactPreviewKind::Html
    }));

    // Rendering again after a drain records the completed cards again but still
    // never accumulates duplicates across repeated frames.
    for _ in 0..12 {
        rt.rt.update(|state, _tx| {
            state.activations = state.activations.wrapping_add(1);
        });
        rt.frame();
        assert_eq!(preview_invocation_count(), 2);
    }
    let drained_again = take_preview_invocations();
    assert_eq!(drained_again.len(), 2);
    assert_eq!(preview_invocation_count(), 0);

    // Repeated control-driven rebuilds (source/expand toggles) also stay bounded.
    let thread = "thread-artifacts";
    let saved_turn = "turn-artifacts-saved";
    for _ in 0..2 {
        for id in ["art-spend", "art-dashboard"] {
            rt.click_key(&source_toggle_key(thread, saved_turn, id));
            assert!(preview_invocation_count() <= 2);
            rt.click_key(&expand_key(thread, saved_turn, id));
            assert!(preview_invocation_count() <= 2);
        }
    }
    viewport_has_no_overflow(&rt.rt, "artifact scene after repeated renders");
    assert_eq!(transport.total_calls(), 0);
}
