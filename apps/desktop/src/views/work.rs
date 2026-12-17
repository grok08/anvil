//! Compact expandable work summary for one saved or live turn.
//!
//! Work is rendered separately from the answer bubble and only from data actually received:
//! persisted/saved `TurnRecord` fields (route effort/skills, reasoning summaries by index, work
//! items and errors) and live-only fields (stage/detail, tool output, attempts). Agent messages
//! and user prompts are never copied into this section.
//!
//! Live expansion/toggle state lives on `LiveTurn` (`WorkPanelState`) and saved-turn overrides
//! live in a scoped keyed map in this view module. Both are keyed by server/thread/turn through
//! the shared Markdown scope so unrelated updates keep the user's toggle stable.

use std::cell::RefCell;
use std::collections::BTreeMap;

use anvil_client::protocol::api::{TurnItemRecord, TurnRecord, TurnStatus};
use anvil_client::protocol::events::{
    AttemptOutcome, AttemptRecord, AttemptSubsystem, TurnItemKind, TurnStage,
};
use anvil_client::protocol::route::{EffortTier, RouteDecision};
use rune::{Color, El, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::AppState;
use crate::theme::AnvilTokens;
use crate::turn::LiveTurn;

thread_local! {
    static SAVED_WORK_PANELS: RefCell<BTreeMap<String, bool>> = const { RefCell::new(BTreeMap::new()) };
}

/// Clears saved-turn expansion overrides (used by tests that reuse fixed scene IDs).
pub fn reset_saved_work_panels() {
    SAVED_WORK_PANELS.with(|panels| panels.borrow_mut().clear());
}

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

/// Server/thread/turn scoped prefix for this turn's work keys.
pub fn scoped_work_prefix(thread_id: &str, turn_id: &str) -> String {
    format!(
        "work-{}",
        crate::views::markdown::item_key_for(thread_id, turn_id, "panel")
    )
}

/// Stable wrapper key for one turn's work section.
pub fn section_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-section", scoped_work_prefix(thread_id, turn_id))
}

/// Stable toggle key for one turn's compact expandable work header.
pub fn toggle_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-toggle", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for the expanded work details body.
pub fn body_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-body", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for the visible work status word (Running/Completed/Failed/Interrupted).
pub fn status_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-status", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for the compact header label.
pub fn label_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-label", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for the active stage detail line.
pub fn detail_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-detail", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for the cloud route effort badge.
pub fn effort_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-effort", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for the route candidate skill names badge.
pub fn skill_key(thread_id: &str, turn_id: &str) -> String {
    format!("{}-skill", scoped_work_prefix(thread_id, turn_id))
}

/// Stable key for one reasoning summary block keyed by wire item ID and summary index.
pub fn summary_key(
    thread_id: &str,
    turn_id: &str,
    item_id: &str,
    summary_index: Option<u32>,
    ordinal: usize,
) -> String {
    let index = summary_index
        .map(|index| index.to_string())
        .unwrap_or_else(|| format!("none-{ordinal}"));
    format!(
        "{}-summary-{}-{}",
        scoped_work_prefix(thread_id, turn_id),
        sanitize_key(item_id),
        index
    )
}

/// Stable key for one tool-output block.
pub fn tool_key(thread_id: &str, turn_id: &str, item_id: &str) -> String {
    format!(
        "{}-tool-{}",
        scoped_work_prefix(thread_id, turn_id),
        sanitize_key(item_id)
    )
}

/// Stable key for one non-answer work item text block.
pub fn work_item_key(thread_id: &str, turn_id: &str, item_id: &str) -> String {
    format!(
        "{}-item-{}-text",
        scoped_work_prefix(thread_id, turn_id),
        sanitize_key(item_id)
    )
}

/// Stable key for one recorded attempt row.
pub fn attempt_key(
    thread_id: &str,
    turn_id: &str,
    index: usize,
    attempt: &AttemptRecord,
) -> String {
    format!(
        "{}-attempt-{index}-{}-{}",
        scoped_work_prefix(thread_id, turn_id),
        subsystem_label(attempt.subsystem),
        sanitize_key(&attempt.target)
    )
}

/// Stable key for one collapsed failure/error preservation line.
pub fn collapsed_failure_key(thread_id: &str, turn_id: &str, suffix: &str) -> String {
    format!(
        "{}-collapsed-{}",
        scoped_work_prefix(thread_id, turn_id),
        sanitize_key(suffix)
    )
}

/// Whether an item kind belongs in the work section rather than the answer bubble.
pub fn is_work_kind(kind: TurnItemKind) -> bool {
    matches!(
        kind,
        TurnItemKind::ReasoningSummary
            | TurnItemKind::WebSearch
            | TurnItemKind::ToolCall
            | TurnItemKind::CodeExecution
            | TurnItemKind::Plan
            | TurnItemKind::Error
    )
}

fn saved_panel_open(key: &str, default_open: bool) -> bool {
    SAVED_WORK_PANELS.with(|panels| panels.borrow().get(key).copied().unwrap_or(default_open))
}

fn toggle_saved_panel(key: &str, default_open: bool) -> bool {
    let current = saved_panel_open(key, default_open);
    let next = !current;
    SAVED_WORK_PANELS.with(|panels| {
        panels.borrow_mut().insert(key.to_owned(), next);
    });
    next
}

fn stage_label(stage: TurnStage) -> &'static str {
    match stage {
        TurnStage::Routing => "Routing query",
        TurnStage::CuratingMemory => "Curating context",
        TurnStage::Searching => "Searching sources",
        TurnStage::ReadingSources => "Reading sources",
        TurnStage::RunningCode => "Running code",
        TurnStage::Drafting => "Thinking",
        TurnStage::Verifying => "Verifying answer",
    }
}

fn effort_label(effort: EffortTier) -> &'static str {
    match effort {
        EffortTier::Instant => "instant",
        EffortTier::Grounded => "grounded",
        EffortTier::Deep => "deep",
    }
}

fn subsystem_label(subsystem: AttemptSubsystem) -> &'static str {
    match subsystem {
        AttemptSubsystem::Search => "search",
        AttemptSubsystem::Fetch => "fetch",
        AttemptSubsystem::Sandbox => "sandbox",
        AttemptSubsystem::Skill => "skill",
        AttemptSubsystem::Model => "model",
        AttemptSubsystem::Memory => "memory",
        AttemptSubsystem::Mcp => "mcp",
    }
}

fn outcome_label(outcome: AttemptOutcome) -> &'static str {
    match outcome {
        AttemptOutcome::Succeeded => "Succeeded",
        AttemptOutcome::Skipped => "Skipped",
        AttemptOutcome::Failed => "Failed",
    }
}

fn outcome_color(outcome: AttemptOutcome, kit: &Kit, tokens: &AnvilTokens) -> Color {
    match outcome {
        AttemptOutcome::Succeeded => tokens.emerald,
        AttemptOutcome::Skipped => kit.c.warning.fg,
        AttemptOutcome::Failed => kit.c.danger.fg,
    }
}

fn kind_label(kind: Option<TurnItemKind>) -> &'static str {
    match kind {
        Some(TurnItemKind::ReasoningSummary) => "Reasoning summary",
        Some(TurnItemKind::WebSearch) => "Web search",
        Some(TurnItemKind::ToolCall) => "Tool call",
        Some(TurnItemKind::CodeExecution) => "Code execution",
        Some(TurnItemKind::Plan) => "Plan",
        Some(TurnItemKind::Error) => "Error",
        Some(TurnItemKind::Artifact) => "Artifact",
        Some(TurnItemKind::AgentMessage) => "Answer",
        Some(TurnItemKind::UserMessage) => "Prompt",
        None => "Tool output",
    }
}

fn tool_entry_label(kind: Option<TurnItemKind>) -> &'static str {
    match kind {
        Some(TurnItemKind::ToolCall) => "Tool output",
        Some(TurnItemKind::CodeExecution) => "Code execution output",
        Some(TurnItemKind::WebSearch) => "Web search output",
        Some(TurnItemKind::Error) => "Error output",
        Some(TurnItemKind::Plan) => "Plan output",
        _ => "Tool output",
    }
}

/// Saved turns render persisted work summaries expanded by default so reloaded/persisted items
/// stay visible (preserving Phase 03 transcript behavior); the user can collapse them and that
/// scoped toggle stays stable. Live turns start expanded while active and auto-collapse once on
/// terminal completion.
fn default_saved_open(_status: TurnStatus) -> bool {
    true
}

#[derive(Clone)]
struct SummaryEntry {
    item_id: String,
    index: Option<u32>,
    ordinal: usize,
    text: String,
}

#[derive(Clone)]
struct TextEntry {
    /// Key suffix after the scoped prefix, already sanitized and stable.
    key_suffix: String,
    label: &'static str,
    text: String,
    is_error: bool,
    mono: bool,
}

struct WorkData {
    thread_id: String,
    turn_id: String,
    live: bool,
    stage: Option<TurnStage>,
    stage_detail: Option<String>,
    route: Option<RouteDecision>,
    status: TurnStatus,
    terminal: bool,
    default_open: bool,
    open: bool,
    summaries: Vec<SummaryEntry>,
    entries: Vec<TextEntry>,
    attempts: Vec<AttemptRecord>,
}

impl WorkData {
    fn has_details(&self) -> bool {
        !self.summaries.is_empty() || !self.entries.is_empty() || !self.attempts.is_empty()
    }

    fn active(&self) -> bool {
        !self.terminal && self.status == TurnStatus::Running
    }
}

fn summary_sort_key(entry: &SummaryEntry) -> (u32, usize, &str, usize) {
    match entry.index {
        Some(index) => (index, entry.ordinal, entry.item_id.as_str(), entry.ordinal),
        None => (
            u32::MAX,
            entry.ordinal,
            entry.item_id.as_str(),
            entry.ordinal,
        ),
    }
}

fn live_work_data(live: &LiveTurn) -> WorkData {
    let terminal = live.work_panel_terminal();
    let open = live.work_panel.is_open(terminal);
    let mut summaries = Vec::new();
    let mut entries = Vec::new();

    for (order, item) in live.items.iter().enumerate() {
        if matches!(
            item.kind,
            Some(TurnItemKind::AgentMessage) | Some(TurnItemKind::UserMessage)
        ) {
            continue;
        }
        if item.kind == Some(TurnItemKind::Artifact) {
            continue;
        }
        for (index, summary) in &item.summaries {
            if summary.is_empty() {
                continue;
            }
            summaries.push(SummaryEntry {
                item_id: item.id.clone(),
                index: Some(*index),
                ordinal: order,
                text: summary.clone(),
            });
        }
        if !item.tool_output.is_empty() {
            entries.push(TextEntry {
                key_suffix: format!("tool-{}", sanitize_key(&item.id)),
                label: tool_entry_label(item.kind),
                text: item.tool_output.clone(),
                is_error: item.kind == Some(TurnItemKind::Error),
                mono: true,
            });
        }
        if !item.text.is_empty()
            && item
                .kind
                .is_some_and(|kind| is_work_kind(kind) && kind != TurnItemKind::ReasoningSummary)
        {
            entries.push(TextEntry {
                key_suffix: format!("item-{}-text", sanitize_key(&item.id)),
                label: kind_label(item.kind),
                text: item.text.clone(),
                is_error: item.kind == Some(TurnItemKind::Error),
                mono: matches!(
                    item.kind,
                    Some(TurnItemKind::WebSearch)
                        | Some(TurnItemKind::ToolCall)
                        | Some(TurnItemKind::CodeExecution)
                ),
            });
        }
    }
    summaries.sort_by(|left, right| summary_sort_key(left).cmp(&summary_sort_key(right)));

    WorkData {
        thread_id: live.thread_id.clone(),
        turn_id: live.turn_id.clone(),
        live: true,
        stage: live.stage,
        stage_detail: live
            .stage_detail
            .clone()
            .filter(|detail| !detail.is_empty()),
        route: live.route.clone(),
        status: live.status,
        terminal,
        default_open: !terminal,
        open,
        summaries,
        entries,
        attempts: live.attempts.clone(),
    }
}

fn saved_work_data(turn: &TurnRecord) -> WorkData {
    let mut items: Vec<&TurnItemRecord> = turn.items.iter().collect();
    items.sort_by_key(|item| item.seq);
    let mut summaries = Vec::new();
    let mut entries = Vec::new();

    for (order, item) in items.into_iter().enumerate() {
        if !is_work_kind(item.kind) {
            continue;
        }
        if item.kind == TurnItemKind::ReasoningSummary {
            if !item.content.text.is_empty() {
                summaries.push(SummaryEntry {
                    item_id: item.id.clone(),
                    index: item.content.summary_index,
                    ordinal: order,
                    text: item.content.text.clone(),
                });
            }
            continue;
        }
        if !item.content.text.is_empty() {
            entries.push(TextEntry {
                key_suffix: format!("item-{}-text", sanitize_key(&item.id)),
                label: kind_label(Some(item.kind)),
                text: item.content.text.clone(),
                is_error: item.kind == TurnItemKind::Error,
                mono: matches!(
                    item.kind,
                    TurnItemKind::WebSearch | TurnItemKind::ToolCall | TurnItemKind::CodeExecution
                ),
            });
        }
    }
    summaries.sort_by(|left, right| summary_sort_key(left).cmp(&summary_sort_key(right)));

    let default_open = default_saved_open(turn.status);
    let section = section_key(&turn.thread_id, &turn.id);
    let open = saved_panel_open(&section, default_open);
    let terminal = turn.status != TurnStatus::Running;

    WorkData {
        thread_id: turn.thread_id.clone(),
        turn_id: turn.id.clone(),
        live: false,
        stage: None,
        stage_detail: None,
        route: turn.route.clone(),
        status: turn.status,
        terminal,
        default_open,
        open,
        summaries,
        entries,
        attempts: Vec::new(),
    }
}

fn status_word(status: TurnStatus) -> &'static str {
    match status {
        TurnStatus::Running => "Running",
        TurnStatus::Completed => "Completed",
        TurnStatus::Failed => "Failed",
        TurnStatus::Interrupted => "Interrupted",
    }
}

fn status_color(status: TurnStatus, kit: &Kit, tokens: &AnvilTokens) -> Color {
    match status {
        TurnStatus::Running => tokens.brand,
        TurnStatus::Completed => kit.c.success.fg,
        TurnStatus::Failed => kit.c.danger.fg,
        TurnStatus::Interrupted => kit.c.warning.fg,
    }
}

fn header_label(data: &WorkData) -> String {
    if data.active() {
        if let Some(stage) = data.stage {
            return format!("{}…", stage_label(stage));
        }
        if !data.summaries.is_empty() {
            return "Thinking…".to_owned();
        }
        return "Working…".to_owned();
    }
    if data.summaries.is_empty() {
        "Work details".to_owned()
    } else {
        "Thought process".to_owned()
    }
}

fn render_summary(body: El, data: &WorkData, entry: &SummaryEntry, kit: &Kit) -> El {
    let key = summary_key(
        &data.thread_id,
        &data.turn_id,
        &entry.item_id,
        entry.index,
        entry.ordinal,
    );
    let label = match entry.index {
        Some(index) => format!("Summary {index}"),
        None => format!("Summary {}", entry.ordinal + 1),
    };
    body.child(
        col()
            .key(key.clone())
            .w_full()
            .min_w(0.0)
            .gap(0.0)
            .child(
                text(label)
                    .key(format!("{key}-label"))
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate(),
            )
            .child(
                text(entry.text.clone())
                    .key(format!("{key}-text"))
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full()
                    .min_w(0.0)
                    .selectable(true),
            ),
    )
}

fn render_entry(
    body: El,
    data: &WorkData,
    entry: &TextEntry,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let key = format!(
        "{}-{}",
        scoped_work_prefix(&data.thread_id, &data.turn_id),
        entry.key_suffix
    );
    let label_color = if entry.is_error {
        kit.c.danger.fg
    } else {
        kit.c.text_muted
    };
    let text_color = if entry.is_error {
        kit.c.danger.fg
    } else {
        kit.c.text_base
    };
    let font = if entry.mono { kit.ty.mono } else { kit.ty.ui };
    let text_el = text(entry.text.clone())
        .key(format!("{key}-text"))
        .font(font)
        .color(text_color)
        .wrap()
        .w_full()
        .min_w(0.0)
        .selectable(true);
    let label_el = text(entry.label)
        .key(format!("{key}-label"))
        .font(kit.ty.caption())
        .color(label_color)
        .truncate();
    let block = if entry.mono || entry.is_error {
        col()
            .key(key.clone())
            .w_full()
            .min_w(0.0)
            .gap(0.0)
            .padding(4.0)
            .radius(kit.radius.md)
            .fill(tokens.surface_sunken)
            .border(
                1.0,
                if entry.is_error {
                    kit.c.danger.fg
                } else {
                    kit.c.border_base
                },
            )
            .child(label_el)
            .child(text_el)
    } else {
        col()
            .key(key.clone())
            .w_full()
            .min_w(0.0)
            .gap(2.0)
            .child(label_el)
            .child(text_el)
    };
    body.child(block)
}

fn render_attempt(
    body: El,
    data: &WorkData,
    index: usize,
    attempt: &AttemptRecord,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let key = attempt_key(&data.thread_id, &data.turn_id, index, attempt);
    let outcome = outcome_label(attempt.outcome);
    let reason_text = attempt
        .reason
        .as_deref()
        .map(|reason| format!("; reason: {reason}"))
        .unwrap_or_default();
    let description = format!(
        "Attempt {} {outcome} ({} {}): {} ms{reason_text}",
        index + 1,
        subsystem_label(attempt.subsystem),
        attempt.target,
        format_duration(attempt.duration_ms)
    );
    let color = outcome_color(attempt.outcome, kit, tokens);
    let mut row_el = row()
        .key(format!("{key}-header"))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(
            text(outcome)
                .key(format!("{key}-outcome"))
                .font(kit.ty.small_medium)
                .color(color)
                .truncate(),
        )
        .child(
            text(format!(
                "{} {}",
                subsystem_label(attempt.subsystem),
                attempt.target
            ))
            .key(format!("{key}-target"))
            .font(kit.ty.mono)
            .color(kit.c.text_base)
            .wrap()
            .grow(1.0)
            .min_w(0.0),
        );
    if let Some(reason) = &attempt.reason {
        row_el = row_el.child(
            text(format!(
                "{}: {reason}",
                if attempt.outcome == AttemptOutcome::Failed {
                    "Failure"
                } else {
                    "Reason"
                }
            ))
            .key(format!("{key}-reason"))
            .font(kit.ty.caption())
            .color(if attempt.outcome == AttemptOutcome::Failed {
                kit.c.danger.fg
            } else {
                kit.c.text_muted
            })
            .wrap()
            .grow(1.5)
            .min_w(0.0),
        );
    }
    row_el = row_el.child(
        text(format!("{} ms", format_duration(attempt.duration_ms)))
            .key(format!("{key}-duration"))
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .truncate(),
    );
    let row_col = col()
        .key(key.clone())
        .role("status")
        .label(format!(
            "Attempt {}: {} {} {}",
            index + 1,
            subsystem_label(attempt.subsystem),
            attempt.target,
            outcome
        ))
        .description(description)
        .w_full()
        .min_w(0.0)
        .padding(3.0)
        .radius(kit.radius.sm)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(row_el);
    body.child(row_col)
}

fn format_duration(duration_ms: f64) -> String {
    if (duration_ms.fract()).abs() < 1e-6 {
        format!("{duration_ms:.0}")
    } else {
        format!("{duration_ms:.1}")
    }
}

fn render_collapsed_failures(mut wrapper: El, data: &WorkData, kit: &Kit) -> El {
    for (index, attempt) in data.attempts.iter().enumerate() {
        if attempt.outcome != AttemptOutcome::Failed {
            continue;
        }
        let suffix = format!("attempt-{index}");
        let detail = match &attempt.reason {
            Some(reason) => format!(
                "Attempt failed: {} {} — {reason}",
                subsystem_label(attempt.subsystem),
                attempt.target
            ),
            None => format!(
                "Attempt failed: {} {}",
                subsystem_label(attempt.subsystem),
                attempt.target
            ),
        };
        wrapper = wrapper.child(
            text(detail)
                .key(collapsed_failure_key(
                    &data.thread_id,
                    &data.turn_id,
                    &suffix,
                ))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    for entry in &data.entries {
        if !entry.is_error {
            continue;
        }
        let suffix = entry.key_suffix.as_str();
        wrapper = wrapper.child(
            text(format!("{}: {}", entry.label, entry.text))
                .key(collapsed_failure_key(
                    &data.thread_id,
                    &data.turn_id,
                    suffix,
                ))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    wrapper
}

fn render_work(data: WorkData, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    if !data.active() && !data.has_details() {
        return None;
    }

    let prefix = scoped_work_prefix(&data.thread_id, &data.turn_id);
    let section = section_key(&data.thread_id, &data.turn_id);
    let toggle = toggle_key(&data.thread_id, &data.turn_id);
    let body_key_value = body_key(&data.thread_id, &data.turn_id);
    let status = status_word(data.status);
    let status_color = status_color(data.status, kit, tokens);
    let label = header_label(&data);
    let label_color = kit.c.text_base;
    let effort = data.route.as_ref().map(|route| effort_label(route.effort));
    let skills: Vec<String> = data
        .route
        .as_ref()
        .map(|route| route.candidate_skill_names.clone())
        .unwrap_or_default();

    let secondary = if data.active() {
        data.stage_detail.clone()
    } else {
        match (data.stage, data.stage_detail.as_deref()) {
            (Some(stage), Some(detail)) => {
                Some(format!("Last stage: {} · {detail}", stage_label(stage)))
            }
            (Some(stage), None) => Some(format!("Last stage: {}", stage_label(stage))),
            (None, Some(detail)) => Some(detail.to_owned()),
            (None, None) => None,
        }
    };

    let mut accessible = if data.active() {
        format!("Work in progress: {label}")
    } else {
        format!("{label} ({status})")
    };
    if let Some(detail) = secondary.as_deref() {
        accessible.push_str(&format!(" — {detail}"));
    }
    if let Some(effort) = effort {
        accessible.push_str(&format!(" · effort {effort}"));
    }
    if !skills.is_empty() {
        accessible.push_str(&format!(" · skills {}", skills.join(", ")));
    }
    let description = format!(
        "Work details {}; {status}",
        if data.open { "expanded" } else { "collapsed" }
    );

    let mut title_row = row()
        .key(format!("{prefix}-header-row"))
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(
            text(if data.open { "▾" } else { "▸" })
                .key(format!("{prefix}-arrow"))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
        )
        .child(
            el().key(format!("{prefix}-indicator"))
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(if data.active() {
                    tokens.brand
                } else {
                    status_color
                }),
        )
        .child(
            text(label.clone())
                .key(label_key(&data.thread_id, &data.turn_id))
                .font(kit.ty.small_medium)
                .color(label_color)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            text(status)
                .key(status_key(&data.thread_id, &data.turn_id))
                .role("status")
                .description(format!("Work status: {status}"))
                .font(kit.ty.caption())
                .color(status_color)
                .truncate(),
        );
    if let Some(effort) = effort {
        title_row = title_row.child(
            text(effort.to_owned())
                .key(effort_key(&data.thread_id, &data.turn_id))
                .description(format!("Route effort: {effort}"))
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .truncate(),
        );
    }
    if !skills.is_empty() {
        title_row = title_row.child(
            text(skills.join(", "))
                .key(skill_key(&data.thread_id, &data.turn_id))
                .description(format!("Candidate skills: {}", skills.join(", ")))
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .truncate(),
        );
    }

    let mut header_content = col()
        .key(format!("{prefix}-header-content"))
        .w_full()
        .min_w(0.0)
        .gap(0.0)
        .child(title_row);
    if let Some(detail) = secondary {
        header_content = header_content.child(
            text(detail)
                .key(detail_key(&data.thread_id, &data.turn_id))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }

    let is_live = data.live;
    let thread = data.thread_id.clone();
    let turn = data.turn_id.clone();
    let saved_section = section.clone();
    let saved_default_open = data.default_open;
    let toggle_el = el()
        .key(toggle.clone())
        .role("button")
        .label(accessible)
        .description(description)
        .expanded(data.open)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .w_full()
        .min_w(0.0)
        .padding(4.0)
        .radius(kit.radius.md)
        .fill(if data.open {
            tokens.surface_sunken
        } else {
            kit.c.bg_base
        })
        .border(1.0, kit.c.border_base)
        .child(header_content)
        .on_press(move |state: &mut AppState, _tx: &mut Tx| {
            if is_live {
                if state.turn_state.toggle_work_panel(&thread, &turn) {
                    return;
                }
                if let Some(archived) = state.unreconciled_terminal_turns.get_mut(&thread)
                    && let Some(live) = archived
                        .iter_mut()
                        .find(|candidate| candidate.turn_id == turn)
                {
                    live.toggle_work_panel();
                }
            } else {
                toggle_saved_panel(&saved_section, saved_default_open);
            }
        });

    let mut wrapper = col()
        .key(section)
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(toggle_el);

    if data.open {
        let mut body = col()
            .key(body_key_value)
            .w_full()
            .min_w(0.0)
            .gap(3.0)
            .padding(6.0)
            .radius(kit.radius.md)
            .fill(tokens.surface_sunken)
            .border(1.0, kit.c.border_base);
        for entry in &data.summaries {
            body = render_summary(body, &data, entry, kit);
        }
        for entry in &data.entries {
            body = render_entry(body, &data, entry, kit, tokens);
        }
        if !data.attempts.is_empty() {
            body = body.child(
                text("Attempts")
                    .key(format!("{prefix}-attempts-label"))
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate(),
            );
            for (index, attempt) in data.attempts.iter().enumerate() {
                body = render_attempt(body, &data, index, attempt, kit, tokens);
            }
        }
        wrapper = wrapper.child(body);
    } else {
        wrapper = render_collapsed_failures(wrapper, &data, kit);
    }

    Some(wrapper)
}

/// Renders the work section for one live (or archived terminal) turn, if it has work to show.
pub fn live_view(live: &LiveTurn, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    let data = live_work_data(live);
    render_work(data, kit, tokens)
}

/// Renders the work section for one saved turn, using only persisted fields.
pub fn saved_view(turn: &TurnRecord, kit: &Kit, tokens: &AnvilTokens) -> Option<El> {
    let data = saved_work_data(turn);
    render_work(data, kit, tokens)
}
