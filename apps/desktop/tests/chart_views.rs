use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::artifacts::ChartType;
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health, SortDirection, parse_chart_artifact};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, app, app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::views::artifacts::{card_prefix, preview_key, reset_artifact_card_state};
use anvil_desktop::views::charts::{
    CHART_TYPES, chart_bar_chart_key, chart_categories_key, chart_error_key,
    chart_error_source_key, chart_fallback_label_key, chart_line_chart_key, chart_preview_key,
    chart_series_toggle_key, chart_table_cell_key, chart_table_key, chart_table_sort_key,
    chart_table_status_key, chart_title_key, chart_type_button_key, format_chart_cell,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Env, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const CHART_MIME: &str = "application/vnd.anvil.chart+json";

fn lock_chart_test() -> MutexGuard<'static, ()> {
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
            reason: "chart view tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "chart view tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "chart view tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "chart view tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "chart view tests must not perform network calls",
        })
    }
}

fn fixture(relative: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("crates")
        .join("anvil-client")
        .join("tests")
        .join("fixtures")
        .join("charts")
        .join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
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
            mime_type: Some(CHART_MIME.to_owned()),
            title: Some(title.to_owned()),
        },
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn saved_state(
    thread_id: &str,
    turn_id: &str,
    artifacts: &[(&str, &str, &str)],
    status: TurnStatus,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let transport = Arc::new(CountingTransport::default());
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic test server");
    let mut items = vec![
        text_item(
            &format!("item-{turn_id}-user"),
            turn_id,
            1,
            TurnItemKind::UserMessage,
            "Render the chart artifacts.",
        ),
        text_item(
            &format!("item-{turn_id}-answer"),
            turn_id,
            2,
            TurnItemKind::AgentMessage,
            "Chart artifacts follow.",
        ),
    ];
    for (index, (artifact_id, title, content)) in artifacts.iter().enumerate() {
        items.push(artifact_item(
            &format!("item-{artifact_id}"),
            turn_id,
            index as u32 + 3,
            artifact_id,
            title,
            content,
        ));
    }
    let turn = TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: "Render the chart artifacts.".to_owned(),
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
    };
    let snapshot = ThreadSnapshot {
        thread: thread_summary(thread_id, "Chart views test", Some(turn_id)),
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

fn assert_prefixed_keys_unique(rt: &Runtime<AppState>, prefixes: &[String], label: &str) {
    let mut seen = std::collections::BTreeSet::new();
    for element in rt.elements() {
        let Some(key) = element.key else { continue };
        if prefixes.iter().any(|prefix| key.starts_with(prefix)) {
            assert!(
                seen.insert(key.clone()),
                "{label}: duplicate scoped element key {key}"
            );
        }
    }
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
        for _ in 0..60 {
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

    fn click_visible_key(&mut self, key: &str) {
        let element = find_by_key(&self.rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "{key} must be visible to click, got {:?}",
            element.rect
        );
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.pointer_click(x, y);
    }
}

fn table_column_texts(
    rt: &Runtime<AppState>,
    prefix: &str,
    column_key: &str,
    rows: usize,
) -> Vec<String> {
    (0..rows)
        .map(|row| {
            find_by_key(rt, &chart_table_cell_key(prefix, row, column_key))
                .text
                .unwrap_or_else(|| panic!("table cell row {row} column {column_key} has no text"))
        })
        .collect()
}

#[test]
fn renders_all_five_chart_types_and_fallback_labels_from_fixtures() {
    let _guard = lock_chart_test();
    reset_artifact_card_state();
    let thread = "thread-chart-five";
    let turn = "turn-chart-five";
    let bar = fixture("success/bar-data.json");
    let line = fixture("success/line-rows.json");
    let area = fixture("success/area-data.json");
    let pie = fixture("success/pie-data.json");
    let table = fixture("success/table-rows.json");
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[
            ("art-bar", "Quarterly Spend", bar.as_str()),
            ("art-line", "Latency", line.as_str()),
            ("art-area", "Storage", area.as_str()),
            ("art-pie", "Share", pie.as_str()),
            ("art-table", "Items", table.as_str()),
        ],
        TurnStatus::Completed,
        false,
    );
    let rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "five chart types");

    let bar_prefix = card_prefix(thread, turn, "art-bar");
    let line_prefix = card_prefix(thread, turn, "art-line");
    let area_prefix = card_prefix(thread, turn, "art-area");
    let pie_prefix = card_prefix(thread, turn, "art-pie");
    let table_prefix = card_prefix(thread, turn, "art-table");
    for prefix in [
        &bar_prefix,
        &line_prefix,
        &area_prefix,
        &pie_prefix,
        &table_prefix,
    ] {
        assert!(
            prefix.starts_with("artifact-"),
            "unexpected scoped card prefix: {prefix}"
        );
    }
    assert!(has_key(&rt.rt, &preview_key(thread, turn, "art-bar")));
    assert!(has_key(&rt.rt, &chart_preview_key(&bar_prefix)));
    assert_prefixed_keys_unique(
        &rt.rt,
        &[
            bar_prefix.clone(),
            line_prefix.clone(),
            area_prefix.clone(),
            pie_prefix.clone(),
            table_prefix.clone(),
        ],
        "five chart types",
    );

    // Fixture 1: normalized bar chart with two native series plus its shown table.
    assert_eq!(
        find_by_key(&rt.rt, &chart_title_key(&bar_prefix))
            .text
            .as_deref(),
        Some("Quarterly Spend")
    );
    let compute_chart = chart_bar_chart_key(&bar_prefix, "compute");
    let growth_chart = chart_bar_chart_key(&bar_prefix, "growth");
    assert!(has_key(&rt.rt, &compute_chart));
    assert!(has_key(&rt.rt, &growth_chart));
    assert_eq!(
        find_by_key(&rt.rt, &format!("{compute_chart}-band-0"))
            .label
            .as_deref(),
        Some("Q1: 1200")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{compute_chart}-band-1"))
            .label
            .as_deref(),
        Some("Q2: 1450.5")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{growth_chart}-band-0"))
            .label
            .as_deref(),
        Some("Q1: 0.12")
    );
    assert!(
        find_by_key(&rt.rt, &compute_chart)
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Compute") && label.contains("Quarter"))
    );
    assert!(has_key(&rt.rt, &chart_table_key(&bar_prefix)));
    assert_eq!(
        table_column_texts(&rt.rt, &bar_prefix, "quarter", 2),
        vec!["Q1", "Q2"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &bar_prefix, "compute", 2),
        vec!["$1,200.00", "$1,450.50"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &bar_prefix, "growth", 2),
        vec!["0.1%", "0.2%"]
    );

    // Fixture 2: native line chart; showTable=false omits the table.
    assert!(has_key(&rt.rt, &chart_line_chart_key(&line_prefix)));
    assert!(!has_key(&rt.rt, &chart_table_key(&line_prefix)));
    let line_chart = chart_line_chart_key(&line_prefix);
    assert_eq!(
        find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
            .label
            .as_deref(),
        Some("2026-01: Latency 120.5")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{line_chart}-band-1"))
            .label
            .as_deref(),
        Some("2026-02: Latency 98")
    );
    assert!(all_text(&rt.rt).contains("Latency ✓"));

    // Fixture 3: area maps to a clearly labeled table while keeping the requested type.
    let area_label = find_by_key(&rt.rt, &chart_fallback_label_key(&area_prefix))
        .text
        .unwrap_or_default();
    assert!(
        area_label.contains("Requested chart type: Area"),
        "{area_label}"
    );
    assert!(area_label.contains("not supported"), "{area_label}");
    assert!(area_label.contains("Storage"), "{area_label}");
    assert_eq!(
        find_by_key(
            &rt.rt,
            &chart_type_button_key(&area_prefix, ChartType::Area)
        )
        .description
        .as_deref(),
        Some("Selected chart type: Area")
    );
    assert!(has_key(&rt.rt, &chart_table_key(&area_prefix)));
    assert!(!has_key(&rt.rt, &chart_line_chart_key(&area_prefix)));
    assert_eq!(
        table_column_texts(&rt.rt, &area_prefix, "day", 2),
        vec!["Mon", "Tue"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &area_prefix, "used", 2),
        vec!["12", "18"]
    );

    // Fixture 4: pie maps to a labeled table and omits series visibility controls.
    let pie_label = find_by_key(&rt.rt, &chart_fallback_label_key(&pie_prefix))
        .text
        .unwrap_or_default();
    assert!(
        pie_label.contains("Requested chart type: Pie"),
        "{pie_label}"
    );
    assert!(pie_label.contains("not supported"), "{pie_label}");
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&pie_prefix, ChartType::Pie))
            .description
            .as_deref(),
        Some("Selected chart type: Pie")
    );
    assert!(has_key(&rt.rt, &chart_table_key(&pie_prefix)));
    assert!(!has_key(
        &rt.rt,
        &chart_series_toggle_key(&pie_prefix, "value")
    ));
    assert_eq!(
        table_column_texts(&rt.rt, &pie_prefix, "name", 2),
        vec!["A", "B"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &pie_prefix, "value", 2),
        vec!["40", "60"]
    );

    // Fixture 5: table-only artifact shows its fixture order without native chart elements.
    assert!(has_key(&rt.rt, &chart_table_key(&table_prefix)));
    assert!(!has_key(&rt.rt, &chart_line_chart_key(&table_prefix)));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &chart_type_button_key(&table_prefix, ChartType::Table)
        )
        .description
        .as_deref(),
        Some("Selected chart type: Table")
    );
    assert_eq!(
        table_column_texts(&rt.rt, &table_prefix, "name", 2),
        vec!["Alpha", "Beta"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &table_prefix, "value", 2),
        vec!["1", "2"]
    );
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn negative_missing_values_two_series_long_labels_and_safe_visibility() {
    let _guard = lock_chart_test();
    reset_artifact_card_state();
    let thread = "thread-chart-visibility";
    let turn = "turn-chart-visibility";
    let content = r#"{"type":"bar","title":"Long labels and signed values","xKey":"category","columns":[{"key":"category","label":"Category"},{"key":"alpha","label":"Alpha"},{"key":"beta","label":"Beta"}],"series":[{"key":"alpha","label":"Alpha"},{"key":"beta","label":"Beta"}],"data":[{"category":"Extremely long release train label one","alpha":-12,"beta":null},{"category":"2026 Q2 cached model refresh label","alpha":24,"beta":-4},{"category":"Q3","alpha":null,"beta":8}],"sortable":true,"showTable":true}"#;
    let parsed = parse_chart_artifact(content).expect("chart fixture parses");
    assert_eq!(format_chart_cell(parsed.rows[0].get("alpha"), None), "-12");
    assert_eq!(format_chart_cell(parsed.rows[0].get("beta"), None), "—");
    assert_eq!(format_chart_cell(parsed.rows[2].get("alpha"), None), "—");

    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-long", "Long labels and signed values", content)],
        TurnStatus::Completed,
        false,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-long");
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "long label bar chart");

    let alpha_chart = chart_bar_chart_key(&prefix, "alpha");
    let beta_chart = chart_bar_chart_key(&prefix, "beta");
    assert!(has_key(&rt.rt, &alpha_chart));
    assert!(has_key(&rt.rt, &beta_chart));
    assert_eq!(
        find_by_key(&rt.rt, &format!("{alpha_chart}-band-0"))
            .label
            .as_deref(),
        Some("Extremely l…: -12")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{alpha_chart}-band-1"))
            .label
            .as_deref(),
        Some("2026 Q2 cac…: 24")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{alpha_chart}-band-2"))
            .label
            .as_deref(),
        Some("Q3: 0")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{beta_chart}-band-0"))
            .label
            .as_deref(),
        Some("Extremely l…: 0")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{beta_chart}-band-1"))
            .label
            .as_deref(),
        Some("2026 Q2 cac…: -4")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("{beta_chart}-band-2"))
            .label
            .as_deref(),
        Some("Q3: 8")
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "category", 3),
        vec![
            "Extremely long release train label one",
            "2026 Q2 cached model refresh label",
            "Q3"
        ],
        "table keeps full long labels"
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "alpha", 3),
        vec!["-12", "24", "—"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "beta", 3),
        vec!["—", "-4", "8"]
    );

    // Hide Beta from the bar chart; its table column stays intact.
    rt.click_key(&chart_series_toggle_key(&prefix, "beta"));
    assert!(!has_key(&rt.rt, &beta_chart));
    assert!(has_key(&rt.rt, &alpha_chart));
    assert!(
        rt.rt
            .state
            .chart_views
            .get(&prefix)
            .is_some_and(|state| state.hidden_series.contains("beta"))
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_series_toggle_key(&prefix, "beta"))
            .description
            .as_deref(),
        Some("Series Beta hidden — activate to show")
    );
    assert!(all_text(&rt.rt).contains("Beta (hidden)"));
    assert!(has_key(&rt.rt, &chart_table_cell_key(&prefix, 0, "beta")));

    // Switch to line: the hidden series is omitted from its accessible bands too.
    rt.click_key(&chart_type_button_key(&prefix, ChartType::Line));
    let line_chart = chart_line_chart_key(&prefix);
    assert!(has_key(&rt.rt, &line_chart));
    assert!(!has_key(&rt.rt, &alpha_chart));
    let band0 = find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
        .label
        .unwrap_or_default();
    assert_eq!(band0, "Extremely l…: Alpha -12");
    let band1 = find_by_key(&rt.rt, &format!("{line_chart}-band-1"))
        .label
        .unwrap_or_default();
    assert_eq!(band1, "2026 Q2 cac…: Alpha 24");
    let band2 = find_by_key(&rt.rt, &format!("{line_chart}-band-2"))
        .label
        .unwrap_or_default();
    assert_eq!(band2, "Q3: Alpha 0");
    let categories = find_by_key(&rt.rt, &chart_categories_key(&prefix))
        .text
        .unwrap_or_default();
    assert!(
        categories.contains("Extremely long release train label one")
            && categories.contains("2026 Q2 cached model refresh label")
            && categories.contains("Q3"),
        "full long labels stay readable: {categories}"
    );
    assert_eq!(transport.total_calls(), 0);

    // Show Beta again; both series and negative/missing readouts return.
    rt.click_key(&chart_series_toggle_key(&prefix, "beta"));
    let band0 = find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
        .label
        .unwrap_or_default();
    assert_eq!(band0, "Extremely l…: Alpha -12, Beta 0");
    let band1 = find_by_key(&rt.rt, &format!("{line_chart}-band-1"))
        .label
        .unwrap_or_default();
    assert_eq!(band1, "2026 Q2 cac…: Alpha 24, Beta -4");
    let band2 = find_by_key(&rt.rt, &format!("{line_chart}-band-2"))
        .label
        .unwrap_or_default();
    assert_eq!(band2, "Q3: Alpha 0, Beta 8");

    // Hiding the only remaining series is refused; Beta stays visible.
    rt.click_key(&chart_series_toggle_key(&prefix, "alpha"));
    let band0 = find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
        .label
        .unwrap_or_default();
    assert_eq!(band0, "Extremely l…: Beta 0");
    rt.click_key(&chart_series_toggle_key(&prefix, "beta"));
    assert!(
        !rt.rt
            .state
            .chart_views
            .get(&prefix)
            .expect("chart state")
            .hidden_series
            .contains("beta"),
        "the last visible series cannot be hidden"
    );
    assert_eq!(
        rt.rt
            .state
            .chart_views
            .get(&prefix)
            .expect("chart state")
            .hidden_series
            .len(),
        1
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_series_toggle_key(&prefix, "beta"))
            .description
            .as_deref(),
        Some("Series Beta visible — the last visible series stays shown")
    );
    let band0 = find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
        .label
        .unwrap_or_default();
    assert!(band0.contains("Beta 0"), "{band0}");
    assert!(!band0.contains("Alpha"), "{band0}");

    // Restoring Alpha and switching back to bar restores both native bar charts.
    rt.click_key(&chart_series_toggle_key(&prefix, "alpha"));
    rt.click_key(&chart_type_button_key(&prefix, ChartType::Bar));
    assert!(has_key(&rt.rt, &alpha_chart));
    assert!(has_key(&rt.rt, &beta_chart));
    viewport_has_no_overflow(&rt.rt, "long label chart interactions");
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn table_sorting_cycles_and_disabled_sorting_preserves_fixture_order() {
    let _guard = lock_chart_test();
    reset_artifact_card_state();
    let thread = "thread-chart-sort";
    let turn = "turn-chart-sort";
    let mixed = fixture("success/mixed-values.json");
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-sort", "Mixed values", mixed.as_str())],
        TurnStatus::Completed,
        false,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(thread, turn, "art-sort");
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["Ten", "Two", "None", "Alpha", "Twenty"]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Original row order")
    );
    for column in ["label", "value", "flag"] {
        assert!(has_key(&rt.rt, &chart_table_sort_key(&prefix, column)));
    }

    // Label ascending, descending, then back to original row order.
    rt.click_key(&chart_table_sort_key(&prefix, "label"));
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["Alpha", "None", "Ten", "Twenty", "Two"]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorted by Label, ascending")
    );
    assert!(
        find_by_key(&rt.rt, &chart_table_sort_key(&prefix, "label"))
            .description
            .as_deref()
            .is_some_and(|description| description.contains("sorted ascending"))
    );
    assert_eq!(
        rt.rt
            .state
            .chart_views
            .get(&prefix)
            .and_then(|state| state.sort_column.as_deref()),
        Some("label")
    );
    rt.click_key(&chart_table_sort_key(&prefix, "label"));
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["Two", "Twenty", "Ten", "None", "Alpha"]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorted by Label, descending")
    );
    rt.click_key(&chart_table_sort_key(&prefix, "label"));
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["Ten", "Two", "None", "Alpha", "Twenty"]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Original row order")
    );

    // Currency/percent/boolean/missing typed sorting through the value column.
    rt.click_key(&chart_table_sort_key(&prefix, "value"));
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["None", "Two", "Twenty", "Ten", "Alpha"]
    );
    rt.click_key(&chart_table_sort_key(&prefix, "value"));
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["Alpha", "Ten", "Twenty", "Two", "None"]
    );
    // Clicking a different column starts ascending on that column.
    rt.click_key(&chart_table_sort_key(&prefix, "flag"));
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "label", 5),
        vec!["None", "Two", "Twenty", "Ten", "Alpha"]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorted by Flag, ascending")
    );
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "sortable mixed table");

    // Disabled sorting fixture: no header buttons, fixed fixture order and formatted cells.
    reset_artifact_card_state();
    let disabled_thread = "thread-chart-disabled-sort";
    let disabled_turn = "turn-chart-disabled-sort";
    let cells = fixture("success/currency-percent-cells.json");
    let (state, clock, transport) = saved_state(
        disabled_thread,
        disabled_turn,
        &[("art-cells", "Mixed cells", cells.as_str())],
        TurnStatus::Completed,
        false,
    );
    let mut rt = TestRuntime::new(state, clock, false);
    let prefix = card_prefix(disabled_thread, disabled_turn, "art-cells");
    assert_eq!(transport.total_calls(), 0);
    for column in ["item", "cost", "rate", "note"] {
        assert!(
            !has_key(&rt.rt, &chart_table_sort_key(&prefix, column)),
            "sortable=false must not render a sort control for {column}"
        );
    }
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorting disabled · original row order")
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "item", 3),
        vec!["Alpha", "Beta, Inc.", "Gamma \"quoted\""]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "cost", 3),
        vec!["$1,200.00", "$1,450.50", "$0.00"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "rate", 3),
        vec!["0.1%", "12.5%", "n/a"]
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "note", 3),
        vec!["—", "true", "line1\nline2"]
    );

    // Even a stale sort selection cannot reorder an unsortable fixture.
    let prefix_for_update = prefix.clone();
    rt.rt.update(move |state, _tx| {
        let entry = state.chart_views.entry(prefix_for_update).or_default();
        entry.sort_column = Some("cost".to_owned());
        entry.sort_direction = SortDirection::Desc;
    });
    rt.settle();
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "item", 3),
        vec!["Alpha", "Beta, Inc.", "Gamma \"quoted\""]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorting disabled · original row order")
    );
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "disabled sorting table");
}

#[test]
fn invalid_json_reports_readable_failure_and_completed_gate_stays_closed() {
    let _guard = lock_chart_test();
    reset_artifact_card_state();
    let thread = "thread-chart-invalid";
    let turn = "turn-chart-invalid";
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[
            ("art-malformed", "Broken chart", "{not valid json"),
            ("art-schema", "Schema broken", "{\"type\":\"bar\"}"),
            ("art-empty", "Empty chart", ""),
        ],
        TurnStatus::Completed,
        false,
    );
    let rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "invalid chart cards");

    let malformed_prefix = card_prefix(thread, turn, "art-malformed");
    assert!(has_key(&rt.rt, &preview_key(thread, turn, "art-malformed")));
    let error_text = find_by_key(&rt.rt, &chart_error_key(&malformed_prefix))
        .text
        .unwrap_or_default();
    assert!(
        error_text.starts_with("Invalid chart JSON ("),
        "{error_text}"
    );
    assert!(
        error_text.contains("showing formatted source"),
        "{error_text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_error_source_key(&malformed_prefix))
            .text
            .as_deref(),
        Some("{not valid json")
    );
    assert!(!has_key(
        &rt.rt,
        &chart_type_button_key(&malformed_prefix, ChartType::Bar)
    ));
    assert!(!has_key(&rt.rt, &chart_table_key(&malformed_prefix)));

    let schema_prefix = card_prefix(thread, turn, "art-schema");
    let schema_error = find_by_key(&rt.rt, &chart_error_key(&schema_prefix))
        .text
        .unwrap_or_default();
    assert!(schema_error.contains("at least one row"), "{schema_error}");
    let schema_source = find_by_key(&rt.rt, &chart_error_source_key(&schema_prefix))
        .text
        .unwrap_or_default();
    assert!(
        schema_source.contains("{\n  \"type\": \"bar\"\n}"),
        "schema failures show pretty-formatted JSON: {schema_source:?}"
    );
    assert!(!has_key(
        &rt.rt,
        &chart_type_button_key(&schema_prefix, ChartType::Bar)
    ));

    let empty_prefix = card_prefix(thread, turn, "art-empty");
    assert!(!has_key(&rt.rt, &preview_key(thread, turn, "art-empty")));
    assert!(!has_key(&rt.rt, &chart_error_key(&empty_prefix)));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &anvil_desktop::views::artifacts::fallback_key(thread, turn, "art-empty")
        )
        .text
        .as_deref(),
        Some("Artifact is empty — preview unavailable")
    );

    // A saved turn that did not complete stays inert; chart renderers are never reached.
    reset_artifact_card_state();
    let failed_thread = "thread-chart-failed";
    let failed_turn = "turn-chart-failed";
    let bar = fixture("success/bar-data.json");
    let (state, clock, transport) = saved_state(
        failed_thread,
        failed_turn,
        &[("art-failed", "Quarterly Spend", bar.as_str())],
        TurnStatus::Failed,
        false,
    );
    let rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    let failed_prefix = card_prefix(failed_thread, failed_turn, "art-failed");
    assert!(!has_key(
        &rt.rt,
        &preview_key(failed_thread, failed_turn, "art-failed")
    ));
    assert!(!has_key(
        &rt.rt,
        &chart_type_button_key(&failed_prefix, ChartType::Bar)
    ));
    assert!(!has_key(
        &rt.rt,
        &chart_bar_chart_key(&failed_prefix, "compute")
    ));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &anvil_desktop::views::artifacts::placeholder_key(
                failed_thread,
                failed_turn,
                "art-failed"
            )
        )
        .text
        .as_deref(),
        Some("Artifact incomplete — preview unavailable")
    );
    assert!(rt.rt.state.chart_views.is_empty());
    viewport_has_no_overflow(&rt.rt, "failed chart card");
}

#[test]
fn type_switching_and_selection_survive_theme_and_resize() {
    let _guard = lock_chart_test();
    reset_artifact_card_state();
    let thread = "thread-chart-switch";
    let turn = "turn-chart-switch";
    let content = r#"{"type":"bar","title":"Switchable chart","xKey":"category","columns":[{"key":"category","label":"Category"},{"key":"alpha","label":"Alpha"},{"key":"beta","label":"Beta"}],"series":[{"key":"alpha","label":"Alpha"},{"key":"beta","label":"Beta"}],"data":[{"category":"Extremely long release train label one","alpha":-12,"beta":null},{"category":"2026 Q2 cached model refresh label","alpha":24,"beta":-4},{"category":"Q3","alpha":null,"beta":8}],"sortable":true,"showTable":true}"#;
    let (state, clock, transport) = saved_state(
        thread,
        turn,
        &[("art-switch", "Switchable chart", content)],
        TurnStatus::Completed,
        false,
    );
    let mut rt = TestRuntime::new(state, clock.clone(), false);
    let prefix = card_prefix(thread, turn, "art-switch");
    assert_eq!(transport.total_calls(), 0);

    for chart_type in CHART_TYPES {
        assert!(has_key(&rt.rt, &chart_type_button_key(&prefix, chart_type)));
    }
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&prefix, ChartType::Bar))
            .description
            .as_deref(),
        Some("Selected chart type: Bar")
    );

    // Cycle through all five types and verify each rendered view keeps the data table.
    rt.click_key(&chart_type_button_key(&prefix, ChartType::Line));
    assert!(has_key(&rt.rt, &chart_line_chart_key(&prefix)));
    assert!(!has_key(&rt.rt, &chart_bar_chart_key(&prefix, "alpha")));
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&prefix, ChartType::Line))
            .description
            .as_deref(),
        Some("Selected chart type: Line")
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "category", 3)[0],
        "Extremely long release train label one"
    );

    rt.click_key(&chart_type_button_key(&prefix, ChartType::Area));
    let fallback = find_by_key(&rt.rt, &chart_fallback_label_key(&prefix))
        .text
        .unwrap_or_default();
    assert!(
        fallback.contains("Requested chart type: Area"),
        "{fallback}"
    );
    assert!(!has_key(&rt.rt, &chart_line_chart_key(&prefix)));
    assert!(has_key(&rt.rt, &chart_table_key(&prefix)));
    assert!(
        rt.rt
            .state
            .chart_views
            .get(&prefix)
            .is_some_and(|state| { state.chart_type == Some(ChartType::Area) })
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&prefix, ChartType::Area))
            .description
            .as_deref(),
        Some("Selected chart type: Area")
    );
    assert!(all_text(&rt.rt).contains("Area ✓"));

    rt.click_key(&chart_type_button_key(&prefix, ChartType::Pie));
    let fallback = find_by_key(&rt.rt, &chart_fallback_label_key(&prefix))
        .text
        .unwrap_or_default();
    assert!(fallback.contains("Requested chart type: Pie"), "{fallback}");
    assert!(!has_key(&rt.rt, &chart_series_toggle_key(&prefix, "alpha")));
    assert!(has_key(&rt.rt, &chart_table_key(&prefix)));

    rt.click_key(&chart_type_button_key(&prefix, ChartType::Table));
    assert!(!has_key(&rt.rt, &chart_fallback_label_key(&prefix)));
    assert!(has_key(&rt.rt, &chart_table_key(&prefix)));
    assert!(!has_key(&rt.rt, &chart_line_chart_key(&prefix)));
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&prefix, ChartType::Table))
            .description
            .as_deref(),
        Some("Selected chart type: Table")
    );

    rt.click_key(&chart_type_button_key(&prefix, ChartType::Bar));
    assert!(has_key(&rt.rt, &chart_bar_chart_key(&prefix, "alpha")));
    assert!(has_key(&rt.rt, &chart_bar_chart_key(&prefix, "beta")));

    // Set a non-default chart type, hide one series and sort the table.
    rt.click_key(&chart_type_button_key(&prefix, ChartType::Line));
    rt.click_key(&chart_series_toggle_key(&prefix, "beta"));
    rt.click_key(&chart_table_sort_key(&prefix, "category"));
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "category", 3),
        vec![
            "2026 Q2 cached model refresh label",
            "Extremely long release train label one",
            "Q3"
        ]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorted by Category, ascending")
    );
    let line_chart = chart_line_chart_key(&prefix);
    let band_before = find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
        .label
        .unwrap_or_default();
    assert_eq!(band_before, "Extremely l…: Alpha -12");
    let saved_state = rt
        .rt
        .state
        .chart_views
        .get(&prefix)
        .cloned()
        .expect("chart state");
    assert_eq!(saved_state.chart_type, Some(ChartType::Line));
    assert!(saved_state.hidden_series.contains("beta"));
    assert_eq!(saved_state.sort_column.as_deref(), Some("category"));
    assert_eq!(saved_state.sort_direction, SortDirection::Asc);

    // Toggle theme through the real top-bar control; all selection survives.
    rt.click_visible_key("theme-toggle");
    assert!(rt.rt.state.dark, "theme toggle should switch to dark mode");
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&prefix, ChartType::Line))
            .description
            .as_deref(),
        Some("Selected chart type: Line")
    );
    assert!(has_key(&rt.rt, &line_chart));
    assert!(!has_key(&rt.rt, &chart_bar_chart_key(&prefix, "beta")));
    assert_eq!(
        find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
            .label
            .as_deref(),
        Some("Extremely l…: Alpha -12")
    );
    assert_eq!(
        table_column_texts(&rt.rt, &prefix, "category", 3),
        vec![
            "2026 Q2 cached model refresh label",
            "Extremely long release train label one",
            "Q3"
        ]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorted by Category, ascending")
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_series_toggle_key(&prefix, "beta"))
            .description
            .as_deref(),
        Some("Series Beta hidden — activate to show")
    );
    viewport_has_no_overflow(&rt.rt, "dark chart after selection");
    assert_eq!(transport.total_calls(), 0);

    // Resize to a compact window using the persisted state; selection and data survive.
    let resized_state = rt.rt.state.clone();
    let resized = TestRuntime::new_with_size(resized_state, clock, true, (720.0, 640.0));
    assert!(resized.rt.state.dark);
    viewport_has_no_overflow(&resized.rt, "compact resized chart");
    assert_eq!(
        find_by_key(
            &resized.rt,
            &chart_type_button_key(&prefix, ChartType::Line)
        )
        .description
        .as_deref(),
        Some("Selected chart type: Line")
    );
    assert!(has_key(&resized.rt, &line_chart));
    assert_eq!(
        find_by_key(&resized.rt, &format!("{line_chart}-band-0"))
            .label
            .as_deref(),
        Some("Extremely l…: Alpha -12")
    );
    assert_eq!(
        table_column_texts(&resized.rt, &prefix, "category", 3),
        vec![
            "2026 Q2 cached model refresh label",
            "Extremely long release train label one",
            "Q3"
        ]
    );
    assert_eq!(
        find_by_key(&resized.rt, &chart_table_status_key(&prefix))
            .text
            .as_deref(),
        Some("Sorted by Category, ascending")
    );
    assert_eq!(
        resized
            .rt
            .state
            .chart_views
            .get(&prefix)
            .map(|state| state.hidden_series.contains("beta")),
        Some(true)
    );
    assert_eq!(transport.total_calls(), 0);
}

#[test]
fn charts_scene_is_registered_deterministic_and_covers_cases() {
    let _guard = lock_chart_test();
    reset_artifact_card_state();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "charts"),
        "charts scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "charts"),
        "charts scene must be registered in scenes::SCENES"
    );

    let make_state = |dark: bool| {
        reset_artifact_card_state();
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::charts(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 18, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-charts"));
        assert_eq!(state.snapshot_status, LoadState::Ready);
        assert!(state.chart_views.is_empty());
        let saved = state
            .selected_snapshot
            .as_ref()
            .expect("saved snapshot")
            .turns
            .iter()
            .find(|turn| turn.id == "turn-charts-saved")
            .expect("saved charts turn");
        assert_eq!(saved.status, TurnStatus::Completed);
        state.dark = dark;
        (state, transport, clock)
    };

    let (baseline_state, baseline_transport, _) = make_state(false);
    let baseline = TestRuntime::new(baseline_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(baseline_transport.total_calls(), 0);
    let baseline_tree = baseline.rt.a11y_json();
    let baseline_keys: Vec<String> = baseline
        .rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .collect();
    let (repeat_state, repeat_transport, _) = make_state(false);
    let repeat = TestRuntime::new(repeat_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(repeat_transport.total_calls(), 0);
    assert_eq!(
        repeat.rt.a11y_json(),
        baseline_tree,
        "charts scene must be deterministic across runs"
    );

    let thread = "thread-charts";
    let turn = "turn-charts-saved";
    let bar_prefix = card_prefix(thread, turn, "art-chart-bar");
    let line_prefix = card_prefix(thread, turn, "art-chart-line");
    let area_prefix = card_prefix(thread, turn, "art-chart-area");
    let pie_prefix = card_prefix(thread, turn, "art-chart-pie");
    let table_prefix = card_prefix(thread, turn, "art-chart-table");
    let invalid_prefix = card_prefix(thread, turn, "art-chart-invalid");
    let all_prefixes = [
        bar_prefix.clone(),
        line_prefix.clone(),
        area_prefix.clone(),
        pie_prefix.clone(),
        table_prefix.clone(),
        invalid_prefix.clone(),
    ];

    for dark in [false, true] {
        let (state, transport, clock) = make_state(dark);
        let rt = TestRuntime::new(state, clock, dark);
        assert_eq!(transport.total_calls(), 0);
        viewport_has_no_overflow(&rt.rt, &format!("charts scene dark={dark}"));
        assert_prefixed_keys_unique(&rt.rt, &all_prefixes, &format!("charts scene dark={dark}"));
        let keys: Vec<String> = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .collect();
        if !dark {
            assert_eq!(
                keys, baseline_keys,
                "charts scene keys should stay stable across render passes"
            );
        }

        // Bar card: two native series, negative/missing values, long labels + full table.
        assert!(has_key(
            &rt.rt,
            &chart_bar_chart_key(&bar_prefix, "compute")
        ));
        assert!(has_key(
            &rt.rt,
            &chart_bar_chart_key(&bar_prefix, "network")
        ));
        let compute = chart_bar_chart_key(&bar_prefix, "compute");
        let network = chart_bar_chart_key(&bar_prefix, "network");
        assert_eq!(
            find_by_key(&rt.rt, &format!("{compute}-band-0"))
                .label
                .as_deref(),
            Some("2026 Q1 Win…: -12")
        );
        assert_eq!(
            find_by_key(&rt.rt, &format!("{compute}-band-2"))
                .label
                .as_deref(),
            Some("2026 Q3 bac…: 0")
        );
        assert_eq!(
            find_by_key(&rt.rt, &format!("{network}-band-2"))
                .label
                .as_deref(),
            Some("2026 Q3 bac…: -4")
        );
        assert_eq!(
            table_column_texts(&rt.rt, &bar_prefix, "train", 4)[0],
            "2026 Q1 Windows baseline build"
        );
        assert_eq!(
            table_column_texts(&rt.rt, &bar_prefix, "compute", 4),
            vec!["-12", "24", "—", "8"]
        );

        // Line card: two series, long labels, disabled sorting (no header sort buttons).
        let line_chart = chart_line_chart_key(&line_prefix);
        assert!(has_key(&rt.rt, &line_chart));
        assert_eq!(
            find_by_key(&rt.rt, &format!("{line_chart}-band-0"))
                .label
                .as_deref(),
            Some("Mon 2026-12…: Cached 0.4, Uncached 1.2")
        );
        assert_eq!(
            find_by_key(&rt.rt, &format!("{line_chart}-band-3"))
                .label
                .as_deref(),
            Some("Thu 2026-12…: Cached 0.1, Uncached -0.3")
        );
        let categories = find_by_key(&rt.rt, &chart_categories_key(&line_prefix))
            .text
            .unwrap_or_default();
        assert!(
            categories.contains("Mon 2026-12-14") && categories.contains("Thu 2026-12-17"),
            "full day labels stay readable: {categories}"
        );
        assert!(all_text(&rt.rt).contains("Cached ✓"));
        assert!(all_text(&rt.rt).contains("Uncached ✓"));

        // Area and pie fallback labels + fixture table orders.
        let area_label = find_by_key(&rt.rt, &chart_fallback_label_key(&area_prefix))
            .text
            .unwrap_or_default();
        assert!(
            area_label.contains("Requested chart type: Area")
                && area_label.contains("Storage growth"),
            "{area_label}"
        );
        assert_eq!(
            table_column_texts(&rt.rt, &area_prefix, "day", 3),
            vec!["Mon", "Tue", "Wed"]
        );
        let pie_label = find_by_key(&rt.rt, &chart_fallback_label_key(&pie_prefix))
            .text
            .unwrap_or_default();
        assert!(
            pie_label.contains("Requested chart type: Pie") && pie_label.contains("Share split"),
            "{pie_label}"
        );
        assert_eq!(
            table_column_texts(&rt.rt, &pie_prefix, "name", 2),
            vec!["Alpha", "Beta"]
        );

        // Mixed table with formatted currency/percent/missing/boolean cells, sorting disabled.
        assert_eq!(
            table_column_texts(&rt.rt, &table_prefix, "cost", 3),
            vec!["$1,200.00", "$1,450.50", "$0.00"]
        );
        assert_eq!(
            table_column_texts(&rt.rt, &table_prefix, "note", 3),
            vec!["—", "true", "line1\nline2"]
        );
        assert_eq!(
            find_by_key(&rt.rt, &chart_table_status_key(&table_prefix))
                .text
                .as_deref(),
            Some("Sorting disabled · original row order")
        );
        for column in ["item", "cost", "rate", "note"] {
            assert!(!has_key(
                &rt.rt,
                &chart_table_sort_key(&table_prefix, column)
            ));
        }

        // Invalid JSON card stays readable with exact raw source.
        let error_text = find_by_key(&rt.rt, &chart_error_key(&invalid_prefix))
            .text
            .unwrap_or_default();
        assert!(
            error_text.contains("Invalid chart JSON")
                && error_text.contains("showing formatted source"),
            "{error_text}"
        );
        assert_eq!(
            find_by_key(&rt.rt, &chart_error_source_key(&invalid_prefix))
                .text
                .as_deref(),
            Some("{\"type\":\"bar\",\"data\":[{\"label\":\"Q1\",")
        );
        assert!(!has_key(
            &rt.rt,
            &chart_type_button_key(&invalid_prefix, ChartType::Bar)
        ));
    }

    // Scene interactions: switch type, sort the area fallback table, hide a series.
    let (state, transport, clock) = make_state(false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    rt.click_key(&chart_type_button_key(&bar_prefix, ChartType::Line));
    assert!(has_key(
        &rt.rt,
        &chart_type_button_key(&bar_prefix, ChartType::Line)
    ));
    assert_eq!(
        find_by_key(&rt.rt, &chart_type_button_key(&bar_prefix, ChartType::Line))
            .description
            .as_deref(),
        Some("Selected chart type: Line")
    );
    rt.click_key(&chart_series_toggle_key(&bar_prefix, "network"));
    assert_eq!(
        find_by_key(&rt.rt, &chart_series_toggle_key(&bar_prefix, "network"))
            .description
            .as_deref(),
        Some("Series Network hidden — activate to show")
    );
    rt.click_key(&chart_table_sort_key(&area_prefix, "day"));
    assert_eq!(
        table_column_texts(&rt.rt, &area_prefix, "day", 3),
        vec!["Mon", "Tue", "Wed"]
    );
    rt.click_key(&chart_table_sort_key(&area_prefix, "day"));
    assert_eq!(
        table_column_texts(&rt.rt, &area_prefix, "day", 3),
        vec!["Wed", "Tue", "Mon"]
    );
    assert_eq!(
        find_by_key(&rt.rt, &chart_table_status_key(&area_prefix))
            .text
            .as_deref(),
        Some("Sorted by day, descending")
    );
    rt.click_key(&chart_table_sort_key(&area_prefix, "day"));
    assert_eq!(
        table_column_texts(&rt.rt, &area_prefix, "day", 3),
        vec!["Mon", "Tue", "Wed"]
    );
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "charts scene interactions");
}
