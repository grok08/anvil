use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::sidebar::{
    GroupKey, LocalDate, SIDEBAR_WIDTH, draft_key_for, filter_threads_by_project, group_label_for,
    group_threads_by_recency, parse_rfc3339_millis, thread_row_key, thread_timestamp_ms,
};
use anvil_desktop::worker::{FakeClock, RuntimeState, Transport};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Runtime};

fn project(id: &str, name: &str) -> Project {
    Project {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        name: name.to_owned(),
        description: String::new(),
        custom_instructions: String::new(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }
}

fn thread(
    id: &str,
    title: &str,
    project_id: Option<&str>,
    active_leaf_turn_id: Option<&str>,
    updated_at: &str,
) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: updated_at.to_owned(),
        updated_at: updated_at.to_owned(),
    }
}

fn thread_with_times(
    id: &str,
    updated_at: &str,
    created_at: &str,
    active_leaf_turn_id: Option<&str>,
) -> ThreadSummary {
    ThreadSummary {
        updated_at: updated_at.to_owned(),
        created_at: created_at.to_owned(),
        ..thread(id, id, None, active_leaf_turn_id, updated_at)
    }
}

fn snapshot_thread(id: &str, title: &str, updated_at: &str) -> ThreadSummary {
    let turn_id = format!("turn-{id}");
    ThreadSummary {
        title: title.to_owned(),
        ..thread_with_times(id, updated_at, updated_at, Some(&turn_id))
    }
}

fn snapshot_for(thread: ThreadSummary, question: &str, answer: &str) -> ThreadSnapshot {
    let turn_id = thread
        .active_leaf_turn_id
        .clone()
        .expect("snapshot thread has active leaf turn");
    let turn = TurnRecord {
        id: turn_id.clone(),
        thread_id: thread.id.clone(),
        parent_turn_id: None,
        client_message_id: format!("client-{}", thread.id),
        user_text: question.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "local-model".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:05.000Z".to_owned()),
        items: vec![TurnItemRecord {
            id: format!("item-{}", thread.id),
            turn_id: turn_id.clone(),
            seq: 1,
            role: ItemDisplayRole::Bubble,
            kind: TurnItemKind::AgentMessage,
            content: TurnItemContent {
                text: answer.to_owned(),
                summary_index: None,
                artifact_id: None,
                mime_type: None,
                title: None,
            },
            created_at: "2026-12-16T10:00:02.000Z".to_owned(),
        }],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    ThreadSnapshot {
        thread,
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id],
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
        let (lock, cv) = &*self.inner;
        *lock.lock().unwrap_or_else(|err| err.into_inner()) = true;
        cv.notify_all();
    }

    fn wait(&self) {
        let (lock, cv) = &*self.inner;
        let guard = lock.lock().unwrap_or_else(|err| err.into_inner());
        let _guard = cv
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|err| err.into_inner());
    }
}

struct SnapshotStep {
    gate: Option<Gate>,
    result: Result<ThreadSnapshot, &'static str>,
}

#[derive(Default)]
struct FakeState {
    snapshots: HashMap<String, VecDeque<SnapshotStep>>,
    snapshot_calls: Vec<String>,
}

struct FakeTransport {
    state: Mutex<FakeState>,
}

impl FakeTransport {
    fn new() -> Self {
        Self {
            state: Mutex::new(FakeState::default()),
        }
    }

    fn push_snapshot(
        &self,
        thread_id: &str,
        snapshot: Result<ThreadSnapshot, &'static str>,
        gate: Option<Gate>,
    ) {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshots
            .entry(thread_id.to_owned())
            .or_default()
            .push_back(SnapshotStep {
                gate,
                result: snapshot,
            });
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .snapshot_calls
            .clone()
    }

    fn total_calls(&self) -> usize {
        self.snapshot_calls().len()
    }
}

impl std::fmt::Debug for FakeTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FakeTransport")
            .field("total_calls", &self.total_calls())
            .finish()
    }
}

impl Transport for FakeTransport {
    fn health(&self) -> Result<Health, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "fake_transport",
            reason: "health is not scripted",
        })
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|err| err.into_inner());
            state.snapshot_calls.push(thread_id.to_owned());
            state
                .snapshots
                .get_mut(thread_id)
                .and_then(VecDeque::pop_front)
        }
        .ok_or(ClientError::InvalidRequest {
            parameter: "fake_transport",
            reason: "no scripted snapshot response",
        })?;
        if let Some(gate) = step.gate {
            gate.wait();
        }
        step.result.map_err(|reason| ClientError::InvalidRequest {
            parameter: "fake_transport",
            reason,
        })
    }
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn click_at(rt: &mut Runtime<AppState>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn click_key(rt: &mut Runtime<AppState>, key: &str) {
    let element = find_by_key(rt, key);
    assert!(
        element.rect[2] > 0.0 && element.rect[3] > 0.0,
        "{key} must have a clickable rect, got {:?}",
        element.rect
    );
    let x = element.rect[0] + element.rect[2] * 0.5;
    let y = element.rect[1] + element.rect[3] * 0.5;
    click_at(rt, x, y);
}

fn workspace_scene_state() -> AppState {
    let mut state = AppState::default();
    scenes::sidebar(&mut state);
    state
}

#[test]
fn drafts_appear_first_even_when_their_timestamp_is_oldest() {
    let now = LocalDate::new(2026, 12, 16, 0);
    let threads = vec![
        thread(
            "old-draft",
            "Old draft",
            None,
            None,
            "2024-01-01T10:00:00.000Z",
        ),
        thread(
            "today",
            "Today chat",
            None,
            Some("turn-1"),
            "2026-12-16T11:00:00.000Z",
        ),
    ];
    let groups = group_threads_by_recency(&threads, now);
    assert_eq!(groups[0].key, GroupKey::Drafts);
    assert_eq!(groups[0].label, "Drafts");
    assert_eq!(groups[0].threads[0].id, "old-draft");
    assert_eq!(groups[1].key, GroupKey::Today);
    assert_eq!(groups[1].threads[0].id, "today");
    assert_eq!(group_label_for(&threads[0], now), "Drafts");
}

#[test]
fn local_calendar_day_boundaries_bucket_exactly() {
    let now = LocalDate::new(2026, 12, 16, 0);
    let cases = [
        ("today-start", "2026-12-16T00:00:00Z", "Today"),
        ("yesterday-end", "2026-12-15T23:59:59Z", "Yesterday"),
        ("yesterday-start", "2026-12-15T00:00:00Z", "Yesterday"),
        ("two-days", "2026-12-14T23:59:59Z", "Previous 7 days"),
        ("six-days", "2026-12-10T00:00:00Z", "Previous 7 days"),
        ("seven-days", "2026-12-09T23:59:59Z", "Previous 30 days"),
        (
            "twenty-nine-days",
            "2026-11-17T00:00:00Z",
            "Previous 30 days",
        ),
        ("thirty-days", "2026-11-16T23:59:59Z", "Older"),
    ];
    let threads: Vec<ThreadSummary> = cases
        .iter()
        .map(|(id, at, _)| thread(id, id, None, Some("turn-1"), at))
        .collect();
    for ((id, _, expected), item) in cases.iter().zip(threads.iter()) {
        assert_eq!(
            group_label_for(item, now),
            *expected,
            "{id} at its timestamp belongs in {expected}"
        );
    }
    let labels: Vec<&str> = group_threads_by_recency(&threads, now)
        .into_iter()
        .map(|group| group.label)
        .collect();
    assert_eq!(
        labels,
        vec![
            "Today",
            "Yesterday",
            "Previous 7 days",
            "Previous 30 days",
            "Older"
        ]
    );

    // Newest-first within a group, including timestamp offsets and fractional seconds.
    let mut newest = vec![
        thread(
            "early",
            "early",
            None,
            Some("turn-1"),
            "2026-12-16T01:00:00Z",
        ),
        thread(
            "later",
            "later",
            None,
            Some("turn-1"),
            "2026-12-16T01:00:00.250Z",
        ),
    ];
    newest.push(thread(
        "offset-later",
        "offset",
        None,
        Some("turn-1"),
        "2026-12-16T07:00:01+05:30",
    ));
    let groups = group_threads_by_recency(&newest, now);
    assert_eq!(
        groups[0]
            .threads
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["offset-later", "later", "early"]
    );

    // Local offset moves the calendar day boundary deterministically.
    let midnight_utc = thread(
        "utc-midnight",
        "utc midnight",
        None,
        Some("turn-1"),
        "2026-12-16T00:30:00Z",
    );
    assert_eq!(group_label_for(&midnight_utc, now), "Today");
    assert_eq!(
        group_label_for(&midnight_utc, LocalDate::new(2026, 12, 16, -60)),
        "Yesterday"
    );
    let previous_day_late = thread(
        "previous-day-late",
        "late",
        None,
        Some("turn-1"),
        "2026-12-15T23:30:00Z",
    );
    assert_eq!(
        group_label_for(&previous_day_late, LocalDate::new(2026, 12, 16, 60)),
        "Today"
    );
    assert_eq!(
        LocalDate::from_unix_millis(
            parse_rfc3339_millis("2026-12-16T00:30:00Z").expect("valid timestamp"),
            -60
        ),
        LocalDate::new(2026, 12, 15, -60)
    );
}

#[test]
fn invalid_updated_at_falls_back_to_created_at_and_then_epoch_zero() {
    let now = LocalDate::new(2026, 12, 16, 0);
    let fallback = thread_with_times(
        "fallback",
        "not-a-timestamp",
        "2026-12-15T12:00:00.000Z",
        Some("turn-1"),
    );
    assert_eq!(
        thread_timestamp_ms(&fallback),
        parse_rfc3339_millis("2026-12-15T12:00:00.000Z").unwrap()
    );
    assert_eq!(group_label_for(&fallback, now), "Yesterday");

    let both_invalid = thread_with_times("invalid", "nope", "also-nope", Some("turn-1"));
    assert_eq!(thread_timestamp_ms(&both_invalid), 0);
    assert_eq!(group_label_for(&both_invalid, now), "Older");

    let invalid_draft = thread_with_times("draft", "nope", "also-nope", None);
    assert_eq!(thread_timestamp_ms(&invalid_draft), 0);
    assert_eq!(group_label_for(&invalid_draft, now), "Drafts");

    // Invalid calendar dates and trailing junk fall back as well.
    for invalid in [
        "2026-02-30T00:00:00Z",
        "2026-12-16T24:00:00Z",
        "2026-12-16T10:00:00",
        "2026-12-16T10:00:00Z extra",
        "2026-12-16T10:00:00+25:00",
    ] {
        assert_eq!(
            parse_rfc3339_millis(invalid),
            None,
            "{invalid} must be invalid"
        );
    }
    assert_eq!(
        parse_rfc3339_millis("2026-12-16T01:00:00+05:30"),
        parse_rfc3339_millis("2026-12-15T19:30:00Z")
    );
}

#[test]
fn project_filter_and_empty_states_render_cleanly() {
    let threads = vec![
        thread(
            "p1-thread",
            "Alpha plan",
            Some("project-1"),
            Some("turn-1"),
            "2026-12-16T10:00:00Z",
        ),
        thread(
            "p2-thread",
            "Beta notes",
            Some("project-2"),
            Some("turn-2"),
            "2026-12-16T09:00:00Z",
        ),
    ];
    assert_eq!(
        filter_threads_by_project(&threads, None)
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["p1-thread", "p2-thread"]
    );
    assert_eq!(
        filter_threads_by_project(&threads, Some("project-2"))
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["p2-thread"]
    );

    // Empty project filter: clear status message, no stale rows, accessible filter selected.
    let mut filtered = workspace_scene_state();
    filtered
        .projects
        .as_mut()
        .expect("projects seeded")
        .push(project("project-empty", "Empty Project"));
    filtered.selected_project_id = Some("project-empty".to_owned());
    filtered.selected_thread_id = None;
    filtered.selected_snapshot = None;
    filtered.snapshot_status = LoadState::Idle;
    let mut rt = app()
        .with_state(filtered)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    let text = all_text(&rt);
    assert!(
        text.contains("No chats in Empty Project yet."),
        "empty project filter must explain the empty state:\n{text}"
    );
    assert!(
        text.contains("Start a new chat in this project above."),
        "empty project filter must guide the next action:\n{text}"
    );
    assert!(text.contains("New chat in Empty Project"));
    assert!(text.contains("Local new chat"));
    assert!(
        !rt.elements()
            .iter()
            .any(|element| element.key.as_deref() == Some("thread-row-thread-today")),
        "empty filter must not keep unmatched thread rows"
    );
    let filter_all = find_by_key(&rt, "project-filter-all");
    let filter_empty = find_by_key(&rt, "project-filter-project-empty");
    assert_eq!(filter_empty.description.as_deref(), Some("Selected filter"));
    assert_eq!(filter_all.description, None);
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    // Clicking All threads restores rows and selected state.
    click_key(&mut rt, "project-filter-all");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.selected_project_id, None);
    assert_eq!(
        find_by_key(&rt, "project-filter-all")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(
        rt.elements()
            .iter()
            .any(|element| element.key.as_deref() == Some("thread-row-thread-today")),
        "clearing the project filter must restore rows"
    );

    // Completely empty thread list also renders a clear empty state.
    let mut empty = workspace_scene_state();
    empty.threads = Some(Vec::new());
    empty.selected_project_id = None;
    empty.selected_thread_id = None;
    empty.selected_snapshot = None;
    empty.snapshot_status = LoadState::Idle;
    let mut rt_empty = app()
        .with_state(empty)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt_empty.frame(0.0);
    rt_empty.settle_all();
    rt_empty.frame(1.0 / 60.0);
    let empty_text = all_text(&rt_empty);
    assert!(empty_text.contains("No conversations yet."), "{empty_text}");
    assert!(
        empty_text.contains("Start a new chat above."),
        "{empty_text}"
    );
    assert!(
        rt_empty.overflow_warnings().is_empty(),
        "{:?}",
        rt_empty.overflow_warnings()
    );
}

#[test]
fn collapsing_and_expanding_hides_and_restores_rail_accessibly() {
    let mut rt = app()
        .with_state(workspace_scene_state())
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert!(rt.state.sidebar_pane.is_open());
    let pane = find_by_key(&rt, "sidebar-pane");
    assert!(
        (pane.rect[2] - SIDEBAR_WIDTH).abs() <= 2.0,
        "open rail width {} must match {SIDEBAR_WIDTH}",
        pane.rect[2]
    );
    let toggle = find_by_key(&rt, "sidebar-toggle");
    assert_eq!(toggle.expanded, Some(true));
    assert!(
        toggle
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Hide sidebar")),
        "toggle must expose hide label, got {:?}",
        toggle.label
    );
    assert!(find_by_key(&rt, "sidebar-rail").rect[2] > 0.0);
    assert!(rt.a11y_json().contains("Chat navigation"));

    click_key(&mut rt, "sidebar-toggle");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.sidebar_pane.is_open());
    let toggle = find_by_key(&rt, "sidebar-toggle");
    assert_eq!(toggle.expanded, Some(false));
    assert!(
        toggle
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Show sidebar")),
        "toggle must expose show label, got {:?}",
        toggle.label
    );
    assert!(
        rt.elements()
            .iter()
            .all(|element| element.key.as_deref() != Some("sidebar-rail")),
        "collapsed rail contents must be removed"
    );
    assert_eq!(find_by_key(&rt, "sidebar-pane").rect[2], 0.0);
    let collapsed_a11y = rt.a11y_json();
    assert!(!collapsed_a11y.contains("Chat navigation"));
    assert!(!collapsed_a11y.contains("New chat in"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "collapsed layout must not overflow: {:?}",
        rt.overflow_warnings()
    );

    click_key(&mut rt, "sidebar-toggle");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.sidebar_pane.is_open());
    let expanded_toggle = find_by_key(&rt, "sidebar-toggle");
    assert_eq!(expanded_toggle.expanded, Some(true));
    assert!((find_by_key(&rt, "sidebar-pane").rect[2] - SIDEBAR_WIDTH).abs() <= 2.0);
    assert!(rt.a11y_json().contains("Chat navigation"));
    assert!(all_text(&rt).contains("Sidebar grouping review"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn narrow_window_suppresses_rail_without_losing_open_state() {
    let mut state = workspace_scene_state();
    assert!(state.sidebar_pane.is_open());
    state.scene = SceneMode::Workspace;
    let mut rt = app()
        .with_state(state)
        .headless_runtime((480.0, 720.0), Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert!(
        rt.state.sidebar_pane.is_open(),
        "narrow suppression is non-destructive for PaneState"
    );
    let pane = find_by_key(&rt, "sidebar-pane");
    assert!(
        pane.rect[2] <= 0.5,
        "narrow window must collapse rail layout width, got {:?}",
        pane.rect
    );
    let toggle = find_by_key(&rt, "sidebar-toggle");
    assert_eq!(toggle.expanded, Some(false));
    assert!(
        toggle
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Show sidebar")),
        "toggle must report collapsed state, got {:?}",
        toggle.label
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn delayed_snapshot_a_after_selecting_b_keeps_b_selected_and_visible() {
    let fake = Arc::new(FakeTransport::new());
    let gate_a = Gate::new();
    let gate_b = Gate::new();
    let thread_a = snapshot_thread("thread-a", "Alpha conversation", "2026-12-16T10:00:00Z");
    let thread_b = snapshot_thread("thread-b", "Beta conversation", "2026-12-16T11:00:00Z");
    fake.push_snapshot(
        "thread-a",
        Ok(snapshot_for(
            thread_a.clone(),
            "Alpha question text",
            "Alpha answer text",
        )),
        Some(gate_a.clone()),
    );
    fake.push_snapshot(
        "thread-b",
        Ok(snapshot_for(
            thread_b.clone(),
            "Beta question text",
            "Beta answer text",
        )),
        Some(gate_b.clone()),
    );

    let mut runtime =
        RuntimeState::with_transport_and_clock(fake.clone(), Arc::new(FakeClock::new(0.0)));
    assert_eq!(runtime.connect("http://127.0.0.1:3001").unwrap(), 1);
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread_a, thread_b]);
    state.threads_status = LoadState::Ready;
    state.startup_suppressed = true;

    let mut rt = app()
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    // Select A, whose snapshot reply stays blocked in the worker.
    click_key(&mut rt, &thread_row_key("thread-a"));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-a"));
    assert_eq!(rt.state.snapshot_status, LoadState::Loading);
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.snapshot_calls() != vec!["thread-a".to_owned()] {
        assert!(
            Instant::now() < deadline,
            "A snapshot request never reached worker"
        );
        std::thread::sleep(Duration::from_millis(2));
    }

    // Select B while A's snapshot is still in flight. Blocking requests execute independently,
    // so B dispatches without waiting for A while its own response remains gated.
    click_key(&mut rt, &thread_row_key("thread-b"));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(rt.state.selected_snapshot, None);
    assert_eq!(rt.state.snapshot_status, LoadState::Loading);
    let deadline = Instant::now() + Duration::from_secs(5);
    while fake.snapshot_calls().len() < 2 {
        assert!(
            Instant::now() < deadline,
            "B snapshot request must reach the worker while A is gated"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(
        fake.snapshot_calls(),
        vec!["thread-a".to_owned(), "thread-b".to_owned()]
    );

    // Release delayed A first; it is applied as a request but ignored by the selection guard.
    gate_a.open();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.runtime.applied_messages() < 1 {
        rt.frame(1.0 / 60.0);
        assert!(
            Instant::now() < deadline,
            "delayed A reply never drained into app state"
        );
    }
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(
        rt.state.selected_snapshot, None,
        "delayed A snapshot must not become visible for selected B"
    );
    assert_eq!(rt.state.snapshot_status, LoadState::Loading);
    let row_a = find_by_key(&rt, &thread_row_key("thread-a"));
    let row_b = find_by_key(&rt, &thread_row_key("thread-b"));
    assert!(
        !row_a
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Selected"),
        "A row must not look selected: {:?}",
        row_a.label
    );
    assert!(
        row_b
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Selected"),
        "B row must remain highlighted: {:?}",
        row_b.label
    );
    let loading_text = all_text(&rt);
    assert!(loading_text.contains("Loading conversation thread-b"));
    assert!(!loading_text.contains("Alpha question text"));
    assert!(!loading_text.contains("Alpha answer text"));

    // Release B; both the highlighted row and visible snapshot data belong to B.
    gate_b.open();
    let deadline = Instant::now() + Duration::from_secs(5);
    while rt.state.selected_snapshot.is_none() {
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        assert!(
            Instant::now() < deadline,
            "B snapshot was not applied after release"
        );
    }
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.snapshot_status, LoadState::Ready);
    let visible_snapshot = rt
        .state
        .selected_snapshot
        .as_ref()
        .expect("B snapshot stored");
    assert_eq!(visible_snapshot.thread.id, "thread-b");
    assert_eq!(
        find_by_key(&rt, "snapshot-title").text.as_deref(),
        Some("Beta conversation")
    );
    let final_text = all_text(&rt);
    assert!(final_text.contains("Beta question text"), "{final_text}");
    assert!(final_text.contains("Beta answer text"), "{final_text}");
    assert!(!final_text.contains("Alpha question text"));
    assert!(!final_text.contains("Alpha answer text"));
    let row_a = find_by_key(&rt, &thread_row_key("thread-a"));
    let row_b = find_by_key(&rt, &thread_row_key("thread-b"));
    assert!(
        !row_a
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Selected")
    );
    assert!(
        row_b
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Selected")
    );
    assert!(rt.a11y_json().contains("Beta conversation"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn selecting_threads_and_new_chats_preserves_project_and_draft_scope() {
    let fake = Arc::new(FakeTransport::new());
    let mut runtime =
        RuntimeState::with_transport_and_clock(fake.clone(), Arc::new(FakeClock::new(0.0)));
    let origin = "http://127.0.0.1:3001";
    assert_eq!(runtime.connect(origin).unwrap(), 1);
    let mut state = AppState::with_runtime(runtime);

    assert!(state.select_project(Some("proj-1".to_owned())));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-1"))
    );
    assert!(state.draft_key().contains(origin));
    assert!(state.draft_key().contains("proj-1"));

    assert!(!state.start_new_chat(), "already on a local empty chat");
    assert_eq!(state.selected_thread_id, None);
    assert_eq!(state.selected_project_id.as_deref(), Some("proj-1"));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-1"))
    );
    assert!(state.pending_requests.is_empty());
    assert_eq!(state.runtime.generation(), 1);
    assert_eq!(
        fake.total_calls(),
        0,
        "new local chat creates no server thread"
    );

    let seq_before = state.thread_selection_seq;
    assert!(state.select_thread("thread-a"));
    assert_eq!(state.selected_thread_id.as_deref(), Some("thread-a"));
    assert_eq!(state.selected_project_id.as_deref(), Some("proj-1"));
    assert!(state.thread_selection_seq > seq_before);
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, Some("thread-a"), Some("proj-1"))
    );
    assert_ne!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-1"))
    );

    assert!(state.select_thread("thread-b"));
    assert_eq!(state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(state.selected_project_id.as_deref(), Some("proj-1"));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, Some("thread-b"), Some("proj-1"))
    );
    assert_ne!(
        state.draft_key(),
        draft_key_for(origin, Some("thread-a"), Some("proj-1"))
    );

    assert!(state.start_new_chat());
    assert_eq!(state.selected_thread_id, None);
    assert_eq!(state.selected_project_id.as_deref(), Some("proj-1"));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-1"))
    );
    assert_eq!(fake.total_calls(), 0, "starting a local chat never fetches");

    assert!(state.select_project(Some("proj-2".to_owned())));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-2"))
    );
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-2"))
    );
    assert!(!state.start_new_chat(), "already on a local empty chat");
    assert_eq!(state.selected_project_id.as_deref(), Some("proj-2"));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, None, Some("proj-2"))
    );

    state.select_thread("thread-a");
    assert_eq!(state.selected_project_id.as_deref(), Some("proj-2"));
    assert_eq!(
        state.draft_key(),
        draft_key_for(origin, Some("thread-a"), Some("proj-2"))
    );
    // With no worker configured the failed dispatch retires without leaving pending state.
    assert!(state.pending_requests.is_empty());
    assert_eq!(fake.total_calls(), 0);
}

#[test]
fn sidebar_scene_is_registered_makes_zero_requests_and_renders_groups() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "sidebar"),
        "sidebar scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "sidebar"),
        "sidebar scene must be registered in scenes::SCENES"
    );

    for dark in [false, true] {
        let fake = Arc::new(FakeTransport::new());
        let mut runtime =
            RuntimeState::with_transport_and_clock(fake.clone(), Arc::new(FakeClock::new(0.0)));
        runtime.connect("http://127.0.0.1:3001").unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::sidebar(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.runtime.generation(), 1);
        assert!(state.startup_suppressed);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 16, 0));
        assert_eq!(state.connection_status, ConnectionStatus::Disconnected);

        let mut rt = app()
            .with_state(state)
            .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);

        assert_eq!(
            fake.total_calls(),
            0,
            "sidebar scene must make zero network requests"
        );
        assert!(
            rt.overflow_warnings().is_empty(),
            "sidebar scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Drafts",
            "Today",
            "Yesterday",
            "Previous 7 days",
            "Previous 30 days",
            "Older",
            "All threads",
            "Anvil",
            "Recall",
            "New chat",
            "Draft research outline",
            "Sidebar grouping review",
            "Snapshot selection guard",
            "Rune rail layout notes",
            "Local calendar conversion",
            "Archived workspace decisions",
            "Running",
            "Awaiting approval",
            "Empty",
            "Selected",
            "How are conversations grouped in the sidebar?",
            "Drafts appear first, followed by Today",
        ] {
            assert!(
                text.contains(expected),
                "sidebar scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        let a11y = rt.a11y_json();
        assert!(a11y.contains("Chat navigation"));
        assert!(a11y.contains("Project filter"));
        assert!(a11y.contains("Conversations"));
        assert!(a11y.contains("Selected conversation"));

        let selected_row = find_by_key(&rt, &thread_row_key("thread-today"));
        assert_eq!(
            selected_row.description.as_deref(),
            Some("Selected conversation")
        );
        assert!(
            selected_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Selected"),
            "selected row must expose non-color selected label: {:?}",
            selected_row.label
        );
        let running_row = find_by_key(&rt, &thread_row_key("thread-week"));
        assert!(
            running_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Running"),
            "running row must expose running label: {:?}",
            running_row.label
        );
        assert!(
            !running_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Empty"),
            "running row is not a draft: {:?}",
            running_row.label
        );
        let awaiting_row = find_by_key(&rt, &thread_row_key("thread-yesterday"));
        assert!(
            awaiting_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Awaiting approval"),
            "awaiting row must expose awaiting approval label: {:?}",
            awaiting_row.label
        );
        let draft_row = find_by_key(&rt, &thread_row_key("thread-draft"));
        assert!(
            draft_row
                .label
                .as_deref()
                .unwrap_or_default()
                .contains("Empty"),
            "draft row must expose empty label: {:?}",
            draft_row.label
        );
        assert_eq!(
            find_by_key(&rt, "snapshot-title").text.as_deref(),
            Some("Sidebar grouping review")
        );
        let order = [
            "Drafts",
            "Today",
            "Yesterday",
            "Previous 7 days",
            "Previous 30 days",
            "Older",
        ];
        let group_elements: Vec<String> = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .filter(|key| key.starts_with("sidebar-group-") && key != "sidebar-group-label")
            .collect();
        assert_eq!(
            group_elements,
            vec![
                "sidebar-group-drafts",
                "sidebar-group-today",
                "sidebar-group-yesterday",
                "sidebar-group-week",
                "sidebar-group-month",
                "sidebar-group-older",
            ],
            "all expected groups rendered in order: {order:?}"
        );
    }
}

#[test]
fn sidebar_scene_is_deterministic_across_runs() {
    let run_once = || {
        let mut rt = app()
            .with_state(workspace_scene_state())
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        (rt.a11y_json(), rt.accessibility_json())
    };
    let (a11y_a, acc_a) = run_once();
    let (a11y_b, acc_b) = run_once();
    assert_eq!(
        a11y_a, a11y_b,
        "sidebar scene a11y tree must be deterministic"
    );
    assert_eq!(
        acc_a, acc_b,
        "sidebar scene accessibility JSON must be deterministic"
    );
}
