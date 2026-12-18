//! Task 08.05: safe HTML handoff via inert highlighted source and explicit export.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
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
use anvil_desktop::export::{
    ExportFileWriter, ExportFormat, ExportStatus, ExportWriteError, export_button_key,
    export_scope_key, export_status_key,
};
use anvil_desktop::scenes;
use anvil_desktop::theme::AnvilKit;
use anvil_desktop::views::artifacts::{
    ArtifactPreviewKind, HTML_HANDOFF_NOTE, card_prefix, copy_key, expand_key, expanded_source_key,
    fallback_key, html_handoff_note_key, html_source_key, html_status_key, metadata_key,
    placeholder_key, preview_invocation_count, preview_key, preview_kind_for_mime,
    reset_artifact_card_state, source_key, source_toggle_key, status_key, take_preview_invocations,
    title_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, FakeClock, RecordingOpener, RuntimeState, Transport,
};
use rune::{Env, PaintCommand, Runtime};
use rune_kit::syntax::{Syntax, SyntaxTheme};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const HTML_MIME: &str = "text/html";

const INLINE_SCRIPT_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <title>Release Checklist</title>
  <script>window.__anvil_html_executed = true;</script>
</head>
<body>
  <h1>Release Checklist</h1>
  <p>Inline script fixture stays inert.</p>
  <script>document.body.setAttribute("data-ran", "yes");</script>
</body>
</html>"#;

const MALFORMED_HEAD_HTML: &str = r#"<!doctype html>
<html>
<head>
  <title>Unclosed Head Demo
  <meta name="viewport" content="width=device-width">
<body>
  <h1>Unclosed head still stays inert</h1>
  <style>body { background: #fee; }</style>
</body>
</html>"#;

const EXTERNAL_REFERENCE_HTML: &str = r#"<!doctype html>
<html>
<head>
  <title>External Assets</title>
  <link rel="stylesheet" href="https://example.invalid/tracker.css">
  <script src="https://example.invalid/tracker.js"></script>
</head>
<body>
  <h1>External assets</h1>
  <img src="https://example.invalid/pixel.png" alt="tracking pixel">
  <a href="https://example.invalid/docs">External docs</a>
</body>
</html>"#;

const INCOMPLETE_HTML: &str = r#"<section class="draft"><h1>Partial HTML draft</h1>"#;

fn lock_html_test() -> MutexGuard<'static, ()> {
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
            reason: "HTML handoff tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "HTML handoff tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "HTML handoff tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "HTML handoff tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "HTML handoff tests must not perform network calls",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WriteCall {
    path: PathBuf,
    bytes: Vec<u8>,
    overwrite: bool,
    thread: String,
}

#[derive(Default)]
struct FakeWriterState {
    calls: Vec<WriteCall>,
    outcomes: VecDeque<Result<usize, ExportWriteError>>,
}

/// Fake worker export writer recording exact calls and thread names without
/// touching any real files.
#[derive(Clone, Default)]
struct FakeWriter {
    inner: Arc<Mutex<FakeWriterState>>,
}

impl std::fmt::Debug for FakeWriter {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FakeWriter")
            .field("calls", &self.calls().len())
            .finish()
    }
}

impl FakeWriter {
    fn calls(&self) -> Vec<WriteCall> {
        self.inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .calls
            .clone()
    }
}

impl ExportFileWriter for FakeWriter {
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
        let mut state = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        state.calls.push(WriteCall {
            path: path.to_owned(),
            bytes: bytes.to_vec(),
            overwrite,
            thread,
        });
        match state.outcomes.pop_front() {
            Some(result) => result,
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
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn text_item(id: &str, turn_id: &str, seq: u32, kind: TurnItemKind, text: &str) -> TurnItemRecord {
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
    let mut item = text_item(id, turn_id, seq, TurnItemKind::Artifact, content);
    item.content.artifact_id = artifact_id.map(str::to_owned);
    item.content.mime_type = mime_type.map(str::to_owned);
    item.content.title = title.map(str::to_owned);
    item
}

fn saved_turn(
    thread_id: &str,
    turn_id: &str,
    status: TurnStatus,
    mut items: Vec<TurnItemRecord>,
) -> TurnRecord {
    let next_seq = items.iter().map(|item| item.seq).max().unwrap_or(0) + 1;
    let has_user = items
        .iter()
        .any(|item| item.kind == TurnItemKind::UserMessage);
    let has_answer = items
        .iter()
        .any(|item| item.kind == TurnItemKind::AgentMessage);
    if !has_user {
        items.push(text_item(
            &format!("item-{turn_id}-user"),
            turn_id,
            1,
            TurnItemKind::UserMessage,
            "Create HTML artifacts.",
        ));
    }
    if !has_answer {
        items.push(text_item(
            &format!("item-{turn_id}-answer"),
            turn_id,
            next_seq,
            TurnItemKind::AgentMessage,
            "HTML artifacts are ready.",
        ));
    }
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: "Create HTML artifacts.".to_owned(),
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

#[allow(clippy::too_many_arguments)]
fn base_state(
    thread_id: &str,
    title: &str,
    turns: Vec<TurnRecord>,
    dark: bool,
    writer: &FakeWriter,
    opener: &RecordingOpener,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
        .with_opener(Arc::new(opener.clone()))
        .with_export_writer(Arc::new(writer.clone()));
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic test server");
    let active_path_turn_ids = turns.iter().map(|turn| turn.id.clone()).collect::<Vec<_>>();
    let active_leaf = turns.last().map(|turn| turn.id.clone());
    let snapshot = ThreadSnapshot {
        thread: thread_summary(thread_id, title, active_leaf.as_deref()),
        turns,
        active_path_turn_ids,
    };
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

#[allow(clippy::too_many_arguments)]
fn saved_state(
    thread_id: &str,
    turn_id: &str,
    artifacts: &[(&str, &str, &str, &str)],
    dark: bool,
    writer: &FakeWriter,
    opener: &RecordingOpener,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let items = artifacts
        .iter()
        .enumerate()
        .map(|(index, (artifact_id, title, mime, content))| {
            artifact_item(
                &format!("item-{artifact_id}"),
                turn_id,
                index as u32 + 3,
                Some(artifact_id),
                Some(mime),
                Some(title),
                content,
            )
        })
        .collect();
    let turn = saved_turn(thread_id, turn_id, TurnStatus::Completed, items);
    base_state(
        thread_id,
        "HTML handoff test",
        vec![turn],
        dark,
        writer,
        opener,
    )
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

fn rect_overlap(a: [f32; 4], b: [f32; 4]) -> (f32, f32) {
    let width = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
    let height = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
    (width.max(0.0), height.max(0.0))
}

fn assert_controls_do_not_overlap(rt: &Runtime<AppState>, keys: &[String], label: &str) {
    let rects = keys
        .iter()
        .map(|key| (key.clone(), find_by_key(rt, key).rect))
        .collect::<Vec<_>>();
    for (index, (first_key, first_rect)) in rects.iter().enumerate() {
        assert!(
            first_rect[2] > 0.0 && first_rect[3] > 0.0,
            "{label}: control {first_key} has empty rect {first_rect:?}"
        );
        for (second_key, second_rect) in rects.iter().skip(index + 1) {
            let (width, height) = rect_overlap(*first_rect, *second_rect);
            assert!(
                width <= 0.5 || height <= 0.5,
                "{label}: controls {first_key} {first_rect:?} and {second_key} {second_rect:?} overlap ({width}x{height})"
            );
        }
    }
}

fn assert_no_browser_or_embedded_html_action(rt: &Runtime<AppState>, label: &str) {
    for element in rt.elements() {
        let element_label = element
            .label
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let element_key = element
            .key
            .as_deref()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let mentions_browser_open = element_label.contains("open in browser")
            || element_label.contains("open html")
            || element_label.contains("open in browser")
            || element_key.contains("open-browser")
            || element_key.contains("open_in_browser")
            || element_key.contains("html-open-browser");
        let actionable = element.focusable || element.role == "button" || element.role == "link";
        assert!(
            !(mentions_browser_open && actionable),
            "{label}: found enabled browser/dead action: {element:?}"
        );
        assert!(
            !matches!(
                element.role,
                "iframe" | "webview" | "browser" | "embed" | "object"
            ),
            "{label}: found embedded web content element: {element:?}"
        );
    }
}

fn assert_html_preview_has_no_active_descendants(
    rt: &Runtime<AppState>,
    thread: &str,
    turn: &str,
    artifact_id: &str,
    label: &str,
) {
    let root = find_by_key(rt, &preview_key(thread, turn, artifact_id));
    let root_path = root.path.as_str();
    let child_prefix = format!("{root_path}/");
    for element in rt.elements() {
        if element.path == root_path || element.path.starts_with(&child_prefix) {
            assert!(
                !matches!(
                    element.role,
                    "img" | "iframe" | "webview" | "embed" | "object" | "button" | "link"
                ),
                "{label}: HTML preview must contain only inert text/status nodes: {element:?}"
            );
        }
    }
}

fn assert_html_handoff_surface(
    rt: &Runtime<AppState>,
    thread: &str,
    turn: &str,
    artifact_id: &str,
    expected_title: &str,
    expected_content: &str,
    label: &str,
) {
    let prefix = card_prefix(thread, turn, artifact_id);
    assert_eq!(
        find_by_key(rt, &title_key(thread, turn, artifact_id))
            .text
            .as_deref(),
        Some(expected_title),
        "{label}: title"
    );
    assert_eq!(
        find_by_key(rt, &metadata_key(thread, turn, artifact_id))
            .text
            .as_deref(),
        Some(format!("HTML · {HTML_MIME}").as_str()),
        "{label}: metadata"
    );
    assert_eq!(
        find_by_key(rt, &status_key(thread, turn, artifact_id))
            .text
            .as_deref(),
        Some("Complete"),
        "{label}: completion status"
    );
    assert!(
        has_key(rt, &preview_key(thread, turn, artifact_id)),
        "{label}: completed HTML preview region"
    );
    assert!(!has_key(rt, &placeholder_key(thread, turn, artifact_id)));
    assert!(!has_key(rt, &fallback_key(thread, turn, artifact_id)));
    let source = find_by_key(rt, &html_source_key(&prefix));
    assert_eq!(
        source.text.as_deref(),
        Some(expected_content),
        "{label}: highlighted source must remain exact raw text"
    );
    assert!(
        find_by_key(rt, &html_status_key(&prefix))
            .text
            .as_deref()
            .is_some_and(|text| text.contains("inert highlighted text")),
        "{label}: inert status label"
    );
    assert_eq!(
        find_by_key(rt, &html_handoff_note_key(&prefix))
            .text
            .as_deref(),
        Some(HTML_HANDOFF_NOTE),
        "{label}: explicit handoff explanation"
    );
    assert!(
        HTML_HANDOFF_NOTE.contains("Open in Browser is unavailable")
            && HTML_HANDOFF_NOTE.contains("sandboxed preview")
            && HTML_HANDOFF_NOTE.contains("Export .html")
            && HTML_HANDOFF_NOTE.contains("never renders, executes, or launches model HTML"),
        "handoff note must clearly document the unavailable browser path and export fallback"
    );
    assert!(has_key(rt, &source_toggle_key(thread, turn, artifact_id)));
    assert!(has_key(rt, &expand_key(thread, turn, artifact_id)));
    assert!(has_key(rt, &copy_key(thread, turn, artifact_id)));
    let export = find_by_key(rt, &export_button_key(&prefix, ExportFormat::HtmlSource));
    assert_eq!(export.role, "button");
    assert_eq!(export.label.as_deref(), Some("Export .html"));
    assert!(export.focusable && !export.disabled && !export.inert);
    let controls = vec![
        source_toggle_key(thread, turn, artifact_id),
        expand_key(thread, turn, artifact_id),
        copy_key(thread, turn, artifact_id),
        export_button_key(&prefix, ExportFormat::HtmlSource),
    ];
    assert_controls_do_not_overlap(rt, &controls, label);
    assert_html_preview_has_no_active_descendants(rt, thread, turn, artifact_id, label);
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
    seq: u64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>, dark: bool) -> Self {
        Self::new_with_size(state, clock, dark, DEFAULT_WINDOW_SIZE)
    }

    fn new_with_size(state: AppState, clock: Arc<FakeClock>, dark: bool, size: (f32, f32)) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(size, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        for _ in 0..2 {
            rt.frame(1.0 / 60.0);
        }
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

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.frame();
            if predicate(&self.rt.state) {
                self.settle();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; statuses={:?} pending={}",
                    self.rt.state.export_statuses,
                    self.rt.state.pending_exports.len()
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn pointer_click(&mut self, x: f32, y: f32) {
        self.rt.pointer_move(4.0, 4.0);
        self.frame();
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.settle();
    }

    fn click_key(&mut self, key: &str) {
        let scroll_key = scroll_key_for_scope(&self.rt.state.timeline_scope());
        for _ in 0..100 {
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
        self.pointer_click(x, y);
    }

    fn resolve_save_dialog(&mut self, path: Option<PathBuf>) {
        self.rt
            .resolve_file_dialog(path)
            .expect("resolve save file dialog");
        self.frame();
        self.settle();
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
}

fn status_is_written(state: &AppState, prefix: &str, format: ExportFormat) -> bool {
    matches!(
        state.export_statuses.get(&export_scope_key(prefix, format)),
        Some(ExportStatus::Written { .. })
    )
}

fn status_text(rt: &Runtime<AppState>, prefix: &str, format: ExportFormat) -> String {
    find_by_key(rt, &export_status_key(prefix, format))
        .text
        .unwrap_or_default()
}

fn take_copy_request(rt: &mut Runtime<AppState>) -> String {
    let copied = rt.take_copy_request().expect("artifact copy request");
    assert!(rt.take_copy_request().is_none());
    (*copied).to_owned()
}

fn color_matches(a: rune::Color, b: rune::Color) -> bool {
    (a.r - b.r).abs() < 1e-3
        && (a.g - b.g).abs() < 1e-3
        && (a.b - b.b).abs() < 1e-3
        && (a.a - b.a).abs() < 1e-3
}

#[test]
fn completed_html_artifacts_render_inert_highlighted_source_without_execution_or_network() {
    let _guard = lock_html_test();
    reset_artifact_card_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-html-complete";
    let turn = "turn-html-complete";
    let fixtures = [
        ("art-inline", "Release Checklist", INLINE_SCRIPT_HTML),
        ("art-malformed", "Unclosed Head Demo", MALFORMED_HEAD_HTML),
        ("art-external", "External Assets", EXTERNAL_REFERENCE_HTML),
    ];
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &fixtures
            .iter()
            .map(|(id, title, content)| (*id, *title, HTML_MIME, *content))
            .collect::<Vec<_>>(),
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
    assert!(writer.calls().is_empty());
    assert!(rt.rt.file_dialog().is_none());
    assert_eq!(
        preview_kind_for_mime("text/html; charset=utf-8"),
        Some(ArtifactPreviewKind::Html)
    );

    let invocations = take_preview_invocations();
    assert_eq!(
        invocations.len(),
        3,
        "only completed HTML artifacts dispatch preview: {invocations:?}"
    );
    assert!(
        invocations
            .iter()
            .all(|entry| entry.kind == ArtifactPreviewKind::Html),
        "{invocations:?}"
    );
    let mut ids = invocations
        .iter()
        .map(|entry| entry.artifact_id.as_str())
        .collect::<Vec<_>>();
    ids.sort_unstable();
    assert_eq!(ids, vec!["art-external", "art-inline", "art-malformed"]);

    for (artifact_id, title, content) in fixtures {
        assert_html_handoff_surface(
            &rt.rt,
            thread,
            turn,
            artifact_id,
            title,
            content,
            &format!("completed HTML card {artifact_id}"),
        );
        let prefix = card_prefix(thread, turn, artifact_id);
        // Raw script/markup tokens remain literal selectable source text, and no
        // embedded engine/img/iframe element is created for the HTML source.
        assert_eq!(
            find_by_key(&rt.rt, &html_source_key(&prefix))
                .text
                .as_deref(),
            Some(content)
        );
    }
    assert_no_browser_or_embedded_html_action(&rt.rt, "completed HTML cards");
    assert!(
        find_by_key(
            &rt.rt,
            &html_source_key(&card_prefix(thread, turn, "art-inline"))
        )
        .text
        .unwrap_or_default()
        .contains("window.__anvil_html_executed = true;")
    );
    assert_close_malformed_external(&rt.rt, thread, turn);

    for (artifact_id, _, content) in fixtures {
        rt.click_key(&copy_key(thread, turn, artifact_id));
        assert_eq!(
            take_copy_request(&mut rt.rt),
            content,
            "copy must preserve exact raw HTML bytes"
        );
    }
    let text = all_text(&rt.rt);
    assert!(!text.contains("HTML preview placeholder"), "{text}");

    // Explicit export writes exact raw bytes, never auto-opens, and never uses
    // the browser opener or network even for script/external-reference fixtures.
    for (artifact_id, title, content) in fixtures {
        let prefix = card_prefix(thread, turn, artifact_id);
        rt.click_key(&export_button_key(&prefix, ExportFormat::HtmlSource));
        let (_, options) = rt.rt.file_dialog().expect("HTML export save dialog");
        let expected_name = ExportFormat::HtmlSource.suggested_file_name(Some(title));
        assert_eq!(options.title, "Export HTML source");
        assert_eq!(options.file_name.as_deref(), Some(expected_name.as_str()));
        assert_eq!(
            options.filters,
            vec![("HTML source".to_owned(), vec!["html".to_owned()])]
        );
        let path = PathBuf::from(format!(r"C:\anvil-test-exports\{expected_name}"));
        rt.resolve_save_dialog(Some(path.clone()));
        rt.wait_until("HTML export written", |state| {
            status_is_written(state, &prefix, ExportFormat::HtmlSource)
        });
        let calls = writer.calls();
        let call = calls.last().expect("HTML export write");
        assert_eq!(call.path, path);
        assert_eq!(call.bytes, content.as_bytes());
        assert!(!call.overwrite);
        assert!(call.thread.starts_with("anvil-worker-"));
        assert!(
            status_text(&rt.rt, &prefix, ExportFormat::HtmlSource)
                .contains(&format!("Exported {expected_name}"))
        );
        assert_eq!(opener.count(), 0);
        assert_eq!(transport.total_calls(), 0);
        assert!(rt.rt.file_dialog().is_none());
    }
    assert_eq!(writer.calls().len(), 3);
    assert_no_browser_or_embedded_html_action(&rt.rt, "completed HTML cards after export");
    viewport_has_no_overflow(&rt.rt, "completed HTML cards");
}

/// Helper checking malformed-head/external fixture properties on their exact
/// rendered source nodes without coupling to literal fixture duplication.
fn assert_close_malformed_external(rt: &Runtime<AppState>, thread: &str, turn: &str) {
    let malformed = find_by_key(
        rt,
        &html_source_key(&card_prefix(thread, turn, "art-malformed")),
    );
    let malformed_text = malformed.text.unwrap_or_default();
    assert!(malformed_text.contains("<head>"));
    assert!(malformed_text.contains("<body>"));
    assert!(!malformed_text.contains("</head>"));
    let external = find_by_key(
        rt,
        &html_source_key(&card_prefix(thread, turn, "art-external")),
    );
    let external_text = external.text.unwrap_or_default();
    assert!(external_text.contains("https://example.invalid/tracker.css"));
    assert!(external_text.contains("https://example.invalid/tracker.js"));
    assert!(external_text.contains("https://example.invalid/pixel.png"));
}

#[test]
fn highlighted_html_source_uses_theme_syntax_colors_without_changing_raw_copy() {
    let _guard = lock_html_test();
    reset_artifact_card_state();
    let thread = "thread-html-colors";
    let turn = "turn-html-colors";
    let mut theme_color_sets = Vec::new();
    for dark in [false, true] {
        reset_artifact_card_state();
        let writer = FakeWriter::default();
        let opener = RecordingOpener::new();
        let (state, clock, transport) = saved_state(
            thread,
            turn,
            &[(
                "art-inline",
                "Release Checklist",
                HTML_MIME,
                INLINE_SCRIPT_HTML,
            )],
            dark,
            &writer,
            &opener,
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        rt.settle();
        assert_eq!(transport.total_calls(), 0);
        assert_eq!(opener.count(), 0);
        viewport_has_no_overflow(&rt.rt, &format!("highlighted HTML dark={dark}"));
        let prefix = card_prefix(thread, turn, "art-inline");
        assert_html_handoff_surface(
            &rt.rt,
            thread,
            turn,
            "art-inline",
            "Release Checklist",
            INLINE_SCRIPT_HTML,
            &format!("highlighted HTML dark={dark}"),
        );
        assert!(has_key(&rt.rt, &html_source_key(&prefix)));

        let frame = rt.rt.frame_snapshot(0.0);
        let mut script_runs = Vec::new();
        for command in &frame.snapshot.commands {
            if let PaintCommand::Text(run) = command
                && (run.display.contains("__anvil_html_executed")
                    || run.display.contains("Release Checklist")
                    || run.display.contains("<script>"))
            {
                script_runs.push((run.display[run.bytes.clone()].to_owned(), run.color));
            }
        }
        assert!(
            script_runs.len() >= 3,
            "dark={dark}: HTML source must paint multiple syntax runs, got {script_runs:?}"
        );
        let theme = SyntaxTheme::from_kit(&AnvilKit::kit(dark));
        let palette = [
            Syntax::Keyword,
            Syntax::String,
            Syntax::Number,
            Syntax::Comment,
            Syntax::Type,
            Syntax::Function,
            Syntax::Property,
            Syntax::Punctuation,
            Syntax::Operator,
            Syntax::Attribute,
            Syntax::Variable,
        ]
        .map(|kind| theme.color(kind));
        assert!(
            script_runs
                .iter()
                .any(|(_, color)| palette.iter().any(|entry| color_matches(*color, *entry))),
            "dark={dark}: highlighted runs must use Anvil syntax theme colours: {script_runs:?}"
        );
        let mut distinct = Vec::new();
        for (_, color) in &script_runs {
            if !distinct
                .iter()
                .any(|existing| color_matches(*existing, *color))
            {
                distinct.push(*color);
            }
        }
        assert!(
            distinct.len() >= 2,
            "dark={dark}: HTML source must paint at least two distinct syntax colours, got {}",
            distinct.len()
        );
        let distinct_hex = distinct
            .iter()
            .map(|color| {
                format!(
                    "#{:02x}{:02x}{:02x}{:02x}",
                    (color.r.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (color.g.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (color.b.clamp(0.0, 1.0) * 255.0).round() as u8,
                    (color.a.clamp(0.0, 1.0) * 255.0).round() as u8
                )
            })
            .collect::<Vec<_>>();
        theme_color_sets.push(distinct_hex);

        rt.click_key(&copy_key(thread, turn, "art-inline"));
        assert_eq!(take_copy_request(&mut rt.rt), INLINE_SCRIPT_HTML);
        let stored = rt
            .rt
            .state
            .selected_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.turns.first())
            .and_then(|turn| turn.items.iter().find(|item| item.id == "item-art-inline"))
            .map(|item| item.content.text.clone())
            .expect("stored inline HTML artifact");
        assert_eq!(
            stored, INLINE_SCRIPT_HTML,
            "highlighting/copy must not mutate the stored HTML source"
        );
        assert_eq!(preview_invocation_count(), 1);
        assert_eq!(opener.count(), 0);
        assert_eq!(transport.total_calls(), 0);
    }
    assert_ne!(
        theme_color_sets[0], theme_color_sets[1],
        "light and dark themes must use distinct HTML syntax colour sets"
    );
}

#[test]
fn incomplete_unknown_and_missing_metadata_html_artifacts_remain_inert() {
    let _guard = lock_html_test();
    reset_artifact_card_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-html-gates";
    let complete_turn = "turn-html-gates-complete";
    let failed_turn = "turn-html-gates-failed";
    let complete = saved_turn(
        thread,
        complete_turn,
        TurnStatus::Completed,
        vec![
            artifact_item(
                "item-gate-valid",
                complete_turn,
                3,
                Some("art-valid"),
                Some(HTML_MIME),
                Some("Completed HTML"),
                INLINE_SCRIPT_HTML,
            ),
            artifact_item(
                "item-gate-unknown",
                complete_turn,
                4,
                Some("art-unknown"),
                Some("application/x-anvil-widget"),
                Some("Unknown Widget"),
                "<script>window.__anvil_unknown = true;</script><div>widget</div>",
            ),
            artifact_item(
                "item-gate-missing",
                complete_turn,
                5,
                None,
                None,
                None,
                "<script>window.__anvil_missing = true;</script><p>unlabeled</p>",
            ),
            artifact_item(
                "item-gate-empty",
                complete_turn,
                6,
                Some("art-empty"),
                Some(HTML_MIME),
                Some("Empty HTML"),
                "",
            ),
        ],
    );
    let failed = saved_turn(
        thread,
        failed_turn,
        TurnStatus::Failed,
        vec![artifact_item(
            "item-gate-incomplete",
            failed_turn,
            3,
            Some("art-incomplete"),
            Some(HTML_MIME),
            Some("Interrupted HTML"),
            INCOMPLETE_HTML,
        )],
    );
    let (state, clock, transport) = base_state(
        thread,
        "HTML completion gates",
        vec![complete, failed],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
    let invocations = take_preview_invocations();
    assert_eq!(
        invocations.len(),
        1,
        "only the completed recognized HTML artifact dispatches: {invocations:?}"
    );
    assert_eq!(invocations[0].artifact_id, "art-valid");
    assert_eq!(invocations[0].kind, ArtifactPreviewKind::Html);
    assert_html_handoff_surface(
        &rt.rt,
        thread,
        complete_turn,
        "art-valid",
        "Completed HTML",
        INLINE_SCRIPT_HTML,
        "gated completed HTML card",
    );

    // Unknown MIME, missing MIME and empty content keep their existing inert
    // fallback/compact notes and never gain the HTML handoff/export surface.
    for (artifact_id, fallback_text) in [
        (
            "art-unknown",
            "Preview unavailable for this unknown artifact type",
        ),
        (
            "item-gate-missing",
            "Preview unavailable: missing MIME type",
        ),
        ("art-empty", "Artifact is empty — preview unavailable"),
    ] {
        let prefix = card_prefix(thread, complete_turn, artifact_id);
        assert_eq!(
            find_by_key(&rt.rt, &fallback_key(thread, complete_turn, artifact_id))
                .text
                .as_deref(),
            Some(fallback_text),
            "{artifact_id}: fallback text"
        );
        assert!(!has_key(
            &rt.rt,
            &preview_key(thread, complete_turn, artifact_id)
        ));
        assert!(!has_key(&rt.rt, &html_source_key(&prefix)));
        assert!(!has_key(&rt.rt, &html_status_key(&prefix)));
        assert!(!has_key(&rt.rt, &html_handoff_note_key(&prefix)));
        assert!(!has_key(
            &rt.rt,
            &export_button_key(&prefix, ExportFormat::HtmlSource)
        ));
    }

    // The failed saved HTML artifact remains incomplete/inert with no export.
    let incomplete_prefix = card_prefix(thread, failed_turn, "art-incomplete");
    assert_eq!(
        find_by_key(&rt.rt, &status_key(thread, failed_turn, "art-incomplete"))
            .text
            .as_deref(),
        Some("Incomplete")
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &placeholder_key(thread, failed_turn, "art-incomplete")
        )
        .text
        .as_deref(),
        Some("Artifact incomplete — preview unavailable")
    );
    assert!(!has_key(
        &rt.rt,
        &preview_key(thread, failed_turn, "art-incomplete")
    ));
    assert!(!has_key(&rt.rt, &html_source_key(&incomplete_prefix)));
    assert!(!has_key(
        &rt.rt,
        &export_button_key(&incomplete_prefix, ExportFormat::HtmlSource)
    ));
    assert_eq!(
        preview_invocation_count(),
        0,
        "taking the preview log drains it; gated cards must not re-record new invocations"
    );
    assert_valid_unknown_missing_copy_inert(&mut rt, thread, complete_turn);
    let after_interactions = take_preview_invocations();
    assert!(
        after_interactions.iter().all(
            |entry| entry.artifact_id == "art-valid" && entry.kind == ArtifactPreviewKind::Html
        ),
        "invalid metadata and incomplete HTML artifacts must never dispatch: {after_interactions:?}"
    );
    viewport_has_no_overflow(&rt.rt, "gated HTML artifacts");
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
    assert!(writer.calls().is_empty());

    // Live partial HTML artifact stays inert while streaming and after abort.
    reset_artifact_card_state();
    let live_thread = "thread-html-live";
    let live_turn = "turn-html-live";
    let (mut live_state, live_clock, live_transport) = base_state(
        live_thread,
        "Live HTML draft",
        Vec::new(),
        false,
        &writer,
        &opener,
    );
    live_state
        .completed_refresh_turns
        .insert(live_thread.to_owned(), live_turn.to_owned());
    let mut live = TestRuntime::new(live_state, live_clock, false);
    let partial = "<!doctype html><html><head><script>window.__anvil_live = true;";
    assert!(live.feed(live_thread, ev_turn_started(live_thread, live_turn)));
    assert!(live.feed(
        live_thread,
        ev_artifact_started(live_thread, live_turn, "item-live")
    ));
    assert!(live.feed(
        live_thread,
        ev_artifact_delta(
            live_thread,
            live_turn,
            "item-live",
            "art-live",
            HTML_MIME,
            "Streaming HTML",
            partial
        )
    ));
    live.settle();
    let live_prefix = card_prefix(live_thread, live_turn, "art-live");
    assert_eq!(
        find_by_key(&live.rt, &status_key(live_thread, live_turn, "art-live"))
            .text
            .as_deref(),
        Some("Streaming")
    );
    assert!(
        find_by_key(
            &live.rt,
            &placeholder_key(live_thread, live_turn, "art-live")
        )
        .text
        .unwrap_or_default()
        .contains("Artifact streaming")
    );
    assert!(!has_key(&live.rt, &html_source_key(&live_prefix)));
    assert!(!has_key(
        &live.rt,
        &export_button_key(&live_prefix, ExportFormat::HtmlSource)
    ));
    assert!(!has_key(
        &live.rt,
        &preview_key(live_thread, live_turn, "art-live")
    ));
    assert!(take_preview_invocations().is_empty());
    let aborted = std::cell::Cell::new(false);
    let aborted_ref = &aborted;
    live.rt.update(|state, _tx| {
        aborted_ref.set(
            state
                .turn_state
                .fail_stream(live_thread, "truncated before HTML completed"),
        );
    });
    assert!(aborted.get());
    live.settle();
    assert_eq!(
        find_by_key(&live.rt, &status_key(live_thread, live_turn, "art-live"))
            .text
            .as_deref(),
        Some("Incomplete")
    );
    assert_eq!(
        find_by_key(
            &live.rt,
            &placeholder_key(live_thread, live_turn, "art-live")
        )
        .text
        .as_deref(),
        Some("Artifact incomplete — preview unavailable")
    );
    assert!(!has_key(&live.rt, &html_source_key(&live_prefix)));
    assert!(!has_key(
        &live.rt,
        &export_button_key(&live_prefix, ExportFormat::HtmlSource)
    ));
    assert!(take_preview_invocations().is_empty());
    assert_eq!(live_transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);

    // A completed live HTML item renders the same inert handoff surface once its
    // item and turn complete (fresh thread state so the aborted run stays separate).
    reset_artifact_card_state();
    let live2_thread = "thread-html-live-complete";
    let live2_turn = "turn-html-live-complete";
    let (mut state2, clock2, transport2) = base_state(
        live2_thread,
        "Live HTML complete",
        Vec::new(),
        false,
        &writer,
        &opener,
    );
    state2
        .completed_refresh_turns
        .insert(live2_thread.to_owned(), live2_turn.to_owned());
    let mut live2 = TestRuntime::new(state2, clock2, false);
    assert!(live2.feed(live2_thread, ev_turn_started(live2_thread, live2_turn)));
    assert!(live2.feed(
        live2_thread,
        ev_artifact_started(live2_thread, live2_turn, "item-live-2")
    ));
    assert!(live2.feed(
        live2_thread,
        ev_artifact_delta(
            live2_thread,
            live2_turn,
            "item-live-2",
            "art-live-2",
            HTML_MIME,
            "Completed Live HTML",
            INLINE_SCRIPT_HTML
        )
    ));
    assert!(live2.feed(
        live2_thread,
        ev_item_completed(live2_thread, live2_turn, "item-live-2")
    ));
    assert!(live2.feed(
        live2_thread,
        ev_turn_completed(live2_thread, live2_turn, TurnCompletionStatus::Completed)
    ));
    live2.settle();
    assert_html_handoff_surface(
        &live2.rt,
        live2_thread,
        live2_turn,
        "art-live-2",
        "Completed Live HTML",
        INLINE_SCRIPT_HTML,
        "completed live HTML card",
    );
    assert_eq!(transport2.total_calls(), 0);
    assert_eq!(opener.count(), 0);
}

fn assert_valid_unknown_missing_copy_inert(rt: &mut TestRuntime, thread: &str, turn: &str) {
    // Inert exact source and copy remain unchanged for invalid metadata.
    rt.click_key(&source_toggle_key(thread, turn, "art-unknown"));
    let unknown_source = "<script>window.__anvil_unknown = true;</script><div>widget</div>";
    assert_eq!(
        find_by_key(&rt.rt, &source_key(thread, turn, "art-unknown"))
            .text
            .as_deref(),
        Some(unknown_source)
    );
    rt.click_key(&copy_key(thread, turn, "art-unknown"));
    assert_eq!(take_copy_request(&mut rt.rt), unknown_source);
    let missing_content = "<script>window.__anvil_missing = true;</script><p>unlabeled</p>";
    rt.click_key(&copy_key(thread, turn, "item-gate-missing"));
    assert_eq!(take_copy_request(&mut rt.rt), missing_content);
    rt.click_key(&expand_key(thread, turn, "art-valid"));
    assert_eq!(
        find_by_key(&rt.rt, &expanded_source_key(thread, turn, "art-valid"))
            .text
            .as_deref(),
        Some(INLINE_SCRIPT_HTML)
    );
}

#[test]
fn offline_fallback_exposes_source_copy_and_export_without_browser_or_network() {
    let _guard = lock_html_test();
    reset_artifact_card_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-html-offline";
    let turn = "turn-html-offline";
    let (mut state, clock, transport) = saved_state(
        thread,
        turn,
        &[
            (
                "art-inline",
                "Offline Checklist",
                HTML_MIME,
                INLINE_SCRIPT_HTML,
            ),
            (
                "art-external",
                "Offline External Assets",
                HTML_MIME,
                EXTERNAL_REFERENCE_HTML,
            ),
        ],
        false,
        &writer,
        &opener,
    );
    state.connection_status = ConnectionStatus::Offline;
    state.health_status = LoadState::Failed(anvil_desktop::worker::BackendError::new(
        "connection refused",
    ));
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
    assert!(writer.calls().is_empty());
    assert_eq!(rt.rt.state.connection_status, ConnectionStatus::Offline);

    for (artifact_id, title, content) in [
        ("art-inline", "Offline Checklist", INLINE_SCRIPT_HTML),
        (
            "art-external",
            "Offline External Assets",
            EXTERNAL_REFERENCE_HTML,
        ),
    ] {
        assert_html_handoff_surface(
            &rt.rt,
            thread,
            turn,
            artifact_id,
            title,
            content,
            &format!("offline HTML card {artifact_id}"),
        );
        rt.click_key(&copy_key(thread, turn, artifact_id));
        assert_eq!(take_copy_request(&mut rt.rt), content);
    }
    let prefix = card_prefix(thread, turn, "art-inline");
    let path = PathBuf::from(r"C:\anvil-test-exports\offline-checklist.html");
    rt.click_key(&export_button_key(&prefix, ExportFormat::HtmlSource));
    let (_, options) = rt.rt.file_dialog().expect("offline HTML export dialog");
    assert_eq!(options.file_name.as_deref(), Some("offline-checklist.html"));
    rt.resolve_save_dialog(Some(path.clone()));
    rt.wait_until("offline HTML export written", |state| {
        status_is_written(state, &prefix, ExportFormat::HtmlSource)
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, path);
    assert_eq!(calls[0].bytes, INLINE_SCRIPT_HTML.as_bytes());
    assert!(
        status_text(&rt.rt, &prefix, ExportFormat::HtmlSource)
            .contains("Exported offline-checklist.html")
    );
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
    assert_no_browser_or_embedded_html_action(&rt.rt, "offline HTML fallback");
    viewport_has_no_overflow(&rt.rt, "offline HTML fallback");
    assert!(rt.rt.state.pending_exports.is_empty());
    assert!(!rt.rt.state.export_statuses.is_empty());

    // Source and expand toggles still work offline and leave no dead action.
    rt.click_key(&expand_key(thread, turn, "art-inline"));
    assert_eq!(
        find_by_key(&rt.rt, &expanded_source_key(thread, turn, "art-inline"))
            .text
            .as_deref(),
        Some(INLINE_SCRIPT_HTML)
    );
    rt.click_key(&source_toggle_key(thread, turn, "art-inline"));
    assert_eq!(
        find_by_key(&rt.rt, &source_key(thread, turn, "art-inline"))
            .text
            .as_deref(),
        Some(INLINE_SCRIPT_HTML)
    );
    assert!(!has_key(&rt.rt, &preview_key(thread, turn, "art-inline")));
    rt.click_key(&source_toggle_key(thread, turn, "art-inline"));
    assert!(has_key(&rt.rt, &preview_key(thread, turn, "art-inline")));
    assert_no_browser_or_embedded_html_action(&rt.rt, "offline HTML fallback after toggles");
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
}

#[test]
fn html_scene_is_registered_deterministic_and_covers_handoff_cases() {
    let _guard = lock_html_test();
    reset_artifact_card_state();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "html"),
        "html scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "html"),
        "html scene must be registered in scenes::SCENES"
    );

    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let make_state = |dark: bool| {
        reset_artifact_card_state();
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
            .with_opener(Arc::new(opener.clone()))
            .with_export_writer(Arc::new(writer.clone()));
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::html(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 18, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-html"));
        assert_eq!(state.snapshot_status, LoadState::Ready);
        let snapshot = state.selected_snapshot.as_ref().expect("html snapshot");
        assert_eq!(snapshot.turns.len(), 2);
        assert_eq!(snapshot.turns[0].id, "turn-html-complete");
        assert_eq!(snapshot.turns[0].status, TurnStatus::Completed);
        assert_eq!(snapshot.turns[1].id, "turn-html-incomplete");
        assert_eq!(snapshot.turns[1].status, TurnStatus::Failed);
        assert_eq!(
            snapshot.turns[0]
                .items
                .iter()
                .filter(|item| item.kind == TurnItemKind::Artifact)
                .count(),
            3
        );
        assert_eq!(
            snapshot.turns[1]
                .items
                .iter()
                .filter(|item| item.kind == TurnItemKind::Artifact)
                .count(),
            1
        );
        state.dark = dark;
        (state, transport, clock)
    };

    let (baseline_state, baseline_transport, _) = make_state(false);
    let baseline = TestRuntime::new(baseline_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(baseline_transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
    assert!(writer.calls().is_empty());
    let baseline_tree = baseline.rt.a11y_json();
    let baseline_invocations = take_preview_invocations();
    assert_eq!(baseline_invocations.len(), 3);
    assert!(baseline_invocations.iter().all(|entry| {
        entry.kind == ArtifactPreviewKind::Html
            && matches!(
                entry.artifact_id.as_str(),
                "art-html-inline" | "art-html-malformed" | "art-html-external"
            )
    }));

    let (repeat_state, repeat_transport, _) = make_state(false);
    let repeat = TestRuntime::new(repeat_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(repeat_transport.total_calls(), 0);
    assert_eq!(
        repeat.rt.a11y_json(),
        baseline_tree,
        "html scene must be deterministic across runs"
    );
    assert_eq!(take_preview_invocations().len(), 3);

    let thread = "thread-html";
    let complete_turn = "turn-html-complete";
    let incomplete_turn = "turn-html-incomplete";
    let expected = [
        (
            "art-html-inline",
            "Release Checklist",
            "window.__anvil_html_executed = true;",
        ),
        (
            "art-html-malformed",
            "Unclosed Head Demo",
            "<title>Unclosed Head Demo",
        ),
        (
            "art-html-external",
            "External Assets",
            "https://example.invalid/tracker.js",
        ),
    ];

    for dark in [false, true] {
        let (state, transport, clock) = make_state(dark);
        let rt = TestRuntime::new(state, clock, dark);
        assert_eq!(transport.total_calls(), 0);
        assert_eq!(opener.count(), 0);
        assert!(writer.calls().is_empty());
        viewport_has_no_overflow(&rt.rt, &format!("html scene dark={dark}"));
        assert!(rt.rt.duplicate_keys().is_empty());
        assert_no_browser_or_embedded_html_action(&rt.rt, &format!("html scene dark={dark}"));

        let saved_turn_record = rt
            .rt
            .state
            .selected_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.turns.first())
            .expect("completed html turn");
        for (artifact_id, title, marker) in expected {
            let item = saved_turn_record
                .items
                .iter()
                .find(|item| {
                    item.kind == TurnItemKind::Artifact
                        && item.content.artifact_id.as_deref() == Some(artifact_id)
                })
                .expect("scene HTML artifact item");
            let content = item.content.text.as_str();
            assert!(
                content.contains(marker),
                "{artifact_id}: fixture should contain {marker}"
            );
            assert_html_handoff_surface(
                &rt.rt,
                thread,
                complete_turn,
                artifact_id,
                title,
                content,
                &format!("html scene dark={dark} {artifact_id}"),
            );
        }
        let malformed_content = saved_turn_record
            .items
            .iter()
            .find(|item| item.content.artifact_id.as_deref() == Some("art-html-malformed"))
            .map(|item| item.content.text.as_str())
            .expect("malformed fixture");
        assert!(malformed_content.contains("<head>"));
        assert!(!malformed_content.contains("</head>"));
        let external_content = saved_turn_record
            .items
            .iter()
            .find(|item| item.content.artifact_id.as_deref() == Some("art-html-external"))
            .map(|item| item.content.text.as_str())
            .expect("external fixture");
        assert!(external_content.contains("https://example.invalid/tracker.css"));
        assert!(external_content.contains("https://example.invalid/pixel.png"));

        let incomplete_prefix = card_prefix(thread, incomplete_turn, "art-html-incomplete");
        assert_eq!(
            find_by_key(
                &rt.rt,
                &status_key(thread, incomplete_turn, "art-html-incomplete")
            )
            .text
            .as_deref(),
            Some("Incomplete")
        );
        assert_eq!(
            find_by_key(
                &rt.rt,
                &placeholder_key(thread, incomplete_turn, "art-html-incomplete")
            )
            .text
            .as_deref(),
            Some("Artifact incomplete — preview unavailable")
        );
        assert!(!has_key(
            &rt.rt,
            &preview_key(thread, incomplete_turn, "art-html-incomplete")
        ));
        assert!(!has_key(&rt.rt, &html_source_key(&incomplete_prefix)));
        assert!(!has_key(
            &rt.rt,
            &export_button_key(&incomplete_prefix, ExportFormat::HtmlSource)
        ));
        let text = all_text(&rt.rt);
        assert!(text.contains("HTML source · inert highlighted text"));
        assert!(text.contains("Open in Browser is unavailable"));
        assert!(!text.contains("HTML preview placeholder"), "{text}");
        let log = take_preview_invocations();
        assert_eq!(log.len(), 3);
        assert!(
            log.iter()
                .all(|entry| entry.artifact_id != "art-html-incomplete"),
            "incomplete HTML artifact must not dispatch: {log:?}"
        );
    }

    // Compact layout keeps all controls non-overlapping and warning-free.
    reset_artifact_card_state();
    let (compact_state, compact_transport, compact_clock) = make_state(false);
    let compact = TestRuntime::new_with_size(compact_state, compact_clock, false, (720.0, 640.0));
    assert_eq!(compact_transport.total_calls(), 0);
    viewport_has_no_overflow(&compact.rt, "html scene compact");
    assert!(compact.rt.duplicate_keys().is_empty());
    assert_no_browser_or_embedded_html_action(&compact.rt, "html scene compact");
    for (artifact_id, title, marker) in expected {
        let prefix = card_prefix(thread, complete_turn, artifact_id);
        let source = find_by_key(&compact.rt, &html_source_key(&prefix));
        let text = source.text.unwrap_or_default();
        assert!(
            text.contains(marker),
            "{artifact_id}: compact source keeps {marker}"
        );
        assert!(has_key(
            &compact.rt,
            &export_button_key(&prefix, ExportFormat::HtmlSource)
        ));
        assert_eq!(
            find_by_key(&compact.rt, &title_key(thread, complete_turn, artifact_id))
                .text
                .as_deref(),
            Some(title)
        );
    }
    assert_eq!(opener.count(), 0);
    assert!(writer.calls().is_empty());
    assert_eq!(take_preview_invocations().len(), 3);
}
