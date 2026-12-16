//! Anchored composer slot and starter prompts for the conversation workspace.
//!
//! Sending is intentionally not wired in 02.05; the composer is a scoped draft slot with a
//! disabled send control so the layout and focus behavior are in place for 03.01.

use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};

use crate::app::{AppState, CONTENT_MAX_WIDTH};
use crate::theme::AnvilTokens;

/// Key for the composer text field; starter prompts request focus on this key.
pub const COMPOSER_INPUT_KEY: &str = "timeline-composer-input";
/// Anchored composer region key.
pub const COMPOSER_REGION_KEY: &str = "timeline-composer";

/// One starter prompt mirroring `apps/web/src/components/EmptyState.tsx`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StarterPrompt {
    pub title: &'static str,
    pub description: &'static str,
    pub prompt: &'static str,
}

/// Starter prompts matching the web empty conversation state.
pub const STARTER_PROMPTS: [StarterPrompt; 4] = [
    StarterPrompt {
        title: "Research with sources",
        description: "Find out what changed in Bun",
        prompt: "What changed in the Bun test runner recently? Summarize the most useful changes and cite the official docs.",
    },
    StarterPrompt {
        title: "Explain a hard idea",
        description: "See how event sourcing works",
        prompt: "Explain how an event-sourced turn engine works, using a small concrete example and plain language.",
    },
    StarterPrompt {
        title: "Compare two options",
        description: "Weigh SQLite and Postgres",
        prompt: "Compare SQLite and Postgres for a local-first desktop app. Give a short table and a clear recommendation.",
    },
    StarterPrompt {
        title: "Sharpen my writing",
        description: "Turn rough notes into an update",
        prompt: "Rewrite these rough notes as a concise project update with a clear next step: we shipped the new composer, fixed the draft bug, and still need to test mobile.",
    },
];

/// Stable element key for a starter prompt button.
pub fn starter_prompt_key(index: usize) -> String {
    format!("starter-prompt-{index}")
}

/// Focusable starter prompt button that fills the active draft and requests composer focus.
pub fn starter_card(index: usize, starter: &StarterPrompt, kit: &Kit, tokens: &AnvilTokens) -> El {
    let prompt = starter.prompt.to_owned();
    el().key(starter_prompt_key(index))
        .role("button")
        .label(format!("{} — {}", starter.title, starter.description))
        .description("Fills the message box so you can edit it before sending.")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(10.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .on_press(move |state: &mut AppState, tx: &mut Tx| {
            state.draft.replace_text(prompt.clone());
            tx.focus(COMPOSER_INPUT_KEY, true);
        })
        .child(
            text(starter.title)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(
            text(starter.description)
                .font(kit.ty.caption())
                .color(tokens.text_secondary)
                .truncate()
                .w_full(),
        )
}

/// Builds the bottom-anchored composer slot, bounded to the content column width.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let input = TextArea::new(&state.draft)
        .label("Message composer")
        .description("Unsent draft for the active conversation. Sending is not available yet.")
        .placeholder("Ask a follow-up...")
        .width(None)
        .rows(2)
        .plain()
        .on_edit(|state: &mut AppState| &mut state.draft)
        .build(kit)
        .key(COMPOSER_INPUT_KEY);

    let send = el()
        .key("timeline-send")
        .role("button")
        .label("Send (not available yet)")
        .description("Sending becomes available in a later task.")
        .disabled(true)
        .focusable(false)
        .px(12.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.surface_disabled)
        .border(1.0, kit.c.border_base)
        .child(
            text("Send")
                .font(kit.ty.small_medium)
                .color(kit.c.text_faint)
                .truncate(),
        );

    let card = col()
        .key(COMPOSER_REGION_KEY)
        .role("region")
        .label("Composer")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.lg)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(input)
        .child(
            row()
                .key("timeline-composer-actions")
                .w_full()
                .min_w(0.0)
                .min_h(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("Draft only · sending is not enabled yet")
                        .key("timeline-composer-note")
                        .font(kit.ty.caption())
                        .color(tokens.muted_foreground)
                        .grow(1.0)
                        .shrink()
                        .truncate(),
                )
                .child(send),
        );

    col()
        .key("timeline-composer-slot")
        .w_full()
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .pt(8.0)
        .pb(12.0)
        .items_center()
        .fill(kit.c.page)
        .child(card)
}
