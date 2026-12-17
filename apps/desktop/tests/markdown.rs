use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anvil_client::protocol::api::{
    ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, AgentMessageReplaceEvent, ItemDisplayRole, ItemEnvelope,
    ItemStartedEvent, TurnCompletedEvent, TurnCompletionStatus, TurnEnvelope, TurnEvent,
    TurnItemKind,
};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, app, app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::theme::AnvilKit;
use anvil_desktop::views::markdown::{
    MARKDOWN_SCENE_LIVE_ANSWER, MARKDOWN_SCENE_SAVED_ANSWER, code_copy_key, code_frame_key,
    scoped_item_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{App, AppSpec, Color, Env, Key, KeyEvent, Mods, PaintCommand, Runtime, Tx, Waker};
use rune_kit::syntax::{Syntax, SyntaxTheme};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";

/// Serializes markdown tests in this binary so parallel OpenMono decoding and layout cannot
/// starve Rune's global Wasmi math worker past its cold-start deadline.
fn lock_markdown_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn unique_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| u64::from(duration.subsec_nanos()));
    u64::from(std::process::id())
        .wrapping_mul(1_000_000)
        .wrapping_add((nanos % 100_000).wrapping_mul(100))
        .wrapping_add(seq)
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
            reason: "markdown scene and tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<anvil_client::protocol::api::ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "markdown scene and tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<anvil_client::protocol::memory::Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "markdown scene and tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "markdown scene and tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "markdown scene and tests must not perform network calls",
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

fn saved_snapshot(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    prompt: &str,
    answer: &str,
) -> ThreadSnapshot {
    let summary = thread_summary(thread_id, "Markdown test conversation", Some(turn_id));
    let turn = TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: "client-markdown-test".to_owned(),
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
            item_record(item_id, turn_id, 2, TurnItemKind::AgentMessage, answer),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    ThreadSnapshot {
        thread: summary,
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id.to_owned()],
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

fn saved_state(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    answer: &str,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let snapshot = saved_snapshot(thread_id, turn_id, item_id, "Markdown test prompt", answer);
    base_state(thread_id, snapshot, dark)
}

fn live_state(thread_id: &str, dark: bool) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let summary = thread_summary(thread_id, "Live Markdown test", None);
    let snapshot = ThreadSnapshot {
        thread: summary,
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let (mut state, clock, transport) = base_state(thread_id, snapshot, dark);
    state
        .turn_state
        .accept_turn(thread_id, "Stream a Markdown answer.", MODEL_ID);
    (state, clock, transport)
}

fn render(state: AppState, dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .wheel_glide(false)
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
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

#[test]
fn snake_case_plain_prose_keeps_exact_text_without_markdown_bidi_isolates_in_both_themes() {
    let _guard = lock_markdown_test();
    let source = "Turns outside active_path_turn_ids are ignored, and missing path IDs are reported without interrupting the rest of the transcript.";
    for dark in [false, true] {
        let thread = "thread-snake-prose";
        let turn = "turn-snake-prose";
        let item = "itm-snake-prose";
        let (state, clock, transport) = saved_state(thread, turn, item, source, dark);
        let mut rt = TestRuntime::new(state, clock, dark);
        rt.settle();
        assert_eq!(transport.total_calls(), 0);
        let item_key = scoped_item_key(DEFAULT_SERVER_URL, thread, turn, item);
        let node = find_by_key(&rt.rt, &item_key);
        assert_eq!(
            node.role, "text",
            "snake_case prose must stay on the plain-text path at dark={dark}"
        );
        assert_eq!(
            node.text.as_deref(),
            Some(source),
            "plain prose must preserve exact raw text at dark={dark}"
        );
        let rendered = all_text(&rt.rt);
        assert!(!rendered.contains('\u{2066}') && !rendered.contains('\u{2069}'));
        assert!(
            rendered.contains(source),
            "snake_case prose must not receive bidi isolates at dark={dark}:\n{rendered}"
        );
        viewport_has_no_overflow(&rt.rt, "snake_case plain prose");
    }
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

    fn feed(&mut self, thread_id: &str, event: TurnEvent) {
        self.seq += 1;
        let seq = self.seq;
        let thread_id = thread_id.to_owned();
        self.rt.update(move |state, _tx| {
            state.turn_state.apply_event(&thread_id, seq, &event);
        });
    }

    fn pump_until_item(&mut self, thread_id: &str, item_id: &str, expected: &str) {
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
                return;
            }
        }
        panic!(
            "item {item_id} did not settle to expected text; actual={:?}",
            self.rt
                .state
                .turn_state
                .turn(thread_id)
                .and_then(|live| live.item(item_id))
                .map(|item| item.text.clone())
        );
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

    fn click_key(&mut self, key: &str) {
        let scroll_key = scroll_key_for_scope(&self.rt.state.timeline_scope());
        for _ in 0..24 {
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
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.rt.settle_all();
        self.frame();
    }
}

fn ev_item_started(thread: &str, turn: &str, item: &str) -> TurnEvent {
    TurnEvent::ItemStarted(ItemStartedEvent {
        envelope: ItemEnvelope {
            thread_id: thread.to_owned(),
            turn_id: turn.to_owned(),
            item_id: item.to_owned(),
        },
        role: ItemDisplayRole::Bubble,
        item_kind: TurnItemKind::AgentMessage,
    })
}

fn ev_delta(thread: &str, turn: &str, item: &str, delta: &str) -> TurnEvent {
    TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: ItemEnvelope {
            thread_id: thread.to_owned(),
            turn_id: turn.to_owned(),
            item_id: item.to_owned(),
        },
        delta: delta.to_owned(),
    })
}

fn ev_replace(thread: &str, turn: &str, item: &str, text: &str) -> TurnEvent {
    TurnEvent::AgentMessageReplace(AgentMessageReplaceEvent {
        envelope: ItemEnvelope {
            thread_id: thread.to_owned(),
            turn_id: turn.to_owned(),
            item_id: item.to_owned(),
        },
        text: text.to_owned(),
    })
}

fn ev_completed(thread: &str, turn: &str) -> TurnEvent {
    TurnEvent::TurnCompleted(TurnCompletedEvent {
        envelope: TurnEnvelope {
            thread_id: thread.to_owned(),
            turn_id: turn.to_owned(),
        },
        status: TurnCompletionStatus::Completed,
        usage: None,
        error: None,
    })
}

fn viewport_has_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
}

fn math_img_elements(rt: &Runtime<AppState>) -> Vec<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .filter(|element| element.role == "img" && element.key.as_deref() == Some("math"))
        .collect()
}

fn color_matches(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 1e-3
        && (a.g - b.g).abs() < 1e-3
        && (a.b - b.b).abs() < 1e-3
        && (a.a - b.a).abs() < 1e-3
}

fn color_hex(color: Color) -> String {
    format!(
        "#{:02x}{:02x}{:02x}{:02x}",
        (color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
        (color.a.clamp(0.0, 1.0) * 255.0).round() as u8
    )
}

#[test]
fn markdown_scene_is_registered_deterministic_isolated_and_preserves_math_and_raw_answers() {
    let _guard = lock_markdown_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "markdown"),
        "markdown scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "markdown"),
        "markdown scene must be registered in scenes::SCENES"
    );

    let make_state = |dark: bool| {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::markdown(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 16, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-markdown"));
        assert_eq!(
            state.selected_model,
            Some(ModelSelection::Provider(MODEL_ID.to_owned()))
        );
        assert_eq!(state.snapshot_status, LoadState::Ready);
        assert!(state.running_thread_ids.contains("thread-markdown"));
        let saved = state
            .selected_snapshot
            .as_ref()
            .expect("saved snapshot")
            .turns
            .iter()
            .find(|turn| turn.id == "turn-markdown-saved")
            .expect("saved turn");
        let saved_answer = saved
            .items
            .iter()
            .find(|item| item.id == "item-turn-markdown-saved-answer")
            .expect("saved answer item");
        assert_eq!(saved_answer.content.text, MARKDOWN_SCENE_SAVED_ANSWER);
        assert_eq!(saved.status, TurnStatus::Completed);
        let live = state
            .turn_state
            .turn("thread-markdown")
            .expect("live markdown turn");
        assert_eq!(live.turn_id, "turn-markdown-live");
        assert_eq!(live.status, TurnStatus::Running);
        assert_eq!(
            live.item("itm-markdown-live").expect("live item").text,
            MARKDOWN_SCENE_LIVE_ANSWER
        );
        state.dark = dark;
        (state, transport, clock)
    };

    let (light_state, light_transport, _light_clock) = make_state(false);
    let light_rt = render(light_state, false);
    assert_eq!(
        light_transport.total_calls(),
        0,
        "markdown scene must make zero network requests"
    );
    viewport_has_no_overflow(&light_rt, "markdown scene light");

    let saved_key = scoped_item_key(
        DEFAULT_SERVER_URL,
        "thread-markdown",
        "turn-markdown-saved",
        "item-turn-markdown-saved-answer",
    );
    let live_key = scoped_item_key(
        DEFAULT_SERVER_URL,
        "thread-markdown",
        "turn-markdown-live",
        "itm-markdown-live",
    );
    assert!(has_key(&light_rt, &saved_key));
    assert!(has_key(&light_rt, &live_key));
    assert!(has_key(&light_rt, &code_frame_key(&saved_key, 0)));
    assert!(has_key(&light_rt, &code_frame_key(&live_key, 0)));
    assert!(has_key(&light_rt, &code_copy_key(&saved_key, 0)));
    assert!(has_key(&light_rt, &code_copy_key(&live_key, 0)));

    let light_text = all_text(&light_rt);
    for expected in [
        "Markdown answer",
        "Validated citation 1 and external reference Anvil Docs share this paragraph.",
        "Native GPU UI",
        "Isolated",
        "Verified",
        "Inline equation",
        "Invalid equation",
        "keeps its readable source.",
        "Partial link:",
        "Alpha",
        "Beta",
        "streaming_fence",
        "count = 42",
        "rust · streaming",
        "Copy code",
    ] {
        assert!(
            light_text.contains(expected),
            "markdown scene light missing {expected:?}:\n{light_text}"
        );
    }
    assert!(
        light_rt.elements().iter().any(
            |element| element.role == "figure" && element.label.as_deref() == Some("Flowchart")
        ),
        "mermaid diagram must render as a labelled Flowchart figure"
    );
    assert!(
        light_text.contains("\\badmacro{x}"),
        "invalid TeX must stay readable:\n{light_text}"
    );
    assert!(
        light_text.contains("\\int_0^1 x^2 \\, dx = \\frac{1}{3}")
            || math_img_elements(&light_rt)
                .iter()
                .any(|img| img.label.as_deref() == Some("\\int_0^1 x^2 \\, dx = \\frac{1}{3}")),
        "valid display TeX must be readable or typeset"
    );

    let (dark_state, dark_transport, dark_clock) = make_state(true);
    let mut dark_rt = TestRuntime::new(dark_state, dark_clock, true);
    dark_rt.settle();
    assert_eq!(
        dark_transport.total_calls(),
        0,
        "markdown scene must stay offline in dark theme"
    );
    viewport_has_no_overflow(&dark_rt.rt, "markdown scene dark");
    let dark_text = all_text(&dark_rt.rt);
    for expected in [
        "Markdown answer",
        "Native GPU UI",
        "Partial link:",
        "Alpha",
        "Beta",
        "streaming_fence",
        "rust · streaming",
        "Copy code",
    ] {
        assert!(
            dark_text.contains(expected),
            "markdown scene dark missing {expected:?}:\n{dark_text}"
        );
    }

    // The workspace theme toggle switches the scene without losing Markdown content.
    let toggle = find_by_key(&dark_rt.rt, "theme-toggle");
    let x = toggle.rect[0] + toggle.rect[2] * 0.5;
    let y = toggle.rect[1] + toggle.rect[3] * 0.5;
    dark_rt.rt.pointer_move(x, y);
    dark_rt.frame();
    dark_rt.rt.pointer_down(x, y);
    dark_rt.rt.pointer_up(x, y);
    dark_rt.frame();
    dark_rt.settle();
    assert!(!dark_rt.rt.state.dark, "theme toggle must return to light");
    assert!(all_text(&dark_rt.rt).contains("Markdown answer"));
    viewport_has_no_overflow(&dark_rt.rt, "markdown scene after theme toggle");
}

#[test]
fn live_answer_streams_partial_link_growing_table_unclosed_fence_and_verified_replacement() {
    let _guard = lock_markdown_test();
    let thread = "thread-markdown-live-test";
    let turn = "turn-markdown-live-test";
    let item = "itm-markdown-live-test";
    let (state, clock, transport) = live_state(thread, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    rt.feed(thread, ev_item_started(thread, turn, item));

    // Partial link: readable text appears immediately without a clickable destination yet.
    let chunk_link = "See [Anvil Do";
    rt.feed(thread, ev_delta(thread, turn, item, chunk_link));
    rt.pump_until_item(thread, item, chunk_link);
    assert!(
        all_text(&rt.rt).contains("Anvil Do"),
        "partial link text must stay readable:\n{}",
        all_text(&rt.rt)
    );
    assert!(
        rt.rt.find("https://anvil.example.com/docs").is_none(),
        "partial link must not expose a clickable destination yet"
    );
    assert!(
        rt.rt.elements().iter().all(|element| !element.revealing),
        "streaming_motion(false) must not start a second reveal animation"
    );
    assert!(
        !rt.rt.animating(),
        "streaming_motion(false) must not request animation frames"
    );
    viewport_has_no_overflow(&rt.rt, "partial link");

    // Complete link plus table header and first row.
    let chunk_table_start = "cs](https://anvil.example.com/docs) and a table:\n\n| Name | Value |\n| --- | --- |\n| Alpha | 1 |\n";
    let text_after_link = format!("{chunk_link}{chunk_table_start}");
    rt.feed(thread, ev_delta(thread, turn, item, chunk_table_start));
    rt.pump_until_item(thread, item, &text_after_link);
    assert!(
        rt.rt.find("https://anvil.example.com/docs").is_some(),
        "completed link must become clickable"
    );
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Anvil Docs"), "{rendered}");
    assert!(rendered.contains("Alpha"), "{rendered}");
    assert!(rendered.contains('1'), "{rendered}");
    // No second reveal delay: the scheduled text is drawn in full on the settling frame.
    assert!(
        rt.rt.elements().iter().all(|element| !element.revealing),
        "markdown must draw scheduled text without its own reveal delay"
    );
    assert!(!rt.rt.animating());

    // Growing table row.
    let chunk_table_row = "| Beta | 2 |\n";
    let text_after_row = format!("{text_after_link}{chunk_table_row}");
    rt.feed(thread, ev_delta(thread, turn, item, chunk_table_row));
    rt.pump_until_item(thread, item, &text_after_row);
    let rendered = all_text(&rt.rt);
    assert!(
        rendered.contains("Alpha") && rendered.contains("Beta"),
        "{rendered}"
    );
    assert!(
        rt.rt
            .elements()
            .iter()
            .any(|element| element.role == "table"),
        "growing table must remain a table"
    );
    viewport_has_no_overflow(&rt.rt, "growing table");

    // Unclosed code fence streams as highlighted source with an open frame and copy button.
    let chunk_fence = "\n```rust\nfn main() {\n    let count = 42;\n";
    let text_with_fence = format!("{text_after_row}{chunk_fence}");
    rt.feed(thread, ev_delta(thread, turn, item, chunk_fence));
    rt.pump_until_item(thread, item, &text_with_fence);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("fn main()"), "{rendered}");
    assert!(rendered.contains("let count = 42;"), "{rendered}");
    assert!(rendered.contains("rust · streaming"), "{rendered}");
    let item_key = scoped_item_key(DEFAULT_SERVER_URL, thread, turn, item);
    let open_frame_key = code_frame_key(&item_key, 0);
    let copy_key = code_copy_key(&item_key, 0);
    assert!(has_key(&rt.rt, &open_frame_key));
    assert!(has_key(&rt.rt, &copy_key));
    viewport_has_no_overflow(&rt.rt, "unclosed fence");

    let open_code = "fn main() {\n    let count = 42;";
    rt.click_key(&copy_key);
    let copied = rt.rt.take_copy_request().expect("copy write request");
    assert_eq!(
        &*copied, open_code,
        "code copy must copy the open fence body exactly"
    );
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn(thread)
            .and_then(|live| live.item(item))
            .map(|live_item| live_item.text.as_str()),
        Some(text_with_fence.as_str()),
        "copying code must not modify stored answer text"
    );
    assert!(all_text(&rt.rt).contains("Copied"));
    rt.time += 2.1;
    rt.clock.set(rt.time);
    rt.frame();
    rt.settle();
    assert!(
        all_text(&rt.rt).contains("Copy code"),
        "copy confirmation must revert after its duration"
    );

    // Close the fence: the streaming marker drops and copy includes the closing brace.
    let chunk_close = "}\n```\n";
    let text_closed = format!("{text_with_fence}{chunk_close}");
    rt.feed(thread, ev_delta(thread, turn, item, chunk_close));
    rt.pump_until_item(thread, item, &text_closed);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("rust"), "{rendered}");
    assert!(!rendered.contains("rust · streaming"), "{rendered}");
    rt.click_key(&copy_key);
    let copied = rt.rt.take_copy_request().expect("copy write request");
    assert_eq!(&*copied, "fn main() {\n    let count = 42;\n}");

    // Verified replacement atomically replaces provisional prose and code.
    let replacement = r#"Verified replacement:

| Step | State |
| --- | --- |
| Replace | Applied |

```rust
fn final_answer() -> bool {
    true
}
```

See [Anvil Docs](https://anvil.example.com/docs)."#;
    rt.feed(thread, ev_replace(thread, turn, item, replacement));
    rt.pump_until_item(thread, item, replacement);
    let rendered = all_text(&rt.rt);
    assert!(rendered.contains("Verified replacement:"), "{rendered}");
    assert!(
        rendered.contains("Replace") && rendered.contains("Applied"),
        "{rendered}"
    );
    assert!(rendered.contains("fn final_answer() -> bool"), "{rendered}");
    assert!(!rendered.contains("streaming_fence"), "{rendered}");
    assert!(!rendered.contains("Beta"), "{rendered}");
    assert!(
        rt.rt.find("https://anvil.example.com/docs").is_some(),
        "replacement link must be clickable"
    );
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn(thread)
            .and_then(|live| live.item(item))
            .map(|live_item| live_item.text.as_str()),
        Some(replacement),
        "replacement must preserve raw answer text"
    );
    rt.click_key(&copy_key);
    let copied = rt.rt.take_copy_request().expect("copy write request");
    assert_eq!(&*copied, "fn final_answer() -> bool {\n    true\n}");
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn(thread)
            .and_then(|live| live.item(item))
            .map(|live_item| live_item.text.as_str()),
        Some(replacement),
        "copying replacement code must not modify stored answer text"
    );
    viewport_has_no_overflow(&rt.rt, "verified replacement");

    // Completion drops streaming mode; the same Markdown path renders identically to a saved
    // answer with the same scoped thread/turn/item identity.
    rt.feed(thread, ev_completed(thread, turn));
    rt.pump_until_final(thread);
    assert!(
        rt.rt
            .state
            .turn_state
            .turn(thread)
            .is_some_and(|live| live.status == TurnStatus::Completed && live.final_status_applied())
    );
    let live_signature = markdown_subtree_signature(&rt.rt, &item_key);
    assert!(!live_signature.is_empty());

    let (saved, saved_clock, saved_transport) = saved_state(thread, turn, item, replacement, false);
    let saved_rt = render_with_clock(saved, saved_clock, false);
    assert_eq!(saved_transport.total_calls(), 0);
    let saved_signature = markdown_subtree_signature(&saved_rt, &item_key);
    assert_eq!(
        live_signature, saved_signature,
        "completed live answer and saved answer must use the same Markdown renderer layout"
    );
}

fn render_with_clock(state: AppState, clock: Arc<FakeClock>, dark: bool) -> Runtime<AppState> {
    let mut test_rt = TestRuntime::new(state, clock, dark);
    test_rt.settle();
    test_rt.rt
}

#[derive(Debug, PartialEq)]
struct SubtreeSignature {
    role: String,
    key: Option<String>,
    label: Option<String>,
    text: Option<String>,
    rect: [f32; 4],
    text_color: Option<(f32, f32, f32, f32)>,
    font_family: Option<String>,
    font_size: Option<f32>,
    font_weight: Option<f32>,
}

fn markdown_subtree_signature(rt: &Runtime<AppState>, root_key: &str) -> Vec<SubtreeSignature> {
    let elements = rt.elements();
    let root_path = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(root_key))
        .unwrap_or_else(|| panic!("missing markdown root {root_key}"))
        .path
        .clone();
    let prefix = format!("{root_path}/");
    elements
        .into_iter()
        .filter(|element| element.path == root_path || element.path.starts_with(&prefix))
        .map(|element| SubtreeSignature {
            role: element.role.to_owned(),
            key: element.key,
            label: element.label,
            text: element.text,
            rect: element.rect,
            text_color: element.text_color.map(|c| (c.r, c.g, c.b, c.a)),
            font_family: element
                .text_style
                .as_ref()
                .and_then(|style| style.family.clone()),
            font_size: element.text_style.as_ref().map(|style| style.size),
            font_weight: element.text_style.as_ref().map(|style| style.weight),
        })
        .collect()
}

#[test]
fn saved_code_uses_theme_syntax_colors_and_copy_preserves_stored_answer_in_both_themes() {
    let _guard = lock_markdown_test();
    let source = r#"```rust
pub fn markdown_ready(streaming: bool) -> bool {
    streaming || !streaming
}
```
"#;
    let expected_code =
        "pub fn markdown_ready(streaming: bool) -> bool {\n    streaming || !streaming\n}";
    let mut theme_color_sets = Vec::new();

    for dark in [false, true] {
        let thread = "thread-syntax";
        let turn = "turn-syntax";
        let item = "itm-syntax";
        let (state, clock, transport) = saved_state(thread, turn, item, source, dark);
        let mut rt = TestRuntime::new(state, clock, dark);
        rt.settle();
        assert_eq!(transport.total_calls(), 0);
        viewport_has_no_overflow(&rt.rt, "saved syntax answer");

        let item_key = scoped_item_key(DEFAULT_SERVER_URL, thread, turn, item);
        let copy_key = code_copy_key(&item_key, 0);
        assert!(has_key(&rt.rt, &copy_key));
        let rendered = all_text(&rt.rt);
        assert!(rendered.contains("markdown_ready"), "{rendered}");
        assert!(
            rt.rt
                .elements()
                .iter()
                .any(|element| element.role == "code")
        );

        // Verify the actual painted text runs: code tokens are split into span runs with the
        // Anvil theme's syntax colours, rather than one uniform text colour.
        let frame = rt.rt.frame_snapshot(0.0);
        let mut code_runs = Vec::new();
        for command in &frame.snapshot.commands {
            if let PaintCommand::Text(run) = command
                && (run.display.contains("markdown_ready") || run.display.contains("streaming ||"))
            {
                let text = run.display[run.bytes.clone()].to_owned();
                code_runs.push((text, run.color));
            }
        }
        assert!(
            code_runs.len() >= 3,
            "code block must paint multiple syntax runs, got {code_runs:?}"
        );
        let theme = SyntaxTheme::from_kit(&AnvilKit::kit(dark));
        let keyword = theme.color(Syntax::Keyword);
        let function = theme.color(Syntax::Function);
        assert!(
            code_runs
                .iter()
                .any(|(text, color)| text.contains("fn") && color_matches(*color, keyword)),
            "keyword span must use theme keyword colour {}; runs={:?}",
            color_hex(keyword),
            code_runs
                .iter()
                .map(|(t, c)| (t.clone(), color_hex(*c)))
                .collect::<Vec<_>>()
        );
        assert!(
            code_runs
                .iter()
                .any(|(text, color)| text.contains("markdown_ready")
                    && color_matches(*color, function)),
            "function span must use theme function colour {}; runs={:?}",
            color_hex(function),
            code_runs
                .iter()
                .map(|(t, c)| (t.clone(), color_hex(*c)))
                .collect::<Vec<_>>()
        );
        let mut distinct = Vec::new();
        for (_, color) in &code_runs {
            if !distinct
                .iter()
                .any(|existing| color_matches(*existing, *color))
            {
                distinct.push(*color);
            }
        }
        assert!(
            distinct.len() >= 3,
            "code block must paint at least three distinct syntax colours: {:?}",
            distinct.iter().map(|c| color_hex(*c)).collect::<Vec<_>>()
        );
        theme_color_sets.push(
            distinct
                .iter()
                .map(|color| color_hex(*color))
                .collect::<Vec<_>>(),
        );

        // Copy fidelity through Rune's clipboard request path, without changing stored text.
        rt.click_key(&copy_key);
        let copied = rt.rt.take_copy_request().expect("copy write request");
        assert_eq!(&*copied, expected_code);
        assert_eq!(
            rt.rt
                .state
                .selected_snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.turns.first())
                .and_then(|turn| turn.items.last())
                .map(|item| item.content.text.as_str()),
            Some(source),
            "copy must not modify the stored answer source"
        );
        let stored_source = rt
            .rt
            .state
            .selected_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.turns.first())
            .and_then(|turn| turn.items.last())
            .map(|item| item.content.text.clone())
            .expect("saved source item");
        assert_eq!(stored_source, source);

        if !dark {
            // selectable + copy_source keeps raw Markdown source available for copying.
            let clipboard = rune::clipboard::memory();
            rt.rt.use_clipboard(&clipboard);
            rt.rt.update(|_state, tx| {
                tx.select_all_text(&item_key);
            });
            rt.frame();
            rt.rt.key(KeyEvent {
                key: Key::Command('c'),
                mods: Mods::CMD,
            });
            rt.frame();
            let copied_source = clipboard
                .text()
                .expect("raw Markdown clipboard text")
                .to_string();
            assert_eq!(
                copied_source.trim_end(),
                source.trim_end(),
                "select-all copy must preserve raw Markdown answer source"
            );
        }
    }

    assert_ne!(
        theme_color_sets[0], theme_color_sets[1],
        "light and dark themes must use distinct syntax colour sets"
    );
}

#[test]
fn rich_answer_trailing_whitespace_stays_render_only_and_copy_source_has_no_zwnj() {
    let _guard = lock_markdown_test();
    let source = "Rich **answer** ending with a space ";
    let thread = "thread-markdown-trailing";
    let turn = "turn-markdown-trailing";
    let item = "itm-markdown-trailing";
    let (state, clock, transport) = saved_state(thread, turn, item, source, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.settle();
    assert_eq!(transport.total_calls(), 0);
    let item_key = scoped_item_key(DEFAULT_SERVER_URL, thread, turn, item);
    assert!(has_key(&rt.rt, &item_key));
    let rendered = all_text(&rt.rt);
    assert!(
        rendered.contains("Rich answer ending with a space"),
        "rich answer trailing-space text must remain rendered:\n{rendered}"
    );

    let clipboard = rune::clipboard::memory();
    rt.rt.use_clipboard(&clipboard);
    rt.rt.update(|_state, tx| {
        tx.select_all_text(&item_key);
    });
    rt.frame();
    rt.rt.key(KeyEvent {
        key: Key::Command('c'),
        mods: Mods::CMD,
    });
    rt.frame();
    let copied = clipboard
        .text()
        .expect("raw source clipboard text")
        .to_string();
    assert!(
        !copied.contains('\u{200c}'),
        "copy_source must not leak the render-only zero-width non-joiner: {copied:?}"
    );
    assert_eq!(copied.trim_end(), source.trim_end());
    let stored = rt
        .rt
        .state
        .selected_snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.turns.first())
        .and_then(|turn| turn.items.last())
        .map(|item| item.content.text.as_str());
    assert_eq!(stored, Some(source));
}

#[test]
fn unfinished_equation_stays_readable_then_typesets_and_matches_after_reload() {
    let _guard = lock_markdown_test();
    let uniq = unique_id();
    let display_tex = format!("\\int_0^{{{uniq}}} x^2 dx = \\frac{{1}}{{3}}");
    let opening = format!("Replay check before.\n\n$$\n{display_tex}");
    let closing = "\n$$\n\nReplay check after.";
    let full_answer = format!("{opening}{closing}");
    let thread = format!("thread-math-unfinished-{uniq}");
    let turn = format!("turn-math-unfinished-{uniq}");
    let item = format!("item-{turn}-answer");
    let (state, clock, transport) = live_state(&thread, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    rt.feed(&thread, ev_item_started(&thread, &turn, &item));
    rt.feed(&thread, ev_delta(&thread, &turn, &item, &opening));
    rt.pump_until_item(&thread, &item, &opening);
    let incomplete = all_text(&rt.rt).replace(['\u{2066}', '\u{2069}'], "");
    assert!(
        incomplete.contains(&display_tex),
        "unfinished equation must stay readable while incomplete:\n{incomplete}"
    );
    assert!(
        math_img_elements(&rt.rt).is_empty(),
        "unfinished equation must not claim typeset math images: {:?}",
        math_img_elements(&rt.rt)
    );
    viewport_has_no_overflow(&rt.rt, "unfinished equation");

    rt.feed(&thread, ev_delta(&thread, &turn, &item, closing));
    rt.pump_until_item(&thread, &item, &full_answer);
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        rt.frame();
        rt.rt.settle_all();
        if math_img_elements(&rt.rt).iter().any(|img| {
            img.label.as_deref() == Some(display_tex.as_str())
                && img.rect[2] > 0.0
                && img.rect[3] > 0.0
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "completed unfinished equation did not typeset:\n{}",
            all_text(&rt.rt)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let live_images = math_img_elements(&rt.rt);
    assert_eq!(live_images.len(), 1, "{live_images:?}");
    assert_eq!(live_images[0].label.as_deref(), Some(display_tex.as_str()));
    viewport_has_no_overflow(&rt.rt, "completed replay equation");

    rt.feed(&thread, ev_completed(&thread, &turn));
    rt.pump_until_final(&thread);
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn(&thread)
            .and_then(|live| live.item(&item))
            .map(|live_item| live_item.text.as_str()),
        Some(full_answer.as_str()),
        "completing/replaying the equation preserves the raw answer"
    );

    let (saved, saved_clock, saved_transport) =
        saved_state(&thread, &turn, &item, &full_answer, false);
    assert_eq!(saved_transport.total_calls(), 0);
    let mut saved_rt = TestRuntime::new(saved, saved_clock, false);
    saved_rt.settle();
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        saved_rt.frame();
        saved_rt.rt.settle_all();
        if math_img_elements(&saved_rt.rt).iter().any(|img| {
            img.label.as_deref() == Some(display_tex.as_str())
                && img.rect[2] > 0.0
                && img.rect[3] > 0.0
        }) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "reloaded equation did not typeset:\n{}",
            all_text(&saved_rt.rt)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let saved_images = math_img_elements(&saved_rt.rt);
    assert_eq!(saved_images.len(), 1, "{saved_images:?}");
    assert_eq!(
        saved_images[0].label.as_deref(),
        Some(display_tex.as_str()),
        "reloaded answer must typeset the same completed equation"
    );
    let saved_text = all_text(&saved_rt.rt);
    assert_eq!(saved_text.matches("Replay check before.").count(), 1);
    assert_eq!(saved_text.matches("Replay check after.").count(), 1);
    viewport_has_no_overflow(&saved_rt.rt, "reloaded replay equation");
}

#[test]
fn markdown_math_typesets_valid_and_keeps_invalid_source_in_light_and_dark() {
    let _guard = lock_markdown_test();
    for dark in [false, true] {
        let uniq = unique_id();
        let inline_tex = format!("\\frac{{a_{{{uniq}}}}}{{b_{{{uniq}}}}}");
        let display_tex = format!("\\int_0^{{{uniq}}} x^2 \\, dx = \\frac{{1}}{{3}}");
        let fenced_valid_tex =
            format!("f_{{{uniq}}}(x) = \\sum_{{k=0}}^{{2}} \\binom{{2}}{{k}} x^k");
        let invalid_inline = format!("\\badmacro_{uniq}{{x}}");
        let invalid_fenced = format!("\\brokenfn_{uniq}(x)");
        let answer = format!(
            "Raw inline check: \\${inline_tex}\\$ end.\n\n\
             Inline valid check: ${inline_tex}$ end.\n\n\
             Invalid inline check: ${invalid_inline}$ end.\n\n\
             $$\n{display_tex}\n$$\n\n\
             ```math\n{invalid_fenced}\n```\n\n\
             ```math\n{fenced_valid_tex}\n```\n"
        );
        let thread = format!("thread-math-{uniq}");
        let turn = format!("turn-math-{uniq}");
        let item = format!("item-math-{uniq}");
        let snapshot = saved_snapshot(&thread, &turn, &item, "Typeset math", &answer);
        let (state, _clock, transport) = base_state(&thread, snapshot, dark);
        assert_eq!(transport.total_calls(), 0);

        let (mut rt, signal) = observed_markdown_runtime(state, dark);
        let frame0_imgs = math_img_elements(&rt);
        let frame0_labels: Vec<&str> = frame0_imgs
            .iter()
            .filter_map(|img| img.label.as_deref())
            .collect();
        assert!(
            !frame0_labels.contains(&invalid_inline.as_str())
                && !frame0_labels.contains(&invalid_fenced.as_str()),
            "invalid TeX must never claim typeset math images at dark={dark}: {frame0_labels:?}"
        );
        let initial_text = all_text(&rt);
        for expected in [&inline_tex, &invalid_inline, &invalid_fenced] {
            assert!(
                initial_text.contains(expected),
                "frame 0 must keep readable TeX source {expected:?} at dark={dark}:\n{initial_text}"
            );
        }
        assert!(
            initial_text.contains(&display_tex) || frame0_labels.contains(&display_tex.as_str()),
            "display TeX must be readable source or typeset at dark={dark}"
        );
        assert!(
            initial_text.contains(&fenced_valid_tex)
                || frame0_labels.contains(&fenced_valid_tex.as_str()),
            "fenced TeX must be readable source or typeset at dark={dark}"
        );
        let paragraph_width = |rt_ref: &Runtime<AppState>, prefix: &str| {
            rt_ref
                .elements()
                .into_iter()
                .find(|element| {
                    element.role == "text"
                        && element
                            .text
                            .as_deref()
                            .is_some_and(|text| text.starts_with(prefix))
                })
                .unwrap_or_else(|| panic!("missing math paragraph {prefix:?}"))
                .text_size
                .map_or(0.0, |size| size[0])
        };
        let raw_width = paragraph_width(&rt, "Raw inline check:");
        assert!(raw_width > 50.0, "raw inline source width {raw_width}");

        let deadline = Instant::now() + Duration::from_secs(6);
        let mut wake_events = 0usize;
        let mut imgs = Vec::new();
        let mut inline_settled_width = paragraph_width(&rt, "Inline valid check:");
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() || !signal.wait_until(wake_events + 1, remaining) {
                break;
            }
            wake_events = signal.count();
            rt.frame(1.0 / 60.0);
            let poll_true_hits = TEST_POLL_TRUE_HITS.with(Cell::get);
            imgs = math_img_elements(&rt);
            inline_settled_width = paragraph_width(&rt, "Inline valid check:");
            let labels: Vec<&str> = imgs.iter().filter_map(|img| img.label.as_deref()).collect();
            if labels.contains(&display_tex.as_str())
                && labels.contains(&fenced_valid_tex.as_str())
                && poll_true_hits > 0
                && inline_settled_width < raw_width - 40.0
            {
                break;
            }
        }

        assert!(
            wake_events > 0,
            "worker completion must wake the production setup hook at dark={dark}"
        );
        assert!(
            TEST_POLL_CALLS.with(Cell::get) > 0,
            "production poll hook must run at dark={dark}"
        );
        assert!(
            TEST_POLL_TRUE_HITS.with(Cell::get) > 0,
            "production poll hook must report MathClient::changed() at dark={dark}"
        );
        assert_eq!(
            imgs.len(),
            2,
            "only valid display/fenced equations may produce math images at dark={dark}: {imgs:?}"
        );
        let labels: Vec<&str> = imgs.iter().filter_map(|img| img.label.as_deref()).collect();
        assert!(labels.contains(&display_tex.as_str()), "{labels:?}");
        assert!(labels.contains(&fenced_valid_tex.as_str()), "{labels:?}");
        assert!(
            !labels.contains(&invalid_inline.as_str())
                && !labels.contains(&invalid_fenced.as_str()),
            "invalid equations must not claim typeset images: {labels:?}"
        );
        for img in &imgs {
            assert!(
                img.rect[2] > 0.0 && img.rect[3] > 0.0,
                "typeset math image {img:?} needs positive bounds"
            );
        }
        assert!(
            inline_settled_width > 0.0 && inline_settled_width < raw_width - 40.0,
            "valid inline math must compact its paragraph at dark={dark} (raw {raw_width} -> {inline_settled_width})"
        );
        let settled_text = all_text(&rt);
        for expected in [&invalid_inline, &invalid_fenced] {
            assert!(
                settled_text.contains(expected),
                "invalid TeX must keep readable source {expected:?} at dark={dark}:\n{settled_text}"
            );
        }
        assert!(
            rt.overflow_warnings().is_empty(),
            "math markdown overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
    }
}

// ---- Observed production math hooks -------------------------------------------------------

#[derive(Default)]
struct WakeSignal {
    count: Mutex<usize>,
    ready: Condvar,
}

impl WakeSignal {
    fn record(&self) {
        let mut count = self.count.lock().unwrap_or_else(|error| error.into_inner());
        *count += 1;
        self.ready.notify_all();
    }

    fn count(&self) -> usize {
        *self.count.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn wait_until(&self, target: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut count = self.count.lock().unwrap_or_else(|error| error.into_inner());
        while *count < target {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, result) = self
                .ready
                .wait_timeout(count, remaining)
                .unwrap_or_else(|error| error.into_inner());
            count = guard;
            if result.timed_out() && *count < target {
                return false;
            }
        }
        true
    }
}

type SetupHook = fn(&mut AppState, Waker);
type PollHook = fn(&mut AppState, f64, &mut Tx) -> bool;

thread_local! {
    static PROD_SETUP: Cell<Option<SetupHook>> = const { Cell::new(None) };
    static PROD_POLL: Cell<Option<PollHook>> = const { Cell::new(None) };
    static WAKE_SIGNAL: RefCell<Option<Arc<WakeSignal>>> = const { RefCell::new(None) };
    static TEST_POLL_CALLS: Cell<usize> = const { Cell::new(0) };
    static TEST_POLL_TRUE_HITS: Cell<usize> = const { Cell::new(0) };
}

fn observed_setup(state: &mut AppState, wake: Waker) {
    let setup = PROD_SETUP
        .with(Cell::get)
        .expect("production setup hook captured from app_spec()");
    let signal = WAKE_SIGNAL
        .with(|slot| slot.borrow().clone())
        .expect("wake signal configured before setup");
    let wrapped: Waker = Arc::new(move || {
        signal.record();
        wake();
    });
    setup(state, wrapped);
}

fn observed_poll(state: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    let poll = PROD_POLL
        .with(Cell::get)
        .expect("production poll hook captured from app_spec()");
    TEST_POLL_CALLS.with(|calls| calls.set(calls.get() + 1));
    let changed = poll(state, t, tx);
    if changed {
        TEST_POLL_TRUE_HITS.with(|hits| hits.set(hits.get() + 1));
    }
    changed
}

fn observed_markdown_runtime(state: AppState, dark: bool) -> (Runtime<AppState>, Arc<WakeSignal>) {
    let prod = app_spec();
    let setup = prod
        .setup
        .expect("app_spec() must register setup_math_waker");
    let poll = prod
        .poll
        .expect("app_spec() must register poll_math_changes");
    let signal = Arc::new(WakeSignal::default());
    PROD_SETUP.with(|slot| slot.set(Some(setup)));
    PROD_POLL.with(|slot| slot.set(Some(poll)));
    WAKE_SIGNAL.with(|slot| *slot.borrow_mut() = Some(Arc::clone(&signal)));
    TEST_POLL_CALLS.with(|calls| calls.set(0));
    TEST_POLL_TRUE_HITS.with(|hits| hits.set(0));

    let spec = AppSpec {
        fonts: prod.fonts,
        families: prod.families,
        scenes: prod.scenes,
        setup: Some(observed_setup),
        poll: Some(observed_poll),
        on_key: prod.on_key,
        ..AppSpec::new(
            "Observed Markdown Math",
            DEFAULT_WINDOW_SIZE,
            AppState::default,
            anvil_desktop::view,
        )
    };
    let mut rt = App::new(spec)
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
    rt.frame(0.0);
    (rt, signal)
}
