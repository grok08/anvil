//! Read-only memory inspector drawer and applied-memory citation pills.
//!
//! The inspector renders only server snapshots for the current project/global scope. It never
//! mutates memory, never invents record content, and guards stale or out-of-scope replies in
//! `AppState`.

use anvil_client::protocol::api::{MemoryInspectorSnapshot, TurnStatus};
use anvil_client::protocol::memory::{
    Conciseness, EpisodicSummaryMeta, ExpertiseLevel, FactBucket, MemoryBucket, MemoryCitation,
    StylePreferences, TemporalFact, UnitSystem,
};
use rune::{El, Key, KeyEvent, ScrollSpec, Tx, col, el, row, text};
use rune_kit::Kit;

use crate::app::{AppState, LoadState};
use crate::theme::AnvilTokens;

/// Stable key for the open memory inspector panel.
pub const MEMORY_INSPECTOR_PANEL_KEY: &str = "memory-inspector";
/// Stable key for the memory inspector close button.
pub const MEMORY_INSPECTOR_CLOSE_KEY: &str = "memory-inspector-close";
/// Stable key for the explicit memory refresh action (waits for extraction).
pub const MEMORY_INSPECTOR_REFRESH_KEY: &str = "memory-inspector-refresh";
/// Stable key for the failed-load retry action.
pub const MEMORY_INSPECTOR_RETRY_KEY: &str = "memory-inspector-retry";
/// Stable key for the loading status line.
pub const MEMORY_INSPECTOR_LOADING_KEY: &str = "memory-inspector-loading";
/// Stable key for the failure status line.
pub const MEMORY_INSPECTOR_ERROR_KEY: &str = "memory-inspector-error";
/// Stable key for the explicit empty state notice.
pub const MEMORY_INSPECTOR_EMPTY_KEY: &str = "memory-inspector-empty";
/// Stable key for the missing cited record notice.
pub const MEMORY_INSPECTOR_MISSING_KEY: &str = "memory-inspector-missing";
/// Stable key for the current memory scope label.
pub const MEMORY_INSPECTOR_SCOPE_KEY: &str = "memory-inspector-scope";
/// Stable key for the saved-fact count.
pub const MEMORY_INSPECTOR_SAVED_COUNT_KEY: &str = "memory-inspector-saved-count";
/// Stable key for the facts section.
pub const MEMORY_INSPECTOR_FACTS_KEY: &str = "memory-inspector-facts";
/// Stable key for the profile section.
pub const MEMORY_INSPECTOR_PROFILE_KEY: &str = "memory-inspector-profile";
/// Stable key for the episodic summaries section.
pub const MEMORY_INSPECTOR_EPISODES_KEY: &str = "memory-inspector-episodes";
/// Stable key for the applied-memory-on-turn section.
pub const MEMORY_INSPECTOR_TURN_KEY: &str = "memory-inspector-turn";
/// Stable key for the "no memories injected" turn notice.
pub const MEMORY_INSPECTOR_TURN_EMPTY_KEY: &str = "memory-inspector-turn-empty";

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

/// Stable key for one turn's applied-memory pill group.
pub fn turn_citations_group_key(thread_id: &str, turn_id: &str) -> String {
    format!(
        "memory-citations-{}-{}",
        sanitize_key(thread_id),
        sanitize_key(turn_id)
    )
}

/// Stable key for one applied-memory pill, indexed in citation order.
pub fn turn_citation_pill_key(thread_id: &str, turn_id: &str, index: usize) -> String {
    format!(
        "{}-pill-{index}",
        turn_citations_group_key(thread_id, turn_id)
    )
}

/// Stable key for one temporal fact card.
pub fn memory_fact_key(fact_id: &str) -> String {
    format!("memory-fact-{}", sanitize_key(fact_id))
}

/// Stable key for one episodic summary card.
pub fn memory_episode_key(episode_id: &str) -> String {
    format!("memory-episode-{}", sanitize_key(episode_id))
}

/// Label used on turn pills and inspector citations for each memory bucket.
pub fn memory_bucket_label(bucket: MemoryBucket) -> &'static str {
    match bucket {
        MemoryBucket::SavedMemory => "Saved",
        MemoryBucket::GeneralMemory => "Memory",
        MemoryBucket::PastConversation => "Past chat",
        MemoryBucket::CustomInstructions => "Profile",
    }
}

/// Exact wire bucket name, included in descriptive text for clarity and accessibility.
pub fn memory_bucket_wire(bucket: MemoryBucket) -> &'static str {
    match bucket {
        MemoryBucket::SavedMemory => "SAVED_MEMORY",
        MemoryBucket::GeneralMemory => "GENERAL_MEMORY",
        MemoryBucket::PastConversation => "PAST_CONVERSATION",
        MemoryBucket::CustomInstructions => "CUSTOM_INSTRUCTIONS",
    }
}

/// Label for a temporal fact's bucket.
pub fn fact_bucket_label(bucket: FactBucket) -> &'static str {
    match bucket {
        FactBucket::SavedMemory => "Saved",
        FactBucket::GeneralMemory => "General",
    }
}

/// Exact wire fact bucket name.
pub fn fact_bucket_wire(bucket: FactBucket) -> &'static str {
    match bucket {
        FactBucket::SavedMemory => "SAVED_MEMORY",
        FactBucket::GeneralMemory => "GENERAL_MEMORY",
    }
}

/// Renders the applied-memory row for one turn, or nothing when the turn has no citations.
pub fn turn_citations_view(
    thread_id: &str,
    turn_id: &str,
    citations: &[MemoryCitation],
    kit: &Kit,
) -> Option<El> {
    if citations.is_empty() {
        return None;
    }
    let group_key = turn_citations_group_key(thread_id, turn_id);
    let trigger_scope = format!("timeline-turn-{turn_id}");
    let mut pills = row()
        .key(format!("{group_key}-pills"))
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .flex_wrap();
    for (index, citation) in citations.iter().enumerate() {
        let pill_key = turn_citation_pill_key(thread_id, turn_id, index);
        let badge_label = memory_bucket_label(citation.bucket);
        let description = format!(
            "Memory applied from {} ({badge_label}): {}",
            memory_bucket_wire(citation.bucket),
            citation.summary
        );
        let memory_id = citation.memory_id.clone();
        let turn = turn_id.to_owned();
        let scope = trigger_scope.clone();
        let focus_key = pill_key.clone();
        let pill = el()
            .key(pill_key.clone())
            .role("button")
            .label(format!("Open memory inspector for {}", citation.summary))
            .description(description)
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .px(8.0)
            .py(4.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_button_neutral)
            .border(1.0, kit.c.border_strong)
            .on_press(move |state: &mut AppState, _tx: &mut Tx| {
                state.inspect_memory_citation(&memory_id, &turn, scope.clone(), focus_key.clone());
            })
            .child(
                row()
                    .key(format!("{pill_key}-content"))
                    .min_w(0.0)
                    .gap(5.0)
                    .items_center()
                    .child(
                        text(badge_label)
                            .key(format!("{pill_key}-bucket"))
                            .font(kit.ty.caption())
                            .color(kit.c.text_accent)
                            .truncate(),
                    )
                    .child(
                        text(citation.summary.clone())
                            .key(format!("{pill_key}-summary"))
                            .font(kit.ty.caption())
                            .color(kit.c.text_base)
                            .truncate(),
                    ),
            );
        pills = pills.child(pill);
    }
    Some(
        col()
            .key(group_key.clone())
            .role("group")
            .label("Memory applied")
            .description("Personal memories applied on this turn")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(
                text("Memory applied:")
                    .key(format!("{group_key}-label"))
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate()
                    .w_full(),
            )
            .child(pills),
    )
}

fn scope_label(state: &AppState) -> String {
    match &state.selected_project_id {
        Some(project_id) => {
            let name = state
                .projects
                .as_deref()
                .and_then(|projects| projects.iter().find(|project| project.id == *project_id))
                .map(|project| project.name.clone())
                .unwrap_or_else(|| project_id.clone());
            format!("Project {name}")
        }
        None => "Global memory".to_owned(),
    }
}

fn project_name_or_id(state: &AppState, project_id: &str) -> String {
    state
        .projects
        .as_deref()
        .and_then(|projects| projects.iter().find(|project| project.id == project_id))
        .map(|project| project.name.clone())
        .unwrap_or_else(|| project_id.to_owned())
}

fn conciseness_label(value: Conciseness) -> &'static str {
    match value {
        Conciseness::Terse => "terse",
        Conciseness::Balanced => "balanced",
        Conciseness::Detailed => "detailed",
    }
}

fn units_label(value: UnitSystem) -> &'static str {
    match value {
        UnitSystem::Metric => "metric",
        UnitSystem::Imperial => "imperial",
        UnitSystem::Auto => "auto",
    }
}

fn expertise_label(value: ExpertiseLevel) -> &'static str {
    match value {
        ExpertiseLevel::Beginner => "beginner",
        ExpertiseLevel::Intermediate => "intermediate",
        ExpertiseLevel::Expert => "expert",
    }
}

fn short_date(iso: &str) -> String {
    iso.get(..10).unwrap_or(iso).to_owned()
}

fn style_summary(style: &StylePreferences) -> String {
    format!(
        "Style: {} · {} · {} · units {}",
        conciseness_label(style.conciseness),
        style.tone,
        if style.code_first {
            "code-first"
        } else {
            "prose-first"
        },
        units_label(style.units)
    )
}

fn has_memory_record(snapshot: &MemoryInspectorSnapshot, memory_id: &str) -> bool {
    memory_id.starts_with("profile:")
        || snapshot.facts.iter().any(|fact| fact.id == memory_id)
        || snapshot
            .episodes
            .iter()
            .any(|episode| episode.id == memory_id)
}

fn profile_section(
    state: &AppState,
    snapshot: &MemoryInspectorSnapshot,
    highlighted: Option<&str>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let is_highlighted = highlighted.is_some_and(|id| id.starts_with("profile:"));
    let instructions = if snapshot.profile.custom_instructions.trim().is_empty() {
        "Custom instructions: None".to_owned()
    } else {
        format!(
            "Custom instructions: {}",
            snapshot.profile.custom_instructions
        )
    };
    let expertise = if snapshot.profile.expertise_map.is_empty() {
        "Expertise: none recorded".to_owned()
    } else {
        format!(
            "Expertise: {}",
            snapshot
                .profile
                .expertise_map
                .iter()
                .map(|(domain, level)| format!("{domain} ({})", expertise_label(*level)))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let mut heading = row()
        .key("memory-profile-heading-row")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .child(
            text("Profile")
                .key("memory-profile-heading")
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        );
    if is_highlighted {
        heading = heading.child(
            text("Cited")
                .key("memory-profile-cited")
                .font(kit.ty.caption())
                .color(tokens.brand)
                .truncate(),
        );
    }
    col()
        .key(MEMORY_INSPECTOR_PROFILE_KEY)
        .role("region")
        .label("Profile")
        .description(if is_highlighted {
            "Profile; highlighted cited memory"
        } else {
            "Profile; not highlighted"
        })
        .w_full()
        .min_w(0.0)
        .padding(8.0)
        .gap(4.0)
        .radius(kit.radius.md)
        .fill(if is_highlighted {
            tokens.accent
        } else {
            kit.c.bg_base
        })
        .border(
            1.0,
            if is_highlighted {
                kit.c.border_focus
            } else {
                kit.c.border_base
            },
        )
        .child(heading)
        .child(
            text(instructions)
                .key("memory-profile-instructions")
                .font(kit.ty.caption())
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(expertise)
                .key("memory-profile-expertise")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(style_summary(&snapshot.profile.style_preferences))
                .key("memory-profile-style")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(crate::views::facts::profile_editor(state, kit, tokens))
}

fn fact_card(
    state: &AppState,
    fact: &TemporalFact,
    highlighted: Option<&str>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let is_highlighted = highlighted == Some(fact.id.as_str());
    let active = fact.valid_to.is_none() && fact.superseded_by_id.is_none();
    let superseded = fact.superseded_by_id.is_some();
    let archived = !active && !superseded;
    let scope = match fact.project_id.as_deref() {
        Some(project_id) => project_name_or_id(state, project_id),
        None => "Global".to_owned(),
    };
    let status = if active {
        "active"
    } else if superseded {
        "superseded"
    } else {
        "archived"
    };
    let description = format!(
        "Fact {}; bucket {} ({}); scope {scope}; {}{}",
        fact.id,
        fact_bucket_wire(fact.bucket),
        fact_bucket_label(fact.bucket),
        status,
        if is_highlighted {
            "; highlighted cited memory"
        } else {
            "; not highlighted"
        }
    );
    let mut header = row()
        .key(format!("{}-header", memory_fact_key(&fact.id)))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(5.0)
        .child(
            text(fact_bucket_label(fact.bucket))
                .key(format!("{}-bucket", memory_fact_key(&fact.id)))
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .truncate(),
        )
        .child(
            text(fact.entity.clone())
                .key(format!("{}-entity", memory_fact_key(&fact.id)))
                .font(kit.ty.mono)
                .color(kit.c.text_muted)
                .truncate(),
        );
    if fact.pinned {
        header = header.child(
            text("Pinned")
                .key(format!("{}-pinned", memory_fact_key(&fact.id)))
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .truncate(),
        );
    }
    if is_highlighted {
        header = header.child(
            text("Cited")
                .key(format!("{}-cited", memory_fact_key(&fact.id)))
                .font(kit.ty.caption())
                .color(tokens.brand)
                .truncate(),
        );
    }
    if superseded {
        header = header.child(
            text("Superseded")
                .key(format!("{}-superseded", memory_fact_key(&fact.id)))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
        );
    } else if archived {
        header = header.child(
            text("Archived")
                .key(format!("{}-archived", memory_fact_key(&fact.id)))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
        );
    }
    let meta = format!(
        "Confidence {}% · since {} · {scope}",
        (fact.confidence * 100.0).round() as i32,
        short_date(&fact.valid_from)
    );
    col()
        .key(memory_fact_key(&fact.id))
        .role("region")
        .label(format!("Fact {}: {}", fact.entity, fact.statement))
        .description(description)
        .w_full()
        .min_w(0.0)
        .padding(8.0)
        .gap(3.0)
        .radius(kit.radius.md)
        .fill(if is_highlighted {
            tokens.accent
        } else {
            kit.c.bg_base
        })
        .border(
            1.0,
            if is_highlighted {
                kit.c.border_focus
            } else {
                kit.c.border_base
            },
        )
        .child(header)
        .child(
            text(fact.statement.clone())
                .key(format!("{}-statement", memory_fact_key(&fact.id)))
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text(meta)
                .key(format!("{}-meta", memory_fact_key(&fact.id)))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(crate::views::facts::fact_controls(state, fact, kit, tokens))
}

fn facts_section(
    state: &AppState,
    snapshot: &MemoryInspectorSnapshot,
    highlighted: Option<&str>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let active_count = snapshot
        .facts
        .iter()
        .filter(|fact| fact.valid_to.is_none() && fact.superseded_by_id.is_none())
        .count();
    let mut section = col()
        .key(MEMORY_INSPECTOR_FACTS_KEY)
        .role("region")
        .label("Temporal facts")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(format!("Facts ({active_count})"))
                .key("memory-facts-heading")
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(crate::views::facts::facts_toolbar(state, kit, tokens));
    if snapshot.facts.is_empty() {
        return section.child(
            text("No temporal facts stored for this scope.")
                .key("memory-facts-empty")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    for fact in &snapshot.facts {
        section = section.child(fact_card(state, fact, highlighted, kit, tokens));
    }
    section
}

fn episode_card(
    episode: &EpisodicSummaryMeta,
    highlighted: Option<&str>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let is_highlighted = highlighted == Some(episode.id.as_str());
    let mut header = row()
        .key(format!("{}-header", memory_episode_key(&episode.id)))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(5.0)
        .child(
            text(short_date(&episode.created_at))
                .key(format!("{}-date", memory_episode_key(&episode.id)))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
        );
    if is_highlighted {
        header = header.child(
            text("Cited")
                .key(format!("{}-cited", memory_episode_key(&episode.id)))
                .font(kit.ty.caption())
                .color(tokens.brand)
                .truncate(),
        );
    }
    let tags = if episode.topic_tags.is_empty() {
        String::new()
    } else {
        episode
            .topic_tags
            .iter()
            .map(|tag| format!("#{tag}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut card = col()
        .key(memory_episode_key(&episode.id))
        .role("region")
        .label(format!("Episode: {}", episode.summary))
        .description(format!(
            "Episodic summary {}; {}",
            episode.id,
            if is_highlighted {
                "highlighted cited memory"
            } else {
                "not highlighted"
            }
        ))
        .w_full()
        .min_w(0.0)
        .padding(8.0)
        .gap(3.0)
        .radius(kit.radius.md)
        .fill(if is_highlighted {
            tokens.accent
        } else {
            kit.c.bg_base
        })
        .border(
            1.0,
            if is_highlighted {
                kit.c.border_focus
            } else {
                kit.c.border_base
            },
        )
        .child(header)
        .child(
            text(episode.summary.clone())
                .key(format!("{}-summary", memory_episode_key(&episode.id)))
                .font(kit.ty.ui)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    if !tags.is_empty() {
        card = card.child(
            text(tags)
                .key(format!("{}-tags", memory_episode_key(&episode.id)))
                .font(kit.ty.mono)
                .color(kit.c.text_accent)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    card
}

fn episodes_section(
    snapshot: &MemoryInspectorSnapshot,
    highlighted: Option<&str>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut section = col()
        .key(MEMORY_INSPECTOR_EPISODES_KEY)
        .role("region")
        .label("Episodic summaries")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(format!("Episodic summaries ({})", snapshot.episodes.len()))
                .key("memory-episodes-heading")
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        );
    if snapshot.episodes.is_empty() {
        return section.child(
            text("No episodic summaries stored yet.")
                .key("memory-episodes-empty")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    for episode in &snapshot.episodes {
        section = section.child(episode_card(episode, highlighted, kit, tokens));
    }
    section
}

fn citations_for_turn(state: &AppState, thread_id: &str, turn_id: &str) -> Vec<MemoryCitation> {
    if let Some(live) = state
        .turn_state
        .turn(thread_id)
        .filter(|live| live.turn_id == turn_id)
    {
        return live.memory_citations.clone();
    }
    let snapshot_turn = state
        .selected_snapshot
        .as_ref()
        .filter(|snapshot| snapshot.thread.id == thread_id)
        .and_then(|snapshot| snapshot.turns.iter().find(|turn| turn.id == turn_id));
    let archived_turn = state
        .unreconciled_terminal_turns
        .get(thread_id)
        .and_then(|turns| turns.iter().find(|turn| turn.turn_id == turn_id));
    if let Some(archived) = archived_turn
        && snapshot_turn.is_none_or(|turn| turn.status == TurnStatus::Running)
    {
        return archived.memory_citations.clone();
    }
    if let Some(turn) = snapshot_turn {
        return turn.memory_citations.clone();
    }
    if let Some(archived) = archived_turn {
        return archived.memory_citations.clone();
    }
    Vec::new()
}

fn selected_turn_citations(state: &AppState) -> (Option<String>, Vec<MemoryCitation>, bool) {
    let Some(thread_id) = state.selected_thread_id.as_deref().or_else(|| {
        state
            .selected_snapshot
            .as_ref()
            .map(|s| s.thread.id.as_str())
    }) else {
        return (None, Vec::new(), true);
    };
    let snapshot = state
        .selected_snapshot
        .as_ref()
        .filter(|snapshot| snapshot.thread.id == thread_id);
    let live = state
        .turn_state
        .turn(thread_id)
        .filter(|live| !live.turn_id.is_empty());
    let archived: Vec<&crate::turn::LiveTurn> = state
        .unreconciled_terminal_turns
        .get(thread_id)
        .map(|turns| {
            turns
                .iter()
                .filter(|turn| {
                    live.is_none_or(|live| live.turn_id != turn.turn_id)
                        && !snapshot.is_some_and(|snapshot| {
                            snapshot.turns.iter().any(|saved| {
                                saved.id == turn.turn_id && saved.status != TurnStatus::Running
                            })
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    let latest_id = if let Some(live) = live {
        Some(live.turn_id.clone())
    } else if let Some(archived) = archived.last() {
        Some(archived.turn_id.clone())
    } else {
        snapshot.and_then(|snapshot| snapshot.active_path_turn_ids.last().cloned())
    };
    let is_rendered = |id: &str| {
        live.is_some_and(|live| live.turn_id == id)
            || archived.iter().any(|turn| turn.turn_id == id)
            || snapshot.is_some_and(|snapshot| snapshot.turns.iter().any(|turn| turn.id == id))
    };
    let inspected = state
        .memory_inspector
        .inspected_turn_id
        .as_deref()
        .filter(|id| is_rendered(id))
        .map(str::to_owned);
    let target_id = inspected.clone().or_else(|| latest_id.clone());
    let is_latest = inspected.is_none() || (target_id.is_some() && target_id == latest_id);
    let citations = target_id
        .as_deref()
        .map(|id| citations_for_turn(state, thread_id, id))
        .unwrap_or_default();
    (target_id, citations, is_latest)
}

fn turn_section(
    state: &AppState,
    highlighted: Option<&str>,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let (turn_id, citations, is_latest) = selected_turn_citations(state);
    let title = if is_latest {
        "Applied on latest turn"
    } else {
        "Applied on selected turn"
    };
    let mut section = col()
        .key(MEMORY_INSPECTOR_TURN_KEY)
        .role("region")
        .label(title)
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(title)
                .key("memory-turn-heading")
                .role("heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        );
    if citations.is_empty() {
        return section.child(
            text("No personal memories were injected on this turn.")
                .key(MEMORY_INSPECTOR_TURN_EMPTY_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    let turn_prefix = turn_id.unwrap_or_else(|| "turn".to_owned());
    for (index, citation) in citations.iter().enumerate() {
        let key = format!(
            "memory-turn-citation-{}-{index}",
            sanitize_key(&turn_prefix)
        );
        let cited = highlighted == Some(citation.memory_id.as_str());
        let header = row()
            .key(format!("{key}-header"))
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(5.0)
            .child(
                text(memory_bucket_label(citation.bucket))
                    .key(format!("{key}-bucket"))
                    .font(kit.ty.caption())
                    .color(kit.c.text_accent)
                    .truncate(),
            )
            .child(
                text(format!(
                    "{}% confidence",
                    (citation.confidence * 100.0).round() as i32
                ))
                .key(format!("{key}-confidence"))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate(),
            );
        let mut card = col()
            .key(key.clone())
            .role("region")
            .label(format!(
                "Applied memory {}: {}",
                memory_bucket_wire(citation.bucket),
                citation.summary
            ))
            .description(format!(
                "Turn citation {}; bucket {}; {}",
                citation.memory_id,
                memory_bucket_wire(citation.bucket),
                if cited {
                    "highlighted cited memory"
                } else {
                    "not highlighted"
                }
            ))
            .w_full()
            .min_w(0.0)
            .padding(8.0)
            .gap(3.0)
            .radius(kit.radius.md)
            .fill(if cited { tokens.accent } else { kit.c.bg_base })
            .border(
                1.0,
                if cited {
                    kit.c.border_focus
                } else {
                    kit.c.border_base
                },
            )
            .child(header)
            .child(
                text(citation.summary.clone())
                    .key(format!("{key}-summary"))
                    .font(kit.ty.ui)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        if cited {
            card = card.child(
                text("Cited")
                    .key(format!("{key}-cited"))
                    .font(kit.ty.caption())
                    .color(tokens.brand)
                    .truncate()
                    .w_full(),
            );
        }
        section = section.child(card);
    }
    section
}

fn close_button(kit: &Kit) -> El {
    el().key(MEMORY_INSPECTOR_CLOSE_KEY)
        .role("button")
        .label("Close memory inspector")
        .description("Dismiss the memory inspector and restore focus to its trigger")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong)
        .on_press(|state: &mut AppState, tx: &mut Tx| {
            let ring = tx.by_keys();
            if let Some((scope, key)) = state.dismiss_memory_inspector() {
                tx.focus_in(scope, key, ring);
            }
        })
        .child(
            text("Close")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
}

fn action_button(key: &str, label: &str, description: &str, kit: &Kit) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .description(description)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong);
    if key == MEMORY_INSPECTOR_REFRESH_KEY {
        button = button.on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.refresh_memory_snapshot(true);
        });
    } else {
        button = button.on_press(|state: &mut AppState, _tx: &mut Tx| {
            let _ = state.refresh_memory_snapshot(false);
        });
    }
    button.child(
        text(label.to_owned())
            .font(kit.ty.small_medium)
            .color(kit.c.text_base)
            .truncate(),
    )
}

/// Dismisses the open inspector on Escape and restores focus to its trigger.
pub fn handle_memory_escape(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key != Key::Escape || !state.memory_inspector.open {
        return false;
    }
    let ring = tx.by_keys();
    if let Some((scope, key)) = state.dismiss_memory_inspector() {
        tx.focus_in(scope, key, ring);
    }
    true
}

/// Renders the bounded right-side memory inspector drawer when open.
pub fn view(state: &AppState, kit: &Kit, tokens: &AnvilTokens, width: f32) -> Option<El> {
    if !state.memory_inspector.open {
        return None;
    }
    let scope = scope_label(state);
    let status = state.memory_status_for_current_scope();
    let snapshot = state.memory_snapshot_for_current_scope();
    let highlighted = state.memory_inspector.highlighted_memory_id.as_deref();
    let mut content = col()
        .key("memory-inspector-content")
        .w_full()
        .min_w(0.0)
        .padding(12.0)
        .gap(10.0)
        .child(
            text(format!("Scope: {scope}"))
                .key(MEMORY_INSPECTOR_SCOPE_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .truncate()
                .w_full(),
        )
        .child(
            text("Personal memory you control. Change whether this chat reads or saves memory from the Memory control in the header.")
                .key("memory-inspector-intro")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    let saved_label = match snapshot {
        Some(snapshot) => format!(
            "Saved facts: {}",
            snapshot
                .facts
                .iter()
                .filter(|fact| fact.valid_to.is_none() && fact.superseded_by_id.is_none())
                .count()
        ),
        None => "Saved facts: —".to_owned(),
    };
    let actions = row()
        .key("memory-inspector-actions")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(6.0)
        .flex_wrap()
        .child(
            text(saved_label)
                .key(MEMORY_INSPECTOR_SAVED_COUNT_KEY)
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate(),
        )
        .child(action_button(
            MEMORY_INSPECTOR_REFRESH_KEY,
            "Refresh",
            "Reload memory for this scope and wait for pending extraction",
            kit,
        ));
    content = content.child(actions);
    if let Some(snapshot) = snapshot {
        content = content.child(
            text(format!(
                "{} facts · {} episodic summaries",
                snapshot.facts.len(),
                snapshot.episodes.len()
            ))
            .key("memory-inspector-counts")
            .font(kit.ty.caption())
            .color(kit.c.text_muted)
            .truncate()
            .w_full(),
        );
    }
    match &status {
        LoadState::Loading => {
            let message = if snapshot.is_some() {
                "Refreshing memory…"
            } else {
                "Loading memory…"
            };
            content = content.child(
                text(message)
                    .key(MEMORY_INSPECTOR_LOADING_KEY)
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        }
        LoadState::Failed(error) => {
            content = content.child(
                text(format!("Could not load memory: {}", error.message))
                    .key(MEMORY_INSPECTOR_ERROR_KEY)
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
            content = content.child(action_button(
                MEMORY_INSPECTOR_RETRY_KEY,
                "Retry",
                "Retry loading memory for this scope",
                kit,
            ));
        }
        LoadState::Idle | LoadState::Ready => {}
    }
    if let Some(snapshot) = snapshot {
        let profile_empty = snapshot.profile.custom_instructions.trim().is_empty()
            && snapshot.profile.expertise_map.is_empty();
        if snapshot.facts.is_empty() && snapshot.episodes.is_empty() && profile_empty {
            content = content.child(
                text("No personal memory saved for this scope yet.")
                    .key(MEMORY_INSPECTOR_EMPTY_KEY)
                    .role("status")
                    .font(kit.ty.ui)
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full()
                    .min_w(0.0),
            );
        }
        if let Some(memory_id) = highlighted
            && !has_memory_record(snapshot, memory_id)
        {
            content = content.child(
                text(format!(
                    "Cited memory \"{memory_id}\" is not present in this scope."
                ))
                .key(MEMORY_INSPECTOR_MISSING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(tokens.warning)
                .wrap()
                .w_full()
                .min_w(0.0),
            );
        }
        content = content
            .child(profile_section(state, snapshot, highlighted, kit, tokens))
            .child(facts_section(state, snapshot, highlighted, kit, tokens))
            .child(episodes_section(snapshot, highlighted, kit, tokens))
            .child(turn_section(state, highlighted, kit, tokens));
    } else if matches!(status, LoadState::Idle) {
        content = content.child(
            text("Memory has not been loaded for this scope yet.")
                .key("memory-inspector-idle")
                .role("status")
                .font(kit.ty.ui)
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    let header = row()
        .key("memory-inspector-header")
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .padding(12.0)
        .shrink_by(0.0)
        .child(
            text("Memory inspector")
                .key("memory-inspector-title")
                .role("heading")
                .font(kit.ty.ui_medium)
                .color(kit.c.text_base)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(close_button(kit));
    let scroller = col()
        .key("memory-inspector-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0)
        .scroll(ScrollSpec::default())
        .child(content);
    Some(
        col()
            .key(MEMORY_INSPECTOR_PANEL_KEY)
            .role("region")
            .label("Memory inspector")
            .description(format!("Memory inspector for {scope}"))
            .w(width)
            .shrink_by(0.0)
            .h_full()
            .min_h(0.0)
            .min_w(0.0)
            .fill(kit.c.bg_deep)
            .border(1.0, kit.c.border_base)
            .on_key_preview(handle_memory_escape)
            .child(header)
            .child(scroller),
    )
}
