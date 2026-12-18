//! Quick switcher overlay: search conversations by title and select by stable thread ID.
//!
//! The overlay is rendered in-window and never performs a network request. Underlying
//! overlays stay open beneath it so Escape closes only the topmost surface first.

use rune::{Color, Current, El, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::AppState;
use crate::theme::AnvilTokens;

pub const SWITCHER_BACKDROP_KEY: &str = "switcher-backdrop";
pub const SWITCHER_DIALOG_KEY: &str = "switcher-dialog";
pub const SWITCHER_TITLE_KEY: &str = "switcher-title";
pub const SWITCHER_SHORTCUTS_KEY: &str = "switcher-shortcuts";
pub const SWITCHER_SEARCH_KEY: &str = "switcher-search";
pub const SWITCHER_STATUS_KEY: &str = "switcher-status";
pub const SWITCHER_LIST_KEY: &str = "switcher-list";
pub const SWITCHER_EMPTY_KEY: &str = "switcher-empty";
pub const SWITCHER_HINT_KEY: &str = "switcher-hint";
pub const SWITCHER_CLOSE_KEY: &str = "switcher-close";

/// Stable option key for one search result, preserving the exact thread ID.
pub fn switcher_option_key(thread_id: &str) -> String {
    format!("switcher-option-{thread_id}")
}

pub fn switcher_option_title_key(thread_id: &str) -> String {
    format!("switcher-option-{thread_id}-title")
}

pub fn switcher_option_id_key(thread_id: &str) -> String {
    format!("switcher-option-{thread_id}-id")
}

pub fn switcher_option_selected_key(thread_id: &str) -> String {
    format!("switcher-option-{thread_id}-selected")
}

/// Handles navigation keys while focus is inside the switcher surface.
pub fn handle_switcher_key(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    crate::shortcuts::handle_switcher_navigation(state, ev, tx)
}

fn empty_message(state: &AppState) -> String {
    let query = state.switcher.query.text.trim();
    match state.threads.as_deref() {
        None => "Conversations are not loaded yet.".to_owned(),
        Some([]) => "No conversations available yet.".to_owned(),
        Some(_) if !query.is_empty() => format!("No conversations match \"{query}\"."),
        Some(_) => "No conversations match.".to_owned(),
    }
}

fn status_message(state: &AppState, result_count: usize) -> Option<String> {
    if result_count == 0 {
        return None;
    }
    let query = state.switcher.query.text.trim();
    if query.is_empty() {
        Some(format!(
            "{result_count} {}",
            if result_count == 1 {
                "conversation available."
            } else {
                "conversations available."
            }
        ))
    } else if result_count == 1 {
        Some(format!("1 conversation matches \"{query}\"."))
    } else {
        Some(format!("{result_count} conversations match \"{query}\"."))
    }
}

fn close_button(kit: &Kit) -> El {
    el().key(SWITCHER_CLOSE_KEY)
        .role("button")
        .label("Close quick switcher")
        .description("Dismiss the quick switcher without changing the selected conversation")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let _ = state.dismiss_quick_switcher(tx, ring);
        })
        .child(
            text("Close")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn option_row(
    thread: &anvil_client::protocol::api::ThreadSummary,
    selected: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let thread_id = thread.id.clone();
    let option_key = switcher_option_key(&thread.id);
    let title = if thread.title.trim().is_empty() {
        "(untitled)".to_owned()
    } else {
        thread.title.clone()
    };
    let mut content = col()
        .key(format!("{option_key}-content"))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title.clone())
                .key(switcher_option_title_key(&thread.id))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(
            text(format!("ID: {}", thread.id))
                .key(switcher_option_id_key(&thread.id))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );
    if selected {
        content = content.child(
            text("Selected")
                .key(switcher_option_selected_key(&thread.id))
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .truncate()
                .w_full(),
        );
    }
    let description = if selected {
        format!("Selected conversation; stable ID: {}", thread.id)
    } else {
        format!("Not selected; stable ID: {}", thread.id)
    };
    let mut option = el()
        .key(option_key)
        .role("option")
        .label(format!("{title} (ID: {})", thread.id))
        .description(description)
        .a11y_selected(selected)
        .focusable(true)
        .tab_index(-1)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(if selected {
            tokens.accent
        } else {
            Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                kit.c.text_accent
            } else {
                Color::TRANSPARENT
            },
        );
    if selected {
        option = option.current(Current::True);
    }
    option
        .on_press(move |state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let _ = state.select_switcher_thread(&thread_id, tx, ring);
        })
        .child(content)
}

/// Renders the centered quick switcher overlay above the workspace.
pub fn view(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    window_width: f32,
    window_height: f32,
) -> Option<El> {
    if !state.switcher.open {
        return None;
    }
    crate::views::markdown::prepare_view(state);
    let results = crate::shortcuts::switcher_results(state);
    let selected_id = crate::shortcuts::effective_switcher_selected_id(state);
    let panel_width = (window_width - 40.0).clamp(220.0, 520.0);
    let max_panel_height = (window_height - 40.0).clamp(220.0, 460.0);

    let search = TextInput::new(&state.switcher.query)
        .label("Search conversations")
        .description(
            "Filter conversations by title. Shortcut: Ctrl+K (Windows/Linux) or Cmd+K (macOS).",
        )
        .placeholder("Search conversations by title")
        .leading_icon(kit.glyph.search)
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.switcher.query)
        .on_change(|state: &mut AppState, _tx: &mut Tx| {
            state.switcher_query_changed();
        })
        .build(kit)
        .key(SWITCHER_SEARCH_KEY);

    let header_row = row()
        .key("switcher-header-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(
            text("Quick switcher")
                .key(SWITCHER_TITLE_KEY)
                .role("heading")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(close_button(kit));

    let mut panel = col()
        .key(SWITCHER_DIALOG_KEY)
        .role("dialog")
        .label("Quick switcher")
        .description(
            "Search conversations by title and open one by its stable thread ID. Shortcuts: Ctrl+K on Windows/Linux, Cmd+K on macOS. Up and Down move the selection, Enter opens it, and Escape dismisses without selecting.",
        )
        .w(panel_width)
        .min_w(0.0)
        .max_h(max_panel_height)
        .shrink_by(0.0)
        .min_h(0.0)
        .padding(14.0)
        .gap(8.0)
        .radius(kit.radius.lg)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_strong)
        .shadow(8.0, 28.0, Color::BLACK.alpha(0.25))
        .modal_tx(true, |state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let _ = state.dismiss_quick_switcher(tx, ring);
        })
        .on_key_preview(handle_switcher_key)
        .child(header_row)
        .child(
            text("Search conversations by title. Shortcut: Ctrl+K (Windows/Linux) or Cmd+K (macOS).")
                .key(SWITCHER_SHORTCUTS_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(search);

    if let Some(status) = status_message(state, results.len()) {
        panel = panel.child(
            text(status)
                .key(SWITCHER_STATUS_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    let mut list = col()
        .key(SWITCHER_LIST_KEY)
        .role("listbox")
        .label("Conversation results")
        .description("Filtered conversations; the selected result is marked with text.")
        .w_full()
        .min_w(0.0)
        .gap(4.0);
    if results.is_empty() {
        list = list.child(
            text(empty_message(state))
                .key(SWITCHER_EMPTY_KEY)
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    } else {
        for thread in results {
            let selected = selected_id.as_deref() == Some(thread.id.as_str());
            list = list.child(option_row(thread, selected, kit, tokens));
        }
    }

    let scroller = col()
        .key("switcher-scroll")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .max_h(240.0)
        .scroll(ScrollSpec::default())
        .child(list);

    panel = panel
        .child(scroller)
        .child(
            text("Type to filter by title. Up/Down moves the selection. Enter opens it. Escape closes without selecting.")
                .key(SWITCHER_HINT_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    Some(
        col()
            .key(SWITCHER_BACKDROP_KEY)
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .min_w(0.0)
            .min_h(0.0)
            .padding(16.0)
            .items_center()
            .justify_center()
            .fill(Color::BLACK.alpha(0.32))
            .child(panel),
    )
}
