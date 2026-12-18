//! On-demand MCP settings dialog.
//!
//! The dialog renders the complete server list from the worker and exposes
//! read-only status plus explicit per-server enable/disable and trust
//! (`ask`/`auto`) controls. No mutation happens on open, reload or render; each
//! control sends a single-field `PATCH /api/mcp/servers/:name` only when the
//! user activates it. The panel is docked inside the workspace body rather than
//! placed behind a modal overlay, so chat and tool approvals stay usable while
//! settings are open.

use anvil_client::protocol::api::{McpServerStatus, McpTransport, McpTrust};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, LoadState, McpUpdateField};
use crate::theme::AnvilTokens;

/// Stable key for the open MCP settings dialog surface.
pub const MCP_DIALOG_KEY: &str = "mcp-settings-dialog";
/// Stable key for the dialog heading.
pub const MCP_DIALOG_TITLE_KEY: &str = "mcp-settings-title";
/// Stable key for the connected/total summary line.
pub const MCP_DIALOG_SUMMARY_KEY: &str = "mcp-settings-summary";
/// Stable key for the reload control.
pub const MCP_DIALOG_RELOAD_KEY: &str = "mcp-settings-reload";
/// Stable key for the close control.
pub const MCP_DIALOG_CLOSE_KEY: &str = "mcp-settings-close";
/// Stable key for the loading status line.
pub const MCP_DIALOG_LOADING_KEY: &str = "mcp-settings-loading";
/// Stable key for the settings-level error banner.
pub const MCP_DIALOG_ERROR_KEY: &str = "mcp-settings-error";
/// Stable key for the empty/none-configured state.
pub const MCP_DIALOG_EMPTY_KEY: &str = "mcp-settings-empty";
/// Stable key for the server card list container.
pub const MCP_DIALOG_LIST_KEY: &str = "mcp-settings-list";
/// Stable key for the configuration help card.
pub const MCP_DIALOG_HELP_KEY: &str = "mcp-settings-help";
/// Stable key for the visible ask/auto trust explanation.
pub const MCP_DIALOG_TRUST_COPY_KEY: &str = "mcp-settings-trust-copy";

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

/// Stable key for one MCP server status card.
pub fn mcp_server_key(name: &str) -> String {
    format!("mcp-server-{}", sanitize_key(name))
}

/// Stable key for one reported tool-name chip on a server card.
pub fn mcp_server_tool_key(name: &str, index: usize) -> String {
    format!("{}-tool-{index}", mcp_server_key(name))
}

/// Stable key for one server's explicit enable/disable control.
pub fn mcp_server_toggle_key(name: &str) -> String {
    format!("{}-toggle", mcp_server_key(name))
}

/// Stable key for one server's explicit `ask` trust control.
pub fn mcp_server_trust_ask_key(name: &str) -> String {
    format!("{}-trust-ask", mcp_server_key(name))
}

/// Stable key for one server's explicit `auto` trust control.
pub fn mcp_server_trust_auto_key(name: &str) -> String {
    format!("{}-trust-auto", mcp_server_key(name))
}

/// Stable key for the per-server control row.
pub fn mcp_server_controls_key(name: &str) -> String {
    format!("{}-controls", mcp_server_key(name))
}

/// Stable key for the per-server saving indicator.
pub fn mcp_server_pending_key(name: &str) -> String {
    format!("{}-pending", mcp_server_key(name))
}

/// Stable key for the per-server update error alert.
pub fn mcp_server_update_error_key(name: &str) -> String {
    format!("{}-update-error", mcp_server_key(name))
}

fn status_badge(key: String, label: String, color: rune::Color, kit: &Kit) -> El {
    el().key(key)
        .px(6.0)
        .py(2.0)
        .radius(kit.radius.xs)
        .fill(kit.c.layer_02)
        .shrink_by(0.0)
        .child(text(label).font(kit.ty.caption()).color(color).truncate())
}

fn transport_label(transport: McpTransport) -> &'static str {
    match transport {
        McpTransport::Stdio => "stdio",
        McpTransport::Http => "http",
    }
}

fn trust_label(trust: McpTrust) -> &'static str {
    match trust {
        McpTrust::Ask => "Trust: ask",
        McpTrust::Auto => "Trust: auto",
    }
}

fn connection_badge(server: &McpServerStatus, kit: &Kit, tokens: &AnvilTokens) -> El {
    let has_error = server
        .error
        .as_deref()
        .is_some_and(|message| !message.trim().is_empty());
    let (label, color) = if server.connected {
        ("Connected", tokens.emerald)
    } else if server.enabled && has_error {
        ("Error", kit.c.danger.fg)
    } else {
        ("Disconnected", kit.c.text_muted)
    };
    status_badge(
        format!("{}-connection", mcp_server_key(&server.name)),
        label.to_owned(),
        color,
        kit,
    )
}

#[allow(clippy::too_many_arguments)]
fn control_button(
    key: String,
    text_label: &'static str,
    accessible_label: String,
    description: String,
    enabled: bool,
    selected: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let marker = if selected { "✓ " } else { "" };
    let mut button = el()
        .key(key)
        .role("button")
        .label(accessible_label)
        .description(format!(
            "{}{}",
            if selected { "Selected. " } else { "" },
            description
        ))
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if selected {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(
            1.0,
            if selected {
                kit.c.text_accent
            } else {
                kit.c.border_strong
            },
        )
        .checked(selected)
        .a11y_selected(selected);
    if enabled {
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(on_press);
    } else {
        button = button.disabled(true).focusable(false);
    }
    button.child(
        text(format!("{marker}{text_label}"))
            .font(kit.ty.small_medium)
            .color(if !enabled && !selected {
                kit.c.text_faint
            } else {
                kit.c.text_base
            })
            .truncate(),
    )
}

fn trust_copy_card(kit: &Kit, tokens: &AnvilTokens) -> El {
    col()
        .key(MCP_DIALOG_TRUST_COPY_KEY)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Trust and approvals")
                .key("mcp-settings-trust-copy-title")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(
                "Ask requires your approval before a server writes or acts. Auto lets the server act without asking for each tool action. Choose a setting explicitly; opening or reloading this dialog never changes a server.",
            )
            .key("mcp-settings-trust-copy-body")
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .wrap()
            .w_full()
            .min_w(0.0),
        )
}

fn server_card(state: &AppState, server: &McpServerStatus, kit: &Kit, tokens: &AnvilTokens) -> El {
    let base = mcp_server_key(&server.name);
    let connection = if server.connected {
        "Connected"
    } else if server.enabled
        && server
            .error
            .as_deref()
            .is_some_and(|message| !message.trim().is_empty())
    {
        "Error"
    } else {
        "Disconnected"
    };
    let enabled_label = if server.enabled {
        "Enabled"
    } else {
        "Disabled"
    };
    let label = format!(
        "MCP server {}: {} transport, {}, {}, {}",
        server.name,
        transport_label(server.transport),
        enabled_label,
        connection,
        trust_label(server.trust)
    );

    let mut card = col()
        .key(base.clone())
        .role("region")
        .label(label)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text(server.name.clone())
                .key(format!("{base}-name"))
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(
            row()
                .key(format!("{base}-badges"))
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .flex_wrap()
                .child(status_badge(
                    format!("{base}-transport"),
                    format!("Transport: {}", transport_label(server.transport)),
                    kit.c.text_accent,
                    kit,
                ))
                .child(status_badge(
                    format!("{base}-enabled"),
                    enabled_label.to_owned(),
                    if server.enabled {
                        kit.c.text_base
                    } else {
                        kit.c.text_muted
                    },
                    kit,
                ))
                .child(connection_badge(server, kit, tokens))
                .child(status_badge(
                    format!("{base}-trust"),
                    trust_label(server.trust).to_owned(),
                    match server.trust {
                        McpTrust::Ask => tokens.warning,
                        McpTrust::Auto => tokens.emerald,
                    },
                    kit,
                )),
        )
        .child(
            text(format!("Tools: {}", server.tool_count))
                .key(format!("{base}-tool-count"))
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .w_full()
                .min_w(0.0),
        );

    if !server.tools.is_empty() {
        let mut tools = row()
            .key(format!("{base}-tools"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .flex_wrap();
        for (index, tool_name) in server.tools.iter().enumerate() {
            tools = tools.child(
                el().key(mcp_server_tool_key(&server.name, index))
                    .px(6.0)
                    .py(2.0)
                    .radius(kit.radius.xs)
                    .fill(tokens.surface_sunken)
                    .border(1.0, kit.c.border_base)
                    .shrink_by(0.0)
                    .child(
                        text(tool_name.clone())
                            .font(kit.ty.mono)
                            .color(kit.c.text_base)
                            .truncate(),
                    ),
            );
        }
        card = card.child(tools);
    }

    let load_in_flight = state.mcp_load_in_flight();
    let enabled_pending = state.mcp_server_field_pending(&server.name, McpUpdateField::Enabled);
    let trust_pending = state.mcp_server_field_pending(&server.name, McpUpdateField::Trust);
    let effective_trust = state.mcp_server_effective_trust(server);
    let toggle_label = if server.enabled { "Disable" } else { "Enable" };
    let toggle_action = !server.enabled;
    let toggle_name = server.name.clone();
    let toggle = control_button(
        mcp_server_toggle_key(&server.name),
        toggle_label,
        format!("{toggle_label} {}", server.name),
        format!(
            "{toggle_label} MCP server {}. Changes apply only after the server confirms.",
            server.name
        ),
        !load_in_flight && !enabled_pending,
        false,
        move |state: &mut AppState, _tx: &mut Tx| {
            let _ = state.set_mcp_server_enabled(&toggle_name, toggle_action);
        },
        kit,
        tokens,
    );
    let ask_name = server.name.clone();
    let ask = control_button(
        mcp_server_trust_ask_key(&server.name),
        "Ask",
        format!("Set {} trust to ask", server.name),
        format!(
            "Ask: require your approval before {} writes or acts on tool calls.",
            server.name
        ),
        !load_in_flight && !trust_pending,
        effective_trust == McpTrust::Ask,
        move |state: &mut AppState, _tx: &mut Tx| {
            let _ = state.set_mcp_server_trust(&ask_name, McpTrust::Ask);
        },
        kit,
        tokens,
    );
    let auto_name = server.name.clone();
    let auto = control_button(
        mcp_server_trust_auto_key(&server.name),
        "Auto",
        format!("Set {} trust to auto", server.name),
        format!(
            "Auto: let {} act without asking for approval on each tool action.",
            server.name
        ),
        !load_in_flight && !trust_pending,
        effective_trust == McpTrust::Auto,
        move |state: &mut AppState, _tx: &mut Tx| {
            let _ = state.set_mcp_server_trust(&auto_name, McpTrust::Auto);
        },
        kit,
        tokens,
    );
    let controls = row()
        .key(mcp_server_controls_key(&server.name))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .items_center()
        .flex_wrap()
        .child(toggle)
        .child(
            text("Trust:")
                .key(format!("{base}-trust-label"))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
        )
        .child(ask)
        .child(auto);
    card = card.child(controls);

    if state.mcp_server_saving(&server.name) {
        card = card.child(
            text("Saving…")
                .key(mcp_server_pending_key(&server.name))
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    if let Some(error) = server
        .error
        .as_deref()
        .filter(|message| !message.trim().is_empty())
    {
        card = card.child(
            text(format!("Server error: {error}"))
                .key(format!("{base}-error"))
                .role("status")
                .font(kit.ty.mono)
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }

    if let Some(error) = state.mcp_server_update_error(&server.name) {
        card = card.child(
            text(error.to_owned())
                .key(mcp_server_update_error_key(&server.name))
                .role("alert")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }
    card
}

fn empty_state(kit: &Kit, tokens: &AnvilTokens) -> El {
    col()
        .key(MCP_DIALOG_EMPTY_KEY)
        .role("status")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("No MCP servers configured yet.")
                .key("mcp-settings-empty-title")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(
                "MCP servers let Anvil use external tools such as files, issue trackers or documentation. Add one entry to the config file, then Reload to connect.",
            )
            .key("mcp-settings-empty-copy")
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .wrap()
            .w_full()
            .min_w(0.0),
        )
}

fn help_card(kit: &Kit, tokens: &AnvilTokens) -> El {
    col()
        .key(MCP_DIALOG_HELP_KEY)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Server configuration")
                .key("mcp-settings-help-title")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text("Config file: ~/.anvil/mcp.json (or set ANVIL_MCP_CONFIG).")
                .key("mcp-settings-help-config")
                .font(kit.ty.mono)
                .color(kit.c.text_base)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(
                "No servers configured? Add one entry and choose Reload. Keep trust set to ask unless a server should act without approval.",
            )
            .key("mcp-settings-help-note")
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .wrap()
            .w_full()
            .min_w(0.0),
        )
}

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
        MCP_DIALOG_CLOSE_KEY,
        "Close",
        "Close MCP settings and restore focus to the trigger",
        true,
        kit,
    )
    .on_press(|state: &mut AppState, tx: &mut Tx| {
        let ring = tx.by_keys();
        if let Some((scope, key)) = state.dismiss_mcp_settings() {
            tx.focus_in(scope, key, ring);
        }
    })
}

/// Dismisses the open MCP dialog on Escape and restores focus to its trigger.
pub fn handle_mcp_escape(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !state.mcp_settings.open {
        return false;
    }
    let ring = tx.by_keys();
    if let Some((scope, key)) = state.dismiss_mcp_settings() {
        tx.focus_in(scope, key, ring);
    }
    true
}

/// Renders the docked MCP settings dialog when open.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens, width: f32) -> Option<El> {
    if !state.mcp_settings.open {
        return None;
    }
    let servers = state.mcp_settings.servers.as_deref();
    let connected = servers
        .map(|list| list.iter().filter(|server| server.connected).count())
        .unwrap_or(0);
    let summary = match servers {
        Some(list) => format!("{connected} / {} connected", list.len()),
        None => "Not loaded".to_owned(),
    };
    let reload_in_flight = state.mcp_reload_in_flight();
    let request_in_flight = state.mcp_request_in_flight();
    let reload_label = if reload_in_flight {
        "Reloading…"
    } else {
        "Reload"
    };
    let reload_description = if request_in_flight {
        "Reloading MCP servers; wait for the current request to finish"
    } else {
        "Reload MCP server configuration from the server"
    };
    let reload_button = action_button(
        MCP_DIALOG_RELOAD_KEY,
        reload_label,
        reload_description,
        !request_in_flight,
        kit,
    );
    let reload_button = if request_in_flight {
        reload_button
    } else {
        reload_button.on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.reload_mcp_servers();
        })
    };

    let header = col()
        .key("mcp-settings-header")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .shrink_by(0.0)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .key("mcp-settings-title-row")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("MCP servers")
                        .key(MCP_DIALOG_TITLE_KEY)
                        .role("heading")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(close_button(kit)),
        )
        .child(
            row()
                .key("mcp-settings-summary-row")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(summary)
                        .key(MCP_DIALOG_SUMMARY_KEY)
                        .font(kit.ty.caption())
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(reload_button),
        );

    let mut content = col()
        .key("mcp-settings-content")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0);

    match &state.mcp_settings.status {
        LoadState::Loading => {
            let message = if servers.is_some() {
                "Refreshing MCP servers…"
            } else {
                "Loading MCP servers…"
            };
            content = content.child(
                text(message)
                    .key(MCP_DIALOG_LOADING_KEY)
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        }
        LoadState::Failed(error) => {
            content = content.child(
                text(error.message.clone())
                    .key(MCP_DIALOG_ERROR_KEY)
                    .role("alert")
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap_anywhere()
                    .w_full()
                    .min_w(0.0),
            );
        }
        LoadState::Idle | LoadState::Ready => {}
    }

    content = content.child(trust_copy_card(kit, tokens));

    if let Some(list) = servers {
        if list.is_empty() {
            content = content.child(empty_state(kit, tokens));
        } else {
            let mut cards = col()
                .key(MCP_DIALOG_LIST_KEY)
                .role("list")
                .label("MCP servers")
                .w_full()
                .min_w(0.0)
                .gap(8.0);
            for server in list {
                cards = cards.child(server_card(state, server, kit, tokens));
            }
            content = content.child(cards);
        }
    } else if matches!(state.mcp_settings.status, LoadState::Idle) {
        content = content.child(
            text("MCP servers have not been loaded yet.")
                .key("mcp-settings-idle")
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    content = content.child(help_card(kit, tokens));

    let scroller = col()
        .key("mcp-settings-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(content);

    Some(
        col()
            .key(MCP_DIALOG_KEY)
            .role("dialog")
            .label("MCP server settings")
            .description("MCP server status, configuration reload, and explicit availability and trust settings")
            .w(width)
            .shrink_by(0.0)
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(kit.c.bg_deep)
            .border(1.0, kit.c.border_base)
            .on_key_preview(handle_mcp_escape)
            .child(header)
            .child(scroller),
    )
}
