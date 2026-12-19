//! Performance integration acceptance target (task 11.01).
//!
//! Replays the checked-in 1,000-turn fixture (`tests/fixtures/perf/long_chat.txt`) and checks
//! virtualized saved-timeline reuse, draft-only edits, idle frames, scroll anchoring and an exact
//! streaming burst. The fixture is also registered as the deterministic `long-chat` scene.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use anvil_client::protocol::api::{TurnItemContent, TurnItemRecord, TurnStatus};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, ArtifactDeltaEvent, ItemCompletedEvent, ItemDisplayRole, ItemEnvelope,
    ItemStartedEvent, TurnCompletedEvent, TurnCompletionStatus, TurnEnvelope, TurnEvent,
    TurnItemKind,
};
use anvil_desktop::app::{AppState, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes::{self, LongChatFixture};
use anvil_desktop::turn::TurnState;
use anvil_desktop::views::artifacts::{
    expand_key, expanded_source_key, reset_artifact_card_state, source_key, source_toggle_key,
};
use anvil_desktop::views::composer::COMPOSER_INPUT_KEY;
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::timeline::{
    reset_saved_build_counts, saved_row_build_count, saved_transcript_build_count,
};
use anvil_desktop::views::work::{body_key, reset_saved_work_panels, toggle_key, work_item_key};
use anvil_desktop::worker::{Clock, FakeClock, RuntimeState};
use anvil_desktop::{app, views};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

const FRAME_SECS: f64 = anvil_desktop::scheduler::DEFAULT_FRAME_DURATION_SECS;

/// Serializes tests that observe process-wide build counters and scene-local UI state.
fn perf_guard() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn fixture_state(clock: Arc<FakeClock>) -> (AppState, LongChatFixture) {
    let fixture = scenes::long_chat_fixture();
    let thread = fixture.thread();
    let snapshot = fixture.snapshot();
    let runtime_clock: Arc<dyn Clock> = clock.clone();
    let mut state = AppState::with_runtime(RuntimeState::with_clock(runtime_clock));
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = true;
    state.selected_thread_id = Some(fixture.thread_id.clone());
    state.selected_snapshot = Some(snapshot);
    state.snapshot_status = LoadState::Ready;
    state.threads = Some(vec![thread]);
    state.threads_status = LoadState::Ready;
    state
        .completed_refresh_turns
        .insert(fixture.thread_id.clone(), fixture.tail_turn_id.clone());
    state
        .turn_state
        .accept_turn(&fixture.thread_id, &fixture.tail_prompt, &fixture.model_id);
    let events = fixture.tail_events_sse(&fixture.tail_initial);
    let mut decoded = Vec::new();
    anvil_client::read_events(events.as_bytes(), |event| decoded.push(event))
        .expect("fixture tail events parse");
    for (index, event) in decoded.into_iter().take(3).enumerate() {
        state
            .turn_state
            .apply_event(&fixture.thread_id, (index + 1) as u64, &event);
    }
    for _ in 0..512 {
        if state.turn_state.next_deadline().is_none() {
            break;
        }
        clock.advance(anvil_desktop::scheduler::DEFAULT_FRAME_DURATION_SECS);
        state.turn_state.step();
    }
    clock.set(0.0);
    (state, fixture)
}

fn render_state(
    clock: &Arc<FakeClock>,
    state: AppState,
    dark: bool,
    size: (f32, f32),
) -> Runtime<AppState> {
    let mut rt = app()
        .wheel_glide(false)
        .with_state(state)
        .headless_runtime(size, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    clock.advance(FRAME_SECS);
    rt.frame(FRAME_SECS);
    rt
}

fn render_fixture(
    clock: &Arc<FakeClock>,
    dark: bool,
    size: (f32, f32),
) -> (Runtime<AppState>, LongChatFixture) {
    let (state, fixture) = fixture_state(clock.clone());
    (render_state(clock, state, dark, size), fixture)
}

fn scroll_into_view(rt: &mut Runtime<AppState>, clock: &FakeClock, t: &mut f64, key: &str) {
    let target = key.to_owned();
    rt.update(move |_state, tx| tx.scroll_into_view(target));
    for _ in 0..16 {
        advance(rt, clock, t);
    }
}

#[allow(clippy::too_many_arguments)]
fn extra_saved_item(
    id: &str,
    turn_id: &str,
    seq: u32,
    kind: TurnItemKind,
    text: &str,
    artifact_id: Option<&str>,
    mime_type: Option<&str>,
    title: Option<&str>,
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
            artifact_id: artifact_id.map(str::to_owned),
            mime_type: mime_type.map(str::to_owned),
            title: title.map(str::to_owned),
        },
        created_at: "2026-12-18T10:59:00.000Z".to_owned(),
    }
}

fn archived_live_artifact(thread_id: &str, turn_id: &str) -> anvil_desktop::turn::LiveTurn {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(clock.clone());
    assert!(turns.accept_turn(thread_id, "Archived artifact prompt", "model-test"));
    let item_id = "item-perf-archived-art";
    let events = [
        TurnEvent::ItemStarted(ItemStartedEvent {
            envelope: ItemEnvelope {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                item_id: item_id.to_owned(),
            },
            role: ItemDisplayRole::Keep,
            item_kind: TurnItemKind::Artifact,
        }),
        TurnEvent::ArtifactDelta(ArtifactDeltaEvent {
            envelope: ItemEnvelope {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                item_id: item_id.to_owned(),
            },
            artifact_id: "art-archived".to_owned(),
            mime_type: "text/plain".to_owned(),
            title: "Archived artifact".to_owned(),
            delta: "Archived live artifact source body".to_owned(),
        }),
        TurnEvent::ItemCompleted(ItemCompletedEvent {
            envelope: ItemEnvelope {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
                item_id: item_id.to_owned(),
            },
        }),
        TurnEvent::TurnCompleted(TurnCompletedEvent {
            envelope: TurnEnvelope {
                thread_id: thread_id.to_owned(),
                turn_id: turn_id.to_owned(),
            },
            status: TurnCompletionStatus::Completed,
            usage: None,
            error: None,
        }),
    ];
    for (index, event) in events.into_iter().enumerate() {
        assert!(
            turns.apply_event(thread_id, (index + 1) as u64, &event),
            "archived artifact event {index} must apply"
        );
    }
    for _ in 0..512 {
        if turns.next_deadline().is_none() {
            break;
        }
        clock.advance(FRAME_SECS);
        turns.step();
    }
    let live = turns
        .turn(thread_id)
        .expect("archived live turn exists")
        .clone();
    assert_eq!(live.status, TurnStatus::Completed);
    assert_eq!(live.artifacts.len(), 1);
    live
}

fn advance(rt: &mut Runtime<AppState>, clock: &FakeClock, t: &mut f64) {
    *t += FRAME_SECS;
    clock.set(*t);
    rt.frame(FRAME_SECS);
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key {key:?}"))
}

fn has_key(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

fn click_key(rt: &mut Runtime<AppState>, key: &str, clock: &FakeClock, t: &mut f64) {
    let element = find_by_key(rt, key);
    assert!(
        element.rect[2] > 0.0 && element.rect[3] > 0.0,
        "{key} must be clickable: {:?}",
        element.rect
    );
    let x = element.rect[0] + element.rect[2] * 0.5;
    let y = element.rect[1] + element.rect[3] * 0.5;
    rt.pointer_move(x, y);
    advance(rt, clock, t);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    advance(rt, clock, t);
    advance(rt, clock, t);
}

fn click_key_settled(rt: &mut Runtime<AppState>, key: &str, clock: &FakeClock, t: &mut f64) {
    click_key(rt, key, clock, t);
    rt.settle_all();
    advance(rt, clock, t);
}

fn wheel_timeline(rt: &mut Runtime<AppState>, key: &str, dy: f32, clock: &FakeClock, t: &mut f64) {
    let scroller = find_by_key(rt, key);
    let x = scroller.rect[0] + scroller.rect[2] * 0.5;
    let y = scroller.rect[1] + scroller.rect[3] * 0.5;
    rt.wheel(x, y, dy);
    advance(rt, clock, t);
    advance(rt, clock, t);
}

fn live_item_text(rt: &Runtime<AppState>, fixture: &LongChatFixture) -> String {
    rt.state
        .turn_state
        .turn(&fixture.thread_id)
        .and_then(|live| live.item(&fixture.tail_item_id))
        .map(|item| item.text.clone())
        .unwrap_or_default()
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn long_chat_fixture_is_repeatable_varied_and_1000_turns() {
    let _guard = perf_guard();
    let first = scenes::long_chat_fixture();
    let second = scenes::long_chat_fixture();
    assert_eq!(first, second, "fixture build must be deterministic");
    assert_eq!(first.turn_count, 1_000);
    assert_eq!(first.variants.len(), 8);
    let snapshot = first.snapshot();
    assert_eq!(snapshot.turns.len(), 1_000);
    assert_eq!(snapshot.active_path_turn_ids.len(), 1_000);
    assert_eq!(snapshot.turns[0].parent_turn_id, None);
    for index in 1..snapshot.turns.len() {
        assert_eq!(
            snapshot.turns[index].parent_turn_id.as_deref(),
            Some(snapshot.turns[index - 1].id.as_str())
        );
    }
    let first_turn = &snapshot.turns[0];
    let cite_turn = &snapshot.turns[5];
    let table_turn = &snapshot.turns[4];
    let code_turn = &snapshot.turns[3];
    assert!(
        first_turn
            .items
            .iter()
            .any(|item| item.content.text.contains("plain prose"))
    );
    assert_eq!(cite_turn.sources.len(), 1);
    assert!(
        cite_turn
            .items
            .iter()
            .any(|item| item.content.text.contains("[1]"))
    );
    assert!(
        table_turn
            .items
            .iter()
            .any(|item| item.content.text.contains("| Field | Value |"))
    );
    assert!(
        code_turn
            .items
            .iter()
            .any(|item| item.content.text.contains("```rust"))
    );
    assert!(first.burst_count >= 100);
    assert!(first.burst_chunk.contains("{n}"));
    assert_eq!(
        first.expected_tail_after_burst().len(),
        first.tail_initial.len() + first.burst_deltas().iter().map(String::len).sum::<usize>()
    );
}

#[test]
fn long_chat_scene_is_registered_deterministic_isolated_and_light_dark_safe() {
    let _guard = perf_guard();
    let spec = anvil_desktop::app_spec();
    assert!(spec.scenes.iter().any(|(name, _)| *name == "long-chat"));
    assert!(scenes::SCENES.iter().any(|(name, _)| *name == "long-chat"));
    let mut scene_state = AppState::default();
    scenes::long_chat(&mut scene_state);
    assert!(scene_state.startup_suppressed);
    assert_eq!(
        scene_state
            .selected_snapshot
            .as_ref()
            .map(|s| s.turns.len()),
        Some(1_000)
    );
    assert!(scene_state.runtime.active_request_count() == 0);
    assert!(!scene_state.runtime.is_worker_running());
    let initial = scene_state
        .turn_state
        .turn("thread-perf-long")
        .and_then(|live| live.item("item-perf-live"))
        .map(|item| item.text.clone())
        .unwrap_or_default();
    assert!(initial.starts_with("The streaming tail is already visible"));

    views::work::reset_saved_work_panels();
    reset_saved_build_counts();
    let mut light = app()
        .wheel_glide(false)
        .with_state(scene_state.clone())
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    light.frame(0.0);
    light.settle_all();
    light.frame(FRAME_SECS);
    let loaded_turns = light
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| key.starts_with("timeline-turn-turn-thread-perf-long-"))
        .count();
    let text = all_text(&light);
    let a11y_web = light.a11y_json();
    let a11y_tree = light.accessibility_json().to_string();
    assert!(
        loaded_turns > 0 && loaded_turns < 64,
        "expected a virtualized window of mounted saved turns, got {loaded_turns}"
    );
    assert!(
        text.contains("Long conversation performance (1,000 turns)"),
        "{text}"
    );
    assert!(
        text.contains("The streaming tail is already visible"),
        "{text}"
    );
    assert!(text.contains("Turn 1000"), "{text}");
    assert!(
        !text.contains("Turn 1 uses plain prose"),
        "first turn should be unmounted: {text}"
    );
    assert!(a11y_web.contains("Conversation transcript"), "{a11y_web}");
    assert!(a11y_web.contains("Message composer"), "{a11y_web}");
    assert!(
        a11y_tree.contains("Conversation turns")
            && a11y_tree.contains("\"role\":\"feed\"")
            && a11y_tree.contains("\"setSize\":1000"),
        "virtual feed must expose its full set size: {}",
        &a11y_tree[..a11y_tree.len().min(1600)]
    );
    assert!(
        light.overflow_warnings().is_empty(),
        "{:?}",
        light.overflow_warnings()
    );
    assert!(
        light.duplicate_keys().is_empty(),
        "{:?}",
        light.duplicate_keys()
    );
    assert!(light.state.runtime.active_request_count() == 0);

    // Idle frames after settle must not run app-driven commits.
    let commits = light.stats.commits;
    for _ in 0..30 {
        light.frame(FRAME_SECS);
    }
    assert_eq!(
        light.stats.commits, commits,
        "scene must be idle after settling"
    );

    views::work::reset_saved_work_panels();
    let mut dark_state = AppState::default();
    scenes::long_chat(&mut dark_state);
    let mut dark = app()
        .wheel_glide(false)
        .with_state(dark_state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(true, 1.0));
    dark.frame(0.0);
    dark.settle_all();
    dark.frame(FRAME_SECS);
    let dark_text = all_text(&dark);
    assert!(
        dark_text.contains("The streaming tail is already visible"),
        "{dark_text}"
    );
    assert!(
        dark.overflow_warnings().is_empty(),
        "{:?}",
        dark.overflow_warnings()
    );
    assert!(
        dark.duplicate_keys().is_empty(),
        "{:?}",
        dark.duplicate_keys()
    );
}

#[test]
fn virtual_rows_preserve_keys_actions_scroll_reach_and_accessibility() {
    let _guard = perf_guard();
    views::work::reset_saved_work_panels();
    let clock = Arc::new(FakeClock::new(0.0));
    reset_saved_build_counts();
    let (mut rt, fixture) = render_fixture(&clock, false, DEFAULT_WINDOW_SIZE);
    let scope = rt.state.timeline_scope();
    let scroll_key = rt.state.timeline_scroll_key();
    assert_eq!(saved_transcript_build_count(), 1);
    assert!(saved_row_build_count() > 0);
    let mounted = rt
        .elements()
        .into_iter()
        .filter_map(|element| element.key)
        .filter(|key| key.starts_with("timeline-turn-turn-thread-perf-long-"))
        .collect::<Vec<_>>();
    assert!(!mounted.is_empty() && mounted.len() < 64, "{mounted:?}");
    assert!(
        rt.elements()
            .iter()
            .filter_map(|element| element.key.as_deref())
            .filter(|key| key.starts_with("timeline-turn-"))
            .count()
            < 80
    );
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(true));
    assert!(!has_key(&rt, "timeline-jump-latest"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());

    // The saved tail turn remains fully interactive with its stable keyed action row.
    let tail_turn = "turn-thread-perf-long-1000";
    let tail_root = format!("timeline-turn-{tail_turn}");
    let tail_user = format!("timeline-user-{tail_turn}");
    let tail_item = format!("timeline-item-item-{tail_turn}-answer");
    let action_row = anvil_desktop::views::answer::action_row_key("thread-perf-long", tail_turn);
    let copy_key = anvil_desktop::views::answer::answer_copy_key("thread-perf-long", tail_turn);
    assert!(
        has_key(&rt, &tail_root),
        "last saved turn must be mounted at the tail"
    );
    assert!(has_key(&rt, &tail_user));
    assert!(has_key(&rt, &tail_item));
    assert!(has_key(&rt, &action_row));
    assert!(has_key(&rt, &copy_key));
    assert!(has_key(&rt, "timeline-turn-turn-perf-live"));
    assert!(has_key(&rt, "timeline-user-turn-perf-live"));
    let tail_article = find_by_key(&rt, &tail_root);
    assert_eq!(tail_article.role, "article");
    let tail_text = all_text(&rt);
    assert!(tail_text.contains("Turn 1000 links to"), "{tail_text}");
    assert!(
        tail_text.contains("The streaming tail is already visible"),
        "{tail_text}"
    );

    // Accessibility: the virtual feed exposes the full count and 1-based positions.
    let a11y_tree = rt.accessibility_json().to_string();
    assert!(
        a11y_tree.contains("Conversation turns")
            && a11y_tree.contains("\"role\":\"feed\"")
            && a11y_tree.contains("\"setSize\":1000"),
        "{}",
        &a11y_tree[..a11y_tree.len().min(1600)]
    );
    assert!(
        a11y_tree.contains("\"position\":1000") && a11y_tree.contains("\"role\":\"article\""),
        "last virtual row should carry position 1000: {}",
        &a11y_tree[..a11y_tree.len().min(1600)]
    );
    let first_position = mounted
        .iter()
        .filter_map(|key| key.rsplit('-').next())
        .filter_map(|suffix| suffix.parse::<usize>().ok())
        .min()
        .expect("mounted saved turn ordinals");
    assert!(
        a11y_tree.contains(&format!("\"position\":{first_position}")),
        "mounted window should carry first-position {first_position}: {}",
        &a11y_tree[..a11y_tree.len().min(1600)]
    );

    // Jump deep into history through the virtual list key API; the row mounts on demand.
    let mut t = clock.now();
    let deep_turn = "turn-thread-perf-long-100";
    let deep_key = format!("timeline-turn-{deep_turn}");
    rt.update(|_state, tx| tx.scroll_into_view(deep_key.clone()));
    for _ in 0..30 {
        advance(&mut rt, &clock, &mut t);
    }
    assert!(
        has_key(&rt, &deep_key),
        "jump target row should mount at index 99"
    );
    let deep_text = all_text(&rt);
    assert!(
        deep_text.contains("Show a small code block for turn 100."),
        "{deep_text}"
    );
    assert!(deep_text.contains("fn turn_100"), "{deep_text}");
    assert!(rt.scroll_offset_f64(&scroll_key).is_some());
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(false));

    // Return to the tail and verify live updates remain mounted below the saved list.
    rt.update(|_state, tx| tx.scroll_to_bottom_instant(scroll_key.clone()));
    for _ in 0..6 {
        advance(&mut rt, &clock, &mut t);
    }
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(true));
    assert!(has_key(&rt, &tail_root));
    assert!(has_key(&rt, "timeline-turn-turn-perf-live"));
    assert!(rt.state.timeline_scroll.get(&scope).follow_bottom);

    // Detached reading: streaming tail growth must not yank the scroll position or anchor row.
    wheel_timeline(&mut rt, &scroll_key, 560.0, &clock, &mut t);
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(false));
    assert!(
        !rt.state.timeline_scroll.get(&scope).follow_bottom,
        "wheeling away must detach follow-bottom"
    );
    let offset_before = rt.scroll_offset_f64(&scroll_key).expect("offset").1;
    let scroller = find_by_key(&rt, &scroll_key);
    let anchor = rt
        .elements()
        .into_iter()
        .find(|element| {
            element.key.as_deref().is_some_and(|key| {
                key.starts_with("timeline-turn-turn-thread-perf-long-")
                    && element.rect[1] >= scroller.rect[1]
                    && element.rect[1] + element.rect[3] <= scroller.rect[1] + scroller.rect[3]
            })
        })
        .expect("a visible saved turn to anchor");
    let anchor_key = anchor.key.clone().expect("anchored key");
    let anchor_y = anchor.rect[1];
    let delta = " Detached streaming growth keeps the reader's saved row anchored.";
    rt.update(|state, _tx| {
        let event = TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
            envelope: ItemEnvelope {
                thread_id: state.selected_thread_id.clone().unwrap(),
                turn_id: "turn-perf-live".to_owned(),
                item_id: "item-perf-live".to_owned(),
            },
            delta: delta.to_owned(),
        });
        state
            .turn_state
            .apply_event("thread-perf-long", 10_000, &event);
    });
    for _ in 0..6 {
        advance(&mut rt, &clock, &mut t);
    }
    let offset_after = rt
        .scroll_offset_f64(&scroll_key)
        .expect("offset after growth")
        .1;
    let anchor_after = find_by_key(&rt, &anchor_key).rect[1];
    assert!(
        (offset_after - offset_before).abs() <= 1.5,
        "streaming growth yanked scroll offset: {offset_before} -> {offset_after}"
    );
    assert!(
        (anchor_after - anchor_y).abs() <= 1.5,
        "anchored row moved on streaming growth: {anchor_y} -> {anchor_after}"
    );
    assert_eq!(rt.scroll_at_bottom(&scroll_key), Some(false));
    println!(
        "PERF scroll mounted_saved_rows={} offset_delta={:.3} anchor_delta={:.3} anchored_row={anchor_key}",
        mounted.len(),
        (offset_after - offset_before).abs(),
        (anchor_after - anchor_y).abs()
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
    let _ = fixture;
}

#[test]
fn draft_only_edit_reuses_saved_timeline_and_composer_text() {
    let _guard = perf_guard();
    views::work::reset_saved_work_panels();
    let clock = Arc::new(FakeClock::new(0.0));
    reset_saved_build_counts();
    let (mut rt, fixture) = render_fixture(&clock, false, DEFAULT_WINDOW_SIZE);
    let mut t = clock.now();
    let tail_key = "timeline-turn-turn-thread-perf-long-1000";
    click_key(&mut rt, COMPOSER_INPUT_KEY, &clock, &mut t);
    let composer = rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox");
    assert!(composer.focused, "clicking composer must focus its textbox");
    reset_saved_build_counts();
    let layout_nodes = rt.stats.layout_nodes;
    assert_eq!(saved_transcript_build_count(), 0);
    assert_eq!(saved_row_build_count(), 0);

    let message = "typing keeps the saved history untouched";
    let mut frame_ms = Vec::new();
    for ch in message.chars() {
        let started = Instant::now();
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::default(),
        });
        advance(&mut rt, &clock, &mut t);
        frame_ms.push(started.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(
            saved_transcript_build_count(),
            0,
            "draft edit rebuilt the saved transcript"
        );
        assert_eq!(
            saved_row_build_count(),
            0,
            "draft edit rebuilt a mounted saved row"
        );
    }
    assert_eq!(rt.state.draft.text, message);
    assert!(
        has_key(&rt, tail_key),
        "saved tail row must remain mounted while typing"
    );
    assert!(has_key(&rt, "timeline-turn-turn-perf-live"));
    assert_eq!(rt.stats.layout_nodes, layout_nodes);
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
    let scope = rt.state.timeline_scope();
    assert_eq!(
        rt.state.scoped_drafts.get(&scope).map(String::as_str),
        Some(message),
        "draft-only typing should keep the scoped draft copy in sync"
    );
    let mean = frame_ms.iter().sum::<f64>() / frame_ms.len() as f64;
    let max = frame_ms.iter().copied().fold(0.0_f64, f64::max);
    println!(
        "PERF draft_typing edits={} mean_ms={mean:.3} max_ms={max:.3} saved_builds_delta=0 row_builds_delta=0",
        frame_ms.len()
    );
    let _ = fixture;
}

#[test]
fn mixed_long_history_offscreen_work_and_artifact_keep_draft_edits_cached_and_visible_toggles_fresh()
 {
    let _guard = perf_guard();
    reset_saved_work_panels();
    reset_artifact_card_state();
    let clock = Arc::new(FakeClock::new(0.0));
    let (mut state, fixture) = fixture_state(clock.clone());
    let thread_id = fixture.thread_id.clone();
    let snapshot = state.selected_snapshot.as_mut().expect("fixture snapshot");
    let work_turn_id = snapshot.turns[499].id.clone();
    let artifact_turn_id = snapshot.turns[500].id.clone();
    snapshot.turns[499].items.push(extra_saved_item(
        "item-offscreen-work",
        &work_turn_id,
        3,
        TurnItemKind::ToolCall,
        "Offscreen saved tool result stays fresh when mounted.",
        None,
        None,
        None,
    ));
    snapshot.turns[500].items.push(extra_saved_item(
        "item-offscreen-artifact",
        &artifact_turn_id,
        3,
        TurnItemKind::Artifact,
        "Offscreen artifact source body",
        Some("art-offscreen"),
        Some("text/plain"),
        Some("Offscreen artifact"),
    ));
    let mut rt = render_state(&clock, state, false, DEFAULT_WINDOW_SIZE);
    let mut t = clock.now();
    click_key(&mut rt, COMPOSER_INPUT_KEY, &clock, &mut t);
    reset_saved_build_counts();
    let message = "typing keeps the saved history untouched";
    let layout_nodes = rt.stats.layout_nodes;
    for ch in message.chars() {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::default(),
        });
        advance(&mut rt, &clock, &mut t);
        assert_eq!(
            saved_transcript_build_count(),
            0,
            "offscreen work/artifact must not disable the saved transcript memo"
        );
        assert_eq!(
            saved_row_build_count(),
            0,
            "draft edit rebuilt a mounted non-dynamic saved row"
        );
    }
    assert_eq!(rt.state.draft.text, message);
    assert_eq!(rt.stats.layout_nodes, layout_nodes);
    assert!(has_key(&rt, "timeline-turn-turn-thread-perf-long-1000"));
    assert!(has_key(&rt, "timeline-turn-turn-perf-live"));
    assert!(!has_key(&rt, &format!("timeline-turn-{work_turn_id}")));
    assert!(!has_key(&rt, &format!("timeline-turn-{artifact_turn_id}")));

    // Jump to the offscreen dynamic saved turns and prove both toggle families stay interactive.
    let work_root = format!("timeline-turn-{work_turn_id}");
    scroll_into_view(&mut rt, &clock, &mut t, &work_root);
    assert!(has_key(&rt, &work_root), "{work_root} must mount on demand");
    let work_toggle = toggle_key(&thread_id, &work_turn_id);
    assert_eq!(
        find_by_key(&rt, &work_toggle).expanded,
        Some(true),
        "saved work panel defaults open"
    );
    scroll_into_view(&mut rt, &clock, &mut t, &work_toggle);
    click_key_settled(&mut rt, &work_toggle, &clock, &mut t);
    assert_eq!(
        find_by_key(&rt, &work_toggle).expanded,
        Some(false),
        "saved work toggle must update immediately"
    );
    assert!(
        !has_key(&rt, &body_key(&thread_id, &work_turn_id)),
        "work panel body should disappear when collapsed"
    );
    scroll_into_view(&mut rt, &clock, &mut t, &work_toggle);
    click_key_settled(&mut rt, &work_toggle, &clock, &mut t);
    assert_eq!(find_by_key(&rt, &work_toggle).expanded, Some(true));
    assert!(has_key(&rt, &body_key(&thread_id, &work_turn_id)));
    assert!(has_key(
        &rt,
        &work_item_key(&thread_id, &work_turn_id, "item-offscreen-work")
    ));
    assert!(
        all_text(&rt).contains("Offscreen saved tool result stays fresh when mounted."),
        "work body must render persisted tool output"
    );

    let artifact_root = format!("timeline-turn-{artifact_turn_id}");
    scroll_into_view(&mut rt, &clock, &mut t, &artifact_root);
    assert!(has_key(&rt, &artifact_root));
    let source_toggle = source_toggle_key(&thread_id, &artifact_turn_id, "art-offscreen");
    scroll_into_view(&mut rt, &clock, &mut t, &source_toggle);
    assert_eq!(find_by_key(&rt, &source_toggle).expanded, Some(false));
    click_key_settled(&mut rt, &source_toggle, &clock, &mut t);
    assert_eq!(
        find_by_key(&rt, &source_toggle).expanded,
        Some(true),
        "saved artifact source toggle must update immediately"
    );
    assert_eq!(
        find_by_key(
            &rt,
            &source_key(&thread_id, &artifact_turn_id, "art-offscreen")
        )
        .text
        .as_deref(),
        Some("Offscreen artifact source body")
    );
    let expand = expand_key(&thread_id, &artifact_turn_id, "art-offscreen");
    scroll_into_view(&mut rt, &clock, &mut t, &expand);
    click_key_settled(&mut rt, &expand, &clock, &mut t);
    assert_eq!(
        find_by_key(&rt, &expand).expanded,
        Some(true),
        "saved artifact expand toggle must update immediately"
    );
    assert!(has_key(
        &rt,
        &expanded_source_key(&thread_id, &artifact_turn_id, "art-offscreen")
    ));
    scroll_into_view(&mut rt, &clock, &mut t, &expand);
    click_key_settled(&mut rt, &expand, &clock, &mut t);
    assert_eq!(find_by_key(&rt, &expand).expanded, Some(false));
    assert!(!has_key(
        &rt,
        &expanded_source_key(&thread_id, &artifact_turn_id, "art-offscreen")
    ));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
}

#[test]
fn archived_live_artifact_row_toggles_stay_fresh_inside_cached_history() {
    let _guard = perf_guard();
    reset_saved_work_panels();
    reset_artifact_card_state();
    let clock = Arc::new(FakeClock::new(0.0));
    let (mut state, fixture) = fixture_state(clock.clone());
    let thread_id = fixture.thread_id.clone();
    let archived_turn_id = "turn-perf-archived-artifact";
    let archived = archived_live_artifact(&thread_id, archived_turn_id);
    state
        .unreconciled_terminal_turns
        .insert(thread_id.clone(), vec![archived]);
    let mut rt = render_state(&clock, state, false, DEFAULT_WINDOW_SIZE);
    let mut t = clock.now();
    let archived_root = format!("timeline-turn-{archived_turn_id}");
    scroll_into_view(&mut rt, &clock, &mut t, &archived_root);
    assert!(
        has_key(&rt, &archived_root),
        "archived live row must mount at the saved transcript tail"
    );
    assert!(
        all_text(&rt).contains("Archived artifact"),
        "archived artifact card renders"
    );
    let source_toggle = source_toggle_key(&thread_id, archived_turn_id, "art-archived");
    scroll_into_view(&mut rt, &clock, &mut t, &source_toggle);
    assert_eq!(find_by_key(&rt, &source_toggle).expanded, Some(false));
    click_key_settled(&mut rt, &source_toggle, &clock, &mut t);
    assert_eq!(
        find_by_key(&rt, &source_toggle).expanded,
        Some(true),
        "archived live artifact source toggle must not go stale"
    );
    assert_eq!(
        find_by_key(
            &rt,
            &source_key(&thread_id, archived_turn_id, "art-archived")
        )
        .text
        .as_deref(),
        Some("Archived live artifact source body")
    );
    let expand = expand_key(&thread_id, archived_turn_id, "art-archived");
    scroll_into_view(&mut rt, &clock, &mut t, &expand);
    click_key_settled(&mut rt, &expand, &clock, &mut t);
    assert_eq!(
        find_by_key(&rt, &expand).expanded,
        Some(true),
        "archived live artifact expand toggle must not go stale"
    );
    assert!(has_key(
        &rt,
        &expanded_source_key(&thread_id, archived_turn_id, "art-archived")
    ));
    scroll_into_view(&mut rt, &clock, &mut t, &expand);
    click_key_settled(&mut rt, &expand, &clock, &mut t);
    assert_eq!(find_by_key(&rt, &expand).expanded, Some(false));
    assert!(!has_key(
        &rt,
        &expanded_source_key(&thread_id, archived_turn_id, "art-archived")
    ));
    assert!(
        rt.stats.rebuilds > 0,
        "sanity check that the runtime rendered"
    );
    // Draft typing must still reuse the saved transcript structure even with archived rows.
    click_key(&mut rt, COMPOSER_INPUT_KEY, &clock, &mut t);
    reset_saved_build_counts();
    for ch in "archived rows keep the structure cached".chars() {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::default(),
        });
        advance(&mut rt, &clock, &mut t);
        assert_eq!(
            saved_transcript_build_count(),
            0,
            "archived row must not disable the saved transcript memo"
        );
    }
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
}

#[test]
fn same_id_snapshot_content_edit_refreshes_mounted_row_only() {
    let _guard = perf_guard();
    reset_saved_work_panels();
    reset_artifact_card_state();
    let clock = Arc::new(FakeClock::new(0.0));
    reset_saved_build_counts();
    let (mut rt, fixture) = render_fixture(&clock, false, DEFAULT_WINDOW_SIZE);
    let mut t = clock.now();
    assert_eq!(saved_transcript_build_count(), 1);
    let transcript_builds = saved_transcript_build_count();
    let row_builds = saved_row_build_count();
    let edited_text = "Same-ID edited answer content appears without a timeline rebuild.";
    rt.update(|state, _tx| {
        let snapshot = state.selected_snapshot.as_mut().expect("fixture snapshot");
        let turn = snapshot.turns.last_mut().expect("last fixture turn");
        let item = turn
            .items
            .iter_mut()
            .find(|item| item.kind == TurnItemKind::AgentMessage)
            .expect("fixture answer item");
        item.content.text = edited_text.to_owned();
    });
    for _ in 0..4 {
        advance(&mut rt, &clock, &mut t);
    }
    assert_eq!(
        saved_transcript_build_count(),
        transcript_builds,
        "same-ID content edit must keep the saved transcript structure memo"
    );
    assert!(
        saved_row_build_count() > row_builds,
        "same-ID content edit must rebuild the affected mounted row"
    );
    let tail_turn = format!("turn-{}-1000", fixture.thread_id);
    assert!(has_key(&rt, &format!("timeline-turn-{tail_turn}")));
    assert!(
        all_text(&rt).contains(edited_text),
        "same-ID changed answer content must render fresh"
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
}

#[test]
fn app_driven_idle_frames_are_zero_after_settle() {
    let _guard = perf_guard();
    views::work::reset_saved_work_panels();
    let clock = Arc::new(FakeClock::new(0.0));
    reset_saved_build_counts();
    let (mut rt, fixture) = render_fixture(&clock, false, DEFAULT_WINDOW_SIZE);
    let mut t = clock.now();
    for _ in 0..6 {
        advance(&mut rt, &clock, &mut t);
    }
    assert!(
        rt.state.turn_state.next_deadline().is_none(),
        "tail must be drained before idle measurement"
    );
    let commits = rt.stats.commits;
    let rebuilds = rt.stats.rebuilds;
    let layout_nodes = rt.stats.layout_nodes;
    let transcript_builds = saved_transcript_build_count();
    let row_builds = saved_row_build_count();
    for frame in 0..180 {
        advance(&mut rt, &clock, &mut t);
        assert!(
            rt.stats.commits == commits,
            "idle frame {frame} committed: {} -> {} wake={:?}",
            commits,
            rt.stats.commits,
            rt.next_wake()
        );
    }
    assert_eq!(
        rt.stats.rebuilds, rebuilds,
        "idle frames must not rerun the view"
    );
    assert_eq!(rt.stats.layout_nodes, layout_nodes);
    assert_eq!(saved_transcript_build_count(), transcript_builds);
    assert_eq!(saved_row_build_count(), row_builds);
    assert_eq!(rt.state.turn_state.next_deadline(), None);
    assert_eq!(rt.state.runtime.next_deadline(), None);
    println!(
        "PERF idle frames=180 commits_delta=0 saved_builds={transcript_builds} mounted_row_builds={row_builds} wake={:?}",
        rt.next_wake()
    );
    let _ = fixture;
}

#[test]
fn streaming_burst_keeps_every_character_and_then_settles() {
    let _guard = perf_guard();
    views::work::reset_saved_work_panels();
    let clock = Arc::new(FakeClock::new(0.0));
    reset_saved_build_counts();
    let (mut rt, fixture) = render_fixture(&clock, false, DEFAULT_WINDOW_SIZE);
    let mut t = clock.now();
    assert_eq!(live_item_text(&rt, &fixture), fixture.tail_initial);
    let deltas = fixture.burst_deltas();
    assert!(deltas.len() >= 100);
    let expected = fixture.expected_tail_after_burst();
    let started = Instant::now();
    rt.update(|state, _tx| {
        let thread_id = state.selected_thread_id.clone().unwrap();
        let mut seq = 100u64;
        for delta in &deltas {
            let delta_event = TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
                envelope: ItemEnvelope {
                    thread_id: thread_id.clone(),
                    turn_id: "turn-perf-live".to_owned(),
                    item_id: "item-perf-live".to_owned(),
                },
                delta: delta.clone(),
            });
            assert!(state.turn_state.apply_event(&thread_id, seq, &delta_event));
            seq += 1;
        }
        let completed = TurnEvent::TurnCompleted(TurnCompletedEvent {
            envelope: TurnEnvelope {
                thread_id: thread_id.clone(),
                turn_id: "turn-perf-live".to_owned(),
            },
            status: TurnCompletionStatus::Completed,
            usage: None,
            error: None,
        });
        assert!(state.turn_state.apply_event(&thread_id, seq, &completed));
    });
    let queue_ms = started.elapsed().as_secs_f64() * 1000.0;
    let mut burst_ms = Vec::new();
    let mut observed_prefix = false;
    let mut completed_frame = None;
    for frame in 0..24 {
        let frame_started = Instant::now();
        advance(&mut rt, &clock, &mut t);
        burst_ms.push(frame_started.elapsed().as_secs_f64() * 1000.0);
        let current = live_item_text(&rt, &fixture);
        if current.len() > fixture.tail_initial.len() && expected.starts_with(&current) {
            observed_prefix = true;
        }
        if current == expected {
            completed_frame = Some(frame + 1);
            break;
        }
    }
    let completed_frame =
        completed_frame.expect("completion drain barrier must settle within bounded frames");
    let final_text = live_item_text(&rt, &fixture);
    assert_eq!(
        final_text, expected,
        "burst text must be intact and ordered"
    );
    assert!(
        observed_prefix,
        "paced output should release a prefix of the burst"
    );
    assert!(
        completed_frame <= 10,
        "8-frame drain barrier plus settle must finish promptly, got {completed_frame}"
    );
    let live = rt
        .state
        .turn_state
        .turn(&fixture.thread_id)
        .expect("live turn remains for review");
    assert_eq!(
        live.status,
        anvil_client::protocol::api::TurnStatus::Completed
    );
    let text = all_text(&rt);
    assert!(
        text.contains("Segment 120 keeps its exact order and text after the burst."),
        "last burst chunk must be rendered"
    );
    assert!(has_key(&rt, "timeline-turn-turn-thread-perf-long-1000"));
    assert!(has_key(&rt, "timeline-turn-turn-perf-live"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
    assert!(rt.duplicate_keys().is_empty(), "{:?}", rt.duplicate_keys());
    for _ in 0..8 {
        advance(&mut rt, &clock, &mut t);
    }
    let commits = rt.stats.commits;
    for _ in 0..30 {
        advance(&mut rt, &clock, &mut t);
    }
    assert_eq!(
        rt.stats.commits, commits,
        "completed burst must settle to idle"
    );
    let mean = burst_ms.iter().sum::<f64>() / burst_ms.len() as f64;
    let max = burst_ms.iter().copied().fold(0.0_f64, f64::max);
    println!(
        "PERF burst chunks={} queue_ms={queue_ms:.3} drain_frames={completed_frame} frame_mean_ms={mean:.3} frame_max_ms={max:.3} text_chars={} intact=true",
        deltas.len(),
        final_text.len()
    );
}
