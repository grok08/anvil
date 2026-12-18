//! Docked model comparison split view.
//!
//! The panel shows a captured saved answer beside one candidate streamed through
//! the existing worker, scheduler, approval and `TurnState` pipeline. Opening the
//! panel performs no network request; a candidate starts only on an explicit Run
//! press. The original answer stays visible while the candidate streams, and the
//! prior active leaf is preserved in state for the later restore/adopt task.

use anvil_client::protocol::api::{AttachmentRecord, TurnRecord, TurnStatus};
use anvil_client::protocol::events::{TokenUsage, ToolApprovalDecision, TurnItemKind};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, ComparisonOutcome, ComparisonPhase};
use crate::theme::AnvilTokens;
use crate::turn::{LiveTurn, PendingApproval};

/// Stable key for the comparison split view surface.
pub const COMPARE_DIALOG_KEY: &str = "compare-dialog";
/// Stable key for the comparison heading.
pub const COMPARE_TITLE_KEY: &str = "compare-title";
/// Stable key for the run status line.
pub const COMPARE_STATUS_KEY: &str = "compare-status";
/// Stable key for the comparison-level error alert.
pub const COMPARE_ERROR_KEY: &str = "compare-error";
/// Stable key for the non-reusable attachment explanation.
pub const COMPARE_ATTACHMENTS_NOTICE_KEY: &str = "compare-attachments-notice";
/// Stable key for the candidate model picker group.
pub const COMPARE_MODELS_KEY: &str = "compare-models";
/// Stable key for the empty candidate catalog notice.
pub const COMPARE_MODELS_EMPTY_KEY: &str = "compare-models-empty";
/// Stable key for the explicit Verify toggle.
pub const COMPARE_VERIFY_KEY: &str = "compare-verify";
/// Stable key for the explicit Run candidate control.
pub const COMPARE_RUN_KEY: &str = "compare-run";
/// Stable key for the Close control.
pub const COMPARE_CLOSE_KEY: &str = "compare-close";
/// Stable key for the original answer section.
pub const COMPARE_ORIGINAL_KEY: &str = "compare-original";
/// Stable key for the original answer heading.
pub const COMPARE_ORIGINAL_HEADING_KEY: &str = "compare-original-heading";
/// Stable key for the original answer model line.
pub const COMPARE_ORIGINAL_MODEL_KEY: &str = "compare-original-model";
/// Stable key for the original answer usage line.
pub const COMPARE_ORIGINAL_USAGE_KEY: &str = "compare-original-usage";
/// Stable key for the original answer prompt line.
pub const COMPARE_ORIGINAL_PROMPT_KEY: &str = "compare-original-prompt";
/// Stable key for the candidate answer section.
pub const COMPARE_CANDIDATE_KEY: &str = "compare-candidate";
/// Stable key for the candidate answer heading.
pub const COMPARE_CANDIDATE_HEADING_KEY: &str = "compare-candidate-heading";
/// Stable key for the candidate status line.
pub const COMPARE_CANDIDATE_STATUS_KEY: &str = "compare-candidate-status";
/// Stable key for the resolved candidate model line.
pub const COMPARE_CANDIDATE_MODEL_KEY: &str = "compare-candidate-model";
/// Stable key for the candidate escalation line.
pub const COMPARE_CANDIDATE_ESCALATION_KEY: &str = "compare-candidate-escalation";
/// Stable key for the candidate token usage line.
pub const COMPARE_CANDIDATE_USAGE_KEY: &str = "compare-candidate-usage";
/// Stable key for the candidate error line.
pub const COMPARE_CANDIDATE_ERROR_KEY: &str = "compare-candidate-error";
/// Stable key for the explanatory note.
pub const COMPARE_NOTE_KEY: &str = "compare-note";
/// Stable key for the post-comparison result/branch choice region.
pub const COMPARE_RESULT_KEY: &str = "compare-result";
/// Stable key for the comparison result heading.
pub const COMPARE_RESULT_HEADING_KEY: &str = "compare-result-heading";
/// Stable key for the reconciliation/branch state status line.
pub const COMPARE_BRANCH_STATE_KEY: &str = "compare-branch-state";
/// Stable key for the original branch visibility line.
pub const COMPARE_ORIGINAL_BRANCH_KEY: &str = "compare-original-branch";
/// Stable key for the candidate branch visibility line.
pub const COMPARE_CANDIDATE_BRANCH_KEY: &str = "compare-candidate-branch";
/// Stable key for the explicit Keep original action.
pub const COMPARE_KEEP_ORIGINAL_KEY: &str = "compare-keep-original";
/// Stable key for the explicit Adopt candidate action.
pub const COMPARE_ADOPT_CANDIDATE_KEY: &str = "compare-adopt-candidate";
/// Stable key for the explicit Retry restore action.
pub const COMPARE_RETRY_RESTORE_KEY: &str = "compare-retry-restore";
/// Stable key for the failed/interrupted candidate non-adoptable explanation.
pub const COMPARE_ADOPT_UNAVAILABLE_KEY: &str = "compare-adopt-unavailable";

fn sanitize_key(value: &str) -> String {
    let mut safe = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    safe.trim_matches('-').to_owned()
}

/// Stable key for one selectable candidate model control.
pub fn compare_model_key(model_id: &str) -> String {
    format!("compare-model-{}", sanitize_key(model_id))
}

/// Stable key for one candidate approval card.
pub fn compare_approval_card_key(approval_id: &str) -> String {
    format!("compare-approval-{}", sanitize_key(approval_id))
}

/// Stable key for one candidate approval decision control.
pub fn compare_approval_action_key(approval_id: &str, decision: ToolApprovalDecision) -> String {
    let action = match decision {
        ToolApprovalDecision::Approve => "approve",
        ToolApprovalDecision::AlwaysAllowSession => "always-allow",
        ToolApprovalDecision::Deny => "deny",
    };
    format!("compare-approval-{action}-{}", sanitize_key(approval_id))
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
        TurnStatus::Running => "Streaming",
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

fn action_button(
    key: &str,
    label: &str,
    description: String,
    enabled: bool,
    selected: Option<bool>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let marker = match selected {
        Some(true) => "✓ ",
        _ => "",
    };
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .description(description)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if enabled {
            kit.c.bg_button_neutral
        } else {
            kit.c.surface_disabled
        })
        .border(1.0, kit.c.border_strong);
    if enabled {
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus);
    } else {
        button = button.disabled(true).focusable(false);
    }
    button.child(
        text(format!("{marker}{label}"))
            .font(kit.ty.small_medium)
            .color(if enabled {
                kit.c.text_base
            } else {
                tokens.text_secondary
            })
            .wrap_anywhere(),
    )
}

fn close_button(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let pending = state.comparison_operation_pending();
    let description = if pending {
        "Wait for the comparison result to finish reconciling before closing".to_owned()
    } else {
        "Close the comparison and restore focus to the answer action".to_owned()
    };
    let mut button = action_button(
        COMPARE_CLOSE_KEY,
        "Close",
        description,
        !pending,
        None,
        kit,
        tokens,
    );
    if !pending {
        button = button.on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let trigger_mounted = comparison_trigger_mounted(state);
            match state.dismiss_comparison() {
                Some((scope, key)) if trigger_mounted => tx.focus_in(scope, key, ring),
                _ => tx.focus(crate::views::composer::COMPOSER_INPUT_KEY, ring),
            }
        });
    }
    button
}

/// True when the original answer's Compare action is still mounted on the active path. After
/// adopting a candidate the original branch leaves the active path, so closing falls back to the
/// composer instead of focusing a vanished trigger.
fn comparison_trigger_mounted(state: &AppState) -> bool {
    let Some(compare) = state.comparison.open.then_some(&state.comparison) else {
        return false;
    };
    let (Some(thread_id), Some(turn_id)) = (
        compare.thread_id.as_deref(),
        compare.original_turn_id.as_deref(),
    ) else {
        return false;
    };
    state.selected_snapshot.as_ref().is_some_and(|snapshot| {
        snapshot.thread.id == thread_id
            && snapshot.active_path_turn_ids.iter().any(|id| id == turn_id)
            && snapshot
                .turns
                .iter()
                .any(|turn| turn.id == turn_id && turn.status == TurnStatus::Completed)
    })
}

fn status_text(state: &AppState) -> String {
    let compare = &state.comparison;
    let thread_id = compare.thread_id.as_deref().unwrap_or_default();
    let live = compare.candidate_turn_id.as_deref().and_then(|id| {
        state
            .turn_state
            .turn(thread_id)
            .filter(|turn| turn.turn_id == id)
    });
    let saved = if live.is_none() {
        compare.candidate_turn_id.as_deref().and_then(|id| {
            state
                .selected_snapshot
                .as_ref()
                .filter(|snapshot| snapshot.thread.id == thread_id)
                .and_then(|snapshot| snapshot.turns.iter().find(|turn| turn.id == id))
        })
    } else {
        None
    };
    let base = match (compare.phase, live, saved) {
        (ComparisonPhase::Idle, _, _) => {
            "Ready to run one candidate against the original prompt.".to_owned()
        }
        (ComparisonPhase::Starting, _, _) => "Starting candidate request…".to_owned(),
        (ComparisonPhase::Streaming, Some(live), _) => {
            format!("Candidate {} (streaming).", status_label(live.status))
        }
        (ComparisonPhase::Streaming, None, Some(_)) => "Candidate streaming…".to_owned(),
        (ComparisonPhase::Streaming, None, None) => "Candidate streaming…".to_owned(),
        (ComparisonPhase::Completed, Some(live), _) => {
            format!("Candidate {}.", status_label(live.status))
        }
        (ComparisonPhase::Completed, None, Some(saved)) => {
            format!("Candidate {}.", status_label(saved.status))
        }
        (ComparisonPhase::Completed, None, None) => "Candidate finished.".to_owned(),
        (ComparisonPhase::Failed, Some(live), _) => {
            format!("Candidate {}.", status_label(live.status))
        }
        (ComparisonPhase::Failed, None, Some(saved)) => {
            format!("Candidate {}.", status_label(saved.status))
        }
        (ComparisonPhase::Failed, None, None) => "Candidate failed.".to_owned(),
    };
    match (compare.phase, compare.outcome) {
        (
            ComparisonPhase::Completed | ComparisonPhase::Failed,
            ComparisonOutcome::AwaitingSnapshot,
        ) => {
            format!("{base} Waiting for the saved conversation to refresh…")
        }
        (ComparisonPhase::Completed | ComparisonPhase::Failed, ComparisonOutcome::Restoring) => {
            format!("{base} Restoring the original branch…")
        }
        (ComparisonPhase::Completed | ComparisonPhase::Failed, ComparisonOutcome::Restored) => {
            format!("{base} Original branch active; candidate branch preserved.")
        }
        (
            ComparisonPhase::Completed | ComparisonPhase::Failed,
            ComparisonOutcome::RestoreFailed,
        ) => {
            format!("{base} Original branch restore failed; retry restore.")
        }
        (ComparisonPhase::Completed | ComparisonPhase::Failed, ComparisonOutcome::Adopting) => {
            format!("{base} Adopting the candidate branch…")
        }
        (ComparisonPhase::Completed | ComparisonPhase::Failed, ComparisonOutcome::Adopted) => {
            format!("{base} Candidate branch active; original branch preserved.")
        }
        (ComparisonPhase::Completed | ComparisonPhase::Failed, ComparisonOutcome::AdoptFailed) => {
            format!("{base} Could not adopt the candidate branch; original branch preserved.")
        }
        _ => base,
    }
}

fn output_status(state: &AppState, live: Option<&LiveTurn>, saved: Option<&TurnRecord>) -> String {
    if let Some(live) = live {
        return match live.status {
            TurnStatus::Running if !live.final_status_applied() => {
                "Candidate streaming…".to_owned()
            }
            status => format!("Candidate {}.", status_label(status)),
        };
    }
    if let Some(saved) = saved {
        return format!("Candidate {}.", status_label(saved.status));
    }
    match state.comparison.phase {
        ComparisonPhase::Idle => "No candidate has run yet.".to_owned(),
        ComparisonPhase::Starting => "Starting candidate request…".to_owned(),
        ComparisonPhase::Streaming => "Candidate streaming…".to_owned(),
        ComparisonPhase::Completed => "Candidate finished.".to_owned(),
        ComparisonPhase::Failed => "Candidate failed.".to_owned(),
    }
}

fn render_original(original: &TurnRecord, kit: &Kit, tokens: &AnvilTokens) -> El {
    let mut section = col()
        .key(COMPARE_ORIGINAL_KEY)
        .role("region")
        .label("Original answer")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Original answer")
                .key(COMPARE_ORIGINAL_HEADING_KEY)
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        );
    if !original.model_id.trim().is_empty() {
        section = section.child(
            text(format!("Model: {}", original.model_id))
                .key(COMPARE_ORIGINAL_MODEL_KEY)
                .description(format!("Original response model: {}", original.model_id))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(usage) = original.usage.as_ref() {
        let label = usage_label(usage);
        section = section.child(
            text(label.clone())
                .key(COMPARE_ORIGINAL_USAGE_KEY)
                .description(format!("Original token usage: {label}"))
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    section = section.child(
        text(format!("Prompt: {}", original.user_text))
            .key(COMPARE_ORIGINAL_PROMPT_KEY)
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .wrap()
            .w_full()
            .min_w(0.0),
    );
    let mut items: Vec<_> = original
        .items
        .iter()
        .filter(|item| item.kind == TurnItemKind::AgentMessage && !item.content.text.is_empty())
        .collect();
    items.sort_by_key(|item| item.seq);
    for item in items {
        section = section.child(crate::views::markdown::render_answer(
            &item.content.text,
            &original.sources,
            kit,
            &original.thread_id,
            &original.id,
            &format!("compare-original-{}", item.id),
            false,
        ));
    }
    section
}

fn approval_button(
    approval_id: &str,
    thread_id: &str,
    label: &'static str,
    decision: ToolApprovalDecision,
    enabled: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let approval_id = approval_id.to_owned();
    let thread_id = thread_id.to_owned();
    let mut button = el()
        .key(compare_approval_action_key(&approval_id, decision))
        .role("button")
        .label(label)
        .description(if enabled {
            "Available candidate approval decision"
        } else {
            "Waiting for the current decision to finish"
        })
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if enabled {
            kit.c.bg_button_neutral
        } else {
            kit.c.surface_disabled
        })
        .border(1.0, kit.c.border_strong);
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
            .color(if enabled {
                kit.c.text_base
            } else {
                tokens.text_secondary
            })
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
    let enabled = !busy;
    let mut card = col()
        .key(compare_approval_card_key(approval_id))
        .role("region")
        .label(format!(
            "Candidate tool approval required for {} {}",
            approval.server, approval.tool_name
        ))
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.warning.fg)
        .child(
            text(format!(
                "Approval required · {} · {}",
                approval.server, approval.tool_name
            ))
            .key(format!(
                "{}-heading",
                compare_approval_card_key(approval_id)
            ))
            .font(kit.ty.small_medium)
            .color(kit.c.warning.fg)
            .wrap_anywhere()
            .w_full()
            .min_w(0.0),
        )
        .child(
            text(approval.reason.clone())
                .key(format!("{}-reason", compare_approval_card_key(approval_id)))
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(approval.args_preview.clone())
                .key(format!("{}-args", compare_approval_card_key(approval_id)))
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    if busy {
        card = card.child(
            text("Submitting decision…")
                .key(format!(
                    "{}-pending",
                    compare_approval_card_key(approval_id)
                ))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.warning.fg)
                .wrap()
                .w_full(),
        );
    }
    if let Some(error) = live.approval_error(approval_id) {
        card = card.child(
            text(format!(
                "{}: {}",
                if error.expired {
                    "Approval expired"
                } else {
                    "Approval failed"
                },
                error.message
            ))
            .key(format!("{}-error", compare_approval_card_key(approval_id)))
            .role("alert")
            .font(kit.ty.caption())
            .color(kit.c.danger.fg)
            .wrap_anywhere()
            .w_full()
            .min_w(0.0),
        );
    }
    card.child(
        row()
            .key(format!(
                "{}-actions",
                compare_approval_card_key(approval_id)
            ))
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .items_center()
            .flex_wrap()
            .child(approval_button(
                approval_id,
                thread_id,
                "Approve",
                ToolApprovalDecision::Approve,
                enabled,
                kit,
                tokens,
            ))
            .child(approval_button(
                approval_id,
                thread_id,
                "Always allow in thread",
                ToolApprovalDecision::AlwaysAllowSession,
                enabled,
                kit,
                tokens,
            ))
            .child(approval_button(
                approval_id,
                thread_id,
                "Deny",
                ToolApprovalDecision::Deny,
                enabled,
                kit,
                tokens,
            )),
    )
}

fn live_error_line(live: &LiveTurn, kit: &Kit) -> Option<El> {
    let error = live.error.as_ref()?;
    Some(
        text(format!("Error ({}): {}", error.code, error.message))
            .key(COMPARE_CANDIDATE_ERROR_KEY)
            .role("alert")
            .font(kit.ty.ui)
            .color(kit.c.danger.fg)
            .wrap_anywhere()
            .w_full()
            .min_w(0.0),
    )
}

fn saved_error_line(turn: &TurnRecord, kit: &Kit) -> Option<El> {
    let error = turn.error.as_ref()?;
    Some(
        text(format!("Error ({}): {}", error.code, error.message))
            .key(COMPARE_CANDIDATE_ERROR_KEY)
            .role("alert")
            .font(kit.ty.ui)
            .color(kit.c.danger.fg)
            .wrap_anywhere()
            .w_full()
            .min_w(0.0),
    )
}

#[allow(clippy::too_many_arguments)]
fn render_candidate(
    state: &AppState,
    live: Option<&LiveTurn>,
    saved: Option<&TurnRecord>,
    model: Option<&str>,
    escalated_from: Option<&str>,
    usage: Option<&TokenUsage>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let thread_id = state.comparison.thread_id.as_deref().unwrap_or_default();
    let mut section = col()
        .key(COMPARE_CANDIDATE_KEY)
        .role("region")
        .label("Candidate answer")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Candidate answer")
                .key(COMPARE_CANDIDATE_HEADING_KEY)
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        );
    let candidate_status = output_status(state, live, saved);
    let status_color_value = live
        .map(|turn| status_color(turn.status, kit, tokens))
        .or_else(|| saved.map(|turn| status_color(turn.status, kit, tokens)))
        .unwrap_or(kit.c.text_muted);
    section = section.child(
        text(candidate_status)
            .key(COMPARE_CANDIDATE_STATUS_KEY)
            .role("status")
            .font(kit.ty.small_medium)
            .color(status_color_value)
            .wrap()
            .w_full()
            .min_w(0.0),
    );
    if let Some(model) = model.filter(|model| !model.trim().is_empty()) {
        section = section.child(
            text(format!("Model: {model}"))
                .key(COMPARE_CANDIDATE_MODEL_KEY)
                .description(format!("Resolved candidate model: {model}"))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(from) = escalated_from.filter(|from| !from.trim().is_empty()) {
        section = section.child(
            text(format!("Escalated from {from}"))
                .key(COMPARE_CANDIDATE_ESCALATION_KEY)
                .description(format!("Candidate provider escalation from {from}"))
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(usage) = usage {
        let label = usage_label(usage);
        section = section.child(
            text(label.clone())
                .key(COMPARE_CANDIDATE_USAGE_KEY)
                .description(format!("Candidate token usage: {label}"))
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(live) = live {
        if let Some(line) = live_error_line(live, kit) {
            section = section.child(line);
        }
        let sources: Vec<_> = live.sources.values().cloned().collect();
        for item in &live.items {
            if item.kind == Some(TurnItemKind::AgentMessage) && !item.text.is_empty() {
                let streaming = live.status == TurnStatus::Running
                    && !live.final_status_applied()
                    && !item.completed;
                section = section.child(crate::views::markdown::render_answer(
                    &item.text,
                    &sources,
                    kit,
                    &live.thread_id,
                    &live.turn_id,
                    &format!("compare-candidate-{}", item.id),
                    streaming,
                ));
            } else if item.kind == Some(TurnItemKind::Error) && !item.text.is_empty() {
                section = section.child(
                    text(item.text.clone())
                        .key(format!(
                            "compare-candidate-error-item-{}",
                            sanitize_key(&item.id)
                        ))
                        .role("alert")
                        .font(kit.ty.ui)
                        .color(kit.c.danger.fg)
                        .wrap_anywhere()
                        .w_full()
                        .min_w(0.0),
                );
            }
        }
        for approval in &live.pending_approvals {
            section = section.child(approval_card(approval, thread_id, live, kit, tokens));
        }
        for (approval_id, failure) in &live.approval_errors {
            if live.has_pending_approval(approval_id) {
                continue;
            }
            section = section.child(
                text(format!(
                    "{}: {}",
                    if failure.expired {
                        "Approval expired"
                    } else {
                        "Approval failed"
                    },
                    failure.message
                ))
                .key(format!(
                    "compare-approval-error-{}",
                    sanitize_key(approval_id)
                ))
                .role("alert")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
            );
        }
    } else if let Some(saved) = saved {
        if let Some(line) = saved_error_line(saved, kit) {
            section = section.child(line);
        }
        let mut items: Vec<_> = saved
            .items
            .iter()
            .filter(|item| item.kind == TurnItemKind::AgentMessage && !item.content.text.is_empty())
            .collect();
        items.sort_by_key(|item| item.seq);
        for item in items {
            section = section.child(crate::views::markdown::render_answer(
                &item.content.text,
                &saved.sources,
                kit,
                &saved.thread_id,
                &saved.id,
                &format!("compare-candidate-{}", item.id),
                false,
            ));
        }
    }
    section
}

fn attachment_notice(attachments: &[AttachmentRecord], kit: &Kit, tokens: &AnvilTokens) -> El {
    let names: Vec<&str> = attachments
        .iter()
        .map(|record| record.filename.as_str())
        .collect();
    let copy = format!(
        "The original prompt included {} attachment{}. Attachments are linked to the original turn and cannot be reused, so a comparison candidate cannot be run for this answer.",
        attachments.len(),
        if attachments.len() == 1 { "" } else { "s" }
    );
    col()
        .key(COMPARE_ATTACHMENTS_NOTICE_KEY)
        .role("alert")
        .label("Attachments cannot be reused for comparison")
        .description(copy.clone())
        .w_full()
        .min_w(0.0)
        .padding(8.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, tokens.warning)
        .child(
            text(copy)
                .key("compare-attachments-notice-copy")
                .font(kit.ty.ui)
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(format!("Attachments: {}", names.join(", ")))
                .key("compare-attachments-notice-names")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
}

fn models_section(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let controls_locked = state.comparison.run_active()
        || matches!(
            state.comparison.phase,
            ComparisonPhase::Completed | ComparisonPhase::Failed
        );
    let original_model = state
        .comparison
        .original_turn
        .as_ref()
        .map(|turn| turn.model_id.as_str())
        .unwrap_or_default();
    let mut group = col()
        .key(COMPARE_MODELS_KEY)
        .role("group")
        .label("Candidate model")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text("Candidate model")
                .key("compare-models-heading")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );
    let profiles: Vec<_> = state
        .catalog
        .as_ref()
        .map(|catalog| {
            catalog
                .models
                .iter()
                .filter(|profile| profile.id != original_model)
                .collect()
        })
        .unwrap_or_default();
    if profiles.is_empty() {
        group = group.child(
            text("No candidate models are available in the catalog.")
                .key(COMPARE_MODELS_EMPTY_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
        return group;
    }
    for profile in profiles {
        let id = profile.id.clone();
        let selected = state.comparison.model_id.as_deref() == Some(id.as_str());
        let description = if selected {
            if controls_locked {
                format!("Selected candidate model {id}.")
            } else {
                format!("Selected candidate model {id}. Press to keep it selected.")
            }
        } else if controls_locked {
            format!(
                "Candidate model {id} is unavailable while the current comparison is active or finished."
            )
        } else {
            format!("Select {id} as the comparison candidate model")
        };
        let press_id = id.clone();
        let mut button = el()
            .key(compare_model_key(&id))
            .role("button")
            .label(if selected {
                format!("Candidate model {id} (selected)")
            } else {
                format!("Candidate model {id}")
            })
            .description(description)
            .w_full()
            .min_w(0.0)
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(if selected {
                kit.c.bg_accent
            } else if controls_locked {
                kit.c.surface_disabled
            } else {
                kit.c.bg_button_neutral
            })
            .border(1.0, kit.c.border_strong);
        if controls_locked {
            button = button.disabled(true).focusable(false);
        } else {
            button = button
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .on_press(move |state: &mut AppState| {
                    state.select_comparison_model(&press_id);
                });
        }
        let marker = if selected { "✓ " } else { "" };
        group = group.child(
            button.child(
                text(format!("{marker}{id}"))
                    .font(kit.ty.mono)
                    .color(if selected {
                        kit.c.submit_fg
                    } else if controls_locked {
                        tokens.text_secondary
                    } else {
                        kit.c.text_base
                    })
                    .wrap_anywhere(),
            ),
        );
    }
    group
}

fn render_result(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    let compare = &state.comparison;
    if !matches!(
        compare.phase,
        ComparisonPhase::Completed | ComparisonPhase::Failed
    ) {
        return None;
    }
    let thread_id = compare.thread_id.as_deref().unwrap_or_default();
    let active_leaf = state
        .selected_snapshot
        .as_ref()
        .filter(|snapshot| snapshot.thread.id == thread_id)
        .and_then(|snapshot| snapshot.thread.active_leaf_turn_id.as_deref());
    let prior = compare.prior_active_leaf.as_deref();
    let candidate_id = compare.candidate_turn_id.as_deref();
    let saved = state.comparison_saved_candidate();
    let original_active = prior.is_some() && active_leaf == prior;
    let candidate_active = candidate_id.is_some() && active_leaf == candidate_id;
    let original_model = compare
        .original_turn
        .as_ref()
        .map(|turn| turn.model_id.as_str())
        .filter(|model| !model.trim().is_empty())
        .unwrap_or("unknown model");
    let candidate_model = compare
        .candidate_resolved_model_id
        .as_deref()
        .or_else(|| saved.map(|turn| turn.model_id.as_str()))
        .or(compare.model_id.as_deref())
        .filter(|model| !model.trim().is_empty())
        .unwrap_or("unknown model");
    let candidate_status = saved.map(|turn| status_label(turn.status));
    let state_message = match compare.outcome {
        ComparisonOutcome::AwaitingSnapshot => {
            "Candidate finished. Waiting for the saved conversation to refresh before restoring the original branch."
                .to_owned()
        }
        ComparisonOutcome::Restoring => {
            "Restoring the original branch; conflicting actions are paused.".to_owned()
        }
        ComparisonOutcome::Restored => {
            "Original branch is active. The candidate branch is preserved in the saved conversation."
                .to_owned()
        }
        ComparisonOutcome::RestoreFailed => {
            "The original branch could not be restored. Both branches are preserved; retry restore."
                .to_owned()
        }
        ComparisonOutcome::Adopting => {
            "Adopting the candidate branch; conflicting actions are paused.".to_owned()
        }
        ComparisonOutcome::Adopted => {
            "Candidate branch is active. The original branch is preserved in the saved conversation."
                .to_owned()
        }
        ComparisonOutcome::AdoptFailed => {
            "The candidate branch could not be adopted. The original branch remains available."
                .to_owned()
        }
        ComparisonOutcome::None => {
            "The candidate result has not been reconciled with the saved conversation yet.".to_owned()
        }
    };
    let original_line = format!(
        "Original branch · {} · Model: {original_model}",
        if original_active {
            "Active"
        } else {
            "Preserved"
        }
    );
    let candidate_line = format!(
        "Candidate branch · {} · {} · Model: {candidate_model}",
        if candidate_active {
            "Active"
        } else {
            "Preserved"
        },
        candidate_status.unwrap_or_else(|| {
            if compare.outcome.is_pending() {
                "Refreshing"
            } else {
                "Pending"
            }
        })
    );
    let mut section = col()
        .key(COMPARE_RESULT_KEY)
        .role("region")
        .label("Comparison result")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Comparison result")
                .key(COMPARE_RESULT_HEADING_KEY)
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(
            text(state_message)
                .key(COMPARE_BRANCH_STATE_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(original_line)
                .key(COMPARE_ORIGINAL_BRANCH_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(candidate_line)
                .key(COMPARE_CANDIDATE_BRANCH_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    let failed_candidate = compare.phase == ComparisonPhase::Failed
        || saved.is_some_and(|turn| turn.status != TurnStatus::Completed);
    if failed_candidate && !compare.outcome.is_pending() {
        let ended = saved
            .filter(|turn| turn.status != TurnStatus::Completed)
            .map(|turn| status_label(turn.status))
            .unwrap_or("without completing");
        section = section.child(
            text(format!(
                "Only a completed candidate can be adopted; this candidate ended {ended}. The original branch can still be kept."
            ))
            .key(COMPARE_ADOPT_UNAVAILABLE_KEY)
            .role("status")
            .font(kit.ty.caption())
            .color(tokens.warning)
            .wrap_anywhere()
            .w_full()
            .min_w(0.0),
        );
    }
    let pending = state.comparison_operation_pending();
    let keep_blocked = state.comparison_keep_blocked_reason();
    let mut keep_button = action_button(
        COMPARE_KEEP_ORIGINAL_KEY,
        "Keep original",
        keep_blocked.clone().unwrap_or_else(|| {
            "Restore and keep the original active branch; the candidate branch is preserved."
                .to_owned()
        }),
        keep_blocked.is_none(),
        None,
        kit,
        tokens,
    );
    if keep_blocked.is_none() {
        keep_button = keep_button.on_press(|state: &mut AppState| {
            state.keep_comparison_original();
        });
    }
    let adopt_blocked = state.comparison_adopt_blocked_reason();
    let mut adopt_button = action_button(
        COMPARE_ADOPT_CANDIDATE_KEY,
        "Adopt candidate",
        adopt_blocked.clone().unwrap_or_else(|| {
            "Make the successful candidate the active branch; the original branch is preserved."
                .to_owned()
        }),
        adopt_blocked.is_none(),
        None,
        kit,
        tokens,
    );
    if adopt_blocked.is_none() {
        adopt_button = adopt_button
            .fill(kit.c.bg_accent)
            .on_press(|state: &mut AppState| {
                state.adopt_comparison_candidate();
            });
    }
    let mut actions = row()
        .key("compare-result-actions")
        .role("group")
        .label("Comparison branch choices")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .child(keep_button)
        .child(adopt_button);
    if compare.outcome == ComparisonOutcome::RestoreFailed {
        let retry_enabled = !pending;
        let mut retry = action_button(
            COMPARE_RETRY_RESTORE_KEY,
            "Retry restore",
            if retry_enabled {
                "Retry restoring the original branch without losing the candidate or original answer."
                    .to_owned()
            } else {
                "Wait for the comparison result to finish reconciling".to_owned()
            },
            retry_enabled,
            None,
            kit,
            tokens,
        );
        if retry_enabled {
            retry = retry.on_press(|state: &mut AppState| {
                state.retry_comparison_restore();
            });
        }
        actions = actions.child(retry);
    }
    section = section.child(actions);
    Some(section)
}

/// Dismisses the open comparison on Escape and restores focus to its trigger.
pub fn handle_compare_escape(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !state.comparison.open {
        return false;
    }
    if state.comparison_operation_pending() {
        return true;
    }
    let ring = tx.by_keys();
    let trigger_mounted = comparison_trigger_mounted(state);
    match state.dismiss_comparison() {
        Some((scope, key)) if trigger_mounted => tx.focus_in(scope, key, ring),
        _ => tx.focus(crate::views::composer::COMPOSER_INPUT_KEY, ring),
    }
    true
}

/// Renders the docked comparison split view when open.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens, width: f32) -> Option<El> {
    if !state.comparison.open {
        return None;
    }
    let compare = &state.comparison;
    let thread_id = compare.thread_id.as_deref().unwrap_or_default();
    let original = compare.original_turn.as_ref();
    let live = compare.candidate_turn_id.as_deref().and_then(|id| {
        state
            .turn_state
            .turn(thread_id)
            .filter(|turn| turn.turn_id == id)
    });
    let saved_candidate = if live.is_none() {
        compare.candidate_turn_id.as_deref().and_then(|id| {
            state
                .selected_snapshot
                .as_ref()
                .filter(|snapshot| snapshot.thread.id == thread_id)
                .and_then(|snapshot| snapshot.turns.iter().find(|turn| turn.id == id))
        })
    } else {
        None
    };
    let candidate_model = live
        .and_then(|turn| {
            turn.resolved_model_id
                .as_deref()
                .filter(|model| !model.trim().is_empty())
                .or(turn.requested_model_id.as_deref())
        })
        .or(compare.candidate_resolved_model_id.as_deref())
        .or_else(|| saved_candidate.map(|turn| turn.model_id.as_str()))
        .or(compare.model_id.as_deref());
    let escalated_from = live
        .and_then(|turn| turn.escalated_from_model_id.as_deref())
        .or(compare.candidate_escalated_from_model_id.as_deref());
    let candidate_usage = live
        .and_then(|turn| turn.usage.as_ref())
        .or_else(|| saved_candidate.and_then(|turn| turn.usage.as_ref()));

    let header = col()
        .key("compare-header")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .shrink_by(0.0)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .key("compare-title-row")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("Compare models")
                        .key(COMPARE_TITLE_KEY)
                        .role("heading")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(close_button(state, kit, tokens)),
        )
        .child(
            text("Compare a saved answer with one candidate in a split view. The original answer stays visible while the candidate streams.")
                .key("compare-subtitle")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    let mut content = col()
        .key("compare-content")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .child(
            text(status_text(state))
                .key(COMPARE_STATUS_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    if let Some(error) = state.comparison.error.as_deref() {
        content = content.child(
            text(error)
                .key(COMPARE_ERROR_KEY)
                .role("alert")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(result) = render_result(state, kit, tokens) {
        content = content.child(result);
    }
    if let Some(original) = original {
        content = content.child(render_original(original, kit, tokens));
        if !original.attachments.is_empty() {
            content = content.child(attachment_notice(&original.attachments, kit, tokens));
        }
    } else {
        content = content.child(
            text("The original answer is not available.")
                .key("compare-original-missing")
                .role("status")
                .font(kit.ty.ui)
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    let blocked = state.comparison_run_blocked_reason();
    let controls_locked = state.comparison.run_active()
        || matches!(
            state.comparison.phase,
            ComparisonPhase::Completed | ComparisonPhase::Failed
        );
    let verify_text = if state.comparison.verify {
        "Verify: On"
    } else {
        "Verify: Off"
    };
    let mut verify_button = action_button(
        COMPARE_VERIFY_KEY,
        verify_text,
        if state.comparison.verify {
            "Verify is enabled for the comparison candidate. Press to disable it.".to_owned()
        } else {
            "Verify is disabled for the comparison candidate. Press to enable selective verification.".to_owned()
        },
        !controls_locked,
        Some(state.comparison.verify),
        kit,
        tokens,
    );
    if !controls_locked {
        verify_button = verify_button.on_press(|state: &mut AppState| {
            state.toggle_comparison_verify();
        });
    }
    let run_label = if state.comparison.run_active() {
        "Running candidate…"
    } else {
        "Run candidate"
    };
    let run_description = blocked.clone().unwrap_or_else(|| {
        "Run this prompt once against the selected candidate model with read-only memory".to_owned()
    });
    let mut run_button = action_button(
        COMPARE_RUN_KEY,
        run_label,
        run_description,
        blocked.is_none(),
        None,
        kit,
        tokens,
    )
    .fill(if blocked.is_none() {
        kit.c.bg_accent
    } else {
        kit.c.surface_disabled
    });
    if blocked.is_none() {
        run_button = run_button.on_press(|state: &mut AppState| {
            state.start_comparison_candidate();
        });
    }
    content = content
        .child(models_section(state, kit, tokens))
        .child(
            row()
                .key("compare-controls")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .items_center()
                .flex_wrap()
                .child(verify_button)
                .child(run_button),
        )
        .child(render_candidate(
            state,
            live,
            saved_candidate,
            candidate_model,
            escalated_from,
            candidate_usage,
            kit,
            tokens,
        ))
        .child(
            text("The candidate runs from the original parent and prompt with read-only memory. Completing it restores the original branch; Keep original and Adopt candidate stay explicit.")
                .key(COMPARE_NOTE_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    let scroller = col()
        .key("compare-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(content);

    Some(
        col()
            .key(COMPARE_DIALOG_KEY)
            .role("dialog")
            .label("Compare models")
            .description(
                "Split view showing the saved original answer beside one read-only-memory candidate stream",
            )
            .w(width)
            .shrink_by(0.0)
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(kit.c.bg_deep)
            .border(1.0, kit.c.border_base)
            .on_key_preview(handle_compare_escape)
            .child(header)
            .child(scroller),
    )
}
