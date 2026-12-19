//! Selected conversation timeline: ordered active path, loading/error/empty states, independent
//! per-scope scroll positions, follow-at-bottom and anchored composer.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anvil_client::protocol::api::{ThreadSnapshot, TurnRecord, TurnStatus};
use anvil_client::protocol::events::{TokenUsage, TurnError, TurnItemKind};
use rune::tok::type_;
use rune::{Cx, El, GrowthSpec, ScrollPos, ScrollSpec, Tx, VirtualFill, col, el, memo, row, text};
use rune_kit::Kit;

use crate::app::{AppState, CONTENT_MAX_WIDTH, LoadState};
use crate::theme::{AnvilKit, AnvilTokens};
use crate::turn::{LiveTurn, PendingTurn};
use crate::views::{answer, composer};

/// Estimated saved-turn height used only for unmounted virtual rows until measured.
const ESTIMATED_SAVED_TURN_HEIGHT: f32 = 160.0;

static SAVED_TRANSCRIPT_BUILDS: AtomicU64 = AtomicU64::new(0);
static SAVED_ROW_BUILDS: AtomicU64 = AtomicU64::new(0);

/// Number of times the cached saved transcript subtree was actually rebuilt since the last reset.
pub fn saved_transcript_build_count() -> u64 {
    SAVED_TRANSCRIPT_BUILDS.load(Ordering::Relaxed)
}

/// Number of mounted saved turn views built since the last reset.
pub fn saved_row_build_count() -> u64 {
    SAVED_ROW_BUILDS.load(Ordering::Relaxed)
}

/// Resets saved transcript/row build diagnostics (used by the performance acceptance target).
pub fn reset_saved_build_counts() {
    SAVED_TRANSCRIPT_BUILDS.store(0, Ordering::Relaxed);
    SAVED_ROW_BUILDS.store(0, Ordering::Relaxed);
}

/// Result of resolving `active_path_turn_ids` against the snapshot's turn map.
#[derive(Debug)]
pub struct ActivePathResolution<'a> {
    pub turns: Vec<&'a TurnRecord>,
    pub missing_ids: Vec<String>,
}

/// Resolves the ordered active path strictly in `active_path_turn_ids` order, skipping turns
/// that are not on the path and reporting IDs that have no matching turn record.
pub fn resolve_active_path(snapshot: &ThreadSnapshot) -> ActivePathResolution<'_> {
    let (indices, missing_ids) = resolve_active_path_indices(snapshot);
    let turns = indices
        .into_iter()
        .map(|index| &snapshot.turns[index])
        .collect();
    ActivePathResolution { turns, missing_ids }
}

fn sanitize_scope(scope: &str) -> String {
    let mut safe = String::with_capacity(scope.len());
    for ch in scope.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    safe.trim_matches('-').to_owned()
}

/// Stable element key for the read-only reconciliation retry action.
pub const RECONCILE_RETRY_KEY: &str = "timeline-reconcile-retry";
/// Stable element key for the active conversation/scope transcript scroll viewport.
pub fn scroll_key_for_scope(scope: &str) -> String {
    let safe = sanitize_scope(scope);
    if safe.is_empty() {
        "timeline-scroll-default".to_owned()
    } else {
        format!("timeline-scroll-{safe}")
    }
}

fn empty_conversation(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    detail_override: Option<&str>,
) -> El {
    let detail = match detail_override {
        Some(detail) => detail.to_owned(),
        None => "Local new chat · no server thread is created until the first send.".to_owned(),
    };
    let project_name = state
        .selected_project_id
        .as_deref()
        .map(|project_id| {
            state
                .projects
                .as_deref()
                .and_then(|projects| projects.iter().find(|project| project.id == project_id))
                .map(|project| project.name.clone())
                .unwrap_or_else(|| project_id.to_owned())
        })
        .unwrap_or_else(|| "All threads".to_owned());

    let mut starters = col()
        .key("timeline-starters")
        .role("group")
        .label("Starter prompts")
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!(
                "Project scope: {project_name} · {}",
                if state.selected_thread_id.is_none() {
                    "local draft"
                } else {
                    "active conversation"
                }
            ))
            .key("timeline-empty-project-scope")
            .font(kit.ty.caption())
            .color(tokens.muted_foreground)
            .truncate()
            .w_full(),
        )
        .child(
            text("Start with an example")
                .key("timeline-starters-heading")
                .font(kit.ty.caption())
                .color(kit.c.text_muted),
        );
    for (index, starter) in composer::STARTER_PROMPTS.iter().enumerate() {
        starters = starters.child(composer::starter_card(index, starter, kit, tokens));
    }

    let show_local_new_chat = state.selected_thread_id.is_none();
    let mut body = col()
        .key("timeline-empty")
        .role("region")
        .label("Empty conversation")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(10.0)
        .child(
            text("What are you working on?")
                .key("timeline-empty-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text("Explore a question, compare ideas, or bring a draft.")
                .key("timeline-empty-subtitle")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        );
    if show_local_new_chat {
        body = body.child(
            text(detail)
                .key("new-chat-status")
                .font(kit.ty.caption())
                .color(kit.c.text_faint)
                .wrap()
                .w_full(),
        );
    } else if let Some(detail) = detail_override {
        body = body.child(
            text(detail)
                .key("timeline-empty-detail")
                .font(kit.ty.caption())
                .color(kit.c.text_faint)
                .wrap()
                .w_full(),
        );
    }
    body.child(starters)
}

fn loading_view(thread_id: &str, scope: &str, kit: &Kit) -> El {
    col()
        .key(format!("timeline-loading-{scope}"))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!("Loading conversation {thread_id}…"))
                .key("snapshot-status")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn error_view(thread_id: &str, scope: &str, error: &str, kit: &Kit) -> El {
    col()
        .key(format!("timeline-error-{scope}"))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!("Conversation {thread_id}"))
                .key("workspace-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!("Unable to load conversation {thread_id}: {error}"))
                .key("snapshot-error")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        )
}

fn not_loaded_view(thread_id: &str, scope: &str, kit: &Kit) -> El {
    col()
        .key(format!("timeline-not-loaded-{scope}"))
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(8.0)
        .child(
            text(format!("Conversation {thread_id}"))
                .key("workspace-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        )
        .child(
            text(format!("Conversation {thread_id} is not loaded."))
                .key("snapshot-status")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full(),
        )
}

fn hash_status(status: TurnStatus, state: &mut impl Hasher) {
    let tag: u8 = match status {
        TurnStatus::Running => 0,
        TurnStatus::Completed => 1,
        TurnStatus::Interrupted => 2,
        TurnStatus::Failed => 3,
    };
    tag.hash(state);
}

fn hash_usage(usage: Option<&TokenUsage>, state: &mut impl Hasher) {
    match usage {
        None => 0u8.hash(state),
        Some(usage) => {
            1u8.hash(state);
            usage.input_tokens.hash(state);
            usage.output_tokens.hash(state);
            usage.reasoning_tokens.hash(state);
            usage.cached_input_tokens.hash(state);
            usage.total_tokens.hash(state);
            usage.cost_usd.map(f64::to_bits).hash(state);
        }
    }
}

fn hash_error(error: Option<&TurnError>, state: &mut impl Hasher) {
    match error {
        None => 0u8.hash(state),
        Some(error) => {
            1u8.hash(state);
            error.code.hash(state);
            error.message.hash(state);
            error.retryable.hash(state);
        }
    }
}

fn hash_source(source: &anvil_client::protocol::events::SourceRecord, state: &mut impl Hasher) {
    source.id.hash(state);
    source.url.hash(state);
    source.title.hash(state);
    source.domain.hash(state);
    source.published_at.hash(state);
    source.snippet.hash(state);
    source.extracted_chars.hash(state);
    std::mem::discriminant(&source.kind).hash(state);
}

fn hash_turn(turn: &TurnRecord, state: &mut impl Hasher) {
    turn.id.hash(state);
    turn.thread_id.hash(state);
    turn.parent_turn_id.hash(state);
    turn.client_message_id.hash(state);
    turn.user_text.hash(state);
    hash_status(turn.status, state);
    if let Some(route) = &turn.route {
        format!("{route:?}").hash(state);
    }
    turn.model_id.hash(state);
    hash_usage(turn.usage.as_ref(), state);
    hash_error(turn.error.as_ref(), state);
    turn.created_at.hash(state);
    turn.completed_at.hash(state);
    turn.items.len().hash(state);
    for item in &turn.items {
        item.id.hash(state);
        item.turn_id.hash(state);
        item.seq.hash(state);
        std::mem::discriminant(&item.role).hash(state);
        std::mem::discriminant(&item.kind).hash(state);
        item.content.text.hash(state);
        item.content.summary_index.hash(state);
        item.content.artifact_id.hash(state);
        item.content.mime_type.hash(state);
        item.content.title.hash(state);
        item.created_at.hash(state);
    }
    turn.sources.len().hash(state);
    for source in &turn.sources {
        hash_source(source, state);
    }
    turn.memory_citations.len().hash(state);
    if !turn.memory_citations.is_empty() {
        format!("{:?}", turn.memory_citations).hash(state);
    }
    turn.attachments.len().hash(state);
    if !turn.attachments.is_empty() {
        format!("{:?}", turn.attachments).hash(state);
    }
}

fn hash_live_turn(live: &LiveTurn, state: &mut impl Hasher) {
    live.thread_id.hash(state);
    live.turn_id.hash(state);
    live.user_text.hash(state);
    live.requested_model_id.hash(state);
    live.client_message_id.hash(state);
    live.resolved_model_id.hash(state);
    live.escalated_from_model_id.hash(state);
    format!("{:?}", live.route).hash(state);
    format!("{:?}", live.stage).hash(state);
    live.stage_detail.hash(state);
    hash_status(live.status, state);
    hash_usage(live.usage.as_ref(), state);
    hash_error(live.error.as_ref(), state);
    live.items.len().hash(state);
    for item in &live.items {
        item.id.hash(state);
        format!("{:?}", item.role).hash(state);
        format!("{:?}", item.kind).hash(state);
        item.started.hash(state);
        item.completed.hash(state);
        item.text.hash(state);
        item.summaries.len().hash(state);
        for (index, summary) in &item.summaries {
            index.hash(state);
            summary.hash(state);
        }
        item.tool_output.hash(state);
    }
    live.sources.len().hash(state);
    for (source_id, source) in &live.sources {
        source_id.hash(state);
        hash_source(source, state);
    }
    live.attachments.len().hash(state);
    if !live.attachments.is_empty() {
        format!("{:?}", live.attachments).hash(state);
    }
    live.memory_citations.len().hash(state);
    if !live.memory_citations.is_empty() {
        format!("{:?}", live.memory_citations).hash(state);
    }
    if !live.attempts.is_empty() {
        format!("{:?}", live.attempts).hash(state);
    }
    live.followups.hash(state);
    live.artifacts.len().hash(state);
    for artifact in &live.artifacts {
        artifact.id.hash(state);
        artifact.item_id.hash(state);
        artifact.mime_type.hash(state);
        artifact.title.hash(state);
        artifact.content.hash(state);
        artifact.complete.hash(state);
    }
    if !live.pending_approvals.is_empty() {
        format!("{:?}", live.pending_approvals).hash(state);
    }
    if !live.resolving_approvals.is_empty() {
        format!("{:?}", live.resolving_approvals).hash(state);
    }
    if !live.approval_errors.is_empty() {
        format!("{:?}", live.approval_errors).hash(state);
    }
    live.work_panel.user_open.hash(state);
    live.work_panel.auto_collapse_applied.hash(state);
    live.final_status_applied().hash(state);
    live.completion_received().hash(state);
}

fn hash_copy_states(map: &HashMap<String, rune_kit::CopyButtonState>, state: &mut impl Hasher) {
    let mut entries: Vec<(&str, bool)> = map
        .iter()
        .map(|(key, value)| (key.as_str(), value.is_copied()))
        .collect();
    entries.sort_unstable_by(|left, right| left.0.cmp(right.0));
    entries.hash(state);
}

/// Hash of app-level state that saved-row views read. It deliberately excludes the composer draft
/// text and full snapshot history so draft-only edits keep row memo versions stable.
fn hash_saved_row_state_inputs(state: &AppState, thread_id: &str, hasher: &mut impl Hasher) {
    state.dark.hash(hasher);
    state.math_generation.hash(hasher);
    state.text_scale().to_bits().hash(hasher);
    state.runtime.server_url().hash(hasher);
    state.selected_thread_id.hash(hasher);
    state.sources_ui.open.hash(hasher);
    state.sources_ui.thread_id.hash(hasher);
    state.sources_ui.turn_id.hash(hasher);
    state.sources_ui.highlighted_source_id.hash(hasher);
    state.sources_ui.trigger_scope.hash(hasher);
    state.sources_ui.trigger_key.hash(hasher);
    hash_copy_states(&state.answer_copy_states, hasher);
    hash_copy_states(&state.markdown_copy_states, hasher);
    hash_copy_states(&state.artifact_copy_states, hasher);
    if !state.chart_views.is_empty() {
        format!("{:?}", state.chart_views).hash(hasher);
    }
    if !state.export_statuses.is_empty() {
        format!("{:?}", state.export_statuses).hash(hasher);
    }
    if !state.attachment_download_errors.is_empty() {
        let mut errors: Vec<_> = state.attachment_download_errors.iter().collect();
        errors.sort_unstable_by(|left, right| left.0.cmp(right.0));
        errors.hash(hasher);
    }
    let mut downloaded: Vec<&String> = state.downloaded_attachments.keys().collect();
    downloaded.sort_unstable();
    downloaded.hash(hasher);
    let mut pending_downloads: Vec<&u64> = state.pending_attachment_downloads.keys().collect();
    pending_downloads.sort_unstable();
    pending_downloads.hash(hasher);
    format!("{:?}", state.branch_parent).hash(hasher);
    state.branch_switch_blocked_reason(thread_id).hash(hasher);
    state.fork_in_flight_for(thread_id).hash(hasher);
    if !state.pending_forks.is_empty() {
        format!("{:?}", state.pending_forks).hash(hasher);
    }
    if !state.fork_errors.is_empty() {
        let mut errors: Vec<_> = state.fork_errors.iter().collect();
        errors.sort_unstable_by(|left, right| left.0.cmp(right.0));
        format!("{errors:?}").hash(hasher);
    }
    let comparison = &state.comparison;
    format!(
        "{:?}",
        (
            comparison.open,
            &comparison.thread_id,
            &comparison.original_turn_id,
            comparison.phase,
            comparison.outcome,
            comparison.session,
            &comparison.request_id,
            &comparison.revert_request_id,
            &comparison.candidate_turn_id,
            &comparison.error,
            &comparison.trigger_scope,
            &comparison.trigger_key,
        )
    )
    .hash(hasher);
    state.comparison_run_active().hash(hasher);
    state.comparison_operation_pending().hash(hasher);
    state.comparison_active_for_thread(thread_id).hash(hasher);
    state.comparison_pending_for_thread(thread_id).hash(hasher);
    state.is_selected_streaming().hash(hasher);
    state.submission_busy_for_selected().hash(hasher);
    state.is_reconcile_blocked_for_selected().hash(hasher);
    state.draft.is_composing().hash(hasher);
    if !state.active_streams.is_empty() {
        format!("{:?}", state.active_streams).hash(hasher);
    }
    if !state.pending_reverts.is_empty() {
        format!("{:?}", state.pending_reverts).hash(hasher);
    }
}

/// Lightweight structure version for the saved-transcript shell and virtual row plan: path order,
/// turn identity, archived identities and theme/scoping inputs, without turn prose, Markdown,
/// sources or item payloads. Same-ID content updates invalidate only mounted rows through their
/// own row versions.
fn saved_transcript_structure_version(
    state: &AppState,
    snapshot: &ThreadSnapshot,
    scope: &str,
    live_turn: Option<&LiveTurn>,
    pending_present: bool,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    scope.hash(&mut hasher);
    snapshot.thread.id.hash(&mut hasher);
    snapshot.thread.title.hash(&mut hasher);
    snapshot.active_path_turn_ids.hash(&mut hasher);
    let archived = state.unreconciled_terminal_turns.get(&snapshot.thread.id);
    let archived_present = archived.is_some_and(|turns| !turns.is_empty());
    snapshot.turns.len().hash(&mut hasher);
    for turn in &snapshot.turns {
        turn.id.hash(&mut hasher);
        if archived_present {
            (turn.status == TurnStatus::Running).hash(&mut hasher);
        }
    }
    if let Some(archived) = archived {
        archived.len().hash(&mut hasher);
        for live in archived {
            live.turn_id.hash(&mut hasher);
        }
    }
    live_turn
        .map(|live| live.turn_id.as_str())
        .hash(&mut hasher);
    pending_present.hash(&mut hasher);
    state.dark.hash(&mut hasher);
    state.text_scale().to_bits().hash(&mut hasher);
    state.runtime.server_url().hash(&mut hasher);
    state.selected_thread_id.hash(&mut hasher);
    state.selected_project_id.hash(&mut hasher);
    let project_name = state.selected_project_id.as_deref().and_then(|project_id| {
        state
            .projects
            .as_deref()
            .and_then(|projects| projects.iter().find(|project| project.id == project_id))
            .map(|project| project.name.as_str())
    });
    project_name.hash(&mut hasher);
    hasher.finish()
}

fn saved_persisted_row_version(
    state: &AppState,
    snapshot: &ThreadSnapshot,
    turn: &TurnRecord,
    is_last: bool,
) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_saved_row_state_inputs(state, &turn.thread_id, &mut hasher);
    hash_turn(turn, &mut hasher);
    is_last.hash(&mut hasher);
    let current = state.selected_snapshot.as_ref().filter(|selected| {
        selected.thread.id == turn.thread_id && selected.thread.id == snapshot.thread.id
    });
    let info = anvil_client::dag::branch_info(current, turn);
    info.index.hash(&mut hasher);
    info.count.hash(&mut hasher);
    info.sibling_turn_ids.hash(&mut hasher);
    hasher.finish()
}

fn archived_row_version(state: &AppState, live: &LiveTurn, is_last: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    hash_saved_row_state_inputs(state, &live.thread_id, &mut hasher);
    hash_live_turn(live, &mut hasher);
    is_last.hash(&mut hasher);
    hasher.finish()
}

fn resolve_active_path_indices(snapshot: &ThreadSnapshot) -> (Vec<usize>, Vec<String>) {
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(snapshot.turns.len());
    for (index, turn) in snapshot.turns.iter().enumerate() {
        by_id.insert(turn.id.as_str(), index);
    }
    let mut indices = Vec::with_capacity(snapshot.active_path_turn_ids.len());
    let mut missing_ids = Vec::new();
    for turn_id in &snapshot.active_path_turn_ids {
        match by_id.get(turn_id.as_str()) {
            Some(index) => indices.push(*index),
            None => missing_ids.push(turn_id.clone()),
        }
    }
    (indices, missing_ids)
}

/// One saved turn's row needs a fresh build every pass when it renders thread-local work/artifact
/// UI state that is not represented in app state or row memo versions.
fn saved_turn_has_dynamic_panels(turn: &TurnRecord) -> bool {
    turn.status == TurnStatus::Running
        || turn.items.iter().any(|item| {
            item.kind == TurnItemKind::Artifact
                || (crate::views::work::is_work_kind(item.kind) && !item.content.text.is_empty())
        })
}

/// Archived live rows only bypass row memoization when their artifact cards use thread-local
/// source/expand UI state; live work-panel open state is part of the memoized live state.
fn archived_live_has_dynamic_panels(live: &LiveTurn) -> bool {
    !live.artifacts.is_empty()
}

fn archived_terminal_turns<'a>(
    state: &'a AppState,
    snapshot: &ThreadSnapshot,
    live_turn: Option<&LiveTurn>,
) -> Vec<(usize, &'a LiveTurn)> {
    state
        .unreconciled_terminal_turns
        .get(&snapshot.thread.id)
        .map(|turns| {
            turns
                .iter()
                .enumerate()
                .filter(|(_, turn)| {
                    live_turn.is_none_or(|live| live.turn_id != turn.turn_id)
                        && !snapshot.turns.iter().any(|saved| {
                            saved.id == turn.turn_id && saved.status != TurnStatus::Running
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

struct ResolvedSavedPath<'a> {
    missing_ids: Vec<String>,
    persisted: Vec<(usize, &'a TurnRecord)>,
    archived: Vec<(usize, &'a LiveTurn)>,
}

fn resolve_saved_path<'a>(
    state: &'a AppState,
    snapshot: &'a ThreadSnapshot,
    live_turn: Option<&LiveTurn>,
) -> ResolvedSavedPath<'a> {
    let (indices, missing_ids) = resolve_active_path_indices(snapshot);
    let archived = archived_terminal_turns(state, snapshot, live_turn);
    let persisted = indices
        .into_iter()
        .filter_map(|index| {
            let turn = &snapshot.turns[index];
            let hidden_by_live = live_turn.is_some_and(|live| live.turn_id == turn.id);
            let hidden_by_archive = archived
                .iter()
                .any(|(_, archived)| archived.turn_id == turn.id);
            (!hidden_by_live && !hidden_by_archive).then_some((index, turn))
        })
        .collect();
    ResolvedSavedPath {
        missing_ids,
        persisted,
        archived,
    }
}

#[derive(Clone, Copy)]
enum SavedRowSource {
    Persisted { turn_index: usize },
    Archived { archived_index: usize },
}

struct SavedRowRef {
    key: String,
    is_last: bool,
    source: SavedRowSource,
}

#[allow(clippy::too_many_arguments)]
fn build_saved_snapshot_block(
    state: &AppState,
    scope: &str,
    snapshot: &ThreadSnapshot,
    live_turn: Option<&LiveTurn>,
    pending_present: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut content = col()
        .key(format!("timeline-saved-transcript-{scope}"))
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(snapshot.thread.title.clone())
                .key("snapshot-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );
    let path = resolve_saved_path(state, snapshot, live_turn);
    let missing_ids = &path.missing_ids;
    if !missing_ids.is_empty() {
        content = content.child(
            text(format!(
                "{} active-path {} could not be loaded and {} skipped.",
                missing_ids.len(),
                if missing_ids.len() == 1 {
                    "turn"
                } else {
                    "turns"
                },
                if missing_ids.len() == 1 {
                    "was"
                } else {
                    "were"
                }
            ))
            .key("timeline-path-notice")
            .role("status")
            .font(kit.ty.caption())
            .color(tokens.warning)
            .wrap()
            .w_full(),
        );
    }
    let last_turn_id = if pending_present {
        None
    } else if let Some(live) = live_turn {
        Some(live.turn_id.clone())
    } else {
        path.archived
            .last()
            .map(|(_, live)| live.turn_id.clone())
            .or_else(|| path.persisted.last().map(|(_, turn)| turn.id.clone()))
    };
    let mut rows = Vec::with_capacity(path.persisted.len() + path.archived.len());
    for (turn_index, turn) in &path.persisted {
        rows.push(SavedRowRef {
            key: format!("timeline-turn-{}", turn.id),
            is_last: last_turn_id.as_deref() == Some(turn.id.as_str()),
            source: SavedRowSource::Persisted {
                turn_index: *turn_index,
            },
        });
    }
    for (archived_index, live) in &path.archived {
        rows.push(SavedRowRef {
            key: format!("timeline-turn-{}", live.turn_id),
            is_last: last_turn_id.as_deref() == Some(live.turn_id.as_str()),
            source: SavedRowSource::Archived {
                archived_index: *archived_index,
            },
        });
    }
    if rows.is_empty() {
        if !pending_present && live_turn.is_none() {
            content = content.child(empty_conversation(
                state,
                kit,
                tokens,
                Some("No turns in the active conversation yet."),
            ));
        }
        return content;
    }
    let total = rows.len();
    let plan = Arc::new(rows);
    let key_plan = Arc::clone(&plan);
    let build_plan = Arc::clone(&plan);
    let thread_id = snapshot.thread.id.clone();
    let row_kit = kit.clone();
    let row_tokens = *tokens;
    let list = col()
        .key(format!("timeline-rows-{scope}"))
        .role("feed")
        .label("Conversation turns")
        .w_full()
        .min_w(0.0)
        .gap(12.0)
        .growth(GrowthSpec::default())
        .virtual_rows(
            total,
            ESTIMATED_SAVED_TURN_HEIGHT,
            move |_state: &AppState, index: usize| Cow::Owned(key_plan[index].key.clone()),
            move |state: &AppState, index: usize| {
                let row = &build_plan[index];
                match row.source {
                    SavedRowSource::Persisted { turn_index } => {
                        let current_snapshot = state
                            .selected_snapshot
                            .as_ref()
                            .filter(|snapshot| snapshot.thread.id == thread_id);
                        let Some(snapshot) = current_snapshot else {
                            SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                            return col().key(row.key.clone()).w_full().min_w(0.0);
                        };
                        let Some(turn) = snapshot.turns.get(turn_index) else {
                            SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                            return col().key(row.key.clone()).w_full().min_w(0.0);
                        };
                        if saved_turn_has_dynamic_panels(turn) {
                            SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                            answer::view(state, turn, row.is_last, &row_kit, &row_tokens)
                        } else {
                            let version =
                                saved_persisted_row_version(state, snapshot, turn, row.is_last);
                            memo(row.key.clone(), version, || {
                                SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                                answer::view(state, turn, row.is_last, &row_kit, &row_tokens)
                            })
                        }
                    }
                    SavedRowSource::Archived { archived_index } => {
                        let Some(live) = state
                            .unreconciled_terminal_turns
                            .get(&thread_id)
                            .and_then(|turns| turns.get(archived_index))
                        else {
                            SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                            return col().key(row.key.clone()).w_full().min_w(0.0);
                        };
                        if archived_live_has_dynamic_panels(live) {
                            SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                            answer::live_view(state, live, row.is_last, &row_kit, &row_tokens)
                        } else {
                            let version = archived_row_version(state, live, row.is_last);
                            memo(row.key.clone(), version, || {
                                SAVED_ROW_BUILDS.fetch_add(1, Ordering::Relaxed);
                                answer::live_view(state, live, row.is_last, &row_kit, &row_tokens)
                            })
                        }
                    }
                }
            },
        )
        .virtual_fill(VirtualFill::Eager)
        .virtual_overscan(4.0, 3.0)
        .virtual_row_set_pos(move |index| Some((index + 1, Some(total))));
    content.child(list)
}

fn snapshot_view(
    state: &AppState,
    snapshot: &ThreadSnapshot,
    live_turn: Option<&LiveTurn>,
    pending_turn: Option<&PendingTurn>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let scope = state.timeline_scope();
    let pending_turn = pending_turn.filter(|pending| {
        if pending.thread_id != snapshot.thread.id {
            return false;
        }
        let path = resolve_saved_path(state, snapshot, live_turn);
        !state.active_streams.values().any(|binding| {
            binding.thread_id == snapshot.thread.id
                && path
                    .persisted
                    .iter()
                    .any(|(_, turn)| turn.client_message_id == binding.client_message_id)
        })
    });
    let pending_present = pending_turn.is_some();
    let version =
        saved_transcript_structure_version(state, snapshot, &scope, live_turn, pending_present);
    let saved = memo(
        format!("timeline-saved-transcript-{scope}"),
        version,
        move || {
            SAVED_TRANSCRIPT_BUILDS.fetch_add(1, Ordering::Relaxed);
            build_saved_snapshot_block(
                state,
                &scope,
                snapshot,
                live_turn,
                pending_present,
                kit,
                tokens,
            )
        },
    );
    let mut content = col()
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(12.0)
        .child(saved);
    if let Some(live) = live_turn {
        let is_last = pending_turn.is_none();
        content = content.child(answer::live_view(state, live, is_last, kit, tokens));
    }
    if let Some(pending) = pending_turn {
        content = content.child(answer::pending_view(pending, kit, tokens));
    }
    content
}

fn live_only_view(
    state: &AppState,
    thread_id: &str,
    live_turn: Option<&LiveTurn>,
    pending_turn: Option<&PendingTurn>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let title = state
        .threads
        .as_deref()
        .and_then(|threads| threads.iter().find(|thread| thread.id == thread_id))
        .map(|thread| thread.title.clone())
        .unwrap_or_else(|| format!("Conversation {thread_id}"));
    let mut content = col()
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_w(0.0)
        .gap(12.0)
        .child(
            text(title)
                .key("snapshot-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base)
                .wrap()
                .w_full(),
        );
    let archived: Vec<&LiveTurn> = state
        .unreconciled_terminal_turns
        .get(thread_id)
        .map(|turns| {
            turns
                .iter()
                .filter(|turn| live_turn.is_none_or(|live| live.turn_id != turn.turn_id))
                .collect()
        })
        .unwrap_or_default();
    let last_turn_id = if pending_turn.is_some() {
        None
    } else if let Some(live) = live_turn {
        Some(live.turn_id.clone())
    } else {
        archived.last().map(|live| live.turn_id.clone())
    };
    for turn in archived {
        let is_last = last_turn_id.as_deref() == Some(turn.turn_id.as_str());
        content = content.child(answer::live_view(state, turn, is_last, kit, tokens));
    }
    if let Some(live) = live_turn {
        let is_last = last_turn_id.as_deref() == Some(live.turn_id.as_str());
        content = content.child(answer::live_view(state, live, is_last, kit, tokens));
    }
    if let Some(pending) = pending_turn {
        content = content.child(answer::pending_view(pending, kit, tokens));
    }
    content
}

/// Builds the selected conversation workspace main pane with anchored composer and scroll state.
pub fn view(state: &AppState, _cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let scope = state.timeline_scope();
    let scroll_key = scroll_key_for_scope(&scope);
    let scroll_state = state.timeline_scroll.get(&scope);
    let follow_bottom = scroll_state.follow_bottom;

    let selected_thread = state.selected_thread_id.as_deref();
    let active_snapshot = selected_thread.and_then(|thread_id| {
        state
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
    });

    let live_turn = selected_thread.and_then(|thread_id| state.turn_state.turn(thread_id));
    let pending_turn =
        selected_thread.and_then(|thread_id| state.turn_state.pending_turn(thread_id));

    let content = match (selected_thread, active_snapshot) {
        (None, _) => empty_conversation(state, &kit, &tokens, None),
        (Some(_thread_id), Some(snapshot)) => {
            snapshot_view(state, snapshot, live_turn, pending_turn, &kit, &tokens)
        }
        (Some(thread_id), None) if live_turn.is_some() || pending_turn.is_some() => {
            live_only_view(state, thread_id, live_turn, pending_turn, &kit, &tokens)
        }
        (Some(thread_id), None) => match &state.snapshot_status {
            LoadState::Loading => loading_view(thread_id, &scope, &kit),
            LoadState::Failed(error) => error_view(thread_id, &scope, &error.message, &kit),
            LoadState::Idle | LoadState::Ready => not_loaded_view(thread_id, &scope, &kit),
        },
    };
    let mut content = content;
    if let Some(error) = state.stop_error.as_deref() {
        content = col()
            .key(format!("timeline-stop-error-wrap-{scope}"))
            .w_full()
            .max_w(CONTENT_MAX_WIDTH)
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(
                text(format!("Stop failed: {error}"))
                    .key("timeline-stop-error")
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full(),
            )
            .child(content);
    }
    let reconcile_blocked = state.is_reconcile_blocked_for_selected();
    if let Some(error) = state.branch_error.as_deref() {
        content = col()
            .key(format!("timeline-branch-error-wrap-{scope}"))
            .w_full()
            .max_w(CONTENT_MAX_WIDTH)
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(
                text(error)
                    .key("timeline-branch-error")
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full(),
            )
            .child(content);
    }
    let content = if let Some(error) = state.send_error.as_deref() {
        let mut error_block = col().w_full().min_w(0.0).gap(6.0).child(
            text(format!("Send failed: {error}"))
                .key("timeline-send-error")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
        if reconcile_blocked {
            let reconcile_pending = state.retiring_writes.contains_key(&state.draft_key())
                || state
                    .pending_reconciliations
                    .values()
                    .any(|request| request.scope_key == state.draft_key());
            let description = if reconcile_pending {
                "Waiting for the server state check to finish"
            } else {
                "Re-read server state without resending the message"
            };
            let mut retry = el()
                .key(RECONCILE_RETRY_KEY)
                .role("button")
                .label("Retry server check")
                .description(description)
                .px(10.0)
                .py(5.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_button_neutral)
                .border(1.0, kit.c.border_strong);
            if reconcile_pending {
                retry = retry.disabled(true).focusable(false);
            } else {
                retry = retry
                    .focusable(true)
                    .tab_always(true)
                    .press_on_return()
                    .focus_ring(2.0, 2.0, kit.c.border_focus)
                    .on_press(|state: &mut AppState, _tx: &mut Tx| {
                        state.retry_reconciliation_for_selected();
                    });
            }
            error_block = error_block.child(
                retry.child(
                    text("Retry server check")
                        .font(kit.ty.small_medium)
                        .color(tokens.foreground)
                        .truncate(),
                ),
            );
        }
        col()
            .key(format!("timeline-error-wrap-{scope}"))
            .w_full()
            .max_w(CONTENT_MAX_WIDTH)
            .min_w(0.0)
            .gap(8.0)
            .items_center()
            .child(error_block)
            .child(content)
    } else {
        content
    };

    let restore_store = state.timeline_scroll.clone();
    let restore_scope = scope.clone();
    let restore_key = scroll_key.clone();
    let is_ready_content = selected_thread.is_none() || active_snapshot.is_some();
    let content = if is_ready_content {
        content.key(format!("timeline-ready-{scope}")).on_mount(
            move |_state: &mut AppState, tx: &mut Tx| {
                restore_store.restore_if_pending(&restore_scope, &restore_key, tx);
            },
        )
    } else {
        content
    };

    let observer_store = state.timeline_scroll.clone();
    let observer_scope = scope.clone();
    let at_bottom_store = state.timeline_scroll.clone();
    let at_bottom_scope = scope.clone();
    let scroller = col()
        .key(scroll_key.clone())
        .role("region")
        .label("Conversation transcript")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec {
            stick_bottom: follow_bottom,
        })
        .on_at_bottom(move |_state: &mut AppState, at_bottom: bool| {
            at_bottom_store.set_at_bottom(&at_bottom_scope, at_bottom);
        })
        .on_scroll_offset(move |pos: ScrollPos| {
            observer_store.record_offset(&observer_scope, pos.offset[1]);
        })
        .padding(16.0)
        .items_center()
        .child(content);

    let show_jump = !scroll_state.follow_bottom && !scroll_state.at_bottom;
    let jump_scope = scope.clone();
    let jump_key = scroll_key.clone();
    let jump_row = row()
        .key("timeline-jump-row")
        .w_full()
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .pb(4.0)
        .items_center()
        .justify_end()
        .child(
            el().key("timeline-jump-latest")
                .role("button")
                .label("Jump to latest")
                .focusable(true)
                .tab_always(true)
                .press_on_return()
                .focus_ring(2.0, 2.0, kit.c.border_focus)
                .px(12.0)
                .py(6.0)
                .radius(kit.radius.md)
                .fill(kit.c.bg_accent)
                .border(1.0, kit.c.border_strong)
                .on_press(move |state: &mut AppState, tx: &mut Tx| {
                    state.timeline_scroll.request_follow(&jump_scope);
                    tx.scroll_to_bottom_instant(&jump_key);
                })
                .child(
                    text("Jump to latest")
                        .font(kit.ty.small_medium)
                        .color(kit.c.submit_fg)
                        .truncate(),
                ),
        );

    let mut root = col()
        .key("timeline-main")
        .role("region")
        .label("Conversation workspace")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .fill(kit.c.bg_base)
        .child(scroller);
    if show_jump {
        root = root.child(jump_row);
    }
    root.child(composer::view(state, &kit, &tokens))
}
