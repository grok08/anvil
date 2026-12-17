//! Collapsible conversation rail, web-compatible recency grouping and workspace selection view.

use std::time::{SystemTime, UNIX_EPOCH};

use anvil_client::protocol::api::ThreadSummary;
use anvil_client::protocol::events::TurnItemKind;
use anvil_client::protocol::memory::Project;
use rune::tok::type_;
use rune::{Cx, El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::shell::{SidebarToggle, SplitView};
use rune_kit::{Kit, TextArea};

use crate::app::{AppState, CONTENT_MAX_WIDTH, LoadState};
use crate::theme::{AnvilKit, AnvilTokens};

/// Logical rail width from `UI_SPEC.md`.
pub const SIDEBAR_WIDTH: f32 = 264.0;
/// Reserve for the main workspace before the rail collapses on narrow windows.
pub const SIDEBAR_MAIN_MIN_WIDTH: f32 = 360.0;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Injected local calendar day and fixed UTC offset used for pure grouping without wall clocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalDate {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub offset_minutes: i32,
}

impl Default for LocalDate {
    fn default() -> Self {
        Self {
            year: 2026,
            month: 1,
            day: 1,
            offset_minutes: 0,
        }
    }
}

impl LocalDate {
    pub const fn new(year: i32, month: u8, day: u8, offset_minutes: i32) -> Self {
        Self {
            year,
            month,
            day,
            offset_minutes,
        }
    }

    /// Builds a local date from an epoch instant and a fixed offset in minutes.
    pub fn from_unix_millis(epoch_ms: i64, offset_minutes: i32) -> Self {
        let offset_ms = i64::from(offset_minutes) * 60_000;
        let local_day = floor_div(epoch_ms.saturating_add(offset_ms), DAY_MS);
        let (year, month, day) = civil_from_days(local_day);
        Self {
            year,
            month,
            day,
            offset_minutes,
        }
    }

    pub fn today_day_index(self) -> i64 {
        days_from_civil(
            i64::from(self.year),
            u32::from(self.month),
            u32::from(self.day),
        )
    }

    pub fn local_day_index(self, epoch_ms: i64) -> i64 {
        let offset_ms = i64::from(self.offset_minutes) * 60_000;
        floor_div(epoch_ms.saturating_add(offset_ms), DAY_MS)
    }
}

/// Current wall-clock time for live startup only; never used inside pure grouping.
pub fn system_unix_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn floor_div(value: i64, divisor: i64) -> i64 {
    let quotient = value / divisor;
    if value % divisor < 0 {
        quotient - 1
    } else {
        quotient
    }
}

fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian civil date (Howard Hinnant's algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 {
        i64::from(month) - 3
    } else {
        i64::from(month) + 9
    };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i32, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if month <= 2 { 1 } else { 0 };
    (year as i32, month as u8, day as u8)
}

fn parse_digits(bytes: &[u8], start: usize, len: usize) -> Option<i64> {
    let end = start.checked_add(len)?;
    let slice = bytes.get(start..end)?;
    let mut value = 0i64;
    for &byte in slice {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value * 10 + i64::from(byte - b'0');
    }
    Some(value)
}

fn expect_byte(bytes: &[u8], at: usize, expected: u8) -> bool {
    bytes.get(at).copied() == Some(expected)
}

/// Parses an RFC 3339 / ISO-8601 timestamp with `Z` or numeric UTC offset to epoch milliseconds.
/// Invalid dates, missing offsets, out-of-range fields and trailing text return `None`.
pub fn parse_rfc3339_millis(value: &str) -> Option<i64> {
    let input = value.trim();
    let bytes = input.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year = parse_digits(bytes, 0, 4)?;
    if !expect_byte(bytes, 4, b'-') {
        return None;
    }
    let month = parse_digits(bytes, 5, 2)? as u8;
    if !expect_byte(bytes, 7, b'-') {
        return None;
    }
    let day = parse_digits(bytes, 8, 2)? as u8;
    if !matches!(bytes.get(10), Some(b'T') | Some(b't') | Some(b' ')) {
        return None;
    }
    let hour = parse_digits(bytes, 11, 2)?;
    if !expect_byte(bytes, 13, b':') {
        return None;
    }
    let minute = parse_digits(bytes, 14, 2)?;
    if !expect_byte(bytes, 16, b':') {
        return None;
    }
    let second = parse_digits(bytes, 17, 2)?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year as i32, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }

    let mut pos = 19;
    let mut millis = 0i64;
    if bytes.get(pos) == Some(&b'.') {
        pos += 1;
        let start = pos;
        while bytes.get(pos).is_some_and(u8::is_ascii_digit) {
            pos += 1;
        }
        if pos == start {
            return None;
        }
        let digits = &bytes[start..pos];
        let mut weight = 100i64;
        for &digit in digits.iter().take(3) {
            millis += i64::from(digit - b'0') * weight;
            weight /= 10;
        }
    }

    let offset_seconds = match bytes.get(pos).copied()? {
        b'Z' | b'z' => {
            pos += 1;
            0
        }
        sign @ (b'+' | b'-') => {
            let offset_hour = parse_digits(bytes, pos + 1, 2)?;
            if !expect_byte(bytes, pos + 3, b':') {
                return None;
            }
            let offset_minute = parse_digits(bytes, pos + 4, 2)?;
            if offset_hour > 23 || offset_minute > 59 {
                return None;
            }
            pos += 6;
            let magnitude = offset_hour * 3600 + offset_minute * 60;
            if sign == b'-' { -magnitude } else { magnitude }
        }
        _ => return None,
    };
    if pos != bytes.len() {
        return None;
    }

    let days = days_from_civil(year, u32::from(month), u32::from(day));
    let seconds = days * 86_400 + hour * 3600 + minute * 60 + second - offset_seconds;
    Some(seconds * 1000 + millis)
}

/// Thread recency timestamp: valid `updated_at`, else valid `created_at`, else epoch zero.
pub fn thread_timestamp_ms(thread: &ThreadSummary) -> i64 {
    parse_rfc3339_millis(&thread.updated_at)
        .or_else(|| parse_rfc3339_millis(&thread.created_at))
        .unwrap_or(0)
}

pub fn is_empty_thread(thread: &ThreadSummary) -> bool {
    thread.active_leaf_turn_id.is_none()
}

/// Sidebar recency sections in the same order as `apps/web/src/lib/thread-groups.ts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GroupKey {
    Drafts,
    Today,
    Yesterday,
    Week,
    Month,
    Older,
}

impl GroupKey {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Drafts => "drafts",
            Self::Today => "today",
            Self::Yesterday => "yesterday",
            Self::Week => "week",
            Self::Month => "month",
            Self::Older => "older",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThreadGroup<'a> {
    pub key: GroupKey,
    pub label: &'static str,
    pub threads: Vec<&'a ThreadSummary>,
}

/// Groups threads newest-first inside each recency group, omitting empty groups.
pub fn group_threads_by_recency<'a>(
    threads: impl IntoIterator<Item = &'a ThreadSummary>,
    now: LocalDate,
) -> Vec<ThreadGroup<'a>> {
    let mut ordered: Vec<&ThreadSummary> = threads.into_iter().collect();
    ordered.sort_by_key(|thread| std::cmp::Reverse(thread_timestamp_ms(thread)));

    let today = now.today_day_index();
    let labels = [
        (GroupKey::Drafts, "Drafts"),
        (GroupKey::Today, "Today"),
        (GroupKey::Yesterday, "Yesterday"),
        (GroupKey::Week, "Previous 7 days"),
        (GroupKey::Month, "Previous 30 days"),
        (GroupKey::Older, "Older"),
    ];
    let mut groups: Vec<ThreadGroup<'_>> = labels
        .into_iter()
        .map(|(key, label)| ThreadGroup {
            key,
            label,
            threads: Vec::new(),
        })
        .collect();

    for thread in ordered {
        let key = if is_empty_thread(thread) {
            GroupKey::Drafts
        } else {
            let local_day = now.local_day_index(thread_timestamp_ms(thread));
            let days = today.saturating_sub(local_day);
            if days <= 0 {
                GroupKey::Today
            } else if days == 1 {
                GroupKey::Yesterday
            } else if days < 7 {
                GroupKey::Week
            } else if days < 30 {
                GroupKey::Month
            } else {
                GroupKey::Older
            }
        };
        if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
            group.threads.push(thread);
        }
    }
    groups.retain(|group| !group.threads.is_empty());
    groups
}

pub fn group_label_for(thread: &ThreadSummary, now: LocalDate) -> &'static str {
    group_threads_by_recency([thread], now)
        .first()
        .map_or("Older", |group| group.label)
}

/// Filters threads by project: `None` shows all, `Some(id)` matches `thread.project_id`.
pub fn filter_threads_by_project<'a>(
    threads: &'a [ThreadSummary],
    selected_project_id: Option<&str>,
) -> Vec<&'a ThreadSummary> {
    match selected_project_id {
        None => threads.iter().collect(),
        Some(project_id) => threads
            .iter()
            .filter(|thread| thread.project_id.as_deref() == Some(project_id))
            .collect(),
    }
}

/// Stable server-scoped draft identity: thread key for existing chats, project key for local new
/// chats.
pub fn draft_key_for(
    server_origin: &str,
    thread_id: Option<&str>,
    project_id: Option<&str>,
) -> String {
    match thread_id {
        Some(thread_id) => format!("{server_origin}|thread:{thread_id}"),
        None => format!("{server_origin}|new:{}", project_id.unwrap_or("all")),
    }
}

/// Stable element key for a conversation row.
pub fn thread_row_key(thread_id: &str) -> String {
    format!("thread-row-{thread_id}")
}

pub fn thread_actions_key(thread_id: &str) -> String {
    format!("thread-actions-{thread_id}")
}

pub fn thread_menu_key(thread_id: &str) -> String {
    format!("thread-menu-{thread_id}")
}

pub fn thread_rename_open_key(thread_id: &str) -> String {
    format!("thread-rename-open-{thread_id}")
}

pub fn thread_delete_open_key(thread_id: &str) -> String {
    format!("thread-delete-open-{thread_id}")
}

pub fn thread_rename_panel_key(thread_id: &str) -> String {
    format!("thread-rename-panel-{thread_id}")
}

pub fn thread_rename_input_key(thread_id: &str) -> String {
    format!("thread-rename-input-{thread_id}")
}

pub fn thread_rename_save_key(thread_id: &str) -> String {
    format!("thread-rename-save-{thread_id}")
}

pub fn thread_rename_cancel_key(thread_id: &str) -> String {
    format!("thread-rename-cancel-{thread_id}")
}

pub fn thread_delete_panel_key(thread_id: &str) -> String {
    format!("thread-delete-panel-{thread_id}")
}

pub fn thread_delete_confirm_key(thread_id: &str) -> String {
    format!("thread-delete-confirm-{thread_id}")
}

pub fn thread_delete_cancel_key(thread_id: &str) -> String {
    format!("thread-delete-cancel-{thread_id}")
}

pub fn thread_delete_reason_key(thread_id: &str) -> String {
    format!("thread-delete-reason-{thread_id}")
}

pub fn thread_action_error_key(thread_id: &str) -> String {
    format!("thread-action-error-{thread_id}")
}

struct SidebarAction<F> {
    key: String,
    label: String,
    description: String,
    text_label: &'static str,
    destructive: bool,
    disabled: bool,
    on_press: F,
}

fn sidebar_action_button(
    spec: SidebarAction<impl Fn(&mut AppState) + 'static>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut button = el()
        .key(spec.key)
        .role("button")
        .label(spec.label)
        .description(spec.description)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if spec.disabled {
            kit.c.surface_disabled
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_base);
    if spec.disabled {
        button = button.disabled(true).focusable(false);
    } else {
        let on_press = spec.on_press;
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(move |state: &mut AppState| on_press(state));
    }
    button.child(
        text(spec.text_label)
            .font(kit.ty.small_medium)
            .color(if !spec.disabled && spec.destructive {
                kit.c.danger.fg
            } else {
                tokens.text_secondary
            })
            .truncate(),
    )
}

fn truncated(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        value.to_owned()
    } else {
        let mut out: String = value.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn project_name(projects: Option<&[Project]>, project_id: &str) -> String {
    projects
        .and_then(|items| items.iter().find(|project| project.id == project_id))
        .map(|project| project.name.clone())
        .unwrap_or_else(|| project_id.to_owned())
}

fn project_filter_button(
    key: String,
    label: String,
    count: usize,
    selected: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
    project_id: Option<String>,
) -> El {
    let marker = if selected { "✓ " } else { "" };
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .w_full()
        .min_w(0.0)
        .px(10.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(if selected {
            tokens.accent
        } else {
            rune::Color::TRANSPARENT
        })
        .checked(selected)
        .a11y_selected(selected);
    if selected {
        button = button
            .description("Selected filter")
            .current(rune::Current::True);
    }
    button
        .on_press(move |state: &mut AppState| {
            state.select_project(project_id.clone());
        })
        .child(
            text(format!("{marker}{label} ({count})"))
                .font(kit.ty.ui_medium)
                .color(if selected {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })
                .truncate()
                .w_full(),
        )
}

fn thread_row(
    state: &AppState,
    thread: &ThreadSummary,
    kit: &Kit,
    tokens: &AnvilTokens,
    selected_project_id: Option<&str>,
) -> El {
    let is_active = state.selected_thread_id.as_deref() == Some(thread.id.as_str());
    let is_running = state.running_thread_ids.contains(&thread.id);
    let is_awaiting = state.awaiting_approval_thread_ids.contains(&thread.id);
    let is_empty = is_empty_thread(thread);
    let is_menu_open = state.thread_menu_open.as_deref() == Some(thread.id.as_str());
    let is_renaming = state.renaming_thread_id.as_deref() == Some(thread.id.as_str());
    let is_confirming = state.delete_confirmation_thread_id.as_deref() == Some(thread.id.as_str());

    let mut status = Vec::new();
    if is_active {
        status.push("Selected");
    }
    if is_running {
        status.push("Running");
    }
    if is_awaiting {
        status.push("Awaiting approval");
    }
    if is_empty {
        status.push("Empty");
    }
    if selected_project_id.is_none() && thread.project_id.is_some() {
        status.push("Project");
    }
    let status_text = status.join(" · ");
    let accessible = if status_text.is_empty() {
        thread.title.clone()
    } else {
        format!("{} — {}", thread.title, status_text)
    };
    let title_text = if is_active {
        format!("✓ {}", thread.title)
    } else {
        thread.title.clone()
    };

    let mut meta_line = String::new();
    if selected_project_id.is_none()
        && let Some(project_id) = thread.project_id.as_deref()
    {
        meta_line.push_str(&project_name(state.projects.as_deref(), project_id));
    }
    if !status_text.is_empty() {
        if !meta_line.is_empty() {
            meta_line.push_str(" · ");
        }
        meta_line.push_str(&status_text);
    }

    let mut content = col()
        .key("thread-row-content")
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text(title_text)
                .key("thread-row-title")
                .font(if is_active {
                    kit.ty.ui_medium
                } else {
                    kit.ty.ui
                })
                .color(if is_active {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })
                .truncate()
                .w_full(),
        );
    if !meta_line.is_empty() {
        content = content.child(
            text(meta_line)
                .key("thread-row-meta")
                .font(kit.ty.caption())
                .color(if is_awaiting {
                    kit.c.warning.fg
                } else if is_running {
                    kit.c.text_accent
                } else {
                    kit.c.text_faint
                })
                .truncate()
                .w_full(),
        );
    }

    let thread_id = thread.id.clone();
    let mut button = el()
        .key(thread_row_key(&thread.id))
        .role("button")
        .label(accessible)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .grow(1.0)
        .min_w(0.0)
        .px(10.0)
        .py(7.0)
        .radius(kit.radius.md)
        .fill(if is_active {
            tokens.accent
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.0,
            if is_active {
                kit.c.text_accent
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .checked(is_active)
        .a11y_selected(is_active);
    if is_active {
        button = button
            .description("Selected conversation")
            .current(rune::Current::True);
    }
    let select_button = button
        .on_press(move |state: &mut AppState| {
            state.select_thread(&thread_id);
        })
        .child(content);

    let menu_thread_id = thread.id.clone();
    let actions_button = el()
        .key(thread_actions_key(&thread.id))
        .role("button")
        .label(format!("Actions for {}", thread.title))
        .description("Rename or delete this conversation")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(6.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(if is_menu_open {
            tokens.accent
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.0,
            if is_menu_open {
                kit.c.border_base
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .expanded(is_menu_open)
        .on_press(move |state: &mut AppState| {
            state.toggle_thread_menu(&menu_thread_id);
        })
        .child(
            text("⋯")
                .font(kit.ty.small_medium)
                .color(kit.c.text_muted)
                .truncate(),
        );

    let mut entry = col()
        .key(format!("thread-row-entry-{}", thread.id))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .key(format!("thread-row-line-{}", thread.id))
                .w_full()
                .min_w(0.0)
                .gap(2.0)
                .items_center()
                .child(select_button)
                .child(actions_button),
        );

    if is_menu_open {
        let rename_id = thread.id.clone();
        let rename_button = sidebar_action_button(
            SidebarAction {
                key: thread_rename_open_key(&thread.id),
                label: format!("Rename chat: {}", thread.title),
                description: "Edit this conversation's title".to_owned(),
                text_label: "Rename",
                destructive: false,
                disabled: false,
                on_press: move |state: &mut AppState| {
                    state.begin_rename_thread(&rename_id);
                },
            },
            kit,
            tokens,
        );
        let delete_id = thread.id.clone();
        let delete_button = sidebar_action_button(
            SidebarAction {
                key: thread_delete_open_key(&thread.id),
                label: format!("Delete chat: {}", thread.title),
                description: "Confirm before deleting this conversation".to_owned(),
                text_label: "Delete",
                destructive: true,
                disabled: false,
                on_press: move |state: &mut AppState| {
                    state.begin_delete_thread(&delete_id);
                },
            },
            kit,
            tokens,
        );
        entry = entry.child(
            row()
                .key(thread_menu_key(&thread.id))
                .role("group")
                .label(format!("Actions for {}", thread.title))
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .padding(4.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_base)
                .border(1.0, kit.c.border_base)
                .child(rename_button)
                .child(delete_button),
        );
    }

    if is_renaming {
        let pending = state.rename_in_flight_for(&thread.id);
        let input = TextArea::new(&state.rename_title)
            .label("Conversation title")
            .description(if pending {
                "Saving the new conversation title…"
            } else {
                "Edit the conversation title, then save or cancel."
            })
            .placeholder("Conversation title")
            .width(None)
            .rows(1)
            .plain()
            .on_edit(|state: &mut AppState| &mut state.rename_title)
            .on_submit(|state: &mut AppState, _tx: &mut Tx| {
                state.save_rename_thread();
            })
            .build(kit)
            .key(thread_rename_input_key(&thread.id));
        let save_button = sidebar_action_button(
            SidebarAction {
                key: thread_rename_save_key(&thread.id),
                label: format!("Save title for {}", thread.title),
                description: if pending {
                    "Saving the new conversation title…".to_owned()
                } else {
                    "Validate and save the new conversation title".to_owned()
                },
                text_label: "Save",
                destructive: false,
                disabled: pending,
                on_press: move |state: &mut AppState| {
                    state.save_rename_thread();
                },
            },
            kit,
            tokens,
        );
        let cancel_button = sidebar_action_button(
            SidebarAction {
                key: thread_rename_cancel_key(&thread.id),
                label: format!("Cancel rename for {}", thread.title),
                description: "Close the editor without changing the title".to_owned(),
                text_label: "Cancel",
                destructive: false,
                disabled: false,
                on_press: move |state: &mut AppState| {
                    state.cancel_rename_thread();
                },
            },
            kit,
            tokens,
        );
        let mut panel = col()
            .key(thread_rename_panel_key(&thread.id))
            .role("form")
            .label(format!("Rename conversation {}", thread.title))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .padding(6.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_base)
            .border(1.0, kit.c.border_base)
            .child(input);
        if pending {
            panel = panel.child(
                text("Renaming conversation…")
                    .key(format!("thread-rename-pending-{}", thread.id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate()
                    .w_full(),
            );
        }
        entry = entry.child(
            panel.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(save_button)
                    .child(cancel_button),
            ),
        );
    }

    if is_confirming {
        let pending = state.delete_in_flight_for(&thread.id);
        let reason = state.delete_thread_blocked_reason(&thread.id);
        let confirm_description = if pending {
            "Deleting conversation…".to_owned()
        } else if let Some(reason) = reason {
            reason.to_owned()
        } else {
            format!("Permanently delete {}", thread.title)
        };
        let confirm_id = thread.id.clone();
        let confirm_button = sidebar_action_button(
            SidebarAction {
                key: thread_delete_confirm_key(&thread.id),
                label: format!("Confirm delete {}", thread.title),
                description: confirm_description,
                text_label: "Delete",
                destructive: true,
                disabled: pending || reason.is_some(),
                on_press: move |state: &mut AppState| {
                    state.confirm_delete_thread(&confirm_id);
                },
            },
            kit,
            tokens,
        );
        let cancel_button = sidebar_action_button(
            SidebarAction {
                key: thread_delete_cancel_key(&thread.id),
                label: format!("Cancel delete {}", thread.title),
                description: "Keep this conversation and close the confirmation".to_owned(),
                text_label: "Cancel",
                destructive: false,
                disabled: pending,
                on_press: move |state: &mut AppState| {
                    state.cancel_delete_thread();
                },
            },
            kit,
            tokens,
        );
        let mut panel = col()
            .key(thread_delete_panel_key(&thread.id))
            .role("group")
            .label(format!("Delete conversation {}", thread.title))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .padding(6.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_base)
            .border(1.0, kit.c.border_base)
            .child(
                text(format!("Delete \"{}\"?", thread.title))
                    .key(format!("thread-delete-prompt-{}", thread.id))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full(),
            )
            .child(
                text("This conversation and its history will be removed.")
                    .key(format!("thread-delete-detail-{}", thread.id))
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        if let Some(reason) = reason {
            panel = panel.child(
                text(reason)
                    .key(thread_delete_reason_key(&thread.id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full(),
            );
        }
        if pending {
            panel = panel.child(
                text("Deleting conversation…")
                    .key(format!("thread-delete-pending-{}", thread.id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        }
        entry = entry.child(
            panel.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .child(confirm_button)
                    .child(cancel_button),
            ),
        );
    }

    if let Some(error) = state.thread_action_error(&thread.id) {
        entry = entry.child(
            text(error.to_owned())
                .key(thread_action_error_key(&thread.id))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }

    entry
}

fn sidebar_rail(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let selected_project = state.selected_project_id.as_deref();
    let all_threads = state.threads.as_deref().unwrap_or(&[]);
    let visible_threads = filter_threads_by_project(all_threads, selected_project);
    let groups = group_threads_by_recency(visible_threads.iter().copied(), state.local_date);

    let project_suffix = selected_project
        .map(|project_id| {
            format!(
                " in {}",
                project_name(state.projects.as_deref(), project_id)
            )
        })
        .unwrap_or_default();
    let new_chat_label = format!("New chat{project_suffix}");

    let new_chat = el()
        .key("new-chat")
        .role("button")
        .label(new_chat_label.clone())
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .w_full()
        .min_w(0.0)
        .px(12.0)
        .py(8.0)
        .radius(kit.radius.md)
        .fill(if state.selected_thread_id.is_none() {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_strong)
        .on_press(|state: &mut AppState| {
            state.start_new_chat();
        })
        .child(
            text(new_chat_label)
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        );

    let mut project_filters = col()
        .key("project-filters")
        .role("group")
        .label("Project filter")
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            text("Projects")
                .key("project-filters-heading")
                .font(kit.ty.caption())
                .color(kit.c.text_muted),
        )
        .child(project_filter_button(
            "project-filter-all".to_owned(),
            "All threads".to_owned(),
            all_threads.len(),
            selected_project.is_none(),
            kit,
            tokens,
            None,
        ));
    if let Some(projects) = state.projects.as_deref() {
        for project in projects {
            let count = all_threads
                .iter()
                .filter(|thread| thread.project_id.as_deref() == Some(project.id.as_str()))
                .count();
            let is_selected = selected_project == Some(project.id.as_str());
            project_filters = project_filters.child(project_filter_button(
                format!("project-filter-{}", project.id),
                project.name.clone(),
                count,
                is_selected,
                kit,
                tokens,
                Some(project.id.clone()),
            ));
        }
    }

    let mut list = col()
        .key("sidebar-list")
        .role("list")
        .label("Conversations")
        .w_full()
        .min_w(0.0)
        .gap(10.0);

    if groups.is_empty() {
        let (title, detail) = match selected_project {
            Some(project_id) => {
                let name = project_name(state.projects.as_deref(), project_id);
                (
                    format!("No chats in {name} yet."),
                    "Start a new chat in this project above.".to_owned(),
                )
            }
            None => (
                "No conversations yet.".to_owned(),
                "Start a new chat above.".to_owned(),
            ),
        };
        list = list.child(
            col()
                .key("sidebar-empty-state")
                .role("status")
                .w_full()
                .min_w(0.0)
                .padding(12.0)
                .gap(4.0)
                .radius(kit.radius.md)
                .border(1.0, kit.c.border_base)
                .child(
                    text(title)
                        .font(kit.ty.ui_medium)
                        .color(kit.c.text_base)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(detail)
                        .font(kit.ty.caption())
                        .color(kit.c.text_muted)
                        .truncate()
                        .w_full(),
                ),
        );
    }

    for group in groups {
        let mut section = col()
            .key(format!("sidebar-group-{}", group.key.as_str()))
            .role("group")
            .label(group.label)
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .child(
                text(format!("{} ({})", group.label, group.threads.len()))
                    .key("sidebar-group-label")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate()
                    .w_full(),
            );
        for thread in group.threads {
            section = section.child(thread_row(state, thread, kit, tokens, selected_project));
        }
        list = list.child(section);
    }

    let scroller = col()
        .key("sidebar-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(list);

    col()
        .key("sidebar-rail")
        .role("navigation")
        .label("Chat navigation")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .padding(12.0)
        .gap(10.0)
        .child(
            text("Anvil")
                .key("sidebar-brand")
                .role("heading")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base),
        )
        .child(new_chat)
        .child(project_filters)
        .child(scroller)
}

fn workspace_main(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let selected_project_name = state
        .selected_project_id
        .as_deref()
        .map(|project_id| project_name(state.projects.as_deref(), project_id))
        .unwrap_or_else(|| "All threads".to_owned());

    let mut details = col()
        .key("workspace-details")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(format!("Project filter: {selected_project_name}"))
                .key("workspace-project-filter")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );

    match state.selected_thread_id.as_deref() {
        None => {
            details = details
                .child(
                    text("New chat")
                        .key("workspace-title")
                        .role("heading")
                        .font(type_::TITLE)
                        .color(kit.c.text_base),
                )
                .child(
                    text("Local new chat · no server thread is created until the first send.")
                        .key("new-chat-status")
                        .font(kit.ty.ui)
                        .color(kit.c.text_muted)
                        .truncate()
                        .w_full(),
                )
                .child(
                    text(format!("Project scope: {selected_project_name}"))
                        .key("new-chat-project-scope")
                        .font(kit.ty.caption())
                        .color(kit.c.text_faint)
                        .truncate()
                        .w_full(),
                );
        }
        Some(thread_id) => {
            let active_snapshot = state
                .selected_snapshot
                .as_ref()
                .filter(|snapshot| snapshot.thread.id == thread_id);
            match active_snapshot {
                Some(snapshot) => {
                    details = details
                        .child(
                            text(snapshot.thread.title.clone())
                                .key("snapshot-title")
                                .role("heading")
                                .font(type_::TITLE)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(format!(
                                "Thread: {} · {} {} · {} active path {}",
                                snapshot.thread.id,
                                snapshot.turns.len(),
                                if snapshot.turns.len() == 1 {
                                    "turn"
                                } else {
                                    "turns"
                                },
                                snapshot.active_path_turn_ids.len(),
                                if snapshot.active_path_turn_ids.len() == 1 {
                                    "turn"
                                } else {
                                    "turns"
                                }
                            ))
                            .key("snapshot-summary")
                            .font(kit.ty.caption())
                            .color(kit.c.text_muted)
                            .truncate()
                            .w_full(),
                        );
                    for turn in &snapshot.turns {
                        let mut turn_col = col()
                            .key(format!("snapshot-turn-{}", turn.id))
                            .role("article")
                            .label(format!("Turn {}", turn.id))
                            .w_full()
                            .min_w(0.0)
                            .padding(12.0)
                            .gap(6.0)
                            .radius(kit.radius.md)
                            .fill(tokens.surface_sunken)
                            .border(1.0, kit.c.border_base)
                            .child(
                                text(format!("You: {}", turn.user_text))
                                    .key("snapshot-user-text")
                                    .font(kit.ty.ui)
                                    .color(kit.c.text_base)
                                    .truncate()
                                    .w_full(),
                            );
                        for item in &turn.items {
                            if item.kind == TurnItemKind::UserMessage {
                                continue;
                            }
                            turn_col = turn_col.child(
                                text(item.content.text.clone())
                                    .key(format!("snapshot-item-{}", item.id))
                                    .font(kit.ty.ui)
                                    .color(kit.c.text_muted)
                                    .truncate()
                                    .w_full(),
                            );
                        }
                        details = details.child(turn_col);
                    }
                }
                None => {
                    let (status_text, status_color) = match &state.snapshot_status {
                        LoadState::Loading => (
                            format!("Loading conversation {thread_id}…"),
                            kit.c.text_muted,
                        ),
                        LoadState::Failed(error) => (
                            format!(
                                "Unable to load conversation {thread_id}: {}",
                                truncated(&error.message, 96)
                            ),
                            kit.c.danger.fg,
                        ),
                        LoadState::Idle | LoadState::Ready => (
                            format!("Conversation {thread_id} is not loaded."),
                            kit.c.text_muted,
                        ),
                    };
                    details = details
                        .child(
                            text(format!("Conversation {thread_id}"))
                                .key("workspace-title")
                                .role("heading")
                                .font(type_::TITLE)
                                .color(kit.c.text_base),
                        )
                        .child(
                            text(status_text)
                                .key("snapshot-status")
                                .role("status")
                                .font(kit.ty.ui)
                                .color(status_color)
                                .truncate()
                                .w_full(),
                        );
                }
            }
        }
    }

    let scroller = col()
        .key("workspace-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .padding(24.0)
        .items_center()
        .child(details);

    col()
        .key("workspace-main")
        .role("region")
        .label("Conversation workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .fill(kit.c.bg_base)
        .child(scroller)
}

/// Closes the transient rename editor, delete confirmation or row menu on Escape.
pub fn handle_sidebar_escape(state: &mut AppState, ev: &rune::KeyEvent, _tx: &mut Tx) -> bool {
    if ev.key != rune::Key::Escape {
        return false;
    }
    let mut handled = false;
    if state.thread_menu_open.is_some() {
        state.thread_menu_open = None;
        handled = true;
    }
    if state.delete_confirmation_thread_id.is_some() {
        handled |= state.cancel_delete_thread();
    }
    if state.renaming_thread_id.is_some() {
        handled |= state.cancel_rename_thread();
    }
    handled
}

/// Workspace shell with collapsible rail, project filter, recency groups, selection and snapshot.
pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let main = workspace_main(state, &kit, &tokens);
    view_with_main(state, cx, main)
}

/// Workspace shell wrapping a caller-supplied main pane inside the collapsible `SplitView`.
pub fn view_with_main(state: &AppState, _cx: &mut Cx<AppState>, main: El) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let rail = if state.sidebar_pane.is_open() {
        sidebar_rail(state, &kit, &tokens)
    } else {
        col().key("sidebar-rail-closed").w_full().h_full()
    };

    SplitView::new(main)
        .key("workspace-shell")
        .sidebar(
            &state.sidebar_pane,
            |state: &mut AppState| &mut state.sidebar_pane,
            rail,
        )
        .main_min_width(SIDEBAR_MAIN_MIN_WIDTH)
        .frame_inset(0.0)
        .flat_main(true)
        .sidebar_toggle(
            SidebarToggle::new()
                .labels("Show sidebar", "Hide sidebar")
                .in_header(),
        )
        .build(&kit)
}
