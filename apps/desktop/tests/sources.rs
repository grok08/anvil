use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, ItemDisplayRole, ItemEnvelope, ItemStartedEvent, SourceKind,
    SourceRecord, SourceRegisteredEvent, TurnEnvelope, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, SourcesUiState, app,
    app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::views::markdown::scoped_item_key;
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::sources::{
    drawer_close_key, drawer_panel_key, drawer_section_key, drawer_toggle_key, handle_answer_link,
    is_valid_external_url, source_open_key, source_row_key, validate_external_url,
};
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, ExternalOpener, FakeClock, RecordingOpener, RuntimeState, Transport,
};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";

fn lock_sources_test() -> MutexGuard<'static, ()> {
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
            reason: "sources scene and tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "sources scene and tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "sources scene and tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "sources scene and tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "sources scene and tests must not perform network calls",
        })
    }
}

fn source(id: u32, url: &str, title: &str, domain: &str, snippet: &str) -> SourceRecord {
    SourceRecord {
        id,
        url: url.to_owned(),
        title: title.to_owned(),
        domain: domain.to_owned(),
        published_at: Some("2026-12-17".to_owned()),
        snippet: snippet.to_owned(),
        extracted_chars: 1000,
        kind: SourceKind::Web,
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
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn turn_record(
    thread_id: &str,
    turn_id: &str,
    prompt: &str,
    answer: &str,
    sources: Vec<SourceRecord>,
) -> TurnRecord {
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
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:05.000Z".to_owned()),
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
        sources,
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

fn snapshot_for(thread_id: &str, turns: Vec<TurnRecord>) -> ThreadSnapshot {
    let active_path_turn_ids = turns.iter().map(|turn| turn.id.clone()).collect();
    let active_turn = turns.last().map(|turn| turn.id.clone());
    ThreadSnapshot {
        thread: thread_summary(
            thread_id,
            "Sources test conversation",
            active_turn.as_deref(),
        ),
        turns,
        active_path_turn_ids,
    }
}

fn saved_state(
    thread_id: &str,
    turn_id: &str,
    answer: &str,
    sources: Vec<SourceRecord>,
    dark: bool,
) -> (
    AppState,
    Arc<FakeClock>,
    Arc<CountingTransport>,
    Arc<RecordingOpener>,
) {
    let snapshot = snapshot_for(
        thread_id,
        vec![turn_record(
            thread_id,
            turn_id,
            "Which sources support this answer?",
            answer,
            sources,
        )],
    );
    base_state(thread_id, snapshot, dark)
}

fn base_state(
    thread_id: &str,
    snapshot: ThreadSnapshot,
    dark: bool,
) -> (
    AppState,
    Arc<FakeClock>,
    Arc<CountingTransport>,
    Arc<RecordingOpener>,
) {
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let opener = Arc::new(RecordingOpener::default());
    let opener_handle: Arc<dyn ExternalOpener> = opener.clone();
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
        .with_opener(opener_handle);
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
    (state, clock, transport, opener)
}

fn answer_item_key(thread_id: &str, turn_id: &str) -> String {
    scoped_item_key(
        DEFAULT_SERVER_URL,
        thread_id,
        turn_id,
        &format!("item-{turn_id}-answer"),
    )
}

fn turn_scope_key(turn_id: &str) -> String {
    format!("timeline-turn-{turn_id}")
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

fn find_in_scope(
    rt: &Runtime<AppState>,
    scope_key: &str,
    role: &str,
    key: &str,
) -> rune::ElementInfo {
    let scope = find_by_key(rt, scope_key);
    let prefix = format!("{}/", scope.path);
    rt.elements()
        .into_iter()
        .find(|element| {
            element.role == role
                && element.key.as_deref() == Some(key)
                && element.path.starts_with(&prefix)
        })
        .unwrap_or_else(|| panic!("expected {role} '{key}' inside scope '{scope_key}'"))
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
}

impl TestRuntime {
    fn new(state: AppState, _clock: Arc<FakeClock>, dark: bool) -> Self {
        Self::with_size(state, _clock, dark, DEFAULT_WINDOW_SIZE)
    }

    fn with_size(state: AppState, _clock: Arc<FakeClock>, dark: bool, size: (f32, f32)) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(size, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        Self { rt }
    }

    fn frame(&mut self) {
        self.rt.frame(1.0 / 60.0);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.frame();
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

    fn focus_in(&mut self, scope: &str, key: &str) {
        let scope = scope.to_owned();
        let key = key.to_owned();
        self.rt
            .update(move |_state, tx| tx.focus_in(scope, key, true));
        self.frame();
        self.settle();
    }

    fn click_in_scope(&mut self, scope_key: &str, role: &str, key: &str) {
        let scroll_key = scroll_key_for_scope(&self.rt.state.timeline_scope());
        for _ in 0..40 {
            let element = find_in_scope(&self.rt, scope_key, role, key);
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
        let element = find_in_scope(&self.rt, scope_key, role, key);
        let scroller = find_by_key(&self.rt, &scroll_key);
        assert!(
            is_rect_inside(element.rect, scroller.rect),
            "{role} '{key}' rect {:?} must be inside scroll viewport {:?} before clicking",
            element.rect,
            scroller.rect
        );
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "{role} '{key}' must have a clickable rect, got {:?}",
            element.rect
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
fn identical_urls_select_the_highlighted_source_by_id_not_url() {
    let _guard = lock_sources_test();
    let thread = "thread-sources-click";
    let turn = "turn-sources-click";
    let answer = "First [1] and second [3].";
    let shared_url = "https://shared.example.com/report";
    let sources = vec![
        source(
            1,
            shared_url,
            "Alpha Source",
            "shared.example.com",
            "Alpha snippet",
        ),
        source(
            3,
            shared_url,
            "Beta Source",
            "shared.example.com",
            "Beta snippet",
        ),
    ];
    let (state, clock, transport, opener) = saved_state(thread, turn, answer, sources, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);

    let item_key = answer_item_key(thread, turn);
    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn);
    let row1_key = source_row_key(DEFAULT_SERVER_URL, thread, turn, 1);
    let row3_key = source_row_key(DEFAULT_SERVER_URL, thread, turn, 3);

    assert!(find_in_scope(&rt.rt, &item_key, "link", "anvil-cite:1").rect[2] > 0.0);
    assert!(find_in_scope(&rt.rt, &item_key, "link", "anvil-cite:3").rect[2] > 0.0);

    rt.click_in_scope(&item_key, "link", "anvil-cite:3");
    assert!(rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.thread_id.as_deref(), Some(thread));
    assert_eq!(rt.rt.state.sources_ui.turn_id.as_deref(), Some(turn));
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(3));
    assert_eq!(rt.rt.state.clicked_link.as_deref(), Some("anvil-cite:3"));
    assert_eq!(
        opener.count(),
        0,
        "citation presses never call the OS opener"
    );
    assert!(has_key(&rt.rt, &panel_key));
    let row3 = find_by_key(&rt.rt, &row3_key);
    let row1 = find_by_key(&rt.rt, &row1_key);
    assert!(
        row3.description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited source")),
        "row 3 must be highlighted: {row3:?}"
    );
    assert!(
        row1.description
            .as_deref()
            .is_some_and(|text| text.contains("not highlighted")),
        "row 1 must not be highlighted for anvil-cite:3: {row1:?}"
    );
    let rendered = all_text(&rt.rt);
    for expected in [
        "Alpha Source",
        "Beta Source",
        "shared.example.com",
        "Alpha snippet",
        "Beta snippet",
        "Cited",
    ] {
        assert!(
            rendered.contains(expected),
            "drawer missing {expected:?}:\n{rendered}"
        );
    }

    rt.click_in_scope(&item_key, "link", "anvil-cite:1");
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));
    let row1 = find_by_key(&rt.rt, &row1_key);
    let row3 = find_by_key(&rt.rt, &row3_key);
    assert!(
        row1.description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited source"))
    );
    assert!(
        row3.description
            .as_deref()
            .is_some_and(|text| text.contains("not highlighted"))
    );
    let cited_badge = format!("{}-cited-1", panel_key.trim_end_matches("-panel"));
    assert!(has_key(&rt.rt, &cited_badge));
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "identical URL citation drawer");
}

#[test]
fn same_source_id_on_two_turns_resolves_each_turns_current_source_map() {
    let _guard = lock_sources_test();
    let thread = "thread-sources-turns";
    let turn_a = "turn-sources-a";
    let turn_b = "turn-sources-b";
    let snapshot = snapshot_for(
        thread,
        vec![
            turn_record(
                thread,
                turn_a,
                "Turn A question",
                "See [1].",
                vec![source(
                    1,
                    "https://a.example.com/source",
                    "Turn A Source",
                    "a.example.com",
                    "Snippet A",
                )],
            ),
            turn_record(
                thread,
                turn_b,
                "Turn B question",
                "See [1].",
                vec![source(
                    1,
                    "https://b.example.org/source",
                    "Turn B Source",
                    "b.example.org",
                    "Snippet B",
                )],
            ),
        ],
    );
    let (state, clock, _transport, opener) = base_state(thread, snapshot, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();

    let item_a = answer_item_key(thread, turn_a);
    let item_b = answer_item_key(thread, turn_b);
    let panel_a = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn_a);
    let panel_b = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn_b);
    let row_a = source_row_key(DEFAULT_SERVER_URL, thread, turn_a, 1);
    let row_b = source_row_key(DEFAULT_SERVER_URL, thread, turn_b, 1);
    assert_ne!(row_a, row_b);
    assert_ne!(item_a, item_b);

    rt.click_in_scope(&item_b, "link", "anvil-cite:1");
    assert_eq!(rt.rt.state.sources_ui.turn_id.as_deref(), Some(turn_b));
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));
    assert!(has_key(&rt.rt, &panel_b));
    assert!(has_key(&rt.rt, &row_b));
    assert!(!has_key(&rt.rt, &panel_a));
    assert!(!has_key(&rt.rt, &row_a));
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Turn B Source"), "{rendered}");
    assert!(rendered.contains("b.example.org"), "{rendered}");
    assert!(rendered.contains("Snippet B"), "{rendered}");
    assert!(!rendered.contains("Turn A Source"), "{rendered}");
    assert!(!rendered.contains("Snippet A"), "{rendered}");

    rt.click_in_scope(&item_a, "link", "anvil-cite:1");
    assert_eq!(rt.rt.state.sources_ui.turn_id.as_deref(), Some(turn_a));
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));
    assert!(has_key(&rt.rt, &panel_a));
    assert!(has_key(&rt.rt, &row_a));
    assert!(!has_key(&rt.rt, &panel_b));
    assert!(!has_key(&rt.rt, &row_b));
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Turn A Source"), "{rendered}");
    assert!(rendered.contains("a.example.com"), "{rendered}");
    assert!(rendered.contains("Snippet A"), "{rendered}");
    assert!(!rendered.contains("Turn B Source"), "{rendered}");
    assert!(!rendered.contains("Snippet B"), "{rendered}");
    assert_eq!(opener.count(), 0);
}

#[test]
fn live_turn_click_resolves_live_source_map_over_same_id_snapshot_record() {
    let _guard = lock_sources_test();
    let thread = "thread-sources-live";
    let turn = "turn-sources-live";
    let item = "item-turn-sources-live-answer";
    let raw = "Live answer cites [1].";
    let snapshot = snapshot_for(
        thread,
        vec![{
            let mut stale = turn_record(
                thread,
                turn,
                "Live prompt",
                raw,
                vec![source(
                    1,
                    "https://stale.example.com/source",
                    "Stale Snapshot Source",
                    "stale.example.com",
                    "Stale snippet",
                )],
            );
            stale.status = TurnStatus::Running;
            stale
        }],
    );
    let (mut state, clock, _transport, opener) = base_state(thread, snapshot, false);
    state
        .turn_state
        .accept_turn(thread, "Live prompt", MODEL_ID);
    let item_envelope = ItemEnvelope {
        thread_id: thread.to_owned(),
        turn_id: turn.to_owned(),
        item_id: item.to_owned(),
    };
    state.turn_state.apply_event(
        thread,
        1,
        &TurnEvent::ItemStarted(ItemStartedEvent {
            envelope: item_envelope.clone(),
            role: ItemDisplayRole::Bubble,
            item_kind: TurnItemKind::AgentMessage,
        }),
    );
    state.turn_state.apply_event(
        thread,
        2,
        &TurnEvent::SourceRegistered(SourceRegisteredEvent {
            envelope: TurnEnvelope {
                thread_id: thread.to_owned(),
                turn_id: turn.to_owned(),
            },
            source: source(
                1,
                "https://live.example.com/source",
                "Live Source",
                "live.example.com",
                "Live snippet",
            ),
        }),
    );
    state.turn_state.apply_event(
        thread,
        3,
        &TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
            envelope: item_envelope,
            delta: raw.to_owned(),
        }),
    );
    for _ in 0..600 {
        if state
            .turn_state
            .turn(thread)
            .and_then(|live| live.item(item))
            .is_some_and(|live_item| live_item.text == raw)
        {
            break;
        }
        clock.advance(0.1);
        state.turn_state.step();
    }
    let live = state.turn_state.turn(thread).expect("live turn");
    assert_eq!(live.turn_id, turn);
    assert_eq!(live.item(item).expect("live item").text, raw);

    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let item_key = answer_item_key(thread, turn);
    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn);
    let row_key = source_row_key(DEFAULT_SERVER_URL, thread, turn, 1);

    rt.click_in_scope(&item_key, "link", "anvil-cite:1");
    assert!(rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));
    assert!(has_key(&rt.rt, &panel_key));
    assert!(has_key(&rt.rt, &row_key));
    let row = find_by_key(&rt.rt, &row_key);
    assert!(
        row.description
            .as_deref()
            .is_some_and(|text| text.contains("highlighted cited source")),
        "{row:?}"
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Live Source"), "{rendered}");
    assert!(rendered.contains("live.example.com"), "{rendered}");
    assert!(rendered.contains("Live snippet"), "{rendered}");
    assert!(!rendered.contains("Stale Snapshot Source"), "{rendered}");
    assert!(!rendered.contains("Stale snippet"), "{rendered}");
    assert_eq!(opener.count(), 0);
}

#[test]
fn keyboard_activation_opens_dismisses_and_restores_focus_to_the_citation() {
    let _guard = lock_sources_test();
    let thread = "thread-sources-keys";
    let turn = "turn-sources-keys";
    let answer = "See [1] and [2].";
    let sources = vec![
        source(
            1,
            "https://one.example.com/a",
            "First Source",
            "one.example.com",
            "First snippet",
        ),
        source(
            2,
            "https://two.example.org/b",
            "Second Source",
            "two.example.org",
            "Second snippet",
        ),
    ];
    let (state, clock, _transport, opener) = saved_state(thread, turn, answer, sources, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let item_key = answer_item_key(thread, turn);
    let turn_scope = turn_scope_key(turn);
    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn);
    let close_key = drawer_close_key(DEFAULT_SERVER_URL, thread, turn);

    rt.focus_in(&item_key, "anvil-cite:1");
    let focused = focused_element(&rt.rt).expect("citation link focused");
    assert_eq!(focused.role, "link");
    assert_eq!(focused.key.as_deref(), Some("anvil-cite:1"));
    rt.press(Key::Enter);
    assert!(rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));
    assert!(has_key(&rt.rt, &panel_key));
    assert_eq!(opener.count(), 0);

    rt.focus_in(&turn_scope, &close_key);
    let focused = focused_element(&rt.rt).expect("close button focused");
    assert_eq!(focused.role, "button");
    assert_eq!(focused.key.as_deref(), Some(close_key.as_str()));
    rt.press(Key::Enter);
    assert!(!rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, None);
    assert!(!has_key(&rt.rt, &panel_key));
    assert_eq!(rt.rt.state.sources_ui, SourcesUiState::default());
    let restored = focused_element(&rt.rt).expect("focus restored to citation");
    assert_eq!(restored.role, "link");
    assert_eq!(restored.key.as_deref(), Some("anvil-cite:1"));
    let item_path = find_by_key(&rt.rt, &item_key).path;
    assert!(
        restored.path.starts_with(&format!("{item_path}/")),
        "focus must return to the triggering turn's citation link: {} vs {item_path}",
        restored.path
    );

    // Space activates a citation link; Space also dismisses the focused close control.
    rt.focus_in(&item_key, "anvil-cite:2");
    rt.press(Key::Text(" ".into()));
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(2));
    assert!(has_key(&rt.rt, &panel_key));
    rt.focus_in(&turn_scope, &close_key);
    rt.press(Key::Text(" ".into()));
    assert_eq!(rt.rt.state.sources_ui, SourcesUiState::default());
    let restored = focused_element(&rt.rt).expect("focus restored after Space dismissal");
    assert_eq!(restored.key.as_deref(), Some("anvil-cite:2"));

    // Escape dismisses an open drawer and restores the citation with its keyboard focus.
    rt.focus_in(&item_key, "anvil-cite:1");
    rt.press(Key::Enter);
    assert!(rt.rt.state.sources_ui.open);
    rt.focus_in(&turn_scope, &close_key);
    rt.press(Key::Escape);
    assert_eq!(rt.rt.state.sources_ui, SourcesUiState::default());
    assert!(!has_key(&rt.rt, &panel_key));
    let restored = focused_element(&rt.rt).expect("focus restored after Escape dismissal");
    assert_eq!(restored.key.as_deref(), Some("anvil-cite:1"));
    assert_eq!(opener.count(), 0);
}

#[test]
fn forged_ids_and_unsafe_schemes_never_open_and_external_targets_are_validated() {
    let _guard = lock_sources_test();
    let thread = "thread-sources-safety";
    let turn = "turn-sources-safety";
    let answer = concat!(
        "Forged [99](anvil-cite:99) and malformed [0](anvil-cite:0) stay inert. ",
        "Unsafe [js](javascript:alert(1)), [file](file:///etc/hosts), [unknown](unknown:thing). ",
        "External [docs](https://docs.example.com/guide). Also [1] and [2]."
    );
    let sources = vec![
        source(
            1,
            "https://valid.example.com/a?x=1#frag",
            "Valid Source",
            "valid.example.com",
            "Valid snippet",
        ),
        source(
            2,
            "http://",
            "Invalid URL Source",
            "invalid.example",
            "Invalid snippet",
        ),
    ];
    let (state, clock, _transport, opener) = saved_state(thread, turn, answer, sources, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let item_key = answer_item_key(thread, turn);
    let turn_scope = turn_scope_key(turn);
    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn);

    assert!(find_in_scope(&rt.rt, &item_key, "link", "anvil-cite:99").rect[2] > 0.0);
    assert!(find_in_scope(&rt.rt, &item_key, "link", "anvil-cite:0").rect[2] > 0.0);
    assert!(rt.rt.find("javascript:alert(1)").is_none());
    assert!(rt.rt.find("file:///etc/hosts").is_none());
    assert!(rt.rt.find("unknown:thing").is_none());
    assert!(
        find_in_scope(&rt.rt, &item_key, "link", "https://docs.example.com/guide").rect[2] > 0.0
    );

    rt.click_in_scope(&item_key, "link", "anvil-cite:99");
    assert!(!rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, None);
    rt.click_in_scope(&item_key, "link", "anvil-cite:0");
    assert!(!rt.rt.state.sources_ui.open);
    assert_eq!(
        opener.count(),
        0,
        "forged citation IDs must not call the OS opener"
    );

    // Direct handler calls for unsafe/unknown schemes are inert as well.
    for unsafe_url in [
        "javascript:alert(1)",
        "file:///etc/hosts",
        "unknown:thing",
        "anvil-cite:99",
        "anvil-cite:0",
        "http://",
        "https://exa mple.com/path",
    ] {
        assert!(
            !handle_answer_link(&mut rt.rt.state, thread, turn, &item_key, unsafe_url),
            "{unsafe_url} must stay inert"
        );
    }
    assert_eq!(
        opener.count(),
        0,
        "unsafe and invalid destinations must not open"
    );

    // Strict URL validation accepts only safe HTTP(S) destinations.
    for valid in [
        "http://example.com",
        "https://example.com/path?q=1&x=2#frag",
        "https://sub.example.co.uk:8443/a/b",
    ] {
        assert!(is_valid_external_url(valid), "{valid} should validate");
        assert_eq!(validate_external_url(valid).as_deref(), Some(valid));
    }
    for invalid in [
        "http://",
        "https://",
        "https://exa mple.com",
        "ftp://example.com",
        "javascript:alert(1)",
        "file:///C:/secret.txt",
        "unknown:thing",
        "http://user@example.com",
        "https://example.com:0",
        "https://example.com:70000",
        "https://example.com\\evil",
        "HTTPS://EXAMPLE.COM",
        "https://-bad.example.com",
        "",
    ] {
        assert!(
            !is_valid_external_url(invalid),
            "{invalid} should be rejected"
        );
        assert!(validate_external_url(invalid).is_none());
    }

    // A validated direct external answer link calls the opener exactly once.
    rt.click_in_scope(&item_key, "link", "https://docs.example.com/guide");
    assert_eq!(
        opener.calls(),
        vec!["https://docs.example.com/guide".to_owned()]
    );
    assert_eq!(opener.count(), 1);
    assert!(!rt.rt.state.sources_ui.open);

    // Explicit drawer navigation looks the source up by ID, validates its URL and calls once.
    rt.click_in_scope(&item_key, "link", "anvil-cite:1");
    assert!(has_key(&rt.rt, &panel_key));
    assert_eq!(opener.count(), 1, "citation presses do not open externally");
    rt.click_in_scope(
        &turn_scope,
        "button",
        &source_open_key(DEFAULT_SERVER_URL, thread, turn, 1),
    );
    assert_eq!(opener.count(), 2);
    assert_eq!(
        opener.calls().last().map(String::as_str),
        Some("https://valid.example.com/a?x=1#frag")
    );
    assert_eq!(
        opener.calls(),
        vec![
            "https://docs.example.com/guide".to_owned(),
            "https://valid.example.com/a?x=1#frag".to_owned()
        ]
    );

    // An invalid HTTP(S) source URL renders a disabled affordance and never reaches the opener.
    rt.click_in_scope(&item_key, "link", "anvil-cite:2");
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(2));
    let open2_key = source_open_key(DEFAULT_SERVER_URL, thread, turn, 2);
    let open2 = find_by_key(&rt.rt, &open2_key);
    assert_eq!(open2.role, "button");
    assert!(open2.disabled);
    assert!(!open2.focusable);
    assert!(
        open2
            .description
            .as_deref()
            .is_some_and(|text| text.contains("External link unavailable")),
        "{open2:?}"
    );
    rt.click_in_scope(&turn_scope, "button", &open2_key);
    assert_eq!(
        opener.count(),
        2,
        "invalid source URL must not call the opener"
    );
    assert!(!rt.rt.state.open_external_url("http://"));
    assert!(!rt.rt.state.open_external_url("javascript:alert(1)"));
    assert_eq!(opener.count(), 2);
}

#[test]
fn stale_highlight_and_drawer_state_clear_on_dismissal_and_turn_change() {
    let _guard = lock_sources_test();
    let thread = "thread-sources-stale";
    let turn = "turn-sources-old";
    let answer = "See [1].";
    let sources = vec![source(
        1,
        "https://stale.example.com/source",
        "Stale Source",
        "stale.example.com",
        "Stale snippet",
    )];
    let (state, clock, _transport, opener) = saved_state(thread, turn, answer, sources, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    let item_key = answer_item_key(thread, turn);
    let turn_scope = turn_scope_key(turn);
    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, thread, turn);
    let close_key = drawer_close_key(DEFAULT_SERVER_URL, thread, turn);

    rt.click_in_scope(&item_key, "link", "anvil-cite:1");
    assert!(rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));
    assert!(has_key(&rt.rt, &panel_key));

    rt.click_in_scope(&turn_scope, "button", &close_key);
    assert_eq!(rt.rt.state.sources_ui, SourcesUiState::default());
    assert!(!has_key(&rt.rt, &panel_key));
    let restored = focused_element(&rt.rt).expect("dismissal restores focus");
    assert_eq!(restored.key.as_deref(), Some("anvil-cite:1"));

    rt.click_in_scope(&item_key, "link", "anvil-cite:1");
    assert!(rt.rt.state.sources_ui.open);
    assert_eq!(rt.rt.state.sources_ui.highlighted_source_id, Some(1));

    // Replacing the active turn in the same thread clears the old drawer and highlight.
    let new_turn = "turn-sources-new";
    let replacement = snapshot_for(
        thread,
        vec![turn_record(
            thread,
            new_turn,
            "New question",
            "No citations here.",
            Vec::new(),
        )],
    );
    rt.rt.update(move |state, _tx| {
        state.selected_snapshot = Some(replacement);
        state.snapshot_status = LoadState::Ready;
    });
    rt.frame();
    rt.settle();
    assert_eq!(rt.rt.state.sources_ui, SourcesUiState::default());
    assert!(!has_key(&rt.rt, &panel_key));
    assert!(!has_key(
        &rt.rt,
        &source_row_key(DEFAULT_SERVER_URL, thread, turn, 1)
    ));
    assert_eq!(opener.count(), 0);
}

#[test]
fn sources_scene_is_registered_deterministic_isolated_and_renders_the_numbered_drawer() {
    let _guard = lock_sources_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "sources"),
        "sources scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "sources"),
        "sources scene must be registered in scenes::SCENES"
    );

    let make_state = |dark: bool| {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let opener = Arc::new(RecordingOpener::default());
        let opener_handle: Arc<dyn ExternalOpener> = opener.clone();
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
            .with_opener(opener_handle);
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::sources(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 16, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-sources"));
        assert_eq!(state.snapshot_status, LoadState::Ready);
        assert_eq!(
            state.sources_ui.thread_id.as_deref(),
            Some("thread-sources")
        );
        assert_eq!(state.sources_ui.turn_id.as_deref(), Some("turn-sources-1"));
        assert_eq!(state.sources_ui.highlighted_source_id, Some(1));
        assert!(state.sources_ui.open);
        let snapshot = state.selected_snapshot.as_ref().expect("snapshot");
        let turn = snapshot
            .turns
            .iter()
            .find(|turn| turn.id == "turn-sources-1")
            .expect("saved sources turn");
        assert_eq!(turn.sources.len(), 3);
        let answer = turn
            .items
            .iter()
            .find(|item| item.kind == TurnItemKind::AgentMessage)
            .expect("answer item");
        assert!(
            answer.content.text.contains("[1]") && answer.content.text.contains("[3]"),
            "stored answer text must keep raw citation markers: {}",
            answer.content.text
        );
        assert!(!answer.content.text.contains("anvil-cite:"));
        state.dark = dark;
        (state, transport, clock, opener)
    };

    let (light_state, light_transport, light_clock, light_opener) = make_state(false);
    let mut rt = TestRuntime::new(light_state, light_clock, false);
    rt.settle();
    assert_eq!(light_transport.total_calls(), 0);
    assert_eq!(light_opener.count(), 0);
    viewport_has_no_overflow(&rt.rt, "sources scene light");

    let panel_key = drawer_panel_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1");
    let row1 = source_row_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1", 1);
    let row2 = source_row_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1", 2);
    let row3 = source_row_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1", 3);
    let open1 = source_open_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1", 1);
    let toggle_key = drawer_toggle_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1");
    assert!(has_key(
        &rt.rt,
        &drawer_section_key(DEFAULT_SERVER_URL, "thread-sources", "turn-sources-1")
    ));
    assert!(has_key(&rt.rt, &panel_key));
    assert!(has_key(&rt.rt, &row1));
    assert!(has_key(&rt.rt, &row2));
    assert!(has_key(&rt.rt, &row3));
    assert!(has_key(&rt.rt, &open1));
    let toggle = find_by_key(&rt.rt, &toggle_key);
    assert_eq!(toggle.role, "button");
    assert_eq!(toggle.label.as_deref(), Some("3 sources"));
    assert_eq!(toggle.expanded, Some(true));
    assert_eq!(
        find_by_key(&rt.rt, &row1).description.as_deref(),
        Some("Source 1; highlighted cited source")
    );
    assert_eq!(
        find_by_key(&rt.rt, &row2).description.as_deref(),
        Some("Source 2; not highlighted")
    );
    let open_button = find_by_key(&rt.rt, &open1);
    assert_eq!(open_button.role, "button");
    assert_eq!(
        open_button.label.as_deref(),
        Some("Open source 1: Primary Research Brief")
    );
    assert!(
        open_button
            .description
            .as_deref()
            .is_some_and(|text| text.contains("Open example.com in the system browser")),
        "{open_button:?}"
    );
    let rendered = all_text(&rt.rt);
    for expected in [
        "Sources used in this answer",
        "1",
        "2",
        "3",
        "Primary Research Brief",
        "Desktop Guide",
        "Secondary Commentary",
        "example.com",
        "docs.example.org",
        "First citation sharing the research URL.",
        "Reference for strict external link validation.",
        "Follow-up entry with the same URL as source 1.",
        "Cited",
        "Open source",
    ] {
        assert!(
            rendered.contains(expected),
            "sources scene missing {expected:?}:\n{rendered}"
        );
    }
    assert!(
        rt.rt
            .elements()
            .iter()
            .any(|element| element.role == "heading"
                && (element.text.as_deref() == Some("Sources used in this answer")
                    || element.accessible_name.as_deref() == Some("Sources used in this answer")))
    );
    let a11y = rt.rt.a11y_json();
    assert!(a11y.contains("Sources used in this answer"));
    assert!(a11y.contains("Primary Research Brief"));

    // The scene preserves the injected opener, so clicking the visible affordance is safe.
    rt.click_in_scope(&turn_scope_key("turn-sources-1"), "button", &open1);
    assert_eq!(
        light_opener.calls(),
        vec!["https://example.com/research".to_owned()]
    );
    assert_eq!(light_transport.total_calls(), 0);

    // Dark rendering preserves the drawer and highlights without overflow warnings.
    let (dark_state, dark_transport, dark_clock, dark_opener) = make_state(true);
    let dark_rt = TestRuntime::new(dark_state, dark_clock, true);
    assert_eq!(dark_transport.total_calls(), 0);
    assert_eq!(dark_opener.count(), 0);
    viewport_has_no_overflow(&dark_rt.rt, "sources scene dark");
    assert!(has_key(&dark_rt.rt, &panel_key));
    assert_eq!(
        find_by_key(&dark_rt.rt, &row1).description.as_deref(),
        Some("Source 1; highlighted cited source")
    );
    let dark_text = all_text(&dark_rt.rt);
    assert!(dark_text.contains("Primary Research Brief"));
    assert!(dark_text.contains("Cited"));

    // Compact window check keeps the drawer bounded and warning-free.
    let (compact_state, compact_transport, compact_clock, compact_opener) = make_state(false);
    let compact = TestRuntime::with_size(compact_state, compact_clock, false, (720.0, 640.0));
    assert_eq!(compact_transport.total_calls(), 0);
    assert_eq!(compact_opener.count(), 0);
    viewport_has_no_overflow(&compact.rt, "sources scene compact");
    let compact_panel = find_by_key(&compact.rt, &panel_key);
    assert!(compact_panel.rect[2] > 0.0 && compact_panel.rect[2] <= 720.0);
    assert!(has_key(&compact.rt, &row1));
}
