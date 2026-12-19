use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use anvil_client::protocol::api::{
    AttachmentKind, AttachmentRecord, McpServerStatus, McpTransport, McpTrust,
    MemoryInspectorSnapshot, ModelCatalog, ParentTurnId, ProviderAuthStatus, ProviderQuotaSummary,
    ProviderUsageMeter, ProviderUsageMeterStatus, ThreadSnapshot, ThreadSummary, TurnItemContent,
    TurnItemRecord, TurnRecord, TurnStatus, UpdateMcpServerRequest,
};
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, ItemDisplayRole, ItemEnvelope, ItemStartedEvent, SourceKind,
    SourceRecord, TokenUsage, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::memory::{
    Conciseness, EpisodicSummaryMeta, ExpertiseLevel, FactBucket, MemoryBucket, MemoryCitation,
    MemoryFeedback, MemoryFeedbackVerdict, Project, StylePreferences, TemporalFact,
    ThreadMemoryMode, UnitSystem, UserProfile,
};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};

use crate::app::{
    AppState, ComparisonOutcome, ComparisonPhase, ComparisonUi, ConnectionStatus, CopilotUi,
    FeedbackTarget, LoadState, McpSettingsUi, McpUpdateField, McpUpdateTarget, MemoryFactsUi,
    MemoryInspectorUi, MemoryManageUi, ProjectEditor, ProjectEditorMode, SceneMode,
    ScopedDiagnostic, SettingsUi, SourcesUiState,
};
use crate::shortcuts::QuickSwitcherUi;
use crate::turn::TurnState;
use crate::views::sidebar::{LocalDate, draft_key_for};
use crate::worker::{BackendError, CopilotDeviceCode, DEFAULT_SERVER_URL, FakeClock};

/// Deterministic offline catalog used by the `offline` scene.
fn offline_catalog() -> ModelCatalog {
    ModelCatalog {
        default_model_id: "local-cached-model".to_owned(),
        models: vec![ModelProfile {
            id: "local-cached-model".to_owned(),
            provider: "local".to_owned(),
            tier: Some(ModelTier::Balanced),
            context_window: 128_000,
            effective_context_budget: 96_000,
            capabilities: ModelCapabilities {
                native_reasoning: false,
                strict_json_schema: false,
                parallel_tool_calls: false,
                vision: false,
            },
            calibration: ModelCalibration {
                verbosity_bias: VerbosityBias::Balanced,
                needs_explicit_outline_on_deep: false,
                needs_critic_on_deep: false,
                recommended_temperature: 0.2,
                max_tool_schema_depth: 0,
                helper_max_output_tokens: None,
            },
        }],
        skills: Vec::new(),
        quota: None,
    }
}

/// Deterministic cached thread summary used by the `offline` scene.
fn offline_thread() -> ThreadSummary {
    ThreadSummary {
        id: "thread-cached-1".to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: "Cached offline conversation".to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: None,
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
    }
}

/// Deterministic empty shell scene isolated from network and persistence, preserving any
/// registered `MathClient` waker.
pub fn empty(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    *state = AppState {
        math,
        runtime,
        ..AppState::default()
    };
}

/// Deterministic dark-palette scene exercising OpenMono code faces and Anvil dark tokens.
pub fn theme_dark(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    *state = AppState {
        dark: true,
        preferences: crate::preferences::Preferences {
            theme: crate::preferences::ThemePreference::Dark,
            ..crate::preferences::Preferences::default()
        },
        math,
        runtime,
        ..AppState::default()
    };
}

/// Deterministic offline scene with cached catalog/threads, a failed projects list, connection
/// indicator and Retry control. Suppresses live startup requests even if a transport exists.
pub fn offline(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let offline_error = BackendError::new("connection refused");
    *state = AppState {
        math,
        runtime,
        connection_status: ConnectionStatus::Offline,
        health_status: LoadState::Failed(offline_error.clone()),
        catalog: Some(offline_catalog()),
        catalog_status: LoadState::Ready,
        projects_status: LoadState::Failed(offline_error.clone()),
        threads: Some(vec![offline_thread()]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider("local-cached-model".to_owned())),
        last_error: Some(offline_error),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic rendering probe scene with Markdown, math, Mermaid, links, charts, and composer.
pub fn rendering(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    *state = AppState {
        scene: SceneMode::RenderingProbe,
        math,
        runtime,
        ..AppState::default()
    };
}

fn sidebar_project(id: &str, name: &str) -> Project {
    Project {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        name: name.to_owned(),
        description: format!("{name} workspace"),
        custom_instructions: String::new(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }
}

fn sidebar_thread(
    id: &str,
    title: &str,
    project_id: Option<&str>,
    active_leaf_turn_id: Option<&str>,
    updated_at: &str,
) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: updated_at.to_owned(),
    }
}

fn sidebar_item(
    id: &str,
    turn_id: &str,
    seq: u32,
    role: ItemDisplayRole,
    kind: TurnItemKind,
    text: &str,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role,
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index: None,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-16T09:30:00.000Z".to_owned(),
    }
}

fn sidebar_snapshot_for(thread: ThreadSummary) -> ThreadSnapshot {
    let turn_id = thread
        .active_leaf_turn_id
        .clone()
        .unwrap_or_else(|| "turn-today-1".to_owned());
    let user_text = "How are conversations grouped in the sidebar?".to_owned();
    let answer_text = "Drafts appear first, followed by Today, Yesterday, Previous 7 days, \
        Previous 30 days, and Older."
        .to_owned();
    let turn = TurnRecord {
        id: turn_id.clone(),
        thread_id: thread.id.clone(),
        parent_turn_id: None,
        client_message_id: "client-today-1".to_owned(),
        user_text: user_text.clone(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "local-cached-model".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T09:30:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T09:30:05.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-today-1",
                &turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                &user_text,
            ),
            sidebar_item(
                "item-today-2",
                &turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                &answer_text,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    ThreadSnapshot {
        thread,
        turns: vec![turn],
        active_path_turn_ids: vec![turn_id],
    }
}

/// Deterministic workspace scene with a fixed local date, projects, recency groups, a running
/// thread, an awaiting-approval thread and a selected thread snapshot. Makes zero network calls.
pub fn sidebar(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let today = sidebar_thread(
        "thread-today",
        "Sidebar grouping review",
        Some("project-1"),
        Some("turn-today-1"),
        "2026-12-16T09:30:00.000Z",
    );
    let snapshot = sidebar_snapshot_for(today.clone());
    let threads = vec![
        sidebar_thread(
            "thread-draft",
            "Draft research outline",
            Some("project-1"),
            None,
            "2026-10-01T10:00:00.000Z",
        ),
        today,
        sidebar_thread(
            "thread-yesterday",
            "Snapshot selection guard",
            Some("project-2"),
            Some("turn-yesterday-1"),
            "2026-12-15T18:15:00.000Z",
        ),
        sidebar_thread(
            "thread-week",
            "Rune rail layout notes",
            Some("project-1"),
            Some("turn-week-1"),
            "2026-12-11T11:00:00.000Z",
        ),
        sidebar_thread(
            "thread-month",
            "Local calendar conversion",
            None,
            Some("turn-month-1"),
            "2026-11-28T08:45:00.000Z",
        ),
        sidebar_thread(
            "thread-older",
            "Archived workspace decisions",
            Some("project-2"),
            Some("turn-older-1"),
            "2026-10-05T14:20:00.000Z",
        ),
    ];
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        projects: Some(vec![
            sidebar_project("project-1", "Anvil"),
            sidebar_project("project-2", "Recall"),
        ]),
        projects_status: LoadState::Ready,
        threads: Some(threads),
        threads_status: LoadState::Ready,
        selected_thread_id: Some("thread-today".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        running_thread_ids: HashSet::from(["thread-week".to_owned()]),
        awaiting_approval_thread_ids: HashSet::from(["thread-yesterday".to_owned()]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

fn model_profile(
    id: &str,
    provider: &str,
    tier: ModelTier,
    context_window: u32,
    effective_context_budget: u32,
    native_reasoning: bool,
    vision: bool,
) -> ModelProfile {
    ModelProfile {
        id: id.to_owned(),
        provider: provider.to_owned(),
        tier: Some(tier),
        context_window,
        effective_context_budget,
        capabilities: ModelCapabilities {
            native_reasoning,
            strict_json_schema: true,
            parallel_tool_calls: true,
            vision,
        },
        calibration: ModelCalibration {
            verbosity_bias: VerbosityBias::Balanced,
            needs_explicit_outline_on_deep: false,
            needs_critic_on_deep: false,
            recommended_temperature: 0.2,
            max_tool_schema_depth: 4,
            helper_max_output_tokens: None,
        },
    }
}

fn models_catalog() -> ModelCatalog {
    ModelCatalog {
        default_model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        models: vec![
            model_profile(
                "opencode-go/deepseek-v4.1-flash",
                "opencode-go",
                ModelTier::Fast,
                128_000,
                96_000,
                true,
                false,
            ),
            model_profile(
                "opencode-go/glm-5",
                "opencode-go",
                ModelTier::Balanced,
                200_000,
                160_000,
                false,
                false,
            ),
            model_profile(
                "github-copilot/gpt-5.1",
                "github-copilot",
                ModelTier::Frontier,
                256_000,
                200_000,
                true,
                true,
            ),
            model_profile(
                "github-copilot/hy4-fast",
                "github-copilot",
                ModelTier::Fast,
                64_000,
                48_000,
                false,
                false,
            ),
        ],
        skills: Vec::new(),
        quota: None,
    }
}

/// Deterministic multi-provider catalog scene with the searchable model picker open and zero
/// network activity.
pub fn models(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(Vec::new()),
        projects_status: LoadState::Ready,
        threads: Some(Vec::new()),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        model_picker_open: true,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

fn timeline_turn(
    id: &str,
    thread_id: &str,
    parent_turn_id: Option<&str>,
    user_text: &str,
    answer_text: &str,
) -> TurnRecord {
    let user_item = sidebar_item(
        &format!("item-{id}-user"),
        id,
        1,
        ItemDisplayRole::Bubble,
        TurnItemKind::UserMessage,
        user_text,
    );
    let answer_item = sidebar_item(
        &format!("item-{id}-answer"),
        id,
        2,
        ItemDisplayRole::Bubble,
        TurnItemKind::AgentMessage,
        answer_text,
    );
    TurnRecord {
        id: id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: parent_turn_id.map(str::to_owned),
        client_message_id: format!("client-{id}"),
        user_text: user_text.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "local-cached-model".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:05.000Z".to_owned()),
        items: vec![user_item, answer_item],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

/// Deterministic multi-turn timeline scene with an active path, an off-path branch turn, an
/// anchored composer and zero network requests.
pub fn timeline(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-timeline",
        "Conversation timeline review",
        Some("project-1"),
        Some("turn-timeline-4"),
        "2026-12-16T10:00:00.000Z",
    );
    let active_turn_ids = vec![
        "turn-timeline-1".to_owned(),
        "turn-timeline-2".to_owned(),
        "turn-timeline-3".to_owned(),
        "turn-timeline-4".to_owned(),
    ];
    let turns = vec![
        timeline_turn(
            "turn-timeline-1",
            "thread-timeline",
            None,
            "How should the workspace render the selected conversation?",
            "It resolves the active path in order and shows each turn with basic text while keeping the composer anchored below.",
        ),
        timeline_turn(
            "turn-timeline-2",
            "thread-timeline",
            Some("turn-timeline-1"),
            "What happens while a snapshot is loading?",
            "The timeline keeps the layout stable and shows a loading status until the selected snapshot arrives.",
        ),
        timeline_turn(
            "turn-timeline-branch",
            "thread-timeline",
            Some("turn-timeline-2"),
            "Off-path branch question",
            "Off-path branch answer should not render.",
        ),
        timeline_turn(
            "turn-timeline-3",
            "thread-timeline",
            Some("turn-timeline-2"),
            "How does scrolling behave when new turns arrive?",
            "The transcript follows the bottom only while the reader is at the tail; scrolling up reveals Jump to latest without yanking the view.",
        ),
        timeline_turn(
            "turn-timeline-4",
            "thread-timeline",
            Some("turn-timeline-3"),
            "Which turns are skipped?",
            "Turns outside active_path_turn_ids are ignored, and missing path IDs are reported without interrupting the rest of the transcript.",
        ),
    ];
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns,
        active_path_turn_ids: active_turn_ids,
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-draft",
                "Draft starter ideas",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_thread_id: Some("thread-timeline".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic composer scene with a multiline scoped draft, Verify enabled, an enabled Send
/// intent control, two projects, a selected model and no network or persistent storage.
pub fn composer(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let thread = sidebar_thread(
        "thread-composer",
        "Composer draft review",
        Some("project-1"),
        Some("turn-composer-1"),
        "2026-12-16T10:00:00.000Z",
    );
    let turn = timeline_turn(
        "turn-composer-1",
        "thread-composer",
        None,
        "How are scoped drafts kept?",
        "Each draft is keyed by server and conversation or new-chat project, then saved off-thread in app data unless the scope is incognito.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-composer-1".to_owned()],
    };
    let draft_text = "Review the scoped draft before sending.\nSecond line stays on its own row.";
    let draft_key = draft_key_for(&server_origin, Some("thread-composer"), None);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![
            sidebar_project("project-1", "Anvil"),
            sidebar_project("project-2", "Recall"),
        ]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-draft",
                "Draft starter ideas",
                Some("project-2"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-composer".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        scoped_drafts: HashMap::from([(draft_key, draft_text.to_owned())]),
        draft: rune::TextEdit::new(draft_text),
        verify: true,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic streaming scene: an existing conversation plus one live turn whose accepted
/// prompt and partial answer are visible while the turn is still running. Makes zero network
/// requests and preserves the registered runtime/math handles.
pub fn streaming(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-streaming",
        "Streaming answer review",
        Some("project-1"),
        Some("turn-streaming-1"),
        "2026-12-16T10:00:00.000Z",
    );
    let completed = timeline_turn(
        "turn-streaming-1",
        "thread-streaming",
        None,
        "How does a completed answer appear after reload?",
        "The saved snapshot renders the completed turn once after reconciliation.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![completed],
        active_path_turn_ids: vec!["turn-streaming-1".to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-streaming",
        "Show the first streaming answer in the timeline.",
        "opencode-go/deepseek-v4.1-flash",
    );
    // Include a terminator so the shared SSE reader accepts the fixture, then apply only the
    // pre-completion events to keep the deterministic scene visibly streaming.
    let events = b"data: {\"type\":\"turn/started\",\"threadId\":\"thread-streaming\",\"turnId\":\"turn-streaming-live\",\"clientMessageId\":\"msg-streaming-live\",\"route\":{\"taskType\":\"quick_fact\",\"effort\":\"instant\",\"answerShape\":\"concise_direct\",\"needsWebSearch\":false,\"searchQueries\":[],\"needsCodeSandbox\":false,\"memoryDepth\":\"none\",\"candidateSkillNames\":[],\"shouldClarify\":false}}\n\ndata: {\"type\":\"item/started\",\"threadId\":\"thread-streaming\",\"turnId\":\"turn-streaming-live\",\"itemId\":\"itm-streaming-answer\",\"role\":\"bubble\",\"itemKind\":\"agentMessage\"}\n\ndata: {\"type\":\"item/agentMessage/delta\",\"threadId\":\"thread-streaming\",\"turnId\":\"turn-streaming-live\",\"itemId\":\"itm-streaming-answer\",\"delta\":\"The first part of the answer is already visible in the timeline while the rest is still streaming.\"}\n\ndata: {\"type\":\"turn/completed\",\"threadId\":\"thread-streaming\",\"turnId\":\"turn-streaming-live\",\"status\":\"completed\"}\n\n";
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("streaming scene fixture must parse");
    let mut seq = 0u64;
    for event in decoded.into_iter().take(3) {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-streaming", seq, &event);
    }
    for _ in 0..16 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-draft",
                "Draft starter ideas",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-streaming".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        running_thread_ids: HashSet::from(["thread-streaming".to_owned()]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic Markdown scene: a saved completed answer with a table, highlighted code, Mermaid,
/// valid/invalid math and links plus a live streaming answer with a partial link, growing table
/// and unclosed code fence. Isolated from network and persistence and preserves `state.math`.
pub fn markdown(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-markdown",
        "Markdown answer review",
        Some("project-1"),
        Some("turn-markdown-saved"),
        "2026-12-16T10:00:00.000Z",
    );
    let saved = timeline_turn(
        "turn-markdown-saved",
        "thread-markdown",
        None,
        "Render a streaming and saved Markdown answer.",
        crate::views::markdown::MARKDOWN_SCENE_SAVED_ANSWER,
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec!["turn-markdown-saved".to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-markdown",
        "Stream the next answer with partial Markdown.",
        "opencode-go/deepseek-v4.1-flash",
    );
    let envelope = |item_id: &str| ItemEnvelope {
        thread_id: "thread-markdown".to_owned(),
        turn_id: "turn-markdown-live".to_owned(),
        item_id: item_id.to_owned(),
    };
    let started = TurnEvent::ItemStarted(ItemStartedEvent {
        envelope: envelope("itm-markdown-live"),
        role: ItemDisplayRole::Bubble,
        item_kind: TurnItemKind::AgentMessage,
    });
    let delta = TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: envelope("itm-markdown-live"),
        delta: crate::views::markdown::MARKDOWN_SCENE_LIVE_ANSWER.to_owned(),
    });
    turns.apply_event("thread-markdown", 1, &started);
    turns.apply_event("thread-markdown", 2, &delta);
    for _ in 0..256 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-markdown-draft",
                "Markdown notes draft",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-markdown".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        running_thread_ids: HashSet::from(["thread-markdown".to_owned()]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic work timeline scene: one expanded work summary with stage/detail, effort, skills,
/// reasoning summaries, tool output, succeeded/skipped/failed attempts and a visible failure, plus
/// the answer bubble. Isolated from network and persistence and preserves `state.math`/`runtime`.
pub fn work(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-work",
        "Work timeline review",
        Some("project-1"),
        Some("turn-work-live"),
        "2026-12-16T10:00:00.000Z",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-work",
        "Show the work behind this answer.",
        "opencode-go/deepseek-v4.1-flash",
    );
    let events = br#"data: {"type":"turn/started","threadId":"thread-work","turnId":"turn-work-live","clientMessageId":"msg-work-live","resolvedModelId":"opencode-go/deepseek-v4.1-flash","route":{"taskType":"deep_research","effort":"deep","answerShape":"structured_guide","needsWebSearch":true,"searchQueries":["work timeline expansion"],"needsCodeSandbox":true,"memoryDepth":"full_curated","candidateSkillNames":["research-brief","source-check"],"shouldClarify":false}}

data: {"type":"turn/stage","threadId":"thread-work","turnId":"turn-work-live","stage":"searching","detail":"Searching the local index for work items"}

data: {"type":"item/started","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-reasoning","role":"work","itemKind":"reasoningSummary"}

data: {"type":"item/reasoningSummary/delta","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-reasoning","summaryIndex":0,"delta":"Check the answer bubble and keep work items grouped separately."}

data: {"type":"item/reasoningSummary/delta","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-reasoning","summaryIndex":1,"delta":"Collapse completed work once, then keep user toggles stable."}

data: {"type":"item/started","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-tool","role":"work","itemKind":"toolCall"}

data: {"type":"item/toolOutput/delta","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-tool","delta":"tool: search_index\n"}

data: {"type":"item/toolOutput/delta","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-tool","delta":"status: ok\n"}

data: {"type":"attempt/recorded","threadId":"thread-work","turnId":"turn-work-live","attempt":{"subsystem":"search","target":"local index","outcome":"succeeded","durationMs":12.5}}

data: {"type":"attempt/recorded","threadId":"thread-work","turnId":"turn-work-live","attempt":{"subsystem":"fetch","target":"cached manual","outcome":"skipped","reason":"Already cached locally","durationMs":0}}

data: {"type":"attempt/recorded","threadId":"thread-work","turnId":"turn-work-live","attempt":{"subsystem":"sandbox","target":"code check","outcome":"failed","reason":"Command timed out after 2 retries","durationMs":245}}

data: {"type":"item/started","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-answer","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-work","turnId":"turn-work-live","itemId":"itm-work-answer","delta":"Work is grouped separately from this answer, with failures kept visible."}

data: {"type":"turn/completed","threadId":"thread-work","turnId":"turn-work-live","status":"failed","error":{"code":"provider_error","message":"Search provider timed out after 2 retries.","retryable":true}}

"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("work scene fixture must parse");
    let mut seq = 0u64;
    for event in decoded {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-work", seq, &event);
    }
    for _ in 0..256 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }
    // The scene shows the user re-expanded work after completion auto-collapse.
    turns.set_work_panel_open("thread-work", "turn-work-live", true);

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-work-draft",
                "Work timeline notes draft",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-work".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        // The scene ships an already-terminal live turn; mark its completion refresh handled so
        // deterministic rendering performs no snapshot request.
        completed_refresh_turns: HashMap::from([(
            "thread-work".to_owned(),
            "turn-work-live".to_owned(),
        )]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic sources scene: a saved answer citing numbered sources opens the numbered drawer
/// with the cited row highlighted, title/domain/snippet visible and explicit external-open
/// buttons. Isolated from network and persistence and preserves `state.math` and `state.runtime`.
pub fn sources(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-sources",
        "Source citation review",
        Some("project-1"),
        Some("turn-sources-1"),
        "2026-12-16T10:00:00.000Z",
    );
    let answer = "Compare the primary findings [1] with the follow-up commentary [3] and the desktop guide [2].";
    let mut saved = timeline_turn(
        "turn-sources-1",
        "thread-sources",
        None,
        "Which sources support the citation behavior?",
        answer,
    );
    saved.sources = vec![
        SourceRecord {
            id: 1,
            url: "https://example.com/research".to_owned(),
            title: "Primary Research Brief".to_owned(),
            domain: "example.com".to_owned(),
            published_at: Some("2026-12-17".to_owned()),
            snippet: "First citation sharing the research URL.".to_owned(),
            extracted_chars: 1400,
            kind: SourceKind::Web,
        },
        SourceRecord {
            id: 2,
            url: "https://docs.example.org/guide".to_owned(),
            title: "Desktop Guide".to_owned(),
            domain: "docs.example.org".to_owned(),
            published_at: Some("2026-12-16".to_owned()),
            snippet: "Reference for strict external link validation.".to_owned(),
            extracted_chars: 1100,
            kind: SourceKind::Doc,
        },
        SourceRecord {
            id: 3,
            url: "https://example.com/research".to_owned(),
            title: "Secondary Commentary".to_owned(),
            domain: "example.com".to_owned(),
            published_at: Some("2026-12-15".to_owned()),
            snippet: "Follow-up entry with the same URL as source 1.".to_owned(),
            extracted_chars: 900,
            kind: SourceKind::Web,
        },
    ];
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec!["turn-sources-1".to_owned()],
    };
    let item_key = crate::views::markdown::scoped_item_key(
        DEFAULT_SERVER_URL,
        "thread-sources",
        "turn-sources-1",
        "item-turn-sources-1-answer",
    );
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-sources-draft",
                "Sources notes draft",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-sources".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        sources_ui: SourcesUiState {
            open: true,
            thread_id: Some("thread-sources".to_owned()),
            turn_id: Some("turn-sources-1".to_owned()),
            highlighted_source_id: Some(1),
            trigger_scope: Some(item_key),
            trigger_key: Some("anvil-cite:1".to_owned()),
        },
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic steer/stop scene: an accepted steering continuation is live with an actual
/// server turn ID and partial answer, while the composer holds the next steering draft so Stop
/// and Steer controls are both enabled with zero network activity.
pub fn steer(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let thread = sidebar_thread(
        "thread-steer",
        "Steer and stop review",
        Some("project-1"),
        Some("turn-steer-1"),
        "2026-12-16T10:00:00.000Z",
    );
    let completed = timeline_turn(
        "turn-steer-1",
        "thread-steer",
        None,
        "Compare SQLite and Postgres for a local-first desktop app.",
        "SQLite keeps local setup simple, while Postgres offers richer concurrency.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![completed],
        active_path_turn_ids: vec!["turn-steer-1".to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-steer",
        "Use bun:sqlite and focus the comparison on Windows.",
        "opencode-go/deepseek-v4.1-flash",
    );
    // Apply only the pre-completion events of a steering continuation so the live server turn ID
    // and partial answer stay visible while Stop and Steer remain actionable.
    let events = b"data: {\"type\":\"turn/started\",\"threadId\":\"thread-steer\",\"turnId\":\"turn-steer-live\",\"clientMessageId\":\"msg-steer-live\",\"route\":{\"taskType\":\"quick_fact\",\"effort\":\"instant\",\"answerShape\":\"concise_direct\",\"needsWebSearch\":false,\"searchQueries\":[],\"needsCodeSandbox\":false,\"memoryDepth\":\"none\",\"candidateSkillNames\":[],\"shouldClarify\":false}}\n\ndata: {\"type\":\"item/started\",\"threadId\":\"thread-steer\",\"turnId\":\"turn-steer-live\",\"itemId\":\"itm-steer-answer\",\"role\":\"bubble\",\"itemKind\":\"agentMessage\"}\n\ndata: {\"type\":\"item/agentMessage/delta\",\"threadId\":\"thread-steer\",\"turnId\":\"turn-steer-live\",\"itemId\":\"itm-steer-answer\",\"delta\":\"With bun:sqlite, the comparison now focuses on Windows backup and WAL behavior.\"}\n\ndata: {\"type\":\"turn/completed\",\"threadId\":\"thread-steer\",\"turnId\":\"turn-steer-live\",\"status\":\"completed\"}\n\n";
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("steer scene fixture must parse");
    let mut seq = 0u64;
    for event in decoded.into_iter().take(3) {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-steer", seq, &event);
    }
    for _ in 0..16 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    let draft_text = "Mention WAL mode and backup safety.";
    let draft_key = draft_key_for(&server_origin, Some("thread-steer"), None);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-draft",
                "Draft starter ideas",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-steer".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        scoped_drafts: HashMap::from([(draft_key, draft_text.to_owned())]),
        draft: rune::TextEdit::new(draft_text),
        running_thread_ids: HashSet::from(["thread-steer".to_owned()]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic tool-approval scene: a live turn waiting on one approval card with all three
/// decision buttons, plus a background waiting thread so the rail surfaces awaiting approvals.
/// Makes zero network requests and preserves the registered runtime/math handles.
pub fn approval(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-approval",
        "Tool approval review",
        Some("project-1"),
        Some("turn-approval-1"),
        "2026-12-16T10:00:00.000Z",
    );
    let waiting = sidebar_thread(
        "thread-approval-waiting",
        "Background approval queue",
        Some("project-1"),
        Some("turn-approval-background"),
        "2026-12-16T09:55:00.000Z",
    );
    let completed = timeline_turn(
        "turn-approval-1",
        "thread-approval",
        None,
        "Prepare the release checklist from notes.md.",
        "I will update notes.md once you confirm the file access.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![completed],
        active_path_turn_ids: vec!["turn-approval-1".to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    let selected_events = br#"data: {"type":"turn/started","threadId":"thread-approval","turnId":"turn-approval-live","clientMessageId":"msg-approval-live","route":{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-approval","turnId":"turn-approval-live","itemId":"itm-approval-answer","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-approval","turnId":"turn-approval-live","itemId":"itm-approval-answer","delta":"I need approval before updating notes.md."}

data: {"type":"tool/approvalRequired","threadId":"thread-approval","turnId":"turn-approval-live","itemId":"itm-approval-tool","approvalId":"apr_scene_write","server":"filesystem","toolName":"write_file","argsPreview":"{\"path\":\"notes.md\",\"note\":\"<draft> & \\\"quoted\\\"\"}","reason":"Writes outside the workspace"}

data: {"type":"turn/completed","threadId":"thread-approval","turnId":"turn-approval-live","status":"completed"}

"#;
    let mut selected_decoded = Vec::new();
    anvil_client::read_events(&selected_events[..], |event| selected_decoded.push(event))
        .expect("approval scene selected events must parse");
    let mut seq = 0u64;
    for event in selected_decoded.into_iter().take(4) {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-approval", seq, &event);
    }
    for _ in 0..16 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    let waiting_events = br#"data: {"type":"turn/started","threadId":"thread-approval-waiting","turnId":"turn-approval-background","clientMessageId":"msg-approval-background","route":{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"tool/approvalRequired","threadId":"thread-approval-waiting","turnId":"turn-approval-background","itemId":"itm-approval-background","approvalId":"apr_scene_background","server":"shell","toolName":"run","argsPreview":"{\"cmd\":\"ls\"}","reason":"Runs a command"}

data: {"type":"turn/completed","threadId":"thread-approval-waiting","turnId":"turn-approval-background","status":"completed"}

"#;
    let mut waiting_decoded = Vec::new();
    anvil_client::read_events(&waiting_events[..], |event| waiting_decoded.push(event))
        .expect("approval scene background events must parse");
    seq = 0;
    for event in waiting_decoded.into_iter().take(2) {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-approval-waiting", seq, &event);
    }

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            waiting,
            sidebar_thread(
                "thread-draft",
                "Draft starter ideas",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-approval".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        running_thread_ids: HashSet::from([
            "thread-approval".to_owned(),
            "thread-approval-waiting".to_owned(),
        ]),
        awaiting_approval_thread_ids: HashSet::from([
            "thread-approval".to_owned(),
            "thread-approval-waiting".to_owned(),
        ]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic chat recovery scene: the saved active branch (an interrupted root turn and its
/// completed steered continuation), the truncated-stream error, the newer draft that survived the
/// EOF, and an unlocked composer with zero network activity.
pub fn chat_recovery(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let thread = sidebar_thread(
        "thread-recovery",
        "Chat recovery review",
        Some("project-1"),
        Some("turn-recovery-steered"),
        "2026-12-16T10:00:00.000Z",
    );
    let root_answer = "Initial partial answer before steering was interrupted.";
    let steered_answer = "The saved steering branch is reconciled after recovery, the newer draft stays in the composer, and Send is enabled after the truncated stream ended.";
    let root_turn = TurnRecord {
        id: "turn-recovery-root".to_owned(),
        thread_id: "thread-recovery".to_owned(),
        parent_turn_id: None,
        client_message_id: "client-turn-recovery-root".to_owned(),
        user_text: "Prepare the chat recovery checklist for a running stream.".to_owned(),
        status: TurnStatus::Interrupted,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:01.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-turn-recovery-root-user",
                "turn-recovery-root",
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Prepare the chat recovery checklist for a running stream.",
            ),
            sidebar_item(
                "item-turn-recovery-root-answer",
                "turn-recovery-root",
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                root_answer,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let steered_turn = TurnRecord {
        id: "turn-recovery-steered".to_owned(),
        thread_id: "thread-recovery".to_owned(),
        parent_turn_id: Some("turn-recovery-root".to_owned()),
        client_message_id: "client-turn-recovery-steered".to_owned(),
        user_text: "Keep the saved branch and newer draft after the truncated response.".to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T10:00:01.000Z".to_owned(),
        completed_at: Some("2026-12-16T10:00:02.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-turn-recovery-steered-user",
                "turn-recovery-steered",
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Keep the saved branch and newer draft after the truncated response.",
            ),
            sidebar_item(
                "item-turn-recovery-steered-answer",
                "turn-recovery-steered",
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                steered_answer,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![root_turn, steered_turn],
        active_path_turn_ids: vec![
            "turn-recovery-root".to_owned(),
            "turn-recovery-steered".to_owned(),
        ],
    };
    let draft_text = "Newer draft kept after the truncated response.";
    let draft_key = draft_key_for(&server_origin, Some("thread-recovery"), None);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-recovery-draft",
                "Recovery notes draft",
                Some("project-1"),
                None,
                "2026-12-16T09:45:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-recovery".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        scoped_drafts: HashMap::from([(draft_key.clone(), draft_text.to_owned())]),
        draft: rune::TextEdit::new(draft_text),
        send_error: Some("event stream ended before `turn/completed` after 3 event(s)".to_owned()),
        send_errors: HashMap::from([(
            draft_key,
            ScopedDiagnostic {
                message: "event stream ended before `turn/completed` after 3 event(s)".to_owned(),
                turn_id: None,
            },
        )]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Named scene entry (`(scene_name, setup_fn)`).
pub type SceneEntry = (&'static str, fn(&mut AppState));

/// Deterministic answer-action scene: a saved completed answer with model/usage/copy and an
/// escalated, interrupted live answer with usage, follow-up suggestions, retry intent and visible
/// error-free interruption state. Isolated from network and persistence; preserves the configured
/// `state.math`/`state.runtime` handles and marks its terminal live turn refresh as handled.
pub fn answer(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-answer",
        "Answer action row review",
        Some("project-1"),
        Some("turn-answer-live"),
        "2026-12-16T10:00:00.000Z",
    );
    let mut saved = timeline_turn(
        "turn-answer-saved",
        "thread-answer",
        None,
        "Which answer details are recorded?",
        "**Completed answer** ready to copy from the action row.",
    );
    saved.model_id = "opencode-go/deepseek-v4.1-flash".to_owned();
    saved.usage = Some(TokenUsage {
        input_tokens: 1280,
        output_tokens: 342,
        reasoning_tokens: Some(64),
        cached_input_tokens: None,
        total_tokens: 1686,
        cost_usd: None,
    });
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec!["turn-answer-saved".to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-answer",
        "Review the remaining release risks.",
        "opencode-go/deepseek-v4.1-flash",
    );
    let events = br#"data: {"type":"turn/started","threadId":"thread-answer","turnId":"turn-answer-live","clientMessageId":"msg-answer-live","resolvedModelId":"github-copilot/gpt-5.1","escalatedFromModelId":"opencode-go/glm-5","route":{"taskType":"deep_research","effort":"deep","answerShape":"structured_guide","needsWebSearch":true,"searchQueries":["release risks"],"needsCodeSandbox":false,"memoryDepth":"full_curated","candidateSkillNames":["release-brief"],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-answer","turnId":"turn-answer-live","itemId":"itm-answer-live","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-answer","turnId":"turn-answer-live","itemId":"itm-answer-live","delta":"The release checklist is partially complete"}

data: {"type":"turn/followups","threadId":"thread-answer","turnId":"turn-answer-live","suggestions":["Show the remaining checklist items","Summarize the open risks"]}

data: {"type":"turn/completed","threadId":"thread-answer","turnId":"turn-answer-live","status":"interrupted","usage":{"inputTokens":2048,"outputTokens":512,"totalTokens":2560}}

"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("answer scene fixture must parse");
    let mut seq = 0u64;
    for event in decoded {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-answer", seq, &event);
    }
    for _ in 0..256 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-answer-draft",
                "Answer actions notes draft",
                Some("project-1"),
                None,
                "2026-12-16T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-answer".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        completed_refresh_turns: HashMap::from([(
            "thread-answer".to_owned(),
            "turn-answer-live".to_owned(),
        )]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic branch history scene with nested sibling counters and a selected branch parent.
pub fn branches(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-branches",
        "Branch history review",
        Some("project-1"),
        Some("turn-branches-a1"),
        "2026-12-16T10:00:00.000Z",
    );
    let root = timeline_turn(
        "turn-branches-root",
        "thread-branches",
        None,
        "How should branch history look?",
        "Root answer before the conversation splits into sibling branches.",
    );
    let branch_a = timeline_turn(
        "turn-branches-a",
        "thread-branches",
        Some("turn-branches-root"),
        "Explain the first sibling path.",
        "First sibling answer stays available under the branch counter.",
    );
    let branch_a1 = timeline_turn(
        "turn-branches-a1",
        "thread-branches",
        Some("turn-branches-a"),
        "Continue along the first sibling.",
        "First sibling leaf answer is on the server's active path.",
    );
    let branch_a2 = timeline_turn(
        "turn-branches-a2",
        "thread-branches",
        Some("turn-branches-a"),
        "Try the alternate nested sibling.",
        "Alternate nested sibling answer for the second branch position.",
    );
    let branch_b = timeline_turn(
        "turn-branches-b",
        "thread-branches",
        Some("turn-branches-root"),
        "Explain the second sibling path.",
        "Second sibling answer is off the initial active path.",
    );
    let branch_b1 = timeline_turn(
        "turn-branches-b1",
        "thread-branches",
        Some("turn-branches-b"),
        "Continue along the second sibling.",
        "Second sibling latest leaf answer is reachable by switching branches.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![root, branch_a, branch_a1, branch_a2, branch_b, branch_b1],
        active_path_turn_ids: vec![
            "turn-branches-root".to_owned(),
            "turn-branches-a".to_owned(),
            "turn-branches-a1".to_owned(),
        ],
    };

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-branches".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        branch_parent: Some(ParentTurnId::turn("turn-branches-a")),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic fork scene: a selected fork with copied ancestry plus an appended leaf, the
/// original conversation still in the rail, and the original draft kept in its own scope.
pub fn fork(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let original = sidebar_thread(
        "thread-fork-original",
        "Fork history review",
        Some("project-1"),
        Some("turn-fork-original-leaf"),
        "2026-12-16T09:55:00.000Z",
    );
    let forked = sidebar_thread(
        "thread-forked",
        "Forked history review",
        Some("project-1"),
        Some("turn-forked-leaf"),
        "2026-12-16T10:00:00.000Z",
    );
    let root = timeline_turn(
        "turn-forked-root",
        "thread-forked",
        None,
        "How should a fork preserve history?",
        "The fork copies ancestor turns with fresh turn IDs while the original stays unchanged.",
    );
    let mut middle = timeline_turn(
        "turn-forked-middle",
        "thread-forked",
        Some("turn-forked-root"),
        "What is copied up to the middle turn?",
        "Middle answer cites [1] and is copied into the fork without sharing the original drawer.",
    );
    middle.sources = vec![SourceRecord {
        id: 1,
        url: "https://example.com/fork-source".to_owned(),
        title: "Fork Source Note".to_owned(),
        domain: "example.com".to_owned(),
        published_at: Some("2026-12-16".to_owned()),
        snippet: "Copied source link belongs to the forked turn.".to_owned(),
        extracted_chars: 800,
        kind: SourceKind::Doc,
    }];
    let leaf = timeline_turn(
        "turn-forked-leaf",
        "thread-forked",
        Some("turn-forked-middle"),
        "What happened after forking?",
        "A new follow-up was appended in the fork while the original conversation stayed untouched.",
    );
    let snapshot = ThreadSnapshot {
        thread: forked.clone(),
        turns: vec![root, middle, leaf],
        active_path_turn_ids: vec![
            "turn-forked-root".to_owned(),
            "turn-forked-middle".to_owned(),
            "turn-forked-leaf".to_owned(),
        ],
    };
    let original_draft_key = draft_key_for(&server_origin, Some("thread-fork-original"), None);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![forked, original]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-forked".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        scoped_drafts: HashMap::from([(
            original_draft_key,
            "Draft stays with the original conversation.".to_owned(),
        )]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic thread-management scene: a selected conversation's inline rename editor, a
/// running conversation's disabled delete confirmation with its guard reason, and another row's
/// rename/delete action menu. Isolated from network and persistence.
pub fn threads(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let selected = sidebar_thread(
        "thread-manage-selected",
        "Rename and delete safety",
        Some("project-1"),
        Some("turn-manage-selected"),
        "2026-12-16T10:00:00.000Z",
    );
    let running = sidebar_thread(
        "thread-manage-running",
        "Active turn guard",
        Some("project-1"),
        Some("turn-manage-running"),
        "2026-12-16T09:50:00.000Z",
    );
    let ready = sidebar_thread(
        "thread-manage-ready",
        "Rail actions review",
        Some("project-1"),
        Some("turn-manage-ready"),
        "2026-12-16T09:40:00.000Z",
    );
    let turn = timeline_turn(
        "turn-manage-selected",
        "thread-manage-selected",
        None,
        "How should thread rename and delete behave?",
        "Renaming refreshes the rail from the server response while delete waits for confirmation and an idle turn.",
    );
    let snapshot = ThreadSnapshot {
        thread: selected.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-manage-selected".to_owned()],
    };
    let selected_draft_key = draft_key_for(&server_origin, Some("thread-manage-selected"), None);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![selected, running, ready]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-manage-selected".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        scoped_drafts: HashMap::from([(
            selected_draft_key,
            "Draft preserved through rename.".to_owned(),
        )]),
        running_thread_ids: HashSet::from(["thread-manage-running".to_owned()]),
        authoritative_running_turns: HashMap::from([(
            "thread-manage-running".to_owned(),
            "turn-manage-running".to_owned(),
        )]),
        renaming_thread_id: Some("thread-manage-selected".to_owned()),
        delete_confirmation_thread_id: Some("thread-manage-running".to_owned()),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    state.draft.replace_text("Draft preserved through rename.");
    state
        .rename_title
        .replace_text("Renamed conversation title");
}

/// Deterministic project management scene: two projects, a selected project-filtered thread, the
/// project edit form with description/custom instructions, a confirmed delete prompt and an open
/// thread project picker including the null/no-project option. Makes zero network requests.
pub fn projects(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let mut anvil = sidebar_project("project-1", "Anvil");
    anvil.description = "Desktop client workspace".to_owned();
    anvil.custom_instructions = "Keep changes inside the documented task boundaries.".to_owned();
    let mut recall = sidebar_project("project-2", "Recall");
    recall.description = "Memory research notes".to_owned();
    recall.custom_instructions = "Always cite saved facts before answering.".to_owned();

    let selected = sidebar_thread(
        "thread-project-selected",
        "Project workspace review",
        Some("project-1"),
        Some("turn-project-selected"),
        "2026-12-16T10:00:00.000Z",
    );
    let other = sidebar_thread(
        "thread-project-recall",
        "Recall planning notes",
        Some("project-2"),
        Some("turn-project-recall"),
        "2026-12-16T09:30:00.000Z",
    );
    let turn = timeline_turn(
        "turn-project-selected",
        "thread-project-selected",
        None,
        "How are project scopes kept separate?",
        "Each project has its own filter, draft scope and management controls, and conversations survive project deletion as unassigned chats.",
    );
    let snapshot = ThreadSnapshot {
        thread: selected.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-project-selected".to_owned()],
    };
    let selected_draft_key = draft_key_for(&server_origin, Some("thread-project-selected"), None);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![anvil.clone(), recall]),
        projects_status: LoadState::Ready,
        threads: Some(vec![selected, other]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-project-selected".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        project_editor: Some(ProjectEditor {
            mode: ProjectEditorMode::Edit {
                project_id: "project-1".to_owned(),
            },
            name: rune::TextEdit::new(anvil.name),
            description: rune::TextEdit::new(anvil.description),
            custom_instructions: rune::TextEdit::new(anvil.custom_instructions),
            confirming_delete: true,
        }),
        thread_project_menu_open: Some("thread-project-selected".to_owned()),
        scoped_drafts: HashMap::from([(
            selected_draft_key.clone(),
            "Project draft stays scoped to this conversation.".to_owned(),
        )]),
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    state
        .draft
        .replace_text("Project draft stays scoped to this conversation.");
}

/// Deterministic memory-mode scene: an existing incognito conversation with the mode picker
/// open over all three choices, an in-memory composer draft, and no network or persistence.
pub fn memory_mode(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let mut selected = sidebar_thread(
        "thread-memory-selected",
        "Incognito memory review",
        Some("project-1"),
        Some("turn-memory-selected"),
        "2026-12-16T10:00:00.000Z",
    );
    selected.memory_mode = ThreadMemoryMode::Incognito;
    let mut read_only = sidebar_thread(
        "thread-memory-read-only",
        "Read-only memory notes",
        Some("project-1"),
        Some("turn-memory-read-only"),
        "2026-12-16T09:40:00.000Z",
    );
    read_only.memory_mode = ThreadMemoryMode::ReadOnly;
    let full = sidebar_thread(
        "thread-memory-full",
        "Full memory workspace",
        Some("project-1"),
        Some("turn-memory-full"),
        "2026-12-16T09:20:00.000Z",
    );
    let turn = timeline_turn(
        "turn-memory-selected",
        "thread-memory-selected",
        None,
        "How does incognito memory mode treat drafts and server history?",
        "Incognito keeps drafts in memory only, removes any saved copy, and keeps server conversation history separate.",
    );
    let snapshot = ThreadSnapshot {
        thread: selected.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-memory-selected".to_owned()],
    };
    let selected_scope = draft_key_for(&server_origin, Some("thread-memory-selected"), None);
    let draft_text = "Incognito draft stays in memory for this session.";
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![selected, read_only, full]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-memory-selected".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        thread_memory_modes: HashMap::from([(
            selected_scope.clone(),
            (ThreadMemoryMode::Incognito, 1),
        )]),
        server_incognito_scopes: HashSet::from([selected_scope.clone()]),
        incognito_scopes: HashSet::from([selected_scope.clone()]),
        scoped_drafts: HashMap::from([(selected_scope, draft_text.to_owned())]),
        memory_mode_menu_open: true,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    state.draft.replace_text(draft_text);
}

/// Deterministic memory inspector scene: a project-scoped saved conversation whose latest turn
/// applied all four memory buckets, an earlier saved turn without memory citations, and an open
/// inspector with profile, facts, episodic summaries and a highlighted cited fact. Makes zero
/// network requests and preserves `state.math` and `state.runtime`.
pub fn memory(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let anvil = sidebar_project("project-1", "Anvil");
    let recall = sidebar_project("project-2", "Recall");
    let thread = sidebar_thread(
        "thread-memory-inspector",
        "Applied memory review",
        Some("project-1"),
        Some("turn-memory-cited"),
        "2026-12-16T10:00:00.000Z",
    );
    let uncited = timeline_turn(
        "turn-memory-uncited",
        "thread-memory-inspector",
        None,
        "What was saved earlier in this project?",
        "Earlier answer without any applied memory citations.",
    );
    let mut cited = timeline_turn(
        "turn-memory-cited",
        "thread-memory-inspector",
        Some("turn-memory-uncited"),
        "Which memories were applied to this answer?",
        "The answer applied a saved fact, a general memory, a past conversation summary and profile instructions.",
    );
    cited.memory_citations = vec![
        MemoryCitation {
            memory_id: "fact-editor".to_owned(),
            bucket: MemoryBucket::SavedMemory,
            summary: "Primary code editor is Zed.".to_owned(),
            confidence: 0.96,
        },
        MemoryCitation {
            memory_id: "fact-units".to_owned(),
            bucket: MemoryBucket::GeneralMemory,
            summary: "Prefers metric units for distances.".to_owned(),
            confidence: 0.9,
        },
        MemoryCitation {
            memory_id: "epi_sources".to_owned(),
            bucket: MemoryBucket::PastConversation,
            summary: "Earlier session compared citation drawers.".to_owned(),
            confidence: 0.84,
        },
        MemoryCitation {
            memory_id: "profile:tone".to_owned(),
            bucket: MemoryBucket::CustomInstructions,
            summary: "Lead with code and keep answers concise.".to_owned(),
            confidence: 0.99,
        },
    ];
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![uncited, cited],
        active_path_turn_ids: vec![
            "turn-memory-uncited".to_owned(),
            "turn-memory-cited".to_owned(),
        ],
    };
    let inspector_snapshot = MemoryInspectorSnapshot {
        project_id: Some("project-1".to_owned()),
        profile: UserProfile {
            user_id: "local".to_owned(),
            custom_instructions: "Lead with code and keep answers concise.".to_owned(),
            expertise_map: BTreeMap::from([
                ("rust".to_owned(), ExpertiseLevel::Expert),
                ("typescript".to_owned(), ExpertiseLevel::Intermediate),
            ]),
            style_preferences: StylePreferences {
                conciseness: Conciseness::Terse,
                code_first: true,
                tone: "direct".to_owned(),
                units: UnitSystem::Metric,
            },
            updated_at: "2026-12-16T09:30:00.000Z".to_owned(),
        },
        facts: vec![
            TemporalFact {
                id: "fact-editor".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                bucket: FactBucket::SavedMemory,
                entity: "primary_editor".to_owned(),
                statement: "Primary code editor is Zed.".to_owned(),
                confidence: 0.96,
                valid_from: "2026-12-10T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: Some("turn-memory-uncited".to_owned()),
                pinned: true,
            },
            TemporalFact {
                id: "fact-units".to_owned(),
                user_id: "local".to_owned(),
                project_id: None,
                bucket: FactBucket::GeneralMemory,
                entity: "units".to_owned(),
                statement: "Prefers metric units for distances.".to_owned(),
                confidence: 0.9,
                valid_from: "2026-12-11T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: None,
                pinned: false,
            },
            TemporalFact {
                id: "fact-old-editor".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                bucket: FactBucket::SavedMemory,
                entity: "primary_editor".to_owned(),
                statement: "Primary code editor was VS Code.".to_owned(),
                confidence: 0.6,
                valid_from: "2026-12-01T09:00:00.000Z".to_owned(),
                valid_to: Some("2026-12-10T09:00:00.000Z".to_owned()),
                superseded_by_id: Some("fact-editor".to_owned()),
                source_turn_id: None,
                pinned: false,
            },
        ],
        episodes: vec![EpisodicSummaryMeta {
            id: "epi_sources".to_owned(),
            user_id: "local".to_owned(),
            project_id: Some("project-1".to_owned()),
            thread_id: "thread-memory-uncited".to_owned(),
            topic_tags: vec!["citations".to_owned(), "sources".to_owned()],
            summary: "Earlier session compared citation drawers and source highlights.".to_owned(),
            created_at: "2026-12-15T12:00:00.000Z".to_owned(),
        }],
        feedback: Vec::new(),
    };
    let scope_key = "project:project-1".to_owned();
    let memory_facts = MemoryFactsUi::ready(scope_key.clone(), &inspector_snapshot.profile);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![anvil, recall]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-memory-inspector".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        memory_inspector: MemoryInspectorUi::ready(
            scope_key,
            inspector_snapshot,
            Some("fact-editor".to_owned()),
            Some("turn-memory-cited".to_owned()),
        ),
        memory_facts,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic profile and temporal fact editing scene: a project-scoped inspector with the
/// profile editor open, the scoped new-fact form populated, an inline fact statement editor and
/// a confirmed delete step on an archived fact. Makes zero network requests and preserves
/// `state.math` and `state.runtime`.
pub fn facts(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let anvil = sidebar_project("project-1", "Anvil");
    let recall = sidebar_project("project-2", "Recall");
    let thread = sidebar_thread(
        "thread-facts",
        "Profile and fact editing review",
        Some("project-1"),
        Some("turn-facts-1"),
        "2026-12-16T10:00:00.000Z",
    );
    let turn = timeline_turn(
        "turn-facts-1",
        "thread-facts",
        None,
        "Which profile and temporal facts can be edited?",
        "Profile instructions, style, expertise and temporal facts are editable in the memory inspector.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-facts-1".to_owned()],
    };
    let inspector_snapshot = MemoryInspectorSnapshot {
        project_id: Some("project-1".to_owned()),
        profile: UserProfile {
            user_id: "local".to_owned(),
            custom_instructions: "Lead with code and keep answers concise.".to_owned(),
            expertise_map: BTreeMap::from([
                ("rust".to_owned(), ExpertiseLevel::Expert),
                ("typescript".to_owned(), ExpertiseLevel::Intermediate),
            ]),
            style_preferences: StylePreferences {
                conciseness: Conciseness::Terse,
                code_first: true,
                tone: "direct".to_owned(),
                units: UnitSystem::Metric,
            },
            updated_at: "2026-12-16T09:30:00.000Z".to_owned(),
        },
        facts: vec![
            TemporalFact {
                id: "fact-editor".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                bucket: FactBucket::SavedMemory,
                entity: "primary_editor".to_owned(),
                statement: "Primary code editor is Zed.".to_owned(),
                confidence: 0.96,
                valid_from: "2026-12-10T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: Some("turn-facts-1".to_owned()),
                pinned: true,
            },
            TemporalFact {
                id: "fact-shell".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                bucket: FactBucket::GeneralMemory,
                entity: "preferred_shell".to_owned(),
                statement: "Uses PowerShell 5.1 for Windows scripts.".to_owned(),
                confidence: 0.9,
                valid_from: "2026-12-11T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: None,
                pinned: false,
            },
            TemporalFact {
                id: "fact-archived".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                bucket: FactBucket::SavedMemory,
                entity: "primary_editor".to_owned(),
                statement: "Primary code editor was VS Code.".to_owned(),
                confidence: 0.6,
                valid_from: "2026-12-01T09:00:00.000Z".to_owned(),
                valid_to: Some("2026-12-10T09:00:00.000Z".to_owned()),
                superseded_by_id: None,
                source_turn_id: None,
                pinned: false,
            },
            TemporalFact {
                id: "fact-units".to_owned(),
                user_id: "local".to_owned(),
                project_id: None,
                bucket: FactBucket::GeneralMemory,
                entity: "units".to_owned(),
                statement: "Prefers metric units for distances.".to_owned(),
                confidence: 0.9,
                valid_from: "2026-12-11T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: None,
                pinned: false,
            },
        ],
        episodes: vec![EpisodicSummaryMeta {
            id: "epi_facts".to_owned(),
            user_id: "local".to_owned(),
            project_id: Some("project-1".to_owned()),
            thread_id: "thread-facts".to_owned(),
            topic_tags: vec!["profile".to_owned(), "facts".to_owned()],
            summary: "Earlier session reviewed profile and temporal fact editing.".to_owned(),
            created_at: "2026-12-15T12:00:00.000Z".to_owned(),
        }],
        feedback: Vec::new(),
    };
    let scope_key = "project:project-1".to_owned();
    let mut memory_facts = MemoryFactsUi::ready(scope_key.clone(), &inspector_snapshot.profile);
    memory_facts.profile_editing = true;
    memory_facts.new_fact_open = true;
    memory_facts.new_entity.replace_text("preferred_shell");
    memory_facts
        .new_statement
        .replace_text("Uses PowerShell 5.1 for scripts.");
    memory_facts.new_bucket = FactBucket::GeneralMemory;
    memory_facts.new_pinned = true;
    memory_facts.editing_fact_id = Some("fact-editor".to_owned());
    memory_facts
        .editing_statement
        .replace_text("Primary code editor is Zed.");
    memory_facts.confirming_delete_fact_id = Some("fact-archived".to_owned());
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![anvil, recall]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-facts".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        memory_inspector: MemoryInspectorUi::ready(
            scope_key,
            inspector_snapshot,
            Some("fact-editor".to_owned()),
            Some("turn-facts-1".to_owned()),
        ),
        memory_facts,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic episode deletion and feedback scene: a project-scoped inspector with a
/// confirmed episode deletion step, all four feedback verdicts on cited memories, an active
/// feedback draft with a note targeting a deleted episode, saved feedback on another citation,
/// and a historic citation whose episode target is missing. Zero network requests.
pub fn feedback(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let anvil = sidebar_project("project-1", "Anvil");
    let recall = sidebar_project("project-2", "Recall");
    let thread = sidebar_thread(
        "thread-feedback",
        "Episode and feedback review",
        Some("project-1"),
        Some("turn-feedback-cited"),
        "2026-12-16T10:00:00.000Z",
    );
    let earlier = timeline_turn(
        "turn-feedback-earlier",
        "thread-feedback",
        None,
        "What did the earlier session cover?",
        "An earlier answer without applied memory.",
    );
    let mut cited = timeline_turn(
        "turn-feedback-cited",
        "thread-feedback",
        Some("turn-feedback-earlier"),
        "Which memories were applied and how can I correct them?",
        "The answer applied a saved fact, a past conversation episode and a general memory. Feedback settles against the original cited IDs.",
    );
    cited.memory_citations = vec![
        MemoryCitation {
            memory_id: "fact-editor".to_owned(),
            bucket: MemoryBucket::SavedMemory,
            summary: "Primary code editor is Zed.".to_owned(),
            confidence: 0.96,
        },
        MemoryCitation {
            memory_id: "epi_removed".to_owned(),
            bucket: MemoryBucket::PastConversation,
            summary: "Earlier session about deleted episodes.".to_owned(),
            confidence: 0.82,
        },
        MemoryCitation {
            memory_id: "fact-units".to_owned(),
            bucket: MemoryBucket::GeneralMemory,
            summary: "Prefers metric units for distances.".to_owned(),
            confidence: 0.9,
        },
    ];
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![earlier, cited],
        active_path_turn_ids: vec![
            "turn-feedback-earlier".to_owned(),
            "turn-feedback-cited".to_owned(),
        ],
    };
    let inspector_snapshot = MemoryInspectorSnapshot {
        project_id: Some("project-1".to_owned()),
        profile: UserProfile {
            user_id: "local".to_owned(),
            custom_instructions: "Lead with code and keep answers concise.".to_owned(),
            expertise_map: BTreeMap::from([("rust".to_owned(), ExpertiseLevel::Expert)]),
            style_preferences: StylePreferences {
                conciseness: Conciseness::Terse,
                code_first: true,
                tone: "direct".to_owned(),
                units: UnitSystem::Metric,
            },
            updated_at: "2026-12-16T09:30:00.000Z".to_owned(),
        },
        facts: vec![
            TemporalFact {
                id: "fact-editor".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                bucket: FactBucket::SavedMemory,
                entity: "primary_editor".to_owned(),
                statement: "Primary code editor is Zed.".to_owned(),
                confidence: 0.96,
                valid_from: "2026-12-10T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: Some("turn-feedback-earlier".to_owned()),
                pinned: true,
            },
            TemporalFact {
                id: "fact-units".to_owned(),
                user_id: "local".to_owned(),
                project_id: None,
                bucket: FactBucket::GeneralMemory,
                entity: "units".to_owned(),
                statement: "Prefers metric units for distances.".to_owned(),
                confidence: 0.9,
                valid_from: "2026-12-11T09:00:00.000Z".to_owned(),
                valid_to: None,
                superseded_by_id: None,
                source_turn_id: None,
                pinned: false,
            },
        ],
        episodes: vec![
            EpisodicSummaryMeta {
                id: "epi_keep".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                thread_id: "thread-feedback".to_owned(),
                topic_tags: vec!["palette".to_owned(), "theme".to_owned()],
                summary: "Kept episode about the Anvil palette review.".to_owned(),
                created_at: "2026-12-14T12:00:00.000Z".to_owned(),
            },
            EpisodicSummaryMeta {
                id: "epi_delete".to_owned(),
                user_id: "local".to_owned(),
                project_id: Some("project-1".to_owned()),
                thread_id: "thread-feedback".to_owned(),
                topic_tags: vec!["cleanup".to_owned()],
                summary: "Episode queued for confirmed deletion.".to_owned(),
                created_at: "2026-12-15T12:00:00.000Z".to_owned(),
            },
        ],
        feedback: vec![MemoryFeedback {
            id: "fb-feedback-scene-1".to_owned(),
            user_id: "local".to_owned(),
            memory_id: "fact-editor".to_owned(),
            turn_id: Some("turn-feedback-cited".to_owned()),
            verdict: MemoryFeedbackVerdict::Helpful,
            note: Some("Explained the editor choice.".to_owned()),
            created_at: "2026-12-16T10:05:00.000Z".to_owned(),
        }],
    };
    let scope_key = "project:project-1".to_owned();
    let memory_facts = MemoryFactsUi::ready(scope_key.clone(), &inspector_snapshot.profile);
    let mut memory_manage = MemoryManageUi {
        confirming_delete_episode_id: Some("epi_delete".to_owned()),
        feedback_target: Some(FeedbackTarget {
            scope_key: scope_key.clone(),
            memory_id: "epi_removed".to_owned(),
            turn_id: Some("turn-feedback-cited".to_owned()),
        }),
        feedback_verdict: Some(MemoryFeedbackVerdict::Wrong),
        ..MemoryManageUi::default()
    };
    memory_manage
        .feedback_note
        .replace_text("This episode is gone, but feedback still targets epi_removed.");
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![anvil, recall]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-feedback".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        memory_inspector: MemoryInspectorUi::ready(
            scope_key,
            inspector_snapshot,
            Some("epi_removed".to_owned()),
            Some("turn-feedback-cited".to_owned()),
        ),
        memory_facts,
        memory_manage,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic attachment-input scene (07.02): the composer holds a draft
/// with four staged files bound to its scope — two ready `notes.txt` files
/// with duplicate filenames but distinct local IDs/records, one still
/// uploading `café-data.csv`, and one `big.bin` rejected over the 20 MiB cap.
/// Isolated from network and persistence and preserves `state.math`/`runtime`.
pub fn upload(state: &mut AppState) {
    use crate::uploads::{AttachmentStageStatus, StagedAttachment};

    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let thread = sidebar_thread(
        "thread-upload",
        "Attachment input review",
        Some("project-1"),
        Some("turn-upload-1"),
        "2026-12-17T10:00:00.000Z",
    );
    let turn = timeline_turn(
        "turn-upload-1",
        "thread-upload",
        None,
        "Summarize the attached notes.",
        "Picker and dropped files stage with per-file progress before sending.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-upload-1".to_owned()],
    };
    let draft_key = draft_key_for(&server_origin, Some("thread-upload"), None);
    let record =
        |id: &str, filename: &str, size_bytes: u64| anvil_client::protocol::api::AttachmentRecord {
            id: id.to_owned(),
            thread_id: Some("thread-upload".to_owned()),
            turn_id: None,
            filename: filename.to_owned(),
            mime_type: "text/plain".to_owned(),
            size_bytes,
            kind: anvil_client::protocol::api::AttachmentKind::Text,
            created_at: "2026-12-17T10:00:00.000Z".to_owned(),
        };
    let staged = |local_id: &str,
                  filename: &str,
                  mime_type: &str,
                  size_bytes: u64,
                  status: AttachmentStageStatus,
                  record: Option<anvil_client::protocol::api::AttachmentRecord>,
                  error: Option<&str>|
     -> StagedAttachment {
        StagedAttachment {
            local_id: local_id.to_owned(),
            draft_key: draft_key.clone(),
            thread_id: Some("thread-upload".to_owned()),
            path: std::path::PathBuf::from(filename),
            filename: filename.to_owned(),
            mime_type: mime_type.to_owned(),
            size_bytes,
            status,
            record,
            error: error.map(str::to_owned),
            removing: false,
            delete_error: None,
        }
    };
    let entries = vec![
        staged(
            "local-att-1",
            "notes.txt",
            "text/plain",
            12,
            AttachmentStageStatus::Ready,
            Some(record("att-upload-1", "notes.txt", 12)),
            None,
        ),
        staged(
            "local-att-2",
            "notes.txt",
            "text/plain",
            34,
            AttachmentStageStatus::Ready,
            Some(record("att-upload-2", "notes.txt", 34)),
            None,
        ),
        staged(
            "local-att-3",
            "café-data.csv",
            "text/csv",
            2048,
            AttachmentStageStatus::Uploading,
            None,
            None,
        ),
        staged(
            "local-att-4",
            "big.bin",
            "application/octet-stream",
            0,
            AttachmentStageStatus::Error,
            None,
            Some("big.bin exceeds the 20 MiB limit"),
        ),
    ];
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-upload-draft",
                "Draft starter ideas",
                Some("project-1"),
                None,
                "2026-12-17T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-upload".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        scoped_drafts: HashMap::from([(
            draft_key.clone(),
            "Summarize the attached notes and the CSV.".to_owned(),
        )]),
        draft: rune::TextEdit::new("Summarize the attached notes and the CSV."),
        staged_attachments: HashMap::from([(draft_key, entries)]),
        next_local_attachment_id: 4,
        local_date: LocalDate::new(2026, 12, 17, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic chip-management scene (07.03): the `upload` composer with
/// the second ready record already linked to a turn (remove disabled, linked
/// error shown) and one ready unlinked record whose removal failed
/// (`Could not remove…`). Together with the uploading and rejected chips
/// from `upload`, the capture shows every chip state and action. Isolated
/// from network and persistence; Send stays disabled while the uploading
/// chip is unresolved.
pub fn staging(state: &mut AppState) {
    upload(state);
    let draft_key = state.draft_key();
    if let Some(entries) = state.staged_attachments.get_mut(&draft_key) {
        // Index 1: ready but committed to turn-upload-1 — never deletable.
        if let Some(linked) = entries.get_mut(1) {
            if let Some(record) = linked.record.as_mut() {
                record.turn_id = Some("turn-upload-1".to_owned());
            }
            linked.delete_error = Some("Already linked to a turn; it cannot be removed".to_owned());
        }
        // Index 0: ready unlinked record whose cleanup already failed once.
        if let Some(failed) = entries.get_mut(0) {
            failed.delete_error = Some("Could not remove: connection dropped".to_owned());
        }
    }
}

/// Deterministic sent-attachments scene (07.04): the `upload` composer (one
/// ready chip still staged for the next message) under a saved turn carrying
/// two stored attachments — metadata rendered once with filename, size and
/// MIME type plus an explicit Download action per file. Isolated from
/// network and persistence; no bytes are fetched for the capture.
pub fn attachments(state: &mut AppState) {
    upload(state);
    let saved =
        |id: &str, filename: &str, mime_type: &str, size_bytes: u64, kind: AttachmentKind| {
            AttachmentRecord {
                id: id.to_owned(),
                thread_id: Some("thread-upload".to_owned()),
                turn_id: Some("turn-upload-1".to_owned()),
                filename: filename.to_owned(),
                mime_type: mime_type.to_owned(),
                size_bytes,
                kind,
                created_at: "2026-12-17T10:00:05.000Z".to_owned(),
            }
        };
    if let Some(snapshot) = state.selected_snapshot.as_mut() {
        for turn in &mut snapshot.turns {
            if turn.id == "turn-upload-1" {
                turn.attachments = vec![
                    saved(
                        "att-saved-notes",
                        "notes.txt",
                        "text/plain",
                        12,
                        AttachmentKind::Text,
                    ),
                    saved(
                        "att-saved-budget",
                        "budget.csv",
                        "text/csv",
                        2048,
                        AttachmentKind::Csv,
                    ),
                ];
            }
        }
    }
}

/// Deterministic artifact-card scene (08.02): a saved completed turn with two
/// completed artifacts (a chart and an inert HTML artifact) plus an unlabeled
/// artifact item with missing metadata, followed by a live failed turn whose
/// artifact item was aborted midway. Isolated from network and persistence;
/// preserves the configured `MathClient`/runtime handles and marks its terminal
/// live turn refresh as handled.
pub fn artifacts(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-artifacts",
        "Artifact cards review",
        Some("project-1"),
        Some("turn-artifacts-live"),
        "2026-12-18T10:00:00.000Z",
    );
    let artifact_item = |id: &str,
                         turn_id: &str,
                         seq: u32,
                         artifact_id: Option<&str>,
                         mime_type: Option<&str>,
                         title: Option<&str>,
                         content: &str| {
        TurnItemRecord {
            id: id.to_owned(),
            turn_id: turn_id.to_owned(),
            seq,
            role: ItemDisplayRole::Keep,
            kind: TurnItemKind::Artifact,
            content: TurnItemContent {
                text: content.to_owned(),
                summary_index: None,
                artifact_id: artifact_id.map(str::to_owned),
                mime_type: mime_type.map(str::to_owned),
                title: title.map(str::to_owned),
            },
            created_at: "2026-12-18T10:00:04.000Z".to_owned(),
        }
    };
    let saved_turn_id = "turn-artifacts-saved";
    let saved = TurnRecord {
        id: saved_turn_id.to_owned(),
        thread_id: "thread-artifacts".to_owned(),
        parent_turn_id: None,
        client_message_id: "client-artifacts-saved".to_owned(),
        user_text: "Build a quarterly spend chart and a release dashboard.".to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:05.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-artifacts-user",
                saved_turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Build a quarterly spend chart and a release dashboard.",
            ),
            sidebar_item(
                "item-artifacts-answer",
                saved_turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                "Here are the completed artifacts.",
            ),
            artifact_item(
                "item-artifacts-spend",
                saved_turn_id,
                3,
                Some("art-spend"),
                Some("application/vnd.anvil.chart+json"),
                Some("Quarterly Spend"),
                "{\"type\":\"bar\",\"title\":\"Quarterly Spend\",\"xKey\":\"quarter\",\"data\":[{\"quarter\":\"Q1\",\"spend\":1200},{\"quarter\":\"Q2\",\"spend\":1750}]}",
            ),
            artifact_item(
                "item-artifacts-dashboard",
                saved_turn_id,
                4,
                Some("art-dashboard"),
                Some("text/html"),
                Some("Release Dashboard"),
                "<div class=\"dashboard\"><h1>Release Health</h1><p>All systems nominal.</p></div>",
            ),
            artifact_item(
                "item-artifacts-unlabeled",
                saved_turn_id,
                5,
                None,
                None,
                None,
                "unlabeled artifact payload",
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec![saved_turn_id.to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-artifacts",
        "Start a draft chart before the stream drops.",
        "opencode-go/deepseek-v4.1-flash",
    );
    let events = br#"data: {"type":"turn/started","threadId":"thread-artifacts","turnId":"turn-artifacts-live","clientMessageId":"msg-artifacts-live","resolvedModelId":"opencode-go/deepseek-v4.1-flash","route":{"taskType":"math_data","effort":"grounded","answerShape":"artifact","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"profile_only","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-artifacts","turnId":"turn-artifacts-live","itemId":"item-artifacts-live","role":"keep","itemKind":"artifact"}

data: {"type":"item/artifact/delta","threadId":"thread-artifacts","turnId":"turn-artifacts-live","itemId":"item-artifacts-live","artifactId":"art-live-draft","mimeType":"application/vnd.anvil.chart+json","title":"Draft chart","delta":"{\"type\":\"bar\",\"data\":[{\"label\":\"Q1\","}

data: {"type":"turn/completed","threadId":"thread-artifacts","turnId":"turn-artifacts-live","status":"failed","error":{"code":"stream_error","message":"Stream interrupted before the artifact finished.","retryable":true}}

"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("artifacts scene fixture must parse");
    let mut seq = 0u64;
    for event in decoded {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-artifacts", seq, &event);
    }
    for _ in 0..256 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-artifacts".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        completed_refresh_turns: HashMap::from([(
            "thread-artifacts".to_owned(),
            "turn-artifacts-live".to_owned(),
        )]),
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    // Keep the review capture anchored at the top so the completed saved turn is visible.
    let scope = state.timeline_scope();
    state.timeline_scroll.set_at_bottom(&scope, false);
}

/// Deterministic native chart and sortable table scene (08.03): one saved completed turn with
/// bar (two series, negative/missing values, long labels), line (two series, long labels,
/// disabled sorting), area and pie (labeled table fallbacks), a mixed-type table and an invalid
/// JSON chart. Isolated from network and persistence; preserves `state.math`/`state.runtime`.
pub fn charts(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-charts",
        "Native chart views review",
        Some("project-1"),
        Some("turn-charts-saved"),
        "2026-12-18T10:00:00.000Z",
    );
    let artifact_item = |id: &str,
                         turn_id: &str,
                         seq: u32,
                         artifact_id: &str,
                         mime_type: &str,
                         title: &str,
                         content: &str| {
        TurnItemRecord {
            id: id.to_owned(),
            turn_id: turn_id.to_owned(),
            seq,
            role: ItemDisplayRole::Keep,
            kind: TurnItemKind::Artifact,
            content: TurnItemContent {
                text: content.to_owned(),
                summary_index: None,
                artifact_id: Some(artifact_id.to_owned()),
                mime_type: Some(mime_type.to_owned()),
                title: Some(title.to_owned()),
            },
            created_at: "2026-12-18T10:00:04.000Z".to_owned(),
        }
    };
    let saved_turn_id = "turn-charts-saved";
    let mime = "application/vnd.anvil.chart+json";
    let bar_content = r##"{"type":"bar","title":"Latency by release train","subtitle":"Lower is better","xLabel":"Release train","yLabel":"Milliseconds","xKey":"train","columns":[{"key":"train","label":"Release train"},{"key":"compute","label":"Compute","type":"number"},{"key":"network","label":"Network","type":"number"}],"series":[{"key":"compute","label":"Compute","color":"var(--brand)"},{"key":"network","label":"Network","color":"#38bdf8"}],"data":[{"train":"2026 Q1 Windows baseline build","compute":-12,"network":16},{"train":"2026 Q2 cached catalog refresh","compute":24,"network":30},{"train":"2026 Q3 background index warm","compute":null,"network":-4},{"train":"2026 Q4 short","compute":8,"network":0}],"sortable":true,"exportCsv":true}"##;
    let line_content = r#"{"type":"line","title":"Cached response trend","xKey":"day","columns":[{"key":"day","label":"Day"},{"key":"cached","label":"Cached seconds"},{"key":"uncached","label":"Uncached seconds"}],"series":[{"key":"cached","label":"Cached"},{"key":"uncached","label":"Uncached"}],"data":[{"day":"Mon 2026-12-14","cached":0.4,"uncached":1.2},{"day":"Tue 2026-12-15","cached":null,"uncached":0.9},{"day":"Wed 2026-12-16","cached":0.2,"uncached":null},{"day":"Thu 2026-12-17","cached":0.1,"uncached":-0.3}],"sortable":false,"showTable":false,"exportCsv":false}"#;
    let area_content = r#"{"type":"area","title":"Storage growth","xKey":"day","data":[{"day":"Mon","used":12},{"day":"Tue","used":18},{"day":"Wed","used":15}],"sortable":true}"#;
    let pie_content = r#"{"type":"pie","title":"Share split","data":[{"name":"Alpha","value":40},{"name":"Beta","value":60}],"sortable":true}"#;
    let table_content = r#"{"type":"table","title":"Mixed cells","columns":[{"key":"item","label":"Item"},{"key":"cost","label":"Cost, USD","type":"currency"},{"key":"rate","label":"Rate","type":"percent"},{"key":"note","label":"Note"}],"rows":[{"item":"Alpha","cost":1200,"rate":0.125,"note":null},{"item":"Beta, Inc.","cost":"$1,450.50","rate":"12.5%","note":true},{"item":"Gamma \"quoted\"","cost":0,"rate":"n/a","note":"line1\nline2"}],"sortable":false,"exportCsv":true}"#;
    let invalid_content = r#"{"type":"bar","data":[{"label":"Q1","#;
    let saved = TurnRecord {
        id: saved_turn_id.to_owned(),
        thread_id: "thread-charts".to_owned(),
        parent_turn_id: None,
        client_message_id: "client-charts-saved".to_owned(),
        user_text: "Render every chart type with native views and sortable tables.".to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:05.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-charts-user",
                saved_turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Render every chart type with native views and sortable tables.",
            ),
            sidebar_item(
                "item-charts-answer",
                saved_turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                "Here are the chart and table artifacts.",
            ),
            artifact_item(
                "item-charts-bar",
                saved_turn_id,
                3,
                "art-chart-bar",
                mime,
                "Latency by release train",
                bar_content,
            ),
            artifact_item(
                "item-charts-line",
                saved_turn_id,
                4,
                "art-chart-line",
                mime,
                "Cached response trend",
                line_content,
            ),
            artifact_item(
                "item-charts-area",
                saved_turn_id,
                5,
                "art-chart-area",
                mime,
                "Storage growth",
                area_content,
            ),
            artifact_item(
                "item-charts-pie",
                saved_turn_id,
                6,
                "art-chart-pie",
                mime,
                "Share split",
                pie_content,
            ),
            artifact_item(
                "item-charts-table",
                saved_turn_id,
                7,
                "art-chart-table",
                mime,
                "Mixed cells",
                table_content,
            ),
            artifact_item(
                "item-charts-invalid",
                saved_turn_id,
                8,
                "art-chart-invalid",
                mime,
                "Broken chart",
                invalid_content,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec![saved_turn_id.to_owned()],
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-charts".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    // Keep the review capture anchored at the top so the native charts are visible.
    let scope = state.timeline_scope();
    state.timeline_scroll.set_at_bottom(&scope, false);
}

/// Deterministic SVG preview and export scene (08.04): one saved completed turn
/// with a safe local static SVG, malformed markup, active markup (event handler
/// and script) and an external resource attempt. Safe SVG renders locally;
/// rejected inputs keep their exact inert source visible and copyable, and all
/// completed cards expose save-dialog export controls. Isolated from network
/// and persistence; preserves `state.math`/`state.runtime`.
pub fn svg(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-svg",
        "SVG preview and export review",
        Some("project-1"),
        Some("turn-svg-export"),
        "2026-12-18T10:00:00.000Z",
    );
    let svg_item =
        |id: &str, turn_id: &str, seq: u32, artifact_id: &str, title: &str, content: &str| {
            TurnItemRecord {
                id: id.to_owned(),
                turn_id: turn_id.to_owned(),
                seq,
                role: ItemDisplayRole::Keep,
                kind: TurnItemKind::Artifact,
                content: TurnItemContent {
                    text: content.to_owned(),
                    summary_index: None,
                    artifact_id: Some(artifact_id.to_owned()),
                    mime_type: Some("image/svg+xml".to_owned()),
                    title: Some(title.to_owned()),
                },
                created_at: "2026-12-18T10:00:04.000Z".to_owned(),
            }
        };
    let safe_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 120" width="320" height="120">
  <defs>
    <linearGradient id="sky" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0" stop-color="#245cb4"/>
      <stop offset="1" stop-color="#38bdf8"/>
    </linearGradient>
  </defs>
  <rect x="0" y="0" width="320" height="120" rx="12" fill="#f8fafc"/>
  <rect x="18" y="22" width="84" height="76" rx="8" fill="url(#sky)"/>
  <circle cx="150" cy="60" r="32" fill="#34d399"/>
  <path d="M200 88 L238 26 L276 88 Z" fill="#fb7185"/>
  <line x1="18" y1="104" x2="302" y2="104" stroke="#171717" stroke-width="2"/>
</svg>"##;
    let malformed_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="20" height="20""##;
    let active_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" onload="alert(1)"><script>window.__anvil_executed = true;</script><rect width="32" height="32" fill="#245cb4"/></svg>"##;
    let external_svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><image href="https://example.invalid/tracker.png" width="32" height="32"/><rect width="16" height="16" fill="#34d399"/></svg>"##;
    let saved_turn_id = "turn-svg-export";
    let saved = TurnRecord {
        id: saved_turn_id.to_owned(),
        thread_id: "thread-svg".to_owned(),
        parent_turn_id: None,
        client_message_id: "client-svg-export".to_owned(),
        user_text: "Render a local SVG diagram and test unsafe SVG fallbacks.".to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:05.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-svg-user",
                saved_turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Render a local SVG diagram and test unsafe SVG fallbacks.",
            ),
            sidebar_item(
                "item-svg-answer",
                saved_turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                "Here are the static SVG previews and safe source fallbacks.",
            ),
            svg_item(
                "item-svg-safe",
                saved_turn_id,
                3,
                "art-svg-safe",
                "Release Metrics Diagram",
                safe_svg,
            ),
            svg_item(
                "item-svg-malformed",
                saved_turn_id,
                4,
                "art-svg-malformed",
                "Broken Vector",
                malformed_svg,
            ),
            svg_item(
                "item-svg-active",
                saved_turn_id,
                5,
                "art-svg-active",
                "Active Markup Attempt",
                active_svg,
            ),
            svg_item(
                "item-svg-external",
                saved_turn_id,
                6,
                "art-svg-external",
                "External Resource Attempt",
                external_svg,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec![saved_turn_id.to_owned()],
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-svg".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    // Keep the review capture anchored at the top so the safe SVG preview is visible.
    let scope = state.timeline_scope();
    state.timeline_scroll.set_at_bottom(&scope, false);
}

/// Deterministic safe HTML handoff scene (08.05): one saved completed turn with
/// benign HTML fixtures containing inline scripts, a malformed head and external
/// references, plus a failed saved turn whose incomplete HTML artifact stays
/// inert. Completed HTML renders only as inert syntax-highlighted selectable
/// source with exact copy and explicit Export .html; no browser/webview opens
/// and no network requests are made. Isolated from network and persistence;
/// preserves `state.math`/`state.runtime`.
pub fn html(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-html",
        "Safe HTML handoff review",
        Some("project-1"),
        Some("turn-html-incomplete"),
        "2026-12-18T10:00:00.000Z",
    );
    let html_item =
        |id: &str, turn_id: &str, seq: u32, artifact_id: &str, title: &str, content: &str| {
            TurnItemRecord {
                id: id.to_owned(),
                turn_id: turn_id.to_owned(),
                seq,
                role: ItemDisplayRole::Keep,
                kind: TurnItemKind::Artifact,
                content: TurnItemContent {
                    text: content.to_owned(),
                    summary_index: None,
                    artifact_id: Some(artifact_id.to_owned()),
                    mime_type: Some("text/html".to_owned()),
                    title: Some(title.to_owned()),
                },
                created_at: "2026-12-18T10:00:04.000Z".to_owned(),
            }
        };
    let inline_script_html = r#"<!doctype html>
<html lang="en">
<head>
  <title>Release Checklist</title>
  <script>window.__anvil_html_executed = true;</script>
</head>
<body>
  <h1>Release Checklist</h1>
  <p>Inline script fixture stays inert.</p>
  <script>document.body.setAttribute("data-ran", "yes");</script>
</body>
</html>"#;
    let malformed_head_html = r#"<!doctype html>
<html>
<head>
  <title>Unclosed Head Demo
  <meta name="viewport" content="width=device-width">
<body>
  <h1>Unclosed head still stays inert</h1>
  <style>body { background: #fee; }</style>
</body>
</html>"#;
    let external_reference_html = r#"<!doctype html>
<html>
<head>
  <title>External Assets</title>
  <link rel="stylesheet" href="https://example.invalid/tracker.css">
  <script src="https://example.invalid/tracker.js"></script>
</head>
<body>
  <h1>External assets</h1>
  <img src="https://example.invalid/pixel.png" alt="tracking pixel">
  <a href="https://example.invalid/docs">External docs</a>
</body>
</html>"#;
    let incomplete_html = r#"<section class="draft"><h1>Partial HTML draft</h1>"#;

    let saved_turn_id = "turn-html-complete";
    let saved = TurnRecord {
        id: saved_turn_id.to_owned(),
        thread_id: "thread-html".to_owned(),
        parent_turn_id: None,
        client_message_id: "client-html-complete".to_owned(),
        user_text:
            "Build benign HTML artifacts with scripts, a malformed head and external references."
                .to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:05.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-html-user",
                saved_turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Build benign HTML artifacts with scripts, a malformed head and external references.",
            ),
            sidebar_item(
                "item-html-answer",
                saved_turn_id,
                2,
                ItemDisplayRole::Bubble,
                TurnItemKind::AgentMessage,
                "Completed HTML artifacts stay inert in desktop; review the highlighted source or export the file.",
            ),
            html_item(
                "item-html-inline",
                saved_turn_id,
                3,
                "art-html-inline",
                "Release Checklist",
                inline_script_html,
            ),
            html_item(
                "item-html-malformed",
                saved_turn_id,
                4,
                "art-html-malformed",
                "Unclosed Head Demo",
                malformed_head_html,
            ),
            html_item(
                "item-html-external",
                saved_turn_id,
                5,
                "art-html-external",
                "External Assets",
                external_reference_html,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };

    let failed_turn_id = "turn-html-incomplete";
    let failed = TurnRecord {
        id: failed_turn_id.to_owned(),
        thread_id: "thread-html".to_owned(),
        parent_turn_id: Some(saved_turn_id.to_owned()),
        client_message_id: "client-html-incomplete".to_owned(),
        user_text: "Start a second HTML artifact that does not finish.".to_owned(),
        status: TurnStatus::Failed,
        route: None,
        model_id: "opencode-go/deepseek-v4.1-flash".to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-18T10:00:06.000Z".to_owned(),
        completed_at: Some("2026-12-18T10:00:07.000Z".to_owned()),
        items: vec![
            sidebar_item(
                "item-html-failed-user",
                failed_turn_id,
                1,
                ItemDisplayRole::Bubble,
                TurnItemKind::UserMessage,
                "Start a second HTML artifact that does not finish.",
            ),
            html_item(
                "item-html-incomplete",
                failed_turn_id,
                2,
                "art-html-incomplete",
                "Incomplete HTML Draft",
                incomplete_html,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    };
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved, failed],
        active_path_turn_ids: vec![saved_turn_id.to_owned(), failed_turn_id.to_owned()],
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-html".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
    // Keep the review capture anchored at the top so the completed HTML cards are visible.
    let scope = state.timeline_scope();
    state.timeline_scroll.set_at_bottom(&scope, false);
}

/// Deterministic MCP settings scene: the dialog is open over a usable workspace
/// with connected, disconnected, error and disabled server states plus a retained list after a
/// failed reload. Zero network requests are issued; an empty list renders the dedicated
/// none-configured state and is covered by `mcp_status` integration tests.
pub fn mcp(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-mcp-settings",
        "MCP server review",
        Some("project-1"),
        Some("turn-mcp-settings"),
        "2026-12-18T10:00:00.000Z",
    );
    let turn = timeline_turn(
        "turn-mcp-settings",
        "thread-mcp-settings",
        None,
        "Which MCP servers are available?",
        "The MCP settings dialog stays usable beside this conversation.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-mcp-settings".to_owned()],
    };
    let servers = vec![
        McpServerStatus {
            name: "filesystem".to_owned(),
            transport: McpTransport::Stdio,
            enabled: true,
            connected: true,
            trust: McpTrust::Ask,
            tool_count: 2,
            tools: vec!["read_file".to_owned(), "write_file".to_owned()],
            error: None,
        },
        McpServerStatus {
            name: "remote-docs".to_owned(),
            transport: McpTransport::Http,
            enabled: true,
            connected: false,
            trust: McpTrust::Auto,
            tool_count: 0,
            tools: Vec::new(),
            error: None,
        },
        McpServerStatus {
            name: "issue-tracker".to_owned(),
            transport: McpTransport::Http,
            enabled: true,
            connected: false,
            trust: McpTrust::Ask,
            tool_count: 0,
            tools: Vec::new(),
            error: Some("Connection refused: https://issues.example.test/mcp".to_owned()),
        },
        McpServerStatus {
            name: "paused-shell".to_owned(),
            transport: McpTransport::Stdio,
            enabled: false,
            connected: false,
            trust: McpTrust::Ask,
            tool_count: 0,
            tools: Vec::new(),
            error: None,
        },
    ];
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-mcp-settings".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        mcp_settings: McpSettingsUi {
            open: true,
            servers: Some(servers),
            status: LoadState::Failed(BackendError::new(
                "Could not reload MCP servers: mcp manager unavailable",
            )),
            request_generation: 1,
            trigger_scope: None,
            trigger_key: None,
        },
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic MCP settings scene: explicit enable/disable and ask/auto trust controls plus
/// explanatory copy, a pending trust change and a scoped failed-disable rollback state. Shares
/// the `mcp` workspace shell so the docked dialog stays usable beside chat with zero network.
pub fn mcp_settings(state: &mut AppState) {
    mcp(state);
    let servers = vec![
        McpServerStatus {
            name: "filesystem".to_owned(),
            transport: McpTransport::Stdio,
            enabled: true,
            connected: true,
            trust: McpTrust::Ask,
            tool_count: 2,
            tools: vec!["read_file".to_owned(), "write_file".to_owned()],
            error: None,
        },
        McpServerStatus {
            name: "remote-docs".to_owned(),
            transport: McpTransport::Http,
            enabled: true,
            connected: false,
            trust: McpTrust::Auto,
            tool_count: 0,
            tools: Vec::new(),
            error: None,
        },
        McpServerStatus {
            name: "paused-shell".to_owned(),
            transport: McpTransport::Stdio,
            enabled: true,
            connected: false,
            trust: McpTrust::Ask,
            tool_count: 0,
            tools: Vec::new(),
            error: None,
        },
        McpServerStatus {
            name: "issue-tracker".to_owned(),
            transport: McpTransport::Http,
            enabled: false,
            connected: false,
            trust: McpTrust::Ask,
            tool_count: 0,
            tools: Vec::new(),
            error: None,
        },
    ];
    state.mcp_settings = McpSettingsUi {
        open: true,
        servers: Some(servers),
        status: LoadState::Ready,
        request_generation: 1,
        trigger_scope: None,
        trigger_key: None,
    };
    state.pending_mcp_updates.insert(
        7,
        McpUpdateTarget {
            server: "remote-docs".to_owned(),
            field: McpUpdateField::Trust,
            request: UpdateMcpServerRequest {
                enabled: None,
                trust: Some(McpTrust::Ask),
            },
            generation: 1,
            order: 7,
        },
    );
    state.mcp_update_errors.insert(
        "paused-shell".to_owned(),
        "Could not update MCP server paused-shell: change rejected by server".to_owned(),
    );
}

/// Fixture device-flow code for the deterministic `copilot` scene. It is an obvious placeholder
/// credential that must never appear in the rendered tree, accessibility text or Debug output.
pub const COPILOT_SCENE_DEVICE_CODE: &str = "fixture-device-code-sentinel";

/// Deterministic GitHub Copilot scene: an active device flow over a usable workspace with
/// one-time user code, verification URI, instructions and polling status. Zero network or
/// browser-opener requests are issued; connected, disconnect and error states are verified by
/// `copilot` integration tests.
pub fn copilot(state: &mut AppState) {
    let math = state.math.clone();
    let now = state.runtime.now();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-copilot",
        "GitHub Copilot connection review",
        Some("project-1"),
        Some("turn-copilot"),
        "2026-12-18T11:00:00.000Z",
    );
    let turn = timeline_turn(
        "turn-copilot",
        "thread-copilot",
        None,
        "How do I connect GitHub Copilot?",
        "The Copilot connection dialog stays usable beside this conversation.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-copilot".to_owned()],
    };
    let auth = ProviderAuthStatus {
        provider: "github-copilot".to_owned(),
        connected: false,
        account_label: None,
        expires_at: None,
        error: None,
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-copilot".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        copilot: CopilotUi::scene_flow(
            auth,
            CopilotDeviceCode::new(COPILOT_SCENE_DEVICE_CODE),
            "ABCD-1234",
            "https://github.com/login/device",
            5.0,
            now + 900.0,
            now + 300.0,
        ),
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

fn quota_meter(
    percent: f64,
    status: ProviderUsageMeterStatus,
    resets_at: &str,
) -> ProviderUsageMeter {
    ProviderUsageMeter {
        status,
        percent,
        resets_at: resets_at.to_owned(),
    }
}

/// Deterministic provider usage scene: the settings dock is open over a usable
/// workspace with representative rolling, weekly and monthly meters showing
/// 0%, 100%, rate-limited, near/at-limit textual indications and reset times.
/// Zero network requests are issued; unavailable/error/invalid-time states are
/// covered by `quota` integration tests.
pub fn quota(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-quota",
        "Provider usage review",
        Some("project-1"),
        Some("turn-quota"),
        "2026-12-18T12:00:00.000Z",
    );
    let turn = timeline_turn(
        "turn-quota",
        "thread-quota",
        None,
        "How much of my provider usage is left?",
        "The provider usage dialog stays usable beside this conversation.",
    );
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn],
        active_path_turn_ids: vec!["turn-quota".to_owned()],
    };
    let summary = ProviderQuotaSummary {
        provider: "opencode-go".to_owned(),
        rolling: quota_meter(
            0.0,
            ProviderUsageMeterStatus::Ok,
            "2026-12-18T20:00:00.000Z",
        ),
        weekly: quota_meter(
            100.0,
            ProviderUsageMeterStatus::RateLimited,
            "2026-12-21T09:30:00.000Z",
        ),
        monthly: quota_meter(
            92.5,
            ProviderUsageMeterStatus::Ok,
            "2027-01-01T00:00:00.000Z",
        ),
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-quota".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        settings: SettingsUi::scene_ready(Some(summary)),
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic settings scene: the provider usage and settings dock open over a usable
/// workspace with quota ready, explicit appearance controls, text scale choices, reset
/// appearance and the validated server URL section. Makes zero network or persistence calls.
pub fn settings(state: &mut AppState) {
    quota(state);
    let active_origin = state
        .runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    state.preferences = crate::preferences::Preferences {
        theme: crate::preferences::ThemePreference::Light,
        text_scale_percent: crate::preferences::DEFAULT_TEXT_SCALE_PERCENT,
        server_url: Some(active_origin.clone()),
    };
    state.dark = false;
    state.preferences_store = crate::preferences::PreferencesStore::default();
    state.preferences_notice = None;
    state.server_url_input = rune::TextEdit::new(active_origin);
    state.server_switch_error = None;
}

/// Deterministic comparison scene: a nested saved answer kept visible in the split view beside
/// one streaming candidate with a resolved model escalation and a pending tool approval. Zero
/// network or persistence calls; preserves the configured `state.math` and `state.runtime` handles.
pub fn compare(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-compare",
        "Comparison review",
        Some("project-1"),
        Some("turn-compare-original"),
        "2026-12-18T13:00:00.000Z",
    );
    let root = timeline_turn(
        "turn-compare-root",
        "thread-compare",
        None,
        "Which local database should the desktop client use?",
        "SQLite remains the simplest local choice before comparing two answers.",
    );
    let mut original = timeline_turn(
        "turn-compare-original",
        "thread-compare",
        Some("turn-compare-root"),
        "Use bun:sqlite and focus the comparison on Windows.",
        "**Original answer:** bun:sqlite keeps the comparison focused on Windows backup and WAL behavior.",
    );
    original.model_id = "opencode-go/deepseek-v4.1-flash".to_owned();
    original.usage = Some(TokenUsage {
        input_tokens: 1280,
        output_tokens: 342,
        reasoning_tokens: Some(64),
        cached_input_tokens: None,
        total_tokens: 1686,
        cost_usd: None,
    });
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![root, original.clone()],
        active_path_turn_ids: vec![
            "turn-compare-root".to_owned(),
            "turn-compare-original".to_owned(),
        ],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-compare",
        "Use bun:sqlite and focus the comparison on Windows.",
        "opencode-go/glm-5",
    );
    let events = br#"data: {"type":"turn/started","threadId":"thread-compare","turnId":"turn-compare-candidate","clientMessageId":"msg-compare-candidate","resolvedModelId":"github-copilot/gpt-5.1","escalatedFromModelId":"opencode-go/glm-5","route":{"taskType":"quick_fact","effort":"grounded","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-compare","turnId":"turn-compare-candidate","itemId":"itm-compare-candidate-answer","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-compare","turnId":"turn-compare-candidate","itemId":"itm-compare-candidate-answer","delta":"The comparison candidate is streaming a Windows-focused bun:sqlite answer beside the saved original."}

data: {"type":"tool/approvalRequired","threadId":"thread-compare","turnId":"turn-compare-candidate","itemId":"itm-compare-candidate-tool","approvalId":"apr_scene_compare","server":"filesystem","toolName":"write_file","argsPreview":"{\"path\":\"comparison.md\"}","reason":"The candidate wants to write a comparison report."}

data: {"type":"turn/completed","threadId":"thread-compare","turnId":"turn-compare-candidate","status":"completed"}

"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("compare scene fixture must parse");
    let mut seq = 0u64;
    for event in decoded.into_iter().take(4) {
        seq = seq.saturating_add(1);
        turns.apply_event("thread-compare", seq, &event);
    }
    for _ in 0..256 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    let comparison = ComparisonUi {
        open: true,
        thread_id: Some("thread-compare".to_owned()),
        original_turn_id: Some("turn-compare-original".to_owned()),
        original_turn: Some(original),
        prior_active_leaf: Some("turn-compare-original".to_owned()),
        model_id: Some("opencode-go/glm-5".to_owned()),
        verify: false,
        phase: ComparisonPhase::Streaming,
        outcome: ComparisonOutcome::None,
        session: 1,
        request_id: None,
        revert_request_id: None,
        candidate_turn_id: Some("turn-compare-candidate".to_owned()),
        candidate_resolved_model_id: Some("github-copilot/gpt-5.1".to_owned()),
        candidate_escalated_from_model_id: Some("opencode-go/glm-5".to_owned()),
        client_message_id: Some("msg-compare-candidate".to_owned()),
        start_seq: 1,
        error: None,
        trigger_scope: None,
        trigger_key: None,
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-compare".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        running_thread_ids: HashSet::from(["thread-compare".to_owned()]),
        awaiting_approval_thread_ids: HashSet::from(["thread-compare".to_owned()]),
        comparison,
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic post-comparison result scene: the original branch is restored as the active leaf
/// while the completed candidate branch stays preserved, with explicit Keep original / Adopt
/// candidate controls. Zero network or persistence calls; preserves `state.math`/`state.runtime`.
pub fn adopt(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let thread = sidebar_thread(
        "thread-adopt",
        "Comparison result review",
        Some("project-1"),
        Some("turn-adopt-original"),
        "2026-12-18T14:00:00.000Z",
    );
    let root = timeline_turn(
        "turn-adopt-root",
        "thread-adopt",
        None,
        "Which local database should the Windows desktop client use?",
        "bun:sqlite remains the baseline for the local desktop client.",
    );
    let mut original = timeline_turn(
        "turn-adopt-original",
        "thread-adopt",
        Some("turn-adopt-root"),
        "Compare bun:sqlite WAL behavior with a reviewed candidate.",
        "**Original answer:** keep bun:sqlite WAL mode as the shipped default for Windows backup safety.",
    );
    original.model_id = "opencode-go/deepseek-v4.1-flash".to_owned();
    original.usage = Some(TokenUsage {
        input_tokens: 1280,
        output_tokens: 342,
        reasoning_tokens: Some(64),
        cached_input_tokens: None,
        total_tokens: 1686,
        cost_usd: None,
    });
    let mut candidate = timeline_turn(
        "turn-adopt-candidate",
        "thread-adopt",
        Some("turn-adopt-root"),
        "Compare bun:sqlite WAL behavior with a reviewed candidate.",
        "**Candidate answer:** completed comparison run with an alternative WAL checkpoint schedule.",
    );
    candidate.model_id = "github-copilot/gpt-5.1".to_owned();
    candidate.client_message_id = "desktop-adopt-candidate".to_owned();
    candidate.usage = Some(TokenUsage {
        input_tokens: 1234,
        output_tokens: 567,
        reasoning_tokens: Some(89),
        cached_input_tokens: None,
        total_tokens: 1801,
        cost_usd: None,
    });
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![root, original.clone(), candidate],
        active_path_turn_ids: vec![
            "turn-adopt-root".to_owned(),
            "turn-adopt-original".to_owned(),
        ],
    };
    let comparison = ComparisonUi {
        open: true,
        thread_id: Some("thread-adopt".to_owned()),
        original_turn_id: Some("turn-adopt-original".to_owned()),
        original_turn: Some(original),
        prior_active_leaf: Some("turn-adopt-original".to_owned()),
        model_id: Some("opencode-go/glm-5".to_owned()),
        verify: false,
        phase: ComparisonPhase::Completed,
        outcome: ComparisonOutcome::Restored,
        session: 1,
        request_id: None,
        revert_request_id: None,
        candidate_turn_id: Some("turn-adopt-candidate".to_owned()),
        candidate_resolved_model_id: Some("github-copilot/gpt-5.1".to_owned()),
        candidate_escalated_from_model_id: Some("opencode-go/glm-5".to_owned()),
        client_message_id: Some("desktop-adopt-candidate".to_owned()),
        start_seq: 1,
        error: None,
        trigger_scope: None,
        trigger_key: None,
    };
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![thread]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-adopt".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        comparison,
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Deterministic quick switcher scene: an open title search with duplicate and similar thread
/// titles, a selected result by stable ID, and zero network or persistence calls. Preserves the
/// configured `state.math` and `state.runtime` handles.
pub fn switcher(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let duplicate_a = sidebar_thread(
        "thread-switcher-bun-1",
        "Bun test runner upgrade notes",
        Some("project-1"),
        Some("turn-switcher-bun-1"),
        "2026-12-18T13:00:00.000Z",
    );
    let duplicate_b = sidebar_thread(
        "thread-switcher-bun-2",
        "Bun test runner upgrade notes",
        Some("project-1"),
        Some("turn-switcher-bun-2"),
        "2026-12-18T12:00:00.000Z",
    );
    let similar = sidebar_thread(
        "thread-switcher-bun-3",
        "Bun failure triage",
        Some("project-1"),
        Some("turn-switcher-bun-3"),
        "2026-12-18T11:00:00.000Z",
    );
    let other = sidebar_thread(
        "thread-switcher-other",
        "SQLite WAL checklist",
        Some("project-1"),
        Some("turn-switcher-other"),
        "2026-12-18T10:00:00.000Z",
    );
    let snapshot = sidebar_snapshot_for(duplicate_b.clone());
    let mut query = rune::TextEdit::new("bun");
    query.focused = true;
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![duplicate_a, duplicate_b, similar, other]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some("thread-switcher-bun-2".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        switcher: QuickSwitcherUi {
            open: true,
            query,
            selected_thread_id: Some("thread-switcher-bun-2".to_owned()),
            return_focus: Some(crate::views::composer::COMPOSER_INPUT_KEY.to_owned()),
            session: 1,
        },
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Text fixture shared by the `long-chat` scene and the performance integration target.
/// It deliberately uses a tiny line-oriented format so the desktop crate needs no new
/// serialization dependency for benchmark data.
const LONG_CHAT_FIXTURE_TEXT: &str = include_str!("../tests/fixtures/perf/long_chat.txt");

/// One answer variant cycled through the deterministic long-conversation fixture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongChatVariant {
    pub prompt: String,
    pub answer: String,
    pub sources: u32,
}

/// Repeatable 1,000-turn conversation fixture with a streaming tail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LongChatFixture {
    pub thread_id: String,
    pub title: String,
    pub turn_count: usize,
    pub model_id: String,
    pub variants: Vec<LongChatVariant>,
    pub tail_turn_id: String,
    pub tail_item_id: String,
    pub tail_prompt: String,
    pub tail_initial: String,
    pub burst_count: usize,
    pub burst_chunk: String,
}

fn decode_fixture_text(value: &str) -> String {
    value.replace("\\n", "\n")
}

fn expand_fixture_text(template: &str, ordinal: usize) -> String {
    template.replace("{n}", &ordinal.to_string())
}

/// Parses the checked-in performance fixture (`tests/fixtures/perf/long_chat.txt`).
pub fn long_chat_fixture() -> LongChatFixture {
    let mut fields: BTreeMap<String, String> = BTreeMap::new();
    for line in LONG_CHAT_FIXTURE_TEXT.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            fields.insert(key.trim().to_owned(), value.to_owned());
        }
    }
    let take = |key: &str| {
        fields
            .get(key)
            .map(|value| decode_fixture_text(value))
            .unwrap_or_else(|| panic!("long-chat fixture is missing {key}"))
    };
    let number = |key: &str| -> usize {
        take(key)
            .parse::<usize>()
            .unwrap_or_else(|_| panic!("long-chat fixture {key} must be a positive integer"))
    };
    let variant_count = number("variant_count");
    let mut variants = Vec::with_capacity(variant_count);
    for index in 0..variant_count {
        variants.push(LongChatVariant {
            prompt: take(&format!("variant.{index}.prompt")),
            answer: take(&format!("variant.{index}.answer")),
            sources: take(&format!("variant.{index}.sources"))
                .parse::<u32>()
                .unwrap_or_else(|_| panic!("variant.{index}.sources must be a count")),
        });
    }
    let fixture = LongChatFixture {
        thread_id: take("thread_id"),
        title: take("title"),
        turn_count: number("turn_count"),
        model_id: take("model_id"),
        variants,
        tail_turn_id: take("tail_turn_id"),
        tail_item_id: take("tail_item_id"),
        tail_prompt: take("tail_prompt"),
        tail_initial: take("tail_initial"),
        burst_count: number("burst_count"),
        burst_chunk: take("burst_chunk"),
    };
    assert!(
        fixture.turn_count > 0 && !fixture.variants.is_empty() && fixture.burst_count > 0,
        "long-chat fixture must define turns, answer variants and burst chunks"
    );
    fixture
}

impl LongChatFixture {
    /// Deterministic thread summary matching the fixture thread ID.
    pub fn thread(&self) -> ThreadSummary {
        sidebar_thread(
            &self.thread_id,
            &self.title,
            Some("project-1"),
            Some(&format!("turn-{}-{}", self.thread_id, self.turn_count)),
            "2026-12-18T12:00:00.000Z",
        )
    }

    /// Deterministic saved snapshot with the configured varied turns on one active path.
    pub fn snapshot(&self) -> ThreadSnapshot {
        let mut turns = Vec::with_capacity(self.turn_count);
        let mut active_path_turn_ids = Vec::with_capacity(self.turn_count);
        for ordinal in 1..=self.turn_count {
            let turn_id = format!("turn-{}-{ordinal}", self.thread_id);
            let variant_index = (ordinal - 1) % self.variants.len();
            let variant = &self.variants[variant_index];
            let prompt = expand_fixture_text(&variant.prompt, ordinal);
            let answer = expand_fixture_text(&variant.answer, ordinal);
            let items = vec![
                sidebar_item(
                    &format!("item-{turn_id}-user"),
                    &turn_id,
                    1,
                    ItemDisplayRole::Bubble,
                    TurnItemKind::UserMessage,
                    &prompt,
                ),
                sidebar_item(
                    &format!("item-{turn_id}-answer"),
                    &turn_id,
                    2,
                    ItemDisplayRole::Bubble,
                    TurnItemKind::AgentMessage,
                    &answer,
                ),
            ];
            let sources = if variant.sources > 0 {
                vec![SourceRecord {
                    id: 1,
                    url: format!("https://example.com/turn/{ordinal}"),
                    title: format!("Fixture source {ordinal}"),
                    domain: "example.com".to_owned(),
                    published_at: None,
                    snippet: format!("Deterministic evidence for turn {ordinal}."),
                    extracted_chars: 120,
                    kind: SourceKind::Web,
                }]
            } else {
                Vec::new()
            };
            let parent = (ordinal > 1).then(|| format!("turn-{}-{}", self.thread_id, ordinal - 1));
            turns.push(TurnRecord {
                id: turn_id.clone(),
                thread_id: self.thread_id.clone(),
                parent_turn_id: parent,
                client_message_id: format!("client-{turn_id}"),
                user_text: prompt,
                status: TurnStatus::Completed,
                route: None,
                model_id: self.model_id.clone(),
                usage: None,
                error: None,
                created_at: format!("2026-12-18T10:{:02}:00.000Z", ordinal % 60),
                completed_at: Some(format!("2026-12-18T10:{:02}:05.000Z", ordinal % 60)),
                items,
                sources,
                memory_citations: Vec::new(),
                attachments: Vec::new(),
            });
            active_path_turn_ids.push(turn_id);
        }
        ThreadSnapshot {
            thread: self.thread(),
            turns,
            active_path_turn_ids,
        }
    }

    /// Exact streaming deltas applied by the burst acceptance case.
    pub fn burst_deltas(&self) -> Vec<String> {
        (1..=self.burst_count)
            .map(|ordinal| format!(" {}", expand_fixture_text(&self.burst_chunk, ordinal)))
            .collect()
    }

    /// Exact answer text after applying every burst delta to the initial streaming tail.
    pub fn expected_tail_after_burst(&self) -> String {
        format!("{}{}", self.tail_initial, self.burst_deltas().concat())
    }

    /// SSE fixture text used to seed the live streaming tail through the shared reader.
    pub fn tail_events_sse(&self, delta: &str) -> String {
        format!(
            "data: {{\"type\":\"turn/started\",\"threadId\":\"{}\",\"turnId\":\"{}\",\"clientMessageId\":\"msg-perf-live\",\"route\":{{\"taskType\":\"quick_fact\",\"effort\":\"instant\",\"answerShape\":\"concise_direct\",\"needsWebSearch\":false,\"searchQueries\":[],\"needsCodeSandbox\":false,\"memoryDepth\":\"none\",\"candidateSkillNames\":[],\"shouldClarify\":false}}}}\n\ndata: {{\"type\":\"item/started\",\"threadId\":\"{}\",\"turnId\":\"{}\",\"itemId\":\"{}\",\"role\":\"bubble\",\"itemKind\":\"agentMessage\"}}\n\ndata: {{\"type\":\"item/agentMessage/delta\",\"threadId\":\"{}\",\"turnId\":\"{}\",\"itemId\":\"{}\",\"delta\":\"{}\"}}\n\ndata: {{\"type\":\"turn/completed\",\"threadId\":\"{}\",\"turnId\":\"{}\",\"status\":\"completed\"}}\n\n",
            self.thread_id,
            self.tail_turn_id,
            self.thread_id,
            self.tail_turn_id,
            self.tail_item_id,
            self.thread_id,
            self.tail_turn_id,
            self.tail_item_id,
            delta,
            self.thread_id,
            self.tail_turn_id,
        )
    }
}

/// Seeds a live turn at the fixture tail and drains its initial prose into visible state.
fn long_chat_live_turn_state(fixture: &LongChatFixture) -> (TurnState, Arc<FakeClock>) {
    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(&fixture.thread_id, &fixture.tail_prompt, &fixture.model_id);
    let events = fixture.tail_events_sse(&fixture.tail_initial);
    let mut decoded = Vec::new();
    anvil_client::read_events(events.as_bytes(), |event| decoded.push(event))
        .expect("long-chat tail fixture must parse");
    for (index, event) in decoded.into_iter().take(3).enumerate() {
        turns.apply_event(&fixture.thread_id, (index + 1) as u64, &event);
    }
    for _ in 0..512 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }
    (turns, live_clock)
}

/// Deterministic long-conversation scene: 1,000 varied saved turns plus a live streaming tail.
/// It makes zero network requests and preserves the registered runtime/math handles.
pub fn long_chat(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let fixture = long_chat_fixture();
    let thread = fixture.thread();
    let snapshot = fixture.snapshot();
    let (turns, _clock) = long_chat_live_turn_state(&fixture);
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-perf-draft",
                "Performance notes draft",
                Some("project-1"),
                None,
                "2026-12-18T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(fixture.model_id.clone())),
        selection_seq: 1,
        selected_project_id: Some("project-1".to_owned()),
        selected_thread_id: Some(fixture.thread_id.clone()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        turn_state: turns,
        running_thread_ids: std::collections::HashSet::from([fixture.thread_id.clone()]),
        local_date: LocalDate::new(2026, 12, 18, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

const ACCESSIBILITY_SCENE_ANSWER: &str = include_str!("../tests/fixtures/accessibility/answer.md");
const ACCESSIBILITY_SCENE_ARTIFACT: &str =
    include_str!("../tests/fixtures/accessibility/artifact.html");

/// Deterministic accessibility audit scene: a saved answer with a numbered citation and source
/// drawer, an exportable completed HTML artifact, a live turn waiting on one approval card, an
/// enabled steering draft, and both wide/compact layout data. Makes zero network requests, writes
/// nothing and preserves the registered runtime/math handles.
pub fn accessibility(state: &mut AppState) {
    let math = state.math.clone();
    let runtime = std::mem::take(&mut state.runtime);
    let server_origin = runtime
        .server_url()
        .unwrap_or(DEFAULT_SERVER_URL)
        .to_owned();
    let thread = sidebar_thread(
        "thread-accessibility",
        "Accessibility review",
        Some("project-1"),
        Some("turn-accessibility-saved"),
        "2026-12-19T10:00:00.000Z",
    );
    let mut saved = timeline_turn(
        "turn-accessibility-saved",
        "thread-accessibility",
        None,
        "Which accessibility checks are covered?",
        ACCESSIBILITY_SCENE_ANSWER,
    );
    saved.model_id = "opencode-go/deepseek-v4.1-flash".to_owned();
    saved.sources = vec![SourceRecord {
        id: 1,
        url: "https://docs.example.org/accessibility".to_owned(),
        title: "Desktop Accessibility Checklist".to_owned(),
        domain: "docs.example.org".to_owned(),
        published_at: Some("2026-12-19".to_owned()),
        snippet: "Deterministic source fixture for keyboard and assistive access.".to_owned(),
        extracted_chars: 1024,
        kind: SourceKind::Doc,
    }];
    saved.items.push(TurnItemRecord {
        id: "item-turn-accessibility-saved-artifact".to_owned(),
        turn_id: "turn-accessibility-saved".to_owned(),
        seq: 3,
        role: ItemDisplayRole::Keep,
        kind: TurnItemKind::Artifact,
        content: TurnItemContent {
            text: ACCESSIBILITY_SCENE_ARTIFACT.to_owned(),
            summary_index: None,
            artifact_id: Some("art-accessibility-checklist".to_owned()),
            mime_type: Some("text/html".to_owned()),
            title: Some("Accessibility checklist".to_owned()),
        },
        created_at: "2026-12-19T10:00:02.000Z".to_owned(),
    });
    let snapshot = ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![saved],
        active_path_turn_ids: vec!["turn-accessibility-saved".to_owned()],
    };

    let live_clock = Arc::new(FakeClock::new(0.0));
    let mut turns = TurnState::with_clock(live_clock.clone());
    turns.accept_turn(
        "thread-accessibility",
        "Show the approval and steering states.",
        "opencode-go/deepseek-v4.1-flash",
    );
    let events = br#"data: {"type":"turn/started","threadId":"thread-accessibility","turnId":"turn-accessibility-live","clientMessageId":"msg-accessibility-live","route":{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"item/started","threadId":"thread-accessibility","turnId":"turn-accessibility-live","itemId":"item-accessibility-live-answer","role":"bubble","itemKind":"agentMessage"}

data: {"type":"item/agentMessage/delta","threadId":"thread-accessibility","turnId":"turn-accessibility-live","itemId":"item-accessibility-live-answer","delta":"The review is waiting for your approval before it can finish."}

data: {"type":"tool/approvalRequired","threadId":"thread-accessibility","turnId":"turn-accessibility-live","itemId":"item-accessibility-live-tool","approvalId":"approval-accessibility-write","server":"filesystem","toolName":"write_file","argsPreview":"{\"path\":\"accessibility-report.md\",\"note\":\"deterministic fixture\"}","reason":"Writes outside the workspace"}

data: {"type":"turn/completed","threadId":"thread-accessibility","turnId":"turn-accessibility-live","status":"completed"}
"#;
    let mut decoded = Vec::new();
    anvil_client::read_events(&events[..], |event| decoded.push(event))
        .expect("accessibility scene live events must parse");
    let keep = decoded.len().saturating_sub(1);
    for (index, event) in decoded.into_iter().take(keep).enumerate() {
        turns.apply_event("thread-accessibility", (index + 1) as u64, &event);
    }
    for _ in 0..64 {
        if turns.next_deadline().is_none() {
            break;
        }
        live_clock.advance(crate::scheduler::DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    let draft_text = "Keep the review concise.";
    let draft_key = draft_key_for(&server_origin, Some("thread-accessibility"), None);
    let item_key = crate::views::markdown::scoped_item_key(
        &server_origin,
        "thread-accessibility",
        "turn-accessibility-saved",
        "item-turn-accessibility-saved-answer",
    );
    *state = AppState {
        scene: SceneMode::Workspace,
        math,
        runtime,
        connection_status: ConnectionStatus::Connected,
        catalog: Some(models_catalog()),
        catalog_status: LoadState::Ready,
        projects: Some(vec![sidebar_project("project-1", "Anvil")]),
        projects_status: LoadState::Ready,
        threads: Some(vec![
            thread,
            sidebar_thread(
                "thread-accessibility-draft",
                "Accessibility notes draft",
                Some("project-1"),
                None,
                "2026-12-19T08:00:00.000Z",
            ),
        ]),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: Some("thread-accessibility".to_owned()),
        thread_selection_seq: 1,
        selected_snapshot: Some(snapshot),
        snapshot_status: LoadState::Ready,
        sources_ui: SourcesUiState {
            open: true,
            thread_id: Some("thread-accessibility".to_owned()),
            turn_id: Some("turn-accessibility-saved".to_owned()),
            highlighted_source_id: Some(1),
            trigger_scope: Some(item_key),
            trigger_key: Some("anvil-cite:1".to_owned()),
        },
        turn_state: turns,
        running_thread_ids: HashSet::from(["thread-accessibility".to_owned()]),
        awaiting_approval_thread_ids: HashSet::from(["thread-accessibility".to_owned()]),
        scoped_drafts: HashMap::from([(draft_key, draft_text.to_owned())]),
        draft: rune::TextEdit::new(draft_text),
        local_date: LocalDate::new(2026, 12, 19, 0),
        startup_suppressed: true,
        ..AppState::default()
    };
}

/// Registered deterministic scenes for headless snapshots and inspection.
pub const SCENES: &[SceneEntry] = &[
    ("empty", empty),
    ("theme-dark", theme_dark),
    ("offline", offline),
    ("rendering", rendering),
    ("sidebar", sidebar),
    ("models", models),
    ("timeline", timeline),
    ("composer", composer),
    ("streaming", streaming),
    ("steer", steer),
    ("approval", approval),
    ("chat-recovery", chat_recovery),
    ("markdown", markdown),
    ("sources", sources),
    ("work", work),
    ("answer", answer),
    ("branches", branches),
    ("fork", fork),
    ("threads", threads),
    ("projects", projects),
    ("memory-mode", memory_mode),
    ("memory", memory),
    ("facts", facts),
    ("feedback", feedback),
    ("upload", upload),
    ("staging", staging),
    ("attachments", attachments),
    ("artifacts", artifacts),
    ("charts", charts),
    ("svg", svg),
    ("html", html),
    ("mcp", mcp),
    ("mcp-settings", mcp_settings),
    ("copilot", copilot),
    ("quota", quota),
    ("settings", settings),
    ("compare", compare),
    ("adopt", adopt),
    ("switcher", switcher),
    ("long-chat", long_chat),
    ("accessibility", accessibility),
];
