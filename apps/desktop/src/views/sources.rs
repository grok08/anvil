//! Citation link routing, strict external URL validation and the numbered sources drawer.

use std::cell::RefCell;
use std::collections::BTreeMap;

use anvil_client::CITATION_DESTINATION_PREFIX;
use anvil_client::parse_citation_destination;
use anvil_client::protocol::events::SourceRecord;
use anvil_client::resolve_citation_destination;
use rune::{El, Key, KeyEvent, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, SourcesUiState};
use crate::theme::AnvilTokens;
use crate::worker::DEFAULT_SERVER_URL;

const MAX_EXTERNAL_URL_LEN: usize = 2048;
const MAX_AUTHORITY_LEN: usize = 255;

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

fn scope_prefix(server: &str, thread_id: &str, turn_id: &str) -> String {
    format!(
        "sources-{}-{}-{}",
        sanitize_key(server),
        sanitize_key(thread_id),
        sanitize_key(turn_id)
    )
}

/// Stable key for one turn's sources section wrapper.
pub fn drawer_section_key(server: &str, thread_id: &str, turn_id: &str) -> String {
    format!("{}-section", scope_prefix(server, thread_id, turn_id))
}

/// Stable key for the sources drawer toggle button.
pub fn drawer_toggle_key(server: &str, thread_id: &str, turn_id: &str) -> String {
    format!("{}-toggle", scope_prefix(server, thread_id, turn_id))
}

/// Stable key for the open numbered sources drawer panel.
pub fn drawer_panel_key(server: &str, thread_id: &str, turn_id: &str) -> String {
    format!("{}-panel", scope_prefix(server, thread_id, turn_id))
}

/// Stable key for the drawer dismissal button.
pub fn drawer_close_key(server: &str, thread_id: &str, turn_id: &str) -> String {
    format!("{}-close", scope_prefix(server, thread_id, turn_id))
}

/// Stable key for one numbered source row, scoped by server, thread, turn and source ID.
pub fn source_row_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-row-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

/// Stable key for one source row's explicit external-open button.
pub fn source_open_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-open-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

fn source_number_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-number-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

fn source_title_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-title-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

fn source_domain_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-domain-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

fn source_snippet_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-snippet-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

fn source_cited_key(server: &str, thread_id: &str, turn_id: &str, source_id: u32) -> String {
    format!(
        "{}-cited-{source_id}",
        scope_prefix(server, thread_id, turn_id)
    )
}

#[derive(Clone, Default)]
struct SourcesViewSnapshot {
    server: String,
    drawer: SourcesUiState,
}

thread_local! {
    static SOURCES_VIEW: RefCell<SourcesViewSnapshot> = RefCell::new(SourcesViewSnapshot::default());
}

/// Snapshots the server scope and drawer state for the current view pass.
pub fn prepare_view(state: &AppState) {
    let server = state
        .runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let next = SourcesViewSnapshot {
        server,
        drawer: state.sources_ui.clone(),
    };
    SOURCES_VIEW.with(|view| *view.borrow_mut() = next);
}

fn current_view() -> SourcesViewSnapshot {
    SOURCES_VIEW.with(|view| view.borrow().clone())
}

fn is_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > MAX_AUTHORITY_LEN {
        return false;
    }
    if host.starts_with('.') || host.ends_with('.') || host.contains("..") {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

fn is_ipv6_literal(host: &str) -> bool {
    let Some(inner) = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
    else {
        return false;
    };
    !inner.is_empty()
        && inner
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b':' || byte == b'.')
        && inner.contains(':')
}

/// Strictly validates an external HTTP or HTTPS target, returning the canonical URL text.
///
/// Rejects other schemes, empty or malformed authorities, userinfo, invalid ports, control or
/// whitespace characters, non-ASCII bytes and characters that are unsafe in process arguments.
pub fn validate_external_url(url: &str) -> Option<String> {
    if url.is_empty() || url.len() > MAX_EXTERNAL_URL_LEN || !url.is_ascii() {
        return None;
    }
    if url.chars().any(|ch| {
        ch.is_ascii_control()
            || ch.is_ascii_whitespace()
            || matches!(
                ch,
                '"' | '\'' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}'
            )
    }) {
        return None;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    if rest.is_empty() {
        return None;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.len() > MAX_AUTHORITY_LEN || authority.contains('@') {
        return None;
    }
    let (host, port) = if authority.starts_with('[') {
        let close = authority.find(']')?;
        let host = &authority[..=close];
        if !is_ipv6_literal(host) {
            return None;
        }
        let remainder = &authority[close + 1..];
        let port = if remainder.is_empty() {
            None
        } else {
            Some(remainder.strip_prefix(':')?)
        };
        (host, port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        (host, Some(port))
    } else {
        (authority, None)
    };
    if host.starts_with('[') {
        if !is_ipv6_literal(host) {
            return None;
        }
    } else if !is_hostname(host) {
        return None;
    }
    if let Some(port) = port {
        if port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let parsed = port.parse::<u32>().ok()?;
        if parsed == 0 || parsed > 65_535 {
            return None;
        }
    }
    let tail = &rest[authority_end..];
    if !tail.is_empty() && !tail.starts_with(['/', '?', '#']) {
        return None;
    }
    Some(url.to_owned())
}

/// Whether `url` is a strictly validated external HTTP(S) target.
pub fn is_valid_external_url(url: &str) -> bool {
    validate_external_url(url).is_some()
}

/// Routes one answer link press to the saved/live turn's current source index or validated
/// external opener. Citation destinations never reach the OS opener; forged IDs and unknown or
/// unsafe schemes stay internal and inert.
pub fn handle_answer_link(
    state: &mut AppState,
    thread_id: &str,
    turn_id: &str,
    item_key: &str,
    destination: &str,
) -> bool {
    if destination.starts_with(CITATION_DESTINATION_PREFIX) {
        let Some(_) = parse_citation_destination(destination) else {
            return false;
        };
        let sources = state.sources_for_turn(thread_id, turn_id);
        let Some(source) = resolve_citation_destination(destination, &sources) else {
            return false;
        };
        let source_id = source.id;
        return state.show_sources_for_turn(
            thread_id,
            turn_id,
            Some(source_id),
            Some(item_key.to_owned()),
            Some(destination.to_owned()),
        );
    }
    if is_valid_external_url(destination) {
        let _ = state.open_external_url(destination);
    }
    false
}

/// Dismisses the open drawer on Escape and restores focus to the triggering citation or control.
pub fn handle_sources_escape(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !state.sources_ui.open {
        return false;
    }
    let ring = tx.by_keys();
    if let Some((scope, key)) = state.dismiss_sources_drawer() {
        tx.focus_in(scope, key, ring);
    }
    true
}

/// Renders one turn's sources toggle and, when open for this turn, its numbered drawer panel.
pub fn view_for_turn(
    thread_id: &str,
    turn_id: &str,
    sources: &[SourceRecord],
    kit: &Kit,
    tokens: &AnvilTokens,
) -> Option<El> {
    if sources.is_empty() {
        return None;
    }
    let mut ordered: BTreeMap<u32, &SourceRecord> = BTreeMap::new();
    for source in sources {
        ordered.insert(source.id, source);
    }
    if ordered.is_empty() {
        return None;
    }
    let view = current_view();
    let server = view.server;
    let is_open = view.drawer.open
        && view.drawer.thread_id.as_deref() == Some(thread_id)
        && view.drawer.turn_id.as_deref() == Some(turn_id);
    let highlighted = if is_open {
        view.drawer.highlighted_source_id
    } else {
        None
    };
    let count = ordered.len();
    let count_label = if count == 1 {
        "1 source".to_owned()
    } else {
        format!("{count} sources")
    };
    let toggle_key = drawer_toggle_key(&server, thread_id, turn_id);
    let turn_scope = format!("timeline-turn-{turn_id}");
    let toggle_thread = thread_id.to_owned();
    let toggle_turn = turn_id.to_owned();
    let open_scope = turn_scope.clone();
    let open_key = toggle_key.clone();
    let toggle = el()
        .key(toggle_key)
        .role("button")
        .label(count_label.clone())
        .description(format!(
            "Sources drawer {} for this turn",
            if is_open { "open" } else { "closed" }
        ))
        .expanded(is_open)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(10.0)
        .py(5.0)
        .radius(kit.radius.md)
        .fill(if is_open {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .on_press(move |state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let same_turn_open = state.sources_ui.open
                && state.sources_ui.thread_id.as_deref() == Some(toggle_thread.as_str())
                && state.sources_ui.turn_id.as_deref() == Some(toggle_turn.as_str());
            if same_turn_open {
                if let Some((scope, key)) = state.dismiss_sources_drawer() {
                    tx.focus_in(scope, key, ring);
                }
            } else {
                state.show_sources_for_turn(
                    &toggle_thread,
                    &toggle_turn,
                    None,
                    Some(open_scope.clone()),
                    Some(open_key.clone()),
                );
            }
        })
        .child(
            text(count_label)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        );

    let mut wrapper = col()
        .key(drawer_section_key(&server, thread_id, turn_id))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(toggle);

    if is_open {
        let panel_key = drawer_panel_key(&server, thread_id, turn_id);
        let close_key = drawer_close_key(&server, thread_id, turn_id);
        let close = el()
            .key(close_key)
            .role("button")
            .label("Close sources")
            .description("Dismiss the sources drawer and restore focus to the citation")
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_button_neutral)
            .border(1.0, kit.c.border_strong)
            .on_press(move |state: &mut AppState, tx: &mut Tx| {
                let ring = tx.by_keys();
                if let Some((scope, key)) = state.dismiss_sources_drawer() {
                    tx.focus_in(scope, key, ring);
                }
            })
            .child(
                text("Close")
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            );

        let header = row()
            .key(format!("{panel_key}-header"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(
                text("Sources used in this answer")
                    .key(format!("{panel_key}-heading"))
                    .role("heading")
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .wrap()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(close);

        let mut panel = col()
            .key(panel_key.clone())
            .role("region")
            .label("Sources used in this answer")
            .description(match highlighted {
                Some(id) => {
                    format!("Numbered sources for this turn; cited source {id} highlighted")
                }
                None => "Numbered sources for this turn".to_owned(),
            })
            .w_full()
            .min_w(0.0)
            .padding(10.0)
            .gap(8.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_base)
            .border(1.0, kit.c.border_base)
            .on_key_preview(handle_sources_escape)
            .child(header);

        for (source_id, source) in ordered {
            let highlighted_row = highlighted == Some(source_id);
            let row_key = source_row_key(&server, thread_id, turn_id, source_id);
            let open_key = source_open_key(&server, thread_id, turn_id, source_id);
            let valid_url = is_valid_external_url(&source.url);
            let row_label = format!("Source {source_id}: {} ({})", source.title, source.domain);
            let row_description = format!(
                "Source {source_id}; {}",
                if highlighted_row {
                    "highlighted cited source"
                } else {
                    "not highlighted"
                }
            );
            let open_thread = thread_id.to_owned();
            let open_turn = turn_id.to_owned();
            let mut open_button = el()
                .key(open_key)
                .role("button")
                .label(format!("Open source {source_id}: {}", source.title))
                .description(if valid_url {
                    format!("Open {} in the system browser", source.domain)
                } else {
                    "External link unavailable: invalid URL".to_owned()
                })
                .px(8.0)
                .py(4.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_button_neutral)
                .border(1.0, kit.c.border_strong);
            if valid_url {
                open_button = open_button
                    .focusable(true)
                    .tab_always(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, kit.c.border_focus)
                    .on_press(move |state: &mut AppState, _tx: &mut Tx| {
                        let sources = state.sources_for_turn(&open_thread, &open_turn);
                        if let Some(source) =
                            sources.iter().rev().find(|source| source.id == source_id)
                        {
                            let _ = state.open_external_url(&source.url);
                        }
                    });
            } else {
                open_button = open_button.disabled(true).focusable(false);
            }
            let open_button = open_button.child(
                text(if valid_url {
                    "Open source"
                } else {
                    "Link unavailable"
                })
                .font(kit.ty.small_medium)
                .color(if valid_url {
                    kit.c.text_base
                } else {
                    kit.c.text_faint
                })
                .truncate(),
            );

            let mut header_row = row()
                .key(format!("{row_key}-header"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(6.0)
                .child(
                    text(source_id.to_string())
                        .key(source_number_key(&server, thread_id, turn_id, source_id))
                        .font(kit.ty.mono)
                        .color(kit.c.text_accent)
                        .truncate(),
                )
                .child(
                    text(source.title.clone())
                        .key(source_title_key(&server, thread_id, turn_id, source_id))
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .wrap()
                        .grow(1.0)
                        .min_w(0.0),
                );
            if highlighted_row {
                header_row = header_row.child(
                    text("Cited")
                        .key(source_cited_key(&server, thread_id, turn_id, source_id))
                        .font(kit.ty.caption())
                        .color(tokens.brand)
                        .truncate(),
                );
            }
            header_row = header_row.child(open_button);

            let mut source_row = col()
                .key(row_key)
                .role("region")
                .label(row_label)
                .description(row_description)
                .w_full()
                .min_w(0.0)
                .padding(8.0)
                .gap(4.0)
                .radius(kit.radius.md)
                .fill(if highlighted_row {
                    tokens.accent
                } else {
                    kit.c.bg_base
                })
                .border(
                    1.0,
                    if highlighted_row {
                        kit.c.border_focus
                    } else {
                        kit.c.border_base
                    },
                )
                .child(header_row)
                .child(
                    text(format!("Domain: {}", source.domain))
                        .key(source_domain_key(&server, thread_id, turn_id, source_id))
                        .font(kit.ty.mono)
                        .color(kit.c.text_muted)
                        .wrap()
                        .w_full(),
                );
            if !source.snippet.is_empty() {
                source_row = source_row.child(
                    text(source.snippet.clone())
                        .key(source_snippet_key(&server, thread_id, turn_id, source_id))
                        .font(kit.ty.caption())
                        .color(kit.c.text_muted)
                        .wrap()
                        .w_full(),
                );
            }
            panel = panel.child(source_row);
        }
        wrapper = wrapper.child(panel);
    }

    Some(wrapper)
}
