//! On-demand GitHub Copilot connection dialog.
//!
//! The dialog fetches provider auth truth when opened, starts a device flow
//! only on explicit request, displays the one-time user code and verification
//! URI, and polls with the device code on an interval driven by the injected
//! clock. The device code is a credential: it is never rendered, persisted or
//! placed in errors or accessibility text. The panel is docked beside usable
//! chat rather than shown behind a modal overlay.

use anvil_client::protocol::api::CopilotDeviceFlowStatus;
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, LoadState};
use crate::theme::AnvilTokens;

/// Stable key for the open Copilot connection dialog surface.
pub const COPILOT_DIALOG_KEY: &str = "copilot-dialog";
/// Stable key for the dialog heading.
pub const COPILOT_DIALOG_TITLE_KEY: &str = "copilot-title";
/// Stable key for the connection state summary line.
pub const COPILOT_DIALOG_STATE_KEY: &str = "copilot-connection-state";
/// Stable key for the account label when one is available.
pub const COPILOT_DIALOG_ACCOUNT_KEY: &str = "copilot-account";
/// Stable key for the close control.
pub const COPILOT_DIALOG_CLOSE_KEY: &str = "copilot-close";
/// Stable key for the auth-loading status line.
pub const COPILOT_DIALOG_LOADING_KEY: &str = "copilot-loading";
/// Stable key for the dialog-level error alert.
pub const COPILOT_DIALOG_ERROR_KEY: &str = "copilot-error";
/// Stable key for a provider-reported auth error.
pub const COPILOT_DIALOG_PROVIDER_ERROR_KEY: &str = "copilot-provider-error";
/// Stable key for retrying a failed auth fetch.
pub const COPILOT_DIALOG_RETRY_KEY: &str = "copilot-retry-auth";
/// Stable key for the disconnect control.
pub const COPILOT_DIALOG_DISCONNECT_KEY: &str = "copilot-disconnect";
/// Stable key for the generate-device-code control.
pub const COPILOT_DIALOG_START_KEY: &str = "copilot-start";
/// Stable key for the device-flow card.
pub const COPILOT_DIALOG_FLOW_KEY: &str = "copilot-flow";
/// Stable key for the device-flow instructions.
pub const COPILOT_DIALOG_FLOW_INSTRUCTIONS_KEY: &str = "copilot-flow-instructions";
/// Stable key for the one-time user code.
pub const COPILOT_DIALOG_USER_CODE_KEY: &str = "copilot-user-code";
/// Stable key for the verification URI.
pub const COPILOT_DIALOG_VERIFICATION_URI_KEY: &str = "copilot-verification-uri";
/// Stable key for the explicit open-GitHub control.
pub const COPILOT_DIALOG_OPEN_GITHUB_KEY: &str = "copilot-open-github";
/// Stable key for the polling status line.
pub const COPILOT_DIALOG_POLL_STATUS_KEY: &str = "copilot-poll-status";
/// Stable key for the polling/cancellation note.
pub const COPILOT_DIALOG_POLL_HELP_KEY: &str = "copilot-poll-help";
/// Stable key for the disconnected/connected explanatory copy.
pub const COPILOT_DIALOG_COPY_KEY: &str = "copilot-connection-copy";

fn action_button(key: &str, label: &str, description: &str, enabled: bool, kit: &Kit) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .description(description)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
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
        text(label.to_owned())
            .font(kit.ty.small_medium)
            .color(if enabled {
                kit.c.text_base
            } else {
                kit.c.text_faint
            })
            .truncate(),
    )
}

fn close_button(kit: &Kit) -> El {
    action_button(
        COPILOT_DIALOG_CLOSE_KEY,
        "Close",
        "Close GitHub Copilot settings and restore focus to the trigger",
        true,
        kit,
    )
    .on_press(|state: &mut AppState, tx: &mut Tx| {
        let ring = tx.by_keys();
        if let Some((scope, key)) = state.dismiss_copilot() {
            tx.focus_in(scope, key, ring);
        }
    })
}

fn poll_status_text(state: &AppState) -> &'static str {
    if state.copilot_poll_in_flight() {
        return "Checking authorization with GitHub…";
    }
    match state
        .copilot
        .flow
        .as_ref()
        .and_then(|flow| flow.last_status)
    {
        Some(CopilotDeviceFlowStatus::SlowDown) => {
            "GitHub asked to slow down. The next check will wait longer."
        }
        _ => "Waiting for GitHub authorization…",
    }
}

fn flow_card(
    state: &AppState,
    user_code: &str,
    verification_uri: &str,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let uri_valid = crate::views::sources::validate_external_url(verification_uri).is_some();
    let uri_for_press = verification_uri.to_owned();
    let mut open_button = action_button(
        COPILOT_DIALOG_OPEN_GITHUB_KEY,
        "Open GitHub device activation",
        "Open the GitHub device activation page in your browser. Nothing opens automatically.",
        uri_valid,
        kit,
    );
    if uri_valid {
        open_button = open_button.on_press(move |state: &mut AppState, _tx: &mut Tx| {
            if !state.open_external_url(&uri_for_press) {
                state.copilot.error = Some(
                    "Could not open GitHub in your browser. Open the verification link manually."
                        .to_owned(),
                );
            }
        });
    }
    col()
        .key(COPILOT_DIALOG_FLOW_KEY)
        .role("region")
        .label("GitHub device activation")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Enter this one-time code on GitHub to connect your subscription.")
                .key(COPILOT_DIALOG_FLOW_INSTRUCTIONS_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text("One-time code")
                .key("copilot-user-code-label")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(user_code.to_owned())
                .key(COPILOT_DIALOG_USER_CODE_KEY)
                .role("text")
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .selectable(true)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text("Verification page")
                .key("copilot-verification-uri-label")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(verification_uri.to_owned())
                .key(COPILOT_DIALOG_VERIFICATION_URI_KEY)
                .role("text")
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .selectable(true)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(
            row()
                .key("copilot-flow-actions")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .flex_wrap()
                .child(open_button),
        )
        .child(
            text(poll_status_text(state).to_owned())
                .key(COPILOT_DIALOG_POLL_STATUS_KEY)
                .role("status")
                .font(kit.ty.small_medium)
                .color(kit.c.text_accent)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(
                "This dialog checks GitHub automatically while open. Close cancels the device code and stops polling.",
            )
            .key(COPILOT_DIALOG_POLL_HELP_KEY)
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .wrap()
            .w_full()
            .min_w(0.0),
        )
}

/// Dismisses the open Copilot dialog on Escape and restores focus to its trigger.
pub fn handle_copilot_escape(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !state.copilot.open {
        return false;
    }
    let ring = tx.by_keys();
    if let Some((scope, key)) = state.dismiss_copilot() {
        tx.focus_in(scope, key, ring);
    }
    true
}

/// Renders the docked Copilot connection dialog when open.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens, width: f32) -> Option<El> {
    if !state.copilot.open {
        return None;
    }
    let auth_loading = state.copilot_auth_loading();
    let auth = state.copilot.auth.as_ref();
    let connected = state.copilot_connected();
    let flow = state.copilot.flow.as_ref();
    let start_in_flight = state.copilot_start_in_flight();
    let disconnect_in_flight = state.copilot_disconnect_in_flight();
    let auth_failed = matches!(state.copilot.auth_status, LoadState::Failed(_));

    let state_text = if auth.is_none() && auth_loading {
        "Checking connection…"
    } else if connected {
        "Connected"
    } else if flow.is_some() {
        "Not connected — device flow in progress"
    } else if auth.is_some() {
        "Not connected"
    } else {
        "Connection status unavailable"
    };

    let mut header_right = row()
        .key("copilot-header-actions")
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .flex_wrap();
    if auth_failed && !auth_loading {
        let retry = action_button(
            COPILOT_DIALOG_RETRY_KEY,
            "Retry",
            "Retry loading GitHub Copilot connection status",
            true,
            kit,
        )
        .on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.retry_copilot_auth();
        });
        header_right = header_right.child(retry);
    }
    header_right = header_right.child(close_button(kit));

    let header = col()
        .key("copilot-header")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .shrink_by(0.0)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .key("copilot-title-row")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("GitHub Copilot")
                        .key(COPILOT_DIALOG_TITLE_KEY)
                        .role("heading")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(header_right),
        )
        .child(
            text(state_text.to_owned())
                .key(COPILOT_DIALOG_STATE_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(if connected {
                    tokens.emerald
                } else {
                    kit.c.text_muted
                })
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    let mut content = col()
        .key("copilot-content")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0);

    if auth_loading && auth.is_some() {
        content = content.child(
            text("Refreshing GitHub Copilot connection…")
                .key(COPILOT_DIALOG_LOADING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    } else if auth_loading && auth.is_none() {
        content = content.child(
            text("Checking GitHub Copilot connection…")
                .key(COPILOT_DIALOG_LOADING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    if let Some(error) = state.copilot.error.as_deref() {
        content = content.child(
            text(error.to_owned())
                .key(COPILOT_DIALOG_ERROR_KEY)
                .role("alert")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }

    if let Some(provider_error) = state.copilot_provider_error() {
        content = content.child(
            text(format!("Provider error: {provider_error}"))
                .key(COPILOT_DIALOG_PROVIDER_ERROR_KEY)
                .role("alert")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }

    if let Some(flow) = flow {
        content = content.child(flow_card(
            state,
            &flow.user_code,
            &flow.verification_uri,
            kit,
            tokens,
        ));
    } else if auth.is_some() {
        if connected {
            let mut card = col()
                .key("copilot-connected")
                .w_full()
                .min_w(0.0)
                .padding(10.0)
                .gap(6.0)
                .radius(kit.radius.md)
                .fill(tokens.surface_sunken)
                .border(1.0, kit.c.border_base)
                .child(
                    text("Connected to GitHub Copilot.")
                        .key(COPILOT_DIALOG_COPY_KEY)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .wrap()
                        .w_full()
                        .min_w(0.0),
                );
            if let Some(account) = state.copilot_account_label() {
                card = card.child(
                    text(format!("Account: {account}"))
                        .key(COPILOT_DIALOG_ACCOUNT_KEY)
                        .font(kit.ty.caption())
                        .color(kit.c.text_muted)
                        .wrap_anywhere()
                        .w_full()
                        .min_w(0.0),
                );
            }
            let label = if disconnect_in_flight {
                "Disconnecting…"
            } else {
                "Disconnect"
            };
            let description = if disconnect_in_flight {
                "Disconnecting GitHub Copilot; wait for the server response"
            } else {
                "Disconnect GitHub Copilot; changes apply only after the server confirms"
            };
            let enabled = !disconnect_in_flight && !start_in_flight;
            let mut disconnect = action_button(
                COPILOT_DIALOG_DISCONNECT_KEY,
                label,
                description,
                enabled,
                kit,
            );
            if enabled {
                disconnect = disconnect.on_press(|state: &mut AppState, _tx: &mut Tx| {
                    let _ = state.disconnect_copilot();
                });
            }
            card = card.child(
                row()
                    .key("copilot-connected-actions")
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(6.0)
                    .flex_wrap()
                    .child(disconnect),
            );
            content = content.child(card);
        } else {
            let label = if start_in_flight {
                "Starting…"
            } else {
                "Generate device code"
            };
            let description = if start_in_flight {
                "Starting the GitHub device flow; wait for the code"
            } else {
                "Generate a one-time GitHub device code to connect GitHub Copilot"
            };
            let enabled = !start_in_flight && !disconnect_in_flight && !auth_loading;
            let mut start =
                action_button(COPILOT_DIALOG_START_KEY, label, description, enabled, kit);
            if enabled {
                start = start.on_press(|state: &mut AppState, _tx: &mut Tx| {
                    let _ = state.start_copilot_device_flow();
                });
            }
            content = content.child(
                col()
                    .key("copilot-disconnected")
                    .w_full()
                    .min_w(0.0)
                    .padding(10.0)
                    .gap(6.0)
                    .radius(kit.radius.md)
                    .fill(tokens.surface_sunken)
                    .border(1.0, kit.c.border_base)
                    .child(
                        text("Connect your GitHub Copilot subscription to use Copilot models.")
                            .key(COPILOT_DIALOG_COPY_KEY)
                            .font(kit.ty.caption())
                            .color(kit.c.text_muted)
                            .wrap()
                            .w_full()
                            .min_w(0.0),
                    )
                    .child(
                        row()
                            .key("copilot-disconnected-actions")
                            .w_full()
                            .min_w(0.0)
                            .items_center()
                            .gap(6.0)
                            .flex_wrap()
                            .child(start),
                    ),
            );
        }
    }

    let scroller = col()
        .key("copilot-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(content);

    Some(
        col()
            .key(COPILOT_DIALOG_KEY)
            .role("dialog")
            .label("GitHub Copilot connection")
            .description(
                "GitHub Copilot connection status, device flow code and disconnect control",
            )
            .w(width)
            .shrink_by(0.0)
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(kit.c.bg_deep)
            .border(1.0, kit.c.border_base)
            .on_key_preview(handle_copilot_escape)
            .child(header)
            .child(scroller),
    )
}
