use std::collections::HashSet;

use anvil_client::protocol::api::{
    ModelCatalog, ThreadSnapshot, ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord,
    TurnStatus,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};

use crate::app::{AppState, ConnectionStatus, LoadState, SceneMode};
use crate::views::sidebar::LocalDate;
use crate::worker::BackendError;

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

/// Named scene entry (`(scene_name, setup_fn)`).
pub type SceneEntry = (&'static str, fn(&mut AppState));

/// Registered deterministic scenes for headless snapshots and inspection.
pub const SCENES: &[SceneEntry] = &[
    ("empty", empty),
    ("theme-dark", theme_dark),
    ("offline", offline),
    ("rendering", rendering),
    ("sidebar", sidebar),
    ("models", models),
    ("timeline", timeline),
];
