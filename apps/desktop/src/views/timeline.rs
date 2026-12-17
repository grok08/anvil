//! Selected conversation timeline: ordered active path, loading/error/empty states, independent
//! per-scope scroll positions, follow-at-bottom and anchored composer.

use std::collections::HashMap;

use anvil_client::protocol::api::{ThreadSnapshot, TurnRecord, TurnStatus};
use rune::tok::type_;
use rune::{Cx, El, ScrollPos, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, CONTENT_MAX_WIDTH, LoadState};
use crate::theme::{AnvilKit, AnvilTokens};
use crate::turn::{LiveTurn, PendingTurn};
use crate::views::{answer, composer};

/// Result of resolving `active_path_turn_ids` against the snapshot's turn map.
#[derive(Debug)]
pub struct ActivePathResolution<'a> {
    pub turns: Vec<&'a TurnRecord>,
    pub missing_ids: Vec<String>,
}

/// Resolves the ordered active path strictly in `active_path_turn_ids` order, skipping turns
/// that are not on the path and reporting IDs that have no matching turn record.
pub fn resolve_active_path(snapshot: &ThreadSnapshot) -> ActivePathResolution<'_> {
    let mut by_id: HashMap<&str, &TurnRecord> = HashMap::with_capacity(snapshot.turns.len());
    for turn in &snapshot.turns {
        by_id.insert(turn.id.as_str(), turn);
    }
    let mut turns = Vec::with_capacity(snapshot.active_path_turn_ids.len());
    let mut missing_ids = Vec::new();
    for turn_id in &snapshot.active_path_turn_ids {
        match by_id.get(turn_id.as_str()) {
            Some(turn) => turns.push(*turn),
            None => missing_ids.push(turn_id.clone()),
        }
    }
    ActivePathResolution { turns, missing_ids }
}

fn sanitize_scope(scope: &str) -> String {
    let mut safe = String::with_capacity(scope.len());
    for ch in scope.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    safe.trim_matches('-').to_owned()
}

/// Stable element key for the read-only reconciliation retry action.
pub const RECONCILE_RETRY_KEY: &str = "timeline-reconcile-retry";
/// Stable element key for the active conversation/scope transcript scroll viewport.
pub fn scroll_key_for_scope(scope: &str) -> String {
    let safe = sanitize_scope(scope);
    if safe.is_empty() {
        "timeline-scroll-default".to_owned()
    } else {
        format!("timeline-scroll-{safe}")
    }
}

fn empty_conversation(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    detail_override: Option<&str>,
) -> El {
    let detail = match detail_override {
        Some(detail) => detail.to_owned(),
        None => "Local new chat · no server thread is created until the first send.".to_owned(),
    };
    let project_name = state
        .selected_project_id
        .as_deref()
        .map(|project_id| {
            state
                .projects
                .as_deref()
                .and_then(|projects| projects.iter().find(|project| project.id == project_id))
                .map(|project| project.name.clone())
                .unwrap_or_else(|| project_id.to_owned())
        })
        .unwrap_or_else(|| "All threads".to_owned());

    let mut starters = col()
        .key("timeline-starters")
        .role("group")
        .label("Starter prompts")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!(
                "Project scope: {project_name} · {}",
                if state.selected_thread_id.is_none() {
                    "local draft"
                } else {
                    "active conversation"
                }
            ))
            .key("timeline-empty-project-scope")
            .font(kit.ty.caption())
            .color(tokens.muted_foreground)
            .truncate()
            .w_full(),
        )
        .child(
            text("Start with an example")
                .key("timeline-starters-heading")
                .font(kit.ty.caption())
                .color(kit.c.text_muted),
        );
    for (index, starter) in composer::STARTER_PROMPTS.iter().enumerate() {
        starters = starters.child(composer::starter_card(index, starter, kit, tokens));
    }

    let show_local_new_chat = state.selected_thread_id.is_none();
    let mut body = col()
        .key("timeline-empty")
        .role("region")
        .label("Empty conversation")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(10.0)
        .child(
            text("What are you working on?")
                .key("timeline-empty-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text("Explore a question, compare ideas, or bring a draft.")
                .key("timeline-empty-subtitle")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        );
    if show_local_new_chat {
        body = body.child(
            text(detail)
                .key("new-chat-status")
                .font(kit.ty.caption())
                .color(kit.c.text_faint)
                .wrap()
                .w_full(),
        );
    } else if let Some(detail) = detail_override {
        body = body.child(
            text(detail)
                .key("timeline-empty-detail")
                .font(kit.ty.caption())
                .color(kit.c.text_faint)
                .wrap()
                .w_full(),
        );
    }
    body.child(starters)
}

fn loading_view(thread_id: &str, scope: &str, kit: &Kit) -> El {
    col()
        .key(format!("timeline-loading-{scope}"))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!("Loading conversation {thread_id}…"))
                .key("snapshot-status")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn error_view(thread_id: &str, scope: &str, error: &str, kit: &Kit) -> El {
    col()
        .key(format!("timeline-error-{scope}"))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!("Conversation {thread_id}"))
                .key("workspace-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!("Unable to load conversation {thread_id}: {error}"))
                .key("snapshot-error")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        )
}

fn not_loaded_view(thread_id: &str, scope: &str, kit: &Kit) -> El {
    col()
        .key(format!("timeline-not-loaded-{scope}"))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!("Conversation {thread_id}"))
                .key("workspace-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!("Conversation {thread_id} is not loaded."))
                .key("snapshot-status")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn snapshot_view(
    state: &AppState,
    snapshot: &ThreadSnapshot,
    live_turn: Option<&LiveTurn>,
    pending_turn: Option<&PendingTurn>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let resolution = resolve_active_path(snapshot);
    let mut content = col()
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(snapshot.thread.title.clone())
                .key("snapshot-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );
    if !resolution.missing_ids.is_empty() {
        content = content.child(
            text(format!(
                "{} active-path {} could not be loaded and {} skipped.",
                resolution.missing_ids.len(),
                if resolution.missing_ids.len() == 1 {
                    "turn"
                } else {
                    "turns"
                },
                if resolution.missing_ids.len() == 1 {
                    "was"
                } else {
                    "were"
                }
            ))
            .key("timeline-path-notice")
            .role("status")
            .font(kit.ty.caption())
            .color(tokens.warning)
            .wrap()
            .w_full(),
        );
    }
    let has_live = live_turn.is_some() || pending_turn.is_some();
    let archived: Vec<&LiveTurn> = state
        .unreconciled_terminal_turns
        .get(&snapshot.thread.id)
        .map(|turns| {
            turns
                .iter()
                .filter(|turn| {
                    live_turn.is_none_or(|live| live.turn_id != turn.turn_id)
                        && !snapshot.turns.iter().any(|saved| {
                            saved.id == turn.turn_id && saved.status != TurnStatus::Running
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    let archived_ids: Vec<&str> = archived.iter().map(|turn| turn.turn_id.as_str()).collect();
    let persisted: Vec<_> = resolution
        .turns
        .into_iter()
        .filter(|turn| {
            live_turn.is_none_or(|live| live.turn_id != turn.id)
                && !archived_ids.contains(&turn.id.as_str())
        })
        .collect();
    let pending_turn = pending_turn.filter(|_| {
        !state.active_streams.values().any(|binding| {
            binding.thread_id == snapshot.thread.id
                && persisted
                    .iter()
                    .any(|turn| turn.client_message_id == binding.client_message_id)
        })
    });
    let last_turn_id = if pending_turn.is_some() {
        None
    } else if let Some(live) = live_turn {
        Some(live.turn_id.clone())
    } else {
        archived
            .last()
            .map(|live| live.turn_id.clone())
            .or_else(|| persisted.last().map(|turn| turn.id.clone()))
    };
    if persisted.is_empty() && archived.is_empty() && !has_live {
        content = content.child(empty_conversation(
            state,
            kit,
            tokens,
            Some("No turns in the active conversation yet."),
        ));
    } else {
        for turn in persisted {
            let is_last = last_turn_id.as_deref() == Some(turn.id.as_str());
            content = content.child(answer::view(state, turn, is_last, kit, tokens));
        }
        for turn in archived {
            let is_last = last_turn_id.as_deref() == Some(turn.turn_id.as_str());
            content = content.child(answer::live_view(state, turn, is_last, kit, tokens));
        }
        if let Some(live) = live_turn {
            let is_last = last_turn_id.as_deref() == Some(live.turn_id.as_str());
            content = content.child(answer::live_view(state, live, is_last, kit, tokens));
        }
        if let Some(pending) = pending_turn {
            content = content.child(answer::pending_view(pending, kit, tokens));
        }
    }
    content
}

fn live_only_view(
    state: &AppState,
    thread_id: &str,
    live_turn: Option<&LiveTurn>,
    pending_turn: Option<&PendingTurn>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let title = state
        .threads
        .as_deref()
        .and_then(|threads| threads.iter().find(|thread| thread.id == thread_id))
        .map(|thread| thread.title.clone())
        .unwrap_or_else(|| format!("Conversation {thread_id}"));
    let mut content = col()
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(title)
                .key("snapshot-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );
    let archived: Vec<&LiveTurn> = state
        .unreconciled_terminal_turns
        .get(thread_id)
        .map(|turns| {
            turns
                .iter()
                .filter(|turn| live_turn.is_none_or(|live| live.turn_id != turn.turn_id))
                .collect()
        })
        .unwrap_or_default();
    let last_turn_id = if pending_turn.is_some() {
        None
    } else if let Some(live) = live_turn {
        Some(live.turn_id.clone())
    } else {
        archived.last().map(|live| live.turn_id.clone())
    };
    for turn in archived {
        let is_last = last_turn_id.as_deref() == Some(turn.turn_id.as_str());
        content = content.child(answer::live_view(state, turn, is_last, kit, tokens));
    }
    if let Some(live) = live_turn {
        let is_last = last_turn_id.as_deref() == Some(live.turn_id.as_str());
        content = content.child(answer::live_view(state, live, is_last, kit, tokens));
    }
    if let Some(pending) = pending_turn {
        content = content.child(answer::pending_view(pending, kit, tokens));
    }
    content
}

/// Builds the selected conversation workspace main pane with anchored composer and scroll state.
pub fn view(state: &AppState, _cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let scope = state.timeline_scope();
    let scroll_key = scroll_key_for_scope(&scope);
    let scroll_state = state.timeline_scroll.get(&scope);
    let follow_bottom = scroll_state.follow_bottom;

    let selected_thread = state.selected_thread_id.as_deref();
    let active_snapshot = selected_thread.and_then(|thread_id| {
        state
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
    });

    let live_turn = selected_thread.and_then(|thread_id| state.turn_state.turn(thread_id));
    let pending_turn =
        selected_thread.and_then(|thread_id| state.turn_state.pending_turn(thread_id));

    let content = match (selected_thread, active_snapshot) {
        (None, _) => empty_conversation(state, &kit, &tokens, None),
        (Some(_thread_id), Some(snapshot)) => {
            snapshot_view(state, snapshot, live_turn, pending_turn, &kit, &tokens)
        }
        (Some(thread_id), None) if live_turn.is_some() || pending_turn.is_some() => {
            live_only_view(state, thread_id, live_turn, pending_turn, &kit, &tokens)
        }
        (Some(thread_id), None) => match &state.snapshot_status {
            LoadState::Loading => loading_view(thread_id, &scope, &kit),
            LoadState::Failed(error) => error_view(thread_id, &scope, &error.message, &kit),
            LoadState::Idle | LoadState::Ready => not_loaded_view(thread_id, &scope, &kit),
        },
    };
    let mut content = content;
    if let Some(error) = state.stop_error.as_deref() {
        content = col()
            .key(format!("timeline-stop-error-wrap-{scope}"))
            .w_full()
            .max_w(CONTENT_MAX_WIDTH)
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(
                text(format!("Stop failed: {error}"))
                    .key("timeline-stop-error")
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full(),
            )
            .child(content);
    }
    let reconcile_blocked = state.is_reconcile_blocked_for_selected();
    if let Some(error) = state.branch_error.as_deref() {
        content = col()
            .key(format!("timeline-branch-error-wrap-{scope}"))
            .w_full()
            .max_w(CONTENT_MAX_WIDTH)
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(
                text(error)
                    .key("timeline-branch-error")
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full(),
            )
            .child(content);
    }
    let content = if let Some(error) = state.send_error.as_deref() {
        let mut error_block = col().w_full().min_w(0.0).gap(6.0).child(
            text(format!("Send failed: {error}"))
                .key("timeline-send-error")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
        if reconcile_blocked {
            let reconcile_pending = state.retiring_writes.contains_key(&state.draft_key())
                || state
                    .pending_reconciliations
                    .values()
                    .any(|request| request.scope_key == state.draft_key());
            let description = if reconcile_pending {
                "Waiting for the server state check to finish"
            } else {
                "Re-read server state without resending the message"
            };
            let mut retry = el()
                .key(RECONCILE_RETRY_KEY)
                .role("button")
                .label("Retry server check")
                .description(description)
                .px(10.0)
                .py(5.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_button_neutral)
                .border(1.0, kit.c.border_strong);
            if reconcile_pending {
                retry = retry.disabled(true).focusable(false);
            } else {
                retry = retry
                    .focusable(true)
                    .tab_always(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, kit.c.border_focus)
                    .on_press(|state: &mut AppState, _tx: &mut Tx| {
                        state.retry_reconciliation_for_selected();
                    });
            }
            error_block = error_block.child(
                retry.child(
                    text("Retry server check")
                        .font(kit.ty.small_medium)
                        .color(tokens.foreground)
                        .truncate(),
                ),
            );
        }
        col()
            .key(format!("timeline-error-wrap-{scope}"))
            .w_full()
            .max_w(CONTENT_MAX_WIDTH)
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(error_block)
            .child(content)
    } else {
        content
    };

    let restore_store = state.timeline_scroll.clone();
    let restore_scope = scope.clone();
    let restore_key = scroll_key.clone();
    let is_ready_content = selected_thread.is_none() || active_snapshot.is_some();
    let content = if is_ready_content {
        content.key(format!("timeline-ready-{scope}")).on_mount(
            move |_state: &mut AppState, tx: &mut Tx| {
                restore_store.restore_if_pending(&restore_scope, &restore_key, tx);
            },
        )
    } else {
        content
    };

    let observer_store = state.timeline_scroll.clone();
    let observer_scope = scope.clone();
    let at_bottom_store = state.timeline_scroll.clone();
    let at_bottom_scope = scope.clone();
    let scroller = col()
        .key(scroll_key.clone())
        .role("region")
        .label("Conversation transcript")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec {
            stick_bottom: follow_bottom,
        })
        .on_at_bottom(move |_state: &mut AppState, at_bottom: bool| {
            at_bottom_store.set_at_bottom(&at_bottom_scope, at_bottom);
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            observer_store.record_offset(&observer_scope, pos.offset[1]);
        })
        .padding(16.0)
        .items_center()
        .child(content);

    let show_jump = !scroll_state.follow_bottom && !scroll_state.at_bottom;
    let jump_scope = scope.clone();
    let jump_key = scroll_key.clone();
    let jump_row = row()
        .key("timeline-jump-row")
        .w_full()
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .pb(4.0)
        .items_center()
        .justify_end()
        .child(
            el().key("timeline-jump-latest")
                .role("button")
                .label("Jump to latest")
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .px(12.0)
                .py(6.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_accent)
                .border(1.0, kit.c.border_strong)
                .on_press(move |state: &mut AppState, tx: &mut Tx| {
                    state.timeline_scroll.request_follow(&jump_scope);
                    tx.scroll_to_bottom_instant(&jump_key);
                })
                .child(
                    text("Jump to latest")
                        .font(kit.ty.small_medium)
                        .color(kit.c.submit_fg)
                        .truncate(),
                ),
        );

    let mut root = col()
        .key("timeline-main")
        .role("region")
        .label("Conversation workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .fill(kit.c.bg_base)
        .child(scroller);
    if show_jump {
        root = root.child(jump_row);
    }
    root.child(composer::view(state, &kit, &tokens))
}
