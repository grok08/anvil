//! Basic turn transcript rendering for the selected conversation timeline.
//!
//! Rich Markdown, citations, work grouping and answer actions arrive in later phases. This module
//! keeps the first transcript bounded, accessible and readable while preserving turn/item keys
//! and visible status/error information.

use anvil_client::protocol::api::{TurnRecord, TurnStatus};
use anvil_client::protocol::events::{ToolApprovalDecision, TurnItemKind};
use rune::{El, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, CONTENT_MAX_WIDTH};
use crate::theme::AnvilTokens;
use crate::turn::{LiveTurn, PendingApproval, PendingTurn};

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

/// Renders one active-path turn: the user's text, basic answer items and visible status/error.
pub fn view(turn: &TurnRecord, kit: &Kit, tokens: &AnvilTokens) -> El {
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

    let mut items: Vec<_> = turn
        .items
        .iter()
        .filter(|item| item.kind != TurnItemKind::UserMessage && !item.content.text.is_empty())
        .collect();
    items.sort_by_key(|item| item.seq);

    for item in items {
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

    if let Some(status) = status_line(turn, kit, tokens) {
        turn_col = turn_col.child(status);
    }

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
/// tool approval cards and status.
pub fn live_view(live: &LiveTurn, kit: &Kit, tokens: &AnvilTokens) -> El {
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

    for item in &live.items {
        if item.kind == Some(TurnItemKind::UserMessage) {
            continue;
        }
        if !item.text.is_empty() {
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
        if !item.tool_output.is_empty() {
            turn_col = turn_col.child(
                text(item.tool_output.clone())
                    .key(format!("timeline-tool-{}", item.id))
                    .font(kit.ty.mono)
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        }
        if !item.summaries.is_empty() {
            let summaries = item
                .summaries
                .values()
                .cloned()
                .collect::<Vec<_>>()
                .join("\n");
            if !summaries.is_empty() {
                turn_col = turn_col.child(
                    text(summaries)
                        .key(format!("timeline-reasoning-{}", item.id))
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .wrap()
                        .w_full(),
                );
            }
        }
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
    turn_col
}

/// Renders an accepted prompt waiting for the first server event that binds its turn ID.
pub fn pending_view(pending: &PendingTurn, kit: &Kit, _tokens: &AnvilTokens) -> El {
    col()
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
        )
        .child(
            text("Turn running…")
                .key(format!("timeline-pending-status-{}", pending.thread_id))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .wrap()
                .w_full(),
        )
}
