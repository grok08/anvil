use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use anvil_client::protocol::api::{
    ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnError, TurnItemKind};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, TimelineScrollState,
};
use anvil_desktop::views::answer::action_row_key;
use anvil_desktop::views::composer::{
    COMPOSER_INPUT_KEY, COMPOSER_REGION_KEY, STARTER_PROMPTS, starter_prompt_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::{resolve_active_path, scroll_key_for_scope};
use anvil_desktop::worker::{FakeClock, RuntimeState, Transport};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Runtime};

fn thread(
    id: &str,
    title: &str,
    updated_at: &str,
    active_leaf_turn_id: Option<&str>,
) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: updated_at.to_owned(),
        updated_at: updated_at.to_owned(),
    }
}

fn item(id: &str, turn_id: &str, seq: u32, kind: TurnItemKind, text: &str) -> TurnItemRecord {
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

fn turn(id: &str, thread_id: &str, parent: Option<&str>, user: &str, answer: &str) -> TurnRecord {
    TurnRecord {
        id: id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: parent.map(str::to_owned),
        client_message_id: format!("client-{id}"),
        user_text: user.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "local-model".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:05.000Z".to_owned()),
        items: vec![
            item(
                &format!("item-{id}-user"),
                id,
                1,
                TurnItemKind::UserMessage,
                user,
            ),
            item(
                &format!("item-{id}-answer"),
                id,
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

fn long_snapshot(thread_id: &str, title: &str, count: usize) -> ThreadSnapshot {
    let summary = thread(
        thread_id,
        title,
        "2026-12-16T10:00:00.000Z",
        Some(&format!("turn-{thread_id}-{count}")),
    );
    let mut turns = Vec::with_capacity(count);
    let mut active_path_turn_ids = Vec::with_capacity(count);
    for index in 1..=count {
        let id = format!("turn-{thread_id}-{index}");
        let parent = (index > 1).then(|| format!("turn-{thread_id}-{}", index - 1));
        turns.push(turn(
            &id,
            thread_id,
            parent.as_deref(),
            &format!("Question {index} for {thread_id}"),
            &format!(
                "Answer {index} for {thread_id}. This paragraph is long enough to wrap across \
                 multiple lines so the conversation grows taller than the viewport."
            ),
        ));
        active_path_turn_ids.push(id);
    }
    ThreadSnapshot {
        thread: summary,
        turns,
        active_path_turn_ids,
    }
}

fn base_state(selected_thread_id: Option<&str>, snapshot: Option<ThreadSnapshot>) -> AppState {
    let mut state = AppState::default();
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.startup_suppressed = true;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(Vec::new());
    state.threads_status = LoadState::Ready;
    state.selected_thread_id = selected_thread_id.map(str::to_owned);
    state.selected_snapshot = snapshot;
    state.snapshot_status = if state.selected_snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state
}

fn render(state: AppState, size: (f32, f32), dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .wheel_glide(false)
        .with_state(state)
        .headless_runtime(size, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

fn render_with_on_ready(state: AppState, size: (f32, f32), dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(size, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn has_key(rt: &Runtime<AppState>, key: &str) -> bool {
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

fn click_key(rt: &mut Runtime<AppState>, key: &str) {
    let element = find_by_key(rt, key);
    assert!(
        element.rect[2] > 0.0 && element.rect[3] > 0.0,
        "{key} must have a clickable rect, got {:?}",
        element.rect
    );
    let x = element.rect[0] + element.rect[2] * 0.5;
    let y = element.rect[1] + element.rect[3] * 0.5;
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn wheel_timeline(rt: &mut Runtime<AppState>, scroll_key: &str, dy: f32) {
    let scroller = find_by_key(rt, scroll_key);
    let x = scroller.rect[0] + scroller.rect[2] * 0.5;
    let y = scroller.rect[1] + scroller.rect[3] * 0.5;
    rt.wheel(x, y, dy);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn settle_frames(rt: &mut Runtime<AppState>, frames: usize) {
    for _ in 0..frames {
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn scroll_state(rt: &Runtime<AppState>, scope: &str) -> TimelineScrollState {
    rt.state.timeline_scroll.get(scope)
}

fn append_turn(rt: &mut Runtime<AppState>, thread_id: &str, id: &str, user: &str, answer: &str) {
    let new_turn = turn(id, thread_id, None, user, answer);
    rt.update(move |state, _tx| {
        let snapshot = state
            .selected_snapshot
            .as_mut()
            .expect("selected snapshot must be present");
        snapshot.turns.push(new_turn);
        snapshot.active_path_turn_ids.push(id.to_owned());
    });
    settle_frames(rt, 3);
}

#[test]
fn empty_conversation_starter_prompt_populates_draft_and_focuses_composer() {
    let mut state = base_state(None, None);
    state.threads = Some(vec![thread(
        "thread-draft",
        "Draft research outline",
        "2026-12-16T09:00:00.000Z",
        None,
    )]);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    let text = all_text(&rt);
    assert!(text.contains("What are you working on?"), "{text}");
    assert!(text.contains("Local new chat"), "{text}");
    assert!(has_key(&rt, &starter_prompt_key(0)));
    assert!(has_key(&rt, COMPOSER_INPUT_KEY));
    assert!(has_key(&rt, COMPOSER_REGION_KEY));
    assert!(rt.a11y_json().contains("Message composer"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    click_key(&mut rt, &starter_prompt_key(0));
    assert_eq!(rt.state.draft.text, STARTER_PROMPTS[0].prompt);
    let composer = rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox");
    assert!(
        composer.focused,
        "starter prompt must request composer focus through tx.focus"
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    // A loaded snapshot with zero resolved turns also shows the empty conversation starters.
    let empty_snapshot = ThreadSnapshot {
        thread: thread(
            "thread-empty",
            "Empty loaded conversation",
            "2026-12-16T10:00:00.000Z",
            None,
        ),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let rt_empty = render(
        base_state(Some("thread-empty"), Some(empty_snapshot)),
        DEFAULT_WINDOW_SIZE,
        false,
    );
    assert_eq!(
        find_by_key(&rt_empty, "snapshot-title").text.as_deref(),
        Some("Empty loaded conversation")
    );
    assert!(has_key(&rt_empty, &starter_prompt_key(0)));
    assert!(has_key(&rt_empty, COMPOSER_INPUT_KEY));
    assert!(
        rt_empty.overflow_warnings().is_empty(),
        "{:?}",
        rt_empty.overflow_warnings()
    );
}

#[test]
fn loading_conversation_state_renders_cleanly_before_snapshot_arrives() {
    let mut state = base_state(Some("thread-loading"), None);
    state.snapshot_status = LoadState::Loading;
    let rt = render(state, DEFAULT_WINDOW_SIZE, false);
    let text = all_text(&rt);
    assert!(
        text.contains("Loading conversation thread-loading"),
        "loading status missing:\n{text}"
    );
    assert!(has_key(&rt, "snapshot-status"));
    assert!(has_key(&rt, COMPOSER_INPUT_KEY));
    assert!(!has_key(&rt, "snapshot-title"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    let mut failed = base_state(Some("thread-loading"), None);
    failed.snapshot_status =
        LoadState::Failed(anvil_desktop::BackendError::new("connection refused"));
    let rt_failed = render(failed, DEFAULT_WINDOW_SIZE, false);
    let failed_text = all_text(&rt_failed);
    assert!(
        failed_text.contains("Unable to load conversation thread-loading: connection refused"),
        "{failed_text}"
    );
    assert!(has_key(&rt_failed, "snapshot-error"));
    assert!(
        rt_failed.overflow_warnings().is_empty(),
        "{:?}",
        rt_failed.overflow_warnings()
    );
}

#[test]
fn turn_articles_render_flat_without_card_chrome() {
    let snapshot = ThreadSnapshot {
        thread: thread(
            "thread-flat",
            "Flat answer",
            "2026-12-16T10:00:00.000Z",
            Some("turn-flat"),
        ),
        turns: vec![turn(
            "turn-flat",
            "thread-flat",
            None,
            "Why is this flat?",
            "Because answers should read directly on the conversation surface.",
        )],
        active_path_turn_ids: vec!["turn-flat".to_owned()],
    };
    let rt = render(
        base_state(Some("thread-flat"), Some(snapshot)),
        DEFAULT_WINDOW_SIZE,
        false,
    );
    let article = find_by_key(&rt, "timeline-turn-turn-flat");
    assert!(
        article.effective_fill.is_none(),
        "turn article must not paint a card surface: {article:?}"
    );
    assert!(
        article.border_color.is_none(),
        "turn article must not draw a card border: {article:?}"
    );
    assert_eq!(article.radius, 0.0, "turn article must not be rounded");
    assert_eq!(
        article.inset, [0.0; 4],
        "turn article must not pad content into a card"
    );
    let action = find_by_key(&rt, &action_row_key("thread-flat", "turn-flat"));
    assert!(
        action.effective_fill.is_none(),
        "answer actions must not paint a card surface: {action:?}"
    );
    assert!(
        action.border_color.is_none(),
        "answer actions must not draw a card border: {action:?}"
    );
    assert_eq!(action.radius, 0.0, "answer actions must not be rounded");
    assert_eq!(
        action.inset, [0.0; 4],
        "answer actions must not pad content into a card"
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn drafts_stay_scoped_to_active_conversation_and_local_project_chat() {
    let snapshot_x = long_snapshot("thread-x", "Thread X", 2);
    let snapshot_x_again = long_snapshot("thread-x", "Thread X", 2);
    let mut rt = render(base_state(None, None), DEFAULT_WINDOW_SIZE, false);
    click_key(&mut rt, &starter_prompt_key(0));
    assert_eq!(rt.state.draft.text, STARTER_PROMPTS[0].prompt);

    // Switching to a conversation starts from that conversation's own draft.
    rt.update(move |state, _tx| {
        state.select_thread("thread-x");
        state.selected_snapshot = Some(snapshot_x.clone());
        state.snapshot_status = LoadState::Ready;
    });
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft.text, "");
    rt.update(|state, _tx| state.draft.replace_text("Thread X unsent draft"));
    settle_frames(&mut rt, 2);

    // Returning to the local chat restores the starter-filled draft without leaking X's text.
    rt.update(|state, _tx| {
        state.start_new_chat();
    });
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft.text, STARTER_PROMPTS[0].prompt);

    // Project-scoped local chats keep separate drafts as well.
    rt.update(|state, _tx| {
        state.select_project(Some("project-1".to_owned()));
    });
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "");
    click_key(&mut rt, &starter_prompt_key(1));
    assert_eq!(rt.state.draft.text, STARTER_PROMPTS[1].prompt);
    rt.update(|state, _tx| {
        state.select_project(None);
    });
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, STARTER_PROMPTS[0].prompt);

    // Thread X's draft survived all local-chat and project switches.
    rt.update(move |state, _tx| {
        state.select_thread("thread-x");
        state.selected_snapshot = Some(snapshot_x_again.clone());
        state.snapshot_status = LoadState::Ready;
    });
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft.text, "Thread X unsent draft");
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn long_conversation_renders_ordered_active_path_ignoring_off_path_and_scrolls() {
    let summary = thread(
        "thread-long",
        "Long conversation",
        "2026-12-16T10:00:00.000Z",
        Some("turn-t3"),
    );
    let mut turns = vec![
        // Off-path turn listed first in the snapshot must never render.
        turn(
            "turn-offpath",
            "thread-long",
            Some("turn-t1"),
            "Off-path hidden question",
            "Off-path hidden answer",
        ),
        turn(
            "turn-t3",
            "thread-long",
            Some("turn-t2"),
            "Third on path",
            "Third answer",
        ),
        turn(
            "turn-t1",
            "thread-long",
            None,
            "First on path",
            "First answer",
        ),
        turn(
            "turn-t2",
            "thread-long",
            Some("turn-t1"),
            "Second on path",
            "Second answer",
        ),
    ];
    // Add enough extra active turns for scrollable content.
    let mut active_path = vec![
        "turn-t1".to_owned(),
        "turn-t2".to_owned(),
        "turn-t3".to_owned(),
    ];
    for index in 4..=14 {
        let id = format!("turn-t{index}");
        turns.push(turn(
            &id,
            "thread-long",
            Some(&format!("turn-t{}", index - 1)),
            &format!("Active question {index}"),
            &format!("Active answer {index} with enough repeated words to create a tall, comfortably scrollable transcript row for verification."),
        ));
        active_path.push(id);
    }
    let snapshot = ThreadSnapshot {
        thread: summary,
        turns,
        active_path_turn_ids: active_path,
    };
    let resolution = resolve_active_path(&snapshot);
    assert_eq!(resolution.turns.len(), 14);
    assert!(
        resolution
            .turns
            .iter()
            .all(|turn| turn.id != "turn-offpath")
    );
    assert!(resolution.missing_ids.is_empty());

    let scope = base_state(Some("thread-long"), None).timeline_scope();
    let scroll_key = scroll_key_for_scope(&scope);
    let mut state = base_state(Some("thread-long"), Some(snapshot));
    state.timeline_scroll = Default::default();
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    let user_keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| key.starts_with("timeline-user-"))
        .collect();
    let expected: Vec<String> = (1..=14)
        .map(|index| format!("timeline-user-turn-t{index}"))
        .collect();
    assert_eq!(user_keys, expected);
    let text = all_text(&rt);
    assert!(!text.contains("Off-path hidden question"), "{text}");
    assert!(!text.contains("Off-path hidden answer"), "{text}");
    assert!(text.contains("You: First on path"), "{text}");
    assert!(text.contains("Active answer 14"), "{text}");
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    // The viewport starts at the tail and can scroll up cleanly with wheel input.
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(true));
    let before = rt.scroll_offset_f64(&scroll_key).expect("offset");
    wheel_timeline(&mut rt, &scroll_key, 420.0);
    let after = rt.scroll_offset_f64(&scroll_key).expect("offset");
    assert!(after.1 < before.1 - 50.0, "{before:?} -> {after:?}");
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(false));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn missing_path_id_is_skipped_and_valid_turns_and_errors_render_cleanly() {
    let summary = thread(
        "thread-missing",
        "Missing path conversation",
        "2026-12-16T10:00:00.000Z",
        Some("turn-valid-2"),
    );
    let mut failed_turn = turn(
        "turn-valid-2",
        "thread-missing",
        Some("turn-valid-1"),
        "Second valid question",
        "Second valid answer",
    );
    failed_turn.status = TurnStatus::Failed;
    failed_turn.error = Some(TurnError {
        code: "provider_error".to_owned(),
        message: "model failed to answer".to_owned(),
        retryable: true,
    });
    failed_turn.items.push(item(
        "item-reasoning-note",
        "turn-valid-2",
        3,
        TurnItemKind::ReasoningSummary,
        "Reasoning note before failure",
    ));
    let snapshot = ThreadSnapshot {
        thread: summary,
        turns: vec![
            turn(
                "turn-valid-1",
                "thread-missing",
                None,
                "First valid question",
                "First valid answer",
            ),
            failed_turn,
        ],
        active_path_turn_ids: vec![
            "turn-valid-1".to_owned(),
            "turn-missing-id".to_owned(),
            "turn-valid-2".to_owned(),
        ],
    };
    let rt = render(
        base_state(Some("thread-missing"), Some(snapshot)),
        DEFAULT_WINDOW_SIZE,
        false,
    );
    let text = all_text(&rt);
    assert!(text.contains("You: First valid question"), "{text}");
    assert!(text.contains("First valid answer"), "{text}");
    assert!(text.contains("You: Second valid question"), "{text}");
    assert!(text.contains("Second valid answer"), "{text}");
    assert!(text.contains("Reasoning note before failure"), "{text}");
    assert!(text.contains("model failed to answer"), "{text}");
    let notice = find_by_key(&rt, "timeline-path-notice");
    assert!(
        notice
            .text
            .as_deref()
            .unwrap_or_default()
            .contains("1 active-path turn could not be loaded"),
        "{:?}",
        notice.text
    );
    assert!(has_key(&rt, "timeline-turn-error-turn-valid-2"));
    let user_keys: Vec<String> = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| key.starts_with("timeline-user-"))
        .collect();
    assert_eq!(
        user_keys,
        vec![
            "timeline-user-turn-valid-1".to_owned(),
            "timeline-user-turn-valid-2".to_owned()
        ]
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn scrolled_away_reader_is_not_yanked_by_new_items_and_jump_restores_following() {
    let snapshot = long_snapshot("thread-scroll", "Scroll behavior", 16);
    let scope = base_state(Some("thread-scroll"), None).timeline_scope();
    let scroll_key = scroll_key_for_scope(&scope);
    let state = base_state(Some("thread-scroll"), Some(snapshot));
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(true));
    assert!(scroll_state(&rt, &scope).follow_bottom);
    assert!(!has_key(&rt, "timeline-jump-latest"));

    wheel_timeline(&mut rt, &scroll_key, 520.0);
    settle_frames(&mut rt, 2);
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(false));
    let away = scroll_state(&rt, &scope);
    assert!(
        !away.follow_bottom,
        "wheeling up must detach follow: {away:?}"
    );
    assert!(!away.at_bottom);
    assert!(has_key(&rt, "timeline-jump-latest"));
    assert_eq!(
        find_by_key(&rt, "timeline-jump-latest").label.as_deref(),
        Some("Jump to latest")
    );
    assert!(all_text(&rt).contains("Jump to latest"));
    let offset_before = rt.scroll_offset_f64(&scroll_key).expect("scroll offset").1;
    let max_before = rt.scroll_max_f64(&scroll_key).expect("scroll max").1;
    assert!(offset_before < max_before - 20.0);

    // Receiving a new active-path turn while scrolled away must not yank the viewport down.
    append_turn(
        &mut rt,
        "thread-scroll",
        "turn-thread-scroll-new",
        "Question arriving while reading history",
        "New answer arriving while reading history",
    );
    assert!(has_key(&rt, "timeline-user-turn-thread-scroll-new"));
    assert!(all_text(&rt).contains("New answer arriving while reading history"));
    let offset_after = rt.scroll_offset_f64(&scroll_key).expect("scroll offset").1;
    assert!(
        (offset_after - offset_before).abs() <= 1.5,
        "new item yanked reader: {offset_before} -> {offset_after}"
    );
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(false));
    assert!(!scroll_state(&rt, &scope).follow_bottom);
    assert!(has_key(&rt, "timeline-jump-latest"));

    // Pressing Jump to latest returns to the tail and restores follow-at-bottom.
    click_key(&mut rt, "timeline-jump-latest");
    settle_frames(&mut rt, 3);
    assert!(!has_key(&rt, "timeline-jump-latest"));
    let followed = scroll_state(&rt, &scope);
    assert!(followed.follow_bottom, "{followed:?}");
    assert!(followed.at_bottom, "{followed:?}");
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(true));
    let after_jump = rt.scroll_offset_f64(&scroll_key).expect("offset").1;
    let max_after_jump = rt.scroll_max_f64(&scroll_key).expect("max").1;
    assert!((max_after_jump - after_jump).abs() <= 1.5);

    // Once following again, another appended turn stays pinned to the new bottom.
    append_turn(
        &mut rt,
        "thread-scroll",
        "turn-thread-scroll-follow",
        "Question after jumping",
        "Answer after jumping",
    );
    assert!(has_key(&rt, "timeline-user-turn-thread-scroll-follow"));
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(true));
    assert!(scroll_state(&rt, &scope).follow_bottom);
    assert!(!has_key(&rt, "timeline-jump-latest"));
    let followed_offset = rt.scroll_offset_f64(&scroll_key).expect("offset").1;
    let followed_max = rt.scroll_max_f64(&scroll_key).expect("max").1;
    assert!((followed_max - followed_offset).abs() <= 1.5);
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn scroll_positions_stay_independent_across_two_conversations() {
    let snapshot_a = long_snapshot("thread-a", "Alpha conversation", 16);
    let snapshot_b = long_snapshot("thread-b", "Beta conversation", 18);
    let mut state = base_state(Some("thread-a"), Some(snapshot_a.clone()));
    state.threads = Some(vec![
        thread(
            "thread-a",
            "Alpha conversation",
            "2026-12-16T10:00:00.000Z",
            Some("turn-thread-a-16"),
        ),
        thread(
            "thread-b",
            "Beta conversation",
            "2026-12-16T09:00:00.000Z",
            Some("turn-thread-b-18"),
        ),
    ]);
    let scope_a = state.draft_key();
    let key_a = scroll_key_for_scope(&scope_a);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    // Scroll A away from its tail.
    assert_eq!(rt.scroll_at_bottom(&key_a), Some(true));
    wheel_timeline(&mut rt, &key_a, 480.0);
    settle_frames(&mut rt, 2);
    let offset_a = rt.scroll_offset_f64(&key_a).expect("A offset").1;
    assert_eq!(rt.scroll_at_bottom(&key_a), Some(false));
    assert!(!scroll_state(&rt, &scope_a).follow_bottom);
    let max_a = rt.scroll_max_f64(&key_a).expect("A max").1;
    assert!(offset_a < max_a - 20.0);

    // Switch to B; B opens at its own bottom without inheriting A's scroll position.
    rt.update(move |state, _tx| {
        state.select_thread("thread-b");
        state.selected_snapshot = Some(snapshot_b.clone());
        state.snapshot_status = LoadState::Ready;
    });
    settle_frames(&mut rt, 4);
    let scope_b = rt.state.draft_key();
    let key_b = scroll_key_for_scope(&scope_b);
    assert_ne!(key_a, key_b);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-b"));
    assert_eq!(rt.scroll_at_bottom(&key_b), Some(true));
    assert!(scroll_state(&rt, &scope_b).follow_bottom);
    let offset_b_start = rt.scroll_offset_f64(&key_b).expect("B offset").1;
    let max_b = rt.scroll_max_f64(&key_b).expect("B max").1;
    assert!((max_b - offset_b_start).abs() <= 1.5);

    // Give B its own distinct detached scroll position.
    wheel_timeline(&mut rt, &key_b, 260.0);
    settle_frames(&mut rt, 2);
    let offset_b = rt.scroll_offset_f64(&key_b).expect("B offset").1;
    assert_eq!(rt.scroll_at_bottom(&key_b), Some(false));
    assert!(offset_b < max_b - 20.0);
    assert!(
        (offset_b - offset_a).abs() > 20.0,
        "conversations should have distinct offsets: A {offset_a}, B {offset_b}"
    );

    // Switch back to A: its own saved offset and detached state are restored.
    rt.update(move |state, _tx| {
        state.select_thread("thread-a");
        state.selected_snapshot = Some(snapshot_a.clone());
        state.snapshot_status = LoadState::Ready;
    });
    settle_frames(&mut rt, 5);
    let scope_a_now = rt.state.draft_key();
    let key_a_now = scroll_key_for_scope(&scope_a_now);
    assert_eq!(scope_a_now, scope_a);
    assert_eq!(key_a_now, key_a);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-a"));
    let restored_a = rt.scroll_offset_f64(&key_a_now).expect("A offset").1;
    assert!(
        (restored_a - offset_a).abs() <= 2.0,
        "A scroll position was not restored: expected {offset_a}, got {restored_a}"
    );
    assert!(!scroll_state(&rt, &scope_a_now).follow_bottom);
    assert_eq!(rt.scroll_at_bottom(&key_a_now), Some(false));
    assert!(has_key(&rt, "timeline-jump-latest"));
    assert!(all_text(&rt).contains("Question 1 for thread-a"));
    assert!(!all_text(&rt).contains("Question 1 for thread-b"));

    // Switching back to B restores B's different saved position as well.
    let snapshot_b_again = long_snapshot("thread-b", "Beta conversation", 18);
    rt.update(move |state, _tx| {
        state.select_thread("thread-b");
        state.selected_snapshot = Some(snapshot_b_again.clone());
        state.snapshot_status = LoadState::Ready;
    });
    settle_frames(&mut rt, 5);
    let restored_b = rt.scroll_offset_f64(&key_b).expect("B offset").1;
    assert!(
        (restored_b - offset_b).abs() <= 2.0,
        "B scroll position was not restored: expected {offset_b}, got {restored_b}"
    );
    assert!(!scroll_state(&rt, &scope_b).follow_bottom);
    assert_eq!(rt.scroll_at_bottom(&key_b), Some(false));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn compact_viewport_bounds_timeline_and_anchored_composer_without_overflow() {
    let snapshot = long_snapshot("thread-compact", "Compact timeline", 14);
    let state = base_state(Some("thread-compact"), Some(snapshot));
    let scope = state.draft_key();
    let scroll_key = scroll_key_for_scope(&scope);
    let size = (480.0, 400.0);
    let mut rt = render(state, size, false);
    assert!(
        rt.overflow_warnings().is_empty(),
        "compact layout overflowed: {:?}",
        rt.overflow_warnings()
    );

    let scroll = find_by_key(&rt, &scroll_key);
    let composer = find_by_key(&rt, COMPOSER_REGION_KEY);
    let textbox = find_by_key(&rt, COMPOSER_INPUT_KEY);
    assert!(scroll.rect[0] >= -0.5 && scroll.rect[0] + scroll.rect[2] <= size.0 + 0.5);
    assert!(scroll.rect[1] >= -0.5 && scroll.rect[1] + scroll.rect[3] <= size.1 + 0.5);
    assert!(scroll.rect[2] > 0.0 && scroll.rect[2] <= size.0 + 0.5);
    assert!(
        scroll.rect[3] > 40.0,
        "timeline must retain scroll height: {:?}",
        scroll.rect
    );
    assert!(scroll.rect[1] + scroll.rect[3] <= composer.rect[1] + 1.0);
    assert!(composer.rect[0] >= -0.5 && composer.rect[0] + composer.rect[2] <= size.0 + 0.5);
    assert!(composer.rect[1] >= -0.5 && composer.rect[1] + composer.rect[3] <= size.1 + 0.5);
    assert!(composer.rect[2] > 0.0 && composer.rect[2] <= size.0 + 0.5);
    assert!(textbox.rect[2] > 0.0 && textbox.rect[2] <= composer.rect[2] + 0.5);
    assert!(textbox.rect[1] >= composer.rect[1] - 0.5);
    assert!(textbox.rect[1] + textbox.rect[3] <= composer.rect[1] + composer.rect[3] + 0.5);

    // Even with Jump to latest visible, the compact layout remains bounded and warning-free.
    wheel_timeline(&mut rt, &scroll_key, 300.0);
    settle_frames(&mut rt, 2);
    assert!(has_key(&rt, "timeline-jump-latest"));
    let jump = find_by_key(&rt, "timeline-jump-latest");
    assert!(jump.rect[0] >= -0.5 && jump.rect[0] + jump.rect[2] <= size.0 + 0.5);
    assert!(jump.rect[1] >= -0.5 && jump.rect[1] + jump.rect[3] <= size.1 + 0.5);
    assert!(
        rt.overflow_warnings().is_empty(),
        "compact layout overflowed with jump button: {:?}",
        rt.overflow_warnings()
    );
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
            reason: "timeline scene must not perform network calls",
        })
    }

    fn catalog(&self) -> Result<anvil_client::protocol::api::ModelCatalog, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "timeline scene must not perform network calls",
        })
    }

    fn list_projects(&self) -> Result<Vec<anvil_client::protocol::memory::Project>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "timeline scene must not perform network calls",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "timeline scene must not perform network calls",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "timeline scene must not perform network calls",
        })
    }
}

#[test]
fn timeline_scene_is_registered_makes_zero_requests_and_renders_active_path_and_composer() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "timeline"),
        "timeline scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "timeline"),
        "timeline scene must be registered in scenes::SCENES"
    );

    for dark in [false, true] {
        let transport = Arc::new(CountingTransport::default());
        let mut runtime = RuntimeState::with_transport_and_clock(
            transport.clone(),
            Arc::new(FakeClock::new(0.0)),
        );
        runtime.connect("http://127.0.0.1:3001").unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::timeline(&mut state);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.runtime.generation(), 1);
        assert!(state.startup_suppressed);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert_eq!(state.selected_model, None);
        assert_eq!(state.local_date, LocalDate::new(2026, 12, 16, 0));
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-timeline"));
        assert_eq!(state.snapshot_status, LoadState::Ready);
        assert!(state.selected_snapshot.is_some());

        let rt = render_with_on_ready(state, DEFAULT_WINDOW_SIZE, dark);
        assert_eq!(
            transport.total_calls(),
            0,
            "timeline scene must make zero network requests"
        );
        assert!(
            rt.overflow_warnings().is_empty(),
            "timeline scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Conversation timeline review",
            "How should the workspace render the selected conversation?",
            "It resolves the active path in order",
            "What happens while a snapshot is loading?",
            "How does scrolling behave when new turns arrive?",
            "Which turns are skipped?",
            "Turns outside active_path_turn_ids are ignored",
        ] {
            assert!(
                text.contains(expected),
                "timeline scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        assert!(
            !text.contains("Off-path branch question"),
            "off-path turn must not render:\n{text}"
        );
        assert!(
            !text.contains("Off-path branch answer"),
            "off-path turn answer must not render:\n{text}"
        );
        assert_eq!(
            find_by_key(&rt, "snapshot-title").text.as_deref(),
            Some("Conversation timeline review")
        );
        let user_keys: Vec<String> = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .filter(|key| key.starts_with("timeline-user-"))
            .collect();
        assert_eq!(
            user_keys,
            vec![
                "timeline-user-turn-timeline-1".to_owned(),
                "timeline-user-turn-timeline-2".to_owned(),
                "timeline-user-turn-timeline-3".to_owned(),
                "timeline-user-turn-timeline-4".to_owned(),
            ]
        );
        assert!(has_key(&rt, "timeline-main"));
        assert!(has_key(&rt, COMPOSER_INPUT_KEY));
        assert!(has_key(&rt, COMPOSER_REGION_KEY));
        assert!(rt.a11y_json().contains("Conversation transcript"));
        assert!(rt.a11y_json().contains("Message composer"));
    }
}
