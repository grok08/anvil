use rune::{El, col, el, row, text};

use crate::app::{AppState, ConnectionStatus, LoadState};
use crate::theme::AnvilKit;

fn truncated(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        value.to_owned()
    } else {
        let mut out: String = value.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn load_label(state: &LoadState) -> String {
    match state {
        LoadState::Idle => "Not loaded".to_owned(),
        LoadState::Loading => "Loading".to_owned(),
        LoadState::Ready => "Ready".to_owned(),
        LoadState::Failed(error) => format!("Error — {}", truncated(&error.message, 72)),
    }
}

fn state_color(state: &LoadState, kit: &rune_kit::Kit) -> rune::Color {
    match state {
        LoadState::Failed(_) => kit.c.danger.fg,
        LoadState::Loading | LoadState::Idle => kit.c.text_muted,
        LoadState::Ready => kit.c.text_base,
    }
}

/// Connection and independent resource-load indicators plus the accessible Retry action.
/// Placed after `shell-controls` so existing shell tab order is preserved.
pub fn view(state: &AppState) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);

    let (connection_text, connection_color) = match &state.connection_status {
        ConnectionStatus::Disconnected => {
            ("Connection: Not connected".to_owned(), kit.c.text_muted)
        }
        ConnectionStatus::Connecting => ("Connection: Connecting".to_owned(), kit.c.text_accent),
        ConnectionStatus::Connected => ("Connection: Connected".to_owned(), tokens.emerald),
        ConnectionStatus::Offline => ("Connection: Offline".to_owned(), tokens.warning),
        ConnectionStatus::Error(error) => (
            format!("Connection: Error — {}", truncated(&error.message, 72)),
            kit.c.danger.fg,
        ),
    };
    let server_origin = state
        .runtime
        .server_url()
        .unwrap_or(crate::worker::DEFAULT_SERVER_URL);

    let health_detail = match (&state.health_status, &state.health) {
        (LoadState::Ready, Some(health)) => {
            format!("Health: Ready (v{}, ok={})", health.version, health.ok)
        }
        _ => format!("Health: {}", load_label(&state.health_status)),
    };
    let catalog_detail = match (&state.catalog_status, &state.catalog) {
        (LoadState::Ready, Some(catalog)) => format!(
            "Catalog: Ready (default {}, {} models)",
            catalog.default_model_id,
            catalog.models.len()
        ),
        _ => format!("Catalog: {}", load_label(&state.catalog_status)),
    };
    let projects_detail = match (&state.projects_status, &state.projects) {
        (LoadState::Ready, Some(projects)) => {
            format!("Projects: Ready ({} cached)", projects.len())
        }
        (LoadState::Ready, None) => "Projects: Ready (none)".to_owned(),
        _ => format!("Projects: {}", load_label(&state.projects_status)),
    };
    let threads_detail = match (&state.threads_status, &state.threads) {
        (LoadState::Ready, Some(threads)) => {
            format!("Threads: Ready ({} cached)", threads.len())
        }
        (LoadState::Ready, None) => "Threads: Ready (none)".to_owned(),
        _ => format!("Threads: {}", load_label(&state.threads_status)),
    };
    let selected_detail = match &state.selected_model {
        Some(selection) => format!("Selected model: {selection}"),
        None => "Selected model: none".to_owned(),
    };

    let retry = row().key("retry-row").items_center().child(
        el().key("retry-connection")
            .role("button")
            .label("Retry connection")
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .px(12.0)
            .py(6.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_button_neutral)
            .border(1.0, kit.c.border_strong)
            .on_press(|state: &mut AppState| {
                state.retry();
            })
            .child(
                text("Retry")
                    .font(kit.ty.ui_medium)
                    .color(tokens.secondary_foreground),
            ),
    );

    col()
        .key("status-region")
        .role("region")
        .label("Connection status")
        .w_full()
        .padding(12.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text(connection_text)
                .key("connection-indicator")
                .role("status")
                .font(kit.ty.small_medium)
                .color(connection_color),
        )
        .child(
            text(format!("Server: {server_origin}"))
                .key("connection-server")
                .font(kit.ty.caption())
                .color(kit.c.text_muted),
        )
        .child(
            text(health_detail)
                .key("status-health")
                .font(kit.ty.caption())
                .color(state_color(&state.health_status, &kit)),
        )
        .child(
            text(catalog_detail)
                .key("status-catalog")
                .font(kit.ty.caption())
                .color(state_color(&state.catalog_status, &kit)),
        )
        .child(
            text(projects_detail)
                .key("status-projects")
                .font(kit.ty.caption())
                .color(state_color(&state.projects_status, &kit)),
        )
        .child(
            text(threads_detail)
                .key("status-threads")
                .font(kit.ty.caption())
                .color(state_color(&state.threads_status, &kit)),
        )
        .child(
            text(selected_detail)
                .key("status-selection")
                .font(kit.ty.caption())
                .color(kit.c.text_muted),
        )
        .child(retry)
}
