//! Anchored composer: scoped TextArea draft, Verify toggle and submit intent.
//!
//! Plain Enter submits outside IME preedit, Shift+Enter inserts a newline and empty input does not
//! emit an intent. Draft text is persisted off-thread by `AppState::on_draft_edited`.

use anvil_client::protocol::api::ParentTurnId;
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};

use crate::app::{AppState, CONTENT_MAX_WIDTH};
use crate::theme::AnvilTokens;

/// Key for the composer text field; starter prompts request focus on this key.
pub const COMPOSER_INPUT_KEY: &str = "timeline-composer-input";
/// Anchored composer region key.
pub const COMPOSER_REGION_KEY: &str = "timeline-composer";
/// Verify toggle key.
pub const COMPOSER_VERIFY_KEY: &str = "composer-verify";
/// Send/steer button key.
pub const COMPOSER_SEND_KEY: &str = "timeline-send";
/// Stop button key while a turn is streaming.
pub const COMPOSER_STOP_KEY: &str = "composer-stop";
/// Hint and transient composer status key.
pub const COMPOSER_NOTE_KEY: &str = "timeline-composer-note";
/// Transient draft-saving status key; kept separate from the hint so saving never shifts it.
pub const COMPOSER_SAVE_STATUS_KEY: &str = "timeline-composer-save-status";
/// Attach-files button key (native picker; drops land on the composer slot).
pub const COMPOSER_ATTACH_KEY: &str = "composer-attach";
/// Staged-attachment chip keys live with the chip view; re-exported here so
/// existing composer-key callers keep one import path.
pub use crate::views::attachments::{COMPOSER_ATTACHMENT_KEY_PREFIX, composer_attachment_key};

fn branch_scope(thread_id: Option<&str>) -> String {
    let raw = thread_id.unwrap_or("local");
    let mut safe = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    let trimmed = safe.trim_matches('-');
    if trimmed.is_empty() {
        "local".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Stable scoped key for the cancellable branch-parent banner above the composer.
pub fn branch_banner_key(thread_id: Option<&str>) -> String {
    format!("composer-branch-banner-{}", branch_scope(thread_id))
}

/// Stable scoped key for cancelling the selected branch parent.
pub fn branch_cancel_key(thread_id: Option<&str>) -> String {
    format!("composer-branch-cancel-{}", branch_scope(thread_id))
}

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
            state.set_draft_text(prompt.clone());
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

const COMPOSER_HINT: &str = "Enter to send · Shift+Enter for a new line";

fn composer_note(state: &AppState) -> String {
    if state.has_uploading_attachments_for_current_scope() {
        return "Uploading attachments… · Enter to send · Shift+Enter for a new line".to_owned();
    }
    if state
        .staged_attachments_for_current_scope()
        .iter()
        .any(|entry| entry.removing)
    {
        return "Removing attachment… · Enter to send · Shift+Enter for a new line".to_owned();
    }
    if state.is_draft_incognito() {
        return "Incognito draft · kept in memory only · server history is separate".to_owned();
    }
    if let Some(error) = state.draft_store.last_error() {
        return format!("Draft not saved: {error}");
    }
    if state.is_selected_streaming() {
        if state.is_stopping_selected() {
            return "Stopping the current turn…".to_owned();
        }
        if state.steer_in_flight_for_selected() {
            return "Sending steering input…".to_owned();
        }
        return "Anvil is responding. Type to steer it, or stop and edit your message.".to_owned();
    }
    COMPOSER_HINT.to_owned()
}

/// Builds the bottom-anchored composer slot, bounded to the content column width.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let streaming = state.is_selected_streaming();
    let input = TextArea::new(&state.draft)
        .label("Message composer")
        .description(
            "Unsent draft for the active conversation. Enter to send, Shift+Enter for a new line. Shortcuts: Ctrl+N new chat, Ctrl+B sidebar, Ctrl+K quick switcher (Cmd replaces Ctrl on macOS).",
        )
        .placeholder(if streaming {
            "Add a correction or steer the answer…"
        } else {
            "Ask a follow-up..."
        })
        .width(None)
        .rows(2)
        .plain()
        .on_edit(|state: &mut AppState| &mut state.draft)
        .on_change(|state: &mut AppState, _tx: &mut Tx| {
            state.on_draft_edited();
        })
        .on_submit(|state: &mut AppState, _tx: &mut Tx| {
            state.submit_composer();
        })
        .build(kit)
        .key(COMPOSER_INPUT_KEY);

    let verify_label = if state.verify {
        "Turn verification off"
    } else {
        "Turn verification on"
    };
    let verify_hint = if state.verify {
        "Fact-check pass on"
    } else {
        "Fact-check pass off"
    };
    let verify_button = el()
        .key(COMPOSER_VERIFY_KEY)
        .role("button")
        .label(verify_label)
        .description(format!("Verify: {verify_hint}"))
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(10.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(if state.verify {
            kit.c.bg_accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(
            1.0,
            if state.verify {
                kit.c.border_strong
            } else {
                kit.c.border_base
            },
        )
        .on_press(|state: &mut AppState| {
            state.toggle_verify();
        })
        .child(
            text(if state.verify {
                "Verify: On"
            } else {
                "Verify: Off"
            })
            .font(kit.ty.small_medium)
            .color(if state.verify {
                kit.c.submit_fg
            } else {
                tokens.text_secondary
            })
            .truncate(),
        );

    let steerable = state.steer_target().is_some();
    let steering_pending = state.steer_in_flight_for_selected();
    let submission_busy = state.submission_busy_for_selected();
    let reconcile_blocked = state.is_reconcile_blocked_for_selected();
    let can_send = state.can_submit_composer()
        && !submission_busy
        && !reconcile_blocked
        && (!streaming || (steerable && !steering_pending));
    let send_label = if streaming {
        "Send steering input"
    } else {
        "Send message"
    };
    let send_description = if reconcile_blocked {
        "Wait for server state reconciliation before sending"
    } else if state.has_uploading_attachments_for_current_scope() {
        "Wait for attachments to finish uploading"
    } else if state.has_unresolved_attachments_for_current_scope() {
        "Wait for the attachment removal to finish"
    } else if submission_busy || steering_pending {
        "Wait for the pending message or steering request"
    } else if streaming {
        if !steerable {
            "Wait for the response to start before steering"
        } else if can_send {
            "Send steering input (Enter)"
        } else {
            "Type a steering message to send"
        }
    } else if can_send {
        "Send message (Enter)"
    } else {
        "Type a message to send"
    };
    let mut send = el()
        .key(COMPOSER_SEND_KEY)
        .role("button")
        .label(send_label)
        .description(send_description)
        .px(12.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(if can_send {
            kit.c.bg_accent
        } else {
            kit.c.surface_disabled
        })
        .border(1.0, kit.c.border_base);
    if can_send {
        send = send
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(|state: &mut AppState| {
                state.submit_composer();
            });
    } else {
        send = send.disabled(true).focusable(false);
    }
    let send = send.child(
        text(if streaming { "Steer" } else { "Send" })
            .font(kit.ty.small_medium)
            .color(if can_send {
                kit.c.submit_fg
            } else {
                kit.c.text_faint
            })
            .truncate(),
    );

    // Attach button: native multi-file picker whose answer (or cancellation)
    // goes through the same staging path as drops. Cancellation is a no-op.
    let attach_button = el()
        .key(COMPOSER_ATTACH_KEY)
        .role("button")
        .label("Attach files")
        .description("Attach files or images")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(10.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_base)
        .on_press(|_state: &mut AppState, tx: &mut Tx| {
            let options = rune::FileDialogOptions {
                title: "Attach files".into(),
                confirm_label: Some("Attach".into()),
                ..rune::FileDialogOptions::default()
            };
            tx.open_files(options, |state: &mut AppState, result, _tx| {
                if let Ok(Some(files)) = result {
                    state.accept_attachment_files(&files);
                }
            });
        })
        .child(
            text("Attach")
                .font(kit.ty.small_medium)
                .color(tokens.text_secondary)
                .truncate(),
        );

    let note = composer_note(state);
    let show_saving_draft = state.draft_store.is_saving() && note == COMPOSER_HINT;
    let mut actions = row()
        .key("timeline-composer-actions")
        .w_full()
        .min_w(0.0)
        .min_h(0.0)
        .items_center()
        .gap(8.0)
        .child(attach_button)
        .child(verify_button)
        .child(
            text(note)
                .key(COMPOSER_NOTE_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .grow(1.0)
                .shrink()
                .truncate(),
        );
    if show_saving_draft {
        actions = actions.child(
            text("Saving draft…")
                .key(COMPOSER_SAVE_STATUS_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .shrink_by(0.0),
        );
    }
    if streaming {
        let stopping = state.is_stopping_selected();
        let stop_target = state.stop_target_for_selected().is_some();
        let can_stop = stop_target && !stopping;
        let stop_text = if stopping { "Stopping…" } else { "Stop" };
        let stop_description = if stopping {
            "Waiting for the current turn to stop"
        } else if stop_target {
            "Stop generating"
        } else {
            "Wait for the response to start before stopping"
        };
        let mut stop = el()
            .key(COMPOSER_STOP_KEY)
            .role("button")
            .label(if stopping {
                "Stopping turn"
            } else {
                "Stop generating"
            })
            .description(stop_description)
            .px(12.0)
            .py(6.0)
            .radius(kit.radius.md)
            .fill(if can_stop {
                kit.c.bg_button_neutral
            } else {
                kit.c.surface_disabled
            })
            .border(1.0, kit.c.border_base);
        if can_stop {
            stop = stop
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .on_press(|state: &mut AppState| {
                    state.request_stop_selected();
                });
        } else {
            stop = stop.disabled(true).focusable(false);
        }
        let stop = stop.child(
            text(stop_text)
                .font(kit.ty.small_medium)
                .color(if can_stop {
                    tokens.secondary_foreground
                } else {
                    kit.c.text_faint
                })
                .truncate(),
        );
        actions = actions.child(stop);
    }
    let actions = actions.child(send);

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
        .child(actions);

    let mut slot = col()
        .key("timeline-composer-slot")
        .w_full()
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .pt(8.0)
        .pb(12.0)
        .gap(6.0)
        .items_center()
        .fill(if state.attachment_drop_hover {
            tokens.surface_sunken
        } else {
            kit.c.page
        })
        .on_drop_hover(|state: &mut AppState, over, _tx| {
            state.attachment_drop_hover = over;
        })
        .on_drop_files(|state: &mut AppState, files, _tx| {
            state.attachment_drop_hover = false;
            state.accept_attachment_files(files);
        });
    if let Some(parent) = state.branch_parent.as_ref() {
        let thread_id = state.selected_thread_id.as_deref();
        let (message, description) = match parent {
            ParentTurnId::Turn(id) => (
                format!("Branching from turn {id}. Next message becomes a sibling branch."),
                format!("Branch parent selected: {id}"),
            ),
            ParentTurnId::Root => (
                "Branch parent is root. Next message starts a new root branch.".to_owned(),
                "Branch parent selected: root (parentTurnId null)".to_owned(),
            ),
            ParentTurnId::Omitted => (
                "Next message starts a new branch.".to_owned(),
                "Branch parent selected".to_owned(),
            ),
        };
        let banner_key = branch_banner_key(thread_id);
        let cancel_key = branch_cancel_key(thread_id);
        slot = slot.child(
            row()
                .key(banner_key.clone())
                .role("status")
                .label("Branch parent selected")
                .description(description)
                .w_full()
                .max_w(CONTENT_MAX_WIDTH)
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .px(10.0)
                .py(6.0)
                .radius(kit.radius.md)
                .fill(tokens.surface_sunken)
                .border(1.0, kit.c.border_base)
                .child(
                    text(message)
                        .key(format!("{banner_key}-message"))
                        .font(kit.ty.caption())
                        .color(tokens.brand)
                        .wrap()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0),
                )
                .child(
                    el().key(cancel_key)
                        .role("button")
                        .label("Cancel branching")
                        .description("Clear the selected branch parent and send normally")
                        .focusable(true)
                        .tab_always(true)
                        .press_on_return()
                        .focus_ring(2.0, 2.0, kit.c.border_focus)
                        .px(8.0)
                        .py(4.0)
                        .radius(kit.radius.md)
                        .fill(kit.c.bg_button_neutral)
                        .border(1.0, kit.c.border_strong)
                        .on_press(|state: &mut AppState| {
                            state.cancel_branch_parent();
                        })
                        .child(
                            text("Cancel branching")
                                .font(kit.ty.small_medium)
                                .color(kit.c.text_base)
                                .truncate(),
                        ),
                ),
        );
    }
    // Staged attachment chips for the current draft scope (07.03): filename,
    // per-file progress, and accessible retry/remove actions.
    if !state.staged_attachments_for_current_scope().is_empty() {
        slot = slot.child(crate::views::attachments::attachment_bar(
            state, kit, tokens,
        ));
    }
    slot.child(card)
}
