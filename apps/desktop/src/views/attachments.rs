//! Staged attachment chips above the composer (task 07.03).
//!
//! Each chip shows filename plus per-file progress (uploading, ready size,
//! upload/removal failure) and accessible actions: `Retry upload <filename>`
//! for failed uploads and `Remove <filename>` for every chip. Removing a
//! ready unlinked record goes through the API in `AppState`; a record already
//! linked to a turn or a removal already in flight renders a disabled
//! remove button so it cannot be issued twice.
//!
//! The same module renders stored attachment metadata on saved/live turns
//! (task 07.04): filename, size and MIME type from the server record, with
//! bytes fetched only through the explicit `Download <filename>` action.

use anvil_client::protocol::api::AttachmentRecord;
use rune::{El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::theme::AnvilTokens;
use crate::uploads::{AttachmentStageStatus, StagedAttachment, format_bytes};

/// Key prefix for one staged-attachment row: `composer-attachment-<local_id>`.
pub const COMPOSER_ATTACHMENT_KEY_PREFIX: &str = "composer-attachment-";
/// Key prefix for one chip's remove button.
pub const ATTACHMENT_REMOVE_KEY_PREFIX: &str = "composer-attachment-remove-";
/// Key prefix for one failed chip's retry button.
pub const ATTACHMENT_RETRY_KEY_PREFIX: &str = "composer-attachment-retry-";

/// Stable element key for one staged attachment row.
pub fn composer_attachment_key(local_id: &str) -> String {
    format!("{COMPOSER_ATTACHMENT_KEY_PREFIX}{local_id}")
}

/// Stable element key for one chip's remove button.
pub fn attachment_remove_key(local_id: &str) -> String {
    format!("{ATTACHMENT_REMOVE_KEY_PREFIX}{local_id}")
}

/// Stable element key for one failed chip's retry button.
pub fn attachment_retry_key(local_id: &str) -> String {
    format!("{ATTACHMENT_RETRY_KEY_PREFIX}{local_id}")
}

fn chip_action_button(
    key: String,
    label: String,
    description: String,
    enabled: bool,
    local_id: String,
    retry: bool,
    kit: &Kit,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .description(description)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_base);
    let text_label = if retry { "Retry" } else { "Remove" };
    if enabled {
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(move |state: &mut AppState, _tx: &mut Tx| {
                if retry {
                    state.retry_staged_attachment(&local_id);
                } else {
                    state.remove_staged_attachment(&local_id);
                }
            });
    } else {
        button = button.disabled(true).focusable(false);
    }
    button.child(
        text(text_label)
            .font(kit.ty.small_medium)
            .color(if enabled {
                kit.c.text_base
            } else {
                kit.c.text_faint
            })
            .truncate(),
    )
}

/// One staged-attachment chip. Failed chips get a retry action; every chip
/// gets a remove action (disabled while removing or already linked).
pub fn attachment_chip(entry: &StagedAttachment, kit: &Kit, tokens: &AnvilTokens) -> El {
    let is_error = entry.status == AttachmentStageStatus::Error;
    let local_id = entry.local_id.clone();
    let mut chip = row()
        .key(composer_attachment_key(&entry.local_id))
        .role("listitem")
        .label(format!("{} — {}", entry.filename, entry.status_label()))
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if is_error || entry.delete_error.is_some() {
            tokens.surface_sunken
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_base)
        .child(
            text(entry.filename.clone())
                .font(kit.ty.small_medium)
                .color(if is_error {
                    tokens.text_secondary
                } else {
                    kit.c.text_base
                })
                .truncate(),
        )
        .child(
            text(entry.status_label())
                .key(format!(
                    "{}status",
                    composer_attachment_key(&entry.local_id)
                ))
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .truncate(),
        );
    if is_error && !entry.removing {
        chip = chip.child(chip_action_button(
            attachment_retry_key(&local_id),
            format!("Retry upload {}", entry.filename),
            format!("Retry uploading {}", entry.filename),
            true,
            local_id.clone(),
            true,
            kit,
        ));
    }
    let linked = entry.is_linked();
    let remove_enabled = !entry.removing && !linked;
    let remove_description = if entry.removing {
        format!("Removing {}…", entry.filename)
    } else if linked {
        format!(
            "{} is already linked to a turn and cannot be removed",
            entry.filename
        )
    } else {
        format!("Remove {}", entry.filename)
    };
    chip = chip.child(chip_action_button(
        attachment_remove_key(&local_id),
        format!("Remove {}", entry.filename),
        remove_description,
        remove_enabled,
        local_id,
        false,
        kit,
    ));
    chip
}

/// Stable element key for one saved attachment row on a turn.
pub fn saved_attachment_key(turn_scope: &str, attachment_id: &str) -> String {
    format!("timeline-attachment-{turn_scope}-{attachment_id}")
}

/// Stable element key for one saved attachment's download button.
pub fn saved_attachment_download_key(turn_scope: &str, attachment_id: &str) -> String {
    format!("timeline-attachment-download-{turn_scope}-{attachment_id}")
}

/// Stable element key for one saved attachment's download status text.
pub fn saved_attachment_status_key(turn_scope: &str, attachment_id: &str) -> String {
    format!("timeline-attachment-status-{turn_scope}-{attachment_id}")
}

fn saved_attachment_row(
    state: Option<&AppState>,
    turn_scope: &str,
    record: &AttachmentRecord,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let pending = state.is_some_and(|state| state.attachment_download_pending(&record.id));
    let downloaded = state.and_then(|state| state.downloaded_attachments.get(&record.id));
    let download_error = state.and_then(|state| state.attachment_download_errors.get(&record.id));
    let size_label = format_bytes(record.size_bytes);
    let mut row = row()
        .key(saved_attachment_key(turn_scope, &record.id))
        .role("listitem")
        .label(format!(
            "{} — {} · {}",
            record.filename, size_label, record.mime_type
        ))
        .min_w(0.0)
        .w_full()
        .items_center()
        .gap(6.0)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text(record.filename.clone())
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
        .child(
            text(format!("{size_label} · {}", record.mime_type))
                .font(kit.ty.caption())
                .color(tokens.muted_foreground)
                .truncate(),
        );
    let status: Option<(String, rune::Color)> = if pending {
        Some(("Downloading…".to_owned(), tokens.muted_foreground))
    } else if let Some(bytes) = downloaded {
        Some((
            format!("Downloaded · {}", format_bytes(bytes.len() as u64)),
            kit.c.success.fg,
        ))
    } else {
        download_error.map(|error| (error.clone(), kit.c.danger.fg))
    };
    if let Some((label, color)) = status {
        row = row.child(
            text(label)
                .key(saved_attachment_status_key(turn_scope, &record.id))
                .role("status")
                .font(kit.ty.caption())
                .color(color)
                .truncate(),
        );
    }
    let attachment_id = record.id.clone();
    let enabled = !pending && downloaded.is_none();
    let mut button = el()
        .key(saved_attachment_download_key(turn_scope, &record.id))
        .role("button")
        .label(format!("Download {}", record.filename))
        .description(if pending {
            format!("Downloading {}…", record.filename)
        } else if downloaded.is_some() {
            format!("{} already downloaded", record.filename)
        } else {
            format!("Download {} from the server", record.filename)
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
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(move |state: &mut AppState, _tx: &mut Tx| {
                state.request_attachment_download(&attachment_id);
            });
    } else {
        button = button.disabled(true).focusable(false);
    }
    row.child(
        button.child(
            text(if pending {
                "Downloading…"
            } else if downloaded.is_some() {
                "Downloaded"
            } else {
                "Download"
            })
            .font(kit.ty.small_medium)
            .color(if enabled {
                kit.c.text_base
            } else {
                kit.c.text_faint
            })
            .truncate(),
        ),
    )
}

/// Stored attachment metadata for one rendered turn (task 07.04): every
/// record the server saved on the turn, rendered once (the timeline shows
/// either the live/pending turn or its saved record, never both). Bytes are
/// fetched only when the user presses a row's Download button; a missing
/// server file surfaces as an explicit missing-content status on that row.
///
/// `turn_scope` scopes element keys (a turn ID, or `pending-<thread>` before
/// the server turn binds). `state` is `None` only for the pending view,
/// whose signature predates stored-download status; its buttons still issue
/// the explicit download.
pub fn saved_attachment_list(
    state: Option<&AppState>,
    turn_scope: &str,
    records: &[AttachmentRecord],
    kit: &Kit,
    tokens: &AnvilTokens,
) -> Option<El> {
    if records.is_empty() {
        return None;
    }
    let mut list = col()
        .key(format!("timeline-attachments-{turn_scope}"))
        .role("list")
        .label("Attachments")
        .w_full()
        .min_w(0.0)
        .gap(6.0);
    for record in records {
        list = list.child(saved_attachment_row(state, turn_scope, record, kit, tokens));
    }
    Some(list)
}

/// The staged-attachment bar for the current draft scope: a wrapping row of
/// chips above the composer, so many/long chips wrap instead of overflowing
/// the content column (the web bar wraps the same way).
pub fn attachment_bar(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let mut bar = row()
        .key("composer-attachments")
        .role("list")
        .label("Staged attachments")
        .w_full()
        .max_w(crate::app::CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .flex_wrap()
        .gap(6.0);
    for entry in state.staged_attachments_for_current_scope() {
        bar = bar.child(attachment_chip(entry, kit, tokens));
    }
    bar
}
