//! Task 08.04: artifact export save-dialog/worker-write paths and bounded safe SVG previews.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health, parse_chart_artifact};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, app, app_spec,
};
use anvil_desktop::export::{
    ExportFileWriter, ExportFormat, ExportStatus, ExportWriteError, MAX_SVG_PREVIEW_BYTES,
    MAX_SVG_PREVIEW_CACHE, MAX_SVG_PREVIEW_DIAGNOSTICS, SvgPreviewOutcome, chart_csv_export_bytes,
    export_button_key, export_cancel_overwrite_key, export_overwrite_key, export_scope_key,
    export_status_key, rasterize_static_svg, reset_svg_preview_state, sanitize_export_stem,
    svg_preview_cache_len, svg_preview_diagnostic_count, svg_preview_outcome,
    take_svg_preview_diagnostics, validate_export_filename, validate_export_path,
    validate_static_svg,
};
use anvil_desktop::scenes;
use anvil_desktop::views::artifacts::{
    card_prefix, copy_key, preview_key, reset_artifact_card_state, svg_error_key, svg_image_key,
    svg_source_key, svg_status_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, FakeClock, RecordingOpener, RuntimeState, Transport,
};
use rune::{Env, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const CHART_MIME: &str = "application/vnd.anvil.chart+json";
const SVG_MIME: &str = "image/svg+xml";
const HTML_MIME: &str = "text/html";

const CHART_CONTENT: &str = r#"{"type":"bar","title":"Café / Spend <2026>","xKey":"q","columns":[{"key":"q","label":"Quarter"},{"key":"v","label":"Value, USD"}],"data":[{"q":"Q1","v":12},{"q":"Q2, \"quoted\"","v":null}]}"#;
const CHART_CSV_BYTES: &[u8] = b"Quarter,\"Value, USD\"\nQ1,12\n\"Q2, \"\"quoted\"\"\",";

fn lock_export_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

#[derive(Default)]
struct CountingTransport {
    calls: AtomicUsize,
}

impl CountingTransport {
    fn total_calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn bump(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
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
            reason: "artifact export tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact export tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact export tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact export tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "artifact export tests must not perform network calls",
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
    fn scripted(outcomes: Vec<Result<usize, ExportWriteError>>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(FakeWriterState {
                calls: Vec::new(),
                outcomes: outcomes.into(),
            })),
        }
    }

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
        role: ItemDisplayRole::Bubble,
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
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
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
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
        .with_opener(Arc::new(opener.clone()))
        .with_export_writer(Arc::new(writer.clone()));
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic test server");
    let mut items = vec![
        text_item(
            &format!("item-{turn_id}-user"),
            turn_id,
            1,
            TurnItemKind::UserMessage,
            "Export the artifacts.",
        ),
        text_item(
            &format!("item-{turn_id}-answer"),
            turn_id,
            2,
            TurnItemKind::AgentMessage,
            "Artifacts are ready for export.",
        ),
    ];
    for (index, (artifact_id, title, mime, content)) in artifacts.iter().enumerate() {
        items.push(artifact_item(
            &format!("item-{artifact_id}"),
            turn_id,
            index as u32 + 3,
            artifact_id,
            mime,
            title,
            content,
        ));
    }
    let turn = TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: "Export the artifacts.".to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:05.000Z".to_owned()),
        items,
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let snapshot = ThreadSnapshot {
        thread: thread_summary(thread_id, "Artifact export test", Some(turn_id)),
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id.to_owned()],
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

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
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
        for _ in 0..80 {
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

#[test]
fn exact_saved_bytes_for_chart_json_csv_svg_and_html_source() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-export-bytes";
    let turn = "turn-export-bytes";
    let svg_content = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><rect width="16" height="16" fill="#245cb4"/><circle cx="8" cy="8" r="4" fill="#34d399"/></svg>"##;
    let html_content = "<div class=\"dashboard\"><h1>Release Health</h1><script>window.__anvil_executed = true;</script></div>";
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[
            (
                "art-chart",
                "Café / Spend <2026>",
                CHART_MIME,
                CHART_CONTENT,
            ),
            ("art-svg", "Release / Metrics <v2>", SVG_MIME, svg_content),
            ("art-html", "Release Dashboard", HTML_MIME, html_content),
        ],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    let chart_prefix = card_prefix(thread, turn, "art-chart");
    let svg_prefix = card_prefix(thread, turn, "art-svg");
    let html_prefix = card_prefix(thread, turn, "art-html");

    let csv = parse_chart_artifact(CHART_CONTENT)
        .expect("chart parses")
        .to_csv()
        .into_bytes();
    assert_eq!(csv, CHART_CSV_BYTES);

    // Chart JSON: raw artifact bytes, sanitized suggested name, save dialog filter.
    let json_key = export_button_key(&chart_prefix, ExportFormat::ChartJson);
    rt.click_key(&json_key);
    let (kind, options) = rt
        .rt
        .file_dialog()
        .expect("Chart JSON must open a save dialog");
    assert_eq!(kind, rune::FileDialogKind::Save);
    assert_eq!(options.title, "Export chart JSON");
    assert_eq!(options.file_name.as_deref(), Some("caf-spend-2026.json"));
    assert_eq!(
        options.filters,
        vec![("Chart JSON".to_owned(), vec!["json".to_owned()])]
    );
    let json_path = PathBuf::from(r"C:\anvil-test-exports\chart.json");
    rt.resolve_save_dialog(Some(json_path.clone()));
    rt.wait_until("chart json written", |state| {
        status_is_written(state, &chart_prefix, ExportFormat::ChartJson)
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, json_path);
    assert_eq!(calls[0].bytes, CHART_CONTENT.as_bytes());
    assert!(!calls[0].overwrite);
    assert!(
        calls[0].thread.starts_with("anvil-worker-"),
        "write must run on a worker thread: {}",
        calls[0].thread
    );
    assert!(
        status_text(&rt.rt, &chart_prefix, ExportFormat::ChartJson).contains("Exported chart.json")
    );
    assert!(rt.rt.file_dialog().is_none());

    // Chart CSV: exact normalized bytes, title-based filename, exportCsv honored.
    let csv_key = export_button_key(&chart_prefix, ExportFormat::Csv);
    rt.click_key(&csv_key);
    let (kind, options) = rt
        .rt
        .file_dialog()
        .expect("CSV export must open a save dialog");
    assert_eq!(kind, rune::FileDialogKind::Save);
    assert_eq!(options.title, "Export CSV");
    assert_eq!(options.file_name.as_deref(), Some("caf-spend-2026.csv"));
    assert_eq!(
        options.filters,
        vec![("CSV".to_owned(), vec!["csv".to_owned()])]
    );
    let csv_path = PathBuf::from(r"C:\anvil-test-exports\spend.csv");
    rt.resolve_save_dialog(Some(csv_path.clone()));
    rt.wait_until("chart csv written", |state| {
        status_is_written(state, &chart_prefix, ExportFormat::Csv)
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].path, csv_path);
    assert_eq!(calls[1].bytes, CHART_CSV_BYTES);
    assert!(!calls[1].overwrite);
    assert!(calls[1].thread.starts_with("anvil-worker-"));
    assert!(status_text(&rt.rt, &chart_prefix, ExportFormat::Csv).contains("Exported spend.csv"));

    // SVG: exact raw source bytes.
    let svg_key = export_button_key(&svg_prefix, ExportFormat::Svg);
    rt.click_key(&svg_key);
    let (_, options) = rt
        .rt
        .file_dialog()
        .expect("SVG export must open a save dialog");
    assert_eq!(options.title, "Export SVG");
    assert_eq!(options.file_name.as_deref(), Some("release-metrics-v2.svg"));
    assert_eq!(
        options.filters,
        vec![("SVG".to_owned(), vec!["svg".to_owned()])]
    );
    let svg_path = PathBuf::from(r"C:\anvil-test-exports\diagram.svg");
    rt.resolve_save_dialog(Some(svg_path.clone()));
    rt.wait_until("svg written", |state| {
        status_is_written(state, &svg_prefix, ExportFormat::Svg)
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].path, svg_path);
    assert_eq!(calls[2].bytes, svg_content.as_bytes());
    assert!(calls[2].thread.starts_with("anvil-worker-"));
    assert!(status_text(&rt.rt, &svg_prefix, ExportFormat::Svg).contains("Exported diagram.svg"));

    // HTML: exact raw source bytes only, never executed or auto-opened.
    let html_key = export_button_key(&html_prefix, ExportFormat::HtmlSource);
    rt.click_key(&html_key);
    let (_, options) = rt
        .rt
        .file_dialog()
        .expect("HTML source export must open a save dialog");
    assert_eq!(options.title, "Export HTML source");
    assert_eq!(options.file_name.as_deref(), Some("release-dashboard.html"));
    assert_eq!(
        options.filters,
        vec![("HTML source".to_owned(), vec!["html".to_owned()])]
    );
    let html_path = PathBuf::from(r"C:\anvil-test-exports\dashboard.html");
    rt.resolve_save_dialog(Some(html_path.clone()));
    rt.wait_until("html written", |state| {
        status_is_written(state, &html_prefix, ExportFormat::HtmlSource)
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(calls[3].path, html_path);
    assert_eq!(calls[3].bytes, html_content.as_bytes());
    assert!(calls[3].thread.starts_with("anvil-worker-"));
    assert!(
        status_text(&rt.rt, &html_prefix, ExportFormat::HtmlSource)
            .contains("Exported dashboard.html")
    );

    assert!(rt.rt.state.pending_exports.is_empty());
    assert_eq!(
        opener.count(),
        0,
        "exporting must not open any exported file"
    );
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "export statuses after four exports");
}

#[test]
fn cancel_save_dialog_writes_nothing() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-export-cancel";
    let turn = "turn-export-cancel";
    let svg_content = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#245cb4"/></svg>"##;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-svg", "Cancel Diagram", SVG_MIME, svg_content)],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-svg");
    rt.click_key(&export_button_key(&prefix, ExportFormat::Svg));
    assert!(rt.rt.file_dialog().is_some());
    rt.resolve_save_dialog(None);
    rt.frame();
    rt.settle();

    assert!(writer.calls().is_empty(), "cancel must not write any bytes");
    assert!(rt.rt.state.pending_exports.is_empty());
    assert!(
        rt.rt.state.export_statuses.is_empty(),
        "cancel is a no-op, not an error: {:?}",
        rt.rt.state.export_statuses
    );
    assert!(!has_key(
        &rt.rt,
        &export_status_key(&prefix, ExportFormat::Svg)
    ));
    assert!(rt.rt.file_dialog().is_none());
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn invalid_filename_is_rejected_before_worker_write() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-export-invalid";
    let turn = "turn-export-invalid";
    let svg_content = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#245cb4"/></svg>"##;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-svg", "Invalid Diagram", SVG_MIME, svg_content)],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-svg");

    rt.click_key(&export_button_key(&prefix, ExportFormat::Svg));
    rt.resolve_save_dialog(Some(PathBuf::from(r"C:\anvil-test-exports\bad<name>.svg")));
    rt.wait_until("invalid filename reported", |state| {
        matches!(
            state
                .export_statuses
                .get(&export_scope_key(&prefix, ExportFormat::Svg)),
            Some(ExportStatus::Failed(_))
        )
    });
    let message = status_text(&rt.rt, &prefix, ExportFormat::Svg);
    assert!(
        message.contains("Invalid export filename") && message.contains("not allowed"),
        "{message}"
    );
    let failed = find_by_key(&rt.rt, &export_status_key(&prefix, ExportFormat::Svg));
    assert_eq!(failed.role, "alert");

    // Missing filename component is also rejected before any worker request.
    rt.click_key(&export_button_key(&prefix, ExportFormat::Svg));
    rt.resolve_save_dialog(Some(PathBuf::new()));
    rt.wait_until("missing filename reported", |state| {
        matches!(
            state
                .export_statuses
                .get(&export_scope_key(&prefix, ExportFormat::Svg)),
            Some(ExportStatus::Failed(_))
        )
    });
    let message = status_text(&rt.rt, &prefix, ExportFormat::Svg);
    assert!(
        message.contains("Invalid export filename") && message.contains("missing"),
        "{message}"
    );

    assert!(writer.calls().is_empty());
    assert!(rt.rt.state.pending_exports.is_empty());
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "invalid filename status");
}

#[test]
fn write_failure_is_reported_and_keeps_the_card_usable() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::scripted(vec![Err(ExportWriteError::Io("disk full".to_owned()))]);
    let opener = RecordingOpener::new();
    let thread = "thread-export-fail";
    let turn = "turn-export-fail";
    let svg_content = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#245cb4"/></svg>"##;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-svg", "Failure Diagram", SVG_MIME, svg_content)],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-svg");
    let path = PathBuf::from(r"C:\anvil-test-exports\fail.svg");
    rt.click_key(&export_button_key(&prefix, ExportFormat::Svg));
    rt.resolve_save_dialog(Some(path.clone()));
    rt.wait_until("write failure reported", |state| {
        matches!(
            state
                .export_statuses
                .get(&export_scope_key(&prefix, ExportFormat::Svg)),
            Some(ExportStatus::Failed(_))
        )
    });

    let calls = writer.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, path);
    assert_eq!(calls[0].bytes, svg_content.as_bytes());
    assert!(calls[0].thread.starts_with("anvil-worker-"));
    let message = status_text(&rt.rt, &prefix, ExportFormat::Svg);
    assert!(
        message.contains("Could not export")
            && message.contains("Could not write file")
            && message.contains("disk full"),
        "{message}"
    );
    let alert = find_by_key(&rt.rt, &export_status_key(&prefix, ExportFormat::Svg));
    assert_eq!(alert.role, "alert");
    assert!(rt.rt.state.pending_exports.is_empty());
    assert!(rt.rt.state.export_statuses.len() == 1);
    // Rejected/unsafe SVG and write failure never invoke the OS opener.
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
    // Copy source remains available after a write failure.
    rt.click_key(&copy_key(thread, turn, "art-svg"));
    assert_eq!(take_copy_request(&mut rt.rt), svg_content);
    viewport_has_no_overflow(&rt.rt, "write failure status");
}

#[test]
fn csv_disabled_suppresses_csv_export_but_keeps_chart_json() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-export-csv-off";
    let turn = "turn-export-csv-off";
    let disabled_chart = r#"{"type":"bar","title":"Hidden CSV","xKey":"q","data":[{"q":"A","v":1}],"exportCsv":false}"#;
    let invalid_chart = r#"{"type":"bar","data":[{"label":"Q1","#;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[
            ("art-no-csv", "Hidden CSV", CHART_MIME, disabled_chart),
            ("art-invalid", "Broken Chart", CHART_MIME, invalid_chart),
        ],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(chart_csv_export_bytes(disabled_chart), None);
    assert_eq!(chart_csv_export_bytes(invalid_chart), None);

    let disabled_prefix = card_prefix(thread, turn, "art-no-csv");
    let invalid_prefix = card_prefix(thread, turn, "art-invalid");
    for prefix in [&disabled_prefix, &invalid_prefix] {
        assert!(
            !has_key(&rt.rt, &export_button_key(prefix, ExportFormat::Csv)),
            "CSV export must be suppressed for {prefix}"
        );
        assert!(
            has_key(&rt.rt, &export_button_key(prefix, ExportFormat::ChartJson)),
            "raw chart JSON export stays available for {prefix}"
        );
    }
    assert!(rt.rt.file_dialog().is_none());
    assert!(writer.calls().is_empty());
    assert!(rt.rt.state.export_statuses.is_empty());

    // Clicking the still-available chart JSON button opens the save dialog,
    // proving no CSV control can be reached for exportCsv=false.
    rt.click_key(&export_button_key(
        &disabled_prefix,
        ExportFormat::ChartJson,
    ));
    let (_, options) = rt.rt.file_dialog().expect("chart JSON dialog");
    assert_eq!(options.file_name.as_deref(), Some("hidden-csv.json"));
    assert_eq!(
        options.filters,
        vec![("Chart JSON".to_owned(), vec!["json".to_owned()])]
    );
    rt.resolve_save_dialog(None);
    assert!(writer.calls().is_empty());
    assert_eq!(opener.count(), 0);
}

#[test]
fn existing_file_requires_explicit_overwrite_confirmation() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::scripted(vec![Err(ExportWriteError::AlreadyExists)]);
    let opener = RecordingOpener::new();
    let thread = "thread-export-overwrite";
    let turn = "turn-export-overwrite";
    let svg_content = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#245cb4"/></svg>"##;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-svg", "Existing Diagram", SVG_MIME, svg_content)],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-svg");
    let path = PathBuf::from(r"C:\anvil-test-exports\existing.svg");
    rt.click_key(&export_button_key(&prefix, ExportFormat::Svg));
    rt.resolve_save_dialog(Some(path.clone()));
    rt.wait_until("overwrite confirmation", |state| {
        matches!(
            state
                .export_statuses
                .get(&export_scope_key(&prefix, ExportFormat::Svg)),
            Some(ExportStatus::NeedsOverwrite { .. })
        )
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 1, "first attempt must not overwrite");
    assert!(!calls[0].overwrite);
    assert_eq!(calls[0].bytes, svg_content.as_bytes());
    let confirm_text = status_text(&rt.rt, &prefix, ExportFormat::Svg);
    assert!(
        confirm_text.contains("existing.svg already exists") && confirm_text.contains("Overwrite"),
        "{confirm_text}"
    );
    assert!(has_key(
        &rt.rt,
        &export_overwrite_key(&prefix, ExportFormat::Svg)
    ));
    assert!(has_key(
        &rt.rt,
        &export_cancel_overwrite_key(&prefix, ExportFormat::Svg)
    ));

    rt.click_key(&export_overwrite_key(&prefix, ExportFormat::Svg));
    rt.wait_until("overwrite written", |state| {
        status_is_written(state, &prefix, ExportFormat::Svg)
    });
    let calls = writer.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[1].path, path);
    assert_eq!(calls[1].bytes, svg_content.as_bytes());
    assert!(
        calls[1].overwrite,
        "confirmed retry must set overwrite=true"
    );
    assert!(status_text(&rt.rt, &prefix, ExportFormat::Svg).contains("Exported existing.svg"));
    assert!(!has_key(
        &rt.rt,
        &export_overwrite_key(&prefix, ExportFormat::Svg)
    ));
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "overwrite confirmation controls");
}

#[test]
fn cancel_overwrite_confirmation_keeps_existing_file_untouched() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::scripted(vec![Err(ExportWriteError::AlreadyExists)]);
    let opener = RecordingOpener::new();
    let thread = "thread-export-overwrite-cancel";
    let turn = "turn-export-overwrite-cancel";
    let svg_content = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="8" height="8" fill="#245cb4"/></svg>"##;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-svg", "Keep Existing Diagram", SVG_MIME, svg_content)],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-svg");
    let path = PathBuf::from(r"C:\anvil-test-exports\existing-cancel.svg");
    rt.click_key(&export_button_key(&prefix, ExportFormat::Svg));
    rt.resolve_save_dialog(Some(path));
    rt.wait_until("overwrite confirmation", |state| {
        matches!(
            state
                .export_statuses
                .get(&export_scope_key(&prefix, ExportFormat::Svg)),
            Some(ExportStatus::NeedsOverwrite { .. })
        )
    });
    assert_eq!(writer.calls().len(), 1);

    rt.click_key(&export_cancel_overwrite_key(&prefix, ExportFormat::Svg));
    rt.settle();
    assert_eq!(
        writer.calls().len(),
        1,
        "cancel must not issue overwrite write"
    );
    assert!(rt.rt.state.pending_exports.is_empty());
    assert!(!has_key(
        &rt.rt,
        &export_status_key(&prefix, ExportFormat::Svg)
    ));
    assert!(
        !rt.rt
            .state
            .export_statuses
            .contains_key(&export_scope_key(&prefix, ExportFormat::Svg))
    );
    assert_eq!(opener.count(), 0);
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn suggested_names_are_sanitized_and_paths_validated() {
    assert_eq!(
        ExportFormat::Svg.suggested_file_name(Some("Café / Spend <2026>!!!")),
        "caf-spend-2026.svg"
    );
    assert_eq!(
        ExportFormat::ChartJson.suggested_file_name(Some("   ---   ")),
        "artifact.json"
    );
    assert_eq!(
        ExportFormat::Csv.suggested_file_name(Some("***")),
        "data.csv"
    );
    assert_eq!(
        ExportFormat::HtmlSource
            .suggested_file_name(Some("a".repeat(200).as_str()))
            .len(),
        64 + ".html".len()
    );
    assert_eq!(sanitize_export_stem("..\\/..", "fallback"), "fallback");

    for valid in ["report.svg", "quarterly-spend-2026.csv", "a.b.json"] {
        assert!(
            validate_export_filename(valid).is_ok(),
            "{valid} should be valid"
        );
    }
    for invalid in [
        "",
        "   ",
        ".",
        "..",
        "bad<name>.svg",
        "bad:name.csv",
        "trailing.",
        "trailing ",
        "CON.csv",
        "nul.txt",
        "COM1.json",
        "line\nbreak.csv",
    ] {
        assert!(
            validate_export_filename(invalid).is_err(),
            "{invalid:?} should be rejected"
        );
    }
    assert!(validate_export_path(&PathBuf::from(r"C:\exports\report.svg")).is_ok());
    assert!(validate_export_path(&PathBuf::from(r"C:\")).is_err());
    assert!(validate_export_path(&PathBuf::from(r"C:\exports\")).is_err());
    assert!(validate_export_path(&PathBuf::from(r"C:\exports\bad?.svg")).is_err());
}

#[test]
fn svg_safety_accepts_local_static_svg_and_rejects_active_or_external_content() {
    let local_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><defs><linearGradient id="g"><stop offset="0" stop-color="#ff0000"/><stop offset="1" stop-color="#0000ff"/></linearGradient></defs><rect width="16" height="16" fill="url(#g)"/><rect width="8" height="8" fill="#00ff00"/></svg>"##;
    assert_eq!(validate_static_svg(local_svg), Ok(()));
    match rasterize_static_svg(local_svg) {
        SvgPreviewOutcome::Rendered(preview) => {
            assert!(preview.width > 0 && preview.height > 0);
            assert!(preview.width <= 512 && preview.height <= 512);
            let rgba = preview.pixels().rgba();
            assert_eq!(
                rgba.len(),
                preview.width as usize * preview.height as usize * 4
            );
            assert!(
                rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] > 0),
                "local SVG must render visible pixels"
            );
        }
        SvgPreviewOutcome::Rejected(reason) => panic!("local static SVG was rejected: {reason}"),
    }
    let outcome = svg_preview_outcome("artifact-test-local", local_svg);
    assert!(matches!(outcome, SvgPreviewOutcome::Rendered(_)));

    let rejected = [
        ("malformed", "<svg><rect", "not terminated"),
        (
            "script",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script></svg>"#,
            "script",
        ),
        (
            "event-handler",
            r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"></svg>"#,
            "event handler",
        ),
        (
            "foreignObject",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><div>x</div></foreignObject></svg>"#,
            "foreignobject",
        ),
        (
            "external-image",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="https://evil.example/x.png" width="4" height="4"/></svg>"#,
            "image",
        ),
        (
            "external-use",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><use href="https://evil.example/x.svg#a"/></svg>"##,
            "use",
        ),
        (
            "css-import",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><style>@import url("https://evil.example/x.css");</style></svg>"#,
            "style",
        ),
        (
            "css-url-style-attr",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:url(https://evil.example/x)" width="4" height="4"/></svg>"##,
            "url",
        ),
        (
            "external-paint-url",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(data:image/svg+xml,x)" width="4" height="4"/></svg>"##,
            "data:",
        ),
        (
            "external-fragment-like-url",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(http://evil.example/x)" width="4" height="4"/></svg>"##,
            "external url",
        ),
        (
            "css-escape",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:\75rl(https://evil.example/x)" width="4" height="4"/></svg>"##,
            "escape",
        ),
        (
            "doctype-entity",
            r#"<!DOCTYPE svg [<!ENTITY x "y">]><svg xmlns="http://www.w3.org/2000/svg"></svg>"#,
            "declarations",
        ),
        (
            "unknown-element",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><mesh/></svg>"#,
            "unsupported",
        ),
        (
            "text-needs-shaping",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><text x="0" y="8">Label</text></svg>"#,
            "unsupported",
        ),
        (
            "javascript-url",
            r##"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(#ok)" width="4" height="4" onclick="javascript:alert(1)"/></svg>"##,
            "event handler",
        ),
        (
            "javascript-scheme",
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="javascript:alert(1)" width="4" height="4"/></svg>"#,
            "javascript:",
        ),
    ];
    for (label, content, expected) in rejected {
        let result = validate_static_svg(content);
        assert!(result.is_err(), "{label} must be rejected");
        let reason = result.unwrap_err();
        assert!(
            reason.to_ascii_lowercase().contains(expected),
            "{label}: expected reason containing {expected:?}, got {reason:?}"
        );
        assert!(
            matches!(
                rasterize_static_svg(content),
                SvgPreviewOutcome::Rejected(_)
            ),
            "{label} must fall back from rasterization"
        );
    }

    let oversized = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg">{}</svg>"#,
        " ".repeat(MAX_SVG_PREVIEW_BYTES)
    );
    let reason = validate_static_svg(&oversized).expect_err("oversized SVG rejected");
    assert!(reason.contains("exceeds"), "{reason}");

    let deep = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg">{}<rect width="1" height="1"/>{}"#,
        "<g>".repeat(80),
        "</g>".repeat(80)
    );
    let reason = validate_static_svg(&deep).expect_err("deep SVG rejected");
    assert!(reason.contains("depth"), "{reason}");
}

#[test]
fn malformed_and_external_svg_fall_back_to_safe_source_and_copy_stays_available() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let writer = FakeWriter::default();
    let opener = RecordingOpener::new();
    let thread = "thread-svg-fallback";
    let turn = "turn-svg-fallback";
    let malformed = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><rect width="4""#;
    let active = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><script>window.__anvil_executed = true;</script><rect width="4" height="4"/></svg>"#;
    let external = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><image href="https://evil.example/x.png" width="8" height="8"/><rect width="4" height="4" fill="#245cb4"/></svg>"##;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[
            ("art-malformed", "Malformed SVG", SVG_MIME, malformed),
            ("art-active", "Active SVG", SVG_MIME, active),
            ("art-external", "External SVG", SVG_MIME, external),
        ],
        false,
        &writer,
        &opener,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "SVG fallback cards");

    for (id, content, reason_part) in [
        ("art-malformed", malformed, "not terminated"),
        ("art-active", active, "script"),
        ("art-external", external, "image"),
    ] {
        let prefix = card_prefix(thread, turn, id);
        assert!(has_key(&rt.rt, &preview_key(thread, turn, id)));
        assert!(!has_key(&rt.rt, &svg_image_key(&prefix)));
        let error = find_by_key(&rt.rt, &svg_error_key(&prefix));
        let error_text = error.text.unwrap_or_default();
        assert!(
            error_text.contains("SVG preview unavailable")
                && error_text.contains("showing safe source")
                && error_text.to_ascii_lowercase().contains(reason_part),
            "{id}: {error_text}"
        );
        assert_eq!(
            find_by_key(&rt.rt, &svg_source_key(&prefix))
                .text
                .as_deref(),
            Some(content),
            "{id} fallback source must match exact inert source"
        );
        assert!(has_key(&rt.rt, &copy_key(thread, turn, id)));
        assert!(has_key(
            &rt.rt,
            &export_button_key(&prefix, ExportFormat::Svg)
        ));
        // Raw SVG content is shown only as inert selectable source text.
        assert!(has_key(&rt.rt, &svg_source_key(&prefix)));
        rt.click_key(&copy_key(thread, turn, id));
        assert_eq!(take_copy_request(&mut rt.rt), content);
    }
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(opener.count(), 0);
}

#[test]
fn svg_scene_is_registered_deterministic_and_inspectable() {
    let _guard = lock_export_test();
    reset_artifact_card_state();
    reset_svg_preview_state();
    let transport = Arc::new(CountingTransport::default());
    let opener = RecordingOpener::new();
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone())
        .with_opener(Arc::new(opener.clone()));
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic test server");
    let mut state = AppState::with_runtime(runtime);
    scenes::svg(&mut state);
    let mut rt = TestRuntime::new(state, clock.clone(), false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        opener.count(),
        0,
        "rendering static SVG must not open anything"
    );
    viewport_has_no_overflow(&rt.rt, "svg scene light");
    assert!(rt.rt.duplicate_keys().is_empty());

    let baseline_tree = rt.rt.a11y_json();
    let mut baseline_state = AppState::default();
    scenes::svg(&mut baseline_state);
    let baseline = TestRuntime::new(baseline_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(
        baseline.rt.a11y_json(),
        baseline_tree,
        "svg scene must be deterministic across runs"
    );
    assert_eq!(transport.total_calls(), 0);

    let thread = "thread-svg";
    let turn = "turn-svg-export";
    let safe_prefix = card_prefix(thread, turn, "art-svg-safe");
    assert!(has_key(&rt.rt, &preview_key(thread, turn, "art-svg-safe")));
    assert!(has_key(&rt.rt, &svg_image_key(&safe_prefix)));
    assert!(!has_key(&rt.rt, &svg_error_key(&safe_prefix)));
    assert!(!has_key(&rt.rt, &svg_source_key(&safe_prefix)));
    let image = find_by_key(&rt.rt, &svg_image_key(&safe_prefix));
    assert_eq!(image.role, "img");
    assert!(
        image
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Release Metrics Diagram")),
        "{image:?}"
    );
    assert!(image.rect[2] > 0.0 && image.rect[3] > 0.0);
    assert!(
        find_by_key(&rt.rt, &svg_status_key(&safe_prefix))
            .text
            .unwrap_or_default()
            .contains("Static SVG preview")
    );
    assert!(has_key(
        &rt.rt,
        &export_button_key(&safe_prefix, ExportFormat::Svg)
    ));

    let expected_cases = [
        ("art-svg-malformed", "Broken Vector", "not terminated"),
        ("art-svg-active", "Active Markup Attempt", "event handler"),
        ("art-svg-external", "External Resource Attempt", "image"),
    ];
    for (id, title, reason_part) in expected_cases {
        let prefix = card_prefix(thread, turn, id);
        assert!(has_key(&rt.rt, &preview_key(thread, turn, id)));
        assert!(!has_key(&rt.rt, &svg_image_key(&prefix)), "{id}");
        let error = find_by_key(&rt.rt, &svg_error_key(&prefix));
        let error_text = error.text.unwrap_or_default();
        assert!(
            error_text.contains("SVG preview unavailable")
                && error_text.to_ascii_lowercase().contains(reason_part),
            "{id}: {error_text}"
        );
        let source = find_by_key(&rt.rt, &svg_source_key(&prefix));
        assert!(
            source
                .text
                .as_deref()
                .is_some_and(|text| text.starts_with("<svg")),
            "{id} fallback source should be exact raw SVG source"
        );
        assert!(has_key(&rt.rt, &copy_key(thread, turn, id)));
        assert!(has_key(
            &rt.rt,
            &export_button_key(&prefix, ExportFormat::Svg)
        ));
        assert_eq!(
            find_by_key(
                &rt.rt,
                &anvil_desktop::views::artifacts::title_key(thread, turn, id)
            )
            .text
            .as_deref(),
            Some(title)
        );
    }
    let text = all_text(&rt.rt);
    assert!(
        !text.contains("SVG preview placeholder"),
        "08.04 must replace the SVG placeholder: {text}"
    );
    assert!(text.contains("Release Metrics Diagram"));
    assert!(text.contains("Broken Vector"));
    assert!(text.contains("Active Markup Attempt"));
    assert!(text.contains("External Resource Attempt"));
    assert_eq!(rt.rt.state.pending_exports.len(), 0);
    assert!(rt.rt.state.export_statuses.is_empty());

    // Copy still produces exact raw SVG bytes on both rendered and fallback cards.
    rt.click_key(&copy_key(thread, turn, "art-svg-safe"));
    let safe_source = take_copy_request(&mut rt.rt);
    assert!(!safe_source.contains("Release Metrics Diagram"));
    assert!(safe_source.starts_with("<svg") && safe_source.contains("#245cb4"));
    rt.click_key(&copy_key(thread, turn, "art-svg-active"));
    let active_source = take_copy_request(&mut rt.rt);
    assert!(active_source.contains("<script>window.__anvil_executed = true;</script>"));

    // Repeated renders keep the per-scoped thread-local cache/diagnostics bounded.
    for _ in 0..30 {
        rt.rt.update(|state, _tx| {
            state.activations = state.activations.wrapping_add(1);
        });
        rt.frame();
        rt.rt.settle_all();
        assert!(svg_preview_cache_len() <= MAX_SVG_PREVIEW_CACHE);
        assert!(svg_preview_diagnostic_count() <= MAX_SVG_PREVIEW_DIAGNOSTICS);
    }
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "svg scene after repeated renders");

    // Dark theme render and compact bounds.
    let mut dark_state = AppState::default();
    scenes::svg(&mut dark_state);
    let dark = TestRuntime::new(dark_state, Arc::new(FakeClock::new(0.0)), true);
    assert_eq!(transport.total_calls(), 0);
    assert!(dark.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&dark.rt, "svg scene dark");
    assert!(has_key(
        &dark.rt,
        &svg_image_key(&card_prefix(thread, turn, "art-svg-safe"))
    ));
    let compact_state = {
        let mut state = AppState::default();
        scenes::svg(&mut state);
        state
    };
    let compact = TestRuntime::new_with_size(
        compact_state,
        Arc::new(FakeClock::new(0.0)),
        false,
        (720.0, 640.0),
    );
    viewport_has_no_overflow(&compact.rt, "svg scene compact");
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn svg_preview_cache_and_diagnostics_stay_bounded() {
    let _guard = lock_export_test();
    reset_svg_preview_state();
    assert_eq!(svg_preview_cache_len(), 0);
    assert_eq!(svg_preview_diagnostic_count(), 0);
    for index in 0..(MAX_SVG_PREVIEW_DIAGNOSTICS + 40) {
        let prefix = format!("artifact-bounded-{index}");
        let outcome = svg_preview_outcome(&prefix, "<svg><unclosed");
        assert!(matches!(outcome, SvgPreviewOutcome::Rejected(_)));
        assert!(
            svg_preview_cache_len() <= MAX_SVG_PREVIEW_CACHE,
            "cache grew to {}",
            svg_preview_cache_len()
        );
        assert!(
            svg_preview_diagnostic_count() <= MAX_SVG_PREVIEW_DIAGNOSTICS,
            "diagnostics grew to {}",
            svg_preview_diagnostic_count()
        );
    }
    let diagnostics = take_svg_preview_diagnostics();
    assert!(diagnostics.len() <= MAX_SVG_PREVIEW_DIAGNOSTICS);
    assert!(diagnostics.iter().all(|entry| !entry.rendered));
    assert_eq!(svg_preview_diagnostic_count(), 0);
    // Re-rendering the same prefix overwrites its diagnostic instead of appending.
    for _ in 0..20 {
        let _ = svg_preview_outcome("artifact-bounded-repeat", "<svg><unclosed");
        assert_eq!(svg_preview_diagnostic_count(), 1);
    }
    reset_svg_preview_state();
    assert_eq!(svg_preview_cache_len(), 0);
    assert_eq!(svg_preview_diagnostic_count(), 0);
}

#[test]
fn app_spec_exposes_deterministic_svg_scene() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "svg"),
        "svg scene must be registered in the app scene list"
    );
}
