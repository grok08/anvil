//! Basic turn transcript rendering for the selected conversation timeline.
//!
//! Rich Markdown, citations, work grouping and answer actions arrive in later phases. This module
//! keeps the first transcript bounded, accessible and readable while preserving turn/item keys
//! and visible status/error information.

use anvil_client::protocol::api::{TurnRecord, TurnStatus};
use anvil_client::protocol::events::TurnItemKind;
use rune::{El, col, text};
use rune_kit::Kit;

use crate::app::CONTENT_MAX_WIDTH;
use crate::theme::AnvilTokens;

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
