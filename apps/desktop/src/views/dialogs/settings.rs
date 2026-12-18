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
use rune_kit::Kit;

use crate::app::{AppState, LoadState};
use crate::theme::AnvilTokens;
use crate::views::topbar::provider_label;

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
                "Provider usage meters, reset times, limit indicators and explicit refresh control",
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
