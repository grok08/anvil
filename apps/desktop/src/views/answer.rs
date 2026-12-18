//! Basic turn transcript rendering for the selected conversation timeline.
//!
//! Rich Markdown, citations, work grouping and answer actions arrive in later phases. This module
//! keeps the first transcript bounded, accessible and readable while preserving turn/item keys
//! and visible status/error information.

use anvil_client::dag::{BranchInfo, branch_info};
use anvil_client::protocol::api::{TurnRecord, TurnStatus};
use anvil_client::protocol::events::{TokenUsage, ToolApprovalDecision, TurnItemKind};
use rune::{El, col, el, row, text};
use rune_kit::{CopyButton, Kit};

use crate::app::{AppState, CONTENT_MAX_WIDTH};
use crate::theme::AnvilTokens;
use crate::turn::{LiveTurn, PendingApproval, PendingTurn};

fn action_prefix(thread_id: &str, turn_id: &str) -> String {
    format!(
        "answer-{}",
        crate::views::markdown::item_key_for(thread_id, turn_id, "actions")
    )
}

/// Stable scoped key for one answer's action row.
pub fn action_row_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-row", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for the answer-level copy control and its confirmation state.
pub fn answer_copy_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-copy", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for the recorded answer model.
pub fn model_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-model", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for recorded provider escalation information.
pub fn escalation_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-escalation", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for answer token usage.
pub fn usage_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-usage", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for the answer completion/interruption/failure status.
pub fn action_status_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-status", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for the retry intent on an interrupted or failed answer.
pub fn retry_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-retry", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for one answer's sibling branch position group.
pub fn branch_group_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-branch", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for selecting the previous sibling branch.
pub fn branch_prev_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-branch-prev", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for the one-based sibling branch position/count.
pub fn branch_counter_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-branch-position", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for selecting the next sibling branch.
pub fn branch_next_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-branch-next", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for choosing this answer as the next message's parent.
pub fn branch_from_here_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-branch-from-here", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for forking the conversation from this answer.
pub fn fork_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-fork", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for a fork request's pending/error status line.
pub fn fork_status_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-fork-status", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for opening the model comparison split view from this answer.
pub fn compare_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-compare", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for one answer's follow-up suggestion group.
pub fn followups_group_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-followups", action_prefix(thread_id, turn_id))
}

/// Stable scoped key for one follow-up suggestion button by received index.
pub fn followup_key(thread_id: &str, turn_id: &str, index: usize) -> String {
    format!("{}-followup-{index}", action_prefix(thread_id, turn_id))
}

fn format_count(value: u32) -> String {
    let raw = value.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    let len = raw.len();
    for (index, ch) in raw.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn usage_label(usage: &TokenUsage) -> String {
    let mut label = format!(
        "Tokens: {} in · {} out",
        format_count(usage.input_tokens),
        format_count(usage.output_tokens)
    );
    if let Some(reasoning) = usage.reasoning_tokens.filter(|value| *value > 0) {
        label.push_str(&format!(" · {} reasoning", format_count(reasoning)));
    }
    label
}

fn status_label(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Running => "Responding",
        TurnStatus::Completed => "Completed",
        TurnStatus::Interrupted => "Interrupted",
        TurnStatus::Failed => "Failed",
    }
}

fn status_color(status: TurnStatus, kit: &Kit, tokens: &AnvilTokens) -> rune::Color {
    match status {
        TurnStatus::Running => tokens.brand,
        TurnStatus::Completed => kit.c.success.fg,
        TurnStatus::Interrupted => tokens.warning,
        TurnStatus::Failed => kit.c.danger.fg,
    }
}

struct ActionRowData<'a> {
    thread_id: &'a str,
    turn_id: &'a str,
    status: TurnStatus,
    streaming: bool,
    answer_text: &'a str,
    model_id: Option<&'a str>,
    escalated_from: Option<&'a str>,
    usage: Option<&'a TokenUsage>,
    retry_prompt: Option<&'a str>,
    followups: &'a [String],
    branch_info: Option<BranchInfo>,
    comparison_eligible: bool,
}

#[allow(clippy::too_many_arguments)]
fn branch_nav_button(
    thread_id: &str,
    key: String,
    label: &'static str,
    text_label: &'static str,
    enabled: bool,
    description: String,
    sibling_turn_id: Option<String>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .description(description)
        .px(6.0)
        .py(2.0)
        .radius(kit.radius.md)
        .fill(if enabled {
            kit.c.bg_button_neutral
        } else {
            kit.c.surface_disabled
        })
        .border(1.0, kit.c.border_base);
    if enabled {
        let thread = thread_id.to_owned();
        let sibling = sibling_turn_id.unwrap_or_default();
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(move |state: &mut AppState| {
                state.select_sibling_branch(&thread, &sibling);
            });
    } else {
        button = button.disabled(true).focusable(false);
    }
    button.child(
        text(text_label)
            .font(kit.ty.caption())
            .color(if enabled {
                kit.c.text_base
            } else {
                tokens.text_secondary
            })
            .truncate(),
    )
}

fn render_action_row(
    data: ActionRowData<'_>,
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let prefix = action_prefix(data.thread_id, data.turn_id);
    let mut action = col()
        .key(action_row_key(data.thread_id, data.turn_id))
        .role("group")
        .label("Answer actions")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base);

    if let Some(model) = data.model_id.filter(|model| !model.trim().is_empty()) {
        action = action.child(
            text(format!("Model: {model}"))
                .key(model_key(data.thread_id, data.turn_id))
                .description(format!("Response model: {model}"))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(from) = data.escalated_from.filter(|model| !model.trim().is_empty()) {
        action = action.child(
            text(format!("Escalated from {from}"))
                .key(escalation_key(data.thread_id, data.turn_id))
                .description(format!("Provider escalation from {from}"))
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(usage) = data.usage {
        let label = usage_label(usage);
        action = action.child(
            text(label.clone())
                .key(usage_key(data.thread_id, data.turn_id))
                .description(format!("Token usage: {label}"))
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    let status_word = status_label(data.status);
    let mut controls = row()
        .key(format!("{prefix}-controls"))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .child(
            text(status_word)
                .key(action_status_key(data.thread_id, data.turn_id))
                .role("status")
                .description(format!("Answer status: {status_word}"))
                .font(kit.ty.small_medium)
                .color(status_color(data.status, kit, tokens))
                .truncate(),
        );

    let branch_blocked = state.branch_switch_blocked_reason(data.thread_id);
    if let Some(info) = data.branch_info.as_ref() {
        let blocked = branch_blocked;
        let prev_sibling = (info.index > 0).then(|| info.sibling_turn_ids[info.index - 1].clone());
        let next_sibling = (info.index + 1 < info.count
            && info.index + 1 < info.sibling_turn_ids.len())
        .then(|| info.sibling_turn_ids[info.index + 1].clone());
        let prev_enabled = prev_sibling.is_some() && blocked.is_none();
        let next_enabled = next_sibling.is_some() && blocked.is_none();
        let disabled_reason = blocked
            .map(|reason| format!("{reason}."))
            .unwrap_or_else(|| "No sibling branch in that direction.".to_owned());
        let position = format!("{} / {}", info.index + 1, info.count);
        let position_label = format!("Branch {} of {}", info.index + 1, info.count);
        let group = row()
            .key(branch_group_key(data.thread_id, data.turn_id))
            .role("group")
            .label(position_label.clone())
            .description("Sibling branches share the same parent turn")
            .items_center()
            .gap(2.0)
            .px(3.0)
            .py(1.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_base)
            .border(1.0, kit.c.border_base)
            .child(branch_nav_button(
                data.thread_id,
                branch_prev_key(data.thread_id, data.turn_id),
                "Previous branch",
                "Prev",
                prev_enabled,
                if prev_enabled {
                    "Switch to the previous sibling branch and its latest replies".to_owned()
                } else if blocked.is_some() {
                    disabled_reason.clone()
                } else {
                    "Already at the first sibling branch".to_owned()
                },
                prev_sibling,
                kit,
                tokens,
            ))
            .child(
                text(position)
                    .key(branch_counter_key(data.thread_id, data.turn_id))
                    .description(position_label)
                    .font(kit.ty.mono)
                    .color(kit.c.text_muted)
                    .truncate(),
            )
            .child(branch_nav_button(
                data.thread_id,
                branch_next_key(data.thread_id, data.turn_id),
                "Next branch",
                "Next",
                next_enabled,
                if next_enabled {
                    "Switch to the next sibling branch and its latest replies".to_owned()
                } else if blocked.is_some() {
                    disabled_reason
                } else {
                    "Already at the last sibling branch".to_owned()
                },
                next_sibling,
                kit,
                tokens,
            ));
        controls = controls.child(group);
    }

    if !data.streaming && !data.answer_text.is_empty() {
        let copy_key = answer_copy_key(data.thread_id, data.turn_id);
        let copy_state = state
            .answer_copy_states
            .get(&copy_key)
            .cloned()
            .unwrap_or_default();
        let lens_key = copy_key.clone();
        let copy_button = CopyButton::new(data.answer_text.to_owned())
            .show_label(true)
            .label("Copy answer")
            .copied_label("Copied")
            .help("Copy the raw Markdown answer to the clipboard")
            .bind(&copy_state, move |state: &mut AppState| {
                state.answer_copy_state(&lens_key)
            })
            .build(kit)
            .key(copy_key)
            .press_on_return();
        controls = controls.child(copy_button);
    }

    if let Some(prompt) = data.retry_prompt.filter(|prompt| !prompt.trim().is_empty()) {
        let thread = data.thread_id.to_owned();
        let prompt = prompt.to_owned();
        let retry = el()
            .key(retry_key(data.thread_id, data.turn_id))
            .role("button")
            .label("Try again")
            .description("Retry this turn by resending its original prompt")
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_button_neutral)
            .border(1.0, kit.c.border_strong)
            .on_press(move |state: &mut AppState| {
                state.retry_turn_prompt(&thread, &prompt);
            })
            .child(
                text("Try again")
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            );
        controls = controls.child(retry);
    }

    if !data.streaming && !data.turn_id.is_empty() {
        let thread = data.thread_id.to_owned();
        let turn = data.turn_id.to_owned();
        let enabled = branch_blocked.is_none();
        let mut branch = el()
            .key(branch_from_here_key(data.thread_id, data.turn_id))
            .role("button")
            .label("Branch from here")
            .description(if let Some(reason) = branch_blocked {
                format!("{reason}.")
            } else {
                "Use this answer as the parent of the next message".to_owned()
            })
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(if enabled {
                kit.c.bg_button_neutral
            } else {
                kit.c.surface_disabled
            })
            .border(1.0, kit.c.border_base);
        if enabled {
            branch = branch
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .on_press(move |state: &mut AppState| {
                    state.branch_from_turn(&thread, &turn);
                });
        } else {
            branch = branch.disabled(true).focusable(false);
        }
        controls = controls.child(
            branch.child(
                text("Branch from here")
                    .font(kit.ty.small_medium)
                    .color(if enabled {
                        kit.c.text_base
                    } else {
                        tokens.text_secondary
                    })
                    .truncate(),
            ),
        );
    }

    if !data.streaming && !data.turn_id.is_empty() {
        let thread = data.thread_id.to_owned();
        let turn = data.turn_id.to_owned();
        let enabled = !state.fork_in_flight_for(data.thread_id);
        let mut fork = el()
            .key(fork_key(data.thread_id, data.turn_id))
            .role("button")
            .label("Fork as a new chat")
            .description(if enabled {
                "Copy this conversation up to here into a separate chat, leaving this one untouched"
            } else {
                "Waiting for the current fork to finish"
            })
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(if enabled {
                kit.c.bg_button_neutral
            } else {
                kit.c.surface_disabled
            })
            .border(1.0, kit.c.border_base);
        if enabled {
            fork = fork
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .on_press(move |state: &mut AppState| {
                    state.fork_from_turn(&thread, &turn);
                });
        } else {
            fork = fork.disabled(true).focusable(false);
        }
        controls = controls.child(
            fork.child(
                text("Fork as a new chat")
                    .font(kit.ty.small_medium)
                    .color(if enabled {
                        kit.c.text_base
                    } else {
                        tokens.text_secondary
                    })
                    .truncate(),
            ),
        );
    }

    if data.comparison_eligible {
        let thread = data.thread_id.to_owned();
        let turn = data.turn_id.to_owned();
        let blocked = state.comparison_blocked_reason(data.thread_id, data.turn_id);
        let enabled = blocked.is_none();
        let description = if let Some(reason) = blocked {
            format!("{reason}.")
        } else if state.comparison.open
            && state.comparison.thread_id.as_deref() == Some(data.thread_id)
            && state.comparison.original_turn_id.as_deref() == Some(data.turn_id)
        {
            "The model comparison split view is open for this answer.".to_owned()
        } else {
            "Open a split view and run one candidate model from this prompt with read-only memory"
                .to_owned()
        };
        let trigger_scope = action_row_key(data.thread_id, data.turn_id);
        let trigger_key = compare_key(data.thread_id, data.turn_id);
        let mut compare = el()
            .key(trigger_key.clone())
            .role("button")
            .label("Compare with another model")
            .description(description)
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(if enabled {
                kit.c.bg_button_neutral
            } else {
                kit.c.surface_disabled
            })
            .border(1.0, kit.c.border_base);
        if enabled {
            compare = compare
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .on_press(move |state: &mut AppState| {
                    state.open_comparison(
                        &thread,
                        &turn,
                        Some(trigger_scope.clone()),
                        Some(trigger_key.clone()),
                    );
                });
        } else {
            compare = compare.disabled(true).focusable(false);
        }
        controls = controls.child(
            compare.child(
                text("Compare")
                    .font(kit.ty.small_medium)
                    .color(if enabled {
                        kit.c.text_base
                    } else {
                        tokens.text_secondary
                    })
                    .truncate(),
            ),
        );
    }
    action = action.child(controls);

    if !data.streaming && !data.turn_id.is_empty() {
        if state.fork_pending_for_turn(data.thread_id, data.turn_id) {
            action = action.child(
                text("Forking conversation…")
                    .key(fork_status_key(data.thread_id, data.turn_id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.text_accent)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        } else if let Some(error) = state.fork_error_for_turn(data.thread_id, data.turn_id) {
            action = action.child(
                text(error)
                    .key(fork_status_key(data.thread_id, data.turn_id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        }
    }

    if data
        .followups
        .iter()
        .any(|suggestion| !suggestion.trim().is_empty())
    {
        let mut list = col()
            .key(format!("{prefix}-followups-list"))
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        for (index, suggestion) in data.followups.iter().enumerate() {
            if suggestion.trim().is_empty() {
                continue;
            }
            let press_text = suggestion.clone();
            list = list.child(
                el().key(followup_key(data.thread_id, data.turn_id, index))
                    .role("button")
                    .label(suggestion.clone())
                    .description("Send this follow-up through the composer")
                    .focusable(true)
                    .tab_always(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, kit.c.border_focus)
                    .w_full()
                    .min_w(0.0)
                    .px(8.0)
                    .py(5.0)
                    .radius(kit.radius.md)
                    .fill(kit.c.bg_button_neutral)
                    .border(1.0, kit.c.border_base)
                    .on_press(move |state: &mut AppState| {
                        state.activate_followup(&press_text);
                    })
                    .child(
                        text(suggestion.clone())
                            .font(kit.ty.ui)
                            .color(kit.c.text_base)
                            .wrap()
                            .w_full()
                            .min_w(0.0),
                    ),
            );
        }
        action = action.child(
            col()
                .key(followups_group_key(data.thread_id, data.turn_id))
                .role("group")
                .label("Follow-up suggestions")
                .w_full()
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text("Follow-up suggestions")
                        .key(format!("{prefix}-followups-label"))
                        .font(kit.ty.caption())
                        .color(kit.c.text_muted)
                        .truncate()
                        .w_full(),
                )
                .child(list),
        );
    }

    action
}

fn retry_prompt_for(
    state: &AppState,
    thread_id: &str,
    prompt: &str,
    status: TurnStatus,
    streaming: bool,
    is_last: bool,
) -> Option<String> {
    let terminal_retry = matches!(status, TurnStatus::Interrupted | TurnStatus::Failed);
    let prompt = prompt.trim();
    (terminal_retry
        && is_last
        && !streaming
        && !prompt.is_empty()
        && state.selected_thread_id.as_deref() == Some(thread_id)
        && !state.is_selected_streaming()
        && !state.submission_busy_for_selected()
        && !state.is_reconcile_blocked_for_selected()
        && !state.draft.is_composing())
    .then(|| prompt.to_owned())
}

fn status_line(turn: &TurnRecord, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    if let Some(error) = &turn.error {
        return Some(
            text(format!("Error ({}): {}", error.code, error.message))
                .key(format!("timeline-turn-error-{}", turn.id))
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }
    let (label, color) = match turn.status {
        TurnStatus::Completed => return None,
        TurnStatus::Running => ("Turn running…".to_owned(), kit.c.text_accent),
        TurnStatus::Interrupted => ("Turn interrupted".to_owned(), tokens.warning),
        TurnStatus::Failed => ("Turn failed".to_owned(), kit.c.danger.fg),
    };
    Some(
        text(label)
            .key(format!("timeline-turn-status-{}", turn.id))
            .role("status")
            .font(kit.ty.caption())
            .color(color)
            .wrap()
            .w_full(),
    )
}

/// Renders one active-path turn: the user's text, basic answer items, visible status/error and
/// the answer action row.
pub fn view(
    state: &AppState,
    turn: &TurnRecord,
    is_last: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut answer_items: Vec<_> = turn
        .items
        .iter()
        .filter(|item| item.kind == TurnItemKind::AgentMessage)
        .collect();
    answer_items.sort_by_key(|item| item.seq);
    let answer_text: String = answer_items
        .iter()
        .map(|item| item.content.text.as_str())
        .collect();
    let streaming = turn.status == TurnStatus::Running;
    let retry_prompt = retry_prompt_for(
        state,
        &turn.thread_id,
        &turn.user_text,
        turn.status,
        streaming,
        is_last,
    );
    let mut turn_col = col()
        .key(format!("timeline-turn-{}", turn.id))
        .role("article")
        .label(format!("Turn {}", turn.id))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text(format!("You: {}", turn.user_text))
                .key(format!("timeline-user-{}", turn.id))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );

    // Stored attachment metadata after reload (task 07.04): the saved
    // record's filename/size/type renders once here; bytes load only via the
    // explicit Download action on each row.
    if let Some(list) = crate::views::attachments::saved_attachment_list(
        Some(state),
        &turn.id,
        &turn.attachments,
        kit,
        tokens,
    ) {
        turn_col = turn_col.child(list);
    }

    if let Some(work) = crate::views::work::saved_view(turn, kit, tokens) {
        turn_col = turn_col.child(work);
    }

    let mut items: Vec<_> = turn
        .items
        .iter()
        .filter(|item| {
            item.kind != TurnItemKind::UserMessage
                && item.kind != TurnItemKind::Artifact
                && !item.content.text.is_empty()
                && !crate::views::work::is_work_kind(item.kind)
        })
        .collect();
    items.sort_by_key(|item| item.seq);

    for item in items {
        if item.kind == TurnItemKind::AgentMessage {
            turn_col = turn_col.child(
                col()
                    .key(format!("timeline-item-{}", item.id))
                    .w_full()
                    .min_w(0.0)
                    .child(crate::views::markdown::render_answer(
                        &item.content.text,
                        &turn.sources,
                        kit,
                        &turn.thread_id,
                        &turn.id,
                        &item.id,
                        turn.status == TurnStatus::Running,
                    )),
            );
            continue;
        }
        let color = match item.kind {
            TurnItemKind::AgentMessage => kit.c.text_base,
            TurnItemKind::Error => kit.c.danger.fg,
            _ => kit.c.text_muted,
        };
        turn_col = turn_col.child(
            text(item.content.text.clone())
                .key(format!("timeline-item-{}", item.id))
                .role(if item.kind == TurnItemKind::Error {
                    "status"
                } else {
                    "text"
                })
                .font(kit.ty.ui)
                .color(color)
                .wrap()
                .w_full(),
        );
    }

    if let Some(artifacts) = crate::views::artifacts::saved_view(state, turn, kit, tokens) {
        turn_col = turn_col.child(artifacts);
    }

    if let Some(citations) = crate::views::memory::turn_citations_view(
        &turn.thread_id,
        &turn.id,
        &turn.memory_citations,
        kit,
    ) {
        turn_col = turn_col.child(citations);
    }

    if let Some(drawer) =
        crate::views::sources::view_for_turn(&turn.thread_id, &turn.id, &turn.sources, kit, tokens)
    {
        turn_col = turn_col.child(drawer);
    }

    if let Some(status) = status_line(turn, kit, tokens) {
        turn_col = turn_col.child(status);
    }

    let snapshot = state
        .selected_snapshot
        .as_ref()
        .filter(|snapshot| snapshot.thread.id == turn.thread_id);
    let info = branch_info(snapshot, turn);
    let branch_info = (!streaming && info.count > 1).then_some(info);

    turn_col = turn_col.child(render_action_row(
        ActionRowData {
            thread_id: &turn.thread_id,
            turn_id: &turn.id,
            status: turn.status,
            streaming,
            answer_text: &answer_text,
            model_id: Some(turn.model_id.as_str()),
            escalated_from: None,
            usage: turn.usage.as_ref(),
            retry_prompt: retry_prompt.as_deref(),
            followups: &[],
            branch_info,
            comparison_eligible: turn.status == TurnStatus::Completed,
        },
        state,
        kit,
        tokens,
    ));

    turn_col
}

fn live_status_line(live: &LiveTurn, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    if let Some(error) = &live.error {
        return Some(
            text(format!("Error ({}): {}", error.code, error.message))
                .key(format!("timeline-turn-error-{}", live.turn_id))
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }
    let (label, color) = match live.status {
        TurnStatus::Running => ("Turn running…".to_owned(), kit.c.text_accent),
        TurnStatus::Completed => return None,
        TurnStatus::Interrupted => ("Turn interrupted".to_owned(), tokens.warning),
        TurnStatus::Failed => ("Turn failed".to_owned(), kit.c.danger.fg),
    };
    Some(
        text(label)
            .key(format!("timeline-turn-status-{}", live.turn_id))
            .role("status")
            .font(kit.ty.caption())
            .color(color)
            .wrap()
            .w_full(),
    )
}

/// Stable element key for one pending approval region.
pub fn approval_card_key(approval_id: &str) -> String {
    format!("timeline-approval-{approval_id}")
}

/// Stable element key for one approval decision button.
pub fn approval_action_key(approval_id: &str, decision: ToolApprovalDecision) -> String {
    let action = match decision {
        ToolApprovalDecision::Approve => "approve",
        ToolApprovalDecision::AlwaysAllowSession => "always-allow",
        ToolApprovalDecision::Deny => "deny",
    };
    format!("timeline-approval-{action}-{approval_id}")
}

#[allow(clippy::too_many_arguments)]
fn approval_button(
    approval_id: &str,
    thread_id: &str,
    label: &'static str,
    description: &'static str,
    decision: ToolApprovalDecision,
    enabled: bool,
    fill: rune::Color,
    foreground: rune::Color,
    border: rune::Color,
    kit: &Kit,
) -> El {
    let approval_id = approval_id.to_owned();
    let thread_id = thread_id.to_owned();
    let mut button = el()
        .key(approval_action_key(&approval_id, decision))
        .role("button")
        .label(label)
        .description(description)
        .px(10.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(fill)
        .border(1.0, border);
    if enabled {
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(move |state: &mut AppState| {
                state.resolve_approval(&thread_id, &approval_id, decision);
            });
    } else {
        button = button.disabled(true).focusable(false);
    }
    button.child(
        text(label)
            .font(kit.ty.small_medium)
            .color(foreground)
            .truncate(),
    )
}

fn approval_card(
    approval: &PendingApproval,
    thread_id: &str,
    live: &LiveTurn,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let approval_id = approval.approval_id.as_str();
    let busy = live.is_approval_resolving(approval_id);
    let settled = !busy;
    let error = live.approval_error(approval_id);

    let mut card = col()
        .key(approval_card_key(approval_id))
        .role("region")
        .label(format!(
            "Tool approval required for {} {}",
            approval.server, approval.tool_name
        ))
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.warning.fg)
        .child(
            row()
                .key(format!("timeline-approval-header-{approval_id}"))
                .w_full()
                .min_w(0.0)
                .gap(8.0)
                .items_center()
                .child(
                    text("Approval required")
                        .key(format!("timeline-approval-heading-{approval_id}"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.warning.fg)
                        .truncate(),
                )
                .child(
                    text(approval.server.clone())
                        .key(format!("timeline-approval-server-{approval_id}"))
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .truncate(),
                )
                .child(
                    text(approval.tool_name.clone())
                        .key(format!("timeline-approval-tool-{approval_id}"))
                        .font(kit.ty.mono)
                        .color(kit.c.text_base)
                        .truncate(),
                ),
        )
        .child(
            text(approval.reason.clone())
                .key(format!("timeline-approval-reason-{approval_id}"))
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            col()
                .key(format!("timeline-approval-args-box-{approval_id}"))
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .radius(kit.radius.md)
                .fill(tokens.surface_sunken)
                .border(1.0, kit.c.border_base)
                .child(
                    text(approval.args_preview.clone())
                        .key(format!("timeline-approval-args-{approval_id}"))
                        .font(kit.ty.mono)
                        .color(kit.c.text_base)
                        .wrap()
                        .w_full(),
                ),
        );

    if busy {
        card = card.child(
            text("Submitting decision…")
                .key(format!("timeline-approval-pending-{approval_id}"))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.warning.fg)
                .wrap()
                .w_full(),
        );
    }
    if let Some(error) = error {
        let prefix = if error.expired {
            "Approval expired"
        } else {
            "Approval failed"
        };
        card = card.child(
            text(format!("{prefix}: {}", error.message))
                .key(format!("timeline-approval-error-{approval_id}"))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }

    let action_description = if settled {
        "Available approval decision"
    } else {
        "Waiting for the current decision to finish"
    };
    let approve_fill = if settled {
        tokens.emerald
    } else {
        kit.c.surface_disabled
    };
    let approve_fg = if settled {
        tokens.background
    } else {
        kit.c.text_faint
    };
    let neutral_fill = if settled {
        kit.c.bg_button_neutral
    } else {
        kit.c.surface_disabled
    };
    let neutral_fg = if settled {
        kit.c.text_base
    } else {
        kit.c.text_faint
    };
    let neutral_border = if settled {
        kit.c.border_strong
    } else {
        kit.c.border_base
    };
    let deny_fill = if settled {
        tokens.destructive
    } else {
        kit.c.surface_disabled
    };
    let deny_fg = if settled {
        tokens.destructive_foreground
    } else {
        kit.c.text_faint
    };

    card.child(
        row()
            .key(format!("timeline-approval-actions-{approval_id}"))
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .items_center()
            .child(approval_button(
                approval_id,
                thread_id,
                "Approve",
                action_description,
                ToolApprovalDecision::Approve,
                settled,
                approve_fill,
                approve_fg,
                approve_fill,
                kit,
            ))
            .child(approval_button(
                approval_id,
                thread_id,
                "Always allow in thread",
                action_description,
                ToolApprovalDecision::AlwaysAllowSession,
                settled,
                neutral_fill,
                neutral_fg,
                neutral_border,
                kit,
            ))
            .child(approval_button(
                approval_id,
                thread_id,
                "Deny",
                action_description,
                ToolApprovalDecision::Deny,
                settled,
                deny_fill,
                deny_fg,
                deny_fill,
                kit,
            )),
    )
}

/// Renders one live turn from the reducer: prompt, paced answer/tool/reasoning items, pending
/// tool approval cards, status and the answer action row.
pub fn live_view(
    state: &AppState,
    live: &LiveTurn,
    is_last: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let answer_text: String = live
        .items
        .iter()
        .filter(|item| item.kind == Some(TurnItemKind::AgentMessage))
        .map(|item| item.text.as_str())
        .collect();
    let streaming = live.status == TurnStatus::Running && !live.final_status_applied();
    let model_id = live
        .resolved_model_id
        .as_deref()
        .filter(|model| !model.trim().is_empty())
        .or_else(|| {
            live.requested_model_id
                .as_deref()
                .filter(|model| !model.trim().is_empty())
        });
    let retry_prompt = retry_prompt_for(
        state,
        &live.thread_id,
        &live.user_text,
        live.status,
        streaming,
        is_last,
    );
    let mut turn_col = col()
        .key(format!("timeline-turn-{}", live.turn_id))
        .role("article")
        .label(format!("Turn {}", live.turn_id))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base);

    if !live.user_text.is_empty() {
        turn_col = turn_col.child(
            text(format!("You: {}", live.user_text))
                .key(format!("timeline-user-{}", live.turn_id))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );
    }

    if let Some(list) = crate::views::attachments::saved_attachment_list(
        Some(state),
        &live.turn_id,
        &live.attachments,
        kit,
        tokens,
    ) {
        turn_col = turn_col.child(list);
    }

    if let Some(work) = crate::views::work::live_view(live, kit, tokens) {
        turn_col = turn_col.child(work);
    }

    let live_sources: Vec<_> = live.sources.values().cloned().collect();
    for item in &live.items {
        if item.kind == Some(TurnItemKind::UserMessage) {
            continue;
        }
        if item.kind.is_some_and(crate::views::work::is_work_kind) {
            continue;
        }
        if item.kind == Some(TurnItemKind::Artifact) {
            continue;
        }
        if !item.text.is_empty() {
            if item.kind == Some(TurnItemKind::AgentMessage) {
                let streaming = live.status == TurnStatus::Running
                    && !live.final_status_applied()
                    && !item.completed;
                turn_col = turn_col.child(
                    col()
                        .key(format!("timeline-item-{}", item.id))
                        .w_full()
                        .min_w(0.0)
                        .child(crate::views::markdown::render_answer(
                            &item.text,
                            &live_sources,
                            kit,
                            &live.thread_id,
                            &live.turn_id,
                            &item.id,
                            streaming,
                        )),
                );
            } else {
                let color = match item.kind {
                    Some(TurnItemKind::AgentMessage) => kit.c.text_base,
                    Some(TurnItemKind::Error) => kit.c.danger.fg,
                    _ => kit.c.text_muted,
                };
                turn_col = turn_col.child(
                    text(item.text.clone())
                        .key(format!("timeline-item-{}", item.id))
                        .role(if item.kind == Some(TurnItemKind::Error) {
                            "status"
                        } else {
                            "text"
                        })
                        .font(kit.ty.ui)
                        .color(color)
                        .wrap()
                        .w_full(),
                );
            }
        }
    }

    if let Some(artifacts) = crate::views::artifacts::live_view(state, live, kit, tokens) {
        turn_col = turn_col.child(artifacts);
    }

    if let Some(citations) = crate::views::memory::turn_citations_view(
        &live.thread_id,
        &live.turn_id,
        &live.memory_citations,
        kit,
    ) {
        turn_col = turn_col.child(citations);
    }

    if let Some(drawer) = crate::views::sources::view_for_turn(
        &live.thread_id,
        &live.turn_id,
        &live_sources,
        kit,
        tokens,
    ) {
        turn_col = turn_col.child(drawer);
    }

    for approval in &live.pending_approvals {
        turn_col = turn_col.child(approval_card(approval, &live.thread_id, live, kit, tokens));
    }
    for (approval_id, failure) in &live.approval_errors {
        if live.has_pending_approval(approval_id) {
            continue;
        }
        let prefix = if failure.expired {
            "Approval expired"
        } else {
            "Approval failed"
        };
        turn_col = turn_col.child(
            text(format!("{prefix}: {}", failure.message))
                .key(format!("timeline-approval-error-{approval_id}"))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }

    if let Some(status) = live_status_line(live, kit, tokens) {
        turn_col = turn_col.child(status);
    }
    turn_col = turn_col.child(render_action_row(
        ActionRowData {
            thread_id: &live.thread_id,
            turn_id: &live.turn_id,
            status: live.status,
            streaming,
            answer_text: &answer_text,
            model_id,
            escalated_from: live.escalated_from_model_id.as_deref(),
            usage: live.usage.as_ref(),
            retry_prompt: retry_prompt.as_deref(),
            followups: &live.followups,
            branch_info: None,
            comparison_eligible: false,
        },
        state,
        kit,
        tokens,
    ));
    turn_col
}

/// Renders an accepted prompt waiting for the first server event that binds its turn ID.
pub fn pending_view(pending: &PendingTurn, kit: &Kit, tokens: &AnvilTokens) -> El {
    let mut card = col()
        .key(format!("timeline-pending-turn-{}", pending.thread_id))
        .role("article")
        .label("Pending turn")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text(format!("You: {}", pending.prompt))
                .key(format!("timeline-pending-user-{}", pending.thread_id))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );
    // Accepted attachment records render once here, then on the live turn,
    // then from the saved snapshot — the timeline shows only one at a time.
    if let Some(list) = crate::views::attachments::saved_attachment_list(
        None,
        &format!("pending-{}", pending.thread_id),
        &pending.attachments,
        kit,
        tokens,
    ) {
        card = card.child(list);
    }
    card.child(
        text("Turn running…")
            .key(format!("timeline-pending-status-{}", pending.thread_id))
            .role("status")
            .font(kit.ty.caption())
            .color(kit.c.text_accent)
            .wrap()
            .w_full(),
    )
}
