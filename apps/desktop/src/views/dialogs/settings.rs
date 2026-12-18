//! On-demand provider usage and reset times dialog.
//!
//! Usage is requested only when this dialog opens or when the explicit
//! Refresh usage control is activated. There is no background timer or idle
//! polling loop. The returned catalog is consumed only for its `quota` field:
//! models, the default model and the selected model are never replaced here.
//! Missing quota renders an explicit unavailable state rather than invented
//! meters, and limit indications are always textual, not color-only.

use anvil_client::protocol::api::{ProviderUsageMeter, ProviderUsageMeterStatus};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Kit, TextInput};

use crate::app::{AppState, LoadState};
use crate::preferences::{TEXT_SCALE_PRESETS, ThemePreference};
use crate::theme::AnvilTokens;
use crate::views::topbar::provider_label;
use crate::worker::DEFAULT_SERVER_URL;

/// Stable key for the open provider usage dialog surface.
pub const SETTINGS_DIALOG_KEY: &str = "settings-dialog";
/// Stable key for the dialog heading.
pub const SETTINGS_DIALOG_TITLE_KEY: &str = "settings-title";
/// Stable key for the loading/refreshed/failed state line.
pub const SETTINGS_DIALOG_STATUS_KEY: &str = "settings-usage-status";
/// Stable key for the scoped refresh error alert.
pub const SETTINGS_DIALOG_ERROR_KEY: &str = "settings-usage-error";
/// Stable key for the provider-change stale notice.
pub const SETTINGS_DIALOG_STALE_KEY: &str = "settings-usage-stale";
/// Stable key for the provider label heading.
pub const SETTINGS_DIALOG_PROVIDER_KEY: &str = "settings-usage-provider";
/// Stable key for the group of usage meters.
pub const SETTINGS_DIALOG_METERS_KEY: &str = "settings-usage-meters";
/// Stable key for the explicit unavailable state when quota is missing.
pub const SETTINGS_DIALOG_UNAVAILABLE_KEY: &str = "settings-usage-unavailable";
/// Stable key for the explicit Refresh usage control.
pub const SETTINGS_DIALOG_REFRESH_KEY: &str = "settings-usage-refresh";
/// Stable key for the Close control.
pub const SETTINGS_DIALOG_CLOSE_KEY: &str = "settings-close";
/// Stable key for the on-demand explanatory note.
pub const SETTINGS_DIALOG_NOTE_KEY: &str = "settings-usage-note";
/// Stable key for the dialog action row.
pub const SETTINGS_DIALOG_ACTIONS_KEY: &str = "settings-actions";
/// Stable key for the appearance and server preferences section.
pub const SETTINGS_PREFERENCES_SECTION_KEY: &str = "settings-preferences-section";
/// Stable key for the appearance and server section heading.
pub const SETTINGS_PREFERENCES_TITLE_KEY: &str = "settings-preferences-title";
/// Stable key for the theme choice group.
pub const SETTINGS_THEME_GROUP_KEY: &str = "settings-theme-group";
/// Stable key for the current theme line.
pub const SETTINGS_THEME_CURRENT_KEY: &str = "settings-theme-current";
/// Stable key for the Light theme option.
pub const SETTINGS_THEME_LIGHT_KEY: &str = "settings-theme-light";
/// Stable key for the Dark theme option.
pub const SETTINGS_THEME_DARK_KEY: &str = "settings-theme-dark";
/// Stable key for the text scale group.
pub const SETTINGS_SCALE_GROUP_KEY: &str = "settings-scale-group";
/// Stable key for the current text scale line.
pub const SETTINGS_SCALE_CURRENT_KEY: &str = "settings-scale-current";
/// Stable key for the Reset appearance control.
pub const SETTINGS_APPEARANCE_RESET_KEY: &str = "settings-appearance-reset";
/// Stable key for the server preferences section.
pub const SETTINGS_SERVER_SECTION_KEY: &str = "settings-server-section";
/// Stable key for the server section heading.
pub const SETTINGS_SERVER_TITLE_KEY: &str = "settings-server-title";
/// Stable key for the active server URL line.
pub const SETTINGS_SERVER_CURRENT_KEY: &str = "settings-server-current";
/// Stable key for the saved server preference line.
pub const SETTINGS_SERVER_SAVED_KEY: &str = "settings-server-saved";
/// Stable key for the editable server URL text field.
pub const SETTINGS_SERVER_INPUT_KEY: &str = "settings-server-input";
/// Stable key for the explicit Switch server control.
pub const SETTINGS_SERVER_SWITCH_KEY: &str = "settings-server-switch";
/// Stable key for the explicit Reset server control.
pub const SETTINGS_SERVER_RESET_KEY: &str = "settings-server-reset";
/// Stable key for the visible live-work switch guard explanation.
pub const SETTINGS_SERVER_BLOCKED_KEY: &str = "settings-server-blocked";
/// Stable key for the scoped server validation/switching error alert.
pub const SETTINGS_SERVER_ERROR_KEY: &str = "settings-server-error";
/// Stable key for the documented server precedence copy.
pub const SETTINGS_SERVER_PRECEDENCE_KEY: &str = "settings-server-precedence";
/// Stable key for the corrupt/invalid settings load warning.
pub const SETTINGS_PREFERENCES_WARNING_KEY: &str = "settings-preferences-warning";
/// Stable key for the preferences save failure alert.
pub const SETTINGS_PREFERENCES_ERROR_KEY: &str = "settings-preferences-error";
/// Stable key for the Retry save control.
pub const SETTINGS_PREFERENCES_RETRY_KEY: &str = "settings-preferences-retry";

/// Stable key for one text scale option.
pub fn text_scale_option_key(percent: u16) -> String {
    format!("settings-scale-option-{percent}")
}

/// Stable key for one theme option.
pub fn theme_option_key(theme: ThemePreference) -> &'static str {
    match theme {
        ThemePreference::Light => SETTINGS_THEME_LIGHT_KEY,
        ThemePreference::Dark => SETTINGS_THEME_DARK_KEY,
    }
}

/// Fallback text for missing or unparseable reset timestamps.
pub const RESET_TIME_UNAVAILABLE: &str = "Reset time unavailable";

/// Stable key for one usage meter card.
pub fn quota_meter_key(id: &str) -> String {
    format!("settings-usage-meter-{id}")
}

/// Stable key for one meter's numeric percentage text.
pub fn quota_meter_percent_key(id: &str) -> String {
    format!("{}-percent", quota_meter_key(id))
}

/// Stable key for one meter's rate-limit status text.
pub fn quota_meter_status_key(id: &str) -> String {
    format!("{}-status", quota_meter_key(id))
}

/// Stable key for one meter's textual limit indication.
pub fn quota_meter_limit_key(id: &str) -> String {
    format!("{}-limit", quota_meter_key(id))
}

/// Stable key for one meter's full-width bar track.
pub fn quota_meter_bar_key(id: &str) -> String {
    format!("{}-bar", quota_meter_key(id))
}

/// Stable key for one meter's proportional bar fill.
pub fn quota_meter_fill_key(id: &str) -> String {
    format!("{}-fill", quota_meter_key(id))
}

/// Stable key for one meter's reset time text.
pub fn quota_meter_reset_key(id: &str) -> String {
    format!("{}-reset", quota_meter_key(id))
}

fn sanitize_action_button(
    key: &str,
    label: &str,
    description: &str,
    enabled: bool,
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

/// Clamps an arbitrary payload percentage into the `0..=100` meter range.
fn clamped_percent(percent: f64) -> f64 {
    if percent.is_finite() {
        percent.clamp(0.0, 100.0)
    } else {
        0.0
    }
}

/// Rounded numeric percentage shown to the user, clamped to `0..=100`.
pub fn percent_display(percent: f64) -> u32 {
    clamped_percent(percent).round() as u32
}

/// Non-color textual limit indication for near-limit and at-limit meters.
pub fn quota_limit_label(percent: f64) -> Option<&'static str> {
    let rounded = percent_display(percent);
    if rounded >= 100 {
        Some("Limit reached")
    } else if rounded >= 85 {
        Some("Near limit")
    } else {
        None
    }
}

fn parse_2(bytes: &[u8], index: usize) -> Option<u32> {
    let high = *bytes.get(index)?;
    let low = *bytes.get(index + 1)?;
    if !high.is_ascii_digit() || !low.is_ascii_digit() {
        return None;
    }
    Some(u32::from(high - b'0') * 10 + u32::from(low - b'0'))
}

fn parse_4(bytes: &[u8], index: usize) -> Option<u32> {
    Some(parse_2(bytes, index)? * 100 + parse_2(bytes, index + 2)?)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Formats an RFC 3339 reset timestamp as readable UTC text, or a safe fallback.
///
/// Supported forms are `YYYY-MM-DDTHH:MM:SS[.fraction]` followed by `Z` or a
/// `+HH:MM` / `-HH:MM` offset. Anything else returns [`RESET_TIME_UNAVAILABLE`]
/// instead of panicking or fabricating a time.
pub fn format_reset_time(raw: &str) -> String {
    let value = raw.trim();
    if value.is_empty() || !value.is_ascii() {
        return RESET_TIME_UNAVAILABLE.to_owned();
    }
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't'))
    {
        return RESET_TIME_UNAVAILABLE.to_owned();
    }
    let year = match parse_4(bytes, 0) {
        Some(year) if year >= 1 => year,
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    let month = match parse_2(bytes, 5) {
        Some(month @ 1..=12) => month,
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    let day = match parse_2(bytes, 8) {
        Some(day @ 1..=31) if day <= days_in_month(year, month) => day,
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    let hour = match parse_2(bytes, 11) {
        Some(hour @ 0..=23) => hour,
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    let minute = match parse_2(bytes, 14) {
        Some(minute @ 0..=59) => minute,
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    let _second = match parse_2(bytes, 17) {
        Some(second @ 0..=60) => second,
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    let zone = match bytes.last() {
        Some(b'Z' | b'z') => {
            let tail = &bytes[19..bytes.len() - 1];
            if !tail.is_empty()
                && !(tail.first() == Some(&b'.')
                    && tail.len() >= 2
                    && tail[1..].iter().all(u8::is_ascii_digit))
            {
                return RESET_TIME_UNAVAILABLE.to_owned();
            }
            "UTC".to_owned()
        }
        Some(_) if bytes.len() >= 25 => {
            let offset_start = bytes.len() - 6;
            let sign = bytes[offset_start];
            if !matches!(sign, b'+' | b'-') || bytes[offset_start + 3] != b':' {
                return RESET_TIME_UNAVAILABLE.to_owned();
            }
            let tail = &bytes[19..offset_start];
            if !tail.is_empty()
                && !(tail.first() == Some(&b'.')
                    && tail.len() >= 2
                    && tail[1..].iter().all(u8::is_ascii_digit))
            {
                return RESET_TIME_UNAVAILABLE.to_owned();
            }
            let offset_hour = match parse_2(&bytes[offset_start + 1..], 0) {
                Some(hour @ 0..=23) => hour,
                _ => return RESET_TIME_UNAVAILABLE.to_owned(),
            };
            let offset_minute = match parse_2(&bytes[offset_start + 4..], 0) {
                Some(minute @ 0..=59) => minute,
                _ => return RESET_TIME_UNAVAILABLE.to_owned(),
            };
            format!("UTC{}{:02}:{:02}", sign as char, offset_hour, offset_minute)
        }
        _ => return RESET_TIME_UNAVAILABLE.to_owned(),
    };
    format!("Resets {year:04}-{month:02}-{day:02} {hour:02}:{minute:02} {zone}")
}

fn display_provider(provider: &str) -> String {
    let label = provider_label(provider);
    if label.trim().is_empty() {
        "Provider".to_owned()
    } else {
        label
    }
}

fn close_button(kit: &Kit) -> El {
    sanitize_action_button(
        SETTINGS_DIALOG_CLOSE_KEY,
        "Close",
        "Close provider usage and restore focus to the trigger",
        true,
        kit,
    )
    .on_press(|state: &mut AppState, tx: &mut Tx| {
        let ring = tx.by_keys();
        if let Some((scope, key)) = state.dismiss_settings() {
            tx.focus_in(scope, key, ring);
        }
    })
}

fn refresh_button(state: &AppState, kit: &Kit) -> El {
    let in_flight = state.quota_request_in_flight();
    let label = if in_flight {
        "Refreshing…"
    } else {
        "Refresh usage"
    };
    let description = if in_flight {
        "Refreshing provider usage; wait for the current request to finish"
    } else {
        "Refresh provider usage and reset times from the server"
    };
    let button = sanitize_action_button(
        SETTINGS_DIALOG_REFRESH_KEY,
        label,
        description,
        !in_flight,
        kit,
    );
    if in_flight {
        button
    } else {
        button.on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.refresh_quota();
        })
    }
}

fn meter_card(
    id: &str,
    label: &str,
    meter: &ProviderUsageMeter,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let rounded = percent_display(meter.percent);
    let clamped = clamped_percent(meter.percent);
    let fraction = (clamped / 100.0) as f32;
    let limit = quota_limit_label(meter.percent);
    let rate_limited = meter.status == ProviderUsageMeterStatus::RateLimited;
    let reset_text = format_reset_time(&meter.resets_at);
    let reset_valid = reset_text != RESET_TIME_UNAVAILABLE;
    let percent_text = format!("{rounded}% used");

    let mut status_parts = vec![if rate_limited {
        "Rate limited".to_owned()
    } else {
        "Within allowance".to_owned()
    }];
    if let Some(limit) = limit {
        status_parts.push(limit.to_owned());
    }
    let status_line = status_parts.join("; ");
    let at_limit = limit == Some("Limit reached");
    let percent_color = if at_limit || rate_limited {
        kit.c.danger.fg
    } else if limit.is_some() {
        tokens.warning
    } else {
        kit.c.text_base
    };
    let fill_color = if at_limit || rate_limited {
        tokens.destructive
    } else if limit.is_some() {
        tokens.warning
    } else {
        tokens.brand_fill
    };

    let meter_key = quota_meter_key(id);
    let accessible =
        format!("{label} usage meter: {rounded}% used. Status: {status_line}. {reset_text}.");
    let mut card = col()
        .key(meter_key.clone())
        .role("meter")
        .label(accessible.clone())
        .description(accessible)
        .range_value(clamped, 0.0, 100.0)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(6.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .key(format!("{meter_key}-heading"))
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text(label.to_owned())
                        .key(format!("{meter_key}-label"))
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    text(percent_text)
                        .key(quota_meter_percent_key(id))
                        .font(kit.ty.mono)
                        .color(percent_color)
                        .truncate(),
                ),
        );

    if rate_limited || limit.is_some() {
        let mut statuses = row()
            .key(format!("{meter_key}-statuses"))
            .w_full()
            .min_w(0.0)
            .gap(6.0)
            .items_center()
            .flex_wrap();
        if rate_limited {
            statuses = statuses.child(
                text("Rate limited")
                    .key(quota_meter_status_key(id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.danger.fg)
                    .wrap(),
            );
        }
        if let Some(limit) = limit {
            statuses = statuses.child(
                text(limit)
                    .key(quota_meter_limit_key(id))
                    .font(kit.ty.caption())
                    .color(if at_limit {
                        kit.c.danger.fg
                    } else {
                        tokens.warning
                    })
                    .wrap(),
            );
        }
        card = card.child(statuses);
    }

    card = card
        .child(
            row()
                .key(quota_meter_bar_key(id))
                .w_full()
                .min_w(0.0)
                .h(8.0)
                .padding(1.0)
                .radius(4.0)
                .fill(kit.c.layer_02)
                .border(1.0, kit.c.border_base)
                .child(
                    row()
                        .key(quota_meter_fill_key(id))
                        .h(6.0)
                        .w_frac(fraction)
                        .min_w(0.0)
                        .radius(3.0)
                        .fill(fill_color),
                ),
        )
        .child(
            text(reset_text)
                .key(quota_meter_reset_key(id))
                .font(kit.ty.caption())
                .color(if reset_valid {
                    kit.c.text_muted
                } else {
                    tokens.warning
                })
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    card
}

fn option_button(
    key: String,
    label: String,
    description: String,
    visible: String,
    selected: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    el().key(key)
        .role("radio")
        .label(label)
        .description(description)
        .checked(selected)
        .a11y_selected(selected)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .min_w(0.0)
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
        .child(
            text(visible)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn theme_option(state: &AppState, theme: ThemePreference, kit: &Kit, tokens: &AnvilTokens) -> El {
    let selected = state.preferences.theme == theme;
    let label = theme.label();
    let visible = if selected {
        format!("{label} ✓ Selected")
    } else {
        label.to_owned()
    };
    let description = if selected {
        format!(
            "{label} theme is selected. Current appearance: {}.",
            if state.dark { "Dark" } else { "Light" }
        )
    } else {
        format!("Choose the {label} theme.")
    };
    option_button(
        theme_option_key(theme).to_owned(),
        format!("Theme: {label}"),
        description,
        visible,
        selected,
        kit,
        tokens,
    )
    .on_press(move |state: &mut AppState, _tx: &mut Tx| {
        let _ = state.set_theme_preference(theme);
    })
}

fn text_scale_option(state: &AppState, percent: u16, kit: &Kit, tokens: &AnvilTokens) -> El {
    let selected = state.preferences.text_scale_percent == percent;
    let visible = if selected {
        format!("{percent}% ✓")
    } else {
        format!("{percent}%")
    };
    let description = if selected {
        format!("Text scale {percent}% is selected.")
    } else {
        format!("Use {percent}% text scale.")
    };
    option_button(
        text_scale_option_key(percent),
        format!("Text scale: {percent}%"),
        description,
        visible,
        selected,
        kit,
        tokens,
    )
    .on_press(move |state: &mut AppState, _tx: &mut Tx| {
        let _ = state.set_text_scale_percent(percent);
    })
}

fn preferences_section(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let active_origin = state
        .runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let saved_label = match state.preferences.server_url.as_deref() {
        Some(url) => url.to_owned(),
        None => format!("Default ({DEFAULT_SERVER_URL})"),
    };
    let blocked = state.server_switch_blocked_reason();

    let mut theme_group = row()
        .key(SETTINGS_THEME_GROUP_KEY)
        .role("radiogroup")
        .label("Theme")
        .description("Choose Light or Dark appearance")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap();
    for theme in [ThemePreference::Light, ThemePreference::Dark] {
        theme_group = theme_group.child(theme_option(state, theme, kit, tokens));
    }

    let mut scale_group = row()
        .key(SETTINGS_SCALE_GROUP_KEY)
        .role("radiogroup")
        .label("Text scale")
        .description("Choose a validated text scale percentage")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap();
    for percent in TEXT_SCALE_PRESETS {
        scale_group = scale_group.child(text_scale_option(state, percent, kit, tokens));
    }

    let mut section = col()
        .key(SETTINGS_PREFERENCES_SECTION_KEY)
        .role("region")
        .label("Appearance and server settings")
        .description("Theme, text scale, reset appearance, server URL and precedence")
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Appearance and server")
                .key(SETTINGS_PREFERENCES_TITLE_KEY)
                .role("heading")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    if let Some(warning) = state.preferences_warning() {
        section = section.child(
            text(warning.to_owned())
                .key(SETTINGS_PREFERENCES_WARNING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    if let Some(error) = state.preferences_save_error() {
        let message = format!(
            "Could not save settings: {error}. Your active settings remain applied in memory."
        );
        let mut alert = col()
            .key(SETTINGS_PREFERENCES_ERROR_KEY)
            .role("alert")
            .label("Settings save error")
            .description(message.clone())
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text(message)
                    .key("settings-preferences-error-text")
                    .font(kit.ty.caption())
                    .color(kit.c.danger.fg)
                    .wrap_anywhere()
                    .w_full()
                    .min_w(0.0),
            );
        let retry = sanitize_action_button(
            SETTINGS_PREFERENCES_RETRY_KEY,
            "Retry save",
            "Retry saving the active appearance and server preferences",
            true,
            kit,
        )
        .on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.retry_preferences_save();
        });
        alert = alert.child(retry);
        section = section.child(alert);
    }

    section = section
        .child(
            col()
                .key("settings-theme-block")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(format!("Theme: {}", state.preferences.theme.label()))
                        .key(SETTINGS_THEME_CURRENT_KEY)
                        .font(kit.ty.small_medium)
                        .color(kit.c.text_base)
                        .wrap()
                        .w_full()
                        .min_w(0.0),
                )
                .child(theme_group),
        )
        .child(
            col()
                .key("settings-scale-block")
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text(format!(
                        "Text scale: {}%",
                        state.preferences.text_scale_percent
                    ))
                    .key(SETTINGS_SCALE_CURRENT_KEY)
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
                )
                .child(scale_group),
        )
        .child(
            row()
                .key("settings-appearance-actions")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .flex_wrap()
                .child(
                    sanitize_action_button(
                        SETTINGS_APPEARANCE_RESET_KEY,
                        "Reset appearance",
                        "Restore the default Light theme and 100% text scale and save",
                        true,
                        kit,
                    )
                    .on_press(|state: &mut AppState, _tx: &mut Tx| {
                        let _ = state.reset_appearance_preferences();
                    }),
                ),
        );

    let switch_description = match blocked {
        Some(reason) => reason.to_owned(),
        None => "Validate the server URL and switch the active connection".to_owned(),
    };
    let switch = sanitize_action_button(
        SETTINGS_SERVER_SWITCH_KEY,
        "Switch server",
        &switch_description,
        blocked.is_none(),
        kit,
    );
    let switch = if blocked.is_none() {
        switch.on_press(|state: &mut AppState, _tx: &mut Tx| {
            let url = state.server_url_input.text.clone();
            let _ = state.switch_server(&url);
        })
    } else {
        switch
    };
    let reset_description = match blocked {
        Some(reason) => reason.to_owned(),
        None => format!("Reset the saved server preference to {DEFAULT_SERVER_URL} and reconnect"),
    };
    let reset = sanitize_action_button(
        SETTINGS_SERVER_RESET_KEY,
        "Reset server",
        &reset_description,
        blocked.is_none(),
        kit,
    );
    let reset = if blocked.is_none() {
        reset.on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.reset_server_preference();
        })
    } else {
        reset
    };

    let server_input = TextInput::new(&state.server_url_input)
        .label("Server URL")
        .placeholder(DEFAULT_SERVER_URL)
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.server_url_input)
        .build(kit)
        .key(SETTINGS_SERVER_INPUT_KEY)
        .w_full()
        .min_w(0.0);

    let mut server = col()
        .key(SETTINGS_SERVER_SECTION_KEY)
        .role("group")
        .label("Server selection")
        .description("Current server, saved preference and validated switching")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text("Server")
                .key(SETTINGS_SERVER_TITLE_KEY)
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(format!("Current server: {active_origin}"))
                .key(SETTINGS_SERVER_CURRENT_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_base)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(format!("Saved preference: {saved_label}"))
                .key(SETTINGS_SERVER_SAVED_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        )
        .child(server_input)
        .child(
            row()
                .key("settings-server-actions")
                .w_full()
                .min_w(0.0)
                .gap(6.0)
                .flex_wrap()
                .child(switch)
                .child(reset),
        );
    if let Some(reason) = blocked {
        server = server.child(
            text(format!("Server switching is unavailable: {reason}"))
                .key(SETTINGS_SERVER_BLOCKED_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(error) = state.server_switch_error.as_deref() {
        server = server.child(
            text(error.to_owned())
                .key(SETTINGS_SERVER_ERROR_KEY)
                .role("alert")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }
    server = server.child(
        text(
            "Server precedence: --server, then ANVIL_SERVER_URL, then saved preference, then http://127.0.0.1:3001. CLI or environment overrides apply to this run without overwriting the saved preference.",
        )
        .key(SETTINGS_SERVER_PRECEDENCE_KEY)
        .font(kit.ty.caption())
        .color(kit.c.text_muted)
        .wrap()
        .w_full()
        .min_w(0.0),
    );
    section.child(server)
}

fn status_text(state: &AppState) -> &'static str {
    let has_quota = state.settings.quota.is_some();
    match (&state.settings.status, has_quota) {
        (LoadState::Loading, true) => "Refreshing provider usage…",
        (LoadState::Loading, false) => "Loading provider usage…",
        (LoadState::Ready, true) => "Usage refreshed.",
        (LoadState::Ready, false) => "Provider usage is unavailable.",
        (LoadState::Failed(_), true) => "Refresh failed; showing last confirmed usage.",
        (LoadState::Failed(_), false) => "Usage unavailable.",
        (LoadState::Idle, true) => "Usage refreshed.",
        (LoadState::Idle, false) => "Provider usage has not been loaded yet.",
    }
}

fn unavailable_card(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let copy = match state.settings.status {
        LoadState::Failed(_) => {
            "The last provider usage request failed and no confirmed usage is available. No usage meters are shown."
        }
        LoadState::Ready => {
            "The server did not report provider usage for this catalog. No usage meters are shown."
        }
        LoadState::Loading | LoadState::Idle => {
            "Provider usage has not been loaded. Select Refresh usage to request it."
        }
    };
    col()
        .key(SETTINGS_DIALOG_UNAVAILABLE_KEY)
        .role("status")
        .label("Usage unavailable")
        .description(copy)
        .w_full()
        .min_w(0.0)
        .padding(10.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Usage unavailable")
                .key("settings-usage-unavailable-title")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(copy)
                .key("settings-usage-unavailable-copy")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
}

fn header(state: &AppState, kit: &Kit) -> El {
    col()
        .key("settings-header")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(6.0)
        .shrink_by(0.0)
        .border(1.0, kit.c.border_base)
        .child(
            row()
                .key("settings-title-row")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(8.0)
                .child(
                    text("Provider usage")
                        .key(SETTINGS_DIALOG_TITLE_KEY)
                        .role("heading")
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(
                    row()
                        .key(SETTINGS_DIALOG_ACTIONS_KEY)
                        .min_w(0.0)
                        .items_center()
                        .gap(6.0)
                        .flex_wrap()
                        .child(refresh_button(state, kit))
                        .child(close_button(kit)),
                ),
        )
        .child(
            text("Quotas and reset times reported by the server.")
                .key("settings-subtitle")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
}

/// Dismisses the open provider usage dialog on Escape and restores focus to its trigger.
pub fn handle_settings_escape(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !state.settings.open {
        return false;
    }
    let ring = tx.by_keys();
    if let Some((scope, key)) = state.dismiss_settings() {
        tx.focus_in(scope, key, ring);
    }
    true
}

/// Renders the docked provider usage dialog when open.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens, width: f32) -> Option<El> {
    if !state.settings.open {
        return None;
    }

    let mut content = col()
        .key("settings-content")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(8.0)
        .child(
            text(status_text(state))
                .key(SETTINGS_DIALOG_STATUS_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );

    if let LoadState::Failed(error) = &state.settings.status {
        content = content.child(
            text(format!("Could not load provider usage: {}", error.message))
                .key(SETTINGS_DIALOG_ERROR_KEY)
                .role("alert")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap_anywhere()
                .w_full()
                .min_w(0.0),
        );
    }

    if state.settings.quota_stale {
        content = content.child(
            text(
                "Usage may be out of date after a provider connection change. Select Refresh usage to load current provider usage.",
            )
            .key(SETTINGS_DIALOG_STALE_KEY)
            .role("status")
            .font(kit.ty.caption())
            .color(tokens.warning)
            .wrap()
            .w_full()
            .min_w(0.0),
        );
    }

    content = content.child(preferences_section(state, kit, tokens));

    if let Some(quota) = &state.settings.quota {
        content = content
            .child(
                text(format!("{} usage", display_provider(&quota.provider)))
                    .key(SETTINGS_DIALOG_PROVIDER_KEY)
                    .role("heading")
                    .font(kit.ty.ui_medium)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            )
            .child(
                col()
                    .key(SETTINGS_DIALOG_METERS_KEY)
                    .role("group")
                    .label("Provider usage meters")
                    .w_full()
                    .min_w(0.0)
                    .gap(8.0)
                    .child(meter_card(
                        "rolling",
                        "5h rolling",
                        &quota.rolling,
                        kit,
                        tokens,
                    ))
                    .child(meter_card("weekly", "Weekly", &quota.weekly, kit, tokens))
                    .child(meter_card(
                        "monthly",
                        "Monthly",
                        &quota.monthly,
                        kit,
                        tokens,
                    )),
            );
    } else if !matches!(state.settings.status, LoadState::Loading) {
        content = content.child(unavailable_card(state, kit, tokens));
    }

    content = content.child(
        text(
            "Usage is requested only when you open this dialog or select Refresh usage. It does not poll in the background.",
        )
        .key(SETTINGS_DIALOG_NOTE_KEY)
        .font(kit.ty.caption())
        .color(kit.c.text_muted)
        .wrap()
        .w_full()
        .min_w(0.0),
    );

    let scroller = col()
        .key("settings-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(content);

    Some(
        col()
            .key(SETTINGS_DIALOG_KEY)
            .role("dialog")
            .label("Provider usage and settings")
            .description(
                "Provider usage meters, reset times, limit indicators, explicit refresh control, appearance and server preferences",
            )
            .w(width)
            .shrink_by(0.0)
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(kit.c.bg_deep)
            .border(1.0, kit.c.border_base)
            .on_key_preview(handle_settings_escape)
            .child(header(state, kit))
            .child(scroller),
    )
}
