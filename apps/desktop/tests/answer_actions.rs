use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, AgentMessageReplaceEvent, ItemDisplayRole, ItemEnvelope,
    ItemStartedEvent, TokenUsage, TurnCompletedEvent, TurnCompletionStatus, TurnEnvelope,
    TurnError, TurnEvent, TurnFollowupsEvent, TurnItemKind, TurnStartedEvent,
};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::protocol::route::{
    AnswerShape, EffortTier, MemoryDepth, RouteDecision, TaskType,
};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, PendingSubmission, SceneMode, app,
    app_spec,
};
use anvil_desktop::scenes;
use anvil_desktop::turn::TurnState;
use anvil_desktop::views::answer::{
    action_row_key, action_status_key, answer_copy_key, escalation_key, followup_key,
    followups_group_key, model_key, retry_key, usage_key,
};
use anvil_desktop::views::markdown::scoped_item_key;
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const ESCALATED_FROM: &str = "opencode-go/glm-5";
const ESCALATED_TO: &str = "github-copilot/gpt-5.1";

fn lock_answer_test() -> MutexGuard<'static, ()> {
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
            reason: "answer action tests must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "answer action tests must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "answer action tests must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "answer action tests must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "answer action tests must not perform network calls",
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

fn saved_turn(
    thread_id: &str,
    turn_id: &str,
    prompt: &str,
    answer: &str,
    status: TurnStatus,
) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: (status != TurnStatus::Running)
            .then(|| "2026-12-16T10:00:05.000Z".to_owned()),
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
    turn: TurnRecord,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let snapshot = snapshot_for(thread_id, "Saved answer action test", vec![turn]);
    base_state(thread_id, snapshot, dark)
}

fn empty_thread_state(
    thread_id: &str,
    dark: bool,
) -> (AppState, Arc<FakeClock>, Arc<CountingTransport>) {
    let snapshot = ThreadSnapshot {
        thread: thread_summary(thread_id, "Live answer action test", None),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    base_state(thread_id, snapshot, dark)
}

fn route() -> RouteDecision {
    RouteDecision {
        task_type: TaskType::DeepResearch,
        effort: EffortTier::Deep,
        answer_shape: AnswerShape::StructuredGuide,
        needs_web_search: false,
        search_queries: Vec::new(),
        needs_code_sandbox: false,
        memory_depth: MemoryDepth::FullCurated,
        candidate_skill_names: Vec::new(),
        should_clarify: false,
    }
}

fn ev_turn_started(
    thread_id: &str,
    turn_id: &str,
    resolved_model: Option<&str>,
    escalated_from: Option<&str>,
) -> TurnEvent {
    TurnEvent::TurnStarted(TurnStartedEvent {
        envelope: TurnEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
        },
        client_message_id: format!("msg-{turn_id}"),
        resolved_model_id: resolved_model.map(str::to_owned),
        escalated_from_model_id: escalated_from.map(str::to_owned),
        route: route(),
    })
}

fn ev_item_started(thread_id: &str, turn_id: &str, item_id: &str) -> TurnEvent {
    TurnEvent::ItemStarted(ItemStartedEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        },
        role: ItemDisplayRole::Bubble,
        item_kind: TurnItemKind::AgentMessage,
    })
}

fn ev_delta(thread_id: &str, turn_id: &str, item_id: &str, delta: &str) -> TurnEvent {
    TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        },
        delta: delta.to_owned(),
    })
}

fn ev_replace(thread_id: &str, turn_id: &str, item_id: &str, text: &str) -> TurnEvent {
    TurnEvent::AgentMessageReplace(AgentMessageReplaceEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            item_id: item_id.to_owned(),
        },
        text: text.to_owned(),
    })
}

fn ev_followups(thread_id: &str, turn_id: &str, suggestions: &[&str]) -> TurnEvent {
    TurnEvent::TurnFollowups(TurnFollowupsEvent {
        envelope: TurnEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
        },
        suggestions: suggestions
            .iter()
            .map(|value| (*value).to_owned())
            .collect(),
    })
}

fn ev_completed(
    thread_id: &str,
    turn_id: &str,
    status: TurnCompletionStatus,
    usage: Option<TokenUsage>,
    error: Option<TurnError>,
) -> TurnEvent {
    TurnEvent::TurnCompleted(TurnCompletedEvent {
        envelope: TurnEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
        },
        status,
        usage,
        error,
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
    haystack.match_indices(needle).count()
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
                self.settle();
                return;
            }
        }
        panic!("live turn did not reach final status");
    }

    fn focus_in(&mut self, scope: &str, key: &str) {
        let scope = scope.to_owned();
        let key = key.to_owned();
        self.rt
            .update(move |_state, tx| tx.focus_in(scope, key, true));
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
        self.settle();
    }
}

#[test]
fn absent_usage_and_model_optional_data_stay_hidden_without_placeholders() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-absent-saved";
    let turn = "turn-answer-absent-saved";
    let mut record = saved_turn(
        thread,
        turn,
        "Recorded model prompt",
        "Recorded model answer without usage data.",
        TurnStatus::Completed,
    );
    record.model_id = "recorded-only-model".to_owned();
    record.usage = None;
    let (state, clock, transport) = saved_state(thread, record, false);
    let rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "saved answer without usage");

    assert_eq!(
        find_by_key(&rt.rt, &model_key(thread, turn))
            .text
            .as_deref(),
        Some("Model: recorded-only-model")
    );
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Completed")
    );
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    assert!(!has_key(&rt.rt, &usage_key(thread, turn)));
    assert!(!has_key(&rt.rt, &escalation_key(thread, turn)));
    assert!(!has_key(&rt.rt, &followups_group_key(thread, turn)));
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    let text = all_text(&rt.rt);
    assert!(!text.contains("Tokens:"), "{text}");
    assert!(!text.contains("0 in"), "{text}");
    assert!(!text.contains("reasoning"), "{text}");
    assert!(!text.contains("Escalated from"), "{text}");
    assert!(!text.contains("Follow-up suggestions"), "{text}");

    // Live completed turn with no model and no usage: no placeholders or fake zero details.
    let thread_live = "thread-answer-absent-live";
    let turn_live = "turn-answer-absent-live";
    let (state, clock, transport) = empty_thread_state(thread_live, false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt.update(move |state, _| {
        state
            .completed_refresh_turns
            .insert(thread_live.to_owned(), turn_live.to_owned());
    });
    assert!(rt.feed(
        thread_live,
        ev_turn_started(thread_live, turn_live, None, None)
    ));
    assert!(rt.feed(
        thread_live,
        ev_item_started(thread_live, turn_live, "itm-absent-live")
    ));
    assert!(rt.feed(
        thread_live,
        ev_delta(
            thread_live,
            turn_live,
            "itm-absent-live",
            "Live answer without recorded model or usage."
        )
    ));
    assert!(rt.feed(
        thread_live,
        ev_completed(
            thread_live,
            turn_live,
            TurnCompletionStatus::Completed,
            None,
            None
        )
    ));
    rt.pump_until_final(thread_live);
    assert_eq!(transport.total_calls(), 0);
    viewport_has_no_overflow(&rt.rt, "live answer without model or usage");
    assert!(rt.rt.state.turn_state.turn(thread_live).is_some());
    assert!(!has_key(&rt.rt, &model_key(thread_live, turn_live)));
    assert!(!has_key(&rt.rt, &usage_key(thread_live, turn_live)));
    assert!(!has_key(&rt.rt, &escalation_key(thread_live, turn_live)));
    assert!(!has_key(
        &rt.rt,
        &followups_group_key(thread_live, turn_live)
    ));
    assert!(!has_key(&rt.rt, &retry_key(thread_live, turn_live)));
    assert!(has_key(&rt.rt, &answer_copy_key(thread_live, turn_live)));
    let text = all_text(&rt.rt);
    assert!(!text.contains("Model:"), "{text}");
    assert!(!text.contains("Tokens:"), "{text}");
    assert!(!text.contains("0 in"), "{text}");
    assert!(!text.contains("Escalated from"), "{text}");
    assert_eq!(
        occurrences(&text, "Live answer without recorded model or usage."),
        1,
        "{text}"
    );
    assert!(rt.rt.duplicate_keys().is_empty());

    // Live turn without a resolved model falls back to the requested model id.
    let thread_fallback = "thread-answer-requested-model";
    let turn_fallback = "turn-answer-requested-model";
    let (mut state, clock, transport) = empty_thread_state(thread_fallback, false);
    state
        .turn_state
        .accept_turn(thread_fallback, "Requested model prompt", MODEL_ID);
    state
        .completed_refresh_turns
        .insert(thread_fallback.to_owned(), turn_fallback.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(rt.feed(
        thread_fallback,
        ev_turn_started(thread_fallback, turn_fallback, None, None)
    ));
    assert!(rt.feed(
        thread_fallback,
        ev_item_started(thread_fallback, turn_fallback, "itm-fallback-model")
    ));
    assert!(rt.feed(
        thread_fallback,
        ev_delta(
            thread_fallback,
            turn_fallback,
            "itm-fallback-model",
            "Requested model fallback answer."
        )
    ));
    assert!(rt.feed(
        thread_fallback,
        ev_completed(
            thread_fallback,
            turn_fallback,
            TurnCompletionStatus::Completed,
            None,
            None
        )
    ));
    rt.pump_until_final(thread_fallback);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, &model_key(thread_fallback, turn_fallback))
            .text
            .as_deref(),
        Some(format!("Model: {MODEL_ID}").as_str())
    );
    assert!(!has_key(&rt.rt, &usage_key(thread_fallback, turn_fallback)));
    assert!(!has_key(
        &rt.rt,
        &escalation_key(thread_fallback, turn_fallback)
    ));
    let text = all_text(&rt.rt);
    assert!(!text.contains("Tokens:"), "{text}");
    assert!(!text.contains("0 in"), "{text}");
    assert_eq!(
        occurrences(&text, "Requested model fallback answer."),
        1,
        "{text}"
    );
}

#[test]
fn recorded_escalation_shows_on_live_and_stays_hidden_on_saved_reload() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-escalation";
    let turn = "turn-answer-escalation";
    let (mut state, clock, transport) = empty_thread_state(thread, false);
    state
        .turn_state
        .accept_turn(thread, "Escalation prompt", MODEL_ID);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    assert!(rt.feed(
        thread,
        ev_turn_started(thread, turn, Some(ESCALATED_TO), Some(ESCALATED_FROM))
    ));
    assert!(rt.feed(thread, ev_item_started(thread, turn, "itm-escalation")));
    assert!(rt.feed(
        thread,
        ev_delta(thread, turn, "itm-escalation", "Escalated partial answer")
    ));
    rt.pump_until_item(thread, "itm-escalation", "Escalated partial answer");
    assert_eq!(
        find_by_key(&rt.rt, &model_key(thread, turn))
            .text
            .as_deref(),
        Some(format!("Model: {ESCALATED_TO}").as_str())
    );
    assert_eq!(
        find_by_key(&rt.rt, &escalation_key(thread, turn))
            .text
            .as_deref(),
        Some(format!("Escalated from {ESCALATED_FROM}").as_str())
    );
    assert!(has_key(&rt.rt, &action_status_key(thread, turn)));
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Responding")
    );
    assert!(
        !has_key(&rt.rt, &answer_copy_key(thread, turn)),
        "copy must be hidden while the live turn is still streaming"
    );
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    assert!(!has_key(&rt.rt, &usage_key(thread, turn)));
    viewport_has_no_overflow(&rt.rt, "live escalation streaming");

    assert!(rt.feed(
        thread,
        ev_completed(thread, turn, TurnCompletionStatus::Completed, None, None)
    ));
    rt.pump_until_final(thread);
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    assert_eq!(
        find_by_key(&rt.rt, &escalation_key(thread, turn))
            .text
            .as_deref(),
        Some(format!("Escalated from {ESCALATED_FROM}").as_str())
    );
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Completed")
    );
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));

    // Saved TurnRecord reload has no escalation field: hide it and keep only recorded model.
    let mut saved = saved_turn(
        thread,
        turn,
        "Escalation prompt",
        "Escalated partial answer",
        TurnStatus::Completed,
    );
    saved.model_id = ESCALATED_TO.to_owned();
    let (state, clock, transport) = saved_state(thread, saved, false);
    let rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, &model_key(thread, turn))
            .text
            .as_deref(),
        Some(format!("Model: {ESCALATED_TO}").as_str())
    );
    assert!(!has_key(&rt.rt, &escalation_key(thread, turn)));
    let text = all_text(&rt.rt);
    assert!(!text.contains("Escalated from"), "{text}");
    assert!(!text.contains(ESCALATED_FROM), "{text}");
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Completed")
    );
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    assert_eq!(key_count(&rt.rt, &action_row_key(thread, turn)), 1);
    assert_eq!(occurrences(&text, "Escalated partial answer"), 1, "{text}");
    viewport_has_no_overflow(&rt.rt, "saved answer after escalation reload");
    assert!(rt.rt.duplicate_keys().is_empty());
}

#[test]
fn interrupted_and_failed_turns_show_state_error_and_retry_once() {
    let _guard = lock_answer_test();

    // Saved interrupted turn with a partial answer and an unsent composer draft kept intact.
    let thread = "thread-answer-interrupted";
    let turn = "turn-answer-interrupted";
    let interrupted = saved_turn(
        thread,
        turn,
        "Interrupted prompt",
        "Partial interrupted answer",
        TurnStatus::Interrupted,
    );
    let (state, clock, transport) = saved_state(thread, interrupted, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Interrupted")
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Turn interrupted"), "{text}");
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    let retry = find_by_key(&rt.rt, &retry_key(thread, turn));
    assert_eq!(retry.role, "button");
    assert_eq!(retry.label.as_deref(), Some("Try again"));
    assert!(
        retry.description.as_deref().is_some_and(
            |description| description.contains("Retry") && description.contains("prompt")
        ),
        "{retry:?}"
    );
    assert!(retry.focusable);
    rt.rt
        .update(|state, _| state.set_draft_text("Keep this unsent draft"));
    let before = rt.rt.state.next_submit_id;
    rt.click_key(&retry_key(thread, turn));
    assert_eq!(rt.rt.state.next_submit_id, before + 1);
    let intent = rt
        .rt
        .state
        .last_submit_intent
        .clone()
        .expect("retry submit intent");
    assert_eq!(intent.prompt, "Interrupted prompt");
    assert_eq!(intent.thread_id.as_deref(), Some(thread));
    assert_eq!(rt.rt.state.draft.text, "Keep this unsent draft");
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    assert!(!rt.rt.state.retry_turn_prompt(thread, "Interrupted prompt"));
    assert_eq!(rt.rt.state.next_submit_id, before + 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert_eq!(
        occurrences(&all_text(&rt.rt), "Partial interrupted answer"),
        1
    );
    viewport_has_no_overflow(&rt.rt, "saved interrupted turn retry");

    // Saved failed turn preserves visible error text and retry emits one action on Enter.
    let thread = "thread-answer-failed";
    let turn = "turn-answer-failed";
    let mut failed = saved_turn(
        thread,
        turn,
        "Failed prompt",
        "Partial failed answer",
        TurnStatus::Failed,
    );
    failed.error = Some(TurnError {
        code: "provider_error".to_owned(),
        message: "Provider failed mid-answer".to_owned(),
        retryable: true,
    });
    let (state, clock, transport) = saved_state(thread, failed, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Failed")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("timeline-turn-error-{turn}"))
            .text
            .as_deref(),
        Some("Error (provider_error): Provider failed mid-answer")
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Failed"), "{text}");
    assert!(text.contains("Error (provider_error): Provider failed mid-answer"));
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    assert!(has_key(&rt.rt, &retry_key(thread, turn)));
    rt.focus_in(&action_row_key(thread, turn), &retry_key(thread, turn));
    rt.press(Key::Enter);
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some("Failed prompt")
    );
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    assert!(!rt.rt.state.retry_turn_prompt(thread, "Failed prompt"));
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(occurrences(&all_text(&rt.rt), "Partial failed answer"), 1);
    viewport_has_no_overflow(&rt.rt, "saved failed turn retry");

    // Live failed turn preserves error and answer, and Space retries once.
    let thread = "thread-answer-live-failed";
    let turn = "turn-answer-live-failed";
    let (mut state, clock, transport) = empty_thread_state(thread, false);
    state
        .turn_state
        .accept_turn(thread, "Live failed prompt", MODEL_ID);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(rt.feed(thread, ev_turn_started(thread, turn, Some(MODEL_ID), None)));
    assert!(rt.feed(thread, ev_item_started(thread, turn, "itm-live-failed")));
    assert!(rt.feed(
        thread,
        ev_delta(
            thread,
            turn,
            "itm-live-failed",
            "Live partial failure answer"
        )
    ));
    assert!(rt.feed(
        thread,
        ev_completed(
            thread,
            turn,
            TurnCompletionStatus::Failed,
            None,
            Some(TurnError {
                code: "stream_error".to_owned(),
                message: "Live stream failed".to_owned(),
                retryable: true,
            })
        )
    ));
    rt.pump_until_final(thread);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Failed")
    );
    assert_eq!(
        find_by_key(&rt.rt, &format!("timeline-turn-error-{turn}"))
            .text
            .as_deref(),
        Some("Error (stream_error): Live stream failed")
    );
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    assert!(has_key(&rt.rt, &retry_key(thread, turn)));
    rt.focus_in(&action_row_key(thread, turn), &retry_key(thread, turn));
    rt.press(Key::Text(" ".into()));
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some("Live failed prompt")
    );
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    assert!(!rt.rt.state.retry_turn_prompt(thread, "Live failed prompt"));
    assert_eq!(rt.rt.state.next_submit_id, 1);
    let text = all_text(&rt.rt);
    assert_eq!(
        occurrences(&text, "Live partial failure answer"),
        1,
        "{text}"
    );
    viewport_has_no_overflow(&rt.rt, "live failed turn retry");
}

#[test]
fn retry_never_bypasses_streaming_pending_or_reconcile_guards() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-guards";
    let turn = "turn-answer-guards";
    let mut failed = saved_turn(
        thread,
        turn,
        "Guarded retry prompt",
        "Partial guarded answer",
        TurnStatus::Failed,
    );
    failed.error = Some(TurnError {
        code: "provider_error".to_owned(),
        message: "Guarded failure".to_owned(),
        retryable: true,
    });
    let (mut state, clock, transport) = saved_state(thread, failed, false);
    let scope = state.draft_key();
    state.reconcile_blocked_scopes.insert(scope);
    state.reconcile_kinds.insert(
        state.draft_key(),
        anvil_desktop::app::ReconcileKind::ThreadSnapshot(thread.to_owned()),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(
        find_by_key(&rt.rt, &action_status_key(thread, turn))
            .text
            .as_deref(),
        Some("Failed")
    );
    assert!(
        !has_key(&rt.rt, &retry_key(thread, turn)),
        "retry intent is hidden while server reconciliation blocks the scope"
    );
    assert!(
        !rt.rt
            .state
            .retry_turn_prompt(thread, "Guarded retry prompt")
    );
    assert_eq!(rt.rt.state.next_submit_id, 0);
    assert!(rt.rt.state.last_submit_intent.is_none());

    // An active pending turn in the same conversation blocks retry.
    rt.rt.update(|state, _| {
        state.reconcile_blocked_scopes.clear();
        state.reconcile_kinds.clear();
        state
            .turn_state
            .accept_turn(thread, "New active turn", MODEL_ID);
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    assert!(
        !rt.rt
            .state
            .retry_turn_prompt(thread, "Guarded retry prompt")
    );
    assert_eq!(rt.rt.state.next_submit_id, 0);
    assert!(rt.rt.state.last_submit_intent.is_none());

    // A pending submission in the selected scope blocks retry.
    rt.rt.update(|state, _| {
        state.turn_state.cancel_pending(thread);
        let key = state.draft_key();
        state.pending_submissions.insert(
            99,
            PendingSubmission {
                submit_id: 99,
                draft_key: key,
                prompt: "Pending prompt".to_owned(),
            },
        );
    });
    rt.settle();
    assert!(!has_key(&rt.rt, &retry_key(thread, turn)));
    assert!(
        !rt.rt
            .state
            .retry_turn_prompt(thread, "Guarded retry prompt")
    );
    assert_eq!(rt.rt.state.next_submit_id, 0);
    assert!(rt.rt.state.last_submit_intent.is_none());
}

#[test]
fn copy_after_correction_copies_corrected_raw_text_once_and_survives_reload() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-copy";
    let turn = "turn-answer-copy";
    let item = "itm-answer-copy";
    let (mut state, clock, transport) = empty_thread_state(thread, false);
    state
        .turn_state
        .accept_turn(thread, "Copy correction prompt", MODEL_ID);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    assert!(rt.feed(thread, ev_turn_started(thread, turn, Some(MODEL_ID), None)));
    assert!(rt.feed(thread, ev_item_started(thread, turn, item)));
    assert!(rt.feed(
        thread,
        ev_delta(
            thread,
            turn,
            item,
            "Provisional answer that must be replaced."
        )
    ));
    rt.pump_until_item(thread, item, "Provisional answer that must be replaced.");
    assert!(
        !has_key(&rt.rt, &answer_copy_key(thread, turn)),
        "copy must be hidden while streaming provisional prose"
    );

    let corrected = "Corrected **answer** with [docs](https://anvil.example.com/docs).";
    assert!(rt.feed(thread, ev_replace(thread, turn, item, corrected)));
    rt.pump_until_item(thread, item, corrected);
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn(thread)
            .and_then(|live| live.item(item))
            .map(|live_item| live_item.text.as_str()),
        Some(corrected),
        "replacement must update stored live answer text"
    );
    assert!(!has_key(&rt.rt, &answer_copy_key(thread, turn)));

    assert!(rt.feed(
        thread,
        ev_completed(thread, turn, TurnCompletionStatus::Completed, None, None)
    ));
    rt.pump_until_final(thread);
    assert_eq!(transport.total_calls(), 0);
    let copy_key = answer_copy_key(thread, turn);
    assert!(has_key(&rt.rt, &copy_key));
    let text = all_text(&rt.rt);
    assert!(text.contains("Corrected"), "{text}");
    assert!(!text.contains("Provisional answer"), "{text}");
    assert_eq!(occurrences(&text, "Corrected"), 1, "{text}");

    rt.click_key(&copy_key);
    let copied = rt.rt.take_copy_request().expect("answer copy request");
    assert_eq!(
        &*copied, corrected,
        "copy must write the exact corrected raw Markdown once"
    );
    assert!(
        rt.rt.take_copy_request().is_none(),
        "one activation must produce exactly one clipboard write"
    );
    assert_eq!(
        rt.rt
            .state
            .turn_state
            .turn(thread)
            .and_then(|live| live.item(item))
            .map(|live_item| live_item.text.as_str()),
        Some(corrected),
        "copying must not mutate stored live text"
    );
    assert!(all_text(&rt.rt).contains("Copied"));
    rt.time += 2.1;
    rt.clock.set(rt.time);
    rt.frame();
    rt.settle();
    assert!(all_text(&rt.rt).contains("Copy answer"));

    // Saved reload of the same turn keeps one answer and one action row with the corrected text.
    let saved = saved_turn(
        thread,
        turn,
        "Copy correction prompt",
        corrected,
        TurnStatus::Completed,
    );
    let snapshot = snapshot_for(thread, "Copy reload test", vec![saved]);
    rt.rt.update(move |state, _| {
        state.selected_snapshot = Some(snapshot);
        state.snapshot_status = LoadState::Ready;
        state.turn_state.remove_turn(thread);
        state.completed_refresh_turns.clear();
    });
    rt.settle();
    assert_eq!(transport.total_calls(), 0);
    assert_eq!(key_count(&rt.rt, &action_row_key(thread, turn)), 1);
    assert_eq!(key_count(&rt.rt, &copy_key), 1);
    let saved_item_key = scoped_item_key(
        DEFAULT_SERVER_URL,
        thread,
        turn,
        &format!("item-{turn}-answer"),
    );
    assert!(has_key(&rt.rt, &saved_item_key));
    let text = all_text(&rt.rt);
    assert_eq!(occurrences(&text, "Corrected"), 1, "{text}");
    assert!(!text.contains("Provisional answer"), "{text}");

    rt.click_key(&copy_key);
    let copied_reload = rt.rt.take_copy_request().expect("reload copy request");
    assert_eq!(&*copied_reload, corrected);
    assert!(
        rt.rt.take_copy_request().is_none(),
        "reload copy must also write once per activation"
    );
    assert_eq!(
        rt.rt
            .state
            .selected_snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.turns.first())
            .and_then(|turn| turn.items.last())
            .map(|item| item.content.text.as_str()),
        Some(corrected),
        "reload copy must not mutate the persisted answer text"
    );
    assert!(rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&rt.rt, "answer copy after reload");
}

#[test]
fn followups_visible_when_present_send_through_composer_and_hide_when_absent() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-followups";
    let turn = "turn-answer-followups";
    let suggestions = ["Explain the second step", "Draft a short summary"];
    let (mut state, clock, transport) = empty_thread_state(thread, false);
    state
        .turn_state
        .accept_turn(thread, "Follow-up prompt", MODEL_ID);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);

    assert!(rt.feed(thread, ev_turn_started(thread, turn, Some(MODEL_ID), None)));
    assert!(rt.feed(thread, ev_item_started(thread, turn, "itm-followups")));
    assert!(rt.feed(
        thread,
        ev_delta(
            thread,
            turn,
            "itm-followups",
            "Answer before follow-up choices."
        )
    ));
    rt.pump_until_item(thread, "itm-followups", "Answer before follow-up choices.");
    assert!(!has_key(&rt.rt, &followups_group_key(thread, turn)));
    assert_eq!(
        rt.rt
            .elements()
            .iter()
            .filter(|element| element.text.as_deref() == Some("Follow-up suggestions"))
            .count(),
        0
    );

    assert!(rt.feed(thread, ev_followups(thread, turn, &suggestions)));
    rt.settle();
    let group_key = followups_group_key(thread, turn);
    assert!(has_key(&rt.rt, &group_key));
    assert_eq!(find_by_key(&rt.rt, &group_key).role, "group");
    for (index, suggestion) in suggestions.iter().enumerate() {
        let button = find_by_key(&rt.rt, &followup_key(thread, turn, index));
        assert_eq!(button.role, "button");
        assert_eq!(button.label.as_deref(), Some(*suggestion));
        assert!(button.focusable);
        assert!(
            button
                .description
                .as_deref()
                .is_some_and(|description| description.contains("composer")),
            "{button:?}"
        );
    }
    assert!(!has_key(&rt.rt, &answer_copy_key(thread, turn)));

    assert!(rt.feed(
        thread,
        ev_completed(thread, turn, TurnCompletionStatus::Completed, None, None)
    ));
    rt.pump_until_final(thread);
    assert_eq!(transport.total_calls(), 0);
    assert!(has_key(&rt.rt, &answer_copy_key(thread, turn)));
    assert!(has_key(&rt.rt, &group_key));

    rt.click_key(&followup_key(thread, turn, 0));
    assert_eq!(rt.rt.state.draft.text, suggestions[0]);
    assert_eq!(rt.rt.state.next_submit_id, 1);
    let intent = rt
        .rt
        .state
        .last_submit_intent
        .clone()
        .expect("follow-up submit intent");
    assert_eq!(intent.prompt, suggestions[0]);
    assert_eq!(intent.thread_id.as_deref(), Some(thread));
    assert!(rt.rt.state.last_steer_intent.is_none());
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    rt.rt
        .update(|state, _| state.set_draft_text("Keep this unsent draft"));
    rt.settle();
    assert!(!rt.rt.state.activate_followup(suggestions[1]));
    assert_eq!(
        rt.rt.state.draft.text, "Keep this unsent draft",
        "rejected follow-up must preserve the composer draft"
    );
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some(suggestions[0])
    );

    // Saved reload has no follow-up field: suggestions disappear and content is not duplicated.
    let saved = saved_turn(
        thread,
        turn,
        "Follow-up prompt",
        "Answer before follow-up choices.",
        TurnStatus::Completed,
    );
    let snapshot = snapshot_for(thread, "Follow-up reload test", vec![saved]);
    rt.rt.update(move |state, _| {
        state.selected_snapshot = Some(snapshot);
        state.snapshot_status = LoadState::Ready;
        state.turn_state.remove_turn(thread);
        state.completed_refresh_turns.clear();
    });
    rt.settle();
    assert_eq!(transport.total_calls(), 0);
    assert!(!has_key(&rt.rt, &followups_group_key(thread, turn)));
    assert!(!has_key(&rt.rt, &followup_key(thread, turn, 0)));
    assert!(!has_key(&rt.rt, &followup_key(thread, turn, 1)));
    assert_eq!(
        rt.rt
            .elements()
            .iter()
            .filter(|element| element.text.as_deref() == Some("Follow-up suggestions"))
            .count(),
        0
    );
    assert_eq!(key_count(&rt.rt, &action_row_key(thread, turn)), 1);
    assert_eq!(
        occurrences(&all_text(&rt.rt), "Answer before follow-up choices."),
        1
    );
    viewport_has_no_overflow(&rt.rt, "follow-ups hidden after reload");
    assert!(rt.rt.duplicate_keys().is_empty());
}

#[test]
fn followup_during_another_active_turn_steers_once_without_bypassing_guards() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-steer";
    let old_turn = "turn-answer-old";
    let new_turn = "turn-answer-new";
    let suggestion = "Ask a follow-up while another turn runs";
    let (mut state, clock, transport) = empty_thread_state(thread, false);

    let setup_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(setup_clock.clone());
    turns.accept_turn(thread, "Old prompt", MODEL_ID);
    let old_events = [
        ev_turn_started(thread, old_turn, Some(MODEL_ID), None),
        ev_item_started(thread, old_turn, "itm-answer-old"),
        ev_delta(thread, old_turn, "itm-answer-old", "Old answer."),
        ev_followups(thread, old_turn, &[suggestion]),
        ev_completed(
            thread,
            old_turn,
            TurnCompletionStatus::Completed,
            None,
            None,
        ),
    ];
    let mut seq = 0u64;
    for event in &old_events {
        seq += 1;
        assert!(turns.apply_event(thread, seq, event));
    }
    for _ in 0..256 {
        if turns.next_deadline().is_none() {
            break;
        }
        setup_clock.advance(1.0 / 60.0);
        turns.step();
    }
    assert!(
        turns
            .turn(thread)
            .is_some_and(|live| live.final_status_applied())
    );
    let old_live = turns.turn(thread).expect("old live turn").clone();

    turns.accept_turn(thread, "New active prompt", MODEL_ID);
    let new_events = [
        ev_turn_started(thread, new_turn, Some(MODEL_ID), None),
        ev_item_started(thread, new_turn, "itm-answer-new"),
        ev_delta(thread, new_turn, "itm-answer-new", "Streaming new answer."),
    ];
    for event in &new_events {
        seq += 1;
        assert!(turns.apply_event(thread, seq, event));
    }
    assert_eq!(
        turns.turn(thread).map(|live| live.turn_id.as_str()),
        Some(new_turn)
    );
    state.turn_state = turns;
    state
        .unreconciled_terminal_turns
        .insert(thread.to_owned(), vec![old_live]);
    state
        .completed_refresh_turns
        .insert(thread.to_owned(), new_turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    let old_followup = followup_key(thread, old_turn, 0);
    assert!(has_key(&rt.rt, &old_followup));
    assert!(has_key(&rt.rt, &followups_group_key(thread, old_turn)));
    assert!(!has_key(&rt.rt, &answer_copy_key(thread, new_turn)));

    rt.click_key(&old_followup);
    assert_eq!(rt.rt.state.draft.text, suggestion);
    assert_eq!(rt.rt.state.next_submit_id, 1);
    let steer = rt
        .rt
        .state
        .last_steer_intent
        .clone()
        .expect("follow-up must steer the active turn");
    assert_eq!(steer.prompt, suggestion);
    assert_eq!(steer.expected_turn_id, new_turn);
    assert_eq!(steer.thread_id, thread);
    assert!(
        rt.rt.state.last_submit_intent.is_none(),
        "an active turn must receive steering input, not a new turn"
    );
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    assert!(!rt.rt.state.activate_followup(suggestion));
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);

    // Reconcile-blocked scopes refuse the same follow-up without sending or duplicating it.
    rt.rt.update(|state, _| {
        state.pending_submissions.clear();
        state.last_steer_intent = None;
        state.set_draft_text("Keep this draft while blocked");
        state.reconcile_blocked_scopes.insert(state.draft_key());
    });
    rt.settle();
    rt.click_key(&old_followup);
    assert_eq!(
        rt.rt.state.draft.text, "Keep this draft while blocked",
        "blocked follow-up must preserve the composer draft"
    );
    assert!(rt.rt.state.last_steer_intent.is_none());
    assert!(rt.rt.state.last_submit_intent.is_none());
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 0);

    // A streaming/pending selected turn without a bound steer target also refuses without
    // clobbering the draft.
    rt.rt.update(|state, _| {
        state.reconcile_blocked_scopes.clear();
        state.turn_state.remove_turn(thread);
        state
            .turn_state
            .accept_turn(thread, "Pending before target", MODEL_ID);
        state.set_draft_text("Keep this draft during pending turn");
    });
    rt.settle();
    rt.click_key(&old_followup);
    assert_eq!(
        rt.rt.state.draft.text, "Keep this draft during pending turn",
        "non-steerable follow-up must preserve the composer draft"
    );
    assert!(rt.rt.state.last_steer_intent.is_none());
    assert!(rt.rt.state.last_submit_intent.is_none());
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(rt.rt.state.pending_submissions.len(), 0);
    assert!(rt.rt.duplicate_keys().is_empty());
    viewport_has_no_overflow(&rt.rt, "follow-up during active turn");
}

#[test]
fn action_row_keys_are_scoped_and_keyboard_activation_fires_once() {
    let _guard = lock_answer_test();
    let thread = "thread-answer-keys";
    let first_turn = "turn-answer-keys-1";
    let second_turn = "turn-answer-keys-2";
    let first_answer = "First answered turn for keyboard copy.";
    let second_answer = "Second interrupted turn for keyboard retry.";
    let first = saved_turn(
        thread,
        first_turn,
        "First prompt",
        first_answer,
        TurnStatus::Completed,
    );
    let second = saved_turn(
        thread,
        second_turn,
        "Second prompt",
        second_answer,
        TurnStatus::Interrupted,
    );
    let snapshot = snapshot_for(thread, "Action key test", vec![first, second]);
    let (state, clock, transport) = base_state(thread, snapshot, false);
    let mut rt = TestRuntime::new(state, clock, false);
    assert_eq!(transport.total_calls(), 0);

    let row_first = action_row_key(thread, first_turn);
    let row_second = action_row_key(thread, second_turn);
    assert_ne!(row_first, row_second);
    assert!(row_first.contains(thread));
    assert!(row_first.contains(first_turn));
    assert!(row_second.contains(second_turn));
    assert_eq!(key_count(&rt.rt, &row_first), 1);
    assert_eq!(key_count(&rt.rt, &row_second), 1);
    assert!(rt.rt.duplicate_keys().is_empty());
    assert!(!has_key(&rt.rt, &retry_key(thread, first_turn)));
    assert!(has_key(&rt.rt, &retry_key(thread, second_turn)));

    // Keyboard Enter activates answer copy exactly once on the first turn.
    let copy_first = answer_copy_key(thread, first_turn);
    rt.focus_in(&row_first, &copy_first);
    let focused = rt
        .rt
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .expect("focused copy control");
    assert_eq!(focused.key.as_deref(), Some(copy_first.as_str()));
    rt.press(Key::Enter);
    let copied = rt.rt.take_copy_request().expect("keyboard copy request");
    assert_eq!(&*copied, first_answer);
    assert!(rt.rt.take_copy_request().is_none());

    // Keyboard Space activates retry exactly once on the interrupted second turn.
    rt.focus_in(&row_second, &retry_key(thread, second_turn));
    let focused = rt
        .rt
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .expect("focused retry control");
    assert_eq!(
        focused.key.as_deref(),
        Some(retry_key(thread, second_turn).as_str())
    );
    rt.press(Key::Text(" ".into()));
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some("Second prompt")
    );
    assert!(!has_key(&rt.rt, &retry_key(thread, second_turn)));
    viewport_has_no_overflow(&rt.rt, "multi-turn action keys");

    // Keyboard Enter activates a follow-up suggestion once in a live completed answer.
    let live_thread = "thread-answer-keys-live";
    let live_turn = "turn-answer-keys-live";
    let suggestion = "Keyboard follow-up suggestion";
    let (mut state, clock, transport) = empty_thread_state(live_thread, false);
    state
        .turn_state
        .accept_turn(live_thread, "Keyboard follow-up prompt", MODEL_ID);
    state
        .completed_refresh_turns
        .insert(live_thread.to_owned(), live_turn.to_owned());
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(rt.feed(
        live_thread,
        ev_turn_started(live_thread, live_turn, Some(MODEL_ID), None)
    ));
    assert!(rt.feed(
        live_thread,
        ev_item_started(live_thread, live_turn, "itm-keys-live")
    ));
    assert!(rt.feed(
        live_thread,
        ev_delta(
            live_thread,
            live_turn,
            "itm-keys-live",
            "Keyboard follow-up answer."
        )
    ));
    assert!(rt.feed(
        live_thread,
        ev_followups(live_thread, live_turn, &[suggestion])
    ));
    assert!(rt.feed(
        live_thread,
        ev_completed(
            live_thread,
            live_turn,
            TurnCompletionStatus::Completed,
            None,
            None
        )
    ));
    rt.pump_until_final(live_thread);
    assert_eq!(transport.total_calls(), 0);
    let followup = followup_key(live_thread, live_turn, 0);
    rt.focus_in(&action_row_key(live_thread, live_turn), &followup);
    let focused = rt
        .rt
        .elements()
        .into_iter()
        .find(|element| element.focused)
        .expect("focused follow-up control");
    assert_eq!(focused.key.as_deref(), Some(followup.as_str()));
    rt.press(Key::Enter);
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some(suggestion)
    );
    rt.focus_in(&action_row_key(live_thread, live_turn), &followup);
    rt.press(Key::Enter);
    assert_eq!(
        rt.rt.state.next_submit_id, 1,
        "repeated activation while pending must not duplicate the follow-up"
    );
    assert_eq!(rt.rt.state.pending_submissions.len(), 1);
    viewport_has_no_overflow(&rt.rt, "keyboard follow-up activation");
    assert!(rt.rt.duplicate_keys().is_empty());
}

#[test]
fn answer_scene_is_registered_deterministic_isolated_and_renders_action_row() {
    let _guard = lock_answer_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "answer"),
        "answer scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "answer"),
        "answer scene must be registered in scenes::SCENES"
    );

    let make_state = |dark: bool| {
        let transport = Arc::new(CountingTransport::default());
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::answer(&mut state);
        assert!(
            Arc::ptr_eq(&math.0, &state.math.0),
            "answer scene preserves MathClient"
        );
        assert_eq!(state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 16, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-answer"));
        assert_eq!(state.snapshot_status, LoadState::Ready);
        assert_eq!(
            state.selected_model,
            Some(ModelSelection::Provider(MODEL_ID.to_owned()))
        );
        assert!(state.answer_copy_states.is_empty());
        assert_eq!(
            state
                .completed_refresh_turns
                .get("thread-answer")
                .map(String::as_str),
            Some("turn-answer-live")
        );
        let saved = state
            .selected_snapshot
            .as_ref()
            .expect("saved snapshot")
            .turns
            .iter()
            .find(|turn| turn.id == "turn-answer-saved")
            .expect("saved answer turn");
        assert_eq!(saved.status, TurnStatus::Completed);
        assert_eq!(saved.model_id, MODEL_ID);
        let usage = saved.usage.as_ref().expect("saved usage");
        assert_eq!(usage.input_tokens, 1280);
        assert_eq!(usage.output_tokens, 342);
        assert_eq!(usage.reasoning_tokens, Some(64));
        let live = state
            .turn_state
            .turn("thread-answer")
            .expect("live answer turn");
        assert_eq!(live.turn_id, "turn-answer-live");
        assert_eq!(live.status, TurnStatus::Interrupted);
        assert_eq!(live.resolved_model_id.as_deref(), Some(ESCALATED_TO));
        assert_eq!(
            live.escalated_from_model_id.as_deref(),
            Some(ESCALATED_FROM)
        );
        assert_eq!(
            live.followups,
            vec![
                "Show the remaining checklist items".to_owned(),
                "Summarize the open risks".to_owned()
            ]
        );
        assert_eq!(
            live.usage
                .as_ref()
                .map(|usage| (usage.input_tokens, usage.output_tokens)),
            Some((2048, 512))
        );
        assert_eq!(
            live.item("itm-answer-live").map(|item| item.text.as_str()),
            Some("The release checklist is partially complete")
        );
        state.dark = dark;
        (state, transport, clock)
    };

    let (baseline_state, baseline_transport, _) = make_state(false);
    let baseline = TestRuntime::new(baseline_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(baseline_transport.total_calls(), 0);
    let baseline_tree = baseline.rt.a11y_json();
    let (repeat_state, repeat_transport, _) = make_state(false);
    let repeat = TestRuntime::new(repeat_state, Arc::new(FakeClock::new(0.0)), false);
    assert_eq!(repeat_transport.total_calls(), 0);
    assert_eq!(
        repeat.rt.a11y_json(),
        baseline_tree,
        "answer scene must be deterministic across runs"
    );

    for dark in [false, true] {
        let (state, transport, clock) = make_state(dark);
        let mut rt = TestRuntime::new(state, clock, dark);
        assert_eq!(transport.total_calls(), 0);
        viewport_has_no_overflow(&rt.rt, &format!("answer scene dark={dark}"));
        assert!(rt.rt.duplicate_keys().is_empty());

        let saved_turn = "turn-answer-saved";
        let live_turn = "turn-answer-live";
        assert_eq!(
            find_by_key(&rt.rt, &model_key("thread-answer", saved_turn))
                .text
                .as_deref(),
            Some(format!("Model: {MODEL_ID}").as_str())
        );
        assert_eq!(
            find_by_key(&rt.rt, &usage_key("thread-answer", saved_turn))
                .text
                .as_deref(),
            Some("Tokens: 1,280 in · 342 out · 64 reasoning")
        );
        assert_eq!(
            find_by_key(&rt.rt, &action_status_key("thread-answer", saved_turn))
                .text
                .as_deref(),
            Some("Completed")
        );
        assert!(has_key(
            &rt.rt,
            &answer_copy_key("thread-answer", saved_turn)
        ));
        assert_eq!(
            find_by_key(&rt.rt, &model_key("thread-answer", live_turn))
                .text
                .as_deref(),
            Some(format!("Model: {ESCALATED_TO}").as_str())
        );
        assert_eq!(
            find_by_key(&rt.rt, &escalation_key("thread-answer", live_turn))
                .text
                .as_deref(),
            Some(format!("Escalated from {ESCALATED_FROM}").as_str())
        );
        assert_eq!(
            find_by_key(&rt.rt, &usage_key("thread-answer", live_turn))
                .text
                .as_deref(),
            Some("Tokens: 2,048 in · 512 out")
        );
        assert_eq!(
            find_by_key(&rt.rt, &action_status_key("thread-answer", live_turn))
                .text
                .as_deref(),
            Some("Interrupted")
        );
        assert!(has_key(
            &rt.rt,
            &answer_copy_key("thread-answer", live_turn)
        ));
        assert!(has_key(&rt.rt, &retry_key("thread-answer", live_turn)));
        assert!(has_key(
            &rt.rt,
            &followups_group_key("thread-answer", live_turn)
        ));
        assert_eq!(
            find_by_key(&rt.rt, &followup_key("thread-answer", live_turn, 0))
                .label
                .as_deref(),
            Some("Show the remaining checklist items")
        );
        assert_eq!(
            find_by_key(&rt.rt, &followup_key("thread-answer", live_turn, 1))
                .label
                .as_deref(),
            Some("Summarize the open risks")
        );

        let text = all_text(&rt.rt);
        for expected in [
            "Completed answer",
            "ready to copy from the action row.",
            "The release checklist is partially complete",
            "Model: opencode-go/deepseek-v4.1-flash",
            "Model: github-copilot/gpt-5.1",
            "Escalated from opencode-go/glm-5",
            "Tokens: 1,280 in · 342 out · 64 reasoning",
            "Tokens: 2,048 in · 512 out",
            "Completed",
            "Interrupted",
            "Turn interrupted",
            "Copy answer",
            "Try again",
            "Follow-up suggestions",
            "Show the remaining checklist items",
            "Summarize the open risks",
        ] {
            assert!(
                text.contains(expected),
                "answer scene dark={dark} missing {expected:?}:\n{text}"
            );
        }
        assert!(!text.contains("0 reasoning"), "{text}");
        assert_eq!(
            occurrences(&text, "The release checklist is partially complete"),
            1,
            "{text}"
        );
        assert_eq!(occurrences(&text, "Completed answer"), 1, "{text}");

        if dark {
            // Theme toggle returns to light without losing the action row.
            rt.click_visible_key("theme-toggle");
            assert!(!rt.rt.state.dark);
            let toggled = all_text(&rt.rt);
            assert!(toggled.contains("Escalated from opencode-go/glm-5"));
            assert!(toggled.contains("Follow-up suggestions"));
            viewport_has_no_overflow(&rt.rt, "answer scene after theme toggle");
        }
    }

    // Interaction in the headless scene: copy, retry and follow-up each fire once.
    let (state, transport, clock) = make_state(false);
    let mut rt = TestRuntime::new(state, clock, false);
    rt.click_key(&answer_copy_key("thread-answer", "turn-answer-saved"));
    let copied = rt.rt.take_copy_request().expect("scene copy request");
    assert_eq!(
        &*copied,
        "**Completed answer** ready to copy from the action row."
    );
    assert!(rt.rt.take_copy_request().is_none());
    rt.click_key(&answer_copy_key("thread-answer", "turn-answer-live"));
    let copied_live = rt.rt.take_copy_request().expect("scene live copy request");
    assert_eq!(&*copied_live, "The release checklist is partially complete");
    rt.click_key(&retry_key("thread-answer", "turn-answer-live"));
    assert_eq!(rt.rt.state.next_submit_id, 1);
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some("Review the remaining release risks.")
    );
    assert_eq!(transport.total_calls(), 0);
}
