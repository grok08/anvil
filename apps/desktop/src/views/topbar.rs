//! Workspace top bar with an accessible, searchable, provider-grouped model picker.

use std::sync::OnceLock;

use anvil_client::protocol::api::ModelCatalog;
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::protocol::models::{AUTO_MODEL_ID, ModelProfile};
use rune::{Current, El, Key, KeyEvent, Pixels, ScrollSpec, SurfaceFit, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::{AppState, ConnectionStatus};
use crate::theme::{AnvilKit, AnvilTokens};

pub const MODEL_PICKER_TRIGGER_KEY: &str = "model-picker-trigger";
pub const MODEL_SEARCH_KEY: &str = "model-search";
pub const MEMORY_MODE_TRIGGER_KEY: &str = "memory-mode-trigger";
pub const MEMORY_MODE_MENU_KEY: &str = "memory-mode-menu";
pub const MEMORY_MODE_NOTE_KEY: &str = "memory-mode-note";
pub const MEMORY_MODE_STATUS_KEY: &str = "memory-mode-status";
pub const MEMORY_MODE_ERROR_KEY: &str = "memory-mode-error";
pub const MEMORY_INSPECTOR_TRIGGER_KEY: &str = "memory-inspector-trigger";
pub const MCP_SETTINGS_TRIGGER_KEY: &str = "mcp-settings-trigger";
pub const COPILOT_TRIGGER_KEY: &str = "copilot-trigger";
pub const SETTINGS_TRIGGER_KEY: &str = "settings-trigger";
pub const ANVIL_LOGO_KEY: &str = "anvil-logo";

pub fn memory_mode_option_key(mode: ThreadMemoryMode) -> String {
    let wire = match mode {
        ThreadMemoryMode::Full => "full",
        ThreadMemoryMode::ReadOnly => "read_only",
        ThreadMemoryMode::Incognito => "incognito",
    };
    format!("memory-mode-option-{wire}")
}

pub fn memory_mode_label(mode: ThreadMemoryMode) -> &'static str {
    match mode {
        ThreadMemoryMode::Full => "Memory on",
        ThreadMemoryMode::ReadOnly => "Read-only",
        ThreadMemoryMode::Incognito => "Incognito",
    }
}

pub fn memory_mode_description(mode: ThreadMemoryMode) -> &'static str {
    match mode {
        ThreadMemoryMode::Full => "Uses relevant memories here and learns updates from this chat.",
        ThreadMemoryMode::ReadOnly => "Uses existing memory, but never saves anything new.",
        ThreadMemoryMode::Incognito => {
            "No personal memory is read or saved. Incognito drafts stay in memory only and any saved copy is removed; server chat history is separate."
        }
    }
}

const MEMORY_MODE_ORDER: [ThreadMemoryMode; 3] = [
    ThreadMemoryMode::Full,
    ThreadMemoryMode::ReadOnly,
    ThreadMemoryMode::Incognito,
];

/// Top-bar spacing switches to a tighter single-row style below 600 px so
/// every trigger stays reachable inside narrow windows without hiding controls.
#[derive(Clone, Copy, Debug, PartialEq)]
struct TopbarLayout {
    compact: bool,
    stacked: bool,
    condensed: bool,
}

impl TopbarLayout {
    const COMPACT_BREAKPOINT: f32 = 640.0;
    const STACKED_BREAKPOINT: f32 = 440.0;
    const CONDENSED_BREAKPOINT: f32 = 520.0;

    fn for_width(window_width: f32) -> Self {
        let stacked = window_width < Self::STACKED_BREAKPOINT;
        Self {
            compact: window_width < Self::COMPACT_BREAKPOINT,
            stacked,
            condensed: !stacked && window_width < Self::CONDENSED_BREAKPOINT,
        }
    }

    fn root_px(self) -> f32 {
        if self.compact { 4.0 } else { 12.0 }
    }

    fn root_py(self) -> f32 {
        if self.compact { 4.0 } else { 8.0 }
    }

    fn header_gap(self) -> f32 {
        if self.compact { 4.0 } else { 8.0 }
    }

    fn trigger_px(self) -> f32 {
        if self.compact { 4.0 } else { 10.0 }
    }

    fn trigger_py(self) -> f32 {
        if self.compact { 4.0 } else { 6.0 }
    }

    fn badge_px(self) -> f32 {
        if self.compact { 4.0 } else { 8.0 }
    }

    fn badge_py(self) -> f32 {
        if self.compact { 2.0 } else { 4.0 }
    }
}
/// Formatted display title and raw provider hint derived from a wire model ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelLabel {
    pub title: String,
    pub provider: String,
}

/// Formats a wire model ID the same way as `apps/web/src/components/TopBar.tsx` without
/// modifying the underlying ID.
pub fn format_model_label(id: &str) -> ModelLabel {
    if id == AUTO_MODEL_ID {
        return ModelLabel {
            title: "Auto".to_owned(),
            provider: "hybrid".to_owned(),
        };
    }
    let slash = id.find('/');
    let provider = match slash {
        Some(index) if index > 0 => id[..index].to_owned(),
        _ => "local".to_owned(),
    };
    let raw_name = match slash {
        Some(index) if index > 0 => &id[index + 1..],
        _ => id,
    };
    let title = raw_name
        .split('-')
        .map(|part| match part {
            "glm" => "GLM".to_owned(),
            "gpt" => "GPT".to_owned(),
            "hy4" => "HY4".to_owned(),
            other if starts_with_digit_or_version(other) => other.to_owned(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    ModelLabel { title, provider }
}

fn starts_with_digit_or_version(part: &str) -> bool {
    let mut chars = part.chars();
    match chars.next() {
        Some(first) if first.is_ascii_digit() => true,
        Some('v') => chars.next().is_some_and(|next| next.is_ascii_digit()),
        _ => false,
    }
}

pub fn provider_label(provider: &str) -> String {
    match provider {
        "github-copilot" => "GitHub Copilot".to_owned(),
        "opencode-go" => "OpenCode Go".to_owned(),
        other => other.to_owned(),
    }
}

pub fn format_context(window: u32) -> String {
    if window >= 1000 {
        format!("{}k context", (f64::from(window) / 1000.0).round() as u32)
    } else {
        format!("{window} context")
    }
}

/// Stable, key-safe element key for a model option while preserving its exact wire ID in state.
pub fn model_option_key(id: &str) -> String {
    let mut safe = String::with_capacity(id.len());
    for ch in id.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else {
            safe.push('-');
        }
    }
    format!("model-option-{safe}")
}

pub fn model_matches_query(profile: &ModelProfile, query: &str) -> bool {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return true;
    }
    let formatted = format_model_label(&profile.id);
    let label = provider_label(&profile.provider);
    profile.id.to_lowercase().contains(&needle)
        || formatted.title.to_lowercase().contains(&needle)
        || label.to_lowercase().contains(&needle)
        || profile.provider.to_lowercase().contains(&needle)
}

pub fn filtered_models(state: &AppState) -> Vec<&ModelProfile> {
    let query = state.model_filter.text.trim();
    state
        .catalog
        .as_ref()
        .map(|catalog| {
            catalog
                .models
                .iter()
                .filter(|profile| model_matches_query(profile, query))
                .collect()
        })
        .unwrap_or_default()
}

/// Ordered focusable option keys currently shown in the open picker.
pub fn picker_option_keys(state: &AppState) -> Vec<String> {
    let mut keys = Vec::with_capacity(1 + state.catalog.as_ref().map_or(0, |c| c.models.len()));
    keys.push(model_option_key(AUTO_MODEL_ID));
    keys.extend(
        filtered_models(state)
            .into_iter()
            .map(|profile| model_option_key(&profile.id)),
    );
    keys
}

fn focusable_button(
    key: String,
    label: String,
    description: Option<String>,
    selected: bool,
    kit: &Kit,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .checked(selected)
        .a11y_selected(selected);
    if let Some(description) = description {
        button = button.description(description);
    }
    if selected {
        button = button.current(Current::True);
    }
    button
}

fn option_badge(label: &str, color: rune::Color, fill: rune::Color, kit: &Kit) -> El {
    el().px(6.0)
        .py(2.0)
        .radius(kit.radius.xs)
        .fill(fill)
        .shrink_by(0.0)
        .child(text(label).font(kit.ty.caption()).color(color))
}

fn model_trigger(state: &AppState, kit: &Kit, tokens: &AnvilTokens, layout: TopbarLayout) -> El {
    let request_id = state.selected_model_request_id();
    let formatted = format_model_label(&request_id);
    let full_title = formatted.title;
    let title = if layout.condensed {
        // At 440-519 px the single-row top bar leaves the model trigger a narrow slot. Keep a
        // readable model identity instead of truncating the title, hint and default badge into
        // fragments; the full title, provider and default state remain in the accessible name.
        full_title
            .split_whitespace()
            .next()
            .filter(|word| !word.is_empty())
            .unwrap_or(full_title.as_str())
            .to_owned()
    } else {
        full_title.clone()
    };
    let profile = state
        .catalog
        .as_ref()
        .and_then(|catalog| catalog.models.iter().find(|p| p.id == request_id));
    let raw_provider = profile
        .map(|p| p.provider.clone())
        .unwrap_or(formatted.provider);
    let hint = if request_id == AUTO_MODEL_ID {
        "hybrid".to_owned()
    } else {
        provider_label(&raw_provider)
    };
    let is_server_default = state
        .catalog
        .as_ref()
        .is_some_and(|catalog| catalog.default_model_id == request_id);

    let shape = if state.model_picker_open {
        "expanded"
    } else {
        "collapsed"
    };
    let mut parts = vec![full_title.clone(), hint.clone()];
    if is_server_default {
        parts.push("Server default".to_owned());
    }
    let label = format!("Choose model: {}", parts.join(" · "));
    let description = format!("Selected model request ID: {request_id}; picker {shape}");

    let mut trigger = focusable_button(
        MODEL_PICKER_TRIGGER_KEY.to_owned(),
        label,
        Some(description),
        false,
        kit,
    );
    trigger = trigger.grow(1.0).shrink();
    let mut trigger = trigger
        .items_center()
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .fill(if state.model_picker_open {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .expanded(state.model_picker_open)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let opening = !state.model_picker_open;
            state.toggle_model_picker();
            if opening {
                tx.focus(MODEL_SEARCH_KEY, ring);
            } else {
                tx.focus(MODEL_PICKER_TRIGGER_KEY, ring);
            }
        });
    if layout.condensed {
        trigger = trigger.child(
            text(title)
                .key("model-trigger-title")
                .font(kit.ty.caption())
                .color(kit.c.text_base)
                .truncate(),
        );
    } else {
        trigger = trigger
            .child(
                text(title)
                    .key("model-trigger-title")
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .truncate(),
            )
            .child(
                text(hint)
                    .key("model-trigger-hint")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate(),
            );
        if is_server_default {
            trigger = trigger.child(
                text("Server default")
                    .key("model-trigger-default")
                    .font(kit.ty.caption())
                    .color(kit.c.text_accent)
                    .truncate(),
            );
        }
    }
    trigger
}

const ANVIL_LOGO_PNG: &[u8] = include_bytes!("../../assets/anvil-icon.png");

fn anvil_logo_pixels() -> &'static Pixels {
    static LOGO: OnceLock<Pixels> = OnceLock::new();
    LOGO.get_or_init(|| {
        let rgba = rune::raster_rgba_cover(ANVIL_LOGO_PNG, 64, rune::ImageLimits::new())
            .expect("embedded Anvil logo PNG must decode");
        Pixels::from_rgba(64, 64, rgba)
    })
}

fn anvil_logo(layout: TopbarLayout) -> El {
    let size = if layout.compact { 20.0 } else { 24.0 };
    el().key(ANVIL_LOGO_KEY)
        .role("img")
        .label("Anvil")
        .description("Anvil logo")
        .size(size, size)
        .shrink_by(0.0)
        .pixels_fit(anvil_logo_pixels(), SurfaceFit::Fit)
}

fn memory_mode_trigger(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    layout: TopbarLayout,
) -> El {
    let mode = state.active_memory_mode();
    let label = memory_mode_label(mode);
    let pending = state.memory_mode_pending_for_selected();
    let description = match pending {
        Some(pending) => format!(
            "Memory mode for this conversation: {label}. Updating to {}…",
            memory_mode_label(pending)
        ),
        None if state.selected_thread_id.is_some() => format!(
            "Memory mode for this conversation: {label}. Choose Memory on, Read-only or Incognito."
        ),
        None => format!(
            "Memory mode for the next new chat: {label}. Choose Memory on, Read-only or Incognito."
        ),
    };
    let shape = if state.memory_mode_menu_open {
        "expanded"
    } else {
        "collapsed"
    };
    let fill = if state.memory_mode_menu_open {
        tokens.accent
    } else {
        kit.c.bg_button_neutral
    };
    el().key(MEMORY_MODE_TRIGGER_KEY)
        .role("button")
        .label(format!("Memory mode: {label}"))
        .description(format!("{description} Menu {shape}."))
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .shrink_by(0.0)
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .radius(kit.radius.md)
        .fill(fill)
        .border(1.0, kit.c.border_strong)
        .expanded(state.memory_mode_menu_open)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            let opening = !state.memory_mode_menu_open;
            state.toggle_memory_picker();
            if opening {
                tx.focus(memory_mode_option_key(state.active_memory_mode()), ring);
            } else {
                tx.focus(MEMORY_MODE_TRIGGER_KEY, ring);
            }
        })
        .child(
            text(label)
                .key("memory-mode-trigger-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn memory_inspector_trigger(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    layout: TopbarLayout,
) -> El {
    let count = state.active_memory_count_for_current_scope();
    let open = state.memory_inspector.open;
    let (visible, accessible) = match count {
        Some(count) => (
            format!("Memory · {count}"),
            format!(
                "Open memory inspector: {count} saved {}",
                if count == 1 { "fact" } else { "facts" }
            ),
        ),
        None => ("Memory".to_owned(), "Open memory inspector".to_owned()),
    };
    let state_label = if open { "open" } else { "closed" };
    el().key(MEMORY_INSPECTOR_TRIGGER_KEY)
        .role("button")
        .label(accessible.clone())
        .description(format!("{accessible}; inspector {state_label}"))
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .shrink_by(0.0)
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .radius(kit.radius.md)
        .fill(if open {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .expanded(open)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            if state.memory_inspector.open {
                if let Some((scope, key)) = state.dismiss_memory_inspector() {
                    tx.focus_in(scope, key, ring);
                }
            } else {
                state.open_memory_inspector(
                    Some("topbar".to_owned()),
                    Some(MEMORY_INSPECTOR_TRIGGER_KEY.to_owned()),
                );
            }
        })
        .child(
            text(visible)
                .key("memory-inspector-trigger-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn memory_mode_option(
    state: &AppState,
    mode: ThreadMemoryMode,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let selected = state.active_memory_mode() == mode;
    let label = memory_mode_label(mode);
    let description = memory_mode_description(mode);
    let accessible_description = if selected {
        format!("Selected memory mode. {description}")
    } else {
        description.to_owned()
    };
    let key = memory_mode_option_key(mode);
    let mut button = focusable_button(
        key.clone(),
        format!("{label} memory mode"),
        Some(accessible_description),
        selected,
        kit,
    )
    .w_full()
    .items_center()
    .fill(if selected {
        tokens.accent
    } else {
        rune::Color::TRANSPARENT
    })
    .border(
        1.0,
        if selected {
            kit.c.text_accent
        } else {
            rune::Color::TRANSPARENT
        },
    )
    .on_press(move |state: &mut AppState, tx: &mut Tx| {
        let ring = tx.by_keys();
        state.close_memory_picker();
        state.select_memory_mode(mode);
        tx.focus(MEMORY_MODE_TRIGGER_KEY, ring);
    });
    let mut content = col()
        .key(format!("{key}-content"))
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(if selected {
                format!("{label} · Selected")
            } else {
                label.to_owned()
            })
            .key(format!("{key}-title"))
            .font(kit.ty.ui_medium)
            .color(kit.c.text_base)
            .truncate()
            .w_full(),
        )
        .child(
            text(description.to_owned())
                .key(format!("{key}-description"))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        );
    if selected {
        content = content.child(
            text("Selected")
                .key(format!("{key}-selected"))
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .truncate()
                .w_full(),
        );
    }
    button = button.child(content);
    button
}

fn memory_mode_panel(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let scope_copy = if state.selected_thread_id.is_some() {
        "This setting applies to this conversation only. The label changes after the server confirms."
    } else {
        "This setting applies when this new chat is created."
    };
    let mut options = col()
        .key("memory-mode-options")
        .w_full()
        .min_w(0.0)
        .gap(2.0);
    for mode in MEMORY_MODE_ORDER {
        options = options.child(memory_mode_option(state, mode, kit, tokens));
    }
    col()
        .key(MEMORY_MODE_MENU_KEY)
        .role("region")
        .label("Memory settings")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(8.0)
        .radius(kit.radius.lg)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .on_key_preview(|state: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            if state.memory_mode_menu_open && ev.key == Key::Escape {
                state.close_memory_picker();
                tx.focus(MEMORY_MODE_TRIGGER_KEY, true);
                true
            } else {
                false
            }
        })
        .child(
            text("Memory for this chat")
                .key("memory-mode-heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(
            text(scope_copy)
                .key("memory-mode-scope")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        )
        .child(options)
        .child(
            text("Incognito drafts are kept in memory only and any saved copy is removed. Server chat history is separate and stays on the server.")
                .key(MEMORY_MODE_NOTE_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn mcp_settings_trigger(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    layout: TopbarLayout,
) -> El {
    let open = state.mcp_settings.open;
    let state_label = if open { "open" } else { "closed" };
    let count = state.mcp_settings.servers.as_ref().map(|servers| {
        let connected = servers.iter().filter(|server| server.connected).count();
        format!("{connected} of {} connected", servers.len())
    });
    let accessible = match &count {
        Some(count) => format!("Open MCP servers settings: {count}"),
        None => "Open MCP servers settings".to_owned(),
    };
    let description = match &count {
        Some(_) => format!("{accessible}; settings {state_label}"),
        None => format!("View MCP server status and reload configuration; settings {state_label}"),
    };
    el().key(MCP_SETTINGS_TRIGGER_KEY)
        .role("button")
        .label(accessible)
        .description(description)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .shrink_by(0.0)
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .radius(kit.radius.md)
        .fill(if open {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .expanded(open)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            if state.mcp_settings.open {
                if let Some((scope, key)) = state.dismiss_mcp_settings() {
                    tx.focus_in(scope, key, ring);
                }
            } else {
                state.open_mcp_settings(
                    Some("topbar".to_owned()),
                    Some(MCP_SETTINGS_TRIGGER_KEY.to_owned()),
                );
            }
        })
        .child(
            text("MCP")
                .key("mcp-settings-trigger-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn copilot_trigger(state: &AppState, kit: &Kit, tokens: &AnvilTokens, layout: TopbarLayout) -> El {
    let open = state.copilot.open;
    let connection_state = if state.copilot_connected() {
        "connected"
    } else if state.copilot.flow.is_some() {
        "device flow in progress"
    } else {
        "not connected"
    };
    let accessible = format!("GitHub Copilot connection settings: {connection_state}");
    let dialog_state = if open { "open" } else { "closed" };
    el().key(COPILOT_TRIGGER_KEY)
        .role("button")
        .label(accessible)
        .description(format!(
            "Open GitHub Copilot connection settings; dialog {dialog_state}"
        ))
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .shrink_by(0.0)
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .radius(kit.radius.md)
        .fill(if open {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .expanded(open)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            if state.copilot.open {
                if let Some((scope, key)) = state.dismiss_copilot() {
                    tx.focus_in(scope, key, ring);
                }
            } else {
                state.open_copilot(
                    Some("topbar".to_owned()),
                    Some(COPILOT_TRIGGER_KEY.to_owned()),
                );
            }
        })
        .child(
            text("Copilot")
                .key("copilot-trigger-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn settings_trigger(state: &AppState, kit: &Kit, tokens: &AnvilTokens, layout: TopbarLayout) -> El {
    let open = state.settings.open;
    let state_label = if open { "open" } else { "closed" };
    el().key(SETTINGS_TRIGGER_KEY)
        .role("button")
        .label(format!("Provider usage and settings: {state_label}"))
        .description(format!(
            "Open provider usage, quotas, limits and reset times; dialog {state_label}"
        ))
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .shrink_by(0.0)
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .radius(kit.radius.md)
        .fill(if open {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .expanded(open)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            if state.settings.open {
                if let Some((scope, key)) = state.dismiss_settings() {
                    tx.focus_in(scope, key, ring);
                }
            } else {
                state.open_settings(
                    Some("topbar".to_owned()),
                    Some(SETTINGS_TRIGGER_KEY.to_owned()),
                );
            }
        })
        .child(
            text("Usage")
                .key("settings-trigger-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn connection_badge(state: &AppState, kit: &Kit, tokens: &AnvilTokens, layout: TopbarLayout) -> El {
    let (short, full, color) = match &state.connection_status {
        ConnectionStatus::Disconnected => (
            "Not connected",
            "Connection: Not connected".to_owned(),
            kit.c.text_muted,
        ),
        ConnectionStatus::Connecting => (
            "Connecting",
            "Connection: Connecting".to_owned(),
            kit.c.text_accent,
        ),
        ConnectionStatus::Connected => (
            "Connected",
            "Connection: Connected".to_owned(),
            tokens.emerald,
        ),
        ConnectionStatus::Offline => ("Offline", "Connection: Offline".to_owned(), tokens.warning),
        ConnectionStatus::Error(error) => (
            "Error",
            format!("Connection: Error — {}", error.message),
            kit.c.danger.fg,
        ),
    };
    el().key("topbar-connection")
        .role("status")
        .label(full)
        .shrink_by(0.0)
        .px(layout.badge_px())
        .py(layout.badge_py())
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(text(short).font(kit.ty.caption()).color(color).truncate())
}

fn theme_toggle(state: &AppState, kit: &Kit, tokens: &AnvilTokens, layout: TopbarLayout) -> El {
    let toggle_label = if state.dark {
        "Theme: Dark"
    } else {
        "Theme: Light"
    };
    el().key("theme-toggle")
        .role("switch")
        .label(format!("Toggle dark theme ({toggle_label})"))
        .checked(state.dark)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .shrink_by(0.0)
        .px(layout.trigger_px())
        .py(layout.trigger_py())
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong)
        .on_press(|state: &mut AppState| {
            let _ = state.toggle_theme_preference();
        })
        .child(
            text(toggle_label)
                .font(kit.ty.small_medium)
                .color(tokens.secondary_foreground),
        )
}

fn auto_option(
    state: &AppState,
    catalog: Option<&ModelCatalog>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let selected = state.selected_model_request_id() == AUTO_MODEL_ID;
    let is_default = catalog.is_some_and(|catalog| catalog.default_model_id == AUTO_MODEL_ID);
    let mut label_parts = vec!["hybrid".to_owned(), "recommended".to_owned()];
    if is_default {
        label_parts.push("Server default".to_owned());
    }
    if selected {
        label_parts.push("Selected".to_owned());
    }
    let accessible = format!("Auto — {}", label_parts.join(" · "));
    let description = if selected {
        "Selected model. Request ID: auto".to_owned()
    } else {
        "Request ID: auto".to_owned()
    };

    let mut heading = row()
        .key("model-option-heading")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text("Auto")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
        .child(option_badge(
            "hybrid",
            kit.c.text_accent,
            kit.c.layer_02,
            kit,
        ));
    if is_default {
        heading = heading.child(option_badge(
            "Server default",
            kit.c.text_accent,
            kit.c.layer_02,
            kit,
        ));
    }
    if selected {
        heading = heading.child(option_badge(
            "✓ Selected",
            kit.c.text_accent,
            tokens.accent,
            kit,
        ));
    }

    let content = col()
        .key("model-option-content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .w_full()
        .gap(2.0)
        .child(heading)
        .child(
            text("hybrid · recommended · Request ID: auto")
                .key("model-option-meta")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        )
        .child(
            text("Picks a suitable available model for each request.")
                .key("model-option-note")
                .font(kit.ty.caption())
                .color(kit.c.text_faint)
                .truncate()
                .w_full(),
        );

    focusable_button(
        model_option_key(AUTO_MODEL_ID),
        accessible,
        Some(description),
        selected,
        kit,
    )
    .w_full()
    .fill(if selected {
        tokens.accent
    } else {
        rune::Color::TRANSPARENT
    })
    .border(
        1.0,
        if selected {
            kit.c.text_accent
        } else {
            rune::Color::TRANSPARENT
        },
    )
    .child(content)
    .on_press(|state: &mut AppState, tx: &mut Tx| {
        let ring = tx.by_keys();
        state.select_model_id(AUTO_MODEL_ID);
        state.close_model_picker();
        tx.focus(MODEL_PICKER_TRIGGER_KEY, ring);
    })
}

fn model_option(
    state: &AppState,
    profile: &ModelProfile,
    catalog: Option<&ModelCatalog>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let formatted = format_model_label(&profile.id);
    let provider = provider_label(&profile.provider);
    let context = format_context(profile.context_window);
    let selected = state.selected_model_request_id() == profile.id;
    let is_default = catalog.is_some_and(|catalog| catalog.default_model_id == profile.id);

    let mut label_parts = vec![provider.clone(), context.clone()];
    if profile.capabilities.native_reasoning {
        label_parts.push("reasoning".to_owned());
    }
    if is_default {
        label_parts.push("Server default".to_owned());
    }
    if selected {
        label_parts.push("Selected".to_owned());
    }
    let accessible = format!("{} — {}", formatted.title, label_parts.join(" · "));
    let description = if selected {
        format!("Selected model. Request ID: {}", profile.id)
    } else {
        format!("Request ID: {}", profile.id)
    };

    let mut heading = row()
        .key("model-option-heading")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(
            text(formatted.title)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate(),
        );
    if profile.capabilities.native_reasoning {
        heading = heading.child(option_badge(
            "reasoning",
            kit.c.text_accent,
            kit.c.layer_02,
            kit,
        ));
    }
    if is_default {
        heading = heading.child(option_badge(
            "Server default",
            kit.c.text_accent,
            kit.c.layer_02,
            kit,
        ));
    }
    if selected {
        heading = heading.child(option_badge(
            "✓ Selected",
            kit.c.text_accent,
            tokens.accent,
            kit,
        ));
    }

    let content = col()
        .key("model-option-content")
        .grow(1.0)
        .shrink()
        .min_w(0.0)
        .w_full()
        .gap(2.0)
        .child(heading)
        .child(
            text(format!("{provider} · {context} · {}", profile.id))
                .key("model-option-meta")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );

    let id = profile.id.clone();
    focusable_button(
        model_option_key(&profile.id),
        accessible,
        Some(description),
        selected,
        kit,
    )
    .w_full()
    .fill(if selected {
        tokens.accent
    } else {
        rune::Color::TRANSPARENT
    })
    .border(
        1.0,
        if selected {
            kit.c.text_accent
        } else {
            rune::Color::TRANSPARENT
        },
    )
    .child(content)
    .on_press(move |state: &mut AppState, tx: &mut Tx| {
        let ring = tx.by_keys();
        state.select_model_id(&id);
        state.close_model_picker();
        tx.focus(MODEL_PICKER_TRIGGER_KEY, ring);
    })
}

fn status_line(key: &str, message: String, kit: &Kit) -> El {
    text(message)
        .key(key)
        .role("status")
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(8.0)
        .font(kit.ty.caption())
        .color(kit.c.text_muted)
        .truncate()
}

fn model_picker_panel(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let catalog = state.catalog.as_ref();
    let filtered = filtered_models(state);
    let query = state.model_filter.text.trim().to_owned();

    let search = TextInput::new(&state.model_filter)
        .label("Search models")
        .placeholder("Search models")
        .leading_icon(kit.glyph.search)
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.model_filter)
        .build(kit)
        .key(MODEL_SEARCH_KEY);

    let mut list = col()
        .key("model-picker-list")
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(auto_option(state, catalog, kit, tokens));

    match catalog {
        None => {
            list = list.child(status_line(
                "model-picker-empty",
                "Catalog not loaded yet.".to_owned(),
                kit,
            ));
        }
        Some(catalog) if catalog.models.is_empty() => {
            list = list.child(status_line(
                "model-picker-empty",
                "No models are available in the catalog. Auto will be used when available."
                    .to_owned(),
                kit,
            ));
        }
        Some(_) if filtered.is_empty() => {
            list = list.child(status_line(
                "model-picker-no-match",
                format!("No models match \"{query}\"."),
                kit,
            ));
        }
        Some(_) => {
            let mut groups: Vec<(String, Vec<&ModelProfile>)> = Vec::new();
            for profile in filtered {
                if let Some((_, items)) = groups
                    .iter_mut()
                    .find(|(provider, _)| provider == &profile.provider)
                {
                    items.push(profile);
                } else {
                    groups.push((profile.provider.clone(), vec![profile]));
                }
            }
            for (provider, items) in groups {
                let label = provider_label(&provider);
                let mut section = col()
                    .key(format!(
                        "model-group-{}",
                        model_option_key(&provider).trim_start_matches("model-option-")
                    ))
                    .role("group")
                    .label(label.clone())
                    .w_full()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(
                        text(format!("{label} ({})", items.len()))
                            .key("model-group-label")
                            .font(kit.ty.caption())
                            .color(kit.c.text_muted)
                            .truncate()
                            .w_full(),
                    );
                for profile in items {
                    section = section.child(model_option(state, profile, catalog, kit, tokens));
                }
                list = list.child(section);
            }
        }
    }

    let scroll = col()
        .key("model-picker-scroll")
        .w_full()
        .min_w(0.0)
        .shrink()
        .min_h(0.0)
        .max_h(340.0)
        .scroll(ScrollSpec::default())
        .child(list);

    col()
        .key("model-picker")
        .role("region")
        .label("Choose model")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(8.0)
        .radius(kit.radius.lg)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .on_key_preview(|state: &mut AppState, ev: &KeyEvent, tx: &mut Tx| {
            handle_picker_key(state, ev, tx)
        })
        .child(search)
        .child(scroll)
}

fn handle_picker_key(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !state.model_picker_open {
        return false;
    }
    match &ev.key {
        Key::Escape => {
            state.close_model_picker();
            tx.focus(MODEL_PICKER_TRIGGER_KEY, true);
            true
        }
        Key::Up | Key::Down => {
            let keys = picker_option_keys(state);
            if keys.is_empty() {
                return false;
            }
            let current = if tx.focus_within(MODEL_SEARCH_KEY) {
                None
            } else {
                tx.focused()
                    .and_then(|focused| keys.iter().position(|key| key == focused))
            };
            let next = match (&ev.key, current) {
                (Key::Down, None) => 0,
                (Key::Down, Some(index)) => (index + 1).min(keys.len() - 1),
                (Key::Up, None) => keys.len() - 1,
                (Key::Up, Some(index)) => index.saturating_sub(1),
                _ => return false,
            };
            let target = keys[next].clone();
            tx.focus(target.clone(), true);
            tx.scroll_into_view(target);
            true
        }
        _ => false,
    }
}

/// Closes an open picker on Escape when focus is not on a picker-owned key handler.
pub fn handle_app_key(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if state.model_picker_open && ev.key == Key::Escape {
        state.close_model_picker();
        tx.focus(MODEL_PICKER_TRIGGER_KEY, true);
        return true;
    }
    if state.memory_mode_menu_open && ev.key == Key::Escape {
        state.close_memory_picker();
        tx.focus(MEMORY_MODE_TRIGGER_KEY, true);
        return true;
    }
    false
}

/// Workspace top bar with the selected model trigger, connection badge, theme toggle and the
/// searchable grouped model picker when open.
pub fn view(state: &AppState, window_width: f32) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let layout = TopbarLayout::for_width(window_width);

    let header = if layout.stacked {
        col()
            .key("topbar-header")
            .w_full()
            .min_w(0.0)
            .gap(layout.header_gap())
            .child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(layout.header_gap())
                    .child(anvil_logo(layout))
                    .child(model_trigger(state, &kit, &tokens, layout)),
            )
            .child(
                row()
                    .key("topbar-controls")
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .flex_wrap()
                    .gap(layout.header_gap())
                    .child(memory_inspector_trigger(state, &kit, &tokens, layout))
                    .child(memory_mode_trigger(state, &kit, &tokens, layout))
                    .child(mcp_settings_trigger(state, &kit, &tokens, layout))
                    .child(copilot_trigger(state, &kit, &tokens, layout))
                    .child(settings_trigger(state, &kit, &tokens, layout))
                    .child(connection_badge(state, &kit, &tokens, layout))
                    .child(theme_toggle(state, &kit, &tokens, layout)),
            )
    } else {
        row()
            .key("topbar-header")
            .w_full()
            .min_w(0.0)
            .items_center()
            .flex_wrap()
            .gap(layout.header_gap())
            .child(anvil_logo(layout))
            .child(model_trigger(state, &kit, &tokens, layout))
            .child(memory_inspector_trigger(state, &kit, &tokens, layout))
            .child(memory_mode_trigger(state, &kit, &tokens, layout))
            .child(mcp_settings_trigger(state, &kit, &tokens, layout))
            .child(copilot_trigger(state, &kit, &tokens, layout))
            .child(settings_trigger(state, &kit, &tokens, layout))
            .child(connection_badge(state, &kit, &tokens, layout))
            .child(theme_toggle(state, &kit, &tokens, layout))
    };

    let mut root = col()
        .key("topbar")
        .role("region")
        .label("Workspace top bar")
        .w_full()
        .min_w(0.0)
        .shrink_by(0.0)
        .px(layout.root_px())
        .py(layout.root_py())
        .gap(layout.header_gap())
        .fill(kit.c.bg_deep)
        .border(1.0, kit.c.border_base)
        .child(header);

    if let Some(notice) = &state.model_fallback_notice {
        root = root.child(
            text(notice.clone())
                .key("model-fallback-notice")
                .role("status")
                .w_full()
                .min_w(0.0)
                .font(kit.ty.caption())
                .color(tokens.warning)
                .truncate(),
        );
    }

    if let Some(pending) = state.memory_mode_pending_for_selected() {
        root = root.child(
            text(format!(
                "Updating memory mode to {}…",
                memory_mode_label(pending)
            ))
            .key(MEMORY_MODE_STATUS_KEY)
            .role("status")
            .w_full()
            .min_w(0.0)
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .truncate(),
        );
    }

    if let Some(error) = state.memory_mode_error() {
        root = root.child(
            text(error.to_owned())
                .key(MEMORY_MODE_ERROR_KEY)
                .role("status")
                .w_full()
                .min_w(0.0)
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap(),
        );
    }

    if state.model_picker_open {
        root = root.child(model_picker_panel(state, &kit, &tokens));
    }

    if state.memory_mode_menu_open {
        root = root.child(memory_mode_panel(state, &kit, &tokens));
    }

    root
}
