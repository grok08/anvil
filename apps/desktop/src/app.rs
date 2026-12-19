use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use anvil_client::Health;
use anvil_client::dag::latest_leaf_in_subtree;
use anvil_client::protocol::api::{
    AttachmentRecord, CopilotDeviceFlowStatus, CreateMemoryFeedbackRequest, CreateProjectRequest,
    CreateTemporalFactRequest, CreateThreadRequest, ForkThreadRequest, InterruptTurnRequest,
    McpServerStatus, McpTrust, MemoryInspectorSnapshot, ModelCatalog, NullableField, ParentTurnId,
    ProviderAuthStatus, ProviderQuotaSummary, ResolveToolApprovalRequest, RevertThreadRequest,
    StartTurnRequest, SteerTurnRequest, ThreadSnapshot, ThreadSummary, TurnRecord, TurnStatus,
    UpdateMcpServerRequest, UpdateProjectRequest, UpdateTemporalFactRequest,
    UpdateThreadMemoryModeRequest, UpdateThreadRequest, UpdateUserProfileRequest,
};
use anvil_client::protocol::events::{SourceRecord, ToolApprovalDecision};
use anvil_client::protocol::flags::PartialExperimentFlags;
use anvil_client::protocol::memory::{
    Conciseness, ExpertiseLevel, FactBucket, MemoryFeedback, MemoryFeedbackVerdict,
    PartialStylePreferences, Project, StylePreferences, TemporalFact, ThreadMemoryMode, UnitSystem,
    UserProfile,
};
use anvil_client::protocol::models::{AUTO_MODEL_ID, ModelSelection};
use rune::App;
use rune::AppSpec;
use rune::Cx;
use rune::El;
use rune::Tx;
use rune::Waker;
use rune::col;
use rune::dirs::AppDirs;
use rune::el;
use rune::row;
use rune::text;
use rune::tok::{TextStyle, type_};
use rune_kit::math;
use rune_kit::shell::PaneState;

use crate::drafts::{APP_DIR_ID, DraftAck, DraftMap, DraftRepository, DraftStore};
use crate::export::{ExportFormat, ExportStatus, export_file_name, validate_export_path};
use crate::preferences::{
    MAX_TEXT_SCALE_PERCENT, MIN_TEXT_SCALE_PERCENT, Preferences, PreferencesAck,
    PreferencesRepository, PreferencesStore, ThemePreference,
};
use crate::views::charts::ChartViewState;
use crate::views::sidebar::{LocalDate, SIDEBAR_WIDTH, draft_key_for, thread_timestamp_ms};

use crate::scenes;
use crate::server_process::{
    ManagedServerClient, ManagedServerConfig, ManagedServerError, ManagedServerErrorKind,
    ManagedServerEvent, ManagedServerInstallation, ManagedServerPackage, ServerSource,
    discover_managed_server,
};
use crate::theme::{self, AnvilKit};
use crate::turn::{LiveTurn, TurnState};
use crate::uploads::{
    AttachmentDeleteTarget, AttachmentStageStatus, AttachmentSubmissionSnapshot, StagedAttachment,
    UploadTarget, filename_for_path, mime_type_for_path, snapshot_ready_attachments,
    validate_attachment_path,
};
use crate::worker::{
    BackendError, BackendFailureKind, BackendMsg, BackendPayload, BackendReply, Clock,
    ConnectionGen, CopilotDeviceCode, DEFAULT_SERVER_URL, InboxPoll, MAX_MESSAGES_PER_POLL,
    RequestId, RuntimeError, RuntimeState, ScheduledWork, StartupConfig, StreamPacket, StreamSeq,
    Transport, resolve_startup_plan,
};

pub const DEFAULT_WINDOW_SIZE: (f32, f32) = (1024.0, 720.0);
pub const CONTENT_MAX_WIDTH: f32 = 736.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneMode {
    #[default]
    Shell,
    RenderingProbe,
    Workspace,
}

#[derive(Clone, Default)]
pub struct MathClient(pub std::sync::Arc<math::Client>);

impl std::fmt::Debug for MathClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MathClient").finish()
    }
}

impl PartialEq for MathClient {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// Resource whose startup request is pending or has completed independently.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResourceKind {
    Health,
    Catalog,
    Projects,
    Threads,
    ThreadSnapshot,
}

/// Independent loading state for each startup resource.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LoadState {
    #[default]
    Idle,
    Loading,
    Ready,
    Failed(BackendError),
}

/// Connection indicator state shown in the shell status region.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ConnectionStatus {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Offline,
    Error(BackendError),
}

/// Request metadata used to route and guard a worker reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingRequest {
    pub kind: ResourceKind,
    pub selection_seq: u64,
    pub thread_id: Option<String>,
    pub snapshot_token: u64,
    pub dispatch_order: u64,
}

/// A single composer submission intent. Sending is wired in 03.04; 03.01 only emits this value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmitIntent {
    pub submit_id: u64,
    pub server_origin: String,
    pub draft_key: String,
    pub thread_id: Option<String>,
    pub project_id: Option<String>,
    pub prompt: String,
    pub model_id: String,
    pub verify: bool,
    pub incognito: bool,
    pub memory_mode: ThreadMemoryMode,
    pub parent_turn_id: ParentTurnId,
    /// Ready-attachment snapshot frozen at submission (task 07.04). Prompt-only
    /// retries carry an empty snapshot instead of whatever is staged now.
    pub attachment_ids: Vec<String>,
    pub attachment_local_ids: Vec<String>,
    pub attachment_records: Vec<AttachmentRecord>,
}

/// Submission that may still be acknowledged (accepted) or superseded by a newer submit/edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSubmission {
    pub submit_id: u64,
    pub draft_key: String,
    pub prompt: String,
}

/// Queued composer steering submission targeting one running turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SteerIntent {
    pub submit_id: u64,
    pub server_origin: String,
    pub draft_key: String,
    pub thread_id: String,
    pub expected_turn_id: String,
    pub project_id: Option<String>,
    pub prompt: String,
    pub model_id: String,
    pub verify: bool,
    pub incognito: bool,
    /// Ready-attachment snapshot frozen at submission (task 07.04).
    pub attachment_ids: Vec<String>,
    pub attachment_local_ids: Vec<String>,
    pub attachment_records: Vec<AttachmentRecord>,
}

/// In-flight steer open request awaiting HTTP 200 acceptance and sequence installation.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveSteer {
    pub client_message_id: String,
    pub submit_id: u64,
    pub draft_key: String,
    pub project_id: Option<String>,
    pub thread_id: String,
    pub expected_turn_id: String,
    pub prompt: String,
    pub model_id: String,
    pub verify: bool,
    pub start_seq: StreamSeq,
    pub navigation_seq: u64,
    /// Attachment snapshot frozen at submission; chips are consumed only when
    /// the steer is accepted (or confirmed accepted after an uncertain loss).
    pub attachment_ids: Vec<String>,
    pub attachment_local_ids: Vec<String>,
    pub attachment_records: Vec<AttachmentRecord>,
    pub attachment_draft_key: String,
}

/// Targeted interrupt request awaiting its HTTP 200 `interrupted` result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InterruptTarget {
    pub thread_id: String,
    pub turn_id: String,
}

/// In-flight approval decision request awaiting its HTTP 200 `resolved` result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalDecisionTarget {
    pub thread_id: String,
    pub approval_id: String,
    pub decision: ToolApprovalDecision,
}

/// In-flight sibling branch revert awaiting the server's returned snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevertTarget {
    pub thread_id: String,
    pub to_turn_id: String,
    pub sibling_turn_id: String,
    pub order: u64,
}

/// In-flight conversation fork awaiting the server's new thread snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkTarget {
    pub source_thread_id: String,
    pub from_turn_id: Option<String>,
    pub order: u64,
    pub navigation_seq: u64,
}

/// In-flight conversation rename awaiting the server's updated thread summary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameTarget {
    pub thread_id: String,
}

/// In-flight conversation delete awaiting the server's `deleted: true` response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeleteTarget {
    pub thread_id: String,
}

/// Whether the project editor is creating a new project or editing an existing one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectEditorMode {
    Create,
    Edit { project_id: String },
}

/// Inline project create/edit form state, including its two-step delete confirmation.
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectEditor {
    pub mode: ProjectEditorMode,
    pub name: rune::TextEdit,
    pub description: rune::TextEdit,
    pub custom_instructions: rune::TextEdit,
    pub confirming_delete: bool,
}

impl ProjectEditor {
    pub fn project_id(&self) -> Option<&str> {
        match &self.mode {
            ProjectEditorMode::Create => None,
            ProjectEditorMode::Edit { project_id } => Some(project_id),
        }
    }
}

/// In-flight project rename/edit awaiting the server's returned project record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectUpdateTarget {
    pub project_id: String,
}

/// In-flight confirmed project delete awaiting the server's `deleted: true` response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDeleteTarget {
    pub project_id: String,
}

/// In-flight conversation project assignment through `PATCH /api/threads/:id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadProjectTarget {
    pub thread_id: String,
    pub project_id: Option<String>,
}

/// In-flight memory-mode change through `PATCH /api/threads/:id/memory-mode`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryModeTarget {
    pub thread_id: String,
    pub mode: ThreadMemoryMode,
    pub order: u64,
}

/// In-flight scoped memory snapshot request, guarded by scope and request generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemorySnapshotTarget {
    pub scope_key: String,
    pub generation: u64,
}

/// Read-only memory inspector state: scoped snapshot, load status, highlight and focus trigger.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryInspectorUi {
    pub open: bool,
    pub snapshot: Option<MemoryInspectorSnapshot>,
    pub loaded_scope_key: Option<String>,
    pub status: LoadState,
    pub status_scope_key: Option<String>,
    pub request_generation: u64,
    pub highlighted_memory_id: Option<String>,
    pub inspected_turn_id: Option<String>,
    pub trigger_scope: Option<String>,
    pub trigger_key: Option<String>,
}

impl Default for MemoryInspectorUi {
    fn default() -> Self {
        Self {
            open: false,
            snapshot: None,
            loaded_scope_key: None,
            status: LoadState::Idle,
            status_scope_key: None,
            request_generation: 0,
            highlighted_memory_id: None,
            inspected_turn_id: None,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

impl MemoryInspectorUi {
    /// Ready inspector state for deterministic scenes and focused tests.
    pub fn ready(
        scope_key: impl Into<String>,
        snapshot: MemoryInspectorSnapshot,
        highlighted_memory_id: Option<String>,
        inspected_turn_id: Option<String>,
    ) -> Self {
        let scope_key = scope_key.into();
        Self {
            open: true,
            snapshot: Some(snapshot),
            loaded_scope_key: Some(scope_key.clone()),
            status: LoadState::Ready,
            status_scope_key: Some(scope_key),
            request_generation: 1,
            highlighted_memory_id,
            inspected_turn_id,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

/// Which MCP settings read or reload request produced an in-flight reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpRequestKind {
    List,
    Reload,
}

/// In-flight MCP settings request, guarded by dialog generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpRequestTarget {
    pub kind: McpRequestKind,
    pub generation: u64,
}

/// Independently editable MCP server fields updated by PATCH.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McpUpdateField {
    Enabled,
    Trust,
}

/// One in-flight MCP server PATCH, guarded by dialog generation and state order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpUpdateTarget {
    pub server: String,
    pub field: McpUpdateField,
    pub request: UpdateMcpServerRequest,
    pub generation: u64,
    pub order: u64,
}

/// One validated single-field update value used for dedupe and display overlays.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum McpFieldValue {
    Enabled(bool),
    Trust(McpTrust),
}

fn mcp_request_field_value(
    request: &UpdateMcpServerRequest,
) -> Option<(McpUpdateField, McpFieldValue)> {
    match (request.enabled, request.trust) {
        (Some(enabled), None) => Some((McpUpdateField::Enabled, McpFieldValue::Enabled(enabled))),
        (None, Some(trust)) => Some((McpUpdateField::Trust, McpFieldValue::Trust(trust))),
        _ => None,
    }
}

/// Latest queued update for one server field behind an in-flight PATCH.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpQueuedUpdate {
    pub request: UpdateMcpServerRequest,
    pub order: u64,
}

/// On-demand MCP settings dialog state: complete server list, load status and focus trigger.
#[derive(Clone, Debug, PartialEq)]
pub struct McpSettingsUi {
    pub open: bool,
    pub servers: Option<Vec<McpServerStatus>>,
    pub status: LoadState,
    pub request_generation: u64,
    pub trigger_scope: Option<String>,
    pub trigger_key: Option<String>,
}

impl Default for McpSettingsUi {
    fn default() -> Self {
        Self {
            open: false,
            servers: None,
            status: LoadState::Idle,
            request_generation: 0,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

impl McpSettingsUi {
    /// Open dialog state for deterministic scenes and focused tests.
    pub fn ready(servers: Vec<McpServerStatus>) -> Self {
        Self {
            open: true,
            servers: Some(servers),
            status: LoadState::Ready,
            request_generation: 1,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

/// In-flight provider auth fetch, guarded by dialog and auth-request generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopilotAuthTarget {
    pub generation: u64,
    pub seq: u64,
}

/// In-flight Copilot device-flow start request, guarded by dialog generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopilotStartTarget {
    pub generation: u64,
}

/// In-flight Copilot device-flow poll, guarded by dialog generation and flow identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopilotPollTarget {
    pub generation: u64,
    pub flow_id: u64,
}

/// In-flight Copilot disconnect request, guarded by dialog generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopilotDisconnectTarget {
    pub generation: u64,
}

/// Active GitHub Copilot device flow. The device code is a credential with redacted Debug output
/// and is never rendered, persisted or placed in errors.
#[derive(Clone, Debug, PartialEq)]
pub struct CopilotFlowUi {
    pub id: u64,
    pub device_code: CopilotDeviceCode,
    pub user_code: String,
    pub verification_uri: String,
    pub interval_secs: f64,
    pub expires_at: f64,
    pub next_poll_at: Option<f64>,
    pub last_status: Option<CopilotDeviceFlowStatus>,
}

/// On-demand GitHub Copilot connection dialog state, isolated from chat resources.
#[derive(Clone, Debug, PartialEq)]
pub struct CopilotUi {
    pub open: bool,
    pub auth: Option<ProviderAuthStatus>,
    pub auth_status: LoadState,
    pub error: Option<String>,
    pub flow: Option<CopilotFlowUi>,
    pub generation: u64,
    pub auth_seq: u64,
    pub flow_seq: u64,
    pub trigger_scope: Option<String>,
    pub trigger_key: Option<String>,
}

impl Default for CopilotUi {
    fn default() -> Self {
        Self {
            open: false,
            auth: None,
            auth_status: LoadState::Idle,
            error: None,
            flow: None,
            generation: 0,
            auth_seq: 0,
            flow_seq: 0,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

impl CopilotUi {
    /// Open dialog state for deterministic scenes and focused tests.
    pub fn scene_flow(
        auth: ProviderAuthStatus,
        device_code: CopilotDeviceCode,
        user_code: impl Into<String>,
        verification_uri: impl Into<String>,
        interval_secs: f64,
        expires_at: f64,
        next_poll_at: f64,
    ) -> Self {
        Self {
            open: true,
            auth: Some(auth),
            auth_status: LoadState::Ready,
            error: None,
            flow: Some(CopilotFlowUi {
                id: 1,
                device_code,
                user_code: user_code.into(),
                verification_uri: verification_uri.into(),
                interval_secs,
                expires_at,
                next_poll_at: Some(next_poll_at),
                last_status: Some(CopilotDeviceFlowStatus::Pending),
            }),
            generation: 1,
            auth_seq: 1,
            flow_seq: 1,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

/// In-flight provider usage request, guarded by settings dialog generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaRequestTarget {
    pub generation: u64,
}

/// On-demand provider usage and resets dialog state, isolated from the model catalog.
#[derive(Clone, Debug, PartialEq)]
pub struct SettingsUi {
    pub open: bool,
    pub quota: Option<ProviderQuotaSummary>,
    pub status: LoadState,
    /// Set when a provider connection change may have changed usage, without polling.
    pub quota_stale: bool,
    pub request_generation: u64,
    pub trigger_scope: Option<String>,
    pub trigger_key: Option<String>,
}

impl Default for SettingsUi {
    fn default() -> Self {
        Self {
            open: false,
            quota: None,
            status: LoadState::Idle,
            quota_stale: false,
            request_generation: 0,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

impl SettingsUi {
    /// Open dialog state for deterministic scenes and focused tests.
    pub fn scene_ready(quota: Option<ProviderQuotaSummary>) -> Self {
        Self {
            open: true,
            quota,
            status: LoadState::Ready,
            quota_stale: false,
            request_generation: 1,
            trigger_scope: None,
            trigger_key: None,
        }
    }
}

/// Lifecycle of the one comparison candidate opened from a saved answer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComparisonPhase {
    #[default]
    Idle,
    Starting,
    Streaming,
    Completed,
    Failed,
}

/// Post-completion reconciliation and branch-choice state for the comparison result.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComparisonOutcome {
    /// No completed candidate result has been reconciled yet.
    #[default]
    None,
    /// Candidate finished; waiting for the saved snapshot to include its persisted turn.
    AwaitingSnapshot,
    /// Automatic restore of the original active leaf is in flight.
    Restoring,
    /// Original active leaf is restored (or no restore was needed); candidate branch preserved.
    Restored,
    /// Automatic or explicit restore failed; original and candidate remain preserved for retry.
    RestoreFailed,
    /// Explicit adopt of the successful candidate branch is in flight.
    Adopting,
    /// Candidate branch is active; original branch preserved.
    Adopted,
    /// Explicit adopt failed; the active branch was preserved for retry or keep original.
    AdoptFailed,
}

impl ComparisonOutcome {
    /// True while reconciliation or a branch-choice write still owns the comparison thread.
    pub fn is_pending(self) -> bool {
        matches!(
            self,
            ComparisonOutcome::AwaitingSnapshot
                | ComparisonOutcome::Restoring
                | ComparisonOutcome::Adopting
        )
    }
}

/// Which branch choice a comparison revert request is applying.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComparisonRevertKind {
    RestoreOriginal,
    AdoptCandidate,
}

/// In-flight comparison revert awaiting the server's returned thread snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComparisonRevertTarget {
    pub thread_id: String,
    pub to_turn_id: String,
    pub kind: ComparisonRevertKind,
    pub order: u64,
    /// Dialog identity captured at dispatch so closed/reopened dialogs reject stale replies.
    pub session: u64,
}

/// Docked model comparison state: captured original answer, preserved prior active leaf and the
/// single candidate run routed through the existing turn pipeline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComparisonUi {
    pub open: bool,
    pub thread_id: Option<String>,
    pub original_turn_id: Option<String>,
    /// Captured saved original so it stays visible even if a later refresh changes the active path.
    pub original_turn: Option<TurnRecord>,
    /// Active leaf before the candidate started, preserved for restore/adopt reconciliation.
    pub prior_active_leaf: Option<String>,
    pub model_id: Option<String>,
    pub verify: bool,
    pub phase: ComparisonPhase,
    pub outcome: ComparisonOutcome,
    /// Monotonic dialog identity used to reject replies for an earlier dismissed dialog.
    pub session: u64,
    pub request_id: Option<RequestId>,
    /// In-flight restore/adopt revert request owned by this comparison dialog.
    pub revert_request_id: Option<RequestId>,
    pub candidate_turn_id: Option<String>,
    pub candidate_resolved_model_id: Option<String>,
    pub candidate_escalated_from_model_id: Option<String>,
    pub client_message_id: Option<String>,
    pub start_seq: StreamSeq,
    pub error: Option<String>,
    pub trigger_scope: Option<String>,
    pub trigger_key: Option<String>,
}

impl ComparisonUi {
    /// True from candidate POST dispatch until its stream closes.
    pub fn run_active(&self) -> bool {
        self.open
            && (self.request_id.is_some()
                || matches!(
                    self.phase,
                    ComparisonPhase::Starting | ComparisonPhase::Streaming
                ))
    }

    /// True while completion reconciliation or a restore/adopt revert is in flight.
    pub fn operation_pending(&self) -> bool {
        self.open
            && (self.revert_request_id.is_some()
                || self.outcome.is_pending()
                || (matches!(
                    self.phase,
                    ComparisonPhase::Completed | ComparisonPhase::Failed
                ) && self.candidate_turn_id.is_some()
                    && self.outcome == ComparisonOutcome::None))
    }
}

fn redact_copilot_secret(detail: &str, secret: Option<&str>) -> String {
    match secret {
        Some(secret) if !secret.is_empty() => detail.replace(secret, "[redacted]"),
        _ => detail.to_owned(),
    }
}

/// Baseline profile values used to compute partial `PUT /api/memory/profile` patches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileValues {
    pub custom_instructions: String,
    pub conciseness: Conciseness,
    pub code_first: bool,
    pub tone: String,
    pub units: UnitSystem,
    pub expertise_map: BTreeMap<String, ExpertiseLevel>,
}

impl Default for ProfileValues {
    fn default() -> Self {
        let style = StylePreferences::default();
        Self {
            custom_instructions: String::new(),
            conciseness: style.conciseness,
            code_first: style.code_first,
            tone: style.tone,
            units: style.units,
            expertise_map: BTreeMap::new(),
        }
    }
}

impl ProfileValues {
    pub fn from_profile(profile: &UserProfile) -> Self {
        Self {
            custom_instructions: profile.custom_instructions.clone(),
            conciseness: profile.style_preferences.conciseness,
            code_first: profile.style_preferences.code_first,
            tone: profile.style_preferences.tone.clone(),
            units: profile.style_preferences.units,
            expertise_map: profile.expertise_map.clone(),
        }
    }
}

/// Editable profile form state. Draft text is preserved across validation and save failures.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileDraft {
    pub custom_instructions: rune::TextEdit,
    pub conciseness: Conciseness,
    pub code_first: bool,
    pub tone: rune::TextEdit,
    pub units: UnitSystem,
    pub expertise_map: BTreeMap<String, ExpertiseLevel>,
    pub new_domain: rune::TextEdit,
    pub new_level: ExpertiseLevel,
}

impl Default for ProfileDraft {
    fn default() -> Self {
        let values = ProfileValues::default();
        Self {
            custom_instructions: rune::TextEdit::default(),
            conciseness: values.conciseness,
            code_first: values.code_first,
            tone: rune::TextEdit::new(values.tone),
            units: values.units,
            expertise_map: BTreeMap::new(),
            new_domain: rune::TextEdit::default(),
            new_level: ExpertiseLevel::Expert,
        }
    }
}

impl ProfileDraft {
    pub fn from_values(values: &ProfileValues) -> Self {
        let mut draft = Self::default();
        draft.apply_values(values);
        draft
    }

    pub fn values(&self) -> ProfileValues {
        ProfileValues {
            custom_instructions: self.custom_instructions.text.clone(),
            conciseness: self.conciseness,
            code_first: self.code_first,
            tone: self.tone.text.clone(),
            units: self.units,
            expertise_map: self.expertise_map.clone(),
        }
    }

    pub fn apply_values(&mut self, values: &ProfileValues) {
        self.custom_instructions
            .replace_text(values.custom_instructions.clone());
        self.conciseness = values.conciseness;
        self.code_first = values.code_first;
        self.tone.replace_text(values.tone.clone());
        self.units = values.units;
        self.expertise_map = values.expertise_map.clone();
    }
}

/// Editable profile/fact form state for the memory inspector, scoped to one memory scope.
#[derive(Clone, Debug, PartialEq)]
pub struct MemoryFactsUi {
    pub scope_key: Option<String>,
    pub profile_editing: bool,
    pub profile: ProfileDraft,
    pub profile_baseline: Option<ProfileValues>,
    pub profile_error: Option<String>,
    pub new_fact_open: bool,
    pub new_entity: rune::TextEdit,
    pub new_statement: rune::TextEdit,
    pub new_bucket: FactBucket,
    pub new_pinned: bool,
    pub editing_fact_id: Option<String>,
    pub editing_statement: rune::TextEdit,
    pub confirming_delete_fact_id: Option<String>,
    pub fact_error: Option<String>,
}

impl Default for MemoryFactsUi {
    fn default() -> Self {
        Self {
            scope_key: None,
            profile_editing: false,
            profile: ProfileDraft::default(),
            profile_baseline: None,
            profile_error: None,
            new_fact_open: false,
            new_entity: rune::TextEdit::default(),
            new_statement: rune::TextEdit::default(),
            new_bucket: FactBucket::SavedMemory,
            new_pinned: true,
            editing_fact_id: None,
            editing_statement: rune::TextEdit::default(),
            confirming_delete_fact_id: None,
            fact_error: None,
        }
    }
}

impl MemoryFactsUi {
    /// Ready editor state seeded from a server profile for deterministic scenes and tests.
    pub fn ready(scope_key: impl Into<String>, profile: &UserProfile) -> Self {
        let values = ProfileValues::from_profile(profile);
        let mut draft = ProfileDraft::default();
        draft.apply_values(&values);
        Self {
            scope_key: Some(scope_key.into()),
            profile: draft,
            profile_baseline: Some(values),
            ..Self::default()
        }
    }

    pub fn profile_matches_baseline(&self) -> bool {
        self.profile_baseline
            .as_ref()
            .is_some_and(|baseline| self.profile.values() == *baseline)
    }
}

/// In-flight profile update awaiting the server-returned profile record.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileUpdateTarget {
    pub scope_key: String,
    pub submitted: ProfileValues,
}

/// In-flight fact creation returning the created server record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactCreateTarget {
    pub scope_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FactUpdateKind {
    Statement,
    Pinned,
    Archived,
}

/// In-flight fact update (statement, pin or archive) returning the server record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactUpdateTarget {
    pub scope_key: String,
    pub fact_id: String,
    pub kind: FactUpdateKind,
}

/// In-flight confirmed fact delete awaiting the server's `deleted: true` response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FactDeleteTarget {
    pub scope_key: String,
    pub fact_id: String,
}

/// In-flight confirmed episode delete awaiting the server's `deleted: true` response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpisodeDeleteTarget {
    pub scope_key: String,
    pub episode_id: String,
}

/// In-flight feedback submission bound to the original memory and optional cited turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryFeedbackTarget {
    pub scope_key: String,
    pub memory_id: String,
    pub turn_id: Option<String>,
    pub verdict: MemoryFeedbackVerdict,
}

/// Feedback draft target: memory ID plus optional cited turn context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackTarget {
    pub scope_key: String,
    pub memory_id: String,
    pub turn_id: Option<String>,
}

/// Episode deletion confirmation and feedback draft state for the memory inspector.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryManageUi {
    pub confirming_delete_episode_id: Option<String>,
    pub episode_error: Option<String>,
    pub feedback_target: Option<FeedbackTarget>,
    pub feedback_verdict: Option<MemoryFeedbackVerdict>,
    pub feedback_note: rune::TextEdit,
    pub feedback_error: Option<String>,
}

/// Stage of an in-flight send request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendStage {
    CreatingThread,
    OpeningTurn,
}

/// In-flight create-thread or open-turn request owned by the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub struct ActiveSend {
    pub client_message_id: String,
    pub submit_id: u64,
    pub draft_key: String,
    pub project_id: Option<String>,
    pub thread_id: Option<String>,
    pub prompt: String,
    pub model_id: String,
    pub verify: bool,
    pub parent_turn_id: ParentTurnId,
    pub stage: SendStage,
    pub navigation_seq: u64,
    /// Attachment snapshot frozen at submission; chips are consumed only when
    /// the turn is accepted (or confirmed accepted after an uncertain loss).
    pub attachment_ids: Vec<String>,
    pub attachment_local_ids: Vec<String>,
    pub attachment_records: Vec<AttachmentRecord>,
    /// Draft scope the chips were staged in before any new-chat migration.
    pub attachment_draft_key: String,
}

/// Accepted turn stream request bound to its dedicated reader.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamBinding {
    pub client_message_id: String,
    pub thread_id: String,
    pub draft_key: String,
    pub submit_id: u64,
    pub prompt: String,
    pub model_id: String,
    pub attachment_records: Vec<AttachmentRecord>,
    /// Server turn bound to this reader once its first event applies. `None` while pending.
    pub turn_id: Option<String>,
    /// True for a model-comparison candidate reader owned by the comparison split view.
    pub comparison: bool,
}

/// Pending post-completion snapshot refresh for one thread/turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotRefresh {
    pub thread_id: String,
    pub turn_id: String,
    pub serial: u64,
    pub order: u64,
}

/// Diagnostic text associated with one draft/thread scope and optional turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedDiagnostic {
    pub message: String,
    pub turn_id: Option<String>,
}

/// What must be re-read from the server after an ambiguous write outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReconcileKind {
    Threads,
    ThreadSnapshot(String),
}

/// In-flight reconciliation triggered by an ambiguous send or steer failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReconcileRequest {
    pub scope_key: String,
    pub kind: ReconcileKind,
    pub order: u64,
}

/// Attachment chips whose send outcome is uncertain (task 07.04). They stay
/// staged — and the scope stays reconcile-blocked — until a fresh snapshot
/// proves whether the server accepted the turn carrying them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAttachmentReconcile {
    pub client_message_id: String,
    /// Scopes the chips may live in (current and pre-migration draft keys).
    pub scopes: Vec<String>,
    pub local_ids: Vec<String>,
    /// Current draft scope and sent prompt so a snapshot that proves
    /// acceptance also clears the unchanged draft like a normal acknowledgement.
    pub draft_key: String,
    pub prompt: String,
}

/// Independent scroll state for one conversation/scope transcript.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineScrollState {
    pub at_bottom: bool,
    pub follow_bottom: bool,
    pub offset_y: f32,
    /// True after re-entering a previously visited scope until its saved offset is applied.
    pub restore_pending: bool,
}

impl Default for TimelineScrollState {
    fn default() -> Self {
        Self {
            at_bottom: true,
            follow_bottom: true,
            offset_y: 0.0,
            restore_pending: false,
        }
    }
}

/// Open source drawer state, bound to the server-scoped turn whose citation opened it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourcesUiState {
    pub open: bool,
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub highlighted_source_id: Option<u32>,
    /// Element scope and key that receive focus when the drawer is dismissed.
    pub trigger_scope: Option<String>,
    pub trigger_key: Option<String>,
}

/// Shared per-scope scroll registry. The scroll offset observer has no access to `AppState`, so
/// its view closure writes through an `Arc` clone while callbacks and tests read the same map.
#[derive(Clone, Default)]
pub struct TimelineScrollStore {
    states: Arc<Mutex<HashMap<String, TimelineScrollState>>>,
}

impl std::fmt::Debug for TimelineScrollStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let snapshot = self.lock().clone();
        formatter
            .debug_struct("TimelineScrollStore")
            .field("states", &snapshot)
            .finish()
    }
}

impl PartialEq for TimelineScrollStore {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.states, &other.states) || *self.lock() == *other.lock()
    }
}

impl TimelineScrollStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, TimelineScrollState>> {
        self.states
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Snapshot of the stored state for `scope` (default: following at the bottom).
    pub fn get(&self, scope: &str) -> TimelineScrollState {
        self.lock().get(scope).cloned().unwrap_or_default()
    }

    /// Records the latest scroll offset from the viewport's `on_scroll_offset` observer.
    pub fn record_offset(&self, scope: &str, offset_y: f32) {
        let mut states = self.lock();
        let entry = states.entry(scope.to_owned()).or_default();
        if !entry.restore_pending && offset_y.is_finite() {
            entry.offset_y = offset_y;
        }
    }

    /// Updates bottom visibility from `on_at_bottom`; user scrolling away detaches follow and
    /// scrolling back to the tail re-attaches it.
    pub fn set_at_bottom(&self, scope: &str, at_bottom: bool) {
        let mut states = self.lock();
        let entry = states.entry(scope.to_owned()).or_default();
        entry.at_bottom = at_bottom;
        if !entry.restore_pending {
            entry.follow_bottom = at_bottom;
        }
    }

    /// Marks a previously visited scope so its next mounted content restores its saved offset.
    pub fn mark_scope_entered(&self, scope: &str) {
        let mut states = self.lock();
        if let Some(entry) = states.get_mut(scope) {
            entry.restore_pending = true;
        }
    }

    /// Restores a pending scope's saved position when its conversation content mounts.
    pub fn restore_if_pending(&self, scope: &str, scroll_key: &str, tx: &mut Tx) -> bool {
        let saved = {
            let mut states = self.lock();
            match states.get_mut(scope) {
                Some(entry) if entry.restore_pending => {
                    entry.restore_pending = false;
                    Some(entry.clone())
                }
                _ => None,
            }
        };
        let Some(saved) = saved else {
            return false;
        };
        if saved.follow_bottom {
            tx.scroll_to_bottom_instant(scroll_key);
        } else {
            tx.scroll_to_y(scroll_key, saved.offset_y);
        }
        true
    }

    /// Re-attaches follow-at-bottom intent for a jump-to-latest press.
    pub fn request_follow(&self, scope: &str) {
        let mut states = self.lock();
        let entry = states.entry(scope.to_owned()).or_default();
        entry.restore_pending = false;
        entry.follow_bottom = true;
    }

    /// Drops stored scroll state for a deleted conversation scope.
    pub fn remove_scope(&self, scope: &str) {
        self.lock().remove(scope);
    }

    /// Test/diagnostic snapshot of all tracked scopes.
    pub fn scopes(&self) -> HashMap<String, TimelineScrollState> {
        self.lock().clone()
    }
}

/// One worker export write tracked until its reply is applied.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingExport {
    pub scope_key: String,
    pub format: ExportFormat,
    pub path: std::path::PathBuf,
    pub bytes: Vec<u8>,
    pub overwrite: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppState {
    pub activations: u32,
    pub dark: bool,
    pub scene: SceneMode,
    pub clicked_link: Option<String>,
    pub draft: rune::TextEdit,
    pub markdown_copy_states: HashMap<String, rune_kit::CopyButtonState>,
    pub answer_copy_states: HashMap<String, rune_kit::CopyButtonState>,
    pub artifact_copy_states: HashMap<String, rune_kit::CopyButtonState>,
    /// Per-scoped-card chart view selections, hidden series and table sorting.
    pub chart_views: HashMap<String, ChartViewState>,
    pub math: MathClient,
    /// Incremented whenever the off-thread math worker finishes work and wakes the UI.
    pub math_generation: u64,
    pub health: Option<Health>,
    pub last_error: Option<BackendError>,
    pub last_stream: Option<StreamPacket>,
    pub runtime: RuntimeState,
    pub turn_state: TurnState,
    pub connection_status: ConnectionStatus,
    pub health_status: LoadState,
    pub catalog_status: LoadState,
    pub projects_status: LoadState,
    pub threads_status: LoadState,
    pub catalog: Option<ModelCatalog>,
    pub projects: Option<Vec<Project>>,
    pub threads: Option<Vec<ThreadSummary>>,
    pub selected_model: Option<ModelSelection>,
    pub selection_seq: u64,
    pub model_picker_open: bool,
    pub model_filter: rune::TextEdit,
    pub model_fallback_notice: Option<String>,
    pub pending_requests: HashMap<RequestId, PendingRequest>,
    pub startup_started: bool,
    pub startup_suppressed: bool,
    pub next_state_order: u64,
    pub turn_terminal_orders: HashMap<String, (String, u64)>,
    /// Durable per-thread snapshot ordering watermark retained after live turns are removed.
    pub thread_snapshot_watermarks: HashMap<String, u64>,
    /// Latest applied thread-list request order.
    pub thread_list_watermark: u64,
    /// Per-thread metadata order for preserving newer local creations/snapshot updates.
    pub thread_orders: HashMap<String, u64>,
    /// Server memory mode and its ordering per draft scope key.
    pub thread_memory_modes: HashMap<String, (ThreadMemoryMode, u64)>,
    /// Top-bar memory mode picker visibility.
    pub memory_mode_menu_open: bool,
    /// Local memory mode choices for not-yet-created new-chat scopes.
    pub new_chat_memory_modes: HashMap<String, ThreadMemoryMode>,
    /// Latest scoped memory-mode failure per thread ID.
    pub memory_mode_errors: HashMap<String, String>,
    /// Thread scopes whose selected snapshot metadata has not resolved yet (fail closed).
    pub unresolved_thread_scopes: HashSet<String>,
    pub send_errors: HashMap<String, ScopedDiagnostic>,
    pub stop_errors: HashMap<String, ScopedDiagnostic>,
    pub pending_reconciliations: HashMap<RequestId, ReconcileRequest>,
    pub reconcile_blocked_scopes: HashSet<String>,
    /// Reconcile kind remembered for blocked scopes so a failed read can be retried.
    pub reconcile_kinds: HashMap<String, ReconcileKind>,
    /// Minimum request order required for an authoritative read to resolve each blocked scope.
    pub reconcile_min_orders: HashMap<String, u64>,
    /// Actionable running-turn recovery notices keyed by recovery scope.
    pub running_recovery_notices: HashMap<String, String>,
    /// Latest authoritative snapshot-reported active running turn per thread.
    pub authoritative_running_turns: HashMap<String, String>,
    /// Earlier reads can supply history but cannot supersede a newly accepted reader.
    pub stream_accept_orders: HashMap<String, u64>,
    /// Transport calls still executing after a same-origin reconnect, by recovery scope.
    pub retiring_writes: HashMap<String, RequestId>,
    pub last_submit_intent: Option<SubmitIntent>,
    pub last_steer_intent: Option<SteerIntent>,
    pub selected_project_id: Option<String>,
    pub selected_thread_id: Option<String>,
    pub thread_selection_seq: u64,
    pub selected_snapshot: Option<ThreadSnapshot>,
    pub selected_snapshot_order: u64,
    pub snapshot_status: LoadState,
    pub scoped_drafts: HashMap<String, String>,
    /// Scopes holding unsent text created or edited during this session (not loaded baseline).
    pub session_draft_scopes: HashSet<String>,
    /// Terminal live turns replaced by a newer stream before their snapshot was reconciled.
    pub unreconciled_terminal_turns: HashMap<String, Vec<LiveTurn>>,
    pub draft_store: DraftStore,
    pub incognito_scopes: HashSet<String>,
    /// Explicit local memory-only protection, kept separate from server metadata.
    pub local_incognito_scopes: HashSet<String>,
    /// Server-derived incognito scopes, kept separate from explicit local protection.
    pub server_incognito_scopes: HashSet<String>,
    pub verify: bool,
    pub submit_intents: Vec<SubmitIntent>,
    pub pending_submissions: HashMap<u64, PendingSubmission>,
    pub next_submit_id: u64,
    pub steer_intents: Vec<SteerIntent>,
    pub active_steers: HashMap<RequestId, ActiveSteer>,
    pub last_dispatched_steer_id: u64,
    pub pending_interrupts: HashMap<RequestId, InterruptTarget>,
    pub requested_interrupts: HashMap<String, String>,
    pub pending_approval_decisions: HashMap<RequestId, ApprovalDecisionTarget>,
    /// Selected parent for the next composer submission (`None` = omitted parent).
    pub branch_parent: Option<ParentTurnId>,
    pub pending_reverts: HashMap<RequestId, RevertTarget>,
    pub pending_comparison_reverts: HashMap<RequestId, ComparisonRevertTarget>,
    pub pending_forks: HashMap<RequestId, ForkTarget>,
    pub pending_renames: HashMap<RequestId, RenameTarget>,
    pub pending_deletes: HashMap<RequestId, DeleteTarget>,
    pub pending_project_creates: HashSet<RequestId>,
    pub pending_project_updates: HashMap<RequestId, ProjectUpdateTarget>,
    pub pending_project_deletes: HashMap<RequestId, ProjectDeleteTarget>,
    pub pending_thread_projects: HashMap<RequestId, ThreadProjectTarget>,
    pub pending_memory_modes: HashMap<RequestId, MemoryModeTarget>,
    /// Latest desired mode for a thread while an earlier mode request is still in flight.
    pub queued_memory_modes: HashMap<String, ThreadMemoryMode>,
    /// On-demand MCP settings dialog state, isolated from chat resources.
    pub mcp_settings: McpSettingsUi,
    /// In-flight MCP list/reload reads, guarded by dialog generation.
    pub pending_mcp_requests: HashMap<RequestId, McpRequestTarget>,
    /// In-flight MCP server PATCH updates, one per server at a time.
    pub pending_mcp_updates: HashMap<RequestId, McpUpdateTarget>,
    /// Latest queued per-field update for a server whose earlier PATCH is still in flight.
    pub queued_mcp_updates: HashMap<String, HashMap<McpUpdateField, McpQueuedUpdate>>,
    /// Scoped PATCH failure per MCP server, cleared on the next success or dialog close.
    pub mcp_update_errors: HashMap<String, String>,
    /// Order of each server's latest confirmed PATCH response, used to guard stale full lists.
    pub mcp_server_update_orders: HashMap<String, u64>,
    /// Closed-dialog update request IDs whose late replies must be consumed and ignored.
    pub discarded_mcp_requests: HashSet<RequestId>,
    /// On-demand GitHub Copilot connection dialog state, isolated from chat resources.
    pub copilot: CopilotUi,
    /// In-flight Copilot provider auth fetch, guarded by dialog and auth request generation.
    pub pending_copilot_auth: HashMap<RequestId, CopilotAuthTarget>,
    /// In-flight Copilot device-flow start requests, guarded by dialog generation.
    pub pending_copilot_start: HashMap<RequestId, CopilotStartTarget>,
    /// In-flight Copilot device-flow polls, guarded by dialog generation and flow identity.
    pub pending_copilot_polls: HashMap<RequestId, CopilotPollTarget>,
    /// In-flight Copilot disconnect requests, guarded by dialog generation.
    pub pending_copilot_disconnect: HashMap<RequestId, CopilotDisconnectTarget>,
    /// Closed/terminal Copilot request IDs whose late replies must be consumed and ignored.
    pub discarded_copilot_requests: HashSet<RequestId>,
    /// Applied appearance and saved server preference.
    pub preferences: Preferences,
    /// Off-thread preferences persistence controller.
    pub preferences_store: PreferencesStore,
    /// Safe warning from loading corrupt or invalid saved settings.
    pub preferences_notice: Option<String>,
    /// Editable server URL field in the settings dialog.
    pub server_url_input: rune::TextEdit,
    /// Scoped validation or live-work error from the last server switch attempt.
    pub server_switch_error: Option<String>,
    /// Optional packaged local server lifecycle controller.
    pub managed_server: ManagedServerClient,
    /// True while the managed server is the active target (false for explicit external targets).
    pub managed_active: bool,
    /// Latest generation accepted from the managed server controller.
    pub managed_generation: u64,
    /// True only after the owned child passed readiness and health verification.
    pub managed_ready: bool,
    /// True after the first managed connection was attached to the worker runtime.
    pub managed_connected_once: bool,
    /// Origin of the active managed server.
    pub managed_origin: Option<String>,
    /// Packaged-server installation state discovered at startup (preserved even while an
    /// explicit external target is active) for reset/retry fail-closed behaviour.
    pub managed_installation: ManagedServerInstallation,
    /// True after Rune's on_ready hook ran, even while managed startup is still pending.
    pub on_ready_received: bool,
    /// On-demand provider usage and resets dialog state, isolated from the model catalog.
    pub settings: SettingsUi,
    /// Docked model comparison split view and its single candidate run.
    pub comparison: ComparisonUi,
    /// In-flight provider usage requests, guarded by dialog generation.
    pub pending_quota_requests: HashMap<RequestId, QuotaRequestTarget>,
    /// Closed/superseded quota request IDs whose late replies must be consumed and ignored.
    pub discarded_quota_requests: HashSet<RequestId>,
    /// Scoped memory inspector state.
    pub memory_inspector: MemoryInspectorUi,
    /// In-flight scoped memory snapshot reads, guarded by scope and generation.
    pub pending_memory_snapshots: HashMap<RequestId, MemorySnapshotTarget>,
    /// Scoped editable profile and temporal fact forms.
    pub memory_facts: MemoryFactsUi,
    /// Episode deletion confirmation and feedback draft state.
    pub memory_manage: MemoryManageUi,
    /// In-flight profile and fact mutations, guarded by their originating scope.
    pub pending_profile_updates: HashMap<RequestId, ProfileUpdateTarget>,
    pub pending_fact_creates: HashMap<RequestId, FactCreateTarget>,
    pub pending_fact_updates: HashMap<RequestId, FactUpdateTarget>,
    pub pending_fact_deletes: HashMap<RequestId, FactDeleteTarget>,
    pub pending_episode_deletes: HashMap<RequestId, EpisodeDeleteTarget>,
    pub pending_memory_feedback: HashMap<RequestId, MemoryFeedbackTarget>,
    pub project_editor: Option<ProjectEditor>,
    pub project_action_error: Option<String>,
    pub thread_project_menu_open: Option<String>,
    pub thread_action_errors: HashMap<String, String>,
    pub thread_menu_open: Option<String>,
    pub renaming_thread_id: Option<String>,
    pub rename_title: rune::TextEdit,
    pub delete_confirmation_thread_id: Option<String>,
    /// Thread IDs deleted in this session; late replies and lists must never revive them.
    pub removed_thread_ids: HashSet<String>,
    pub branch_errors: HashMap<String, ScopedDiagnostic>,
    pub branch_error: Option<String>,
    pub fork_errors: HashMap<String, ScopedDiagnostic>,
    pub stop_error: Option<String>,
    pub send_error: Option<String>,
    pub navigation_seq: u64,
    pub last_dispatched_submit_id: u64,
    pub active_sends: HashMap<RequestId, ActiveSend>,
    pub active_streams: HashMap<RequestId, StreamBinding>,
    pub completed_refresh_turns: HashMap<String, String>,
    pub thread_refresh_serial: HashMap<String, u64>,
    pub next_refresh_serial: u64,
    pub pending_snapshot_refreshes: HashMap<RequestId, SnapshotRefresh>,
    pub timeline_scroll: TimelineScrollStore,
    pub sources_ui: SourcesUiState,
    pub running_thread_ids: HashSet<String>,
    pub awaiting_approval_thread_ids: HashSet<String>,
    pub sidebar_pane: PaneState,
    /// In-window quick switcher overlay and its focus restoration state.
    pub switcher: crate::shortcuts::QuickSwitcherUi,
    pub local_date: LocalDate,
    /// Files accepted from the picker/drop target, keyed by the draft scope
    /// they were bound to at acceptance time (task 07.02).
    pub staged_attachments: HashMap<String, Vec<StagedAttachment>>,
    /// In-flight upload requests routed back to their staged entry.
    pub pending_uploads: HashMap<RequestId, UploadTarget>,
    /// In-flight attachment removals routed back to their staged entry (or to
    /// cleanup bookkeeping when the chip was already removed locally).
    pub pending_attachment_deletes: HashMap<RequestId, AttachmentDeleteTarget>,
    /// Server attachment IDs for which a `DELETE` cleanup has been issued.
    /// Automatic cleanup is issued at most once per ID: duplicate presses,
    /// delayed replies and failure replies never re-issue it.
    pub attachment_cleanup_issued: HashSet<String>,
    /// Cleanup failures for server IDs whose chip is already gone locally
    /// (delayed upload success after removal), keyed by server ID.
    pub attachment_cleanup_failures: HashMap<String, String>,
    /// In-flight explicit attachment downloads routed by server ID (task 07.04).
    pub pending_attachment_downloads: HashMap<RequestId, String>,
    /// Bytes fetched through an explicit download action, keyed by server ID.
    /// Bytes are never fetched automatically when a turn renders.
    pub downloaded_attachments: HashMap<String, Vec<u8>>,
    /// Latest explicit-download failure per server ID (`404` renders as
    /// missing content, anything else as a download failure).
    pub attachment_download_errors: HashMap<String, String>,
    /// Uncertain attachment sends awaiting snapshot reconciliation, by scope.
    pub pending_attachment_reconciliations: HashMap<String, PendingAttachmentReconcile>,
    pub next_local_attachment_id: u64,
    /// True while a file drag hovers the composer drop target.
    pub attachment_drop_hover: bool,
    /// Per-card export status, keyed by `export_scope_key(prefix, format)`.
    pub export_statuses: HashMap<String, ExportStatus>,
    /// In-flight worker export writes keyed by request ID.
    pub pending_exports: HashMap<RequestId, PendingExport>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            activations: 0,
            dark: false,
            scene: SceneMode::Shell,
            clicked_link: None,
            draft: rune::TextEdit::default(),
            markdown_copy_states: HashMap::new(),
            answer_copy_states: HashMap::new(),
            artifact_copy_states: HashMap::new(),
            chart_views: HashMap::new(),
            math: MathClient::default(),
            math_generation: 0,
            health: None,
            last_error: None,
            last_stream: None,
            runtime: RuntimeState::default(),
            turn_state: TurnState::default(),
            connection_status: ConnectionStatus::default(),
            health_status: LoadState::default(),
            catalog_status: LoadState::default(),
            projects_status: LoadState::default(),
            threads_status: LoadState::default(),
            catalog: None,
            projects: None,
            threads: None,
            selected_model: None,
            selection_seq: 0,
            model_picker_open: false,
            model_filter: rune::TextEdit::default(),
            model_fallback_notice: None,
            pending_requests: HashMap::new(),
            startup_started: false,
            startup_suppressed: false,
            next_state_order: 0,
            turn_terminal_orders: HashMap::new(),
            thread_snapshot_watermarks: HashMap::new(),
            thread_list_watermark: 0,
            thread_orders: HashMap::new(),
            thread_memory_modes: HashMap::new(),
            memory_mode_menu_open: false,
            new_chat_memory_modes: HashMap::new(),
            memory_mode_errors: HashMap::new(),
            unresolved_thread_scopes: HashSet::new(),
            send_errors: HashMap::new(),
            stop_errors: HashMap::new(),
            pending_reconciliations: HashMap::new(),
            reconcile_blocked_scopes: HashSet::new(),
            reconcile_kinds: HashMap::new(),
            reconcile_min_orders: HashMap::new(),
            running_recovery_notices: HashMap::new(),
            authoritative_running_turns: HashMap::new(),
            stream_accept_orders: HashMap::new(),
            retiring_writes: HashMap::new(),
            last_submit_intent: None,
            last_steer_intent: None,
            selected_project_id: None,
            selected_thread_id: None,
            thread_selection_seq: 0,
            selected_snapshot: None,
            selected_snapshot_order: 0,
            snapshot_status: LoadState::default(),
            scoped_drafts: HashMap::new(),
            session_draft_scopes: HashSet::new(),
            unreconciled_terminal_turns: HashMap::new(),
            draft_store: DraftStore::default(),
            incognito_scopes: HashSet::new(),
            local_incognito_scopes: HashSet::new(),
            server_incognito_scopes: HashSet::new(),
            verify: false,
            submit_intents: Vec::new(),
            pending_submissions: HashMap::new(),
            next_submit_id: 0,
            steer_intents: Vec::new(),
            active_steers: HashMap::new(),
            last_dispatched_steer_id: 0,
            pending_interrupts: HashMap::new(),
            requested_interrupts: HashMap::new(),
            pending_approval_decisions: HashMap::new(),
            branch_parent: None,
            pending_reverts: HashMap::new(),
            pending_comparison_reverts: HashMap::new(),
            pending_forks: HashMap::new(),
            pending_renames: HashMap::new(),
            pending_deletes: HashMap::new(),
            pending_project_creates: HashSet::new(),
            pending_project_updates: HashMap::new(),
            pending_project_deletes: HashMap::new(),
            pending_thread_projects: HashMap::new(),
            pending_memory_modes: HashMap::new(),
            queued_memory_modes: HashMap::new(),
            mcp_settings: McpSettingsUi::default(),
            pending_mcp_requests: HashMap::new(),
            pending_mcp_updates: HashMap::new(),
            queued_mcp_updates: HashMap::new(),
            mcp_update_errors: HashMap::new(),
            mcp_server_update_orders: HashMap::new(),
            discarded_mcp_requests: HashSet::new(),
            copilot: CopilotUi::default(),
            pending_copilot_auth: HashMap::new(),
            pending_copilot_start: HashMap::new(),
            pending_copilot_polls: HashMap::new(),
            pending_copilot_disconnect: HashMap::new(),
            discarded_copilot_requests: HashSet::new(),
            preferences: Preferences::default(),
            preferences_store: PreferencesStore::default(),
            preferences_notice: None,
            server_url_input: rune::TextEdit::default(),
            server_switch_error: None,
            managed_server: ManagedServerClient::disabled(),
            managed_active: false,
            managed_generation: 0,
            managed_ready: false,
            managed_connected_once: false,
            managed_origin: None,
            managed_installation: ManagedServerInstallation::Unbundled,
            on_ready_received: false,
            settings: SettingsUi::default(),
            comparison: ComparisonUi::default(),
            pending_quota_requests: HashMap::new(),
            discarded_quota_requests: HashSet::new(),
            memory_inspector: MemoryInspectorUi::default(),
            pending_memory_snapshots: HashMap::new(),
            memory_facts: MemoryFactsUi::default(),
            memory_manage: MemoryManageUi::default(),
            pending_profile_updates: HashMap::new(),
            pending_fact_creates: HashMap::new(),
            pending_fact_updates: HashMap::new(),
            pending_fact_deletes: HashMap::new(),
            pending_episode_deletes: HashMap::new(),
            pending_memory_feedback: HashMap::new(),
            project_editor: None,
            project_action_error: None,
            thread_project_menu_open: None,
            thread_action_errors: HashMap::new(),
            thread_menu_open: None,
            renaming_thread_id: None,
            rename_title: rune::TextEdit::default(),
            delete_confirmation_thread_id: None,
            removed_thread_ids: HashSet::new(),
            branch_errors: HashMap::new(),
            branch_error: None,
            fork_errors: HashMap::new(),
            stop_error: None,
            send_error: None,
            navigation_seq: 0,
            last_dispatched_submit_id: 0,
            active_sends: HashMap::new(),
            active_streams: HashMap::new(),
            completed_refresh_turns: HashMap::new(),
            thread_refresh_serial: HashMap::new(),
            next_refresh_serial: 0,
            pending_snapshot_refreshes: HashMap::new(),
            timeline_scroll: TimelineScrollStore::default(),
            sources_ui: SourcesUiState::default(),
            running_thread_ids: HashSet::new(),
            awaiting_approval_thread_ids: HashSet::new(),
            sidebar_pane: PaneState::new(SIDEBAR_WIDTH),
            switcher: crate::shortcuts::QuickSwitcherUi::default(),
            local_date: LocalDate::default(),
            staged_attachments: HashMap::new(),
            pending_uploads: HashMap::new(),
            pending_attachment_deletes: HashMap::new(),
            attachment_cleanup_issued: HashSet::new(),
            attachment_cleanup_failures: HashMap::new(),
            pending_attachment_downloads: HashMap::new(),
            downloaded_attachments: HashMap::new(),
            attachment_download_errors: HashMap::new(),
            pending_attachment_reconciliations: HashMap::new(),
            next_local_attachment_id: 0,
            attachment_drop_hover: false,
            export_statuses: HashMap::new(),
            pending_exports: HashMap::new(),
        }
    }
}

fn model_selection_from_wire(model_id: &str) -> ModelSelection {
    if model_id == AUTO_MODEL_ID {
        ModelSelection::Auto
    } else {
        ModelSelection::Provider(model_id.to_owned())
    }
}

/// Correlate a saved turn with its submission even before the first SSE packet.
/// The counter also distinguishes submissions made in the same clock tick.
fn new_client_message_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "desktop-{:x}-{stamp:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn build_start_turn_request_from(send: &ActiveSend) -> StartTurnRequest {
    StartTurnRequest {
        input: send.prompt.trim().to_owned(),
        parent_turn_id: send.parent_turn_id.clone(),
        client_message_id: Some(send.client_message_id.clone()),
        model_id: Some(model_selection_from_wire(&send.model_id)),
        read_only_memory: None,
        flags: send
            .verify
            .then(PartialExperimentFlags::selective_verify_only),
        // Send the submission-time snapshot exactly once; never re-read the
        // staged chips when the create-thread stage advances to open-turn.
        attachment_ids: (!send.attachment_ids.is_empty()).then(|| send.attachment_ids.clone()),
    }
}

fn build_create_thread_request(intent: &SubmitIntent) -> CreateThreadRequest {
    CreateThreadRequest {
        title: None,
        memory_mode: Some(intent.memory_mode),
        project_id: match &intent.project_id {
            Some(project_id) => NullableField::Value(project_id.clone()),
            None => NullableField::Null,
        },
    }
}

fn build_steer_turn_request_from(
    client_message_id: &str,
    prompt: &str,
    expected_turn_id: &str,
    model_id: &str,
    verify: bool,
    attachment_ids: &[String],
) -> SteerTurnRequest {
    SteerTurnRequest {
        expected_turn_id: expected_turn_id.to_owned(),
        input: prompt.trim().to_owned(),
        client_message_id: Some(client_message_id.to_owned()),
        model_id: Some(model_selection_from_wire(model_id)),
        flags: verify.then(PartialExperimentFlags::selective_verify_only),
        attachment_ids: (!attachment_ids.is_empty()).then(|| attachment_ids.to_owned()),
    }
}

/// Assigns a steer stream a fresh high-bit sequence epoch so its packets are strictly newer
/// than any packet the superseded reader can still emit.
fn next_steer_sequence_base(last: Option<StreamSeq>) -> StreamSeq {
    const EPOCH_SHIFT: u32 = 32;
    let last = last.unwrap_or(0);
    let epoch = (last >> EPOCH_SHIFT).saturating_add(1);
    (epoch << EPOCH_SHIFT) | 1
}

impl AppState {
    /// Returns the per-code-block copy confirmation state, creating an idle entry on demand.
    pub fn markdown_copy_state(&mut self, key: &str) -> &mut rune_kit::CopyButtonState {
        self.markdown_copy_states.entry(key.to_owned()).or_default()
    }

    /// Returns the answer-level copy confirmation state, creating an idle entry on demand.
    pub fn answer_copy_state(&mut self, key: &str) -> &mut rune_kit::CopyButtonState {
        self.answer_copy_states.entry(key.to_owned()).or_default()
    }

    /// Returns one artifact's copy confirmation state, creating an idle entry on demand.
    pub fn artifact_copy_state(&mut self, key: &str) -> &mut rune_kit::CopyButtonState {
        self.artifact_copy_states.entry(key.to_owned()).or_default()
    }

    /// Returns one scoped chart card's persistent UI selection state.
    pub fn chart_view_state(&mut self, key: &str) -> &mut ChartViewState {
        self.chart_views.entry(key.to_owned()).or_default()
    }

    /// Selects or clears the next-message branch parent (`None` sends an omitted parentTurnId).
    pub fn set_branch_parent(&mut self, parent: Option<ParentTurnId>) -> bool {
        let next = match parent {
            None | Some(ParentTurnId::Omitted) => None,
            other => other,
        };
        if self.branch_parent == next {
            return false;
        }
        self.branch_parent = next;
        true
    }

    /// Branches the next message from a rendered turn in the selected conversation.
    pub fn branch_from_turn(&mut self, thread_id: &str, turn_id: &str) -> bool {
        if turn_id.is_empty()
            || self.selected_thread_id.as_deref() != Some(thread_id)
            || !self.turn_is_rendered(thread_id, turn_id)
            || self.branch_switch_blocked_reason(thread_id).is_some()
        {
            return false;
        }
        self.set_branch_parent(Some(ParentTurnId::turn(turn_id)))
    }

    /// Clears a selected branch parent (intentional cancellation).
    pub fn cancel_branch_parent(&mut self) -> bool {
        self.set_branch_parent(None)
    }

    /// Reason sibling branch switching is refused for `thread_id`, if any.
    pub fn branch_switch_blocked_reason(&self, thread_id: &str) -> Option<&'static str> {
        if self.comparison_active_for_thread(thread_id) {
            return Some("Wait for the comparison candidate to finish before switching branches");
        }
        if self.comparison_pending_for_thread(thread_id) {
            return Some("Wait for the comparison result to reconcile before switching branches");
        }
        if self.delete_in_flight_for(thread_id) {
            return Some("Wait for the delete to finish before switching branches");
        }
        if self
            .pending_reverts
            .values()
            .any(|target| target.thread_id == thread_id)
        {
            return Some("Waiting for the current branch switch to finish");
        }
        if self
            .active_streams
            .values()
            .any(|binding| binding.thread_id == thread_id)
            || self.turn_state.pending_turn(thread_id).is_some()
            || self.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running && !live.final_status_applied()
            })
            || self
                .server_running_without_local_stream(thread_id)
                .is_some()
        {
            return Some("Wait for the active turn to finish before switching branches");
        }
        if self
            .active_sends
            .values()
            .any(|send| send.thread_id.as_deref() == Some(thread_id))
            || self
                .active_steers
                .values()
                .any(|steer| steer.thread_id == thread_id)
            || self
                .submit_intents
                .iter()
                .any(|intent| intent.thread_id.as_deref() == Some(thread_id))
            || self
                .steer_intents
                .iter()
                .any(|intent| intent.thread_id == thread_id)
        {
            return Some(
                "Wait for the pending message request to finish before switching branches",
            );
        }
        if self.reconcile_blocked_for(&self.thread_scope_key(thread_id), Some(thread_id)) {
            return Some("Refresh server state before switching branches");
        }
        None
    }

    /// Requests a revert to the clicked sibling's latest descendant leaf.
    ///
    /// Active streams and in-flight writes are guarded because the server's revert
    /// interrupts work. The returned snapshot is adopted when its reply arrives.
    pub fn select_sibling_branch(&mut self, thread_id: &str, sibling_turn_id: &str) -> bool {
        if self.selected_thread_id.as_deref() != Some(thread_id)
            || sibling_turn_id.is_empty()
            || self.branch_switch_blocked_reason(thread_id).is_some()
        {
            return false;
        }
        let Some(snapshot) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
        else {
            return false;
        };
        if !snapshot.turns.iter().any(|turn| turn.id == sibling_turn_id) {
            return false;
        }
        let leaf_id = latest_leaf_in_subtree(&snapshot.turns, sibling_turn_id);
        let order = self.next_order();
        let request = RevertThreadRequest {
            to_turn_id: Some(leaf_id.clone()),
        };
        match self.runtime.request_revert_thread(thread_id, request) {
            Ok(request_id) => {
                self.pending_reverts.insert(
                    request_id,
                    RevertTarget {
                        thread_id: thread_id.to_owned(),
                        to_turn_id: leaf_id,
                        sibling_turn_id: sibling_turn_id.to_owned(),
                        order,
                    },
                );
                self.clear_branch_error(thread_id);
                true
            }
            Err(error) => self.set_branch_error(
                thread_id,
                format!(
                    "Could not switch branches: {}",
                    BackendError::from(error).message
                ),
            ),
        }
    }

    /// True while a fork request from `thread_id` is awaiting its server snapshot.
    pub fn fork_in_flight_for(&self, thread_id: &str) -> bool {
        self.pending_forks
            .values()
            .any(|target| target.source_thread_id == thread_id)
    }

    /// True while `turn_id` in `thread_id` is the turn whose fork request is pending.
    pub fn fork_pending_for_turn(&self, thread_id: &str, turn_id: &str) -> bool {
        self.pending_forks.values().any(|target| {
            target.source_thread_id == thread_id && target.from_turn_id.as_deref() == Some(turn_id)
        })
    }

    /// Latest scoped fork failure for a rendered turn, without touching its snapshot.
    pub fn fork_error_for_turn(&self, thread_id: &str, turn_id: &str) -> Option<&str> {
        let scope = self.thread_scope_key(thread_id);
        self.fork_errors
            .get(&scope)
            .filter(|diagnostic| diagnostic.turn_id.as_deref() == Some(turn_id))
            .map(|diagnostic| diagnostic.message.as_str())
    }

    /// Forks `thread_id` from a rendered turn or a null root into a new thread.
    ///
    /// Duplicate requests for the same source thread are ignored while one is in flight.
    /// The original snapshot, selection and draft are untouched until a successful reply.
    pub fn fork_thread(
        &mut self,
        thread_id: &str,
        from_turn_id: Option<&str>,
        title: Option<&str>,
    ) -> bool {
        if thread_id.is_empty()
            || self.selected_thread_id.as_deref() != Some(thread_id)
            || self.fork_in_flight_for(thread_id)
            || self.delete_in_flight_for(thread_id)
            || self.comparison_pending_for_thread(thread_id)
            || self.comparison_active_for_thread(thread_id)
        {
            return false;
        }
        let from_turn_id = match from_turn_id {
            Some(turn_id) => {
                if turn_id.is_empty() || !self.turn_is_rendered(thread_id, turn_id) {
                    return false;
                }
                Some(turn_id.to_owned())
            }
            None => None,
        };
        let order = self.next_order();
        let request = ForkThreadRequest {
            from_turn_id: from_turn_id.clone(),
            title: title.map(str::to_owned),
        };
        match self.runtime.request_fork_thread(thread_id, request) {
            Ok(request_id) => {
                self.pending_forks.insert(
                    request_id,
                    ForkTarget {
                        source_thread_id: thread_id.to_owned(),
                        from_turn_id,
                        order,
                        navigation_seq: self.navigation_seq,
                    },
                );
                let _ = self.clear_fork_error(thread_id);
                true
            }
            Err(error) => self.set_fork_error(
                thread_id,
                from_turn_id.as_deref(),
                format!(
                    "Could not fork conversation: {}",
                    BackendError::from(error).message
                ),
            ),
        }
    }

    /// Forks the selected conversation from a rendered turn with no custom title.
    pub fn fork_from_turn(&mut self, thread_id: &str, turn_id: &str) -> bool {
        self.fork_thread(thread_id, Some(turn_id), None)
    }

    /// Forks the selected conversation from a rendered turn with an optional title.
    pub fn fork_from_turn_with_title(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        title: Option<&str>,
    ) -> bool {
        self.fork_thread(thread_id, Some(turn_id), title)
    }

    /// Forks the selected conversation from a null root (an empty thread).
    pub fn fork_from_root(&mut self, thread_id: &str, title: Option<&str>) -> bool {
        self.fork_thread(thread_id, None, title)
    }

    /// Trims and validates a conversation title against the protocol's 1–160 character limit.
    pub fn normalize_thread_title(raw: &str) -> Result<String, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Title must not be empty.");
        }
        if trimmed.chars().count() > 160 {
            return Err("Title must be 160 characters or fewer.");
        }
        Ok(trimmed.to_owned())
    }

    /// Latest rename/delete failure for a thread without touching its summary or snapshot.
    pub fn thread_action_error(&self, thread_id: &str) -> Option<&str> {
        self.thread_action_errors.get(thread_id).map(String::as_str)
    }

    fn set_thread_action_error(&mut self, thread_id: &str, message: String) -> bool {
        let changed = self.thread_action_errors.get(thread_id) != Some(&message);
        if changed {
            self.thread_action_errors
                .insert(thread_id.to_owned(), message);
        }
        changed
    }

    fn clear_thread_action_error(&mut self, thread_id: &str) -> bool {
        self.thread_action_errors.remove(thread_id).is_some()
    }

    fn thread_known(&self, thread_id: &str) -> bool {
        self.selected_thread_id.as_deref() == Some(thread_id)
            || self
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == thread_id)
            || self
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread.id == thread_id))
    }

    fn thread_title(&self, thread_id: &str) -> Option<String> {
        self.threads
            .as_ref()
            .and_then(|threads| threads.iter().find(|thread| thread.id == thread_id))
            .map(|thread| thread.title.clone())
            .or_else(|| {
                self.selected_snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.thread.id == thread_id)
                    .map(|snapshot| snapshot.thread.title.clone())
            })
    }

    /// True while a rename for `thread_id` awaits the server response.
    pub fn rename_in_flight_for(&self, thread_id: &str) -> bool {
        self.pending_renames
            .values()
            .any(|target| target.thread_id == thread_id)
    }

    /// True while a delete for `thread_id` awaits the server response.
    pub fn delete_in_flight_for(&self, thread_id: &str) -> bool {
        self.pending_deletes
            .values()
            .any(|target| target.thread_id == thread_id)
    }

    /// Toggles the per-row rename/delete action menu for a conversation.
    pub fn toggle_thread_menu(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) || !self.thread_known(thread_id) {
            return false;
        }
        if self.thread_menu_open.as_deref() == Some(thread_id) {
            self.thread_menu_open = None;
        } else {
            self.thread_menu_open = Some(thread_id.to_owned());
            self.thread_project_menu_open = None;
        }
        true
    }

    /// Opens the inline rename editor for a conversation with its current title.
    pub fn begin_rename_thread(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id)
            || !self.thread_known(thread_id)
            || self.delete_in_flight_for(thread_id)
        {
            return false;
        }
        let Some(title) = self.thread_title(thread_id) else {
            return false;
        };
        self.thread_menu_open = None;
        self.thread_project_menu_open = None;
        self.delete_confirmation_thread_id = None;
        if let Some(previous) = self.renaming_thread_id.clone()
            && previous != thread_id
        {
            let _ = self.clear_thread_action_error(&previous);
        }
        self.renaming_thread_id = Some(thread_id.to_owned());
        self.rename_title.replace_text(title);
        self.rename_title.focused = false;
        let _ = self.clear_thread_action_error(thread_id);
        true
    }

    /// Closes the rename editor without sending anything or changing thread data.
    pub fn cancel_rename_thread(&mut self) -> bool {
        let Some(thread_id) = self.renaming_thread_id.take() else {
            self.rename_title.replace_text("");
            return false;
        };
        self.rename_title.replace_text("");
        let _ = self.clear_thread_action_error(&thread_id);
        true
    }

    /// Validates and dispatches a rename, applying nothing locally until the server replies.
    pub fn rename_thread(&mut self, thread_id: &str, title: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) || !self.thread_known(thread_id) {
            return false;
        }
        if self.rename_in_flight_for(thread_id) || self.delete_in_flight_for(thread_id) {
            return false;
        }
        let trimmed = match Self::normalize_thread_title(title) {
            Ok(trimmed) => trimmed,
            Err(message) => {
                self.set_thread_action_error(thread_id, message.to_owned());
                return false;
            }
        };
        let request = UpdateThreadRequest {
            title: Some(trimmed),
            ..UpdateThreadRequest::default()
        };
        match self.runtime.request_update_thread(thread_id, request) {
            Ok(request_id) => {
                self.pending_renames.insert(
                    request_id,
                    RenameTarget {
                        thread_id: thread_id.to_owned(),
                    },
                );
                self.thread_menu_open = None;
                let _ = self.clear_thread_action_error(thread_id);
                true
            }
            Err(error) => self.set_thread_action_error(
                thread_id,
                format!(
                    "Could not rename conversation: {}",
                    BackendError::from(error).message
                ),
            ),
        }
    }

    /// Saves the inline rename editor's current text through [`Self::rename_thread`].
    pub fn save_rename_thread(&mut self) -> bool {
        let Some(thread_id) = self.renaming_thread_id.clone() else {
            return false;
        };
        let title = self.rename_title.text.clone();
        self.rename_thread(&thread_id, &title)
    }

    /// Opens the inline delete confirmation for a conversation without mutating any state.
    pub fn begin_delete_thread(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) || !self.thread_known(thread_id) {
            return false;
        }
        self.thread_menu_open = None;
        self.thread_project_menu_open = None;
        if self.renaming_thread_id.as_deref() == Some(thread_id) {
            self.renaming_thread_id = None;
            self.rename_title.replace_text("");
        }
        self.delete_confirmation_thread_id = Some(thread_id.to_owned());
        let _ = self.clear_thread_action_error(thread_id);
        true
    }

    /// Dismisses the delete confirmation without changing the thread or selection.
    pub fn cancel_delete_thread(&mut self) -> bool {
        self.delete_confirmation_thread_id.take().is_some()
    }

    /// Reason deletion is refused for `thread_id`, or `None` when safe to request.
    pub fn delete_thread_blocked_reason(&self, thread_id: &str) -> Option<&'static str> {
        if self.removed_thread_ids.contains(thread_id) {
            return Some("Conversation was already deleted");
        }
        if self.delete_in_flight_for(thread_id) {
            return Some("Deleting this conversation is already in progress");
        }
        if self.rename_in_flight_for(thread_id) {
            return Some("Wait for the rename to finish before deleting");
        }
        if self.thread_project_in_flight_for(thread_id) {
            return Some("Wait for the project assignment to finish before deleting");
        }
        if self
            .pending_reverts
            .values()
            .any(|target| target.thread_id == thread_id)
        {
            return Some("Wait for the current branch switch to finish before deleting");
        }
        if self
            .active_streams
            .values()
            .any(|binding| binding.thread_id == thread_id)
            || self.turn_state.pending_turn(thread_id).is_some()
            || self.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running && !live.final_status_applied()
            })
            || self
                .server_running_without_local_stream(thread_id)
                .is_some()
        {
            return Some("Wait for the active turn to finish before deleting");
        }
        let scope = self.thread_scope_key(thread_id);
        if self
            .active_sends
            .values()
            .any(|send| send.thread_id.as_deref() == Some(thread_id))
            || self
                .active_steers
                .values()
                .any(|steer| steer.thread_id == thread_id)
            || self
                .submit_intents
                .iter()
                .any(|intent| intent.thread_id.as_deref() == Some(thread_id))
            || self
                .steer_intents
                .iter()
                .any(|intent| intent.thread_id == thread_id)
            || self
                .pending_submissions
                .values()
                .any(|pending| pending.draft_key == scope)
        {
            return Some("Wait for the pending message request to finish before deleting");
        }
        if self
            .pending_forks
            .values()
            .any(|target| target.source_thread_id == thread_id)
        {
            return Some("Wait for the current fork to finish before deleting");
        }
        if self.reconcile_blocked_for(&scope, Some(thread_id)) {
            return Some("Refresh server state before deleting");
        }
        None
    }

    /// Dispatches a confirmed delete only when no active turn or write guard blocks it.
    pub fn confirm_delete_thread(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) || !self.thread_known(thread_id) {
            return false;
        }
        if self.delete_thread_blocked_reason(thread_id).is_some() {
            return false;
        }
        match self.runtime.request_delete_thread(thread_id) {
            Ok(request_id) => {
                self.pending_deletes.insert(
                    request_id,
                    DeleteTarget {
                        thread_id: thread_id.to_owned(),
                    },
                );
                let _ = self.clear_thread_action_error(thread_id);
                true
            }
            Err(error) => self.set_thread_action_error(
                thread_id,
                format!(
                    "Could not delete conversation: {}",
                    BackendError::from(error).message
                ),
            ),
        }
    }

    /// Trims and validates a project name against the protocol's 1–120 character limit.
    pub fn normalize_project_name(raw: &str) -> Result<String, &'static str> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Project name must not be empty.");
        }
        if trimmed.chars().count() > 120 {
            return Err("Project name must be 120 characters or fewer.");
        }
        Ok(trimmed.to_owned())
    }

    /// Trims and validates a project description against the protocol's 1000 character limit.
    pub fn normalize_project_description(raw: &str) -> Result<String, &'static str> {
        let trimmed = raw.trim();
        if trimmed.chars().count() > 1_000 {
            return Err("Description must be 1000 characters or fewer.");
        }
        Ok(trimmed.to_owned())
    }

    /// Trims and validates project custom instructions against the protocol's 4000 character limit.
    pub fn normalize_project_instructions(raw: &str) -> Result<String, &'static str> {
        let trimmed = raw.trim();
        if trimmed.chars().count() > 4_000 {
            return Err("Custom instructions must be 4000 characters or fewer.");
        }
        Ok(trimmed.to_owned())
    }

    /// Latest project form/create/delete failure.
    pub fn project_action_error(&self) -> Option<&str> {
        self.project_action_error.as_deref()
    }

    fn set_project_action_error(&mut self, message: impl Into<String>) -> bool {
        let message = message.into();
        let changed = self.project_action_error.as_deref() != Some(message.as_str());
        if changed {
            self.project_action_error = Some(message);
        }
        changed
    }

    fn clear_project_action_error(&mut self) -> bool {
        self.project_action_error.take().is_some()
    }

    /// True while a project create request awaits its server-returned record.
    pub fn project_create_in_flight(&self) -> bool {
        !self.pending_project_creates.is_empty()
    }

    /// True while `project_id` awaits a server update or delete response.
    pub fn project_update_in_flight_for(&self, project_id: &str) -> bool {
        self.pending_project_updates
            .values()
            .any(|target| target.project_id == project_id)
    }

    /// True while `project_id` awaits a server delete response.
    pub fn project_delete_in_flight_for(&self, project_id: &str) -> bool {
        self.pending_project_deletes
            .values()
            .any(|target| target.project_id == project_id)
    }

    /// True while any project mutation is in flight.
    pub fn project_mutation_in_flight(&self) -> bool {
        !self.pending_project_creates.is_empty()
            || !self.pending_project_updates.is_empty()
            || !self.pending_project_deletes.is_empty()
    }

    /// True while the open project editor's own request is in flight.
    pub fn project_editor_busy(&self) -> bool {
        match self.project_editor.as_ref().map(|editor| &editor.mode) {
            None => false,
            Some(ProjectEditorMode::Create) => self.project_create_in_flight(),
            Some(ProjectEditorMode::Edit { project_id }) => {
                self.project_update_in_flight_for(project_id)
                    || self.project_delete_in_flight_for(project_id)
            }
        }
    }

    /// Reason project deletion is currently refused, if any.
    pub fn project_delete_blocked_reason(&self, project_id: &str) -> Option<&'static str> {
        if self.project_delete_in_flight_for(project_id) {
            return Some("Deleting this project is already in progress");
        }
        if self.project_update_in_flight_for(project_id) {
            return Some("Wait for the project save to finish before deleting");
        }
        None
    }

    /// Opens the new-project form with empty fields, closing any prior editor error.
    pub fn open_project_create(&mut self) -> bool {
        if self.project_mutation_in_flight() {
            let _ = self.set_project_action_error("Wait for the current project update to finish.");
            return false;
        }
        self.project_editor = Some(ProjectEditor {
            mode: ProjectEditorMode::Create,
            name: rune::TextEdit::default(),
            description: rune::TextEdit::default(),
            custom_instructions: rune::TextEdit::default(),
            confirming_delete: false,
        });
        let _ = self.clear_project_action_error();
        true
    }

    /// Opens the edit form for an existing project, pre-filled from its server record.
    pub fn open_project_edit(&mut self, project_id: &str) -> bool {
        if self.project_mutation_in_flight() {
            let _ = self.set_project_action_error("Wait for the current project update to finish.");
            return false;
        }
        let Some(project) = self
            .projects
            .as_ref()
            .and_then(|projects| projects.iter().find(|project| project.id == project_id))
            .cloned()
        else {
            let _ = self.set_project_action_error("Project is no longer available.");
            return false;
        };
        self.project_editor = Some(ProjectEditor {
            mode: ProjectEditorMode::Edit {
                project_id: project.id,
            },
            name: rune::TextEdit::new(project.name),
            description: rune::TextEdit::new(project.description),
            custom_instructions: rune::TextEdit::new(project.custom_instructions),
            confirming_delete: false,
        });
        let _ = self.clear_project_action_error();
        true
    }

    /// Closes the project editor without sending anything. Pending mutations keep it open.
    pub fn cancel_project_editor(&mut self) -> bool {
        if self.project_editor.is_none() || self.project_editor_busy() {
            return false;
        }
        self.project_editor = None;
        let _ = self.clear_project_action_error();
        true
    }

    /// Opens the confirmed-delete step inside the project editor.
    pub fn begin_delete_project(&mut self, project_id: &str) -> bool {
        if self
            .projects
            .as_ref()
            .is_none_or(|projects| !projects.iter().any(|project| project.id == project_id))
        {
            let _ = self.set_project_action_error("Project is no longer available.");
            return false;
        }
        let same_editor = matches!(
            self.project_editor.as_ref(),
            Some(ProjectEditor {
                mode: ProjectEditorMode::Edit { project_id: current },
                ..
            }) if current == project_id
        );
        if !same_editor && !self.open_project_edit(project_id) {
            return false;
        }
        if let Some(editor) = self.project_editor.as_mut() {
            editor.confirming_delete = true;
        }
        let _ = self.clear_project_action_error();
        true
    }

    /// Dismisses the project delete confirmation without closing the edit form.
    pub fn cancel_delete_project(&mut self) -> bool {
        let Some(editor) = self.project_editor.as_ref() else {
            return false;
        };
        if !editor.confirming_delete {
            return false;
        }
        if editor
            .project_id()
            .is_some_and(|project_id| self.project_delete_in_flight_for(project_id))
        {
            return false;
        }
        if let Some(editor) = self.project_editor.as_mut() {
            editor.confirming_delete = false;
        }
        true
    }

    /// Saves the open project editor through create or update validation and dispatch.
    pub fn save_project_editor(&mut self) -> bool {
        let Some(editor) = self.project_editor.as_ref() else {
            return false;
        };
        let mode = editor.mode.clone();
        let name = editor.name.text.clone();
        let description = editor.description.text.clone();
        let custom_instructions = editor.custom_instructions.text.clone();
        match mode {
            ProjectEditorMode::Create => {
                self.create_project(&name, &description, &custom_instructions)
            }
            ProjectEditorMode::Edit { project_id } => {
                self.update_project(&project_id, &name, &description, &custom_instructions)
            }
        }
    }

    /// Validates and dispatches project creation; the server record is applied on reply.
    pub fn create_project(
        &mut self,
        name: &str,
        description: &str,
        custom_instructions: &str,
    ) -> bool {
        if self.project_create_in_flight() {
            return false;
        }
        let name = match Self::normalize_project_name(name) {
            Ok(name) => name,
            Err(message) => {
                let _ = self.set_project_action_error(message);
                return false;
            }
        };
        let description = match Self::normalize_project_description(description) {
            Ok(description) => description,
            Err(message) => {
                let _ = self.set_project_action_error(message);
                return false;
            }
        };
        let custom_instructions = match Self::normalize_project_instructions(custom_instructions) {
            Ok(custom_instructions) => custom_instructions,
            Err(message) => {
                let _ = self.set_project_action_error(message);
                return false;
            }
        };
        let request = CreateProjectRequest {
            name,
            description: (!description.is_empty()).then_some(description),
            custom_instructions: (!custom_instructions.is_empty()).then_some(custom_instructions),
        };
        match self.runtime.request_create_project(request) {
            Ok(request_id) => {
                self.pending_project_creates.insert(request_id);
                let _ = self.clear_project_action_error();
                true
            }
            Err(error) => {
                let _ = self.set_project_action_error(format!(
                    "Could not create project: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    /// Validates and dispatches project edit; empty description/instructions clear those fields.
    pub fn update_project(
        &mut self,
        project_id: &str,
        name: &str,
        description: &str,
        custom_instructions: &str,
    ) -> bool {
        if self.project_update_in_flight_for(project_id)
            || self.project_delete_in_flight_for(project_id)
        {
            return false;
        }
        let name = match Self::normalize_project_name(name) {
            Ok(name) => name,
            Err(message) => {
                let _ = self.set_project_action_error(message);
                return false;
            }
        };
        let description = match Self::normalize_project_description(description) {
            Ok(description) => description,
            Err(message) => {
                let _ = self.set_project_action_error(message);
                return false;
            }
        };
        let custom_instructions = match Self::normalize_project_instructions(custom_instructions) {
            Ok(custom_instructions) => custom_instructions,
            Err(message) => {
                let _ = self.set_project_action_error(message);
                return false;
            }
        };
        let request = UpdateProjectRequest {
            name: Some(name),
            description: Some(description),
            custom_instructions: Some(custom_instructions),
        };
        match self.runtime.request_update_project(project_id, request) {
            Ok(request_id) => {
                self.pending_project_updates.insert(
                    request_id,
                    ProjectUpdateTarget {
                        project_id: project_id.to_owned(),
                    },
                );
                let _ = self.clear_project_action_error();
                true
            }
            Err(error) => {
                let _ = self.set_project_action_error(format!(
                    "Could not save project: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    /// Dispatches a confirmed project delete only after the server's delete will be authoritative.
    pub fn confirm_delete_project(&mut self, project_id: &str) -> bool {
        if self
            .projects
            .as_ref()
            .is_none_or(|projects| !projects.iter().any(|project| project.id == project_id))
        {
            let _ = self.set_project_action_error("Project is no longer available.");
            return false;
        }
        if let Some(reason) = self.project_delete_blocked_reason(project_id) {
            if !self.project_delete_in_flight_for(project_id) {
                let _ = self.set_project_action_error(reason);
            }
            return false;
        }
        match self.runtime.request_delete_project(project_id) {
            Ok(request_id) => {
                self.pending_project_deletes.insert(
                    request_id,
                    ProjectDeleteTarget {
                        project_id: project_id.to_owned(),
                    },
                );
                let _ = self.clear_project_action_error();
                true
            }
            Err(error) => {
                let _ = self.set_project_action_error(format!(
                    "Could not delete project: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    /// True while `thread_id` awaits a project assignment reply.
    pub fn thread_project_in_flight_for(&self, thread_id: &str) -> bool {
        self.pending_thread_projects
            .values()
            .any(|target| target.thread_id == thread_id)
    }

    /// Opens the inline project picker for a conversation, closing its action menu.
    pub fn open_thread_project_menu(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) || !self.thread_known(thread_id) {
            return false;
        }
        self.thread_menu_open = None;
        if self.thread_project_menu_open.as_deref() == Some(thread_id) {
            return false;
        }
        self.thread_project_menu_open = Some(thread_id.to_owned());
        let _ = self.clear_thread_action_error(thread_id);
        true
    }

    /// Closes the inline project picker without changing membership.
    pub fn close_thread_project_menu(&mut self) -> bool {
        self.thread_project_menu_open.take().is_some()
    }

    /// Assigns or clears a conversation's project through `PATCH /api/threads/:id`.
    pub fn assign_thread_project(&mut self, thread_id: &str, project_id: Option<&str>) -> bool {
        if self.removed_thread_ids.contains(thread_id) || !self.thread_known(thread_id) {
            return false;
        }
        if self.delete_in_flight_for(thread_id) {
            let _ = self.set_thread_action_error(
                thread_id,
                "Wait for the delete to finish before changing projects.".to_owned(),
            );
            return false;
        }
        if self.rename_in_flight_for(thread_id) {
            let _ = self.set_thread_action_error(
                thread_id,
                "Wait for the rename to finish before changing projects.".to_owned(),
            );
            return false;
        }
        if self.thread_project_in_flight_for(thread_id) {
            return false;
        }
        if let Some(project_id) = project_id
            && self
                .projects
                .as_ref()
                .is_none_or(|projects| !projects.iter().any(|project| project.id == project_id))
        {
            let _ = self.set_thread_action_error(
                thread_id,
                "Could not assign project: project is no longer available.".to_owned(),
            );
            return false;
        }
        let current_project = self
            .threads
            .as_ref()
            .and_then(|threads| threads.iter().find(|thread| thread.id == thread_id))
            .map(|thread| thread.project_id.clone())
            .or_else(|| {
                self.selected_snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.thread.id == thread_id)
                    .map(|snapshot| snapshot.thread.project_id.clone())
            })
            .flatten();
        if current_project.as_deref() == project_id {
            let mut changed = self.close_thread_project_menu();
            changed |= self.clear_thread_action_error(thread_id);
            return changed;
        }
        let project_field = match project_id {
            Some(project_id) => NullableField::Value(project_id.to_owned()),
            None => NullableField::Null,
        };
        let request = UpdateThreadRequest {
            project_id: project_field,
            ..UpdateThreadRequest::default()
        };
        match self.runtime.request_update_thread(thread_id, request) {
            Ok(request_id) => {
                self.pending_thread_projects.insert(
                    request_id,
                    ThreadProjectTarget {
                        thread_id: thread_id.to_owned(),
                        project_id: project_id.map(str::to_owned),
                    },
                );
                if self.thread_project_menu_open.as_deref() == Some(thread_id) {
                    self.thread_project_menu_open = None;
                }
                let _ = self.clear_thread_action_error(thread_id);
                true
            }
            Err(error) => {
                let _ = self.set_thread_action_error(
                    thread_id,
                    format!(
                        "Could not assign project: {}",
                        BackendError::from(error).message
                    ),
                );
                false
            }
        }
    }

    /// Mode currently shown for the active scope: server-acknowledged metadata for an existing
    /// thread, or the local choice for a transient new-chat scope. Explicit local incognito
    /// protection always reads as incognito.
    pub fn active_memory_mode(&self) -> ThreadMemoryMode {
        if let Some(thread_id) = self.selected_thread_id.as_deref() {
            let scope = self.thread_scope_key(thread_id);
            if self.effective_incognito_scope(&scope) {
                return ThreadMemoryMode::Incognito;
            }
            if let Some((mode, _)) = self.thread_memory_modes.get(&scope) {
                return *mode;
            }
            if let Some(snapshot) = self
                .selected_snapshot
                .as_ref()
                .filter(|snapshot| snapshot.thread.id == thread_id)
            {
                return snapshot.thread.memory_mode;
            }
            if let Some(thread) = self
                .threads
                .as_ref()
                .and_then(|threads| threads.iter().find(|thread| thread.id == thread_id))
            {
                return thread.memory_mode;
            }
            ThreadMemoryMode::Full
        } else {
            let scope = self.draft_key();
            self.new_chat_memory_modes.get(&scope).copied().unwrap_or(
                if self.local_incognito_scopes.contains(&scope) {
                    ThreadMemoryMode::Incognito
                } else {
                    ThreadMemoryMode::Full
                },
            )
        }
    }

    /// Latest memory-mode rejection for the selected thread, if any.
    pub fn memory_mode_error(&self) -> Option<&str> {
        let thread_id = self.selected_thread_id.as_deref()?;
        self.memory_mode_errors.get(thread_id).map(String::as_str)
    }

    /// Latest requested mode still awaiting acknowledgement for the selected thread.
    pub fn memory_mode_pending_for_selected(&self) -> Option<ThreadMemoryMode> {
        let thread_id = self.selected_thread_id.as_deref()?;
        self.queued_memory_modes
            .get(thread_id)
            .copied()
            .or_else(|| {
                self.pending_memory_modes
                    .values()
                    .filter(|target| target.thread_id == thread_id)
                    .max_by_key(|target| target.order)
                    .map(|target| target.mode)
            })
    }

    /// True while a memory-mode change for `thread_id` awaits the server reply.
    pub fn memory_mode_in_flight_for(&self, thread_id: &str) -> bool {
        self.pending_memory_modes
            .values()
            .any(|target| target.thread_id == thread_id)
    }

    /// Toggles the top-bar memory mode picker, closing the model picker while opening.
    pub fn toggle_memory_picker(&mut self) {
        let opening = !self.memory_mode_menu_open;
        self.memory_mode_menu_open = opening;
        if opening {
            self.close_model_picker();
        }
    }

    /// Closes the top-bar memory mode picker without changing any mode.
    pub fn close_memory_picker(&mut self) {
        self.memory_mode_menu_open = false;
    }

    /// Selects a memory mode for the active new chat immediately or requests an acknowledged
    /// change for the selected existing thread through `PATCH /api/threads/:id/memory-mode`.
    /// Rejections never mutate the mode label, summary, snapshot or draft persistence scope.
    pub fn select_memory_mode(&mut self, mode: ThreadMemoryMode) -> bool {
        let Some(thread_id) = self.selected_thread_id.clone() else {
            let key = self.draft_key();
            let previous = self.new_chat_memory_modes.get(&key).copied();
            let map_changed = if mode == ThreadMemoryMode::Full {
                previous.is_some() && self.new_chat_memory_modes.remove(&key).is_some()
            } else if previous == Some(mode) {
                false
            } else {
                self.new_chat_memory_modes.insert(key, mode);
                true
            };
            let incognito_changed = self.set_draft_incognito(mode == ThreadMemoryMode::Incognito);
            return map_changed || incognito_changed;
        };
        if self.removed_thread_ids.contains(&thread_id) || !self.thread_known(&thread_id) {
            return false;
        }
        if let Some(pending_mode) = self
            .pending_memory_modes
            .values()
            .filter(|target| target.thread_id == thread_id)
            .max_by_key(|target| target.order)
            .map(|target| target.mode)
        {
            if mode == pending_mode {
                let cleared = self.queued_memory_modes.remove(&thread_id).is_some();
                return cleared;
            }
            if self.queued_memory_modes.get(&thread_id) == Some(&mode) {
                return false;
            }
            self.queued_memory_modes.insert(thread_id.clone(), mode);
            let _ = self.memory_mode_errors.remove(&thread_id);
            return true;
        }
        if self.active_memory_mode() == mode {
            return self.memory_mode_errors.remove(&thread_id).is_some();
        }
        self.dispatch_memory_mode_request(&thread_id, mode)
    }

    fn dispatch_memory_mode_request(&mut self, thread_id: &str, mode: ThreadMemoryMode) -> bool {
        let order = self.next_order();
        match self.runtime.request_update_thread_memory_mode(
            thread_id,
            UpdateThreadMemoryModeRequest { memory_mode: mode },
        ) {
            Ok(request_id) => {
                self.pending_memory_modes.insert(
                    request_id,
                    MemoryModeTarget {
                        thread_id: thread_id.to_owned(),
                        mode,
                        order,
                    },
                );
                let _ = self.memory_mode_errors.remove(thread_id);
                true
            }
            Err(error) => {
                let message = format!(
                    "Could not change memory mode: {}",
                    BackendError::from(error).message
                );
                let changed = self.memory_mode_errors.get(thread_id) != Some(&message);
                if changed {
                    self.memory_mode_errors
                        .insert(thread_id.to_owned(), message);
                }
                changed
            }
        }
    }

    /// True while the open MCP settings dialog has a current-generation request in flight.
    pub fn mcp_request_in_flight(&self) -> bool {
        self.mcp_settings.open
            && (self
                .pending_mcp_requests
                .values()
                .any(|target| target.generation == self.mcp_settings.request_generation)
                || self.mcp_update_in_flight())
    }

    /// True while a current-generation MCP list or reload request is in flight.
    pub fn mcp_load_in_flight(&self) -> bool {
        self.mcp_settings.open
            && self.pending_mcp_requests.values().any(|target| {
                target.generation == self.mcp_settings.request_generation
                    && matches!(target.kind, McpRequestKind::List | McpRequestKind::Reload)
            })
    }

    /// True while a current-generation MCP server PATCH is in flight.
    pub fn mcp_update_in_flight(&self) -> bool {
        self.mcp_settings.open
            && self
                .pending_mcp_updates
                .values()
                .any(|target| target.generation == self.mcp_settings.request_generation)
    }

    /// True while a current-generation MCP reload POST is in flight.
    pub fn mcp_reload_in_flight(&self) -> bool {
        self.mcp_settings.open
            && self.pending_mcp_requests.values().any(|target| {
                target.generation == self.mcp_settings.request_generation
                    && target.kind == McpRequestKind::Reload
            })
    }

    /// Latest pending or queued intent for one server field.
    fn mcp_latest_intent_for_field(
        &self,
        server: &str,
        field: McpUpdateField,
    ) -> Option<(McpFieldValue, u64)> {
        if !self.mcp_settings.open {
            return None;
        }
        let mut latest = None;
        if let Some(queued) = self
            .queued_mcp_updates
            .get(server)
            .and_then(|fields| fields.get(&field))
            && let Some((_, value)) = mcp_request_field_value(&queued.request)
        {
            latest = Some((value, queued.order));
        }
        for target in self.pending_mcp_updates.values() {
            if target.server != server
                || target.field != field
                || target.generation != self.mcp_settings.request_generation
            {
                continue;
            }
            if let Some((_, value)) = mcp_request_field_value(&target.request)
                && latest.is_none_or(|(_, order)| target.order > order)
            {
                latest = Some((value, target.order));
            }
        }
        latest
    }

    /// Effective enabled value for display, including any pending or queued change.
    pub fn mcp_server_effective_enabled(&self, server: &McpServerStatus) -> bool {
        match self.mcp_latest_intent_for_field(&server.name, McpUpdateField::Enabled) {
            Some((McpFieldValue::Enabled(value), _)) => value,
            _ => server.enabled,
        }
    }

    /// Effective trust value for display, including any pending or queued change.
    pub fn mcp_server_effective_trust(&self, server: &McpServerStatus) -> McpTrust {
        match self.mcp_latest_intent_for_field(&server.name, McpUpdateField::Trust) {
            Some((McpFieldValue::Trust(value), _)) => value,
            _ => server.trust,
        }
    }

    /// True while the given server field has a current-generation in-flight or queued update.
    pub fn mcp_server_field_pending(&self, server: &str, field: McpUpdateField) -> bool {
        if !self.mcp_settings.open {
            return false;
        }
        self.queued_mcp_updates
            .get(server)
            .is_some_and(|fields| fields.contains_key(&field))
            || self.pending_mcp_updates.values().any(|target| {
                target.server == server
                    && target.field == field
                    && target.generation == self.mcp_settings.request_generation
            })
    }

    /// True while any update for this server is in flight or queued.
    pub fn mcp_server_saving(&self, server: &str) -> bool {
        if !self.mcp_settings.open {
            return false;
        }
        self.queued_mcp_updates
            .get(server)
            .is_some_and(|fields| !fields.is_empty())
            || self.pending_mcp_updates.values().any(|target| {
                target.server == server && target.generation == self.mcp_settings.request_generation
            })
    }

    /// Latest scoped update rejection for one server, retained until success or close.
    pub fn mcp_server_update_error(&self, server: &str) -> Option<&str> {
        self.mcp_update_errors.get(server).map(String::as_str)
    }

    /// Opens the on-demand MCP settings dialog and requests the complete server list.
    pub fn open_mcp_settings(
        &mut self,
        trigger_scope: Option<String>,
        trigger_key: Option<String>,
    ) -> bool {
        let mut changed = false;
        if self.comparison.open {
            let _ = self.dismiss_comparison();
            changed = true;
        }
        if self.copilot.open {
            let _ = self.dismiss_copilot();
            changed = true;
        }
        if self.memory_inspector.open {
            let _ = self.dismiss_memory_inspector();
            changed = true;
        }
        if self.settings.open {
            let _ = self.dismiss_settings();
            changed = true;
        }
        let was_open = self.mcp_settings.open;
        changed |= !was_open;
        self.mcp_settings.open = true;
        if !was_open {
            self.queued_mcp_updates.clear();
            self.mcp_update_errors.clear();
            self.mcp_server_update_orders.clear();
        }
        if self.mcp_settings.trigger_scope != trigger_scope {
            self.mcp_settings.trigger_scope = trigger_scope;
            changed = true;
        }
        if self.mcp_settings.trigger_key != trigger_key {
            self.mcp_settings.trigger_key = trigger_key;
            changed = true;
        }
        if !self.mcp_request_in_flight() {
            changed |= self.dispatch_mcp_servers(McpRequestKind::List);
        }
        changed
    }

    /// Toggles the MCP settings dialog from the top-bar entry point.
    pub fn toggle_mcp_settings(&mut self, trigger_scope: String, trigger_key: String) -> bool {
        if self.mcp_settings.open {
            let _ = self.dismiss_mcp_settings();
            true
        } else {
            self.open_mcp_settings(Some(trigger_scope), Some(trigger_key))
        }
    }

    /// Closes the dialog, invalidates in-flight replies and returns the focus trigger.
    pub fn dismiss_mcp_settings(&mut self) -> Option<(String, String)> {
        self.mcp_settings.open = false;
        self.mcp_settings.request_generation = self.mcp_settings.request_generation.wrapping_add(1);
        if self.mcp_settings.status == LoadState::Loading {
            self.mcp_settings.status = LoadState::Idle;
        }
        let pending_updates: Vec<RequestId> = self.pending_mcp_updates.keys().copied().collect();
        for request_id in pending_updates {
            if self.pending_mcp_updates.remove(&request_id).is_some() {
                self.discarded_mcp_requests.insert(request_id);
            }
        }
        self.queued_mcp_updates.clear();
        self.mcp_update_errors.clear();
        self.mcp_server_update_orders.clear();
        match (
            self.mcp_settings.trigger_scope.take(),
            self.mcp_settings.trigger_key.take(),
        ) {
            (Some(scope), Some(key)) => Some((scope, key)),
            _ => None,
        }
    }

    /// Requests `POST /api/mcp/reload`, guarding duplicate clicks/Enter while one is in flight.
    pub fn reload_mcp_servers(&mut self) -> bool {
        if !self.mcp_settings.open || self.mcp_request_in_flight() {
            return false;
        }
        self.dispatch_mcp_servers(McpRequestKind::Reload)
    }

    fn dispatch_mcp_servers(&mut self, kind: McpRequestKind) -> bool {
        let generation = self.mcp_settings.request_generation.wrapping_add(1);
        self.mcp_settings.request_generation = generation;
        let changed = self.mcp_settings.status != LoadState::Loading;
        self.mcp_settings.status = LoadState::Loading;
        let result = match kind {
            McpRequestKind::List => self.runtime.request_list_mcp_servers(),
            McpRequestKind::Reload => self.runtime.request_reload_mcp_servers(),
        };
        match result {
            Ok(request_id) => {
                self.pending_mcp_requests
                    .insert(request_id, McpRequestTarget { kind, generation });
            }
            Err(error) => {
                self.mcp_settings.status = LoadState::Failed(BackendError::from(error));
            }
        }
        changed
    }

    fn apply_mcp_reply(
        &mut self,
        target: McpRequestTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.mcp_settings.open || target.generation != self.mcp_settings.request_generation {
            return false;
        }
        match result {
            Ok(BackendReply::McpServers(servers)) => {
                let changed = self.mcp_settings.servers.as_ref() != Some(&servers)
                    || self.mcp_settings.status != LoadState::Ready;
                self.mcp_settings.servers = Some(servers);
                self.mcp_settings.status = LoadState::Ready;
                self.mcp_update_errors.clear();
                self.mcp_server_update_orders.clear();
                self.queued_mcp_updates.clear();
                changed
            }
            Ok(_) => {
                let label = match target.kind {
                    McpRequestKind::List => "load",
                    McpRequestKind::Reload => "reload",
                };
                let error = BackendError::new(format!(
                    "Could not {label} MCP servers: unexpected server response."
                ));
                let changed = self.mcp_settings.status != LoadState::Failed(error.clone());
                self.mcp_settings.status = LoadState::Failed(error);
                changed
            }
            Err(error) => {
                let label = match target.kind {
                    McpRequestKind::List => "load",
                    McpRequestKind::Reload => "reload",
                };
                let error = BackendError::with_kind(
                    format!("Could not {label} MCP servers: {}", error.message),
                    error.kind,
                    error.http_status,
                );
                let changed = self.mcp_settings.status != LoadState::Failed(error.clone());
                self.mcp_settings.status = LoadState::Failed(error);
                changed
            }
        }
    }

    /// Requests one explicit enabled update for an MCP server.
    pub fn set_mcp_server_enabled(&mut self, server: &str, enabled: bool) -> bool {
        self.request_mcp_server_update(
            server,
            UpdateMcpServerRequest {
                enabled: Some(enabled),
                trust: None,
            },
        )
    }

    /// Requests one explicit trust update for an MCP server.
    pub fn set_mcp_server_trust(&mut self, server: &str, trust: McpTrust) -> bool {
        self.request_mcp_server_update(
            server,
            UpdateMcpServerRequest {
                enabled: None,
                trust: Some(trust),
            },
        )
    }

    /// Requests an explicit single-field MCP server update, deduplicating identical intents and
    /// queueing the latest newer per-field intent while an earlier PATCH for that server runs.
    pub fn request_mcp_server_update(
        &mut self,
        server: &str,
        request: UpdateMcpServerRequest,
    ) -> bool {
        if !self.mcp_settings.open || self.mcp_load_in_flight() {
            return false;
        }
        let Some((field, desired)) = mcp_request_field_value(&request) else {
            return false;
        };
        let Some(confirmed) = self
            .mcp_settings
            .servers
            .as_ref()
            .and_then(|servers| servers.iter().find(|item| item.name == server))
            .cloned()
        else {
            return false;
        };
        let confirmed_value = match field {
            McpUpdateField::Enabled => McpFieldValue::Enabled(confirmed.enabled),
            McpUpdateField::Trust => McpFieldValue::Trust(confirmed.trust),
        };
        let effective = self
            .mcp_latest_intent_for_field(server, field)
            .map_or(confirmed_value, |(value, _)| value);
        if effective == desired {
            return false;
        }
        let has_pending_for_server = self.pending_mcp_updates.values().any(|target| {
            target.server == server && target.generation == self.mcp_settings.request_generation
        });
        if has_pending_for_server {
            if let Some(queued) = self
                .queued_mcp_updates
                .get(server)
                .and_then(|fields| fields.get(&field))
                && mcp_request_field_value(&queued.request).map(|(_, value)| value) == Some(desired)
            {
                return false;
            }
            let order = self.next_order();
            self.queued_mcp_updates
                .entry(server.to_owned())
                .or_default()
                .insert(field, McpQueuedUpdate { request, order });
            true
        } else {
            self.dispatch_mcp_update(server.to_owned(), field, request, true)
        }
    }

    fn dispatch_mcp_update(
        &mut self,
        server: String,
        field: McpUpdateField,
        request: UpdateMcpServerRequest,
        clear_error: bool,
    ) -> bool {
        let order = self.next_order();
        match self
            .runtime
            .request_update_mcp_server(&server, request.clone())
        {
            Ok(request_id) => {
                self.pending_mcp_updates.insert(
                    request_id,
                    McpUpdateTarget {
                        server: server.clone(),
                        field,
                        request,
                        generation: self.mcp_settings.request_generation,
                        order,
                    },
                );
                let mut changed = true;
                if clear_error {
                    changed |= self.mcp_update_errors.remove(&server).is_some();
                }
                changed
            }
            Err(error) => {
                let message = format!(
                    "Could not update MCP server {server}: {}",
                    BackendError::from(error).message
                );
                let changed = self.mcp_update_errors.get(&server) != Some(&message);
                self.mcp_update_errors.insert(server, message);
                changed
            }
        }
    }

    fn apply_mcp_update_reply(
        &mut self,
        target: McpUpdateTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.mcp_settings.open || target.generation != self.mcp_settings.request_generation {
            return false;
        }
        let mut changed = false;
        match result {
            Ok(BackendReply::McpServers(servers)) => {
                changed |= self.merge_mcp_update_servers(&target, servers);
                changed |= self.mcp_update_errors.remove(&target.server).is_some();
            }
            Ok(_) => {
                let message = format!(
                    "Could not update MCP server {}: unexpected server response.",
                    target.server
                );
                if self.mcp_update_errors.get(&target.server) != Some(&message) {
                    self.mcp_update_errors
                        .insert(target.server.clone(), message);
                    changed = true;
                }
            }
            Err(error) => {
                let message = format!(
                    "Could not update MCP server {}: {}",
                    target.server, error.message
                );
                if self.mcp_update_errors.get(&target.server) != Some(&message) {
                    self.mcp_update_errors
                        .insert(target.server.clone(), message);
                    changed = true;
                }
            }
        }
        let next_queued = self
            .queued_mcp_updates
            .get(&target.server)
            .and_then(|fields| {
                fields
                    .iter()
                    .min_by_key(|(_, update)| update.order)
                    .map(|(field, update)| (*field, update.clone()))
            });
        if let Some((field, update)) = next_queued {
            let mut remove_server = false;
            if let Some(fields) = self.queued_mcp_updates.get_mut(&target.server) {
                fields.remove(&field);
                remove_server = fields.is_empty();
            }
            if remove_server {
                self.queued_mcp_updates.remove(&target.server);
            }
            changed |=
                self.dispatch_mcp_update(target.server.clone(), field, update.request, false);
        }
        changed
    }

    fn merge_mcp_update_servers(
        &mut self,
        target: &McpUpdateTarget,
        incoming: Vec<McpServerStatus>,
    ) -> bool {
        let order = target.order;
        let Some(current) = self.mcp_settings.servers.as_ref() else {
            let changed = self.mcp_settings.servers.as_ref() != Some(&incoming)
                || self.mcp_settings.status != LoadState::Ready;
            self.mcp_settings.servers = Some(incoming);
            self.mcp_settings.status = LoadState::Ready;
            self.mcp_server_update_orders
                .insert(target.server.clone(), order);
            return changed;
        };
        let incoming_names: HashSet<String> =
            incoming.iter().map(|server| server.name.clone()).collect();
        let mut merged = Vec::with_capacity(incoming.len());
        for entry in incoming {
            let name = entry.name.clone();
            let keep_existing = if name == target.server {
                self.mcp_server_update_orders
                    .get(&name)
                    .is_some_and(|&applied| applied > order)
            } else {
                // Another server's snapshot can be older than that server's own confirmed
                // PATCH response, so never let it overwrite a server that already updated.
                self.mcp_server_update_orders.contains_key(&name)
            };
            if keep_existing
                && let Some(existing) = current.iter().find(|server| server.name == name)
            {
                merged.push(existing.clone());
            } else {
                merged.push(entry);
            }
        }
        for existing in current {
            if !incoming_names.contains(&existing.name)
                && self
                    .mcp_server_update_orders
                    .get(&existing.name)
                    .is_some_and(|&applied| applied > order)
            {
                merged.push(existing.clone());
            }
        }
        let watermark = self
            .mcp_server_update_orders
            .get(&target.server)
            .copied()
            .unwrap_or(0);
        if order > watermark {
            self.mcp_server_update_orders
                .insert(target.server.clone(), order);
        }
        let changed = self.mcp_settings.servers.as_ref() != Some(&merged)
            || self.mcp_settings.status != LoadState::Ready;
        self.mcp_settings.servers = Some(merged);
        self.mcp_settings.status = LoadState::Ready;
        changed
    }

    /// True while the open Copilot dialog has a current-generation auth request in flight.
    pub fn copilot_auth_loading(&self) -> bool {
        self.copilot.open
            && self.pending_copilot_auth.values().any(|target| {
                target.generation == self.copilot.generation && target.seq == self.copilot.auth_seq
            })
    }

    /// True while the open Copilot dialog has a current-generation start request in flight.
    pub fn copilot_start_in_flight(&self) -> bool {
        self.copilot.open
            && self
                .pending_copilot_start
                .values()
                .any(|target| target.generation == self.copilot.generation)
    }

    /// True while the open Copilot dialog has a current-generation disconnect request in flight.
    pub fn copilot_disconnect_in_flight(&self) -> bool {
        self.copilot.open
            && self
                .pending_copilot_disconnect
                .values()
                .any(|target| target.generation == self.copilot.generation)
    }

    /// True while the active Copilot device flow has a poll in flight.
    pub fn copilot_poll_in_flight(&self) -> bool {
        let Some(flow) = self.copilot.flow.as_ref() else {
            return false;
        };
        self.copilot.open
            && self.pending_copilot_polls.values().any(|target| {
                target.generation == self.copilot.generation && target.flow_id == flow.id
            })
    }

    /// Whether the latest fetched provider auth status reports Copilot connected.
    pub fn copilot_connected(&self) -> bool {
        self.copilot
            .auth
            .as_ref()
            .is_some_and(|status| status.connected)
    }

    /// Account label from the latest provider auth status, when available.
    pub fn copilot_account_label(&self) -> Option<&str> {
        self.copilot
            .auth
            .as_ref()
            .and_then(|status| status.account_label.as_deref())
    }

    /// Provider-reported auth error from the latest provider auth status, when available.
    pub fn copilot_provider_error(&self) -> Option<&str> {
        self.copilot
            .auth
            .as_ref()
            .and_then(|status| status.error.as_deref())
            .filter(|message| !message.trim().is_empty())
    }

    fn discard_pending_copilot_requests(&mut self) {
        let ids: Vec<RequestId> = self
            .pending_copilot_auth
            .keys()
            .chain(self.pending_copilot_start.keys())
            .chain(self.pending_copilot_polls.keys())
            .chain(self.pending_copilot_disconnect.keys())
            .copied()
            .collect();
        for request_id in ids {
            self.pending_copilot_auth.remove(&request_id);
            self.pending_copilot_start.remove(&request_id);
            self.pending_copilot_polls.remove(&request_id);
            self.pending_copilot_disconnect.remove(&request_id);
            self.discarded_copilot_requests.insert(request_id);
        }
    }

    fn clear_copilot_flow(&mut self) {
        self.copilot.flow = None;
        let polls: Vec<RequestId> = self.pending_copilot_polls.keys().copied().collect();
        for request_id in polls {
            self.pending_copilot_polls.remove(&request_id);
            self.discarded_copilot_requests.insert(request_id);
        }
    }

    fn dispatch_copilot_auth(&mut self) -> bool {
        if !self.copilot.open {
            return false;
        }
        self.copilot.auth_seq = self.copilot.auth_seq.wrapping_add(1);
        let seq = self.copilot.auth_seq;
        let generation = self.copilot.generation;
        let mut changed = self.copilot.auth_status != LoadState::Loading;
        self.copilot.auth_status = LoadState::Loading;
        match self.runtime.request_provider_auth() {
            Ok(request_id) => {
                self.pending_copilot_auth
                    .insert(request_id, CopilotAuthTarget { generation, seq });
            }
            Err(error) => {
                let error = BackendError::from(error);
                let message = format!("Could not load GitHub Copilot status: {}", error.message);
                self.copilot.auth_status = LoadState::Failed(error);
                changed |= self.copilot.error.as_deref() != Some(message.as_str());
                self.copilot.error = Some(message);
            }
        }
        changed
    }

    /// Opens the on-demand GitHub Copilot connection dialog and fetches provider auth truth.
    pub fn open_copilot(
        &mut self,
        trigger_scope: Option<String>,
        trigger_key: Option<String>,
    ) -> bool {
        let mut changed = !self.copilot.open;
        if self.comparison.open {
            let _ = self.dismiss_comparison();
            changed = true;
        }
        if self.mcp_settings.open {
            let _ = self.dismiss_mcp_settings();
            changed = true;
        }
        if self.memory_inspector.open {
            let _ = self.dismiss_memory_inspector();
            changed = true;
        }
        if self.settings.open {
            let _ = self.dismiss_settings();
            changed = true;
        }
        if !self.copilot.open {
            self.discard_pending_copilot_requests();
            self.clear_copilot_flow();
            self.copilot.auth = None;
            self.copilot.auth_status = LoadState::Idle;
            self.copilot.error = None;
        }
        self.copilot.open = true;
        if self.copilot.trigger_scope != trigger_scope {
            self.copilot.trigger_scope = trigger_scope;
            changed = true;
        }
        if self.copilot.trigger_key != trigger_key {
            self.copilot.trigger_key = trigger_key;
            changed = true;
        }
        changed |= self.dispatch_copilot_auth();
        changed
    }

    /// Toggles the Copilot connection dialog from the top-bar entry point.
    pub fn toggle_copilot(&mut self, trigger_scope: String, trigger_key: String) -> bool {
        if self.copilot.open {
            let _ = self.dismiss_copilot();
            true
        } else {
            self.open_copilot(Some(trigger_scope), Some(trigger_key))
        }
    }

    /// Closes the dialog, cancels polling, clears device secrets and returns the focus trigger.
    pub fn dismiss_copilot(&mut self) -> Option<(String, String)> {
        self.copilot.open = false;
        self.copilot.generation = self.copilot.generation.wrapping_add(1);
        self.copilot.auth_seq = self.copilot.auth_seq.wrapping_add(1);
        self.discard_pending_copilot_requests();
        self.clear_copilot_flow();
        self.copilot.auth = None;
        self.copilot.auth_status = LoadState::Idle;
        self.copilot.error = None;
        match (
            self.copilot.trigger_scope.take(),
            self.copilot.trigger_key.take(),
        ) {
            (Some(scope), Some(key)) => Some((scope, key)),
            _ => None,
        }
    }

    /// Retries the provider auth fetch after a failed on-demand load.
    pub fn retry_copilot_auth(&mut self) -> bool {
        if !self.copilot.open || self.copilot_auth_loading() {
            return false;
        }
        self.copilot.error = None;
        self.dispatch_copilot_auth()
    }

    /// Requests `POST /api/providers/github-copilot/device/start`, guarded against duplicates.
    pub fn start_copilot_device_flow(&mut self) -> bool {
        if !self.copilot.open
            || self.copilot.flow.is_some()
            || self.copilot_start_in_flight()
            || self.copilot_disconnect_in_flight()
            || self.copilot.auth_status == LoadState::Loading
        {
            return false;
        }
        let Some(auth) = self.copilot.auth.as_ref() else {
            return false;
        };
        if auth.connected {
            return false;
        }
        let generation = self.copilot.generation;
        let _ = self.copilot.error.take();
        match self.runtime.request_start_copilot_device_flow() {
            Ok(request_id) => {
                self.pending_copilot_start
                    .insert(request_id, CopilotStartTarget { generation });
            }
            Err(error) => {
                self.copilot.error = Some(format!(
                    "Could not start GitHub Copilot device flow: {}",
                    BackendError::from(error).message
                ));
            }
        }
        true
    }

    fn apply_copilot_auth_reply(
        &mut self,
        target: CopilotAuthTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.copilot.open
            || target.generation != self.copilot.generation
            || target.seq != self.copilot.auth_seq
        {
            return false;
        }
        let previous_connected = self.copilot_connected();
        match result {
            Ok(BackendReply::ProviderAuth(providers)) => {
                if let Some(status) = providers
                    .into_iter()
                    .find(|status| status.provider == "github-copilot")
                {
                    let mut changed = self.copilot.auth.as_ref() != Some(&status)
                        || self.copilot.auth_status != LoadState::Ready
                        || self.copilot.error.is_some();
                    if previous_connected != status.connected {
                        changed |= self.note_provider_change();
                    }
                    self.copilot.auth = Some(status);
                    self.copilot.auth_status = LoadState::Ready;
                    self.copilot.error = None;
                    changed
                } else {
                    let error =
                        BackendError::new("Server did not report GitHub Copilot auth status.");
                    let message =
                        format!("Could not load GitHub Copilot status: {}", error.message);
                    let changed = self.copilot.auth_status != LoadState::Failed(error.clone())
                        || self.copilot.error.as_deref() != Some(message.as_str());
                    self.copilot.auth_status = LoadState::Failed(error);
                    self.copilot.error = Some(message);
                    changed
                }
            }
            Ok(_) => {
                let error = BackendError::new("unexpected server response.");
                let message = format!("Could not load GitHub Copilot status: {}", error.message);
                let changed = self.copilot.auth_status != LoadState::Failed(error.clone())
                    || self.copilot.error.as_deref() != Some(message.as_str());
                self.copilot.auth_status = LoadState::Failed(error);
                self.copilot.error = Some(message);
                changed
            }
            Err(error) => {
                let message = format!("Could not load GitHub Copilot status: {}", error.message);
                let changed = self.copilot.auth_status != LoadState::Failed(error.clone())
                    || self.copilot.error.as_deref() != Some(message.as_str());
                self.copilot.auth_status = LoadState::Failed(error);
                self.copilot.error = Some(message);
                changed
            }
        }
    }

    fn apply_copilot_start_reply(
        &mut self,
        target: CopilotStartTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.copilot.open
            || target.generation != self.copilot.generation
            || self.copilot.flow.is_some()
        {
            return false;
        }
        match result {
            Ok(BackendReply::CopilotDeviceFlowStarted(start)) => {
                let now = self.runtime.now();
                self.copilot.flow_seq = self.copilot.flow_seq.wrapping_add(1);
                let flow_id = self.copilot.flow_seq;
                let interval_secs = f64::from(start.interval);
                let expires_at = now + f64::from(start.expires_in);
                self.copilot.flow = Some(CopilotFlowUi {
                    id: flow_id,
                    device_code: start.device_code,
                    user_code: start.user_code,
                    verification_uri: start.verification_uri,
                    interval_secs,
                    expires_at,
                    next_poll_at: Some(now + interval_secs),
                    last_status: Some(CopilotDeviceFlowStatus::Pending),
                });
                self.copilot.error = None;
                true
            }
            Ok(_) => {
                let message =
                    "Could not start GitHub Copilot device flow: unexpected server response.";
                let changed = self.copilot.error.as_deref() != Some(message);
                self.copilot.error = Some(message.to_owned());
                changed
            }
            Err(error) => {
                let message = format!(
                    "Could not start GitHub Copilot device flow: {}",
                    error.message
                );
                let changed = self.copilot.error.as_deref() != Some(message.as_str());
                self.copilot.error = Some(message);
                changed
            }
        }
    }

    fn apply_copilot_poll_reply(
        &mut self,
        target: CopilotPollTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.copilot.open
            || target.generation != self.copilot.generation
            || self.copilot.flow.as_ref().map(|flow| flow.id) != Some(target.flow_id)
        {
            return false;
        }
        let secret = self
            .copilot
            .flow
            .as_ref()
            .map(|flow| flow.device_code.expose().to_owned());
        match result {
            Ok(BackendReply::CopilotDeviceFlowPolled(poll)) => match poll.status {
                CopilotDeviceFlowStatus::Pending => {
                    let now = self.runtime.now();
                    if let Some(flow) = self.copilot.flow.as_mut() {
                        flow.last_status = Some(CopilotDeviceFlowStatus::Pending);
                        flow.next_poll_at = Some(now + flow.interval_secs);
                    }
                    true
                }
                CopilotDeviceFlowStatus::SlowDown => {
                    let now = self.runtime.now();
                    if let Some(flow) = self.copilot.flow.as_mut() {
                        flow.interval_secs += 5.0;
                        flow.last_status = Some(CopilotDeviceFlowStatus::SlowDown);
                        flow.next_poll_at = Some(now + flow.interval_secs);
                    }
                    true
                }
                CopilotDeviceFlowStatus::Authorized => {
                    let account_label = poll.account_label;
                    self.clear_copilot_flow();
                    self.copilot.auth = Some(ProviderAuthStatus {
                        provider: "github-copilot".to_owned(),
                        connected: true,
                        account_label,
                        expires_at: None,
                        error: None,
                    });
                    self.copilot.auth_status = LoadState::Ready;
                    self.copilot.error = None;
                    let _ = self.dispatch_copilot_auth();
                    let _ = self.note_provider_change();
                    self.dispatch_resource(ResourceKind::Catalog);
                    true
                }
                CopilotDeviceFlowStatus::Denied => {
                    self.clear_copilot_flow();
                    self.copilot.error = Some("GitHub denied the authorization.".to_owned());
                    true
                }
                CopilotDeviceFlowStatus::Expired => {
                    self.clear_copilot_flow();
                    self.copilot.error =
                        Some("The device code expired. Request a new code.".to_owned());
                    true
                }
            },
            Ok(_) => {
                self.clear_copilot_flow();
                self.copilot.error = Some(
                    "Could not check GitHub authorization: unexpected server response.".to_owned(),
                );
                true
            }
            Err(error) => {
                self.clear_copilot_flow();
                let detail = redact_copilot_secret(&error.message, secret.as_deref());
                self.copilot.error =
                    Some(format!("Could not check GitHub authorization: {detail}"));
                true
            }
        }
    }

    /// Requests `DELETE /api/providers/github-copilot/auth`, guarded against double actions.
    pub fn disconnect_copilot(&mut self) -> bool {
        if !self.copilot.open
            || self.copilot.flow.is_some()
            || self.copilot_start_in_flight()
            || self.copilot_disconnect_in_flight()
        {
            return false;
        }
        let Some(auth) = self.copilot.auth.as_ref() else {
            return false;
        };
        if !auth.connected {
            return false;
        }
        let generation = self.copilot.generation;
        let _ = self.copilot.error.take();
        match self.runtime.request_disconnect_copilot() {
            Ok(request_id) => {
                self.pending_copilot_disconnect
                    .insert(request_id, CopilotDisconnectTarget { generation });
            }
            Err(error) => {
                self.copilot.error = Some(format!(
                    "Could not disconnect GitHub Copilot: {}",
                    BackendError::from(error).message
                ));
            }
        }
        true
    }

    fn apply_copilot_disconnect_reply(
        &mut self,
        target: CopilotDisconnectTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.copilot.open || target.generation != self.copilot.generation {
            return false;
        }
        match result {
            Ok(BackendReply::CopilotDisconnected) => {
                if let Some(auth) = self.copilot.auth.as_mut() {
                    auth.connected = false;
                    auth.account_label = None;
                    auth.expires_at = None;
                    auth.error = None;
                } else {
                    self.copilot.auth = Some(ProviderAuthStatus {
                        provider: "github-copilot".to_owned(),
                        connected: false,
                        account_label: None,
                        expires_at: None,
                        error: None,
                    });
                }
                self.copilot.error = None;
                let _ = self.dispatch_copilot_auth();
                let _ = self.note_provider_change();
                self.dispatch_resource(ResourceKind::Catalog);
                true
            }
            Ok(_) => {
                self.copilot.error = Some(
                    "Could not disconnect GitHub Copilot: unexpected server response.".to_owned(),
                );
                true
            }
            Err(error) => {
                self.copilot.error = Some(format!(
                    "Could not disconnect GitHub Copilot: {}",
                    error.message
                ));
                true
            }
        }
    }

    fn copilot_next_deadline(&self) -> Option<f64> {
        if !self.copilot.open {
            return None;
        }
        let flow = self.copilot.flow.as_ref()?;
        let mut deadline = flow.expires_at.is_finite().then_some(flow.expires_at);
        if !self.copilot_poll_in_flight()
            && let Some(next) = flow.next_poll_at.filter(|value| value.is_finite())
        {
            deadline = Some(match deadline {
                Some(current) => current.min(next),
                None => next,
            });
        }
        deadline
    }

    fn step_copilot(&mut self) -> bool {
        if !self.copilot.open {
            return false;
        }
        let now = self.runtime.now();
        let Some(flow) = self.copilot.flow.as_ref() else {
            return false;
        };
        if now >= flow.expires_at {
            self.clear_copilot_flow();
            self.copilot.error = Some("The device code expired — request a new code.".to_owned());
            return true;
        }
        if self.copilot_poll_in_flight() {
            return false;
        }
        let Some(next_poll_at) = flow.next_poll_at else {
            return false;
        };
        if now < next_poll_at {
            return false;
        }
        let device_code = flow.device_code.clone();
        let flow_id = flow.id;
        let generation = self.copilot.generation;
        if let Some(flow) = self.copilot.flow.as_mut() {
            flow.next_poll_at = None;
        }
        match self
            .runtime
            .request_poll_copilot_device_flow(device_code.expose())
        {
            Ok(request_id) => {
                self.pending_copilot_polls.insert(
                    request_id,
                    CopilotPollTarget {
                        generation,
                        flow_id,
                    },
                );
            }
            Err(error) => {
                self.clear_copilot_flow();
                let detail = redact_copilot_secret(
                    &BackendError::from(error).message,
                    Some(device_code.expose()),
                );
                self.copilot.error =
                    Some(format!("Could not check GitHub authorization: {detail}"));
            }
        }
        true
    }

    /// Applies validated appearance preferences to in-memory state; `dark` mirrors the theme.
    fn apply_preferences_values(&mut self, preferences: Preferences) -> bool {
        let changed = self.preferences != preferences || self.dark != preferences.theme.is_dark();
        self.preferences = preferences;
        self.dark = self.preferences.theme.is_dark();
        changed
    }

    /// Applies already-loaded preferences and attaches off-thread persistence.
    pub fn attach_preferences_loaded(
        &mut self,
        repository: Arc<dyn PreferencesRepository>,
        loaded: Preferences,
        warning: Option<String>,
    ) -> bool {
        let (loaded, validation_warning) = loaded.validated();
        let warning = match (warning, validation_warning) {
            (Some(first), Some(second)) => Some(format!("{first} {second}")),
            (first, second) => first.or(second),
        };
        let changed = self.apply_preferences_values(loaded.clone());
        self.preferences_store.attach(repository, loaded);
        if self.preferences_notice != warning {
            self.preferences_notice = warning;
            return true;
        }
        changed
    }

    /// Loads preferences from `repository` safely and attaches its writer thread.
    pub fn attach_preferences_repository(
        &mut self,
        repository: Arc<dyn PreferencesRepository>,
    ) -> bool {
        let loaded = repository.load();
        self.attach_preferences_loaded(repository, loaded.preferences, loaded.warning)
    }

    fn persist_preferences(&mut self) -> bool {
        self.preferences_store.queue_save(&self.preferences)
    }

    fn persist_preferences_forced(&mut self) -> bool {
        self.preferences_store.queue_save_force(&self.preferences)
    }

    /// Safe warning from the last settings load, if any.
    pub fn preferences_warning(&self) -> Option<&str> {
        self.preferences_notice.as_deref()
    }

    /// Last off-thread preferences save failure, if any.
    pub fn preferences_save_error(&self) -> Option<&str> {
        self.preferences_store.last_error()
    }

    /// Applied text scale multiplier for `Cx::zoom`.
    pub fn text_scale(&self) -> f32 {
        self.preferences.text_scale()
    }

    /// Retries the current applied preferences after a failed save.
    pub fn retry_preferences_save(&mut self) -> bool {
        if self.preferences_store.last_error().is_none() {
            return false;
        }
        self.persist_preferences()
    }

    /// Selects an explicit theme and persists it; applied state changes even if later save fails.
    pub fn set_theme_preference(&mut self, theme: ThemePreference) -> bool {
        if self.preferences.theme == theme && self.dark == theme.is_dark() {
            return false;
        }
        self.preferences.theme = theme;
        self.dark = theme.is_dark();
        self.persist_preferences();
        true
    }

    /// Toggles between explicit Light and Dark appearance preferences.
    pub fn toggle_theme_preference(&mut self) -> bool {
        let next = if self.dark {
            ThemePreference::Light
        } else {
            ThemePreference::Dark
        };
        self.set_theme_preference(next)
    }

    /// Sets a validated text scale percentage within the supported range.
    pub fn set_text_scale_percent(&mut self, percent: u16) -> bool {
        if !(MIN_TEXT_SCALE_PERCENT..=MAX_TEXT_SCALE_PERCENT).contains(&percent) {
            return false;
        }
        if self.preferences.text_scale_percent == percent {
            return false;
        }
        self.preferences.text_scale_percent = percent;
        self.persist_preferences();
        true
    }

    /// Resets theme and text scale to defaults and persists them, keeping server selection.
    pub fn reset_appearance_preferences(&mut self) -> bool {
        let defaults = Preferences::default();
        let changed = self.preferences.theme != defaults.theme
            || self.preferences.text_scale_percent != defaults.text_scale_percent
            || self.dark;
        self.preferences.theme = defaults.theme;
        self.preferences.text_scale_percent = defaults.text_scale_percent;
        self.dark = false;
        let notice_cleared = self.preferences_notice.take().is_some();
        let queued = self.persist_preferences_forced();
        changed || notice_cleared || queued
    }

    pub fn apply_preferences_ack(&mut self, ack: PreferencesAck) -> bool {
        self.preferences_store.apply_ack(ack)
    }

    fn apply_preferences_acks(&mut self) -> bool {
        let acks = self.preferences_store.take_acks();
        let mut changed = false;
        for ack in acks {
            if self.preferences_store.apply_ack(ack) {
                changed = true;
            }
        }
        changed
    }

    /// Clear explanation for why the active server cannot be switched right now.
    pub fn server_switch_blocked_reason(&self) -> Option<&'static str> {
        if self.comparison.run_active()
            || self.comparison.operation_pending()
            || self.comparison.revert_request_id.is_some()
            || !self.pending_comparison_reverts.is_empty()
        {
            return Some("Wait for the comparison to finish before switching servers.");
        }
        if !self.active_streams.is_empty()
            || !self.active_sends.is_empty()
            || !self.active_steers.is_empty()
            || !self.pending_submissions.is_empty()
            || !self.steer_intents.is_empty()
            || !self.pending_interrupts.is_empty()
            || !self.requested_interrupts.is_empty()
            || !self.pending_approval_decisions.is_empty()
            || !self.turn_state.pending_turns().is_empty()
            || self
                .turn_state
                .turns()
                .values()
                .any(|live| live.status == TurnStatus::Running && !live.final_status_applied())
            || !self.running_thread_ids.is_empty()
            || !self.awaiting_approval_thread_ids.is_empty()
        {
            return Some(
                "Wait for live turns, sends and steers to finish before switching servers.",
            );
        }
        if !self.pending_uploads.is_empty()
            || !self.pending_attachment_deletes.is_empty()
            || self
                .staged_attachments
                .values()
                .flatten()
                .any(|entry| entry.status == AttachmentStageStatus::Uploading)
        {
            return Some(
                "Wait for uploads and attachment changes to finish before switching servers.",
            );
        }
        if !self.pending_reverts.is_empty()
            || !self.pending_forks.is_empty()
            || !self.pending_renames.is_empty()
            || !self.pending_deletes.is_empty()
            || !self.pending_project_creates.is_empty()
            || !self.pending_project_updates.is_empty()
            || !self.pending_project_deletes.is_empty()
            || !self.pending_thread_projects.is_empty()
            || !self.pending_memory_modes.is_empty()
            || !self.pending_mcp_updates.is_empty()
            || !self.pending_copilot_start.is_empty()
            || !self.pending_copilot_polls.is_empty()
            || !self.pending_copilot_disconnect.is_empty()
            || !self.pending_profile_updates.is_empty()
            || !self.pending_fact_creates.is_empty()
            || !self.pending_fact_updates.is_empty()
            || !self.pending_fact_deletes.is_empty()
            || !self.pending_episode_deletes.is_empty()
            || !self.pending_memory_feedback.is_empty()
            || !self.pending_attachment_reconciliations.is_empty()
            || !self.pending_exports.is_empty()
        {
            return Some("Wait for pending server writes to finish before switching servers.");
        }
        if !self.pending_requests.is_empty()
            || !self.pending_quota_requests.is_empty()
            || !self.pending_mcp_requests.is_empty()
            || !self.pending_copilot_auth.is_empty()
            || !self.pending_memory_snapshots.is_empty()
            || !self.pending_snapshot_refreshes.is_empty()
            || !self.pending_reconciliations.is_empty()
            || !self.retiring_writes.is_empty()
            || !self.reconcile_blocked_scopes.is_empty()
        {
            return Some("Wait for pending server work to finish before switching servers.");
        }
        None
    }

    /// Validates a server target without mutating runtime, preferences or persistence.
    pub fn validate_server_target(raw: &str) -> Result<String, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Enter a server URL before switching.".to_owned());
        }
        crate::worker::validate_server_origin(trimmed)
            .map_err(|error| format!("Invalid server URL: {error}"))
    }

    /// Validates and switches to a loopback HTTP server origin on idle, reconnecting through the
    /// worker generation barrier and persisting the saved server preference off-thread.
    pub fn switch_server(&mut self, raw_url: &str) -> bool {
        let origin = match Self::validate_server_target(raw_url) {
            Ok(origin) => origin,
            Err(message) => {
                self.server_switch_error = Some(message);
                return false;
            }
        };
        if let Some(reason) = self.server_switch_blocked_reason() {
            self.server_switch_error = Some(reason.to_owned());
            return false;
        }
        self.record_active_draft();
        self.sync_draft_persistence();
        match self.reconnect(&origin) {
            Ok(_) => {
                // Explicit external targets stay external; an idle owned child is retained for
                // the session and still terminated on exit, but no longer receives user data.
                self.managed_active = false;
                self.managed_ready = false;
                self.preferences.server_url = Some(origin.clone());
                self.server_url_input.replace_text(origin);
                self.server_switch_error = None;
                self.persist_preferences_forced();
                true
            }
            Err(error) => {
                self.server_switch_error = Some(format!("Could not switch server: {error}"));
                false
            }
        }
    }

    /// Validates and resets the saved server preference to the managed package when available,
    /// otherwise to the loopback default on idle. A failed packaged-installation discovery fails
    /// closed without touching the active connection, saved settings or worker generation.
    pub fn reset_server_preference(&mut self) -> bool {
        if let Some(reason) = self.server_switch_blocked_reason() {
            self.server_switch_error = Some(reason.to_owned());
            return false;
        }
        let origin = match Self::validate_server_target(DEFAULT_SERVER_URL) {
            Ok(origin) => origin,
            Err(message) => {
                self.server_switch_error = Some(message);
                return false;
            }
        };
        if let ManagedServerInstallation::DiscoveryFailed(error) = &self.managed_installation {
            self.server_switch_error = Some(format!("Could not reset server: {error}"));
            return false;
        }
        self.record_active_draft();
        self.sync_draft_persistence();
        match self.managed_installation.clone() {
            ManagedServerInstallation::Installed(package) => {
                if !self.managed_server.is_configured()
                    && let Err(error) = self.attach_managed_server(package, &origin)
                {
                    self.server_switch_error =
                        Some(format!("Could not start local server: {error}"));
                    return false;
                }
                self.managed_active = true;
                self.managed_ready = false;
                // Keep the old origin as the scope identity for drafts/reconnect, but suspend
                // network dispatch at the worker boundary until the managed server reports verified
                // Ready.
                self.runtime.suspend_network();
                self.preferences.server_url = None;
                self.server_url_input.replace_text(origin);
                self.server_switch_error = None;
                self.connection_status = ConnectionStatus::Connecting;
                self.health_status = LoadState::Loading;
                self.last_error = None;
                self.persist_preferences_forced();
                self.managed_server.request_start();
                true
            }
            ManagedServerInstallation::DiscoveryFailed(_) => unreachable!(
                "discovery failure returns before mutating connection, settings or worker state"
            ),
            ManagedServerInstallation::Unbundled => match self.reconnect(&origin) {
                Ok(_) => {
                    self.managed_active = false;
                    self.managed_ready = false;
                    self.preferences.server_url = None;
                    self.server_url_input.replace_text(origin);
                    self.server_switch_error = None;
                    self.persist_preferences_forced();
                    true
                }
                Err(error) => {
                    self.server_switch_error = Some(format!("Could not reset server: {error}"));
                    false
                }
            },
        }
    }

    /// True while the open settings dialog has a current-generation quota request in flight.
    pub fn quota_request_in_flight(&self) -> bool {
        self.settings.open
            && self
                .pending_quota_requests
                .values()
                .any(|target| target.generation == self.settings.request_generation)
    }

    /// Opens the on-demand provider usage dialog, requesting quota once.
    ///
    /// Other right docks are dismissed without moving focus; chat and approvals stay usable.
    pub fn open_settings(
        &mut self,
        trigger_scope: Option<String>,
        trigger_key: Option<String>,
    ) -> bool {
        let mut changed = false;
        if self.comparison.open {
            let _ = self.dismiss_comparison();
            changed = true;
        }
        if self.mcp_settings.open {
            let _ = self.dismiss_mcp_settings();
            changed = true;
        }
        if self.copilot.open {
            let _ = self.dismiss_copilot();
            changed = true;
        }
        if self.memory_inspector.open {
            let _ = self.dismiss_memory_inspector();
            changed = true;
        }
        let was_open = self.settings.open;
        changed |= !was_open;
        if !was_open {
            self.discard_pending_quota_requests();
            self.settings.quota = None;
            self.settings.status = LoadState::Idle;
            self.settings.quota_stale = false;
            let active_origin = self
                .runtime
                .server_url()
                .unwrap_or(DEFAULT_SERVER_URL)
                .to_owned();
            if self.server_url_input.text != active_origin {
                self.server_url_input.replace_text(active_origin);
            }
            if self.server_switch_error.take().is_some() {
                changed = true;
            }
        }
        self.settings.open = true;
        if self.settings.trigger_scope != trigger_scope {
            self.settings.trigger_scope = trigger_scope;
            changed = true;
        }
        if self.settings.trigger_key != trigger_key {
            self.settings.trigger_key = trigger_key;
            changed = true;
        }
        if !was_open {
            changed |= self.dispatch_quota_request();
        }
        changed
    }

    /// Toggles the provider usage dialog from the top-bar entry point.
    pub fn toggle_settings(&mut self, trigger_scope: String, trigger_key: String) -> bool {
        if self.settings.open {
            let _ = self.dismiss_settings();
            true
        } else {
            self.open_settings(Some(trigger_scope), Some(trigger_key))
        }
    }

    /// Closes the dialog, discards pending quota replies and returns the focus trigger.
    pub fn dismiss_settings(&mut self) -> Option<(String, String)> {
        self.settings.open = false;
        self.settings.request_generation = self.settings.request_generation.wrapping_add(1);
        self.discard_pending_quota_requests();
        self.settings.quota = None;
        self.settings.status = LoadState::Idle;
        self.settings.quota_stale = false;
        self.server_switch_error = None;
        match (
            self.settings.trigger_scope.take(),
            self.settings.trigger_key.take(),
        ) {
            (Some(scope), Some(key)) => Some((scope, key)),
            _ => None,
        }
    }

    /// True while a comparison candidate is opening or streaming.
    pub fn comparison_run_active(&self) -> bool {
        self.comparison.run_active()
    }

    /// True while a comparison candidate is opening or streaming on its thread.
    pub fn comparison_active_for_thread(&self, thread_id: &str) -> bool {
        self.comparison.open
            && self.comparison.thread_id.as_deref() == Some(thread_id)
            && self.comparison.run_active()
    }

    /// Reason a saved answer cannot open the comparison split view, if any.
    pub fn comparison_blocked_reason(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Option<&'static str> {
        if self.selected_thread_id.as_deref() != Some(thread_id) {
            return Some("Select this conversation before comparing its answer");
        }
        if turn_id.is_empty() {
            return Some("Only a completed saved answer can be compared");
        }
        if self.comparison_run_active() {
            return Some("Wait for the current comparison candidate to finish");
        }
        if self.comparison_operation_pending() {
            return Some("Wait for the comparison result to finish reconciling");
        }
        if self.branch_switch_blocked_reason(thread_id).is_some()
            || self.thread_is_busy(thread_id)
            || self.is_thread_streaming(thread_id)
            || self.comparison_active_for_thread(thread_id)
        {
            return Some("Wait for the active turn or pending change to finish before comparing");
        }
        None
    }

    /// True while the open comparison is reconciling its result or restoring/adopting a branch.
    pub fn comparison_operation_pending(&self) -> bool {
        self.comparison.operation_pending()
    }

    /// True while this thread owns the comparison's pending result reconciliation or branch write.
    pub fn comparison_pending_for_thread(&self, thread_id: &str) -> bool {
        self.comparison.open
            && self.comparison.thread_id.as_deref() == Some(thread_id)
            && (self.comparison.operation_pending()
                || self
                    .pending_comparison_reverts
                    .values()
                    .any(|target| target.thread_id == thread_id))
    }

    /// True while no comparison restore/adopt revert request is in flight.
    fn comparison_revert_pending(&self) -> bool {
        self.comparison.revert_request_id.is_some() || !self.pending_comparison_reverts.is_empty()
    }

    fn comparison_candidate_saved(&self) -> Option<&TurnRecord> {
        let thread_id = self.comparison.thread_id.as_deref()?;
        let candidate_id = self.comparison.candidate_turn_id.as_deref()?;
        self.selected_snapshot.as_ref().and_then(|snapshot| {
            (snapshot.thread.id == thread_id)
                .then(|| snapshot.turns.iter().find(|turn| turn.id == candidate_id))
                .flatten()
        })
    }

    fn comparison_active_leaf(&self) -> Option<&str> {
        let thread_id = self.comparison.thread_id.as_deref()?;
        self.selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
            .and_then(|snapshot| snapshot.thread.active_leaf_turn_id.as_deref())
    }

    /// Saved candidate turn from the selected snapshot, when available.
    pub fn comparison_saved_candidate(&self) -> Option<&TurnRecord> {
        self.comparison_candidate_saved()
    }

    /// Reason "Adopt candidate" is disabled, or `None` when a completed candidate can be adopted.
    pub fn comparison_adopt_blocked_reason(&self) -> Option<String> {
        if !self.comparison.open {
            return Some("Comparison is not open".to_owned());
        }
        if self.comparison_operation_pending() || self.comparison_revert_pending() {
            return Some("Wait for the comparison result to finish reconciling".to_owned());
        }
        if self.comparison.phase != ComparisonPhase::Completed {
            return Some(
                "Only a completed candidate can be adopted; the original branch remains available."
                    .to_owned(),
            );
        }
        if self.comparison.outcome == ComparisonOutcome::RestoreFailed {
            return Some(
                "Retry restoring the original branch before adopting the candidate".to_owned(),
            );
        }
        let Some(candidate_id) = self.comparison.candidate_turn_id.as_deref() else {
            return Some("No candidate result is available to adopt".to_owned());
        };
        let Some(candidate) = self.comparison_candidate_saved() else {
            return Some("Candidate result is not available in the saved snapshot".to_owned());
        };
        if candidate.status != TurnStatus::Completed {
            return Some(format!(
                "Only a completed candidate can be adopted; this candidate ended {}.",
                match candidate.status {
                    TurnStatus::Completed => "completed",
                    TurnStatus::Running => "running",
                    TurnStatus::Interrupted => "Interrupted",
                    TurnStatus::Failed => "Failed",
                }
            ));
        }
        if self.comparison_active_leaf() == Some(candidate_id) {
            return Some("Candidate branch is already active".to_owned());
        }
        None
    }

    /// Reason "Keep original" is disabled, or `None` when it would act.
    pub fn comparison_keep_blocked_reason(&self) -> Option<String> {
        if !self.comparison.open {
            return Some("Comparison is not open".to_owned());
        }
        if self.comparison_operation_pending() || self.comparison_revert_pending() {
            return Some("Wait for the comparison result to finish reconciling".to_owned());
        }
        if !matches!(
            self.comparison.phase,
            ComparisonPhase::Completed | ComparisonPhase::Failed
        ) {
            return Some("Wait for the comparison candidate to finish".to_owned());
        }
        let Some(prior) = self.comparison.prior_active_leaf.as_deref() else {
            return Some("The original branch is not available".to_owned());
        };
        if self.comparison_active_leaf() == Some(prior)
            && self.comparison.outcome == ComparisonOutcome::Restored
            && self.comparison.error.is_none()
        {
            return Some("Original branch is already active".to_owned());
        }
        None
    }

    /// Reason the comparison Run control is disabled, or `None` when a candidate may start.
    pub fn comparison_run_blocked_reason(&self) -> Option<String> {
        let compare = &self.comparison;
        if !compare.open {
            return Some("Comparison is not open".to_owned());
        }
        let Some(thread_id) = compare.thread_id.as_deref() else {
            return Some("No conversation is selected for comparison".to_owned());
        };
        let Some(original) = compare.original_turn.as_ref() else {
            return Some("The original answer is no longer available".to_owned());
        };
        if !original.attachments.is_empty() {
            return Some(
                "Attachments linked to the original prompt cannot be reused by a comparison candidate"
                    .to_owned(),
            );
        }
        if compare
            .model_id
            .as_deref()
            .is_none_or(|model| model.trim().is_empty())
        {
            return Some("Select a candidate model first".to_owned());
        }
        if compare.run_active() {
            return Some("Wait for the current comparison candidate to finish".to_owned());
        }
        if compare.phase == ComparisonPhase::Completed {
            return Some("Close the comparison before running another candidate".to_owned());
        }
        if compare.phase == ComparisonPhase::Failed {
            return Some("Close and reopen the comparison to try another candidate".to_owned());
        }
        if compare.operation_pending() {
            return Some("Wait for the comparison result to finish reconciling".to_owned());
        }
        if self.selected_thread_id.as_deref() != Some(thread_id) {
            return Some("Select the original conversation before running a comparison".to_owned());
        }
        if self.branch_switch_blocked_reason(thread_id).is_some()
            || self.thread_is_busy(thread_id)
            || self.comparison_active_for_thread(thread_id)
            || self.is_thread_streaming(thread_id)
        {
            return Some(
                "Wait for the active turn or pending change to finish before running a comparison"
                    .to_owned(),
            );
        }
        None
    }

    /// Opens the comparison split view for one completed saved answer without sending anything.
    pub fn open_comparison(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        trigger_scope: Option<String>,
        trigger_key: Option<String>,
    ) -> bool {
        if self.comparison_blocked_reason(thread_id, turn_id).is_some() {
            return false;
        }
        let Some(snapshot) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
        else {
            return false;
        };
        let Some(original) = snapshot
            .turns
            .iter()
            .find(|turn| turn.id == turn_id && turn.status == TurnStatus::Completed)
            .cloned()
        else {
            return false;
        };
        let prior_active_leaf = snapshot.thread.active_leaf_turn_id.clone();
        let default_model = self.catalog.as_ref().and_then(|catalog| {
            catalog
                .models
                .iter()
                .find(|profile| profile.id != original.model_id)
                .map(|profile| profile.id.clone())
        });
        if self.mcp_settings.open {
            let _ = self.dismiss_mcp_settings();
        }
        if self.copilot.open {
            let _ = self.dismiss_copilot();
        }
        if self.settings.open {
            let _ = self.dismiss_settings();
        }
        if self.memory_inspector.open {
            let _ = self.dismiss_memory_inspector();
        }
        if self.sources_ui.open {
            let _ = self.dismiss_sources_drawer();
        }
        let session = self.next_order();
        if self.comparison.open {
            let _ = self.dismiss_comparison();
        }
        self.comparison = ComparisonUi {
            open: true,
            thread_id: Some(thread_id.to_owned()),
            original_turn_id: Some(turn_id.to_owned()),
            original_turn: Some(original),
            prior_active_leaf,
            model_id: default_model,
            verify: false,
            phase: ComparisonPhase::Idle,
            outcome: ComparisonOutcome::None,
            session,
            request_id: None,
            revert_request_id: None,
            candidate_turn_id: None,
            candidate_resolved_model_id: None,
            candidate_escalated_from_model_id: None,
            client_message_id: None,
            start_seq: 0,
            error: None,
            trigger_scope,
            trigger_key,
        };
        true
    }

    /// Closes the split view, cancels an active candidate reader/turn and returns the focus trigger.
    ///
    /// Closing during a live stream targets the exact bound candidate turn ID with one interrupt
    /// request (never an untargeted or original-turn interrupt). Pending comparison reverts are
    /// cancelled and their late replies rejected by request identity.
    pub fn dismiss_comparison(&mut self) -> Option<(String, String)> {
        let thread_id = self.comparison.thread_id.clone();
        let candidate_id = self.comparison.candidate_turn_id.clone().or_else(|| {
            self.comparison
                .request_id
                .and_then(|request_id| self.active_streams.get(&request_id))
                .and_then(|binding| binding.turn_id.clone())
        });
        let original_id = self.comparison.original_turn_id.clone();
        // Close during a live candidate stream: interrupt the exact bound candidate turn once.
        if matches!(
            self.comparison.phase,
            ComparisonPhase::Starting | ComparisonPhase::Streaming
        ) && let (Some(thread_id), Some(turn_id)) =
            (thread_id.as_deref(), candidate_id.as_deref())
            && !turn_id.is_empty()
            && Some(turn_id) != original_id.as_deref()
        {
            let request = InterruptTurnRequest {
                turn_id: Some(turn_id.to_owned()),
            };
            if let Ok(request_id) = self.runtime.request_interrupt_turn(thread_id, request) {
                self.pending_interrupts.insert(
                    request_id,
                    InterruptTarget {
                        thread_id: thread_id.to_owned(),
                        turn_id: turn_id.to_owned(),
                    },
                );
                if self
                    .authoritative_running_turns
                    .get(thread_id)
                    .is_some_and(|id| id == turn_id)
                {
                    self.authoritative_running_turns.remove(thread_id);
                }
            }
        }
        let pending_reverts: Vec<RequestId> =
            self.pending_comparison_reverts.keys().copied().collect();
        for request_id in pending_reverts {
            self.pending_comparison_reverts.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        if let Some(request_id) = self.comparison.request_id.take() {
            let _ = self.active_streams.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
            if let Some(thread_id) = self.comparison.thread_id.clone() {
                let candidate_id = self.comparison.candidate_turn_id.clone();
                let removed_live = candidate_id.as_deref().is_some_and(|id| {
                    self.turn_state
                        .turn(&thread_id)
                        .is_some_and(|live| live.turn_id == id)
                        && self.turn_state.remove_turn(&thread_id)
                });
                let canceled_pending = if removed_live {
                    false
                } else {
                    self.turn_state.cancel_pending(&thread_id)
                };
                if removed_live || canceled_pending {
                    self.sync_turn_thread_flags();
                }
            }
        } else if let Some(thread_id) = self.comparison.thread_id.clone()
            && let Some(candidate_id) = self.comparison.candidate_turn_id.as_deref()
        {
            let removed_live = self
                .turn_state
                .turn(&thread_id)
                .is_some_and(|live| live.turn_id == candidate_id)
                && self.turn_state.remove_turn(&thread_id);
            let canceled_pending = if removed_live {
                false
            } else {
                self.turn_state.cancel_pending(&thread_id)
            };
            if removed_live || canceled_pending {
                self.sync_turn_thread_flags();
            }
        }
        let trigger = match (
            self.comparison.trigger_scope.take(),
            self.comparison.trigger_key.take(),
        ) {
            (Some(scope), Some(key)) => Some((scope, key)),
            _ => None,
        };
        self.comparison = ComparisonUi::default();
        trigger
    }

    /// Selects the candidate model without sending anything.
    pub fn select_comparison_model(&mut self, model_id: &str) -> bool {
        if !self.comparison.open
            || self.comparison.run_active()
            || self.comparison.operation_pending()
        {
            return false;
        }
        let model_id = model_id.trim();
        if model_id.is_empty() {
            return false;
        }
        let Some(original) = self.comparison.original_turn.as_ref() else {
            return false;
        };
        if model_id == original.model_id {
            return false;
        }
        if let Some(catalog) = self.catalog.as_ref()
            && !catalog.models.iter().any(|profile| profile.id == model_id)
        {
            return false;
        }
        if self.comparison.model_id.as_deref() == Some(model_id) {
            return false;
        }
        self.comparison.model_id = Some(model_id.to_owned());
        self.comparison.error = None;
        true
    }

    /// Toggles selective verification for the comparison candidate.
    pub fn toggle_comparison_verify(&mut self) -> bool {
        if !self.comparison.open
            || self.comparison.run_active()
            || self.comparison.operation_pending()
        {
            return false;
        }
        self.comparison.verify = !self.comparison.verify;
        true
    }

    fn comparison_start_error_message(error: &BackendError) -> String {
        if error.is_http_status(409) {
            "Could not start the comparison candidate: the server reported a conflict (HTTP 409). Wait for the active turn to finish, then try again.".to_owned()
        } else {
            format!(
                "Could not start the comparison candidate: {}",
                error.message
            )
        }
    }

    /// Dispatches exactly one candidate POST from the original parent and prompt with read-only
    /// memory enabled. Busy, attachment, missing-model and finished states return false.
    pub fn start_comparison_candidate(&mut self) -> bool {
        if self.comparison_run_blocked_reason().is_some() {
            return false;
        }
        let Some(original) = self.comparison.original_turn.clone() else {
            return false;
        };
        let Some(thread_id) = self.comparison.thread_id.clone() else {
            return false;
        };
        let Some(model_id) = self.comparison.model_id.clone() else {
            return false;
        };
        let parent_turn_id = match original.parent_turn_id.as_deref() {
            Some(parent) => ParentTurnId::turn(parent),
            None => ParentTurnId::Root,
        };
        let client_message_id = new_client_message_id();
        let request = StartTurnRequest {
            input: original.user_text.clone(),
            parent_turn_id,
            client_message_id: Some(client_message_id.clone()),
            model_id: Some(model_selection_from_wire(&model_id)),
            read_only_memory: Some(true),
            flags: self
                .comparison
                .verify
                .then(PartialExperimentFlags::selective_verify_only),
            attachment_ids: None,
        };
        let start_seq = self
            .runtime
            .stream_sequence(&thread_id)
            .map_or(1, |seq| seq.saturating_add(1));
        match self
            .runtime
            .request_open_turn(&thread_id, start_seq, request)
        {
            Ok(request_id) => {
                self.comparison.request_id = Some(request_id);
                self.comparison.phase = ComparisonPhase::Starting;
                self.comparison.outcome = ComparisonOutcome::None;
                self.comparison.revert_request_id = None;
                self.comparison.client_message_id = Some(client_message_id);
                self.comparison.start_seq = start_seq;
                self.comparison.candidate_turn_id = None;
                self.comparison.candidate_resolved_model_id = None;
                self.comparison.candidate_escalated_from_model_id = None;
                self.comparison.error = None;
                true
            }
            Err(error) => {
                let error = BackendError::from(error);
                self.comparison.phase = ComparisonPhase::Idle;
                self.comparison.outcome = ComparisonOutcome::None;
                self.comparison.request_id = None;
                self.comparison.error = Some(Self::comparison_start_error_message(&error));
                true
            }
        }
    }

    /// Explicit "Keep original" action: ensures the prior active leaf is active, no-op when already
    /// restored. Retries a failed restore or reverts an adopted/failed-adopt result without losing
    /// the captured original or candidate branches.
    pub fn keep_comparison_original(&mut self) -> bool {
        let comparison = &self.comparison;
        if !comparison.open
            || !matches!(
                comparison.phase,
                ComparisonPhase::Completed | ComparisonPhase::Failed
            )
            || self.comparison_operation_pending()
            || self.comparison_revert_pending()
            || comparison.outcome == ComparisonOutcome::AwaitingSnapshot
        {
            return false;
        }
        let Some(thread_id) = comparison.thread_id.clone() else {
            return false;
        };
        if self.selected_thread_id.as_deref() != Some(thread_id.as_str()) {
            return false;
        }
        let Some(prior) = comparison
            .prior_active_leaf
            .clone()
            .filter(|id| !id.is_empty())
        else {
            return false;
        };
        let active = self.comparison_active_leaf().map(str::to_owned);
        if active.as_deref() == Some(prior.as_str()) {
            if self.comparison.outcome == ComparisonOutcome::Restored
                && self.comparison.error.is_none()
            {
                return false;
            }
            if matches!(
                self.comparison.outcome,
                ComparisonOutcome::RestoreFailed
                    | ComparisonOutcome::AdoptFailed
                    | ComparisonOutcome::Adopted
                    | ComparisonOutcome::Restoring
            ) {
                self.comparison.outcome = ComparisonOutcome::Restored;
                self.comparison.error = None;
                return true;
            }
            return false;
        }
        let Some(snapshot) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
        else {
            return false;
        };
        if !snapshot.turns.iter().any(|turn| turn.id == prior) {
            self.comparison.error = Some(
                "Could not restore the original branch: the prior active leaf is no longer in the saved snapshot."
                    .to_owned(),
            );
            self.comparison.outcome = ComparisonOutcome::RestoreFailed;
            return true;
        }
        self.dispatch_comparison_revert(ComparisonRevertKind::RestoreOriginal, prior)
    }

    /// Explicit "Adopt candidate" action for a completed candidate turn. The original branch stays
    /// preserved in the returned snapshot; failed/interrupted candidates can never be adopted.
    pub fn adopt_comparison_candidate(&mut self) -> bool {
        if !self.comparison.open
            || self.comparison.phase != ComparisonPhase::Completed
            || self.comparison_operation_pending()
            || self.comparison_revert_pending()
            || self.comparison.outcome == ComparisonOutcome::RestoreFailed
            || self.comparison.outcome == ComparisonOutcome::AwaitingSnapshot
        {
            return false;
        }
        let Some(thread_id) = self.comparison.thread_id.clone() else {
            return false;
        };
        if self.selected_thread_id.as_deref() != Some(thread_id.as_str()) {
            return false;
        }
        let Some(candidate_id) = self.comparison.candidate_turn_id.clone() else {
            return false;
        };
        if candidate_id.is_empty() {
            return false;
        }
        let Some(candidate) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
            .and_then(|snapshot| snapshot.turns.iter().find(|turn| turn.id == candidate_id))
        else {
            return false;
        };
        if candidate.status != TurnStatus::Completed {
            return false;
        }
        let active = self.comparison_active_leaf().map(str::to_owned);
        if active.as_deref() == Some(candidate_id.as_str()) {
            if self.comparison.outcome == ComparisonOutcome::Adopted
                && self.comparison.error.is_none()
            {
                return false;
            }
            if self.comparison.outcome == ComparisonOutcome::AdoptFailed {
                self.comparison.outcome = ComparisonOutcome::Adopted;
                self.comparison.error = None;
                return true;
            }
            return false;
        }
        self.dispatch_comparison_revert(ComparisonRevertKind::AdoptCandidate, candidate_id)
    }

    /// Explicit retry for a failed automatic or explicit restore of the original active leaf.
    pub fn retry_comparison_restore(&mut self) -> bool {
        if !self.comparison.open
            || self.comparison.outcome != ComparisonOutcome::RestoreFailed
            || self.comparison_operation_pending()
            || self.comparison_revert_pending()
        {
            return false;
        }
        let Some(thread_id) = self.comparison.thread_id.clone() else {
            return false;
        };
        if self.selected_thread_id.as_deref() != Some(thread_id.as_str()) {
            return false;
        }
        let Some(prior) = self
            .comparison
            .prior_active_leaf
            .clone()
            .filter(|id| !id.is_empty())
        else {
            return false;
        };
        self.dispatch_comparison_revert(ComparisonRevertKind::RestoreOriginal, prior)
    }

    fn dispatch_comparison_revert(
        &mut self,
        kind: ComparisonRevertKind,
        to_turn_id: String,
    ) -> bool {
        if !self.comparison.open || self.comparison_revert_pending() {
            return false;
        }
        let Some(thread_id) = self.comparison.thread_id.clone() else {
            return false;
        };
        if self.selected_thread_id.as_deref() != Some(thread_id.as_str()) || to_turn_id.is_empty() {
            return false;
        }
        let session = self.comparison.session;
        let order = self.next_order();
        let request = RevertThreadRequest {
            to_turn_id: Some(to_turn_id.clone()),
        };
        match self.runtime.request_revert_thread(&thread_id, request) {
            Ok(request_id) => {
                self.pending_comparison_reverts.insert(
                    request_id,
                    ComparisonRevertTarget {
                        thread_id,
                        to_turn_id,
                        kind,
                        order,
                        session,
                    },
                );
                self.comparison.revert_request_id = Some(request_id);
                self.comparison.outcome = match kind {
                    ComparisonRevertKind::RestoreOriginal => ComparisonOutcome::Restoring,
                    ComparisonRevertKind::AdoptCandidate => ComparisonOutcome::Adopting,
                };
                self.comparison.error = None;
                true
            }
            Err(error) => {
                let message = BackendError::from(error).message;
                match kind {
                    ComparisonRevertKind::RestoreOriginal => {
                        self.comparison.outcome = ComparisonOutcome::RestoreFailed;
                        self.comparison.error = Some(format!(
                            "Could not restore the original branch: {message}. The original and candidate branches are preserved; retry restore."
                        ));
                    }
                    ComparisonRevertKind::AdoptCandidate => {
                        self.comparison.outcome = ComparisonOutcome::AdoptFailed;
                        self.comparison.error = Some(format!(
                            "Could not adopt the candidate branch: {message}. The original branch remains available."
                        ));
                    }
                }
                true
            }
        }
    }

    /// Reconciles the open comparison after a saved snapshot is installed: waits for the candidate
    /// turn, restores the prior active leaf via revert when the server moved it to the candidate,
    /// and never reverts a newer unrelated selection or deletes either branch.
    fn reconcile_comparison_snapshot(&mut self, thread_id: &str) -> bool {
        if !self.comparison.open
            || self.comparison.thread_id.as_deref() != Some(thread_id)
            || self.selected_thread_id.as_deref() != Some(thread_id)
            || self.comparison_revert_pending()
            || self.comparison.revert_request_id.is_some()
        {
            return false;
        }
        if !matches!(
            self.comparison.phase,
            ComparisonPhase::Completed | ComparisonPhase::Failed
        ) || !matches!(
            self.comparison.outcome,
            ComparisonOutcome::None | ComparisonOutcome::AwaitingSnapshot
        ) {
            return false;
        }
        let Some(candidate_id) = self.comparison.candidate_turn_id.clone() else {
            return false;
        };
        let Some(snapshot) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
        else {
            return false;
        };
        let Some(candidate) = snapshot.turns.iter().find(|turn| turn.id == candidate_id) else {
            if self.comparison.outcome != ComparisonOutcome::AwaitingSnapshot {
                self.comparison.outcome = ComparisonOutcome::AwaitingSnapshot;
                return true;
            }
            return false;
        };
        let mut changed = false;
        if self.comparison.phase == ComparisonPhase::Failed
            && candidate.status == TurnStatus::Completed
        {
            self.comparison.phase = ComparisonPhase::Completed;
            self.comparison.error = None;
            changed = true;
        }
        if self.comparison.phase == ComparisonPhase::Completed
            && candidate.status != TurnStatus::Completed
        {
            self.comparison.phase = ComparisonPhase::Failed;
            self.comparison.error = Some(format!(
                "The comparison candidate ended {}. Only a completed candidate can be adopted; the original branch remains restorable.",
                match candidate.status {
                    TurnStatus::Completed => "without a completed result",
                    TurnStatus::Running => "still running",
                    TurnStatus::Interrupted => "Interrupted",
                    TurnStatus::Failed => "Failed",
                }
            ));
            changed = true;
        }
        if candidate.status == TurnStatus::Running {
            // Never auto-revert a candidate the server still reports as running; `revert` interrupts
            // active work. Leave the choice explicit and keep the comparison actionable instead of
            // wedging it in AwaitingSnapshot.
            let message = "Could not restore the original branch automatically: the candidate turn is still running on the server. Wait for it to finish, then refresh, retry restore or keep the original branch.";
            if self.comparison.outcome != ComparisonOutcome::RestoreFailed {
                self.comparison.outcome = ComparisonOutcome::RestoreFailed;
                changed = true;
            }
            if self.comparison.error.as_deref() != Some(message) {
                self.comparison.error = Some(message.to_owned());
                changed = true;
            }
            return changed;
        }
        let prior = self.comparison.prior_active_leaf.clone();
        let active = snapshot.thread.active_leaf_turn_id.clone();
        let restore_needed = match (prior.as_deref(), active.as_deref()) {
            (Some(prior), Some(active)) => prior != active && active == candidate_id,
            _ => false,
        };
        if restore_needed {
            let prior = prior.expect("prior active leaf checked above");
            return self.dispatch_comparison_revert(ComparisonRevertKind::RestoreOriginal, prior)
                || changed;
        }
        let settled = ComparisonOutcome::Restored;
        if self.comparison.outcome != settled {
            self.comparison.outcome = settled;
            changed = true;
        }
        changed
    }

    fn apply_comparison_revert_reply(
        &mut self,
        request_id: RequestId,
        target: ComparisonRevertTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.comparison.open
            || self.comparison.thread_id.as_deref() != Some(target.thread_id.as_str())
            || self.comparison.session != target.session
            || self.comparison.revert_request_id != Some(request_id)
            || self.selected_thread_id.as_deref() != Some(target.thread_id.as_str())
        {
            if self.comparison.revert_request_id == Some(request_id) {
                self.comparison.revert_request_id = None;
            }
            return false;
        }
        self.comparison.revert_request_id = None;
        let kind = target.kind;
        let operation_label = match kind {
            ComparisonRevertKind::RestoreOriginal => "restore the original branch",
            ComparisonRevertKind::AdoptCandidate => "adopt the candidate branch",
        };
        let failure_outcome = match kind {
            ComparisonRevertKind::RestoreOriginal => ComparisonOutcome::RestoreFailed,
            ComparisonRevertKind::AdoptCandidate => ComparisonOutcome::AdoptFailed,
        };
        match result {
            Ok(BackendReply::ThreadReverted(snapshot))
                if snapshot.thread.id == target.thread_id =>
            {
                if self.snapshot_order_is_stale(&target.thread_id, target.order) {
                    match kind {
                        ComparisonRevertKind::RestoreOriginal => {
                            if self.comparison_active_leaf() == Some(target.to_turn_id.as_str()) {
                                self.comparison.outcome = ComparisonOutcome::Restored;
                                self.comparison.error = None;
                            } else {
                                self.comparison.outcome = ComparisonOutcome::AwaitingSnapshot;
                                let _ = self.reconcile_comparison_snapshot(&target.thread_id);
                            }
                        }
                        ComparisonRevertKind::AdoptCandidate => {
                            if self.comparison_active_leaf() == Some(target.to_turn_id.as_str()) {
                                self.comparison.outcome = ComparisonOutcome::Adopted;
                                self.comparison.error = None;
                            } else {
                                self.comparison.outcome = ComparisonOutcome::AdoptFailed;
                                self.comparison.error = Some(
                                    "Could not confirm the candidate branch after a newer snapshot arrived. Retry adopt or keep the original branch."
                                        .to_owned(),
                                );
                            }
                        }
                    }
                    return true;
                }
                match kind {
                    ComparisonRevertKind::RestoreOriginal => {
                        self.comparison.outcome = ComparisonOutcome::Restored;
                        self.comparison.error = None;
                    }
                    ComparisonRevertKind::AdoptCandidate => {
                        self.comparison.outcome = ComparisonOutcome::Adopted;
                        self.comparison.error = None;
                    }
                }
                let _ = self.install_snapshot(snapshot, target.order, false);
                true
            }
            Ok(BackendReply::ThreadReverted(_)) | Ok(_) => {
                self.comparison.outcome = failure_outcome;
                self.comparison.error = Some(format!(
                    "Could not {operation_label}: unexpected server response. Both branches were preserved."
                ));
                true
            }
            Err(error) => {
                self.comparison.outcome = failure_outcome;
                self.comparison.error = Some(match kind {
                    ComparisonRevertKind::RestoreOriginal => format!(
                        "Could not restore the original branch: {}. The original and candidate branches are preserved; retry restore.",
                        error.message
                    ),
                    ComparisonRevertKind::AdoptCandidate => format!(
                        "Could not adopt the candidate branch: {}. The original branch remains available.",
                        error.message
                    ),
                });
                true
            }
        }
    }

    fn apply_comparison_open_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.comparison.open || self.comparison.request_id != Some(request_id) {
            return false;
        }
        if self.comparison.phase != ComparisonPhase::Starting {
            return false;
        }
        match result {
            Ok(BackendReply::TurnAccepted { thread_id }) => {
                let Some(expected_thread) = self.comparison.thread_id.clone() else {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    self.comparison.request_id = None;
                    self.comparison.phase = ComparisonPhase::Idle;
                    return true;
                };
                if thread_id != expected_thread {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    self.comparison.request_id = None;
                    self.comparison.phase = ComparisonPhase::Idle;
                    self.comparison.error = Some(
                        "Could not start the comparison candidate: the server accepted a turn on a different conversation."
                            .to_owned(),
                    );
                    return true;
                }
                let Some(original) = self.comparison.original_turn.clone() else {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    self.comparison.request_id = None;
                    self.comparison.phase = ComparisonPhase::Idle;
                    return true;
                };
                let model_id = self.comparison.model_id.clone().unwrap_or_default();
                let client_message_id = self
                    .comparison
                    .client_message_id
                    .clone()
                    .unwrap_or_default();
                // Keep this request active: its dedicated reader carries every stream packet.
                self.runtime.record_applied();
                self.comparison.phase = ComparisonPhase::Streaming;
                self.comparison.error = None;
                self.active_streams.insert(
                    request_id,
                    StreamBinding {
                        client_message_id,
                        thread_id: thread_id.clone(),
                        draft_key: self.thread_scope_key(&thread_id),
                        submit_id: 0,
                        prompt: original.user_text.clone(),
                        model_id: model_id.clone(),
                        attachment_records: Vec::new(),
                        turn_id: None,
                        comparison: true,
                    },
                );
                self.turn_state.set_clock(self.runtime.clock());
                self.note_stream_acceptance(&thread_id);
                let _ = self.turn_state.accept_turn_with_attachments(
                    &thread_id,
                    original.user_text.clone(),
                    model_id,
                    Vec::new(),
                );
                self.sync_turn_thread_flags();
                true
            }
            Ok(_) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.comparison.request_id = None;
                self.comparison.phase = ComparisonPhase::Idle;
                self.comparison.error = Some(
                    "Could not start the comparison candidate: unexpected server response."
                        .to_owned(),
                );
                true
            }
            Err(error) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.comparison.request_id = None;
                self.comparison.phase = ComparisonPhase::Idle;
                self.comparison.error = Some(Self::comparison_start_error_message(&error));
                self.sync_turn_thread_flags();
                true
            }
        }
    }

    fn apply_comparison_stream_closed(
        &mut self,
        binding: StreamBinding,
        error: Option<BackendError>,
    ) -> bool {
        let thread_id = binding.thread_id.clone();
        let live_status = binding.turn_id.as_deref().and_then(|turn_id| {
            self.turn_state
                .turn(&thread_id)
                .filter(|live| live.turn_id == turn_id)
                .and_then(|live| live.terminal_status())
        });
        let saved_status = self
            .comparison
            .candidate_turn_id
            .as_deref()
            .or(binding.turn_id.as_deref())
            .and_then(|turn_id| {
                self.selected_snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.thread.id == thread_id)
                    .and_then(|snapshot| {
                        snapshot
                            .turns
                            .iter()
                            .find(|turn| turn.id == turn_id && turn.status != TurnStatus::Running)
                            .map(|turn| turn.status)
                    })
            });
        let known_status = live_status.or(saved_status);
        if self.comparison.open && self.comparison.thread_id.as_deref() == Some(thread_id.as_str())
        {
            if self.comparison.candidate_turn_id.is_none() {
                self.comparison.candidate_turn_id = binding.turn_id.clone();
            }
            self.comparison.request_id = None;
            if let Some(live) = self.turn_state.turn(&thread_id) {
                if let Some(model) = live.resolved_model_id.clone() {
                    self.comparison.candidate_resolved_model_id = Some(model);
                }
                if live.escalated_from_model_id.is_some() {
                    self.comparison.candidate_escalated_from_model_id =
                        live.escalated_from_model_id.clone();
                }
            }
            if known_status == Some(TurnStatus::Completed) {
                self.comparison.phase = ComparisonPhase::Completed;
                self.comparison.error = None;
                self.comparison.outcome = if self.comparison.candidate_turn_id.is_some() {
                    ComparisonOutcome::AwaitingSnapshot
                } else {
                    ComparisonOutcome::None
                };
                self.comparison.revert_request_id = None;
                self.sync_turn_thread_flags();
                if self.comparison.candidate_turn_id.is_some() {
                    let _ = self.reconcile_comparison_snapshot(&thread_id);
                }
            } else if known_status.is_some() {
                self.comparison.phase = ComparisonPhase::Failed;
                self.comparison.error = None;
                self.comparison.outcome = if self.comparison.candidate_turn_id.is_some() {
                    ComparisonOutcome::AwaitingSnapshot
                } else {
                    ComparisonOutcome::None
                };
                self.comparison.revert_request_id = None;
                self.sync_turn_thread_flags();
                if self.comparison.candidate_turn_id.is_some() {
                    let _ = self.reconcile_comparison_snapshot(&thread_id);
                }
            } else {
                let message = error.map(|error| error.message).unwrap_or_else(|| {
                    binding.turn_id.as_deref().map_or_else(
                        || {
                            "event stream ended without a matching `turn/completed` event."
                                .to_owned()
                        },
                        |turn_id| {
                            format!(
                                "event stream ended without a matching `turn/completed` for turn {turn_id}."
                            )
                        },
                    )
                });
                let had_turn = self.turn_state.turn(&thread_id).is_some();
                self.turn_state.fail_stream(&thread_id, &message);
                self.comparison.phase = ComparisonPhase::Failed;
                self.comparison.error = (!had_turn).then_some(message);
                self.comparison.outcome = if self.comparison.candidate_turn_id.is_some() {
                    ComparisonOutcome::AwaitingSnapshot
                } else {
                    ComparisonOutcome::None
                };
                self.comparison.revert_request_id = None;
                self.sync_turn_thread_flags();
                if self.comparison.candidate_turn_id.is_some() {
                    let _ = self.reconcile_comparison_snapshot(&thread_id);
                }
            }
        }
        true
    }

    /// Explicitly refreshes provider usage, guarding duplicate clicks and single in-flight work.
    pub fn refresh_quota(&mut self) -> bool {
        if !self.settings.open || self.quota_request_in_flight() {
            return false;
        }
        self.dispatch_quota_request()
    }

    /// Notes a provider connection change without polling; explicit Refresh loads fresh usage.
    pub fn note_provider_change(&mut self) -> bool {
        if !self.settings.open || self.settings.quota_stale {
            return false;
        }
        self.settings.quota_stale = true;
        true
    }

    fn discard_pending_quota_requests(&mut self) {
        let ids: Vec<RequestId> = self.pending_quota_requests.keys().copied().collect();
        for request_id in ids {
            if self.pending_quota_requests.remove(&request_id).is_some() {
                self.discarded_quota_requests.insert(request_id);
            }
        }
    }

    fn dispatch_quota_request(&mut self) -> bool {
        if !self.settings.open {
            return false;
        }
        let generation = self.settings.request_generation.wrapping_add(1);
        self.settings.request_generation = generation;
        let changed = self.settings.status != LoadState::Loading;
        self.settings.status = LoadState::Loading;
        match self.runtime.request_quota() {
            Ok(request_id) => {
                self.pending_quota_requests
                    .insert(request_id, QuotaRequestTarget { generation });
            }
            Err(error) => {
                self.settings.status = LoadState::Failed(BackendError::from(error));
            }
        }
        changed
    }

    fn apply_quota_reply(
        &mut self,
        target: QuotaRequestTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.settings.open || target.generation != self.settings.request_generation {
            return false;
        }
        match result {
            Ok(BackendReply::Quota(catalog)) => {
                let quota = catalog.quota;
                let changed = self.settings.quota != quota
                    || self.settings.status != LoadState::Ready
                    || self.settings.quota_stale;
                self.settings.quota = quota;
                self.settings.status = LoadState::Ready;
                self.settings.quota_stale = false;
                changed
            }
            Ok(_) => {
                let error = BackendError::new("unexpected server response.");
                let changed = self.settings.status != LoadState::Failed(error.clone());
                self.settings.status = LoadState::Failed(error);
                changed
            }
            Err(error) => {
                let changed = self.settings.status != LoadState::Failed(error.clone());
                self.settings.status = LoadState::Failed(error);
                changed
            }
        }
    }

    /// Stable scope identity for memory queries: explicit global or a project ID.
    pub fn memory_scope_key(&self) -> String {
        match &self.selected_project_id {
            Some(project_id) => format!("project:{project_id}"),
            None => "global".to_owned(),
        }
    }

    /// Snapshot only when it belongs to the currently selected memory scope.
    pub fn memory_snapshot_for_current_scope(&self) -> Option<&MemoryInspectorSnapshot> {
        let scope_key = self.memory_scope_key();
        if self.memory_inspector.loaded_scope_key.as_deref() != Some(scope_key.as_str()) {
            return None;
        }
        self.memory_inspector.snapshot.as_ref()
    }

    /// Load status only when it belongs to the currently selected memory scope.
    pub fn memory_status_for_current_scope(&self) -> LoadState {
        let scope_key = self.memory_scope_key();
        if self.memory_inspector.status_scope_key.as_deref() == Some(scope_key.as_str()) {
            self.memory_inspector.status.clone()
        } else {
            LoadState::Idle
        }
    }

    /// Active (non-superseded, non-expired) saved facts for the current memory scope.
    pub fn active_memory_count_for_current_scope(&self) -> Option<usize> {
        self.memory_snapshot_for_current_scope().map(|snapshot| {
            snapshot
                .facts
                .iter()
                .filter(|fact| fact.valid_to.is_none() && fact.superseded_by_id.is_none())
                .count()
        })
    }

    /// Opens the read-only memory inspector, loading the current scope when it is not ready.
    pub fn open_memory_inspector(
        &mut self,
        trigger_scope: Option<String>,
        trigger_key: Option<String>,
    ) -> bool {
        let mut changed = !self.memory_inspector.open;
        if self.comparison.open {
            let _ = self.dismiss_comparison();
            changed = true;
        }
        if self.mcp_settings.open {
            let _ = self.dismiss_mcp_settings();
            changed = true;
        }
        if self.copilot.open {
            let _ = self.dismiss_copilot();
            changed = true;
        }
        if self.settings.open {
            let _ = self.dismiss_settings();
            changed = true;
        }
        self.memory_inspector.open = true;
        if self.memory_inspector.trigger_scope != trigger_scope {
            self.memory_inspector.trigger_scope = trigger_scope;
            changed = true;
        }
        if self.memory_inspector.trigger_key != trigger_key {
            self.memory_inspector.trigger_key = trigger_key;
            changed = true;
        }
        changed |= self.maybe_load_memory_snapshot(false);
        changed
    }

    /// Toggles the memory inspector from the top-bar control.
    pub fn toggle_memory_inspector(&mut self, trigger_scope: String, trigger_key: String) -> bool {
        if self.memory_inspector.open {
            let was_open = self.memory_inspector.open;
            let _ = self.dismiss_memory_inspector();
            was_open
        } else {
            self.open_memory_inspector(Some(trigger_scope), Some(trigger_key))
        }
    }

    /// Opens the inspector from a turn's applied-memory pill, highlighting the cited record.
    pub fn inspect_memory_citation(
        &mut self,
        memory_id: &str,
        turn_id: &str,
        trigger_scope: String,
        trigger_key: String,
    ) -> bool {
        let mut changed = false;
        if self.memory_inspector.highlighted_memory_id.as_deref() != Some(memory_id) {
            self.memory_inspector.highlighted_memory_id = Some(memory_id.to_owned());
            changed = true;
        }
        if self.memory_inspector.inspected_turn_id.as_deref() != Some(turn_id) {
            self.memory_inspector.inspected_turn_id = Some(turn_id.to_owned());
            changed = true;
        }
        changed |= self.open_memory_inspector(Some(trigger_scope), Some(trigger_key));
        changed
    }

    /// Dismisses the inspector, clearing transient highlight/turn and returning the focus trigger.
    pub fn dismiss_memory_inspector(&mut self) -> Option<(String, String)> {
        self.memory_inspector.open = false;
        self.memory_inspector.highlighted_memory_id = None;
        self.memory_inspector.inspected_turn_id = None;
        match (
            self.memory_inspector.trigger_scope.take(),
            self.memory_inspector.trigger_key.take(),
        ) {
            (Some(scope), Some(key)) => Some((scope, key)),
            _ => None,
        }
    }

    /// Reloads the current scope. `wait_for_extraction` is used only by explicit refreshes.
    pub fn refresh_memory_snapshot(&mut self, wait_for_extraction: bool) -> bool {
        self.dispatch_memory_snapshot(wait_for_extraction)
    }

    fn maybe_load_memory_snapshot(&mut self, wait_for_extraction: bool) -> bool {
        let scope_key = self.memory_scope_key();
        if self.memory_inspector.status_scope_key.as_deref() == Some(scope_key.as_str()) {
            match self.memory_inspector.status {
                LoadState::Loading => return false,
                LoadState::Ready
                    if self.memory_inspector.loaded_scope_key.as_deref()
                        == Some(scope_key.as_str())
                        && self.memory_inspector.snapshot.is_some() =>
                {
                    return false;
                }
                LoadState::Idle | LoadState::Ready | LoadState::Failed(_) => {}
            }
        }
        self.dispatch_memory_snapshot(wait_for_extraction)
    }

    fn dispatch_memory_snapshot(&mut self, wait_for_extraction: bool) -> bool {
        let scope_key = self.memory_scope_key();
        self.memory_inspector.request_generation =
            self.memory_inspector.request_generation.wrapping_add(1);
        let generation = self.memory_inspector.request_generation;
        let mut changed = self.memory_inspector.status != LoadState::Loading
            || self.memory_inspector.status_scope_key.as_deref() != Some(scope_key.as_str());
        self.memory_inspector.status = LoadState::Loading;
        self.memory_inspector.status_scope_key = Some(scope_key.clone());
        let project_id = self.selected_project_id.clone();
        match self
            .runtime
            .request_memory_snapshot(project_id.as_deref(), wait_for_extraction)
        {
            Ok(request_id) => {
                self.pending_memory_snapshots.insert(
                    request_id,
                    MemorySnapshotTarget {
                        scope_key,
                        generation,
                    },
                );
            }
            Err(error) => {
                self.memory_inspector.status = LoadState::Failed(BackendError::from(error));
                changed = true;
            }
        }
        changed
    }

    /// Clears scope-bound data and requests a fresh snapshot when the inspector stays open.
    fn memory_scope_changed(&mut self) -> bool {
        let mut changed = false;
        if self.memory_inspector.snapshot.take().is_some() {
            changed = true;
        }
        if self.memory_inspector.loaded_scope_key.take().is_some() {
            changed = true;
        }
        if self.memory_inspector.status_scope_key.take().is_some() {
            changed = true;
        }
        if self.memory_inspector.status != LoadState::Idle {
            self.memory_inspector.status = LoadState::Idle;
            changed = true;
        }
        if self.memory_inspector.highlighted_memory_id.take().is_some() {
            changed = true;
        }
        if self.memory_inspector.inspected_turn_id.take().is_some() {
            changed = true;
        }
        if self.memory_facts != MemoryFactsUi::default() {
            self.memory_facts = MemoryFactsUi::default();
            changed = true;
        }
        if self.memory_manage != MemoryManageUi::default() {
            self.memory_manage = MemoryManageUi::default();
            changed = true;
        }
        self.memory_inspector.request_generation =
            self.memory_inspector.request_generation.wrapping_add(1);
        if self.memory_inspector.open {
            changed |= self.dispatch_memory_snapshot(false);
        }
        changed
    }

    fn apply_memory_snapshot_reply(
        &mut self,
        target: MemorySnapshotTarget,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let current_scope = self.memory_scope_key();
        if target.scope_key != current_scope
            || target.generation != self.memory_inspector.request_generation
            || self.memory_inspector.status_scope_key.as_deref() != Some(current_scope.as_str())
        {
            return false;
        }
        match result {
            Ok(BackendReply::MemorySnapshot(snapshot)) => {
                let mut changed = self.memory_inspector.status != LoadState::Ready
                    || self.memory_inspector.snapshot.as_ref() != Some(&snapshot)
                    || self.memory_inspector.loaded_scope_key.as_deref()
                        != Some(current_scope.as_str());
                changed |= self.sync_memory_facts_snapshot(&current_scope, &snapshot);
                if let Some(confirming) = self.memory_manage.confirming_delete_episode_id.clone()
                    && !snapshot.episodes.iter().any(|item| item.id == confirming)
                {
                    self.memory_manage.confirming_delete_episode_id = None;
                    changed = true;
                }
                self.memory_inspector.snapshot = Some(snapshot);
                self.memory_inspector.loaded_scope_key = Some(current_scope.clone());
                self.memory_inspector.status = LoadState::Ready;
                self.memory_inspector.status_scope_key = Some(current_scope);
                changed
            }
            Ok(_) => {
                let error = BackendError::new("Could not load memory: unexpected server response.");
                let changed = self.memory_inspector.status != LoadState::Failed(error.clone());
                self.memory_inspector.status = LoadState::Failed(error);
                changed
            }
            Err(error) => {
                let changed = self.memory_inspector.status != LoadState::Failed(error.clone());
                self.memory_inspector.status = LoadState::Failed(error);
                changed
            }
        }
    }

    /// Adopts a freshly loaded snapshot into the scoped profile/fact editor without discarding
    /// dirty form input for the same scope.
    fn sync_memory_facts_snapshot(
        &mut self,
        scope_key: &str,
        snapshot: &MemoryInspectorSnapshot,
    ) -> bool {
        let server_values = ProfileValues::from_profile(&snapshot.profile);
        if self.memory_facts.scope_key.as_deref() != Some(scope_key) {
            self.memory_facts = MemoryFactsUi::ready(scope_key, &snapshot.profile);
            return true;
        }
        let mut changed = false;
        let previous_baseline = self.memory_facts.profile_baseline.clone();
        let draft_values = self.memory_facts.profile.values();
        let draft_is_clean = previous_baseline
            .as_ref()
            .is_none_or(|baseline| draft_values == *baseline);
        if draft_is_clean {
            if draft_values != server_values {
                self.memory_facts.profile = ProfileDraft::from_values(&server_values);
                changed = true;
            }
        } else if let Some(baseline) = previous_baseline.as_ref() {
            // Three-way merge: keep fields the user changed in the draft and adopt server-side
            // changes for fields the draft never touched relative to its previous baseline.
            let mut merged = draft_values.clone();
            if draft_values.custom_instructions == baseline.custom_instructions {
                merged.custom_instructions = server_values.custom_instructions.clone();
            }
            if draft_values.conciseness == baseline.conciseness {
                merged.conciseness = server_values.conciseness;
            }
            if draft_values.code_first == baseline.code_first {
                merged.code_first = server_values.code_first;
            }
            if draft_values.tone == baseline.tone {
                merged.tone = server_values.tone.clone();
            }
            if draft_values.units == baseline.units {
                merged.units = server_values.units;
            }
            if draft_values.expertise_map == baseline.expertise_map {
                merged.expertise_map = server_values.expertise_map.clone();
            }
            if merged != draft_values {
                let draft = &mut self.memory_facts.profile;
                if merged.custom_instructions != draft_values.custom_instructions {
                    draft
                        .custom_instructions
                        .replace_text(merged.custom_instructions);
                }
                if merged.conciseness != draft_values.conciseness {
                    draft.conciseness = merged.conciseness;
                }
                if merged.code_first != draft_values.code_first {
                    draft.code_first = merged.code_first;
                }
                if merged.tone != draft_values.tone {
                    draft.tone.replace_text(merged.tone);
                }
                if merged.units != draft_values.units {
                    draft.units = merged.units;
                }
                if merged.expertise_map != draft_values.expertise_map {
                    draft.expertise_map = merged.expertise_map;
                }
                changed = true;
            }
        }
        if self.memory_facts.profile_baseline.as_ref() != Some(&server_values) {
            self.memory_facts.profile_baseline = Some(server_values);
            changed = true;
        }
        if let Some(editing) = self.memory_facts.editing_fact_id.clone()
            && !snapshot.facts.iter().any(|fact| fact.id == editing)
        {
            self.memory_facts.editing_fact_id = None;
            self.memory_facts.editing_statement.replace_text("");
            changed = true;
        }
        if let Some(confirming) = self.memory_facts.confirming_delete_fact_id.clone()
            && !snapshot.facts.iter().any(|fact| fact.id == confirming)
        {
            self.memory_facts.confirming_delete_fact_id = None;
            changed = true;
        }
        changed
    }

    pub fn profile_update_in_flight(&self) -> bool {
        let scope = self.memory_scope_key();
        self.pending_profile_updates
            .values()
            .any(|target| target.scope_key == scope)
    }

    pub fn fact_create_in_flight(&self) -> bool {
        let scope = self.memory_scope_key();
        self.pending_fact_creates
            .values()
            .any(|target| target.scope_key == scope)
    }

    pub fn fact_update_in_flight_for(&self, fact_id: &str) -> bool {
        self.pending_fact_updates
            .values()
            .any(|target| target.fact_id == fact_id)
    }

    pub fn fact_delete_in_flight_for(&self, fact_id: &str) -> bool {
        self.pending_fact_deletes
            .values()
            .any(|target| target.fact_id == fact_id)
    }

    pub fn fact_mutation_in_flight_for(&self, fact_id: &str) -> bool {
        self.fact_update_in_flight_for(fact_id) || self.fact_delete_in_flight_for(fact_id)
    }

    pub fn profile_error(&self) -> Option<&str> {
        self.memory_facts.profile_error.as_deref()
    }

    pub fn fact_error(&self) -> Option<&str> {
        self.memory_facts.fact_error.as_deref()
    }

    fn set_profile_error(&mut self, message: impl Into<String>) -> bool {
        let message = message.into();
        let changed = self.memory_facts.profile_error.as_deref() != Some(message.as_str());
        if changed {
            self.memory_facts.profile_error = Some(message);
        }
        changed
    }

    fn clear_profile_error(&mut self) -> bool {
        self.memory_facts.profile_error.take().is_some()
    }

    fn set_fact_error(&mut self, message: impl Into<String>) -> bool {
        let message = message.into();
        let changed = self.memory_facts.fact_error.as_deref() != Some(message.as_str());
        if changed {
            self.memory_facts.fact_error = Some(message);
        }
        changed
    }

    fn clear_fact_error(&mut self) -> bool {
        self.memory_facts.fact_error.take().is_some()
    }

    pub fn open_profile_editor(&mut self) -> bool {
        if self.memory_facts.profile_editing {
            return false;
        }
        self.memory_facts.profile_editing = true;
        let _ = self.clear_profile_error();
        true
    }

    pub fn cancel_profile_editor(&mut self) -> bool {
        let mut changed = self.memory_facts.profile_editing;
        self.memory_facts.profile_editing = false;
        if let Some(baseline) = self.memory_facts.profile_baseline.clone() {
            self.memory_facts.profile = ProfileDraft::from_values(&baseline);
            changed = true;
        }
        changed |= self.clear_profile_error();
        changed
    }

    pub fn set_profile_conciseness(&mut self, value: Conciseness) -> bool {
        if self.memory_facts.profile.conciseness == value {
            return false;
        }
        self.memory_facts.profile.conciseness = value;
        true
    }

    pub fn set_profile_units(&mut self, value: UnitSystem) -> bool {
        if self.memory_facts.profile.units == value {
            return false;
        }
        self.memory_facts.profile.units = value;
        true
    }

    pub fn toggle_profile_code_first(&mut self) -> bool {
        self.memory_facts.profile.code_first = !self.memory_facts.profile.code_first;
        true
    }

    pub fn set_profile_new_level(&mut self, value: ExpertiseLevel) -> bool {
        if self.memory_facts.profile.new_level == value {
            return false;
        }
        self.memory_facts.profile.new_level = value;
        true
    }

    pub fn add_profile_expertise(&mut self) -> bool {
        let key = self
            .memory_facts
            .profile
            .new_domain
            .text
            .trim()
            .to_lowercase();
        if key.is_empty() {
            return false;
        }
        let level = self.memory_facts.profile.new_level;
        self.memory_facts.profile.expertise_map.insert(key, level);
        self.memory_facts.profile.new_domain.replace_text("");
        true
    }

    pub fn remove_profile_expertise(&mut self, domain: &str) -> bool {
        self.memory_facts
            .profile
            .expertise_map
            .remove(domain)
            .is_some()
    }

    /// Validates and dispatches a partial profile PUT containing only changed mutable fields.
    pub fn save_profile(&mut self) -> bool {
        if self.profile_update_in_flight() {
            return false;
        }
        let scope_key = self.memory_scope_key();
        let Some(snapshot) = self.memory_snapshot_for_current_scope().cloned() else {
            let _ = self.set_profile_error("Profile is not loaded for this scope.");
            return false;
        };
        let draft_values = self.memory_facts.profile.values();
        if draft_values.custom_instructions.chars().count() > 4_000 {
            let _ = self.set_profile_error("Custom instructions must be 4000 characters or fewer.");
            return false;
        }
        let baseline = self
            .memory_facts
            .profile_baseline
            .clone()
            .unwrap_or_else(|| ProfileValues::from_profile(&snapshot.profile));
        let mut style = PartialStylePreferences::default();
        let mut style_changed = false;
        if draft_values.conciseness != baseline.conciseness {
            style.conciseness = Some(draft_values.conciseness);
            style_changed = true;
        }
        if draft_values.code_first != baseline.code_first {
            style.code_first = Some(draft_values.code_first);
            style_changed = true;
        }
        if draft_values.tone != baseline.tone {
            style.tone = Some(draft_values.tone.clone());
            style_changed = true;
        }
        if draft_values.units != baseline.units {
            style.units = Some(draft_values.units);
            style_changed = true;
        }
        let request = UpdateUserProfileRequest {
            custom_instructions: (draft_values.custom_instructions != baseline.custom_instructions)
                .then(|| draft_values.custom_instructions.clone()),
            expertise_map: (draft_values.expertise_map != baseline.expertise_map)
                .then(|| draft_values.expertise_map.clone()),
            style_preferences: style_changed.then_some(style),
        };
        if request.custom_instructions.is_none()
            && request.expertise_map.is_none()
            && request.style_preferences.is_none()
        {
            let _ = self.clear_profile_error();
            return false;
        }
        match self.runtime.request_update_user_profile(request) {
            Ok(request_id) => {
                self.pending_profile_updates.insert(
                    request_id,
                    ProfileUpdateTarget {
                        scope_key,
                        submitted: draft_values,
                    },
                );
                let _ = self.clear_profile_error();
                true
            }
            Err(error) => {
                let _ = self.set_profile_error(format!(
                    "Could not save profile: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    pub fn open_new_fact(&mut self) -> bool {
        if self.memory_facts.new_fact_open {
            return false;
        }
        self.memory_facts.new_fact_open = true;
        let _ = self.clear_fact_error();
        true
    }

    pub fn cancel_new_fact(&mut self) -> bool {
        let mut changed = self.memory_facts.new_fact_open;
        self.memory_facts.new_fact_open = false;
        self.memory_facts.new_entity.replace_text("");
        self.memory_facts.new_statement.replace_text("");
        self.memory_facts.new_bucket = FactBucket::SavedMemory;
        self.memory_facts.new_pinned = true;
        changed |= self.clear_fact_error();
        changed
    }

    pub fn set_new_fact_bucket(&mut self, bucket: FactBucket) -> bool {
        if self.memory_facts.new_bucket == bucket {
            return false;
        }
        self.memory_facts.new_bucket = bucket;
        true
    }

    pub fn toggle_new_fact_pinned(&mut self) -> bool {
        self.memory_facts.new_pinned = !self.memory_facts.new_pinned;
        true
    }

    /// Validates and dispatches fact creation with the current project context.
    pub fn create_fact(&mut self) -> bool {
        if self.fact_create_in_flight() {
            return false;
        }
        let entity = self.memory_facts.new_entity.text.trim().to_owned();
        let statement = self.memory_facts.new_statement.text.trim().to_owned();
        if entity.is_empty() {
            let _ = self.set_fact_error("Entity must not be empty.");
            return false;
        }
        if entity.chars().count() > 120 {
            let _ = self.set_fact_error("Entity must be 120 characters or fewer.");
            return false;
        }
        if statement.is_empty() {
            let _ = self.set_fact_error("Statement must not be empty.");
            return false;
        }
        if statement.chars().count() > 1_000 {
            let _ = self.set_fact_error("Statement must be 1000 characters or fewer.");
            return false;
        }
        let scope_key = self.memory_scope_key();
        let project_id = match &self.selected_project_id {
            Some(project_id) => NullableField::Value(project_id.clone()),
            None => NullableField::Null,
        };
        let request = CreateTemporalFactRequest {
            bucket: self.memory_facts.new_bucket,
            project_id,
            entity,
            statement,
            confidence: 0.95,
            pinned: self.memory_facts.new_pinned,
        };
        match self.runtime.request_create_temporal_fact(request) {
            Ok(request_id) => {
                self.pending_fact_creates
                    .insert(request_id, FactCreateTarget { scope_key });
                let _ = self.clear_fact_error();
                true
            }
            Err(error) => {
                let _ = self.set_fact_error(format!(
                    "Could not save fact: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    pub fn begin_edit_fact(&mut self, fact_id: &str) -> bool {
        let Some(fact) = self
            .memory_snapshot_for_current_scope()
            .and_then(|snapshot| snapshot.facts.iter().find(|fact| fact.id == fact_id))
            .cloned()
        else {
            let _ = self.set_fact_error("Fact is no longer available.");
            return false;
        };
        self.memory_facts.editing_fact_id = Some(fact.id);
        self.memory_facts
            .editing_statement
            .replace_text(fact.statement);
        self.memory_facts.confirming_delete_fact_id = None;
        let _ = self.clear_fact_error();
        true
    }

    pub fn cancel_edit_fact(&mut self) -> bool {
        let mut changed = self.memory_facts.editing_fact_id.take().is_some();
        if changed {
            self.memory_facts.editing_statement.replace_text("");
        }
        changed |= self.clear_fact_error();
        changed
    }

    /// Validates and dispatches a statement-only fact PATCH for the open editor.
    pub fn save_fact_edit(&mut self, fact_id: &str) -> bool {
        if self.fact_mutation_in_flight_for(fact_id) {
            return false;
        }
        if self
            .memory_snapshot_for_current_scope()
            .is_none_or(|snapshot| !snapshot.facts.iter().any(|fact| fact.id == fact_id))
        {
            let _ = self.set_fact_error("Fact is no longer available.");
            return false;
        }
        let statement = self.memory_facts.editing_statement.text.trim().to_owned();
        if statement.is_empty() {
            let _ = self.set_fact_error("Statement must not be empty.");
            return false;
        }
        if statement.chars().count() > 1_000 {
            let _ = self.set_fact_error("Statement must be 1000 characters or fewer.");
            return false;
        }
        let request = UpdateTemporalFactRequest {
            statement: Some(statement),
            ..UpdateTemporalFactRequest::default()
        };
        self.dispatch_fact_update(fact_id, FactUpdateKind::Statement, request)
    }

    fn dispatch_fact_update(
        &mut self,
        fact_id: &str,
        kind: FactUpdateKind,
        request: UpdateTemporalFactRequest,
    ) -> bool {
        let scope_key = self.memory_scope_key();
        match self.runtime.request_update_temporal_fact(fact_id, request) {
            Ok(request_id) => {
                self.pending_fact_updates.insert(
                    request_id,
                    FactUpdateTarget {
                        scope_key,
                        fact_id: fact_id.to_owned(),
                        kind,
                    },
                );
                let _ = self.clear_fact_error();
                true
            }
            Err(error) => {
                let _ = self.set_fact_error(format!(
                    "Could not update fact: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    pub fn toggle_fact_pinned(&mut self, fact_id: &str) -> bool {
        if self.fact_mutation_in_flight_for(fact_id) {
            return false;
        }
        let Some(fact) = self
            .memory_snapshot_for_current_scope()
            .and_then(|snapshot| snapshot.facts.iter().find(|fact| fact.id == fact_id))
            .cloned()
        else {
            let _ = self.set_fact_error("Fact is no longer available.");
            return false;
        };
        let request = UpdateTemporalFactRequest {
            pinned: Some(!fact.pinned),
            ..UpdateTemporalFactRequest::default()
        };
        self.dispatch_fact_update(fact_id, FactUpdateKind::Pinned, request)
    }

    pub fn archive_fact(&mut self, fact_id: &str) -> bool {
        if self.fact_mutation_in_flight_for(fact_id) {
            return false;
        }
        let Some(fact) = self
            .memory_snapshot_for_current_scope()
            .and_then(|snapshot| snapshot.facts.iter().find(|fact| fact.id == fact_id))
            .cloned()
        else {
            let _ = self.set_fact_error("Fact is no longer available.");
            return false;
        };
        if fact.valid_to.is_some() || fact.superseded_by_id.is_some() {
            return false;
        }
        let request = UpdateTemporalFactRequest {
            archived: Some(true),
            ..UpdateTemporalFactRequest::default()
        };
        self.dispatch_fact_update(fact_id, FactUpdateKind::Archived, request)
    }

    pub fn begin_delete_fact(&mut self, fact_id: &str) -> bool {
        if self
            .memory_snapshot_for_current_scope()
            .is_none_or(|snapshot| !snapshot.facts.iter().any(|fact| fact.id == fact_id))
        {
            let _ = self.set_fact_error("Fact is no longer available.");
            return false;
        }
        self.memory_facts.confirming_delete_fact_id = Some(fact_id.to_owned());
        let _ = self.clear_fact_error();
        true
    }

    pub fn cancel_delete_fact(&mut self) -> bool {
        let changed = self.memory_facts.confirming_delete_fact_id.take().is_some();
        changed | self.clear_fact_error()
    }

    /// Dispatches a confirmed fact DELETE only after its confirmation panel is open.
    pub fn confirm_delete_fact(&mut self, fact_id: &str) -> bool {
        if self.memory_facts.confirming_delete_fact_id.as_deref() != Some(fact_id) {
            let _ = self.set_fact_error("Confirm deletion before deleting this fact.");
            return false;
        }
        if self.fact_mutation_in_flight_for(fact_id) {
            return false;
        }
        if self
            .memory_snapshot_for_current_scope()
            .is_none_or(|snapshot| !snapshot.facts.iter().any(|fact| fact.id == fact_id))
        {
            let _ = self.set_fact_error("Fact is no longer available.");
            return false;
        }
        let scope_key = self.memory_scope_key();
        match self.runtime.request_delete_temporal_fact(fact_id) {
            Ok(request_id) => {
                self.pending_fact_deletes.insert(
                    request_id,
                    FactDeleteTarget {
                        scope_key,
                        fact_id: fact_id.to_owned(),
                    },
                );
                let _ = self.clear_fact_error();
                true
            }
            Err(error) => {
                let _ = self.set_fact_error(format!(
                    "Could not delete fact: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    fn replace_fact_in_snapshot(&mut self, fact: &TemporalFact) -> bool {
        let current_scope = self.memory_scope_key();
        if self.memory_inspector.loaded_scope_key.as_deref() != Some(current_scope.as_str()) {
            return false;
        }
        let Some(snapshot) = self.memory_inspector.snapshot.as_mut() else {
            return false;
        };
        if let Some(existing) = snapshot.facts.iter_mut().find(|item| item.id == fact.id) {
            if existing == fact {
                return false;
            }
            *existing = fact.clone();
            true
        } else {
            snapshot.facts.insert(0, fact.clone());
            true
        }
    }

    fn remove_fact_from_snapshot(&mut self, fact_id: &str) -> bool {
        let current_scope = self.memory_scope_key();
        if self.memory_inspector.loaded_scope_key.as_deref() != Some(current_scope.as_str()) {
            return false;
        }
        let Some(snapshot) = self.memory_inspector.snapshot.as_mut() else {
            return false;
        };
        let before = snapshot.facts.len();
        snapshot.facts.retain(|fact| fact.id != fact_id);
        snapshot.facts.len() != before
    }

    fn apply_profile_update_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_profile_updates.remove(&request_id) else {
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            return false;
        }
        match result {
            Ok(BackendReply::UserProfileUpdated(profile)) => {
                let scope_key = self.memory_scope_key();
                if self.memory_inspector.loaded_scope_key.as_deref() == Some(scope_key.as_str())
                    && let Some(snapshot) = self.memory_inspector.snapshot.as_mut()
                    && snapshot.profile != profile
                {
                    snapshot.profile = profile.clone();
                }
                let server_values = ProfileValues::from_profile(&profile);
                let draft_matches_submitted =
                    self.memory_facts.profile.values() == target.submitted;
                if draft_matches_submitted {
                    self.memory_facts.profile = ProfileDraft::from_values(&server_values);
                }
                self.memory_facts.profile_baseline = Some(server_values);
                let _ = self.clear_profile_error();
                let _ = self.dispatch_memory_snapshot(false);
                true
            }
            Ok(_) => {
                let _ =
                    self.set_profile_error("Could not save profile: unexpected server response.");
                true
            }
            Err(error) => {
                let _ =
                    self.set_profile_error(format!("Could not save profile: {}", error.message));
                true
            }
        }
    }

    fn apply_fact_create_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_fact_creates.remove(&request_id) else {
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            return false;
        }
        match result {
            Ok(BackendReply::TemporalFactCreated(fact)) => {
                let _ = self.replace_fact_in_snapshot(&fact);
                self.memory_facts.new_fact_open = false;
                self.memory_facts.new_entity.replace_text("");
                self.memory_facts.new_statement.replace_text("");
                self.memory_facts.new_bucket = FactBucket::SavedMemory;
                self.memory_facts.new_pinned = true;
                let _ = self.clear_fact_error();
                let _ = self.dispatch_memory_snapshot(false);
                true
            }
            Ok(_) => {
                let _ = self.set_fact_error("Could not save fact: unexpected server response.");
                true
            }
            Err(error) => {
                let _ = self.set_fact_error(format!("Could not save fact: {}", error.message));
                true
            }
        }
    }

    fn apply_fact_update_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_fact_updates.remove(&request_id) else {
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            return false;
        }
        match result {
            Ok(BackendReply::TemporalFactUpdated(fact)) if fact.id == target.fact_id => {
                let _ = self.replace_fact_in_snapshot(&fact);
                if target.kind == FactUpdateKind::Statement
                    && self.memory_facts.editing_fact_id.as_deref() == Some(target.fact_id.as_str())
                {
                    self.memory_facts.editing_fact_id = None;
                    self.memory_facts.editing_statement.replace_text("");
                }
                let _ = self.clear_fact_error();
                let _ = self.dispatch_memory_snapshot(false);
                true
            }
            Ok(_) => {
                let _ = self.set_fact_error("Could not update fact: unexpected server response.");
                true
            }
            Err(error) => {
                let _ = self.set_fact_error(format!("Could not update fact: {}", error.message));
                true
            }
        }
    }

    fn apply_fact_delete_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_fact_deletes.remove(&request_id) else {
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            return false;
        }
        match result {
            Ok(BackendReply::TemporalFactDeleted { fact_id }) if fact_id == target.fact_id => {
                let _ = self.remove_fact_from_snapshot(&fact_id);
                if self.memory_facts.confirming_delete_fact_id.as_deref() == Some(fact_id.as_str())
                {
                    self.memory_facts.confirming_delete_fact_id = None;
                }
                if self.memory_facts.editing_fact_id.as_deref() == Some(fact_id.as_str()) {
                    self.memory_facts.editing_fact_id = None;
                    self.memory_facts.editing_statement.replace_text("");
                }
                let _ = self.clear_fact_error();
                let _ = self.dispatch_memory_snapshot(false);
                true
            }
            Ok(_) => {
                let _ = self.set_fact_error("Could not delete fact: unexpected server response.");
                true
            }
            Err(error) => {
                let _ = self.set_fact_error(format!("Could not delete fact: {}", error.message));
                true
            }
        }
    }

    pub fn episode_delete_in_flight_for(&self, episode_id: &str) -> bool {
        let scope = self.memory_scope_key();
        self.pending_episode_deletes
            .values()
            .any(|target| target.episode_id == episode_id && target.scope_key == scope)
    }

    pub fn memory_feedback_in_flight(&self) -> bool {
        let scope = self.memory_scope_key();
        self.pending_memory_feedback
            .values()
            .any(|target| target.scope_key == scope)
    }

    pub fn episode_error(&self) -> Option<&str> {
        self.memory_manage.episode_error.as_deref()
    }

    pub fn feedback_error(&self) -> Option<&str> {
        self.memory_manage.feedback_error.as_deref()
    }

    /// Currently recorded feedback verdict for one citation context, if any.
    pub fn recorded_feedback_verdict_for(
        &self,
        memory_id: &str,
        turn_id: Option<&str>,
    ) -> Option<MemoryFeedbackVerdict> {
        let snapshot = self.memory_snapshot_for_current_scope()?;
        snapshot
            .feedback
            .iter()
            .find(|feedback| {
                feedback.memory_id == memory_id && feedback.turn_id.as_deref() == turn_id
            })
            .map(|feedback| feedback.verdict)
    }

    /// True when the active feedback draft targets this citation context.
    pub fn feedback_draft_targets(&self, memory_id: &str, turn_id: Option<&str>) -> bool {
        self.memory_manage
            .feedback_target
            .as_ref()
            .is_some_and(|target| {
                target.scope_key == self.memory_scope_key()
                    && target.memory_id == memory_id
                    && target.turn_id.as_deref() == turn_id
            })
    }

    fn set_episode_error(&mut self, message: impl Into<String>) -> bool {
        let message = message.into();
        let changed = self.memory_manage.episode_error.as_deref() != Some(message.as_str());
        if changed {
            self.memory_manage.episode_error = Some(message);
        }
        changed
    }

    fn clear_episode_error(&mut self) -> bool {
        self.memory_manage.episode_error.take().is_some()
    }

    fn set_feedback_error(&mut self, message: impl Into<String>) -> bool {
        let message = message.into();
        let changed = self.memory_manage.feedback_error.as_deref() != Some(message.as_str());
        if changed {
            self.memory_manage.feedback_error = Some(message);
        }
        changed
    }

    fn clear_feedback_error(&mut self) -> bool {
        self.memory_manage.feedback_error.take().is_some()
    }

    /// Opens the confirmed episode deletion step. Cancel/confirm are separate actions.
    pub fn begin_delete_episode(&mut self, episode_id: &str) -> bool {
        if self.episode_delete_in_flight_for(episode_id) {
            return false;
        }
        if self
            .memory_snapshot_for_current_scope()
            .is_none_or(|snapshot| {
                !snapshot
                    .episodes
                    .iter()
                    .any(|episode| episode.id == episode_id)
            })
        {
            let _ = self.set_episode_error("Episode is no longer available.");
            return false;
        }
        self.memory_manage.confirming_delete_episode_id = Some(episode_id.to_owned());
        let _ = self.clear_episode_error();
        true
    }

    /// Closes the episode deletion confirmation without touching the network.
    pub fn cancel_delete_episode(&mut self) -> bool {
        if let Some(episode_id) = self.memory_manage.confirming_delete_episode_id.clone()
            && self.episode_delete_in_flight_for(&episode_id)
        {
            return false;
        }
        let changed = self
            .memory_manage
            .confirming_delete_episode_id
            .take()
            .is_some();
        changed | self.clear_episode_error()
    }

    /// Dispatches a confirmed episode DELETE only after its confirmation panel is open.
    pub fn confirm_delete_episode(&mut self, episode_id: &str) -> bool {
        if self.memory_manage.confirming_delete_episode_id.as_deref() != Some(episode_id) {
            let _ = self.set_episode_error("Confirm deletion before deleting this episode.");
            return false;
        }
        if self.episode_delete_in_flight_for(episode_id) {
            return false;
        }
        if self
            .memory_snapshot_for_current_scope()
            .is_none_or(|snapshot| {
                !snapshot
                    .episodes
                    .iter()
                    .any(|episode| episode.id == episode_id)
            })
        {
            let _ = self.set_episode_error("Episode is no longer available.");
            return false;
        }
        let scope_key = self.memory_scope_key();
        match self.runtime.request_delete_episode(episode_id) {
            Ok(request_id) => {
                self.pending_episode_deletes.insert(
                    request_id,
                    EpisodeDeleteTarget {
                        scope_key,
                        episode_id: episode_id.to_owned(),
                    },
                );
                let _ = self.clear_episode_error();
                true
            }
            Err(error) => {
                let _ = self.set_episode_error(format!(
                    "Could not delete episode: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    /// Selects a verdict for one cited memory and preserves any note for the same target.
    pub fn select_memory_feedback_verdict(
        &mut self,
        memory_id: &str,
        turn_id: Option<&str>,
        verdict: MemoryFeedbackVerdict,
    ) -> bool {
        if self.memory_feedback_in_flight() {
            return false;
        }
        if memory_id.trim().is_empty() {
            let _ = self.set_feedback_error("Memory ID must not be empty.");
            return false;
        }
        let target = FeedbackTarget {
            scope_key: self.memory_scope_key(),
            memory_id: memory_id.to_owned(),
            turn_id: turn_id
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_owned),
        };
        let mut changed = false;
        if self.memory_manage.feedback_target.as_ref() != Some(&target) {
            self.memory_manage.feedback_target = Some(target);
            self.memory_manage.feedback_note.replace_text("");
            changed = true;
        }
        if self.memory_manage.feedback_verdict != Some(verdict) {
            self.memory_manage.feedback_verdict = Some(verdict);
            changed = true;
        }
        changed |= self.clear_feedback_error();
        changed
    }

    /// Validates and submits feedback for the original draft target. The target record need not
    /// still exist in the snapshot, so historic citations stay actionable after deletion.
    pub fn submit_memory_feedback(&mut self) -> bool {
        if self.memory_feedback_in_flight() {
            return false;
        }
        let Some(target) = self.memory_manage.feedback_target.clone() else {
            let _ = self.set_feedback_error("Select a citation verdict before saving feedback.");
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            let _ = self.set_feedback_error("Feedback target is not in the current memory scope.");
            return false;
        }
        if target.memory_id.trim().is_empty() {
            let _ = self.set_feedback_error("Memory ID must not be empty.");
            return false;
        }
        let Some(verdict) = self.memory_manage.feedback_verdict else {
            let _ =
                self.set_feedback_error("Choose a helpful, unhelpful, wrong or creepy verdict.");
            return false;
        };
        let note_text = self.memory_manage.feedback_note.text.trim().to_owned();
        if note_text.chars().count() > 500 {
            let _ = self.set_feedback_error("Note must be 500 characters or fewer.");
            return false;
        }
        let turn_id = match target.turn_id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => NullableField::Value(id.to_owned()),
            _ => NullableField::Null,
        };
        let note = if note_text.is_empty() {
            NullableField::Null
        } else {
            NullableField::Value(note_text)
        };
        let request = CreateMemoryFeedbackRequest {
            memory_id: target.memory_id.clone(),
            turn_id,
            verdict,
            note,
        };
        match self.runtime.request_submit_memory_feedback(request) {
            Ok(request_id) => {
                self.pending_memory_feedback.insert(
                    request_id,
                    MemoryFeedbackTarget {
                        scope_key: target.scope_key,
                        memory_id: target.memory_id,
                        turn_id: target.turn_id,
                        verdict,
                    },
                );
                let _ = self.clear_feedback_error();
                true
            }
            Err(error) => {
                let _ = self.set_feedback_error(format!(
                    "Could not save feedback: {}",
                    BackendError::from(error).message
                ));
                false
            }
        }
    }

    fn remove_episode_from_snapshot(&mut self, episode_id: &str) -> bool {
        let current_scope = self.memory_scope_key();
        if self.memory_inspector.loaded_scope_key.as_deref() != Some(current_scope.as_str()) {
            return false;
        }
        let Some(snapshot) = self.memory_inspector.snapshot.as_mut() else {
            return false;
        };
        let before = snapshot.episodes.len();
        snapshot.episodes.retain(|episode| episode.id != episode_id);
        snapshot.episodes.len() != before
    }

    fn record_feedback_in_snapshot(&mut self, feedback: &MemoryFeedback) -> bool {
        let current_scope = self.memory_scope_key();
        if self.memory_inspector.loaded_scope_key.as_deref() != Some(current_scope.as_str()) {
            return false;
        }
        let Some(snapshot) = self.memory_inspector.snapshot.as_mut() else {
            return false;
        };
        if let Some(existing) = snapshot
            .feedback
            .iter_mut()
            .find(|item| item.id == feedback.id)
        {
            if existing == feedback {
                return false;
            }
            *existing = feedback.clone();
            true
        } else {
            snapshot.feedback.insert(0, feedback.clone());
            true
        }
    }

    fn apply_episode_delete_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_episode_deletes.remove(&request_id) else {
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            return false;
        }
        match result {
            Ok(BackendReply::EpisodeDeleted { episode_id }) if episode_id == target.episode_id => {
                let _ = self.remove_episode_from_snapshot(&episode_id);
                if self.memory_manage.confirming_delete_episode_id.as_deref()
                    == Some(episode_id.as_str())
                {
                    self.memory_manage.confirming_delete_episode_id = None;
                }
                let _ = self.clear_episode_error();
                let _ = self.dispatch_memory_snapshot(false);
                true
            }
            Ok(_) => {
                let _ =
                    self.set_episode_error("Could not delete episode: unexpected server response.");
                true
            }
            Err(error) => {
                let _ =
                    self.set_episode_error(format!("Could not delete episode: {}", error.message));
                true
            }
        }
    }

    fn apply_memory_feedback_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_memory_feedback.remove(&request_id) else {
            return false;
        };
        if target.scope_key != self.memory_scope_key() {
            return false;
        }
        match result {
            Ok(BackendReply::MemoryFeedbackSubmitted(feedback))
                if feedback.memory_id == target.memory_id =>
            {
                let _ = self.record_feedback_in_snapshot(&feedback);
                if self.feedback_draft_targets(target.memory_id.as_str(), target.turn_id.as_deref())
                {
                    self.memory_manage.feedback_target = None;
                    self.memory_manage.feedback_verdict = None;
                    self.memory_manage.feedback_note.replace_text("");
                }
                let _ = self.clear_feedback_error();
                let _ = self.dispatch_memory_snapshot(false);
                true
            }
            Ok(_) => {
                let _ =
                    self.set_feedback_error("Could not save feedback: unexpected server response.");
                true
            }
            Err(error) => {
                let _ =
                    self.set_feedback_error(format!("Could not save feedback: {}", error.message));
                true
            }
        }
    }

    /// Current sources for a rendered saved, live or archived turn, ordered by numeric ID.
    ///
    /// Mirrors the timeline's preference: the live turn wins over any snapshot record with the
    /// same ID, an archived terminal turn is used while the snapshot only has a Running copy of
    /// that ID, and saved snapshot records otherwise win. Click-time resolution therefore uses
    /// the same source map that was rendered for the visible turn.
    pub fn sources_for_turn(&self, thread_id: &str, turn_id: &str) -> Vec<SourceRecord> {
        if let Some(live) = self
            .turn_state
            .turn(thread_id)
            .filter(|live| live.turn_id == turn_id)
        {
            return live.sources.values().cloned().collect();
        }
        let snapshot_turn = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
            .and_then(|snapshot| snapshot.turns.iter().find(|turn| turn.id == turn_id));
        let archived_turn = self
            .unreconciled_terminal_turns
            .get(thread_id)
            .and_then(|turns| turns.iter().find(|turn| turn.turn_id == turn_id));
        if let Some(archived) = archived_turn
            && snapshot_turn.is_none_or(|turn| turn.status == TurnStatus::Running)
        {
            return archived.sources.values().cloned().collect();
        }
        if let Some(turn) = snapshot_turn {
            let mut sources = turn.sources.clone();
            sources.sort_by_key(|source| source.id);
            return sources;
        }
        if let Some(archived) = archived_turn {
            return archived.sources.values().cloned().collect();
        }
        Vec::new()
    }

    /// Whether one of the current transcript's rendered turns matches `thread_id`/`turn_id`.
    fn turn_is_rendered(&self, thread_id: &str, turn_id: &str) -> bool {
        if let Some(snapshot) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
            && snapshot.active_path_turn_ids.iter().any(|id| id == turn_id)
            && snapshot.turns.iter().any(|turn| turn.id == turn_id)
        {
            return true;
        }
        if self
            .turn_state
            .turn(thread_id)
            .is_some_and(|live| live.turn_id == turn_id)
        {
            return true;
        }
        self.unreconciled_terminal_turns
            .get(thread_id)
            .is_some_and(|turns| turns.iter().any(|turn| turn.turn_id == turn_id))
    }

    /// Opens or retargets the sources drawer for one turn, highlighting `source_id` when supplied.
    pub fn show_sources_for_turn(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        source_id: Option<u32>,
        trigger_scope: Option<String>,
        trigger_key: Option<String>,
    ) -> bool {
        let next = SourcesUiState {
            open: true,
            thread_id: Some(thread_id.to_owned()),
            turn_id: Some(turn_id.to_owned()),
            highlighted_source_id: source_id,
            trigger_scope,
            trigger_key,
        };
        if self.sources_ui == next {
            return false;
        }
        self.sources_ui = next;
        true
    }

    /// Dismisses the drawer and clears its highlight, returning the focus trigger to restore.
    pub fn dismiss_sources_drawer(&mut self) -> Option<(String, String)> {
        let trigger = match (
            self.sources_ui.trigger_scope.take(),
            self.sources_ui.trigger_key.take(),
        ) {
            (Some(scope), Some(key)) => Some((scope, key)),
            _ => None,
        };
        self.sources_ui = SourcesUiState::default();
        trigger
    }

    /// Clears stale drawer/highlight state after dismissal, thread/turn changes or source removal.
    pub fn prune_sources_drawer(&mut self) -> bool {
        if self.sources_ui == SourcesUiState::default() {
            return false;
        }
        let Some(thread_id) = self.sources_ui.thread_id.clone() else {
            self.sources_ui = SourcesUiState::default();
            return true;
        };
        let Some(turn_id) = self.sources_ui.turn_id.clone() else {
            self.sources_ui = SourcesUiState::default();
            return true;
        };
        if self.selected_thread_id.as_deref() != Some(thread_id.as_str())
            || !self.turn_is_rendered(&thread_id, &turn_id)
        {
            self.sources_ui = SourcesUiState::default();
            return true;
        }
        if let Some(source_id) = self.sources_ui.highlighted_source_id {
            let sources = self.sources_for_turn(&thread_id, &turn_id);
            if !sources.iter().any(|source| source.id == source_id) {
                self.sources_ui.highlighted_source_id = None;
                return true;
            }
        }
        false
    }

    /// Strictly validates an external HTTP(S) URL before invoking the injected platform opener.
    pub fn open_external_url(&self, url: &str) -> bool {
        let Some(validated) = crate::views::sources::validate_external_url(url) else {
            return false;
        };
        self.runtime.open_external_url(&validated).is_ok()
    }

    fn apply_thread_summary_from_snapshot(
        &mut self,
        snapshot: &ThreadSnapshot,
        order: u64,
        changed: &mut bool,
    ) {
        let thread = &snapshot.thread;
        if self.removed_thread_ids.contains(&thread.id) {
            return;
        }
        let newer_existing = self
            .thread_orders
            .get(&thread.id)
            .copied()
            .is_some_and(|existing| existing > order);
        match self.threads.as_mut() {
            Some(items) => {
                if let Some(existing) = items.iter_mut().find(|item| item.id == thread.id) {
                    if !newer_existing && existing != thread {
                        *existing = thread.clone();
                        *changed = true;
                    }
                } else if !newer_existing {
                    items.insert(0, thread.clone());
                    *changed = true;
                }
            }
            None => {
                self.threads = Some(vec![thread.clone()]);
                *changed = true;
            }
        }
        if !newer_existing {
            self.thread_orders.insert(thread.id.clone(), order);
        }
    }

    fn apply_threads_response(&mut self, threads: Vec<ThreadSummary>, order: u64) -> bool {
        let previous_watermark = self.thread_list_watermark;
        let fresh = order >= previous_watermark;
        if fresh {
            self.thread_list_watermark = order;
        }
        let old_exists = self.threads.is_some();
        let old_list = self.threads.take().unwrap_or_default();
        let mut seen = HashSet::new();
        let mut merged = Vec::with_capacity(threads.len());
        let mut retained = Vec::new();
        for thread in threads {
            if self.removed_thread_ids.contains(&thread.id) {
                continue;
            }
            if !fresh && !old_list.iter().any(|item| item.id == thread.id) {
                continue;
            }
            seen.insert(thread.id.clone());
            let newer_existing = self
                .thread_orders
                .get(&thread.id)
                .copied()
                .is_some_and(|existing| existing > order);
            if newer_existing
                && let Some(existing) = old_list.iter().find(|item| item.id == thread.id)
            {
                merged.push(existing.clone());
            } else {
                self.thread_orders.insert(thread.id.clone(), order);
                merged.push(thread);
            }
        }
        for existing in &old_list {
            if !seen.contains(&existing.id)
                && self
                    .thread_orders
                    .get(&existing.id)
                    .copied()
                    .is_some_and(|existing_order| existing_order > order)
            {
                retained.push(existing.clone());
            }
        }
        if !retained.is_empty() {
            retained.extend(merged);
            merged = retained;
        }
        let mut changed = !old_exists || old_list != merged;
        let metadata_changed = self.apply_thread_incognito_metadata(&merged, order, false);
        changed |= metadata_changed;
        self.threads = Some(merged);
        let newer_pending = self
            .pending_requests
            .values()
            .any(|pending| pending.kind == ResourceKind::Threads && pending.dispatch_order > order);
        let next_status = if newer_pending {
            LoadState::Loading
        } else {
            LoadState::Ready
        };
        if self.threads_status != next_status {
            self.threads_status = next_status;
            changed = true;
        }
        if fresh {
            changed |= self.resolve_reconcile_blocks_for_threads(order);
        }
        if metadata_changed {
            changed |= self.sync_draft_persistence();
        }
        changed
    }

    pub fn with_runtime(runtime: RuntimeState) -> Self {
        let clock = runtime.clock();
        Self {
            turn_state: TurnState::with_clock(clock),
            runtime,
            ..Self::default()
        }
    }

    pub fn with_clock_and_transport(
        clock: std::sync::Arc<dyn Clock>,
        transport: std::sync::Arc<dyn Transport>,
    ) -> Self {
        Self::with_runtime(RuntimeState::with_transport_and_clock(transport, clock))
    }

    fn next_order(&mut self) -> u64 {
        self.next_state_order = self.next_state_order.wrapping_add(1);
        self.next_state_order
    }

    fn snapshot_watermark(&self, thread_id: &str) -> u64 {
        self.thread_snapshot_watermarks
            .get(thread_id)
            .copied()
            .unwrap_or(0)
    }

    fn snapshot_order_is_stale(&self, thread_id: &str, order: u64) -> bool {
        if order < self.snapshot_watermark(thread_id) {
            return true;
        }
        self.turn_terminal_orders
            .get(thread_id)
            .is_some_and(|(_, terminal_order)| order < *terminal_order)
    }

    fn note_snapshot_watermark(&mut self, thread_id: &str, order: u64) {
        let entry = self
            .thread_snapshot_watermarks
            .entry(thread_id.to_owned())
            .or_insert(0);
        if order > *entry {
            *entry = order;
        }
    }

    fn snapshot_active_running_turn(snapshot: &ThreadSnapshot) -> Option<String> {
        let active = snapshot
            .thread
            .active_leaf_turn_id
            .as_deref()
            .or_else(|| snapshot.active_path_turn_ids.last().map(String::as_str))?;
        snapshot
            .turns
            .iter()
            .find(|turn| turn.id == active && turn.status == TurnStatus::Running)
            .map(|turn| turn.id.clone())
    }

    fn update_authoritative_running_turn(
        &mut self,
        thread_id: &str,
        snapshot: &ThreadSnapshot,
    ) -> bool {
        match Self::snapshot_active_running_turn(snapshot) {
            Some(turn_id) => {
                let changed = self
                    .authoritative_running_turns
                    .get(thread_id)
                    .map(String::as_str)
                    != Some(turn_id.as_str());
                self.authoritative_running_turns
                    .insert(thread_id.to_owned(), turn_id);
                changed
            }
            None => self.authoritative_running_turns.remove(thread_id).is_some(),
        }
    }

    fn has_matching_usable_local_stream(&self, thread_id: &str, turn_id: &str) -> bool {
        let live_matches = self.turn_state.turn(thread_id).is_some_and(|live| {
            live.turn_id == turn_id
                && live.status == TurnStatus::Running
                && !live.final_status_applied()
        });
        (live_matches || self.turn_state.pending_turn(thread_id).is_some())
            && self.active_streams.values().any(|binding| {
                binding.thread_id == thread_id && binding.turn_id.as_deref() == Some(turn_id)
            })
    }

    fn server_running_without_local_stream(&self, thread_id: &str) -> Option<String> {
        let turn_id = self.authoritative_running_turns.get(thread_id)?;
        (!self.has_matching_usable_local_stream(thread_id, turn_id)).then(|| turn_id.clone())
    }

    fn note_stream_acceptance(&mut self, thread_id: &str) {
        let order = self.next_order();
        self.stream_accept_orders
            .insert(thread_id.to_owned(), order);
        self.authoritative_running_turns.remove(thread_id);
        // A selection GET can observe the new running leaf before its POST
        // delivers the reader. Acceptance ends that temporary recovery state.
        let scope = self.thread_scope_key(thread_id);
        if self.running_recovery_notices.contains_key(&scope) {
            self.resolve_reconcile_scope(&scope);
        }
    }

    /// A snapshot can arrive on either side of HTTP acceptance, before the first SSE event.
    /// Only the submission ID proves which saved turn belongs to this reader.
    fn correlate_pending(&mut self, thread_id: &str, incoming: Option<&ThreadSnapshot>) -> bool {
        if self.turn_state.pending_turn(thread_id).is_none() {
            return false;
        }
        let Some(snapshot) = incoming
            .or(self.selected_snapshot.as_ref())
            .filter(|snapshot| snapshot.thread.id == thread_id)
        else {
            return false;
        };
        let Some((binding, turn)) = self
            .active_streams
            .values_mut()
            .filter(|binding| binding.thread_id == thread_id)
            .find_map(|binding| {
                snapshot
                    .turns
                    .iter()
                    .find(|turn| turn.client_message_id == binding.client_message_id)
                    .map(|turn| (binding, turn))
            })
        else {
            return false;
        };
        let id = turn.id.clone();
        let comparison_binding = binding.comparison;
        binding.turn_id = Some(id.clone());
        if comparison_binding
            && self.comparison.open
            && self.comparison.thread_id.as_deref() == Some(thread_id)
        {
            self.comparison.candidate_turn_id = Some(id.clone());
        }
        if turn.status == TurnStatus::Running {
            self.authoritative_running_turns
                .insert(thread_id.to_owned(), id);
        } else {
            self.authoritative_running_turns.remove(thread_id);
            self.turn_state.cancel_pending(thread_id);
            self.retire_turn_streams(thread_id, &id, Some(turn.status));
            self.sync_turn_thread_flags();
        }
        true
    }

    fn protect_running_turn(&mut self, thread_id: &str, id: &str) -> bool {
        // Do not cancel a concurrent recovery GET. It may already contain the result.
        let scope = self.thread_scope_key(thread_id);
        let changed = self.reconcile_blocked_scopes.insert(scope.clone());
        self.reconcile_kinds.insert(
            scope.clone(),
            ReconcileKind::ThreadSnapshot(thread_id.to_owned()),
        );
        let notice = format!(
            "Server reports turn {id} is still running. Refresh server state before sending another message."
        );
        self.running_recovery_notices
            .insert(scope.clone(), notice.clone());
        changed | self.set_send_error(&scope, notice, None)
    }

    /// All three snapshot sources share ownership, recovery and reader retirement rules.
    /// Callers validate their request token, ordering and required persisted records first.
    fn install_snapshot(
        &mut self,
        snapshot: ThreadSnapshot,
        order: u64,
        explicit_reload: bool,
    ) -> bool {
        let thread_id = snapshot.thread.id.clone();
        if self.removed_thread_ids.contains(&thread_id) {
            return false;
        }
        let scope = self.thread_scope_key(&thread_id);
        let current = self
            .stream_accept_orders
            .get(&thread_id)
            .is_none_or(|accepted| order >= *accepted)
            && self.reconcile_order_allows_resolution(&scope, order);
        let mut changed = self.apply_thread_snapshot_metadata(&snapshot, order);
        self.note_snapshot_watermark(&thread_id, order);
        changed |= self.remove_reconciled_terminal_turns(&thread_id, &snapshot);
        if explicit_reload && current && self.turn_state.pending_turn(&thread_id).is_none() {
            changed |= self.clear_unreconciled_terminal_turns(&thread_id);
        }
        // Unrelated snapshots (including those for the predecessor) cannot retire a pending reader.
        changed |= self.correlate_pending(&thread_id, Some(&snapshot));
        if current && self.turn_state.pending_turn(&thread_id).is_none() {
            changed |= self.update_authoritative_running_turn(&thread_id, &snapshot);
        }
        let remote = self.server_running_without_local_stream(&thread_id);
        if let Some(live) = self.turn_state.turn(&thread_id) {
            let saved_turn = snapshot.turns.iter().find(|turn| turn.id == live.turn_id);
            let saved_terminal = saved_turn.is_some_and(|turn| turn.status != TurnStatus::Running);
            let saved_status = saved_turn.map(|turn| turn.status);
            let superseded = remote.as_ref().is_some_and(|id| *id != live.turn_id);
            if (saved_terminal && (current || live.final_status_applied()))
                || (current
                    && (superseded
                        || (explicit_reload && remote.is_none() && live.final_status_applied())))
            {
                let id = live.turn_id.clone();
                changed |= self.turn_state.remove_turn(&thread_id);
                changed |= self.retire_turn_streams(&thread_id, &id, saved_status);
                changed |= self.prune_settled_approval_decisions();
                self.sync_turn_thread_flags();
            }
        }
        if current {
            // Uncertain attachment send (task 07.04): every authoritative
            // snapshot path (reconciliation fetch, thread re-selection/reload,
            // refresh, fork/revert) must check the watch before
            // `resolve_reconcile_blocks_for_thread` below can drop it. Only a
            // turn carrying our client message proves the server accepted the
            // chips; then — and only then — they are consumed so they can
            // never be reused, and the unchanged draft is acknowledged.
            // Without such a turn they stay staged for an explicit retry.
            let entries: Vec<PendingAttachmentReconcile> = self
                .pending_attachment_reconciliations
                .iter()
                .filter(|(key, _)| {
                    key.as_str() == scope.as_str()
                        || matches!(
                            self.reconcile_kinds.get(*key),
                            Some(ReconcileKind::ThreadSnapshot(id)) if id == &thread_id
                        )
                })
                .filter(|(key, _)| self.reconcile_order_allows_resolution(key, order))
                .map(|(_, entry)| entry.clone())
                .collect();
            for entry in entries {
                let accepted = snapshot
                    .turns
                    .iter()
                    .any(|turn| turn.client_message_id == entry.client_message_id);
                if accepted {
                    changed |= self.consume_accepted_attachments(&entry.scopes, &entry.local_ids);
                    changed |=
                        self.acknowledge_reconciled_submission(&entry.draft_key, &entry.prompt);
                }
            }
            if let Some(id) = remote {
                changed |= self.protect_running_turn(&thread_id, &id);
            } else {
                changed |= self.resolve_reconcile_blocks_for_thread(&thread_id, order);
            }
        }
        self.apply_thread_summary_from_snapshot(&snapshot, order, &mut changed);
        if self.selected_thread_id.as_deref() == Some(&thread_id) {
            changed |= self.selected_snapshot.as_ref() != Some(&snapshot)
                || self.snapshot_status != LoadState::Ready;
            self.selected_snapshot = Some(snapshot);
            self.selected_snapshot_order = order;
            self.snapshot_status = LoadState::Ready;
            changed |= self.reconcile_comparison_snapshot(&thread_id);
        }
        changed | self.sync_draft_persistence()
    }

    fn archive_terminal_turn(&mut self, thread_id: &str, live: LiveTurn) -> bool {
        let archived = self
            .unreconciled_terminal_turns
            .entry(thread_id.to_owned())
            .or_default();
        if archived.iter().any(|turn| turn.turn_id == live.turn_id) {
            return false;
        }
        archived.push(live);
        true
    }

    fn remove_reconciled_terminal_turns(
        &mut self,
        thread_id: &str,
        snapshot: &ThreadSnapshot,
    ) -> bool {
        let Some(archived) = self.unreconciled_terminal_turns.get_mut(thread_id) else {
            return false;
        };
        let before = archived.len();
        archived.retain(|turn| {
            !snapshot.turns.iter().any(|persisted| {
                persisted.id == turn.turn_id && persisted.status != TurnStatus::Running
            })
        });
        let changed = archived.len() != before;
        if archived.is_empty() {
            self.unreconciled_terminal_turns.remove(thread_id);
        }
        changed
    }

    fn clear_unreconciled_terminal_turns(&mut self, thread_id: &str) -> bool {
        self.unreconciled_terminal_turns.remove(thread_id).is_some()
    }

    /// Applies one backend message after validating generation, active request and stream order.
    /// Returns whether visible state changed; rejected messages leave state untouched.
    pub fn apply(&mut self, message: BackendMsg) -> bool {
        let mut changed = self.apply_inner(message);
        self.record_turn_terminals();
        if self.sync_visible_diagnostics() {
            changed = true;
        }
        if self.prune_sources_drawer() {
            changed = true;
        }
        changed
    }

    fn apply_inner(&mut self, message: BackendMsg) -> bool {
        if message.generation != self.runtime.generation() {
            return false;
        }
        let request_id = message.request_id;
        if !self.runtime.is_request_active(request_id) {
            return false;
        }
        match message.payload {
            BackendPayload::Reply(result) => {
                if self.discarded_mcp_requests.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return false;
                }
                if self.discarded_copilot_requests.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return false;
                }
                if self.discarded_quota_requests.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return false;
                }
                if self.comparison.request_id == Some(request_id) {
                    return self.apply_comparison_open_reply(request_id, result);
                }
                if self.active_sends.contains_key(&request_id) {
                    return self.apply_send_reply(request_id, result);
                }
                if self.active_steers.contains_key(&request_id) {
                    return self.apply_steer_reply(request_id, result);
                }
                if self.pending_interrupts.contains_key(&request_id) {
                    return self.apply_interrupt_reply(request_id, result);
                }
                if self.pending_approval_decisions.contains_key(&request_id) {
                    return self.apply_approval_reply(request_id, result);
                }
                if let Some(target) = self.pending_comparison_reverts.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_comparison_revert_reply(request_id, target, result);
                }
                if self.pending_reverts.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_revert_reply(request_id, result);
                }
                if self.pending_forks.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_fork_reply(request_id, result);
                }
                if self.pending_project_creates.contains(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_project_create_reply(request_id, result);
                }
                if self.pending_project_updates.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_project_update_reply(request_id, result);
                }
                if self.pending_project_deletes.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_project_delete_reply(request_id, result);
                }
                if self.pending_thread_projects.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_thread_project_reply(request_id, result);
                }
                if self.pending_memory_modes.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_memory_mode_reply(request_id, result);
                }
                if let Some(target) = self.pending_mcp_updates.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_mcp_update_reply(target, result);
                }
                if let Some(target) = self.pending_mcp_requests.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_mcp_reply(target, result);
                }
                if let Some(target) = self.pending_copilot_auth.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_copilot_auth_reply(target, result);
                }
                if let Some(target) = self.pending_copilot_start.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_copilot_start_reply(target, result);
                }
                if let Some(target) = self.pending_copilot_polls.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_copilot_poll_reply(target, result);
                }
                if let Some(target) = self.pending_copilot_disconnect.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_copilot_disconnect_reply(target, result);
                }
                if let Some(target) = self.pending_quota_requests.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_quota_reply(target, result);
                }
                if let Some(target) = self.pending_memory_snapshots.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_memory_snapshot_reply(target, result);
                }
                if self.pending_profile_updates.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_profile_update_reply(request_id, result);
                }
                if self.pending_fact_creates.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_fact_create_reply(request_id, result);
                }
                if self.pending_fact_updates.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_fact_update_reply(request_id, result);
                }
                if self.pending_fact_deletes.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_fact_delete_reply(request_id, result);
                }
                if self.pending_episode_deletes.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_episode_delete_reply(request_id, result);
                }
                if self.pending_memory_feedback.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_memory_feedback_reply(request_id, result);
                }
                if self.pending_uploads.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_upload_reply(request_id, result);
                }
                if self.pending_attachment_deletes.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_attachment_delete_reply(request_id, result);
                }
                if self.pending_attachment_downloads.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_attachment_download_reply(request_id, result);
                }
                if self.pending_exports.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_export_reply(request_id, result);
                }
                if self.pending_renames.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_rename_reply(request_id, result);
                }
                if self.pending_deletes.contains_key(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_delete_reply(request_id, result);
                }
                if self.active_streams.contains_key(&request_id) {
                    // A turn stream request has already been accepted; only its packets and
                    // close message may retire or advance it.
                    return false;
                }
                if let Some(reconcile) = self.pending_reconciliations.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.apply_reconciliation_reply(reconcile, result);
                }
                if let Some(refresh) = self.pending_snapshot_refreshes.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return match result {
                        Ok(BackendReply::ThreadSnapshot(snapshot)) => {
                            self.apply_thread_snapshot_refresh(refresh, snapshot)
                        }
                        Ok(_) => false,
                        Err(error) => self.apply_thread_snapshot_refresh_error(refresh, error),
                    };
                }
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                let pending = self.pending_requests.remove(&request_id);
                match result {
                    Ok(BackendReply::Health(health)) => {
                        let changed = self.health.as_ref() != Some(&health)
                            || self.health_status != LoadState::Ready
                            || self.last_error.is_some()
                            || self.connection_status != ConnectionStatus::Connected;
                        self.health = Some(health);
                        self.health_status = LoadState::Ready;
                        self.last_error = None;
                        self.connection_status = ConnectionStatus::Connected;
                        changed
                    }
                    Ok(BackendReply::Catalog(catalog)) => {
                        let mut changed = self.catalog.as_ref() != Some(&catalog)
                            || self.catalog_status != LoadState::Ready;
                        let captured_seq = pending
                            .as_ref()
                            .map_or(self.selection_seq, |item| item.selection_seq);
                        // A selection made after this catalog request was dispatched wins over
                        // the older reply. Otherwise seed an untouched initial default or fall
                        // back explicitly when a refreshed catalog dropped the selected model.
                        if captured_seq == self.selection_seq {
                            if self.selection_seq == 0 && self.selected_model.is_none() {
                                let default = model_selection_from_wire(&catalog.default_model_id);
                                if self.selected_model.as_ref() != Some(&default) {
                                    self.selected_model = Some(default);
                                    changed = true;
                                }
                            } else {
                                let unavailable = match &self.selected_model {
                                    Some(ModelSelection::Provider(id))
                                        if !catalog
                                            .models
                                            .iter()
                                            .any(|profile| profile.id == *id) =>
                                    {
                                        Some(id.clone())
                                    }
                                    _ => None,
                                };
                                if let Some(unavailable) = unavailable {
                                    let fallback = if catalog.default_model_id == AUTO_MODEL_ID
                                        || catalog
                                            .models
                                            .iter()
                                            .any(|profile| profile.id == catalog.default_model_id)
                                    {
                                        model_selection_from_wire(&catalog.default_model_id)
                                    } else {
                                        ModelSelection::Auto
                                    };
                                    let fallback_wire = fallback.to_string();
                                    let notice = format!(
                                        "Model {unavailable} is no longer available in the catalog; \
                                         switched to {fallback_wire}."
                                    );
                                    if self.selected_model.as_ref() != Some(&fallback) {
                                        self.selected_model = Some(fallback);
                                        changed = true;
                                    }
                                    if self.model_fallback_notice.as_deref()
                                        != Some(notice.as_str())
                                    {
                                        self.model_fallback_notice = Some(notice);
                                        changed = true;
                                    }
                                }
                            }
                        }
                        self.catalog = Some(catalog);
                        self.catalog_status = LoadState::Ready;
                        changed
                    }
                    Ok(BackendReply::Projects(projects)) => {
                        let mut changed = self.projects.as_ref() != Some(&projects)
                            || self.projects_status != LoadState::Ready;
                        let mut candidates = Vec::new();
                        if let Some(project_id) = self.selected_project_id.clone() {
                            candidates.push(project_id);
                        }
                        if let Some(project_id) = self
                            .project_editor
                            .as_ref()
                            .and_then(ProjectEditor::project_id)
                        {
                            candidates.push(project_id.to_owned());
                        }
                        let mut missing = Vec::new();
                        for project_id in candidates {
                            if !projects.iter().any(|project| project.id == project_id)
                                && !missing.contains(&project_id)
                            {
                                missing.push(project_id);
                            }
                        }
                        self.projects = Some(projects);
                        self.projects_status = LoadState::Ready;
                        if !missing.is_empty() {
                            changed |= self.reconcile_missing_projects(&missing);
                        }
                        changed
                    }
                    Ok(BackendReply::Threads(threads)) => {
                        let request_order = match pending.as_ref() {
                            Some(item) => item.dispatch_order,
                            None => self.next_order(),
                        };
                        self.apply_threads_response(threads, request_order)
                    }
                    Ok(BackendReply::ThreadSnapshot(snapshot)) => {
                        self.apply_thread_snapshot(pending.as_ref(), snapshot)
                    }
                    Ok(BackendReply::ThreadCreated(_))
                    | Ok(BackendReply::TurnAccepted { .. })
                    | Ok(BackendReply::TurnSteered { .. })
                    | Ok(BackendReply::TurnInterrupted { .. })
                    | Ok(BackendReply::ToolApprovalResolved { .. })
                    | Ok(BackendReply::ThreadReverted(_))
                    | Ok(BackendReply::ThreadForked(_))
                    | Ok(BackendReply::ThreadUpdated(_))
                    | Ok(BackendReply::ThreadMemoryModeUpdated(_))
                    | Ok(BackendReply::ThreadDeleted { .. })
                    | Ok(BackendReply::McpServers(_))
                    | Ok(BackendReply::Quota(_))
                    | Ok(BackendReply::ProviderAuth(_))
                    | Ok(BackendReply::CopilotDeviceFlowStarted(_))
                    | Ok(BackendReply::CopilotDeviceFlowPolled(_))
                    | Ok(BackendReply::CopilotDisconnected)
                    | Ok(BackendReply::MemorySnapshot(_))
                    | Ok(BackendReply::ProjectCreated(_))
                    | Ok(BackendReply::ProjectUpdated(_))
                    | Ok(BackendReply::ProjectDeleted { .. })
                    | Ok(BackendReply::UserProfileUpdated(_))
                    | Ok(BackendReply::TemporalFactCreated(_))
                    | Ok(BackendReply::TemporalFactUpdated(_))
                    | Ok(BackendReply::TemporalFactDeleted { .. })
                    | Ok(BackendReply::EpisodeDeleted { .. })
                    | Ok(BackendReply::AttachmentUploaded { .. })
                    | Ok(BackendReply::AttachmentDeleted { .. })
                    | Ok(BackendReply::AttachmentDownloaded { .. })
                    | Ok(BackendReply::ExportWritten { .. })
                    | Ok(BackendReply::ExportConflict { .. })
                    | Ok(BackendReply::MemoryFeedbackSubmitted(_)) => false,
                    Err(error) => {
                        if pending
                            .as_ref()
                            .is_some_and(|item| item.kind == ResourceKind::ThreadSnapshot)
                        {
                            self.apply_snapshot_error(pending.as_ref(), error)
                        } else if pending.as_ref().is_some_and(|item| {
                            item.kind == ResourceKind::Threads
                                && item.dispatch_order < self.thread_list_watermark
                        }) {
                            // A stale thread-list failure cannot overwrite a newer accepted list.
                            false
                        } else {
                            let kind = pending
                                .map(|item| item.kind)
                                // Legacy direct request replies carry no resource metadata.
                                .unwrap_or(ResourceKind::Health);
                            self.apply_resource_error(kind, error)
                        }
                    }
                }
            }
            BackendPayload::StreamPacket(packet) => {
                if self.removed_thread_ids.contains(&packet.thread_id) {
                    return false;
                }
                if self.active_sends.contains_key(&request_id)
                    || self.active_steers.contains_key(&request_id)
                {
                    // Packets cannot be applied before the open or steer acceptance for their stream.
                    return false;
                }
                if let Some(last) = self.runtime.last_stream_sequence(&packet.thread_id)
                    && packet.seq <= last
                {
                    return false;
                }
                // An accepted reader owns exactly one server turn. Check before
                // changing sequence counters, archives or reducer state.
                if let Some(binding) = self.active_streams.get(&request_id)
                    && (binding.thread_id != packet.thread_id
                        || binding.turn_id.as_deref().is_some_and(|id| {
                            packet
                                .event
                                .turn_id()
                                .is_some_and(|event_id| id != event_id)
                        }))
                {
                    return false;
                }
                let event_turn_id = packet.event.turn_id().map(str::to_owned);
                self.runtime
                    .record_stream_sequence(packet.thread_id.clone(), packet.seq);
                self.runtime.record_applied();
                self.turn_state.set_clock(self.runtime.clock());
                let replaced_terminal = event_turn_id.as_deref().and_then(|new_turn_id| {
                    self.turn_state
                        .turn(&packet.thread_id)
                        .filter(|live| live.final_status_applied() && live.turn_id != new_turn_id)
                        .cloned()
                });
                if !self.turn_state.apply_packet(&packet) {
                    return false;
                }
                if let Some(previous) = replaced_terminal {
                    self.archive_terminal_turn(&packet.thread_id, previous);
                }
                if self
                    .authoritative_running_turns
                    .get(&packet.thread_id)
                    .is_some_and(|turn_id| {
                        self.turn_state.turn(&packet.thread_id).is_some_and(|live| {
                            live.turn_id == *turn_id && live.completion_received()
                        })
                    })
                {
                    self.authoritative_running_turns.remove(&packet.thread_id);
                }
                let mut comparison_thread: Option<String> = None;
                if let Some(turn_id) = event_turn_id.as_deref() {
                    if let Some(binding) = self.active_streams.get_mut(&request_id) {
                        binding.turn_id = Some(turn_id.to_owned());
                        if binding.comparison {
                            comparison_thread = Some(binding.thread_id.clone());
                        }
                    }
                    if let Some(thread_id) = comparison_thread
                        && self.comparison.open
                        && self.comparison.thread_id.as_deref() == Some(thread_id.as_str())
                    {
                        self.comparison.candidate_turn_id = Some(turn_id.to_owned());
                        if let Some(live) = self.turn_state.turn(&thread_id)
                            && live.turn_id == turn_id
                        {
                            self.comparison.candidate_resolved_model_id =
                                live.resolved_model_id.clone();
                            self.comparison.candidate_escalated_from_model_id =
                                live.escalated_from_model_id.clone();
                        }
                    }
                }
                self.last_stream = Some(packet);
                self.sync_turn_thread_flags();
                self.prune_settled_approval_decisions();
                true
            }
            BackendPayload::StreamClosed { thread_id, error } => {
                if self.removed_thread_ids.contains(&thread_id) {
                    if self.active_streams.remove(&request_id).is_some()
                        || self.active_steers.remove(&request_id).is_some()
                    {
                        self.runtime.take_request(request_id);
                        self.runtime.record_applied();
                        return true;
                    }
                    return false;
                }
                if let Some(binding) = self.active_streams.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    if binding.comparison {
                        return self.apply_comparison_stream_closed(binding, error);
                    }
                    let mut changed = true;
                    let stream_turn_id = binding.turn_id.as_deref();
                    let live_completed = stream_turn_id.is_some_and(|turn_id| {
                        self.turn_state
                            .turn(&binding.thread_id)
                            .is_some_and(|live| {
                                live.turn_id == turn_id
                                    && (live.completion_received() || live.final_status_applied())
                            })
                    });
                    if !live_completed {
                        let error = error.unwrap_or_else(|| {
                            let message = stream_turn_id.map_or_else(
                                || {
                                    "event stream ended without a matching `turn/completed` event."
                                        .to_owned()
                                },
                                |turn_id| {
                                    format!(
                                        "event stream ended without a matching `turn/completed` for turn {turn_id}."
                                    )
                                },
                            );
                            BackendError::with_kind(
                                message,
                                BackendFailureKind::Protocol,
                                None,
                            )
                        });
                        let message = error.message.clone();
                        let had_own_live = stream_turn_id.is_some_and(|turn_id| {
                            self.turn_state
                                .turn(&binding.thread_id)
                                .is_some_and(|live| live.turn_id == turn_id)
                        });
                        let was_pending =
                            self.turn_state.pending_turn(&binding.thread_id).is_some();
                        let error_scope = self.thread_scope_key(&binding.thread_id);
                        changed |= self.set_send_error(&error_scope, message.clone(), None);
                        changed |= self.turn_state.fail_stream(&binding.thread_id, &message);
                        if let Some(id) =
                            self.server_running_without_local_stream(&binding.thread_id)
                        {
                            changed |= self.protect_running_turn(&binding.thread_id, &id);
                            // Bound turns get their usual automatic completion refresh.
                            if was_pending {
                                changed |= self.schedule_reconciliation(
                                    &error_scope,
                                    ReconcileKind::ThreadSnapshot(binding.thread_id.clone()),
                                );
                            }
                        } else if !had_own_live && was_pending {
                            changed |= self.restore_submitted_prompt(&binding);
                        }
                    }
                    self.sync_turn_thread_flags();
                    self.prune_settled_approval_decisions();
                    return changed;
                }
                if let Some(steer) = self.active_steers.remove(&request_id) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    let error = error.unwrap_or_else(|| {
                        BackendError::new(
                            "The response stream closed before the steer was accepted.",
                        )
                    });
                    return self.fail_steer_values(&steer, error);
                }
                if self.active_sends.contains_key(&request_id) {
                    let Some(send) = self.active_sends.remove(&request_id) else {
                        return false;
                    };
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    let error = error.unwrap_or_else(|| {
                        BackendError::new(
                            "The response stream closed before the turn was accepted.",
                        )
                    });
                    return self.fail_send_values(send, error);
                }
                self.runtime.take_request(request_id);
                self.pending_requests.remove(&request_id);
                self.runtime.record_applied();
                if let Some(error) = error {
                    let changed = self.last_error.as_ref() != Some(&error) || self.health.is_some();
                    self.health = None;
                    self.health_status = LoadState::Failed(error.clone());
                    self.connection_status = ConnectionStatus::Error(error.clone());
                    self.last_error = Some(error);
                    changed
                } else {
                    false
                }
            }
        }
    }

    fn apply_send_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(send) = self.active_sends.remove(&request_id) else {
            return false;
        };
        match (send.stage, result) {
            (SendStage::CreatingThread, Ok(BackendReply::ThreadCreated(thread))) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.handle_thread_created(thread, send)
            }
            (SendStage::OpeningTurn, Ok(BackendReply::TurnAccepted { thread_id })) => {
                if send.thread_id.as_deref() != Some(thread_id.as_str()) {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.fail_send_values(
                        send,
                        BackendError::new(
                            "The server accepted a turn on a different conversation than requested.",
                        ),
                    );
                }
                // Keep this request active: the dedicated reader carries its ID on every
                // packet and the final StreamClosed retires it.
                self.runtime.record_applied();
                self.handle_turn_accepted(request_id, thread_id, send)
            }
            (_, Ok(_)) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.fail_send_values(
                    send,
                    BackendError::new("Unexpected reply while sending a message."),
                )
            }
            (_, Err(error)) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.fail_send_values(send, error)
            }
        }
    }

    fn handle_thread_created(&mut self, thread: ThreadSummary, mut send: ActiveSend) -> bool {
        let metadata_order = self.next_order();
        let mut changed = false;
        match self.threads.as_mut() {
            Some(threads) => {
                let existing = threads.iter().position(|item| item.id == thread.id);
                if existing != Some(0) || threads.first() != Some(&thread) {
                    threads.retain(|item| item.id != thread.id);
                    threads.insert(0, thread.clone());
                    changed = true;
                }
            }
            None => {
                self.threads = Some(vec![thread.clone()]);
                changed = true;
            }
        }
        self.thread_orders.insert(thread.id.clone(), metadata_order);

        let still_in_scope = self.navigation_seq == send.navigation_seq
            && self.selected_thread_id.is_none()
            && self.draft_key() == send.draft_key;
        if still_in_scope {
            let old_key = send.draft_key.clone();
            let created_key = draft_key_for(
                self.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL),
                Some(&thread.id),
                None,
            );
            let mut migrated = false;
            if old_key != created_key {
                self.scoped_drafts.remove(&old_key);
                if self.draft.text.is_empty() {
                    self.scoped_drafts.remove(&created_key);
                    self.session_draft_scopes.remove(&created_key);
                } else {
                    self.scoped_drafts
                        .insert(created_key.clone(), self.draft.text.clone());
                }
                if self.session_draft_scopes.remove(&old_key) && !self.draft.text.is_empty() {
                    self.session_draft_scopes.insert(created_key.clone());
                }
                if self.local_incognito_scopes.remove(&old_key) {
                    self.local_incognito_scopes.insert(created_key.clone());
                }
                if self.server_incognito_scopes.remove(&old_key) {
                    self.server_incognito_scopes.insert(created_key.clone());
                }
                self.new_chat_memory_modes.remove(&old_key);
                self.refresh_effective_incognito(&old_key);
                self.refresh_effective_incognito(&created_key);
                self.unresolved_thread_scopes.remove(&old_key);
                // Staged attachments follow the new-chat scope into the created
                // thread (task 07.04), so the chips stay visible — and can be
                // consumed by local ID — under the thread's own scope. In-flight
                // upload/delete targets captured the old key and are remapped.
                if let Some(mut entries) = self.staged_attachments.remove(&old_key) {
                    for entry in &mut entries {
                        entry.draft_key = created_key.clone();
                        entry.thread_id = Some(thread.id.clone());
                    }
                    self.staged_attachments
                        .entry(created_key.clone())
                        .or_default()
                        .extend(entries);
                }
                for target in self.pending_uploads.values_mut() {
                    if target.draft_key == old_key {
                        target.draft_key = created_key.clone();
                    }
                }
                for target in self.pending_attachment_deletes.values_mut() {
                    if target.draft_key.as_deref() == Some(old_key.as_str()) {
                        target.draft_key = Some(created_key.clone());
                    }
                }
                if let Some(pending) = self.pending_submissions.get_mut(&send.submit_id) {
                    pending.draft_key = created_key.clone();
                }
                send.draft_key = created_key;
                self.selected_thread_id = Some(thread.id.clone());
                self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
                self.selected_snapshot = Some(ThreadSnapshot {
                    thread: thread.clone(),
                    turns: Vec::new(),
                    active_path_turn_ids: Vec::new(),
                });
                self.selected_snapshot_order = metadata_order;
                self.snapshot_status = LoadState::Ready;
                changed = true;
                migrated = true;
            }
            // The created thread's summary resolves its memory mode, while explicit local
            // incognito protection remains effective even if a stale Full snapshot arrives.
            changed |= self.apply_thread_snapshot_metadata(
                &ThreadSnapshot {
                    thread: thread.clone(),
                    turns: Vec::new(),
                    active_path_turn_ids: Vec::new(),
                },
                metadata_order,
            );
            if migrated {
                self.sync_draft_persistence();
            }
            let start_seq = self
                .runtime
                .stream_sequence(&thread.id)
                .map_or(1, |seq| seq.saturating_add(1));
            let start_request = build_start_turn_request_from(&send);
            send.stage = SendStage::OpeningTurn;
            send.thread_id = Some(thread.id.clone());
            match self
                .runtime
                .request_open_turn(&thread.id, start_seq, start_request)
            {
                Ok(request_id) => {
                    self.active_sends.insert(request_id, send);
                }
                Err(error) => {
                    changed |= self.fail_send_values(send, BackendError::from(error));
                }
            }
            return changed;
        }

        let thread_id = thread.id;
        let start_seq = self
            .runtime
            .stream_sequence(&thread_id)
            .map_or(1, |seq| seq.saturating_add(1));
        let start_request = build_start_turn_request_from(&send);
        send.stage = SendStage::OpeningTurn;
        send.thread_id = Some(thread_id.clone());
        match self
            .runtime
            .request_open_turn(&thread_id, start_seq, start_request)
        {
            Ok(request_id) => {
                self.active_sends.insert(request_id, send);
            }
            Err(error) => {
                changed |= self.fail_send_values(send, BackendError::from(error));
            }
        }
        changed
    }

    fn handle_turn_accepted(
        &mut self,
        request_id: RequestId,
        thread_id: String,
        send: ActiveSend,
    ) -> bool {
        let accepted_parent = send.parent_turn_id.clone();
        let clear_branch =
            !accepted_parent.is_omitted() && self.branch_parent.as_ref() == Some(&accepted_parent);
        if clear_branch {
            self.branch_parent = None;
        }
        self.active_streams.insert(
            request_id,
            StreamBinding {
                thread_id: thread_id.clone(),
                draft_key: send.draft_key.clone(),
                client_message_id: send.client_message_id.clone(),
                submit_id: send.submit_id,
                prompt: send.prompt.clone(),
                model_id: send.model_id.clone(),
                attachment_records: send.attachment_records.clone(),
                turn_id: None,
                comparison: false,
            },
        );
        // Definite acceptance is the only prompt-path boundary that consumes
        // chips: exactly the snapshot's local IDs leave the composer, while
        // anything staged/uploaded since the snapshot stays behind.
        let scopes = vec![send.attachment_draft_key.clone(), send.draft_key.clone()];
        self.consume_accepted_attachments(&scopes, &send.attachment_local_ids.clone());
        let _ = self.acknowledge_submission(send.submit_id);
        self.turn_state.set_clock(self.runtime.clock());
        self.note_stream_acceptance(&thread_id);
        self.turn_state.accept_turn_with_attachments(
            &thread_id,
            send.prompt.clone(),
            send.model_id.clone(),
            send.attachment_records.clone(),
        );
        self.correlate_pending(&thread_id, None);
        // Clear stale submission diagnostics for this conversation when a new open is accepted.
        let scope = self.thread_scope_key(&thread_id);
        self.clear_send_error(&scope);
        self.sync_turn_thread_flags();
        true
    }

    fn handle_steer_accepted(&mut self, request_id: RequestId, steer: ActiveSteer) -> bool {
        let thread_id = steer.thread_id.clone();
        self.note_stream_acceptance(&thread_id);
        let previous_terminal = self.turn_state.take_completed_predecessor(&thread_id);
        let stale_streams: Vec<RequestId> = self
            .active_streams
            .iter()
            .filter(|(_, binding)| binding.thread_id == thread_id)
            .map(|(old_request_id, _)| *old_request_id)
            .collect();
        for old_request_id in stale_streams {
            self.active_streams.remove(&old_request_id);
            self.runtime.take_request(old_request_id);
            self.runtime.cancel_stream(old_request_id);
        }
        self.runtime
            .record_stream_sequence(thread_id.clone(), steer.start_seq.saturating_sub(1));
        self.turn_state.set_clock(self.runtime.clock());
        self.turn_state.accept_steer_with_attachments(
            &thread_id,
            steer.prompt.clone(),
            steer.model_id.clone(),
            steer.start_seq,
            steer.attachment_records.clone(),
        );
        if let Some(previous) = previous_terminal {
            self.archive_terminal_turn(&thread_id, previous);
        }
        // Acceptance boundary (task 07.04): consume exactly the steered
        // snapshot's chips; a 409 rejection never reaches this point.
        let scopes = vec![steer.attachment_draft_key.clone(), steer.draft_key.clone()];
        self.consume_accepted_attachments(&scopes, &steer.attachment_local_ids.clone());
        let recovery_scope = self.recovery_scope_for_thread(&thread_id);
        self.active_streams.insert(
            request_id,
            StreamBinding {
                thread_id: thread_id.clone(),
                draft_key: steer.draft_key.clone(),
                client_message_id: steer.client_message_id.clone(),
                submit_id: steer.submit_id,
                prompt: steer.prompt.clone(),
                model_id: steer.model_id.clone(),
                attachment_records: steer.attachment_records.clone(),
                turn_id: None,
                comparison: false,
            },
        );
        self.correlate_pending(&thread_id, None);
        let _ = self.acknowledge_submission(steer.submit_id);
        self.clear_send_error(&recovery_scope);
        self.stop_errors.remove(&recovery_scope);
        self.sync_turn_thread_flags();
        true
    }

    fn apply_steer_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(steer) = self.active_steers.remove(&request_id) else {
            return false;
        };
        match result {
            Ok(BackendReply::TurnSteered { thread_id }) => {
                if steer.thread_id != thread_id {
                    self.runtime.take_request(request_id);
                    self.runtime.record_applied();
                    return self.fail_steer_values(
                        &steer,
                        BackendError::new(
                            "The server accepted a steer on a different conversation than requested.",
                        ),
                    );
                }
                // Keep the request active: the dedicated steer reader carries this ID.
                self.runtime.record_applied();
                self.handle_steer_accepted(request_id, steer)
            }
            Ok(_) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.fail_steer_values(
                    &steer,
                    BackendError::new("Unexpected reply while steering a message."),
                )
            }
            Err(error) => {
                self.runtime.take_request(request_id);
                self.runtime.record_applied();
                self.fail_steer_values(&steer, error)
            }
        }
    }

    fn thread_scope_key(&self, thread_id: &str) -> String {
        draft_key_for(
            self.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL),
            Some(thread_id),
            None,
        )
    }

    fn set_send_error(
        &mut self,
        scope_key: &str,
        message: String,
        turn_id: Option<String>,
    ) -> bool {
        let diagnostic = ScopedDiagnostic { message, turn_id };
        let map_changed = self.send_errors.get(scope_key) != Some(&diagnostic);
        if map_changed {
            self.send_errors.insert(scope_key.to_owned(), diagnostic);
        }
        self.sync_visible_diagnostics() || map_changed
    }

    fn clear_send_error(&mut self, scope_key: &str) -> bool {
        let removed = self.send_errors.remove(scope_key).is_some();
        self.sync_visible_diagnostics() || removed
    }

    fn fail_submission(&mut self, submit_id: u64, scope_key: &str, error: BackendError) -> bool {
        let removed = self.pending_submissions.remove(&submit_id).is_some();
        let changed = self.set_send_error(scope_key, error.message, None);
        changed || removed
    }

    fn reconcile_kind_for_send(send: &ActiveSend) -> ReconcileKind {
        match (send.stage, send.thread_id.as_deref()) {
            (SendStage::OpeningTurn, Some(thread_id)) => {
                ReconcileKind::ThreadSnapshot(thread_id.to_owned())
            }
            _ => ReconcileKind::Threads,
        }
    }

    fn recovery_scope_for_thread(&self, thread_id: &str) -> String {
        self.thread_scope_key(thread_id)
    }

    fn recovery_scope_for_send(&self, send: &ActiveSend) -> String {
        send.thread_id
            .as_deref()
            .map(|thread_id| self.recovery_scope_for_thread(thread_id))
            .unwrap_or_else(|| send.draft_key.clone())
    }

    fn recovery_scope_for_steer(&self, steer: &ActiveSteer) -> String {
        self.recovery_scope_for_thread(&steer.thread_id)
    }

    fn reconcile_blocked_for(&self, scope_key: &str, thread_id: Option<&str>) -> bool {
        if self.reconcile_blocked_scopes.contains(scope_key) {
            return true;
        }
        thread_id.is_some_and(|thread_id| {
            self.reconcile_blocked_scopes.iter().any(|scope| {
                self.reconcile_kinds.get(scope).is_some_and(
                    |kind| matches!(kind, ReconcileKind::ThreadSnapshot(id) if id == thread_id),
                )
            })
        })
    }

    fn dispatch_reconciliation_read(&mut self, scope_key: &str, kind: ReconcileKind) -> bool {
        let order = self.next_order();
        let result = match &kind {
            ReconcileKind::Threads => self.runtime.request_threads(),
            ReconcileKind::ThreadSnapshot(thread_id) => {
                self.runtime.request_thread_snapshot(thread_id)
            }
        };
        match result {
            Ok(request_id) => {
                self.pending_reconciliations.insert(
                    request_id,
                    ReconcileRequest {
                        scope_key: scope_key.to_owned(),
                        kind,
                        order,
                    },
                );
                true
            }
            Err(error) => {
                let message = format!(
                    "{} (server state reconciliation could not be started)",
                    BackendError::from(error).message
                );
                let _ = self.set_send_error(scope_key, message, None);
                true
            }
        }
    }

    fn reconcile_order_allows_resolution(&self, scope_key: &str, order: u64) -> bool {
        !self.retiring_writes.contains_key(scope_key)
            && self
                .reconcile_min_orders
                .get(scope_key)
                .copied()
                .unwrap_or(0)
                <= order
    }

    fn schedule_reconciliation(&mut self, scope_key: &str, kind: ReconcileKind) -> bool {
        let min_order = self.next_order();
        let first_block = self.reconcile_blocked_scopes.insert(scope_key.to_owned());
        let previous_kind = self
            .reconcile_kinds
            .insert(scope_key.to_owned(), kind.clone());
        let kind_changed = previous_kind != Some(kind.clone());
        let min_changed = match self.reconcile_min_orders.get_mut(scope_key) {
            Some(existing) if *existing < min_order => {
                *existing = min_order;
                true
            }
            Some(_) => false,
            None => {
                self.reconcile_min_orders
                    .insert(scope_key.to_owned(), min_order);
                true
            }
        };
        let mut changed = first_block || kind_changed || min_changed;
        if self
            .pending_reconciliations
            .values()
            .any(|request| request.scope_key == scope_key)
        {
            return changed;
        }
        changed |= self.dispatch_reconciliation_read(scope_key, kind);
        changed
    }

    /// Retries only the read used to reconcile an ambiguous write; the original write is never
    /// resubmitted automatically.
    pub fn retry_reconciliation_for_selected(&mut self) -> bool {
        let scope = self.draft_key();
        if !self.reconcile_blocked_scopes.contains(&scope)
            || self.retiring_writes.contains_key(&scope)
        {
            return false;
        }
        if self
            .pending_reconciliations
            .values()
            .any(|request| request.scope_key == scope)
        {
            return false;
        }
        let kind = match self.reconcile_kinds.get(&scope).cloned() {
            Some(kind) => kind,
            None => {
                let fallback = self
                    .selected_thread_id
                    .as_ref()
                    .map(|thread_id| ReconcileKind::ThreadSnapshot(thread_id.clone()))
                    .unwrap_or(ReconcileKind::Threads);
                self.reconcile_kinds.insert(scope.clone(), fallback.clone());
                fallback
            }
        };
        self.dispatch_reconciliation_read(&scope, kind)
    }

    fn resolve_reconcile_scope(&mut self, scope_key: &str) -> bool {
        // A resolved scope no longer needs its uncertain-attachment watch:
        // either the snapshot already consumed accepted chips, or it proved
        // the write never landed and the chips stay for an explicit retry.
        let mut changed = self
            .pending_attachment_reconciliations
            .remove(scope_key)
            .is_some();
        changed |= self.reconcile_blocked_scopes.remove(scope_key);
        if self.reconcile_kinds.remove(scope_key).is_some() {
            changed = true;
        }
        if self.reconcile_min_orders.remove(scope_key).is_some() {
            changed = true;
        }
        if let Some(notice) = self.running_recovery_notices.remove(scope_key)
            && self
                .send_errors
                .get(scope_key)
                .is_some_and(|diagnostic| diagnostic.message == notice)
            && self.clear_send_error(scope_key)
        {
            changed = true;
        }
        let pending: Vec<RequestId> = self
            .pending_reconciliations
            .iter()
            .filter(|(_, request)| request.scope_key == scope_key)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in pending {
            self.pending_reconciliations.remove(&request_id);
            self.runtime.take_request(request_id);
            changed = true;
        }
        changed
    }

    fn resolve_reconcile_blocks_for_thread(&mut self, thread_id: &str, order: u64) -> bool {
        let scopes: Vec<String> = self
            .reconcile_kinds
            .iter()
            .filter(
                |(_, kind)| matches!(kind, ReconcileKind::ThreadSnapshot(id) if id == thread_id),
            )
            .map(|(scope, _)| scope.clone())
            .filter(|scope| self.reconcile_order_allows_resolution(scope, order))
            .collect();
        let mut changed = false;
        for scope in scopes {
            changed |= self.resolve_reconcile_scope(&scope);
        }
        let key = self.thread_scope_key(thread_id);
        if self.reconcile_blocked_scopes.contains(&key)
            && self.reconcile_order_allows_resolution(&key, order)
        {
            changed |= self.resolve_reconcile_scope(&key);
        }
        changed
    }

    fn resolve_reconcile_blocks_for_threads(&mut self, order: u64) -> bool {
        let origin = self
            .runtime
            .server_url()
            .unwrap_or(DEFAULT_SERVER_URL)
            .to_owned();
        let prefix = format!("{origin}|");
        let scopes: Vec<String> = self
            .reconcile_kinds
            .iter()
            .filter(|(scope, kind)| {
                matches!(kind, ReconcileKind::Threads) && scope.starts_with(&prefix)
            })
            .map(|(scope, _)| scope.clone())
            .filter(|scope| self.reconcile_order_allows_resolution(scope, order))
            .collect();
        let mut changed = false;
        for scope in scopes {
            changed |= self.resolve_reconcile_scope(&scope);
        }
        changed
    }

    fn fail_send_values(&mut self, send: ActiveSend, error: BackendError) -> bool {
        let ambiguous = error.is_ambiguous_write();
        let recovery_scope = self.recovery_scope_for_send(&send);
        let mut changed = self.fail_submission(send.submit_id, &recovery_scope, error);
        if ambiguous {
            let kind = Self::reconcile_kind_for_send(&send);
            // Uncertain outcome (task 07.04): chips stay staged and the scope
            // stays blocked until a fresh thread snapshot proves whether the
            // server accepted this client message carrying them. A thread
            // list cannot prove that, so create-stage losses keep their chips
            // for an explicit retry instead.
            if matches!(kind, ReconcileKind::ThreadSnapshot(_))
                && !send.attachment_local_ids.is_empty()
            {
                let entry = PendingAttachmentReconcile {
                    client_message_id: send.client_message_id.clone(),
                    scopes: vec![send.attachment_draft_key.clone(), send.draft_key.clone()],
                    local_ids: send.attachment_local_ids.clone(),
                    draft_key: send.draft_key.clone(),
                    prompt: send.prompt.clone(),
                };
                changed |= self
                    .pending_attachment_reconciliations
                    .insert(recovery_scope.clone(), entry)
                    .is_none();
            }
            changed |= self.schedule_reconciliation(&recovery_scope, kind);
        }
        changed
    }

    fn fail_steer_values(&mut self, steer: &ActiveSteer, error: BackendError) -> bool {
        let ambiguous = error.is_ambiguous_write();
        let recovery_scope = self.recovery_scope_for_steer(steer);
        let mut changed = self.fail_submission(steer.submit_id, &recovery_scope, error);
        if ambiguous {
            if !steer.attachment_local_ids.is_empty() {
                let entry = PendingAttachmentReconcile {
                    client_message_id: steer.client_message_id.clone(),
                    scopes: vec![steer.attachment_draft_key.clone(), steer.draft_key.clone()],
                    local_ids: steer.attachment_local_ids.clone(),
                    draft_key: steer.draft_key.clone(),
                    prompt: steer.prompt.clone(),
                };
                changed |= self
                    .pending_attachment_reconciliations
                    .insert(recovery_scope.clone(), entry)
                    .is_none();
            }
            let kind = ReconcileKind::ThreadSnapshot(steer.thread_id.clone());
            changed |= self.schedule_reconciliation(&recovery_scope, kind);
        }
        changed
    }

    fn apply_reconciliation_reply(
        &mut self,
        reconcile: ReconcileRequest,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if let ReconcileKind::ThreadSnapshot(thread_id) = &reconcile.kind
            && self.removed_thread_ids.contains(thread_id)
        {
            return false;
        }
        match (reconcile.kind, result) {
            (ReconcileKind::Threads, Ok(BackendReply::Threads(threads))) => {
                if reconcile.order < self.thread_list_watermark
                    || !self
                        .reconcile_order_allows_resolution(&reconcile.scope_key, reconcile.order)
                {
                    return true;
                }
                let removed_thread_id = Self::thread_id_from_scope_key(&reconcile.scope_key)
                    .filter(|thread_id| !threads.iter().any(|thread| thread.id == *thread_id))
                    .map(str::to_owned);
                let _ = self.apply_threads_response(threads, reconcile.order);
                if let Some(thread_id) = removed_thread_id {
                    let _ = self.finish_thread_deleted(&thread_id);
                }
                let _ = self.resolve_reconcile_scope(&reconcile.scope_key);
                true
            }
            (
                ReconcileKind::ThreadSnapshot(thread_id),
                Ok(BackendReply::ThreadSnapshot(snapshot)),
            ) if snapshot.thread.id == thread_id => {
                let changed = self.apply_thread_snapshot_metadata(&snapshot, reconcile.order);
                let stale = self.snapshot_order_is_stale(&thread_id, reconcile.order)
                    || !self
                        .reconcile_order_allows_resolution(&reconcile.scope_key, reconcile.order);
                if stale {
                    if changed {
                        let _ = self.sync_draft_persistence();
                    }
                    return true;
                }
                if let Some(live) = self.turn_state.turn(&thread_id)
                    && live.final_status_applied()
                    && !live.stream_failed
                {
                    let has_matching_terminal = snapshot
                        .turns
                        .iter()
                        .any(|turn| turn.id == live.turn_id && turn.status != TurnStatus::Running);
                    if !has_matching_terminal {
                        if changed {
                            let _ = self.sync_draft_persistence();
                        }
                        return true;
                    }
                }
                // Uncertain attachment consumption happens inside
                // `install_snapshot`, so this reconciliation fetch and every
                // other authoritative snapshot path behave identically.
                self.install_snapshot(snapshot, reconcile.order, false);
                true
            }
            (kind, Ok(_)) => {
                let stale = match &kind {
                    ReconcileKind::Threads => reconcile.order < self.thread_list_watermark,
                    ReconcileKind::ThreadSnapshot(thread_id) => {
                        self.snapshot_order_is_stale(thread_id, reconcile.order)
                    }
                };
                if self.reconcile_blocked_scopes.contains(&reconcile.scope_key)
                    && !stale
                    && self.reconcile_order_allows_resolution(&reconcile.scope_key, reconcile.order)
                {
                    let message =
                        "Could not reconcile server state: unexpected response.".to_owned();
                    let _ = self.set_send_error(&reconcile.scope_key, message, None);
                }
                true
            }
            (kind, Err(error)) => {
                let stale = match &kind {
                    ReconcileKind::Threads => reconcile.order < self.thread_list_watermark,
                    ReconcileKind::ThreadSnapshot(thread_id) => {
                        self.snapshot_order_is_stale(thread_id, reconcile.order)
                    }
                };
                if self.reconcile_blocked_scopes.contains(&reconcile.scope_key)
                    && !stale
                    && self.reconcile_order_allows_resolution(&reconcile.scope_key, reconcile.order)
                {
                    let message = format!("Could not reconcile server state: {}", error.message);
                    let _ = self.set_send_error(&reconcile.scope_key, message, None);
                }
                true
            }
        }
    }

    /// Starts create-thread and open-turn requests for newly emitted submission intents.
    pub fn dispatch_pending_sends(&mut self) -> bool {
        let pending = std::mem::take(&mut self.submit_intents);
        let mut changed = false;
        for intent in pending {
            if self.startup_suppressed {
                continue;
            }
            if self.begin_send(&intent) {
                changed = true;
            }
        }
        changed
    }

    /// Opens queued steering submissions on the worker without touching the prior reader until
    /// the server accepts the steer.
    pub fn dispatch_pending_steers(&mut self) -> bool {
        let pending = std::mem::take(&mut self.steer_intents);
        let mut changed = false;
        for intent in pending {
            if self.startup_suppressed {
                continue;
            }
            if self.begin_steer(&intent) {
                changed = true;
            }
        }
        changed
    }

    fn begin_steer(&mut self, intent: &SteerIntent) -> bool {
        let mut changed = self.clear_send_error(&intent.draft_key);
        if intent.prompt.trim().is_empty() {
            self.pending_submissions.remove(&intent.submit_id);
            return changed;
        }
        if self.reconcile_blocked_for(&intent.draft_key, Some(&intent.thread_id)) {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new(
                        "Server state must be reconciled before another steering request.",
                    ),
                );
        }
        let origin = self
            .runtime
            .server_url()
            .unwrap_or(DEFAULT_SERVER_URL)
            .to_owned();
        if origin != intent.server_origin {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new(
                        "The selected server changed before the steer could be sent.",
                    ),
                );
        }
        let still_running = self.turn_state.turn(&intent.thread_id).is_some_and(|live| {
            live.turn_id == intent.expected_turn_id
                && live.status == TurnStatus::Running
                && !live.completion_received()
                && !live.final_status_applied()
        });
        if !still_running {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new("The turn is no longer running; steering was not sent."),
                );
        }
        if self.active_sends.values().any(|send| {
            send.draft_key == intent.draft_key
                || send.thread_id.as_deref() == Some(intent.thread_id.as_str())
        }) {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new("A message is already being sent in this conversation."),
                );
        }
        if self
            .active_steers
            .values()
            .any(|active| active.thread_id == intent.thread_id)
        {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new(
                        "A steering request is already in flight for this conversation.",
                    ),
                );
        }
        let start_seq = next_steer_sequence_base(self.runtime.stream_sequence(&intent.thread_id));
        let client_message_id = new_client_message_id();
        let request = build_steer_turn_request_from(
            &client_message_id,
            &intent.prompt,
            &intent.expected_turn_id,
            &intent.model_id,
            intent.verify,
            &intent.attachment_ids,
        );
        match self
            .runtime
            .request_open_steer(&intent.thread_id, start_seq, request)
        {
            Ok(request_id) => {
                self.active_steers.insert(
                    request_id,
                    ActiveSteer {
                        client_message_id,
                        submit_id: intent.submit_id,
                        draft_key: intent.draft_key.clone(),
                        project_id: intent.project_id.clone(),
                        thread_id: intent.thread_id.clone(),
                        expected_turn_id: intent.expected_turn_id.clone(),
                        prompt: intent.prompt.clone(),
                        model_id: intent.model_id.clone(),
                        verify: intent.verify,
                        start_seq,
                        navigation_seq: self.navigation_seq,
                        attachment_ids: intent.attachment_ids.clone(),
                        attachment_local_ids: intent.attachment_local_ids.clone(),
                        attachment_records: intent.attachment_records.clone(),
                        attachment_draft_key: intent.draft_key.clone(),
                    },
                );
            }
            Err(error) => {
                changed |= self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::from(error),
                );
            }
        }
        changed
    }

    fn begin_send(&mut self, intent: &SubmitIntent) -> bool {
        let mut changed = self.clear_send_error(&intent.draft_key);
        if intent.prompt.trim().is_empty() {
            self.pending_submissions.remove(&intent.submit_id);
            return changed;
        }
        if self.reconcile_blocked_for(&intent.draft_key, intent.thread_id.as_deref()) {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new(
                        "Server state must be reconciled before sending another message.",
                    ),
                );
        }
        if self.active_sends.values().any(|send| {
            send.draft_key == intent.draft_key
                || (intent.thread_id.is_some() && send.thread_id == intent.thread_id)
        }) {
            return changed
                | self.fail_submission(
                    intent.submit_id,
                    &intent.draft_key,
                    BackendError::new("A message is already being sent in this conversation."),
                );
        }
        let origin = self
            .runtime
            .server_url()
            .unwrap_or(DEFAULT_SERVER_URL)
            .to_owned();
        let send = ActiveSend {
            client_message_id: new_client_message_id(),
            submit_id: intent.submit_id,
            draft_key: intent.draft_key.clone(),
            project_id: intent.project_id.clone(),
            thread_id: intent.thread_id.clone(),
            prompt: intent.prompt.clone(),
            model_id: intent.model_id.clone(),
            verify: intent.verify,
            parent_turn_id: intent.parent_turn_id.clone(),
            stage: if intent.thread_id.is_some() {
                SendStage::OpeningTurn
            } else {
                SendStage::CreatingThread
            },
            navigation_seq: self.navigation_seq,
            attachment_ids: intent.attachment_ids.clone(),
            attachment_local_ids: intent.attachment_local_ids.clone(),
            attachment_records: intent.attachment_records.clone(),
            attachment_draft_key: intent.draft_key.clone(),
        };
        if origin != intent.server_origin {
            return self.fail_send_values(
                send,
                BackendError::new("The selected server changed before the message could be sent."),
            );
        }

        if let Some(thread_id) = intent.thread_id.as_deref() {
            if self.thread_is_busy(thread_id) {
                return changed
                    | self.fail_send_values(
                        send,
                        BackendError::new("A turn is already running in this conversation."),
                    );
            }
            let start_seq = self
                .runtime
                .stream_sequence(thread_id)
                .map_or(1, |seq| seq.saturating_add(1));
            let request = build_start_turn_request_from(&send);
            match self
                .runtime
                .request_open_turn(thread_id, start_seq, request)
            {
                Ok(request_id) => {
                    self.active_sends.insert(request_id, send);
                }
                Err(error) => {
                    changed |= self.fail_send_values(send, BackendError::from(error));
                }
            }
            return changed;
        }

        let request = build_create_thread_request(intent);
        match self.runtime.request_create_thread(request) {
            Ok(request_id) => {
                self.active_sends.insert(request_id, send);
            }
            Err(error) => {
                changed |= self.fail_send_values(send, BackendError::from(error));
            }
        }
        changed
    }

    fn thread_is_busy(&self, thread_id: &str) -> bool {
        self.comparison_active_for_thread(thread_id)
            || self.comparison_pending_for_thread(thread_id)
            || self
                .pending_reverts
                .values()
                .any(|target| target.thread_id == thread_id)
            || self
                .pending_deletes
                .values()
                .any(|target| target.thread_id == thread_id)
            || self
                .active_sends
                .values()
                .any(|send| send.thread_id.as_deref() == Some(thread_id))
            || self
                .active_steers
                .values()
                .any(|steer| steer.thread_id == thread_id)
            || self
                .steer_intents
                .iter()
                .any(|intent| intent.thread_id == thread_id)
            || self
                .active_streams
                .values()
                .any(|binding| binding.thread_id == thread_id)
            || self.turn_state.pending_turn(thread_id).is_some()
            || self.turn_state.turn(thread_id).is_some_and(|turn| {
                turn.status == TurnStatus::Running && !turn.final_status_applied()
            })
            || self
                .server_running_without_local_stream(thread_id)
                .is_some()
    }

    fn maybe_dispatch_completion_refreshes(&mut self) -> bool {
        let completed: Vec<(String, String)> = self
            .turn_state
            .turns()
            .iter()
            .filter(|(_, turn)| turn.final_status_applied())
            .map(|(thread_id, turn)| (thread_id.clone(), turn.turn_id.clone()))
            .collect();
        let mut changed = false;
        for (thread_id, turn_id) in completed {
            if self.removed_thread_ids.contains(&thread_id) {
                continue;
            }
            if self
                .completed_refresh_turns
                .get(&thread_id)
                .map(String::as_str)
                == Some(turn_id.as_str())
            {
                continue;
            }
            changed |= self.dispatch_snapshot_refresh(&thread_id, &turn_id, true);
        }
        changed
    }

    fn dispatch_snapshot_refresh(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        mark_completed: bool,
    ) -> bool {
        if self.removed_thread_ids.contains(thread_id) {
            return false;
        }
        if mark_completed {
            self.completed_refresh_turns
                .insert(thread_id.to_owned(), turn_id.to_owned());
        }
        let order = self.next_order();
        self.next_refresh_serial = self.next_refresh_serial.wrapping_add(1);
        let serial = self.next_refresh_serial;
        self.thread_refresh_serial
            .insert(thread_id.to_owned(), serial);
        match self.runtime.request_thread_snapshot(thread_id) {
            Ok(request_id) => {
                self.pending_snapshot_refreshes.insert(
                    request_id,
                    SnapshotRefresh {
                        thread_id: thread_id.to_owned(),
                        turn_id: turn_id.to_owned(),
                        serial,
                        order,
                    },
                );
                false
            }
            Err(error) => {
                let message = BackendError::from(error).message;
                let scope = self.thread_scope_key(thread_id);
                let changed =
                    self.set_send_error(&scope, message.clone(), Some(turn_id.to_owned()));
                if self.comparison.open
                    && self.comparison.thread_id.as_deref() == Some(thread_id)
                    && self.comparison.outcome == ComparisonOutcome::AwaitingSnapshot
                    && self.comparison.candidate_turn_id.as_deref() == Some(turn_id)
                {
                    self.comparison.outcome = ComparisonOutcome::RestoreFailed;
                    self.comparison.error = Some(format!(
                        "Could not refresh the comparison snapshot: {message}. Retry restore or close the comparison."
                    ));
                    return true;
                }
                if self.selected_thread_id.as_deref() == Some(thread_id) {
                    return changed;
                }
                false
            }
        }
    }

    /// Cancels and retires only active stream bindings owned by the exact thread turn.
    fn retire_turn_streams(
        &mut self,
        thread_id: &str,
        turn_id: &str,
        saved_status: Option<TurnStatus>,
    ) -> bool {
        let stale: Vec<RequestId> = self
            .active_streams
            .iter()
            .filter(|(_, binding)| {
                binding.thread_id == thread_id && binding.turn_id.as_deref() == Some(turn_id)
            })
            .map(|(request_id, _)| *request_id)
            .collect();
        let mut changed = false;
        for request_id in stale {
            self.active_streams.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
            // A saved snapshot can retire a comparison reader before its StreamClosed packet is
            // applied (for example, the completion refresh racing the reader EOF). Settle the
            // comparison state here so the runner never remains stuck streaming/busy without a
            // readable live turn or an active request id.
            if self.comparison.request_id == Some(request_id)
                && self.comparison.open
                && self.comparison.thread_id.as_deref() == Some(thread_id)
            {
                self.comparison.request_id = None;
                if matches!(
                    self.comparison.phase,
                    ComparisonPhase::Starting | ComparisonPhase::Streaming
                ) {
                    if saved_status == Some(TurnStatus::Completed) {
                        self.comparison.phase = ComparisonPhase::Completed;
                        self.comparison.error = None;
                    } else {
                        self.comparison.phase = ComparisonPhase::Failed;
                    }
                    self.comparison.outcome =
                        if self.comparison.candidate_turn_id.is_some() || !turn_id.is_empty() {
                            ComparisonOutcome::AwaitingSnapshot
                        } else {
                            ComparisonOutcome::None
                        };
                    self.comparison.revert_request_id = None;
                }
                self.comparison.candidate_turn_id = Some(turn_id.to_owned());
            }
            changed = true;
        }
        changed
    }

    fn apply_thread_snapshot_refresh(
        &mut self,
        refresh: SnapshotRefresh,
        snapshot: ThreadSnapshot,
    ) -> bool {
        if self.removed_thread_ids.contains(&refresh.thread_id)
            || self.removed_thread_ids.contains(&snapshot.thread.id)
        {
            return false;
        }
        if snapshot.thread.id != refresh.thread_id {
            return false;
        }
        if self.thread_refresh_serial.get(&refresh.thread_id).copied() != Some(refresh.serial) {
            return false;
        }
        if self.snapshot_order_is_stale(&refresh.thread_id, refresh.order) {
            return false;
        }
        if let Some(live) = self.turn_state.turn(&refresh.thread_id)
            && live.turn_id != refresh.turn_id
        {
            // A newer live turn owns the thread now; this refresh is stale.
            return false;
        }
        let Some(persisted) = snapshot
            .turns
            .iter()
            .find(|turn| turn.id == refresh.turn_id)
        else {
            // A comparison candidate stream can die before the server persisted its turn. The
            // refresh is still authoritative for settling the comparison: the original branch
            // remains active and the comparison must not stay wedged in AwaitingSnapshot.
            if self.comparison.open
                && self.comparison.thread_id.as_deref() == Some(refresh.thread_id.as_str())
                && self.comparison.outcome == ComparisonOutcome::AwaitingSnapshot
                && self.comparison.candidate_turn_id.as_deref() == Some(refresh.turn_id.as_str())
            {
                self.comparison.outcome = ComparisonOutcome::Restored;
                return true;
            }
            // Delayed snapshot without the completed turn must not erase the live answer.
            return false;
        };
        // EOF finalizes local rendering only. The server may still own this turn.
        if persisted.status == TurnStatus::Running
            && !self
                .turn_state
                .turn(&refresh.thread_id)
                .is_some_and(|live| live.stream_failed)
        {
            return false;
        }
        self.install_snapshot(snapshot, refresh.order, false)
    }

    fn apply_thread_snapshot_refresh_error(
        &mut self,
        refresh: SnapshotRefresh,
        error: BackendError,
    ) -> bool {
        if self.thread_refresh_serial.get(&refresh.thread_id).copied() != Some(refresh.serial)
            || self.snapshot_order_is_stale(&refresh.thread_id, refresh.order)
        {
            return false;
        }
        if self.comparison.open
            && self.comparison.thread_id.as_deref() == Some(refresh.thread_id.as_str())
            && self.comparison.outcome == ComparisonOutcome::AwaitingSnapshot
            && self.comparison.candidate_turn_id.as_deref() == Some(refresh.turn_id.as_str())
        {
            self.comparison.outcome = ComparisonOutcome::RestoreFailed;
            self.comparison.error = Some(format!(
                "Could not refresh the completed candidate snapshot: {}. Retry restore to reconcile the original branch.",
                error.message
            ));
            return true;
        }
        // Keep the completed live answer visible; a later selection still reloads the snapshot.
        false
    }

    fn sync_turn_thread_flags(&mut self) {
        let mut running = HashSet::new();
        let mut awaiting = HashSet::new();
        for (thread_id, turn) in self.turn_state.turns() {
            if turn.status == TurnStatus::Running {
                running.insert(thread_id.clone());
            }
            if turn.has_pending_approvals() {
                awaiting.insert(thread_id.clone());
            }
        }
        for thread_id in self.turn_state.pending_turns().keys() {
            running.insert(thread_id.clone());
        }
        self.running_thread_ids = running;
        self.awaiting_approval_thread_ids = awaiting;
    }

    fn apply_resource_error(&mut self, kind: ResourceKind, error: BackendError) -> bool {
        let mut changed = self.last_error.as_ref() != Some(&error);
        self.last_error = Some(error.clone());
        let next_status = LoadState::Failed(error.clone());
        match kind {
            ResourceKind::Health => {
                changed |= self.health.is_some();
                self.health = None;
                changed |= self.health_status != next_status;
                self.health_status = next_status;
                let next_connection = ConnectionStatus::Error(error);
                changed |= self.connection_status != next_connection;
                self.connection_status = next_connection;
            }
            ResourceKind::Catalog => {
                changed |= self.catalog_status != next_status;
                self.catalog_status = next_status;
            }
            ResourceKind::Projects => {
                changed |= self.projects_status != next_status;
                self.projects_status = next_status;
            }
            ResourceKind::Threads => {
                changed |= self.threads_status != next_status;
                self.threads_status = next_status;
            }
            ResourceKind::ThreadSnapshot => {
                changed |= self.snapshot_status != next_status;
                self.snapshot_status = next_status;
            }
        }
        changed
    }

    fn apply_thread_snapshot(
        &mut self,
        pending: Option<&PendingRequest>,
        snapshot: ThreadSnapshot,
    ) -> bool {
        let thread_id = snapshot.thread.id.clone();
        if self.removed_thread_ids.contains(&thread_id) {
            return false;
        }
        let request_order = pending.map_or(0, |item| item.dispatch_order);
        let mut changed = false;
        if pending.is_some_and(|item| {
            item.kind == ResourceKind::ThreadSnapshot
                && item.thread_id.as_deref() == Some(thread_id.as_str())
        }) {
            changed |= self.apply_thread_snapshot_metadata(&snapshot, request_order);
            if changed {
                changed |= self.sync_draft_persistence();
            }
        }
        let accepted = pending.is_some_and(|item| {
            item.kind == ResourceKind::ThreadSnapshot
                && item.thread_id.as_deref() == Some(thread_id.as_str())
                && item.snapshot_token == self.thread_selection_seq
        }) && self.selected_thread_id.as_deref() == Some(thread_id.as_str());
        if !accepted {
            return changed;
        }
        if self.snapshot_order_is_stale(&thread_id, request_order) {
            // An older selection snapshot cannot replace a newer reconciled snapshot.
            return changed;
        }
        if let Some(live) = self.turn_state.turn(&thread_id)
            && live.completion_received()
            && !live.stream_failed
            && snapshot
                .turns
                .iter()
                .any(|turn| turn.id == live.turn_id && turn.status == TurnStatus::Running)
        {
            // A stale running snapshot cannot replace a newer terminal live turn.
            return changed;
        }
        changed | self.install_snapshot(snapshot, request_order, true)
    }

    fn apply_snapshot_error(
        &mut self,
        pending: Option<&PendingRequest>,
        error: BackendError,
    ) -> bool {
        let Some(item) = pending else {
            return false;
        };
        if item
            .thread_id
            .as_deref()
            .is_some_and(|thread_id| self.removed_thread_ids.contains(thread_id))
        {
            return false;
        }
        let accepted = item.kind == ResourceKind::ThreadSnapshot
            && item.thread_id.as_deref() == self.selected_thread_id.as_deref()
            && item.snapshot_token == self.thread_selection_seq;
        if !accepted {
            return false;
        }
        if let Some(thread_id) = item.thread_id.as_deref()
            && self.snapshot_order_is_stale(thread_id, item.dispatch_order)
        {
            return false;
        }
        let next_status = LoadState::Failed(error);
        let changed = self.snapshot_status != next_status;
        self.snapshot_status = next_status;
        changed
    }

    fn set_resource_status(&mut self, kind: ResourceKind, status: LoadState) {
        match kind {
            ResourceKind::Health => self.health_status = status,
            ResourceKind::Catalog => self.catalog_status = status,
            ResourceKind::Projects => self.projects_status = status,
            ResourceKind::Threads => self.threads_status = status,
            ResourceKind::ThreadSnapshot => self.snapshot_status = status,
        }
    }

    pub fn resource_status(&self, kind: ResourceKind) -> &LoadState {
        match kind {
            ResourceKind::Health => &self.health_status,
            ResourceKind::Catalog => &self.catalog_status,
            ResourceKind::Projects => &self.projects_status,
            ResourceKind::Threads => &self.threads_status,
            ResourceKind::ThreadSnapshot => &self.snapshot_status,
        }
    }

    /// Returns the stable server-scoped draft key for the current thread or local new chat.
    pub fn draft_key(&self) -> String {
        draft_key_for(
            self.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL),
            self.selected_thread_id.as_deref(),
            self.selected_project_id.as_deref(),
        )
    }

    /// Stable scope identity for the active conversation/project timeline.
    pub fn timeline_scope(&self) -> String {
        self.draft_key()
    }

    /// Stable element key for the active conversation's timeline scroll viewport.
    pub fn timeline_scroll_key(&self) -> String {
        crate::views::timeline::scroll_key_for_scope(&self.timeline_scope())
    }

    /// Single staging path for native picker selections and drop-target files
    /// (task 07.02). Each path gets a fresh local ID bound to the current
    /// draft scope before any asynchronous read; directories, unavailable
    /// paths and files over the 20 MiB server cap become error entries and
    /// never reach a worker. Valid files are read and uploaded on a worker.
    /// Returns whether visible state changed. Picker cancellation never
    /// reaches this method (the dialog callback is a no-op for `Ok(None)`).
    pub fn accept_attachment_files(&mut self, paths: &[std::path::PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        let draft_key = self.draft_key();
        let thread_id = self.selected_thread_id.clone();
        let mut changed = false;
        for path in paths {
            self.next_local_attachment_id = self.next_local_attachment_id.saturating_add(1);
            let local_id = format!("local-att-{}", self.next_local_attachment_id);
            let filename = filename_for_path(path);
            let (status, size_bytes, error) = match validate_attachment_path(path) {
                Ok(size) => (AttachmentStageStatus::Uploading, size, None),
                Err(message) => (AttachmentStageStatus::Error, 0, Some(message)),
            };
            let entry = StagedAttachment {
                local_id: local_id.clone(),
                draft_key: draft_key.clone(),
                thread_id: thread_id.clone(),
                path: path.clone(),
                filename,
                mime_type: mime_type_for_path(path).to_owned(),
                size_bytes,
                status,
                record: None,
                error,
                removing: false,
                delete_error: None,
            };
            let dispatch = entry.status == AttachmentStageStatus::Uploading;
            self.staged_attachments
                .entry(draft_key.clone())
                .or_default()
                .push(entry);
            changed = true;
            if dispatch {
                match self.runtime.request_upload_attachment(
                    &local_id,
                    thread_id.as_deref(),
                    path.clone(),
                ) {
                    Ok(request_id) => {
                        self.pending_uploads.insert(
                            request_id,
                            UploadTarget {
                                local_id: local_id.clone(),
                                draft_key: draft_key.clone(),
                            },
                        );
                    }
                    Err(error) => {
                        let message = format!(
                            "Could not start upload: {}",
                            BackendError::from(error).message
                        );
                        if let Some(staged) =
                            self.staged_attachments
                                .get_mut(&draft_key)
                                .and_then(|entries| {
                                    entries.iter_mut().find(|item| item.local_id == local_id)
                                })
                        {
                            staged.status = AttachmentStageStatus::Error;
                            staged.error = Some(message);
                        }
                    }
                }
            }
        }
        changed
    }

    /// Staged attachments bound to the currently selected draft scope.
    pub fn staged_attachments_for_current_scope(&self) -> &[StagedAttachment] {
        self.staged_attachments
            .get(&self.draft_key())
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// True while any attachment in the current scope is still uploading.
    pub fn has_uploading_attachments_for_current_scope(&self) -> bool {
        self.staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Uploading)
    }

    /// True while any attachment in the current scope is unresolved: still
    /// uploading, or a removal whose server reply is still in flight. Failed
    /// uploads are resolved as errors (retryable/removable) and do not block
    /// submit, matching the web composer gate.
    pub fn has_unresolved_attachments_for_current_scope(&self) -> bool {
        self.staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Uploading || entry.removing)
    }

    /// Freezes the sendable ready attachments of `draft_key` for one
    /// submission to `target_thread_id` (task 07.04). Called once at submit
    /// time; later uploads never join an in-flight snapshot.
    pub fn submission_attachment_snapshot(
        &self,
        draft_key: &str,
        target_thread_id: Option<&str>,
    ) -> AttachmentSubmissionSnapshot {
        let empty: &[StagedAttachment] = &[];
        let entries = self
            .staged_attachments
            .get(draft_key)
            .map_or(empty, Vec::as_slice);
        snapshot_ready_attachments(entries, target_thread_id)
    }

    /// Snapshot for the currently selected composer scope/thread.
    pub fn current_scope_attachment_snapshot(&self) -> AttachmentSubmissionSnapshot {
        self.submission_attachment_snapshot(&self.draft_key(), self.selected_thread_id.as_deref())
    }

    /// Removes exactly the chips named by an accepted submission snapshot
    /// from any of `scopes` (the pre-migration scope first, then the current
    /// one). Chips staged or uploaded after the snapshot are untouched, and
    /// a server ID is never consumed twice because its chip is gone.
    pub fn consume_accepted_attachments(
        &mut self,
        scopes: &[String],
        local_ids: &[String],
    ) -> bool {
        if local_ids.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut previous: Option<&str> = None;
        for scope in scopes {
            if previous == Some(scope.as_str()) {
                continue;
            }
            previous = Some(scope.as_str());
            if let Some(entries) = self.staged_attachments.get_mut(scope) {
                let before = entries.len();
                entries.retain(|entry| !local_ids.contains(&entry.local_id));
                changed |= entries.len() != before;
            }
        }
        changed
    }

    fn staged_entry_mut(
        &mut self,
        draft_key: &str,
        local_id: &str,
    ) -> Option<&mut StagedAttachment> {
        self.staged_attachments
            .get_mut(draft_key)
            .and_then(|entries| entries.iter_mut().find(|item| item.local_id == local_id))
    }

    /// Re-uploads one failed chip in the current scope. The path is
    /// re-validated first, so a file deleted or grown past the cap since
    /// staging stays an error and never reaches a worker. Ready/uploading
    /// chips and chips from other scopes are untouched.
    pub fn retry_staged_attachment(&mut self, local_id: &str) -> bool {
        let draft_key = self.draft_key();
        let Some(entry) = self.staged_entry_mut(&draft_key, local_id) else {
            return false;
        };
        if entry.status != AttachmentStageStatus::Error || entry.removing {
            return false;
        }
        let path = entry.path.clone();
        let thread_id = entry.thread_id.clone();
        match validate_attachment_path(&path) {
            Err(message) => {
                entry.error = Some(message);
                entry.delete_error = None;
                true
            }
            Ok(size) => {
                entry.status = AttachmentStageStatus::Uploading;
                entry.size_bytes = size;
                entry.record = None;
                entry.error = None;
                entry.delete_error = None;
                match self
                    .runtime
                    .request_upload_attachment(local_id, thread_id.as_deref(), path)
                {
                    Ok(request_id) => {
                        self.pending_uploads.insert(
                            request_id,
                            UploadTarget {
                                local_id: local_id.to_owned(),
                                draft_key,
                            },
                        );
                        true
                    }
                    Err(error) => {
                        let message = format!(
                            "Could not start upload: {}",
                            BackendError::from(error).message
                        );
                        if let Some(entry) = self.staged_entry_mut(&draft_key, local_id) {
                            entry.status = AttachmentStageStatus::Error;
                            entry.error = Some(message);
                        }
                        true
                    }
                }
            }
        }
    }

    /// Removes one chip from the current scope (task 07.03).
    ///
    /// Ready, unlinked records stay visible as `Removing…` until the API
    /// `DELETE` reply lands: a linked-file 409 or a failed cleanup keeps the
    /// chip with a visible removal error instead of silently dropping it.
    /// A record already committed to a turn is never sent to `DELETE`.
    /// Uploading/error chips have no server record yet and are removed
    /// locally at once; for an uploading chip the pending-upload mapping is
    /// deliberately kept so a delayed success can still issue the cleanup
    /// for the record the server created (see `apply_upload_reply`).
    pub fn remove_staged_attachment(&mut self, local_id: &str) -> bool {
        let draft_key = self.draft_key();
        let Some(entry) = self.staged_attachments.get(&draft_key).and_then(|entries| {
            entries
                .iter()
                .find(|item| item.local_id == local_id)
                .cloned()
        }) else {
            return false;
        };
        if entry.removing {
            return false;
        }
        let Some(record) = entry.record.clone() else {
            if let Some(entries) = self.staged_attachments.get_mut(&draft_key) {
                entries.retain(|item| item.local_id != local_id);
            }
            return true;
        };
        if record.turn_id.is_some() {
            let message = "Already linked to a turn; it cannot be removed".to_owned();
            let Some(entry) = self.staged_entry_mut(&draft_key, local_id) else {
                return false;
            };
            if entry.delete_error.as_ref() == Some(&message) {
                return false;
            }
            entry.delete_error = Some(message);
            return true;
        }
        if self.attachment_cleanup_issued.contains(&record.id) {
            // The single allowed cleanup was already sent for this ID
            // (delayed reply, 409 or another failure): never toggle the chip
            // into `Removing…` without an in-flight request, or it would be
            // stuck until reconnect. Keep the chip and its last error.
            return false;
        }
        if let Some(entry) = self.staged_entry_mut(&draft_key, local_id) {
            entry.removing = true;
            entry.delete_error = None;
        }
        self.issue_attachment_cleanup(
            &record.id,
            AttachmentDeleteTarget {
                local_id: Some(local_id.to_owned()),
                draft_key: Some(draft_key),
                attachment_id: record.id.clone(),
            },
        )
    }

    /// Issues the single allowed `DELETE` cleanup for one server ID.
    /// Returns whether visible/bookkeeping state changed. An ID already in
    /// `attachment_cleanup_issued` never issues a second automatic cleanup,
    /// whatever the earlier outcome was.
    fn issue_attachment_cleanup(
        &mut self,
        attachment_id: &str,
        target: AttachmentDeleteTarget,
    ) -> bool {
        if self.attachment_cleanup_issued.contains(attachment_id) {
            return false;
        }
        match self.runtime.request_delete_attachment(attachment_id) {
            Ok(request_id) => {
                self.attachment_cleanup_issued
                    .insert(attachment_id.to_owned());
                self.pending_attachment_deletes.insert(request_id, target);
                true
            }
            Err(error) => {
                // Nothing was sent, so the ID is not marked issued; surface
                // the failure on the chip (or in the failure log when the
                // chip is already gone) instead of dropping the record.
                let message = format!("Could not remove: {}", BackendError::from(error).message);
                match (&target.draft_key, &target.local_id) {
                    (Some(draft_key), Some(local_id)) => {
                        if let Some(entry) = self.staged_entry_mut(draft_key, local_id) {
                            entry.removing = false;
                            entry.delete_error = Some(message);
                            return true;
                        }
                        false
                    }
                    _ => {
                        self.attachment_cleanup_failures
                            .insert(attachment_id.to_owned(), message);
                        true
                    }
                }
            }
        }
    }

    /// Explicitly downloads one saved attachment's bytes (task 07.04).
    /// Rendering never fetches bytes; only this action (the saved-attachment
    /// Download button) issues a request. Duplicate presses while one is in
    /// flight are ignored.
    pub fn request_attachment_download(&mut self, attachment_id: &str) -> bool {
        if attachment_id.trim().is_empty()
            || self
                .pending_attachment_downloads
                .values()
                .any(|pending| pending == attachment_id)
        {
            return false;
        }
        match self.runtime.request_download_attachment(attachment_id) {
            Ok(request_id) => {
                self.pending_attachment_downloads
                    .insert(request_id, attachment_id.to_owned());
                self.attachment_download_errors.remove(attachment_id);
                true
            }
            Err(error) => {
                self.attachment_download_errors.insert(
                    attachment_id.to_owned(),
                    format!("Could not download: {}", BackendError::from(error).message),
                );
                true
            }
        }
    }

    /// True while an explicit download for `attachment_id` is in flight.
    pub fn attachment_download_pending(&self, attachment_id: &str) -> bool {
        self.pending_attachment_downloads
            .values()
            .any(|pending| pending == attachment_id)
    }

    fn apply_attachment_download_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(attachment_id) = self.pending_attachment_downloads.remove(&request_id) else {
            return false;
        };
        match result {
            Ok(BackendReply::AttachmentDownloaded {
                attachment_id: replied_id,
                download,
            }) if replied_id == attachment_id => {
                self.downloaded_attachments
                    .insert(attachment_id.clone(), download.bytes);
                self.attachment_download_errors.remove(&attachment_id);
                true
            }
            Ok(_) => false,
            Err(error) => {
                let message = if error.is_http_status(404) {
                    "Attachment content is missing".to_owned()
                } else {
                    format!("Could not download: {}", error.message)
                };
                let changed = self.attachment_download_errors.get(&attachment_id) != Some(&message);
                self.attachment_download_errors
                    .insert(attachment_id, message);
                changed
            }
        }
    }

    /// Handles the save-dialog answer for an artifact export request.
    ///
    /// Cancellation is a no-op; a chosen path is validated and dispatched as a
    /// worker write; dialog failures become scoped card errors.
    pub fn apply_export_dialog_answer(
        &mut self,
        scope_key: String,
        format: ExportFormat,
        bytes: Vec<u8>,
        result: rune::FileDialogResult,
    ) -> bool {
        match result {
            Ok(None) => false,
            Ok(Some(path)) => self.start_export_write(scope_key, format, path, bytes, false),
            Err(error) => {
                let message = format!("Could not open save dialog: {error}");
                self.export_statuses
                    .insert(scope_key, ExportStatus::Failed(message));
                true
            }
        }
    }

    /// Validates a chosen path and dispatches one worker export write.
    pub fn start_export_write(
        &mut self,
        scope_key: String,
        format: ExportFormat,
        path: std::path::PathBuf,
        bytes: Vec<u8>,
        overwrite: bool,
    ) -> bool {
        if let Err(reason) = validate_export_path(&path) {
            self.export_statuses.insert(
                scope_key,
                ExportStatus::Failed(format!("Invalid export filename: {reason}")),
            );
            return true;
        }
        let filename = export_file_name(&path);
        match self
            .runtime
            .request_write_export(path.clone(), bytes.clone(), overwrite)
        {
            Ok(request_id) => {
                self.pending_exports.insert(
                    request_id,
                    PendingExport {
                        scope_key: scope_key.clone(),
                        format,
                        path,
                        bytes,
                        overwrite,
                    },
                );
                self.export_statuses
                    .insert(scope_key, ExportStatus::Writing { filename });
                true
            }
            Err(error) => {
                self.export_statuses.insert(
                    scope_key,
                    ExportStatus::Failed(format!("Could not export: {error}")),
                );
                true
            }
        }
    }

    /// Explicitly confirms overwriting an existing file for one card action.
    pub fn confirm_export_overwrite(&mut self, scope_key: &str) -> bool {
        let Some(ExportStatus::NeedsOverwrite {
            format,
            path,
            bytes,
            ..
        }) = self.export_statuses.get(scope_key).cloned()
        else {
            return false;
        };
        self.export_statuses.remove(scope_key);
        self.start_export_write(scope_key.to_owned(), format, path, bytes, true)
    }

    /// Cancels a pending overwrite confirmation without touching the file.
    pub fn cancel_export_overwrite(&mut self, scope_key: &str) -> bool {
        if matches!(
            self.export_statuses.get(scope_key),
            Some(ExportStatus::NeedsOverwrite { .. })
        ) {
            self.export_statuses.remove(scope_key);
            true
        } else {
            false
        }
    }

    fn apply_export_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(pending) = self.pending_exports.remove(&request_id) else {
            return false;
        };
        let PendingExport {
            scope_key,
            format,
            path,
            bytes,
            overwrite,
        } = pending;
        let filename = export_file_name(&path);
        match result {
            Ok(BackendReply::ExportWritten {
                path: replied_path,
                bytes_written,
            }) if replied_path == path => {
                self.export_statuses.insert(
                    scope_key,
                    ExportStatus::Written {
                        filename,
                        bytes: bytes_written,
                    },
                );
                true
            }
            Ok(BackendReply::ExportConflict { path: replied_path })
                if replied_path == path && !overwrite =>
            {
                self.export_statuses.insert(
                    scope_key,
                    ExportStatus::NeedsOverwrite {
                        filename,
                        format,
                        path,
                        bytes,
                    },
                );
                true
            }
            Ok(BackendReply::ExportConflict { .. }) => {
                self.export_statuses.insert(
                    scope_key,
                    ExportStatus::Failed("Could not overwrite the existing file".to_owned()),
                );
                true
            }
            Ok(_) => {
                self.export_statuses.insert(
                    scope_key,
                    ExportStatus::Failed("Unexpected export response".to_owned()),
                );
                true
            }
            Err(error) => {
                self.export_statuses.insert(
                    scope_key,
                    ExportStatus::Failed(format!("Could not export: {}", error.message)),
                );
                true
            }
        }
    }

    fn remove_staged_chip(&mut self, draft_key: &str, local_id: &str) -> bool {
        let Some(entries) = self.staged_attachments.get_mut(draft_key) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|item| item.local_id != local_id);
        entries.len() != before
    }

    /// Applies one removal reply. Success (including a 404: the record is
    /// already gone) retires the chip; a 409 keeps the chip with an explicit
    /// linked-file error; any other failure keeps the chip with a removal
    /// error. Failures for chips already removed locally are logged in
    /// `attachment_cleanup_failures` and never resurrect a chip.
    fn apply_attachment_delete_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_attachment_deletes.remove(&request_id) else {
            return false;
        };
        match result {
            Ok(BackendReply::AttachmentDeleted { attachment_id })
                if attachment_id == target.attachment_id =>
            {
                match (&target.draft_key, &target.local_id) {
                    (Some(draft_key), Some(local_id)) => {
                        self.remove_staged_chip(draft_key, local_id)
                    }
                    _ => true,
                }
            }
            Ok(_) => false,
            Err(error) => {
                if error.is_http_status(404) {
                    return match (&target.draft_key, &target.local_id) {
                        (Some(draft_key), Some(local_id)) => {
                            self.remove_staged_chip(draft_key, local_id)
                        }
                        _ => true,
                    };
                }
                let message = if error.is_http_status(409) {
                    "Already linked to a turn; it cannot be removed".to_owned()
                } else {
                    format!("Could not remove: {}", error.message)
                };
                match (&target.draft_key, &target.local_id) {
                    (Some(draft_key), Some(local_id)) => {
                        let Some(entry) = self.staged_entry_mut(draft_key, local_id) else {
                            self.attachment_cleanup_failures
                                .insert(target.attachment_id.clone(), message);
                            return true;
                        };
                        entry.removing = false;
                        entry.delete_error = Some(message);
                        true
                    }
                    _ => {
                        self.attachment_cleanup_failures
                            .insert(target.attachment_id.clone(), message);
                        true
                    }
                }
            }
        }
    }

    /// Applies one upload reply to the entry captured in its `UploadTarget`,
    /// even if the user has since switched conversations (the entry stays in
    /// its original scope and only renders when that scope is selected again).
    /// A delayed success for a chip removed locally while uploading issues
    /// the one allowed cleanup for the new server record instead of
    /// resurrecting the chip; a linked record is never deleted.
    fn apply_upload_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_uploads.remove(&request_id) else {
            return false;
        };
        let present = self
            .staged_attachments
            .get(&target.draft_key)
            .is_some_and(|entries| entries.iter().any(|item| item.local_id == target.local_id));
        if !present {
            if let Ok(BackendReply::AttachmentUploaded { local_id, record }) = result
                && local_id == target.local_id
            {
                if record.turn_id.is_some() {
                    self.attachment_cleanup_failures.insert(
                        record.id,
                        "Already linked to a turn; it cannot be removed".to_owned(),
                    );
                    return true;
                }
                let attachment_id = record.id.clone();
                return self.issue_attachment_cleanup(
                    &attachment_id,
                    AttachmentDeleteTarget {
                        local_id: None,
                        draft_key: None,
                        attachment_id: attachment_id.clone(),
                    },
                );
            }
            return false;
        }
        let Some(staged) = self.staged_entry_mut(&target.draft_key, &target.local_id) else {
            return false;
        };
        if staged.status != AttachmentStageStatus::Uploading {
            return false;
        }
        match result {
            Ok(BackendReply::AttachmentUploaded { local_id, record })
                if local_id == target.local_id =>
            {
                staged.size_bytes = record.size_bytes;
                staged.record = Some(record);
                staged.status = AttachmentStageStatus::Ready;
                staged.error = None;
                staged.delete_error = None;
                true
            }
            Ok(_) => false,
            Err(error) => {
                staged.status = AttachmentStageStatus::Error;
                staged.error = Some(error.message);
                true
            }
        }
    }

    fn effective_incognito_scope(&self, key: &str) -> bool {
        self.local_incognito_scopes.contains(key) || self.server_incognito_scopes.contains(key)
    }

    fn refresh_effective_incognito(&mut self, key: &str) -> bool {
        if self.effective_incognito_scope(key) {
            self.incognito_scopes.insert(key.to_owned())
        } else {
            self.incognito_scopes.remove(key)
        }
    }

    fn scope_is_thread_key(key: &str) -> bool {
        Self::thread_id_from_scope_key(key).is_some()
    }

    fn thread_id_from_scope_key(key: &str) -> Option<&str> {
        key.split_once('|')
            .and_then(|(_, rest)| rest.strip_prefix("thread:"))
    }

    fn scope_is_unresolved(&self, key: &str) -> bool {
        self.unresolved_thread_scopes.contains(key)
            || (Self::scope_is_thread_key(key)
                && !self.effective_incognito_scope(key)
                && !matches!(
                    self.thread_memory_modes.get(key),
                    Some((ThreadMemoryMode::Full | ThreadMemoryMode::ReadOnly, _))
                ))
    }

    fn scope_persistence_allowed(&self, key: &str) -> bool {
        !self.effective_incognito_scope(key) && !self.scope_is_unresolved(key)
    }

    fn remove_loaded_incognito_draft(&mut self, key: &str) -> bool {
        if self.session_draft_scopes.contains(key) {
            return false;
        }
        let mut changed = self.scoped_drafts.remove(key).is_some();
        if self.draft_key() == key && !self.draft.text.is_empty() {
            self.draft.replace_text("");
            changed = true;
        }
        changed
    }

    fn record_thread_memory_mode(
        &mut self,
        key: &str,
        mode: ThreadMemoryMode,
        order: u64,
        resolved: bool,
    ) -> bool {
        if let Some((_, existing_order)) = self.thread_memory_modes.get(key)
            && order < *existing_order
        {
            return false;
        }
        let mut changed = false;
        let previous = self
            .thread_memory_modes
            .insert(key.to_owned(), (mode, order));
        if previous.map(|(mode, _)| mode) != Some(mode) {
            changed = true;
        }
        if mode == ThreadMemoryMode::Incognito {
            if self.server_incognito_scopes.insert(key.to_owned()) {
                changed = true;
            }
            changed |= self.remove_loaded_incognito_draft(key);
        } else if self.server_incognito_scopes.remove(key) {
            changed = true;
        }
        if resolved && self.unresolved_thread_scopes.remove(key) {
            changed = true;
        }
        if self.refresh_effective_incognito(key) {
            changed = true;
        }
        changed
    }

    /// Applies server-provided thread memory modes to draft persistence. Incognito thread scopes
    /// are memory-only and any persisted copy is removed; unknown scopes stay fail-closed until a
    /// snapshot resolves their mode. Explicit local protection is tracked separately.
    fn apply_thread_incognito_metadata(
        &mut self,
        threads: &[ThreadSummary],
        order: u64,
        resolved: bool,
    ) -> bool {
        let origin = self
            .runtime
            .server_url()
            .unwrap_or(DEFAULT_SERVER_URL)
            .to_owned();
        let mut changed = false;
        for thread in threads {
            let key = draft_key_for(&origin, Some(&thread.id), thread.project_id.as_deref());
            changed |= self.record_thread_memory_mode(&key, thread.memory_mode, order, resolved);
        }
        changed
    }

    fn apply_thread_snapshot_metadata(&mut self, snapshot: &ThreadSnapshot, order: u64) -> bool {
        self.apply_thread_incognito_metadata(std::slice::from_ref(&snapshot.thread), order, true)
    }

    /// Resolves a selected thread's memory mode from an already-ready snapshot when tests or
    /// callers install snapshots directly; production snapshot application already records it.
    /// Reads only the thread header/mode and never clones the conversation snapshot.
    fn observe_selected_thread_metadata(&mut self) -> bool {
        let Some(thread_id) = self.selected_thread_id.as_deref() else {
            return false;
        };
        if self.snapshot_status != LoadState::Ready {
            return false;
        }
        let Some(mode) = self
            .selected_snapshot
            .as_ref()
            .filter(|snapshot| snapshot.thread.id == thread_id)
            .map(|snapshot| snapshot.thread.memory_mode)
        else {
            return false;
        };
        let key = draft_key_for(
            self.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL),
            Some(thread_id),
            None,
        );
        let needs_resolution = self.unresolved_thread_scopes.contains(&key)
            || !self.thread_memory_modes.contains_key(&key);
        if !needs_resolution {
            return false;
        }
        let snapshot_order = self.selected_snapshot_order;
        if let Some((existing_mode, existing_order)) = self.thread_memory_modes.get(&key).copied()
            && existing_order > snapshot_order
        {
            if existing_mode != mode {
                // Newer server metadata already won; observing an older installed snapshot cannot
                // assign itself a new order and override it.
                return false;
            }
            let mut changed = self.unresolved_thread_scopes.remove(&key);
            if mode == ThreadMemoryMode::Incognito {
                changed |= self.remove_loaded_incognito_draft(&key);
            }
            return changed;
        }
        self.record_thread_memory_mode(&key, mode, snapshot_order, true)
    }

    fn record_turn_terminals(&mut self) {
        let terminal: Vec<(String, String)> = self
            .turn_state
            .turns()
            .iter()
            .filter(|(_, turn)| turn.final_status_applied())
            .map(|(thread_id, turn)| (thread_id.clone(), turn.turn_id.clone()))
            .collect();
        for (thread_id, turn_id) in terminal {
            let already = self
                .turn_terminal_orders
                .get(&thread_id)
                .is_some_and(|(recorded, _)| *recorded == turn_id);
            if !already {
                let order = self.next_order();
                self.turn_terminal_orders
                    .insert(thread_id, (turn_id, order));
            }
        }
    }

    fn sync_visible_diagnostics(&mut self) -> bool {
        let key = self.draft_key();
        let next_send = self.send_errors.get(&key).map(|item| item.message.clone());
        let next_branch = self
            .branch_errors
            .get(&key)
            .map(|item| item.message.clone());
        let next_stop = self.stop_errors.get(&key).and_then(|item| {
            let current = match (item.turn_id.as_deref(), self.selected_thread_id.as_deref()) {
                (Some(turn_id), Some(thread_id)) => self
                    .turn_state
                    .turn(thread_id)
                    .is_some_and(|live| live.turn_id == turn_id && !live.final_status_applied()),
                (None, _) => true,
                _ => false,
            };
            current.then(|| item.message.clone())
        });
        let mut changed = false;
        if self.send_error != next_send {
            self.send_error = next_send;
            changed = true;
        }
        if self.branch_error != next_branch {
            self.branch_error = next_branch;
            changed = true;
        }
        if self.stop_error != next_stop {
            self.stop_error = next_stop;
            changed = true;
        }
        changed
    }

    /// Reconciles window visibility with the turn schedulers: hidden windows flush buffered
    /// prose/tool output immediately and stop arming idle timers; restored windows resume pacing.
    pub fn set_window_visible(&mut self, visible: bool) -> bool {
        let mut changed = self.turn_state.set_hidden(!visible);
        self.record_turn_terminals();
        if changed {
            self.sync_turn_thread_flags();
            changed |= self.prune_settled_approval_decisions();
        }
        changed |= self.sync_visible_diagnostics();
        changed
    }

    fn transition_scope(&mut self, old_scope: String, new_scope: String) {
        if old_scope == new_scope {
            return;
        }
        self.memory_mode_menu_open = false;
        if self.draft.text.is_empty() {
            self.scoped_drafts.remove(&old_scope);
            self.session_draft_scopes.remove(&old_scope);
        } else {
            self.scoped_drafts
                .insert(old_scope, self.draft.text.clone());
        }
        let next = self.scoped_drafts.remove(&new_scope).unwrap_or_default();
        // Always replace on a real scope change, even when both scopes hold identical text, so
        // TextEdit undo history and IME composition cannot leak across draft scopes.
        self.draft.replace_text(next);
        self.draft.focused = false;
        self.timeline_scroll.mark_scope_entered(&new_scope);
        self.sync_draft_persistence();
    }

    /// Records the active composer text under its server/conversation or project scope.
    pub fn record_active_draft(&mut self) {
        let key = self.draft_key();
        if self.draft.text.is_empty() {
            self.scoped_drafts.remove(&key);
            self.session_draft_scopes.remove(&key);
        } else {
            self.scoped_drafts
                .insert(key.clone(), self.draft.text.clone());
            self.session_draft_scopes.insert(key);
        }
    }

    /// Compacted persisted view of every allowed scope, including the active composer. Thread
    /// scopes whose memory mode is unresolved or protected fail closed; previously persisted
    /// copies are preserved only while unresolved so metadata changes never write new text.
    pub fn persisted_draft_map(&self) -> DraftMap {
        let baseline = self.draft_store.scheduled_snapshot();
        let mut map = DraftMap::new();
        for (key, value) in &self.scoped_drafts {
            if value.trim().is_empty() {
                continue;
            }
            if self.scope_persistence_allowed(key) {
                map.insert(key.clone(), value.clone());
            } else if !self.effective_incognito_scope(key)
                && self.scope_is_unresolved(key)
                && let Some(old) = baseline.get(key)
            {
                map.insert(key.clone(), old.clone());
            }
        }
        let active_key = self.draft_key();
        if self.draft.text.trim().is_empty() {
            map.remove(&active_key);
        } else if self.scope_persistence_allowed(&active_key) {
            map.insert(active_key, self.draft.text.clone());
        } else {
            map.remove(&active_key);
            if !self.effective_incognito_scope(&active_key)
                && self.scope_is_unresolved(&active_key)
                && let Some(old) = baseline.get(&active_key)
            {
                map.insert(active_key, old.clone());
            }
        }
        map
    }

    /// Queues an off-thread draft save if the persisted map changed.
    pub fn sync_draft_persistence(&mut self) -> bool {
        let observed = self.observe_selected_thread_metadata();
        let desired = self.persisted_draft_map();
        let queued = self.draft_store.queue_save(desired);
        observed || queued
    }

    /// Called by the composer after user edits (typing, newline, paste, IME commit).
    pub fn on_draft_edited(&mut self) {
        self.record_active_draft();
        self.sync_draft_persistence();
    }

    /// Replaces the active draft programmatically (for example a starter prompt) and persists it.
    pub fn set_draft_text(&mut self, text: impl Into<String>) {
        self.draft.replace_text(text);
        self.on_draft_edited();
    }

    /// Attaches scoped draft persistence, loading existing entries before the first frame.
    pub fn attach_draft_repository(&mut self, repository: Arc<dyn DraftRepository>) -> bool {
        let loaded = repository.load();
        let baseline = crate::drafts::compact_drafts(loaded.clone());
        self.draft_store.attach(repository, baseline);
        for (key, value) in loaded {
            if value.trim().is_empty() {
                continue;
            }
            self.scoped_drafts.entry(key).or_insert(value);
        }
        let active_key = self.draft_key();
        let mut changed = false;
        if self.draft.text.is_empty()
            && let Some(text) = self.scoped_drafts.get(&active_key).cloned()
        {
            self.draft.replace_text(text);
            changed = true;
        }
        changed
    }

    /// Keeps the active scope's draft in memory only when `incognito` is true, removing any
    /// previously persisted copy without letting server metadata override explicit protection.
    pub fn set_draft_incognito(&mut self, incognito: bool) -> bool {
        let key = self.draft_key();
        let local_changed = if incognito {
            self.local_incognito_scopes.insert(key.clone())
        } else {
            self.local_incognito_scopes.remove(&key)
        };
        let effective_changed = self.refresh_effective_incognito(&key);
        if local_changed || effective_changed {
            self.sync_draft_persistence();
        }
        local_changed || effective_changed
    }

    pub fn is_draft_incognito(&self) -> bool {
        self.effective_incognito_scope(&self.draft_key())
    }

    /// Whether a thread currently has a live stream, pending accepted turn or running turn.
    pub fn is_thread_streaming(&self, thread_id: &str) -> bool {
        self.active_streams
            .values()
            .any(|binding| binding.thread_id == thread_id)
            || self.turn_state.pending_turn(thread_id).is_some()
            || self.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running && !live.final_status_applied()
            })
    }

    pub fn is_selected_streaming(&self) -> bool {
        self.selected_thread_id
            .as_deref()
            .is_some_and(|thread_id| self.is_thread_streaming(thread_id))
    }

    fn active_turn_target(&self, thread_id: &str) -> Option<String> {
        let live = self.turn_state.turn(thread_id)?;
        if live.status == TurnStatus::Running
            && !live.completion_received()
            && !live.final_status_applied()
            && !live.turn_id.is_empty()
        {
            Some(live.turn_id.clone())
        } else {
            None
        }
    }

    /// Actual active server turn ID for steering the selected conversation, if available.
    pub fn steer_target(&self) -> Option<(String, String)> {
        let thread_id = self.selected_thread_id.clone()?;
        let turn_id = self.active_turn_target(&thread_id)?;
        Some((thread_id, turn_id))
    }

    /// Actual active server turn ID for stopping the selected conversation, if available.
    pub fn stop_target_for_selected(&self) -> Option<(String, String)> {
        self.steer_target()
    }

    pub fn steer_in_flight_for_selected(&self) -> bool {
        let Some(thread_id) = self.selected_thread_id.as_deref() else {
            return false;
        };
        self.active_steers
            .values()
            .any(|steer| steer.thread_id == thread_id)
            || self
                .steer_intents
                .iter()
                .any(|intent| intent.thread_id == thread_id)
    }

    /// True while a create-thread, open-turn or steer submission is pending for the selected
    /// draft scope or conversation.
    pub fn submission_busy_for_selected(&self) -> bool {
        let scope = self.draft_key();
        let selected = self.selected_thread_id.as_deref();
        self.active_sends.values().any(|send| {
            send.draft_key == scope
                || selected.is_some_and(|thread_id| send.thread_id.as_deref() == Some(thread_id))
        }) || self.submit_intents.iter().any(|intent| {
            intent.draft_key == scope
                || (selected.is_some() && intent.thread_id.as_deref() == selected)
        }) || self
            .pending_submissions
            .values()
            .any(|pending| pending.draft_key == scope)
            || selected.is_some_and(|thread_id| {
                self.pending_reverts
                    .values()
                    .any(|target| target.thread_id == thread_id)
                    || self
                        .pending_deletes
                        .values()
                        .any(|target| target.thread_id == thread_id)
            })
            || self.steer_in_flight_for_selected()
            || self.comparison_run_active()
            || self.comparison_operation_pending()
            || selected.is_some_and(|thread_id| {
                self.server_running_without_local_stream(thread_id)
                    .is_some()
            })
    }

    /// True while the selected draft scope must reconcile an ambiguous write before retrying.
    pub fn is_reconcile_blocked_for_selected(&self) -> bool {
        self.reconcile_blocked_for(&self.draft_key(), self.selected_thread_id.as_deref())
    }

    /// True while the selected active turn has an interrupt request in flight or accepted.
    pub fn is_stopping_selected(&self) -> bool {
        let Some(thread_id) = self.selected_thread_id.as_deref() else {
            return false;
        };
        let Some(turn_id) = self.active_turn_target(thread_id) else {
            return false;
        };
        self.requested_interrupts
            .get(thread_id)
            .is_some_and(|requested| *requested == turn_id)
            || self
                .pending_interrupts
                .values()
                .any(|target| target.thread_id == thread_id && target.turn_id == turn_id)
    }

    pub fn toggle_verify(&mut self) -> bool {
        self.verify = !self.verify;
        true
    }

    /// Whether the composer may submit: non-empty trimmed text, no active IME
    /// preedit, and no unresolved attachment (uploading or removing) in the
    /// current draft scope. A ready snapshot is frozen at submit time (07.04);
    /// a failed chip stays retryable without blocking a text-only send,
    /// matching the web composer.
    pub fn can_submit_composer(&self) -> bool {
        !self.draft.is_composing()
            && !self.draft.text.trim().is_empty()
            && !self.has_unresolved_attachments_for_current_scope()
    }

    /// Emits one submit intent with the selected model and Verify setting. While the selected
    /// conversation is streaming with an actual active turn ID, emits a steering intent instead.
    /// Duplicate submits stay blocked while a create/open/steer request is pending; newer edits
    /// remain allowed in the draft until a matching acknowledgement clears unchanged text.
    pub fn submit_composer(&mut self) -> bool {
        if !self.can_submit_composer()
            || self.submission_busy_for_selected()
            || self.is_reconcile_blocked_for_selected()
        {
            return false;
        }
        if self.is_selected_streaming() {
            return self.submit_steer();
        }
        let prompt = self.draft.text.trim().to_owned();
        self.record_active_draft();
        self.sync_draft_persistence();
        self.emit_submit_intent(prompt)
    }

    fn emit_submit_intent(&mut self, prompt: String) -> bool {
        // Freeze the ready-attachment snapshot now (task 07.04): the intent
        // carries these exact IDs/records through create-thread and open-turn,
        // so a file uploaded after submission is never swept into this send.
        let snapshot = self.current_scope_attachment_snapshot();
        self.emit_submit_intent_with_parent(
            prompt,
            self.branch_parent.clone().unwrap_or(ParentTurnId::Omitted),
            snapshot,
        )
    }

    fn emit_submit_intent_with_parent(
        &mut self,
        prompt: String,
        parent_turn_id: ParentTurnId,
        snapshot: AttachmentSubmissionSnapshot,
    ) -> bool {
        self.next_submit_id = self.next_submit_id.saturating_add(1);
        let submit_id = self.next_submit_id;
        let draft_key = self.draft_key();
        let intent = SubmitIntent {
            submit_id,
            server_origin: self
                .runtime
                .server_url()
                .unwrap_or(DEFAULT_SERVER_URL)
                .to_owned(),
            draft_key: draft_key.clone(),
            thread_id: self.selected_thread_id.clone(),
            project_id: self.selected_project_id.clone(),
            prompt: prompt.clone(),
            model_id: self.selected_model_request_id(),
            verify: self.verify,
            incognito: self.is_draft_incognito(),
            memory_mode: self.active_memory_mode(),
            parent_turn_id,
            attachment_ids: snapshot.ids(),
            attachment_local_ids: snapshot.local_ids,
            attachment_records: snapshot.records,
        };
        self.last_submit_intent = Some(intent.clone());
        self.submit_intents.push(intent);
        self.pending_submissions
            .retain(|_, pending| pending.draft_key != draft_key);
        self.pending_submissions.insert(
            submit_id,
            PendingSubmission {
                submit_id,
                draft_key,
                prompt,
            },
        );
        true
    }

    /// Retries a failed or interrupted answer by resubmitting its original prompt through the
    /// shared idle-submission path. It never touches the composer draft, requires the matching
    /// selected conversation and respects streaming, pending-submission and reconcile guards.
    pub fn retry_turn_prompt(&mut self, thread_id: &str, prompt: &str) -> bool {
        let prompt = prompt.trim();
        if prompt.is_empty()
            || self.selected_thread_id.as_deref() != Some(thread_id)
            || self.is_selected_streaming()
            || self.submission_busy_for_selected()
            || self.is_reconcile_blocked_for_selected()
            || self.draft.is_composing()
        {
            return false;
        }
        // Retry resends the failed prompt under the current leaf, not an unrelated branch parent.
        // It is prompt-only: whatever is staged in the composer now must not be
        // attached to a retry of an older prompt (task 07.04).
        self.emit_submit_intent_with_parent(
            prompt.to_owned(),
            ParentTurnId::Omitted,
            AttachmentSubmissionSnapshot::default(),
        )
    }

    /// Sends a follow-up suggestion through the normal composer path: replace the active draft
    /// and submit it, allowing steering or stopping at the existing composer guards. Guards are
    /// checked before replacing the draft so a rejected activation preserves unsent edits.
    pub fn activate_followup(&mut self, suggestion: &str) -> bool {
        if suggestion.trim().is_empty() {
            return false;
        }
        let can_submit = !self.draft.is_composing()
            && !self.has_unresolved_attachments_for_current_scope()
            && !self.submission_busy_for_selected()
            && !self.is_reconcile_blocked_for_selected()
            && if self.is_selected_streaming() {
                self.branch_parent.is_none()
                    && self.steer_target().is_some()
                    && !self.steer_in_flight_for_selected()
            } else {
                true
            };
        if !can_submit {
            return false;
        }
        self.set_draft_text(suggestion.to_owned());
        self.submit_composer()
    }

    fn submit_steer(&mut self) -> bool {
        if self.branch_parent.is_some() {
            return false;
        }
        let Some((thread_id, expected_turn_id)) = self.steer_target() else {
            return false;
        };
        if self.steer_in_flight_for_selected()
            || self.submission_busy_for_selected()
            || self.is_reconcile_blocked_for_selected()
        {
            return false;
        }
        let prompt = self.draft.text.trim().to_owned();
        self.record_active_draft();
        self.sync_draft_persistence();
        self.next_submit_id = self.next_submit_id.saturating_add(1);
        let submit_id = self.next_submit_id;
        let draft_key = self.draft_key();
        let snapshot = self.submission_attachment_snapshot(&draft_key, Some(thread_id.as_str()));
        let intent = SteerIntent {
            submit_id,
            server_origin: self
                .runtime
                .server_url()
                .unwrap_or(DEFAULT_SERVER_URL)
                .to_owned(),
            draft_key: draft_key.clone(),
            thread_id,
            expected_turn_id,
            project_id: self.selected_project_id.clone(),
            prompt: prompt.clone(),
            model_id: self.selected_model_request_id(),
            verify: self.verify,
            incognito: self.is_draft_incognito(),
            attachment_ids: snapshot.ids(),
            attachment_local_ids: snapshot.local_ids,
            attachment_records: snapshot.records,
        };
        self.last_steer_intent = Some(intent.clone());
        self.steer_intents.push(intent);
        self.pending_submissions
            .retain(|_, pending| pending.draft_key != draft_key);
        self.pending_submissions.insert(
            submit_id,
            PendingSubmission {
                submit_id,
                draft_key,
                prompt,
            },
        );
        true
    }

    /// Requests a targeted stop for the selected conversation's actual active turn ID.
    /// Repeat presses while the request is in flight or already accepted are ignored.
    pub fn request_stop_selected(&mut self) -> bool {
        let Some((thread_id, turn_id)) = self.stop_target_for_selected() else {
            return false;
        };
        if self.is_stopping_selected() {
            return false;
        }
        let request = InterruptTurnRequest {
            turn_id: Some(turn_id.clone()),
        };
        let scope = self.thread_scope_key(&thread_id);
        let mut changed = if self.stop_errors.remove(&scope).is_some() {
            self.sync_visible_diagnostics() || true
        } else {
            false
        };
        match self.runtime.request_interrupt_turn(&thread_id, request) {
            Ok(request_id) => {
                self.pending_interrupts.insert(
                    request_id,
                    InterruptTarget {
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                    },
                );
                self.requested_interrupts.insert(thread_id, turn_id);
                changed = true;
            }
            Err(error) => {
                let message = BackendError::from(error).message;
                changed |= self.report_stop_error(
                    &InterruptTarget {
                        thread_id: thread_id.clone(),
                        turn_id: turn_id.clone(),
                    },
                    &message,
                );
            }
        }
        changed
    }

    fn apply_interrupt_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_interrupts.remove(&request_id) else {
            return false;
        };
        self.runtime.take_request(request_id);
        self.runtime.record_applied();
        let mut changed = false;
        let live_matches = self
            .turn_state
            .turn(&target.thread_id)
            .is_some_and(|live| live.turn_id == target.turn_id);
        let clear_requested = |this: &mut Self| {
            if this
                .requested_interrupts
                .get(&target.thread_id)
                .is_some_and(|requested| *requested == target.turn_id)
            {
                this.requested_interrupts.remove(&target.thread_id);
                return true;
            }
            false
        };
        match result {
            Ok(BackendReply::TurnInterrupted {
                thread_id,
                interrupted,
            }) if thread_id == target.thread_id => {
                if interrupted {
                    let scope = self.thread_scope_key(&target.thread_id);
                    if self.stop_errors.remove(&scope).is_some() {
                        changed = true;
                    }
                    if live_matches {
                        if self.requested_interrupts.get(&target.thread_id) != Some(&target.turn_id)
                        {
                            self.requested_interrupts
                                .insert(target.thread_id.clone(), target.turn_id.clone());
                            changed = true;
                        }
                    } else {
                        changed |= clear_requested(self);
                    }
                } else {
                    changed |= clear_requested(self);
                    if live_matches {
                        let still_running =
                            self.turn_state.turn(&target.thread_id).is_some_and(|live| {
                                live.turn_id == target.turn_id
                                    && !live.completion_received()
                                    && !live.final_status_applied()
                            });
                        if still_running {
                            changed |= self.dispatch_snapshot_refresh(
                                &target.thread_id,
                                &target.turn_id,
                                false,
                            );
                        }
                    }
                }
            }
            Ok(_) => {
                changed |= clear_requested(self);
                if live_matches {
                    changed |= self
                        .report_stop_error(&target, "Unexpected reply while stopping the turn.");
                }
            }
            Err(error) => {
                changed |= clear_requested(self);
                if live_matches
                    && !self
                        .turn_state
                        .turn(&target.thread_id)
                        .is_some_and(|live| live.final_status_applied())
                {
                    changed |= self.report_stop_error(&target, &error.message);
                }
            }
        }
        changed
    }

    fn set_branch_error(&mut self, thread_id: &str, message: String) -> bool {
        let scope = self.thread_scope_key(thread_id);
        let diagnostic = ScopedDiagnostic {
            message,
            turn_id: None,
        };
        let map_changed = self.branch_errors.get(&scope) != Some(&diagnostic);
        if map_changed {
            self.branch_errors.insert(scope, diagnostic);
        }
        self.sync_visible_diagnostics() || map_changed
    }

    fn clear_branch_error(&mut self, thread_id: &str) -> bool {
        let scope = self.thread_scope_key(thread_id);
        let removed = self.branch_errors.remove(&scope).is_some();
        self.sync_visible_diagnostics() || removed
    }

    fn set_fork_error(&mut self, thread_id: &str, turn_id: Option<&str>, message: String) -> bool {
        let scope = self.thread_scope_key(thread_id);
        let diagnostic = ScopedDiagnostic {
            message,
            turn_id: turn_id.map(str::to_owned),
        };
        let changed = self.fork_errors.get(&scope) != Some(&diagnostic);
        if changed {
            self.fork_errors.insert(scope, diagnostic);
        }
        changed
    }

    fn clear_fork_error(&mut self, thread_id: &str) -> bool {
        self.fork_errors
            .remove(&self.thread_scope_key(thread_id))
            .is_some()
    }

    fn refresh_threads_from_server(&mut self) -> bool {
        let dispatch_order = self.next_order();
        let pending = PendingRequest {
            kind: ResourceKind::Threads,
            selection_seq: self.selection_seq,
            thread_id: None,
            snapshot_token: 0,
            dispatch_order,
        };
        match self.runtime.request_threads() {
            Ok(request_id) => {
                self.pending_requests.insert(request_id, pending);
                true
            }
            Err(error) => {
                self.apply_resource_error(ResourceKind::Threads, BackendError::from(error))
            }
        }
    }

    fn apply_fork_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_forks.remove(&request_id) else {
            return false;
        };
        match result {
            Ok(BackendReply::ThreadForked(snapshot))
                if snapshot.thread.id != target.source_thread_id =>
            {
                let fork_id = snapshot.thread.id.clone();
                let still_in_scope = self.navigation_seq == target.navigation_seq;
                let mut changed = false;
                if still_in_scope {
                    let old_scope = self.draft_key();
                    self.navigation_seq = self.navigation_seq.wrapping_add(1);
                    self.selected_thread_id = Some(fork_id);
                    self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
                    let new_scope = self.draft_key();
                    self.transition_scope(old_scope, new_scope);
                    changed = true;
                    changed |= self.cancel_branch_parent();
                    changed |= self.clear_branch_error(&target.source_thread_id);
                }
                changed |= self.install_snapshot(snapshot, target.order, false);
                changed |= self.clear_fork_error(&target.source_thread_id);
                if still_in_scope {
                    changed |= self.prune_sources_drawer();
                }
                changed |= self.refresh_threads_from_server();
                changed |= self.sync_visible_diagnostics();
                changed
            }
            Ok(BackendReply::ThreadForked(_)) | Ok(_) => self.set_fork_error(
                &target.source_thread_id,
                target.from_turn_id.as_deref(),
                "Could not fork conversation: unexpected server response.".to_owned(),
            ),
            Err(error) => self.set_fork_error(
                &target.source_thread_id,
                target.from_turn_id.as_deref(),
                format!("Could not fork conversation: {}", error.message),
            ),
        }
    }

    fn apply_thread_summary_update(&mut self, summary: ThreadSummary, order: u64) -> bool {
        let thread_id = summary.id.clone();
        if self.removed_thread_ids.contains(&thread_id) {
            return false;
        }
        let mut changed = false;
        match self.threads.as_mut() {
            Some(items) => {
                if let Some(existing) = items.iter_mut().find(|item| item.id == thread_id)
                    && existing != &summary
                {
                    *existing = summary.clone();
                    changed = true;
                }
            }
            None => {
                self.threads = Some(vec![summary.clone()]);
                changed = true;
            }
        }
        self.thread_orders.insert(thread_id.clone(), order);
        if let Some(snapshot) = self.selected_snapshot.as_mut()
            && snapshot.thread.id == thread_id
            && snapshot.thread != summary
        {
            snapshot.thread = summary.clone();
            changed = true;
        }
        let metadata_changed =
            self.apply_thread_incognito_metadata(std::slice::from_ref(&summary), order, true);
        changed |= metadata_changed;
        if metadata_changed {
            changed |= self.sync_draft_persistence();
        }
        changed
    }

    fn apply_rename_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_renames.remove(&request_id) else {
            return false;
        };
        if self.removed_thread_ids.contains(&target.thread_id) {
            return false;
        }
        match result {
            Ok(BackendReply::ThreadUpdated(summary)) if summary.id == target.thread_id => {
                let order = self.next_order();
                let mut changed = self.apply_thread_summary_update(summary, order);
                changed |= self.clear_thread_action_error(&target.thread_id);
                if self.renaming_thread_id.as_deref() == Some(target.thread_id.as_str()) {
                    self.renaming_thread_id = None;
                    self.rename_title.replace_text("");
                    changed = true;
                }
                if self.thread_menu_open.as_deref() == Some(target.thread_id.as_str()) {
                    self.thread_menu_open = None;
                    changed = true;
                }
                changed |= self.sync_draft_persistence();
                changed
            }
            Ok(BackendReply::ThreadUpdated(_)) | Ok(_) => self.set_thread_action_error(
                &target.thread_id,
                "Could not rename conversation: unexpected server response.".to_owned(),
            ),
            Err(error) => self.set_thread_action_error(
                &target.thread_id,
                format!("Could not rename conversation: {}", error.message),
            ),
        }
    }

    fn apply_delete_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_deletes.remove(&request_id) else {
            return false;
        };
        if self.removed_thread_ids.contains(&target.thread_id) {
            return false;
        }
        match result {
            Ok(BackendReply::ThreadDeleted { thread_id }) if thread_id == target.thread_id => {
                self.finish_thread_deleted(&target.thread_id)
            }
            Ok(BackendReply::ThreadDeleted { .. }) | Ok(_) => self.set_thread_action_error(
                &target.thread_id,
                "Could not delete conversation: unexpected server response.".to_owned(),
            ),
            Err(error) => self.set_thread_action_error(
                &target.thread_id,
                format!("Could not delete conversation: {}", error.message),
            ),
        }
    }

    fn apply_project_create_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        if !self.pending_project_creates.remove(&request_id) {
            return false;
        }
        match result {
            Ok(BackendReply::ProjectCreated(project)) => {
                let mut changed = false;
                match self.projects.as_mut() {
                    Some(projects) => {
                        if let Some(existing) =
                            projects.iter_mut().find(|item| item.id == project.id)
                        {
                            if existing != &project {
                                *existing = project.clone();
                                changed = true;
                            }
                        } else {
                            projects.insert(0, project.clone());
                            changed = true;
                        }
                    }
                    None => {
                        self.projects = Some(vec![project.clone()]);
                        changed = true;
                    }
                }
                if self.projects_status != LoadState::Ready {
                    self.projects_status = LoadState::Ready;
                    changed = true;
                }
                if matches!(
                    self.project_editor.as_ref().map(|editor| &editor.mode),
                    Some(ProjectEditorMode::Create)
                ) {
                    self.project_editor = None;
                    changed = true;
                }
                changed |= self.clear_project_action_error();
                changed |= self.select_project(Some(project.id));
                changed |= self.start_new_chat();
                changed
            }
            Ok(_) => self
                .set_project_action_error("Could not create project: unexpected server response."),
            Err(error) => self
                .set_project_action_error(format!("Could not create project: {}", error.message)),
        }
    }

    fn apply_project_update_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_project_updates.remove(&request_id) else {
            return false;
        };
        match result {
            Ok(BackendReply::ProjectUpdated(project)) if project.id == target.project_id => {
                let mut changed = false;
                match self.projects.as_mut() {
                    Some(projects) => {
                        if let Some(existing) = projects
                            .iter_mut()
                            .find(|item| item.id == target.project_id)
                        {
                            if existing != &project {
                                *existing = project.clone();
                                changed = true;
                            }
                        } else {
                            projects.insert(0, project.clone());
                            changed = true;
                        }
                    }
                    None => {
                        self.projects = Some(vec![project.clone()]);
                        changed = true;
                    }
                }
                if self.projects_status != LoadState::Ready {
                    self.projects_status = LoadState::Ready;
                    changed = true;
                }
                if matches!(
                    self.project_editor.as_ref().map(|editor| &editor.mode),
                    Some(ProjectEditorMode::Edit { project_id }) if project_id == &target.project_id
                ) {
                    self.project_editor = None;
                    changed = true;
                }
                changed |= self.clear_project_action_error();
                changed
            }
            Ok(_) => {
                self.set_project_action_error("Could not save project: unexpected server response.")
            }
            Err(error) => {
                self.set_project_action_error(format!("Could not save project: {}", error.message))
            }
        }
    }

    fn apply_project_delete_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_project_deletes.remove(&request_id) else {
            return false;
        };
        match result {
            Ok(BackendReply::ProjectDeleted { project_id }) if project_id == target.project_id => {
                self.finish_project_deleted(&project_id)
            }
            Ok(_) => self
                .set_project_action_error("Could not delete project: unexpected server response."),
            Err(error) => self
                .set_project_action_error(format!("Could not delete project: {}", error.message)),
        }
    }

    fn remove_new_chat_project_scope(&mut self, project_id: &str) -> bool {
        let origin = self
            .runtime
            .server_url()
            .unwrap_or(DEFAULT_SERVER_URL)
            .to_owned();
        let scope = draft_key_for(&origin, None, Some(project_id));
        let mut changed = false;
        changed |= self.scoped_drafts.remove(&scope).is_some();
        changed |= self.session_draft_scopes.remove(&scope);
        changed |= self.new_chat_memory_modes.remove(&scope).is_some();
        changed |= self.local_incognito_scopes.remove(&scope);
        changed |= self.server_incognito_scopes.remove(&scope);
        changed |= self.incognito_scopes.remove(&scope);
        self.timeline_scroll.remove_scope(&scope);
        changed |= self.send_errors.remove(&scope).is_some();
        changed |= self.stop_errors.remove(&scope).is_some();
        changed |= self.branch_errors.remove(&scope).is_some();
        changed |= self.fork_errors.remove(&scope).is_some();
        changed |= self.reconcile_blocked_scopes.remove(&scope);
        changed |= self.reconcile_kinds.remove(&scope).is_some();
        changed |= self.reconcile_min_orders.remove(&scope).is_some();
        changed |= self.running_recovery_notices.remove(&scope).is_some();
        changed |= self.retiring_writes.remove(&scope).is_some();
        let pending_before = self.pending_submissions.len();
        self.pending_submissions
            .retain(|_, pending| pending.draft_key != scope);
        changed |= self.pending_submissions.len() != pending_before;
        changed
    }

    fn reconcile_missing_projects(&mut self, missing: &[String]) -> bool {
        if missing.is_empty() {
            return false;
        }
        let is_missing = |project_id: &str| missing.iter().any(|item| item == project_id);
        let mut changed = false;
        let selected_was_missing = self.selected_project_id.as_deref().is_some_and(is_missing);
        let editor_missing = self
            .project_editor
            .as_ref()
            .and_then(ProjectEditor::project_id)
            .is_some_and(is_missing);
        let selected_thread_in_missing =
            self.selected_thread_id.as_ref().is_some_and(|thread_id| {
                self.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == *thread_id
                        && snapshot
                            .thread
                            .project_id
                            .as_deref()
                            .is_some_and(is_missing)
                }) || self
                    .threads
                    .as_ref()
                    .and_then(|threads| threads.iter().find(|thread| &thread.id == thread_id))
                    .is_some_and(|thread| thread.project_id.as_deref().is_some_and(is_missing))
            });
        if let Some(projects) = self.projects.as_mut() {
            let before = projects.len();
            projects.retain(|project| !is_missing(&project.id));
            if projects.len() != before {
                changed = true;
            }
        }
        if editor_missing {
            self.project_editor = None;
            changed = true;
        }
        if editor_missing || selected_was_missing {
            changed |= self.clear_project_action_error();
        }
        if selected_was_missing {
            changed |= self.select_project(None);
        }
        for project_id in missing {
            changed |= self.remove_new_chat_project_scope(project_id);
        }
        changed |= self.refresh_threads_from_server();
        if selected_thread_in_missing && let Some(selected_id) = self.selected_thread_id.clone() {
            self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
            self.dispatch_thread_snapshot(&selected_id);
            changed = true;
        }
        changed |= self.sync_visible_diagnostics();
        changed |= self.sync_draft_persistence();
        changed
    }

    fn finish_project_deleted(&mut self, project_id: &str) -> bool {
        self.reconcile_missing_projects(&[project_id.to_owned()])
    }

    fn apply_memory_mode_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_memory_modes.remove(&request_id) else {
            return false;
        };
        if self.removed_thread_ids.contains(&target.thread_id) {
            return false;
        }
        let scope = self.thread_scope_key(&target.thread_id);
        let newer_pending = self.queued_memory_modes.contains_key(&target.thread_id);
        let mut changed = false;
        match result {
            Ok(BackendReply::ThreadMemoryModeUpdated(summary))
                if summary.id == target.thread_id =>
            {
                // Apply the acknowledged summary at reply-time metadata order so a concurrent
                // stale snapshot cannot suppress or overwrite the server-confirmed mode. Only
                // one mode PATCH per thread is in flight; any newer request is queued above.
                let order = self.next_order();
                // An explicit acknowledged switch away from incognito clears any local
                // protection that originated from the old transient new-chat choice.
                if summary.memory_mode != ThreadMemoryMode::Incognito
                    && self.local_incognito_scopes.remove(&scope)
                {
                    changed |= self.refresh_effective_incognito(&scope);
                }
                changed |= self.apply_thread_summary_update(summary, order);
                changed |= self.memory_mode_errors.remove(&target.thread_id).is_some();
                changed |= self.sync_draft_persistence();
            }
            Ok(_) => {
                if !newer_pending {
                    let message =
                        "Could not change memory mode: unexpected server response.".to_owned();
                    if self.memory_mode_errors.get(&target.thread_id) != Some(&message) {
                        self.memory_mode_errors
                            .insert(target.thread_id.clone(), message);
                        changed = true;
                    }
                }
            }
            Err(error) => {
                if !newer_pending {
                    let message = format!("Could not change memory mode: {}", error.message);
                    if self.memory_mode_errors.get(&target.thread_id) != Some(&message) {
                        self.memory_mode_errors
                            .insert(target.thread_id.clone(), message);
                        changed = true;
                    }
                }
            }
        }
        if let Some(queued_mode) = self.queued_memory_modes.remove(&target.thread_id) {
            changed |= self.dispatch_memory_mode_request(&target.thread_id, queued_mode);
        }
        changed
    }

    fn apply_thread_project_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_thread_projects.remove(&request_id) else {
            return false;
        };
        if self.removed_thread_ids.contains(&target.thread_id) {
            return false;
        }
        match result {
            Ok(BackendReply::ThreadUpdated(summary)) if summary.id == target.thread_id => {
                let order = self.next_order();
                let mut changed = self.apply_thread_summary_update(summary, order);
                changed |= self.clear_thread_action_error(&target.thread_id);
                changed |= self.sync_draft_persistence();
                changed
            }
            Ok(_) => self.set_thread_action_error(
                &target.thread_id,
                "Could not assign project: unexpected server response.".to_owned(),
            ),
            Err(error) => self.set_thread_action_error(
                &target.thread_id,
                format!("Could not assign project: {}", error.message),
            ),
        }
    }

    fn finish_thread_deleted(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) {
            return false;
        }
        if self.comparison.open && self.comparison.thread_id.as_deref() == Some(thread_id) {
            let _ = self.dismiss_comparison();
        }
        let deleted_scope = self.thread_scope_key(thread_id);
        let was_selected = self.selected_thread_id.as_deref() == Some(thread_id)
            || self
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread.id == thread_id);
        let old_scope = self.draft_key();
        let mut changed = true;
        self.removed_thread_ids.insert(thread_id.to_owned());

        let pending_snapshots: Vec<RequestId> = self
            .pending_requests
            .iter()
            .filter(|(_, pending)| {
                pending.kind == ResourceKind::ThreadSnapshot
                    && pending.thread_id.as_deref() == Some(thread_id)
            })
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in pending_snapshots {
            self.pending_requests.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let refreshes: Vec<RequestId> = self
            .pending_snapshot_refreshes
            .iter()
            .filter(|(_, refresh)| refresh.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in refreshes {
            self.pending_snapshot_refreshes.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let reconciliations: Vec<RequestId> = self
            .pending_reconciliations
            .iter()
            .filter(|(_, reconcile)| {
                reconcile.scope_key == deleted_scope
                    || matches!(
                        &reconcile.kind,
                        ReconcileKind::ThreadSnapshot(id) if id == thread_id
                    )
            })
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in reconciliations {
            self.pending_reconciliations.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let renames: Vec<RequestId> = self
            .pending_renames
            .iter()
            .filter(|(_, target)| target.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in renames {
            self.pending_renames.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let project_assignments: Vec<RequestId> = self
            .pending_thread_projects
            .iter()
            .filter(|(_, target)| target.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in project_assignments {
            self.pending_thread_projects.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let memory_mode_requests: Vec<RequestId> = self
            .pending_memory_modes
            .iter()
            .filter(|(_, target)| target.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in memory_mode_requests {
            self.pending_memory_modes.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        self.queued_memory_modes.remove(thread_id);
        self.memory_mode_errors.remove(thread_id);
        let interrupts: Vec<RequestId> = self
            .pending_interrupts
            .iter()
            .filter(|(_, target)| target.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in interrupts {
            self.pending_interrupts.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let comparison_reverts: Vec<RequestId> = self
            .pending_comparison_reverts
            .iter()
            .filter(|(_, target)| target.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in comparison_reverts {
            self.pending_comparison_reverts.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        let approvals: Vec<RequestId> = self
            .pending_approval_decisions
            .iter()
            .filter(|(_, target)| target.thread_id == thread_id)
            .map(|(request_id, _)| *request_id)
            .collect();
        for request_id in approvals {
            self.pending_approval_decisions.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        self.requested_interrupts.remove(thread_id);
        self.pending_submissions
            .retain(|_, pending| pending.draft_key != deleted_scope);

        if let Some(threads) = self.threads.as_mut() {
            let before = threads.len();
            threads.retain(|thread| thread.id != thread_id);
            if threads.len() != before {
                changed = true;
            }
        }
        let fallback = if was_selected {
            self.threads.as_ref().and_then(|threads| {
                threads
                    .iter()
                    .enumerate()
                    .filter(|(_, thread)| match self.selected_project_id.as_deref() {
                        Some(project_id) => thread.project_id.as_deref() == Some(project_id),
                        None => true,
                    })
                    .max_by_key(|(index, thread)| {
                        (thread_timestamp_ms(thread), std::cmp::Reverse(*index))
                    })
                    .map(|(_, thread)| thread.clone())
            })
        } else {
            None
        };

        self.turn_state.remove_turn(thread_id);
        self.turn_state.cancel_pending(thread_id);
        // The removed-ID tombstone rejects late packets after the per-thread watermark is gone.
        self.runtime.remove_stream_sequence(thread_id);
        self.unreconciled_terminal_turns.remove(thread_id);
        self.authoritative_running_turns.remove(thread_id);
        self.completed_refresh_turns.remove(thread_id);
        self.thread_refresh_serial.remove(thread_id);
        self.turn_terminal_orders.remove(thread_id);
        self.thread_snapshot_watermarks.remove(thread_id);
        self.thread_orders.remove(thread_id);
        self.stream_accept_orders.remove(thread_id);
        self.thread_memory_modes.remove(&deleted_scope);
        self.memory_mode_errors.remove(thread_id);
        self.new_chat_memory_modes.remove(&deleted_scope);
        self.unresolved_thread_scopes.remove(&deleted_scope);
        self.send_errors.remove(&deleted_scope);
        self.stop_errors.remove(&deleted_scope);
        self.branch_errors.remove(&deleted_scope);
        self.fork_errors.remove(&deleted_scope);
        self.reconcile_blocked_scopes.remove(&deleted_scope);
        self.reconcile_kinds.remove(&deleted_scope);
        self.reconcile_min_orders.remove(&deleted_scope);
        self.running_recovery_notices.remove(&deleted_scope);
        self.retiring_writes.remove(&deleted_scope);
        self.local_incognito_scopes.remove(&deleted_scope);
        self.server_incognito_scopes.remove(&deleted_scope);
        self.incognito_scopes.remove(&deleted_scope);
        self.scoped_drafts.remove(&deleted_scope);
        self.session_draft_scopes.remove(&deleted_scope);
        self.timeline_scroll.remove_scope(&deleted_scope);
        self.thread_action_errors.remove(thread_id);
        if self.thread_menu_open.as_deref() == Some(thread_id) {
            self.thread_menu_open = None;
            changed = true;
        }
        if self.thread_project_menu_open.as_deref() == Some(thread_id) {
            self.thread_project_menu_open = None;
            changed = true;
        }
        if self.renaming_thread_id.as_deref() == Some(thread_id) {
            self.renaming_thread_id = None;
            self.rename_title.replace_text("");
            changed = true;
        }
        if self.delete_confirmation_thread_id.as_deref() == Some(thread_id) {
            self.delete_confirmation_thread_id = None;
            changed = true;
        }
        if self.sources_ui.thread_id.as_deref() == Some(thread_id) {
            self.sources_ui = SourcesUiState::default();
            changed = true;
        }

        if was_selected {
            if old_scope == deleted_scope {
                if !self.draft.text.is_empty() {
                    self.draft.replace_text("");
                }
                self.draft.focused = false;
            }
            self.selected_snapshot = None;
            self.selected_snapshot_order = 0;
            self.snapshot_status = LoadState::Idle;
            self.selected_thread_id = None;
            self.navigation_seq = self.navigation_seq.wrapping_add(1);
            self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
            changed |= self.cancel_branch_parent();
            if let Some(next) = fallback {
                let next_id = next.id.clone();
                let order = self.thread_orders.get(&next_id).copied().unwrap_or(0);
                let _ =
                    self.apply_thread_incognito_metadata(std::slice::from_ref(&next), order, false);
                self.selected_thread_id = Some(next_id.clone());
                self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
                let destination_scope = self.thread_scope_key(&next_id);
                self.unresolved_thread_scopes
                    .insert(destination_scope.clone());
                self.branch_errors.remove(&destination_scope);
                self.fork_errors.remove(&destination_scope);
                self.dispatch_thread_snapshot(&next_id);
                self.transition_scope(old_scope, destination_scope);
            } else {
                let new_scope = self.draft_key();
                self.transition_scope(old_scope, new_scope);
            }
            self.scoped_drafts.remove(&deleted_scope);
            self.session_draft_scopes.remove(&deleted_scope);
            let _ = self.sync_visible_diagnostics();
        }
        self.sync_turn_thread_flags();
        changed |= self.sync_draft_persistence();
        changed
    }

    fn apply_revert_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_reverts.remove(&request_id) else {
            return false;
        };
        let mut changed = true;
        match result {
            Ok(BackendReply::ThreadReverted(snapshot))
                if snapshot.thread.id == target.thread_id =>
            {
                if self.snapshot_order_is_stale(&target.thread_id, target.order) {
                    return changed;
                }
                let selected_matches =
                    self.selected_thread_id.as_deref() == Some(target.thread_id.as_str());
                changed |= self.install_snapshot(snapshot, target.order, false);
                if selected_matches {
                    changed |= self.cancel_branch_parent();
                }
                changed |= self.clear_branch_error(&target.thread_id);
                changed
            }
            Ok(BackendReply::ThreadReverted(_)) | Ok(_) => {
                changed |= self.set_branch_error(
                    &target.thread_id,
                    "Could not switch branches: unexpected server response.".to_owned(),
                );
                changed
            }
            Err(error) => {
                changed |= self.set_branch_error(
                    &target.thread_id,
                    format!("Could not switch branches: {}", error.message),
                );
                changed
            }
        }
    }

    fn report_stop_error(&mut self, target: &InterruptTarget, message: &str) -> bool {
        let scope = self.thread_scope_key(&target.thread_id);
        let diagnostic = ScopedDiagnostic {
            message: message.to_owned(),
            turn_id: Some(target.turn_id.clone()),
        };
        let map_changed = self.stop_errors.get(&scope) != Some(&diagnostic);
        if map_changed {
            self.stop_errors.insert(scope, diagnostic);
        }
        self.sync_visible_diagnostics() || map_changed
    }

    /// True while a decision for this thread/approval has an active worker request.
    pub fn approval_decision_in_flight(&self, thread_id: &str, approval_id: &str) -> bool {
        self.pending_approval_decisions
            .values()
            .any(|target| target.thread_id == thread_id && target.approval_id == approval_id)
    }

    /// Retires tracked in-flight decision requests once the live approval resolved, expired or
    /// ended. Late worker replies are then ignored by the active-request guard.
    fn prune_settled_approval_decisions(&mut self) -> bool {
        let stale: Vec<RequestId> = self
            .pending_approval_decisions
            .iter()
            .filter(
                |(_, target)| match self.turn_state.turn(&target.thread_id) {
                    Some(live) => {
                        !live.has_pending_approval(&target.approval_id)
                            && !live.is_approval_resolving(&target.approval_id)
                    }
                    None => true,
                },
            )
            .map(|(request_id, _)| *request_id)
            .collect();
        let changed = !stale.is_empty();
        for request_id in stale {
            self.pending_approval_decisions.remove(&request_id);
            self.runtime.take_request(request_id);
            self.runtime.cancel_stream(request_id);
        }
        changed
    }

    /// Sends one pending approval's decision to the existing approval endpoint on the worker.
    /// Repeat or stale decisions are ignored while the approval is resolving or no longer pending.
    pub fn resolve_approval(
        &mut self,
        thread_id: &str,
        approval_id: &str,
        decision: ToolApprovalDecision,
    ) -> bool {
        let Some(live) = self.turn_state.turn(thread_id) else {
            return false;
        };
        if !live.has_pending_approval(approval_id)
            || live.is_approval_resolving(approval_id)
            || self.approval_decision_in_flight(thread_id, approval_id)
        {
            return false;
        }
        let request = ResolveToolApprovalRequest { decision };
        match self
            .runtime
            .request_resolve_tool_approval(thread_id, approval_id, request)
        {
            Ok(request_id) => {
                self.pending_approval_decisions.insert(
                    request_id,
                    ApprovalDecisionTarget {
                        thread_id: thread_id.to_owned(),
                        approval_id: approval_id.to_owned(),
                        decision,
                    },
                );
                let changed = self
                    .turn_state
                    .begin_approval_resolution(thread_id, approval_id);
                self.sync_turn_thread_flags();
                changed
            }
            Err(error) => {
                let message = BackendError::from(error).message;
                let changed = self.turn_state.fail_approval_resolution(
                    thread_id,
                    approval_id,
                    message,
                    false,
                );
                self.sync_turn_thread_flags();
                changed
            }
        }
    }

    fn apply_approval_reply(
        &mut self,
        request_id: RequestId,
        result: Result<BackendReply, BackendError>,
    ) -> bool {
        let Some(target) = self.pending_approval_decisions.remove(&request_id) else {
            return false;
        };
        self.runtime.take_request(request_id);
        self.runtime.record_applied();
        let changed = match result {
            Ok(BackendReply::ToolApprovalResolved {
                thread_id,
                approval_id,
                resolved,
            }) if thread_id == target.thread_id && approval_id == target.approval_id => {
                if resolved {
                    self.turn_state
                        .complete_approval_resolution(&target.thread_id, &target.approval_id)
                } else {
                    self.turn_state.fail_approval_resolution(
                        &target.thread_id,
                        &target.approval_id,
                        "The approval is no longer pending on the server.".to_owned(),
                        true,
                    )
                }
            }
            Ok(BackendReply::ToolApprovalResolved { .. }) => {
                self.turn_state.fail_approval_resolution(
                    &target.thread_id,
                    &target.approval_id,
                    "The server resolved a different approval request.".to_owned(),
                    false,
                )
            }
            Ok(_) => self.turn_state.fail_approval_resolution(
                &target.thread_id,
                &target.approval_id,
                "Unexpected reply while resolving a tool approval.".to_owned(),
                false,
            ),
            Err(error) => {
                let expired = error.is_http_status(404);
                self.turn_state.fail_approval_resolution(
                    &target.thread_id,
                    &target.approval_id,
                    error.message,
                    expired,
                )
            }
        };
        if changed {
            self.sync_turn_thread_flags();
        }
        changed
    }

    /// Clears the unchanged draft for a submission proven accepted by the
    /// reconciliation snapshot (task 07.04), mirroring `acknowledge_submission`.
    /// Newer edits in that scope are preserved.
    fn acknowledge_reconciled_submission(&mut self, draft_key: &str, prompt: &str) -> bool {
        let active_key = self.draft_key();
        let current = if active_key == draft_key {
            self.draft.text.trim().to_owned()
        } else {
            self.scoped_drafts
                .get(draft_key)
                .map(|text| text.trim().to_owned())
                .unwrap_or_default()
        };
        if current.is_empty() || current != prompt.trim() {
            return false;
        }
        if active_key == draft_key {
            self.draft.replace_text("");
            self.record_active_draft();
        } else {
            self.scoped_drafts.remove(draft_key);
            self.session_draft_scopes.remove(draft_key);
        }
        self.sync_draft_persistence();
        true
    }

    /// Restores a submitted prompt after a stream fails before its first turn event binds,
    /// only when the draft scope has no newer edit.
    fn restore_submitted_prompt(&mut self, binding: &StreamBinding) -> bool {
        let active_key = self.draft_key();
        let current = if active_key == binding.draft_key {
            self.draft.text.trim().to_owned()
        } else {
            self.scoped_drafts
                .get(&binding.draft_key)
                .map(|text| text.trim().to_owned())
                .unwrap_or_default()
        };
        if !current.is_empty() {
            return false;
        }
        if active_key == binding.draft_key {
            self.draft.replace_text(binding.prompt.clone());
            self.record_active_draft();
        } else {
            self.scoped_drafts
                .insert(binding.draft_key.clone(), binding.prompt.clone());
            self.session_draft_scopes.insert(binding.draft_key.clone());
        }
        self.sync_draft_persistence();
        true
    }

    /// Acknowledges an accepted submission by its ID. Only a matching pending submission whose
    /// draft scope still holds the sent prompt is cleared; newer edits and stale acks are kept.
    pub fn acknowledge_submission(&mut self, submit_id: u64) -> bool {
        let Some(pending) = self.pending_submissions.remove(&submit_id) else {
            return false;
        };
        let active_key = self.draft_key();
        let current = if active_key == pending.draft_key {
            Some(self.draft.text.clone())
        } else {
            self.scoped_drafts.get(&pending.draft_key).cloned()
        };
        let matches = current
            .as_deref()
            .is_some_and(|text| !text.is_empty() && text.trim() == pending.prompt.trim());
        if !matches {
            return false;
        }
        if active_key == pending.draft_key {
            self.draft.replace_text("");
        }
        self.scoped_drafts.remove(&pending.draft_key);
        self.session_draft_scopes.remove(&pending.draft_key);
        self.sync_draft_persistence();
        true
    }

    /// Applies a direct draft-save acknowledgement (the poll hook applies queued ones).
    pub fn apply_draft_ack(&mut self, ack: DraftAck) -> bool {
        self.draft_store.apply_ack(ack)
    }

    fn apply_draft_acks(&mut self) -> bool {
        let acks = self.draft_store.take_acks();
        let mut changed = false;
        for ack in acks {
            if self.draft_store.apply_ack(ack) {
                changed = true;
            }
        }
        changed
    }

    /// Filters the sidebar by project (`None` shows all threads) without mutating any thread.
    pub fn select_project(&mut self, project_id: Option<String>) -> bool {
        let old_scope = self.draft_key();
        self.navigation_seq = self.navigation_seq.wrapping_add(1);
        let project_changed = self.selected_project_id != project_id;
        let mut changed = project_changed;
        self.selected_project_id = project_id;
        changed |= self.cancel_branch_parent();
        if project_changed {
            changed |= self.memory_scope_changed();
        }
        if changed {
            let new_scope = self.draft_key();
            self.transition_scope(old_scope, new_scope);
        }
        changed |= self.sync_visible_diagnostics();
        changed
    }

    /// Starts a local empty chat. No server thread is created until the first send.
    pub fn start_new_chat(&mut self) -> bool {
        let old_scope = self.draft_key();
        self.navigation_seq = self.navigation_seq.wrapping_add(1);
        if self.comparison.open {
            let _ = self.dismiss_comparison();
        }
        let mut changed = self.selected_thread_id.is_some()
            || self.selected_snapshot.is_some()
            || self.snapshot_status != LoadState::Idle;
        changed |= self.cancel_branch_parent();
        self.selected_thread_id = None;
        self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
        self.selected_snapshot = None;
        self.selected_snapshot_order = 0;
        self.snapshot_status = LoadState::Idle;
        let new_scope = self.draft_key();
        self.transition_scope(old_scope, new_scope);
        changed |= self.sync_visible_diagnostics();
        changed
    }

    /// Selects an existing thread, advances the snapshot selection token and dispatches a
    /// snapshot fetch while preserving the current project filter and draft scope.
    pub fn select_thread(&mut self, thread_id: &str) -> bool {
        if self.removed_thread_ids.contains(thread_id) {
            return false;
        }
        let old_scope = self.draft_key();
        self.navigation_seq = self.navigation_seq.wrapping_add(1);
        let same_thread = self.selected_thread_id.as_deref() == Some(thread_id);
        if self.comparison.open && self.comparison.thread_id.as_deref() != Some(thread_id) {
            let _ = self.dismiss_comparison();
        }
        // The editor still belongs to old_scope. Clean the destination's stored
        // incognito copy before changing the identity of the active editor.
        let known_thread = self
            .threads
            .as_ref()
            .and_then(|threads| threads.iter().find(|thread| thread.id == thread_id))
            .cloned()
            .or_else(|| {
                self.selected_snapshot
                    .as_ref()
                    .filter(|snapshot| snapshot.thread.id == thread_id)
                    .map(|snapshot| snapshot.thread.clone())
            });
        if let Some(summary) = known_thread {
            let order = self.thread_orders.get(thread_id).copied().unwrap_or(0);
            let _ =
                self.apply_thread_incognito_metadata(std::slice::from_ref(&summary), order, false);
        }
        self.selected_thread_id = Some(thread_id.to_owned());
        self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
        self.memory_inspector.inspected_turn_id = None;
        self.memory_inspector.highlighted_memory_id = None;
        let _ = self.cancel_branch_parent();
        let destination_scope = self.thread_scope_key(thread_id);
        let _ = self.branch_errors.remove(&destination_scope);
        let _ = self.fork_errors.remove(&destination_scope);
        if !same_thread {
            self.selected_snapshot = None;
            self.selected_snapshot_order = 0;
        }
        let new_scope = self.draft_key();
        self.unresolved_thread_scopes.insert(new_scope.clone());
        self.dispatch_thread_snapshot(thread_id);
        self.transition_scope(old_scope, new_scope);
        let _ = self.sync_visible_diagnostics();
        true
    }

    fn dispatch_thread_snapshot(&mut self, thread_id: &str) {
        let dispatch_order = self.next_order();
        self.snapshot_status = LoadState::Loading;
        let pending = PendingRequest {
            kind: ResourceKind::ThreadSnapshot,
            selection_seq: self.selection_seq,
            thread_id: Some(thread_id.to_owned()),
            snapshot_token: self.thread_selection_seq,
            dispatch_order,
        };
        match self.runtime.request_thread_snapshot(thread_id) {
            Ok(request_id) => {
                self.pending_requests.insert(request_id, pending);
            }
            Err(error) => {
                self.apply_snapshot_error(Some(&pending), BackendError::from(error));
            }
        }
    }

    /// Records a user model selection so an older catalog reply cannot replace it.
    pub fn select_model(&mut self, selection: ModelSelection) {
        self.selected_model = Some(selection);
        self.selection_seq = self.selection_seq.wrapping_add(1);
        self.model_fallback_notice = None;
    }

    /// Selects a model by its wire ID (`auto` or a provider model ID).
    pub fn select_model_id(&mut self, model_id: &str) {
        self.select_model(model_selection_from_wire(model_id));
    }

    /// Exact wire request ID for the selected model (`"auto"` or the provider's exact ID).
    pub fn selected_model_request_id(&self) -> String {
        match &self.selected_model {
            Some(selection) => selection.to_string(),
            None => AUTO_MODEL_ID.to_owned(),
        }
    }

    /// Opens the model picker with an empty search field.
    pub fn toggle_model_picker(&mut self) {
        let opening = !self.model_picker_open;
        self.model_picker_open = opening;
        self.model_filter = rune::TextEdit::default();
        if opening {
            self.memory_mode_menu_open = false;
        }
    }

    /// Closes the model picker and clears its search query without changing the selection.
    pub fn close_model_picker(&mut self) {
        self.model_picker_open = false;
        self.model_filter = rune::TextEdit::default();
    }

    /// Attaches an explicit managed configuration (used by packaged startup and integration
    /// tests). No runtime transport is created until the owned child reports verified readiness.
    pub fn attach_managed_server_config(&mut self, config: ManagedServerConfig) -> bool {
        self.managed_server = ManagedServerClient::new(config);
        self.managed_server
            .set_waker_from(&self.runtime.waker_handle());
        self.managed_active = true;
        self.managed_generation = 0;
        self.managed_ready = false;
        self.managed_connected_once = false;
        self.managed_origin = None;
        self.connection_status = ConnectionStatus::Connecting;
        self.health_status = LoadState::Loading;
        self.last_error = None;
        true
    }

    /// Discovers writable app data directories and configures the managed server for `origin`.
    pub fn attach_managed_server(
        &mut self,
        package: ManagedServerPackage,
        origin: &str,
    ) -> Result<(), ManagedServerError> {
        let dirs = AppDirs::new(APP_DIR_ID).ok_or_else(|| {
            ManagedServerError::new(
                crate::server_process::ManagedServerErrorKind::DataDirectory,
                "app data directory is unavailable for the local server",
            )
        })?;
        let config = ManagedServerConfig::for_app_data(package, origin, dirs.data())?;
        self.attach_managed_server_config(config);
        Ok(())
    }

    /// Surfaces a managed configuration/discovery failure before any server or user request
    /// exists, keeping the shell open for a later retry where possible.
    pub fn attach_managed_server_failure(&mut self, error: ManagedServerError) {
        self.managed_server = ManagedServerClient::failed(error.clone());
        self.managed_server
            .set_waker_from(&self.runtime.waker_handle());
        self.managed_active = true;
        self.managed_generation = 0;
        self.managed_ready = false;
        self.managed_connected_once = false;
        self.managed_origin = None;
        self.apply_managed_failure(error);
    }

    /// Applies a non-deterministic startup plan while preserving the three packaged-installation
    /// states from the original discovery lookup, even when CLI `--server`, `ANVIL_SERVER_URL` or
    /// the saved preference selects an explicit external target.
    pub fn configure_startup_server(
        &mut self,
        config: &StartupConfig,
        managed_lookup: Result<Option<ManagedServerPackage>, ManagedServerError>,
    ) -> Result<(), String> {
        if config.deterministic {
            return Ok(());
        }
        self.managed_installation = ManagedServerInstallation::from_lookup(managed_lookup);
        if config.source == ServerSource::ManagedPackage {
            match &self.managed_installation {
                ManagedServerInstallation::Installed(package) => {
                    if let Err(error) =
                        self.attach_managed_server(package.clone(), &config.server_url)
                    {
                        self.attach_managed_server_failure(error);
                    }
                }
                ManagedServerInstallation::DiscoveryFailed(error) => {
                    self.attach_managed_server_failure(error.clone());
                }
                ManagedServerInstallation::Unbundled => {
                    self.attach_managed_server_failure(ManagedServerError::new(
                        ManagedServerErrorKind::Discovery,
                        "packaged local server discovery did not produce an installation",
                    ));
                }
            }
        } else if let Err(error) = self.runtime.connect(&config.server_url) {
            return Err(error.to_string());
        }
        Ok(())
    }

    fn apply_managed_failure(&mut self, error: ManagedServerError) -> bool {
        let error = BackendError::new(error.message);
        let changed = self.connection_status != ConnectionStatus::Error(error.clone())
            || self.last_error.as_ref() != Some(&error);
        self.connection_status = ConnectionStatus::Error(error.clone());
        self.health_status = LoadState::Failed(error.clone());
        self.last_error = Some(error);
        changed
    }

    fn apply_managed_server_events(&mut self) -> bool {
        let events = self.managed_server.drain_events();
        let mut changed = false;
        for event in events {
            changed |= self.apply_managed_server_event(event);
        }
        changed
    }

    /// Applies one controller event with stale-generation rejection. Public so state-transition
    /// tests can prove an old generation cannot overwrite a newer ready or crashed state.
    pub fn apply_managed_server_event(&mut self, event: ManagedServerEvent) -> bool {
        if !self.managed_active {
            return false;
        }
        let generation = event.generation();
        if generation < self.managed_generation {
            return false;
        }
        match event {
            ManagedServerEvent::Ready {
                generation, origin, ..
            } => {
                self.managed_generation = generation;
                self.managed_ready = true;
                self.managed_origin = Some(origin.clone());
                let initial = self.runtime.server_url().is_none() && !self.managed_connected_once;
                if initial {
                    if let Err(error) = self.runtime.connect(&origin) {
                        self.managed_ready = false;
                        self.runtime.suspend_network();
                        return self.apply_managed_failure(ManagedServerError::new(
                            crate::server_process::ManagedServerErrorKind::Configuration,
                            error.to_string(),
                        ));
                    }
                    self.managed_connected_once = true;
                    self.last_error = None;
                    if self.on_ready_received && !self.startup_suppressed && !self.startup_started {
                        self.connection_status = ConnectionStatus::Connecting;
                        self.begin_startup();
                    } else if !self.startup_started
                        && self.connection_status != ConnectionStatus::Connecting
                    {
                        self.connection_status = ConnectionStatus::Connecting;
                    }
                    true
                } else {
                    match self.reconnect(&origin) {
                        Ok(_) => {
                            self.managed_connected_once = true;
                            self.last_error = None;
                            true
                        }
                        Err(error) => {
                            self.managed_ready = false;
                            self.runtime.suspend_network();
                            self.apply_managed_failure(ManagedServerError::new(
                                crate::server_process::ManagedServerErrorKind::Configuration,
                                error.to_string(),
                            ))
                        }
                    }
                }
            }
            ManagedServerEvent::Failed { generation, error } => {
                self.managed_generation = generation;
                self.managed_ready = false;
                // Retire the old worker generation and streams immediately so no request can
                // reach a crashed replacement listener and stale replies cannot overwrite error.
                self.runtime.suspend_network();
                self.apply_managed_failure(error)
            }
            ManagedServerEvent::Exited {
                generation,
                message,
            } => {
                if generation != self.managed_generation {
                    return false;
                }
                self.managed_ready = false;
                self.runtime.suspend_network();
                let error = BackendError::new(message);
                let changed = self.connection_status != ConnectionStatus::Error(error.clone())
                    || self.last_error.as_ref() != Some(&error);
                self.connection_status = ConnectionStatus::Error(error.clone());
                self.health_status = LoadState::Failed(error.clone());
                self.last_error = Some(error);
                changed
            }
        }
    }

    /// Synchronously stops only an owned managed child on exit hooks. Attached external servers
    /// and unrelated listeners are never touched by this path.
    pub fn shutdown_managed_server_blocking(&mut self) {
        self.managed_ready = false;
        self.managed_server.shutdown_blocking();
    }

    /// Starts the independent startup loads once after the first frame when a live transport
    /// exists. Deterministic scenes suppress this by leaving no transport or setting the flag.
    /// Managed starts wait until the owned child reports verified readiness, without dispatching
    /// any user-facing resource request before that point.
    pub fn begin_startup(&mut self) -> bool {
        if self.startup_suppressed {
            return false;
        }
        self.on_ready_received = true;
        if self.managed_active && !self.managed_ready {
            return false;
        }
        if self.startup_started || !self.runtime.has_transport() {
            return false;
        }
        self.startup_started = true;
        self.dispatch_startup_requests();
        true
    }

    /// The old worker wakes us after its write returns. Only reads dispatched
    /// beyond this point can resolve that scope, including on repeated reconnects.
    fn resume_retired_writes(&mut self) -> bool {
        let mut ready = Vec::new();
        self.retiring_writes.retain(|scope, id| {
            if self.runtime.write_executing(*id) {
                true
            } else {
                ready.push(scope.clone());
                false
            }
        });
        let changed = !ready.is_empty();
        for scope in ready {
            if let Some(kind) = self.reconcile_kinds.get(&scope).cloned() {
                self.schedule_reconciliation(&scope, kind);
            }
        }
        changed
    }

    /// Advances the connection generation, retires abandoned stream/turn state, resets
    /// server-specific caches when the origin changes and re-issues startup requests.
    pub fn reconnect(&mut self, origin: &str) -> Result<ConnectionGen, RuntimeError> {
        let old_scope = self.draft_key();
        let old_origin = self.runtime.server_url().map(str::to_owned);
        let generation = self.runtime.connect(origin)?;
        let _ = self.dismiss_comparison();
        let origin_changed = old_origin.as_deref() != self.runtime.server_url();
        if origin_changed {
            self.reconcile_blocked_scopes.clear();
            self.reconcile_kinds.clear();
            self.reconcile_min_orders.clear();
            self.retiring_writes.clear();
        } else {
            let sends = self.active_sends.iter().map(|(&id, send)| {
                (
                    id,
                    self.recovery_scope_for_send(send),
                    Self::reconcile_kind_for_send(send),
                )
            });
            let steers = self.active_steers.iter().map(|(&id, steer)| {
                (
                    id,
                    self.recovery_scope_for_steer(steer),
                    ReconcileKind::ThreadSnapshot(steer.thread_id.clone()),
                )
            });
            let readers = self
                .active_streams
                .iter()
                .filter(|(_, binding)| {
                    binding.turn_id.is_none()
                        || self
                            .turn_state
                            .turn(&binding.thread_id)
                            .is_some_and(|live| !live.completion_received())
                })
                .map(|(&id, binding)| {
                    (
                        id,
                        self.thread_scope_key(&binding.thread_id),
                        ReconcileKind::ThreadSnapshot(binding.thread_id.clone()),
                    )
                });
            let reverts = self.pending_reverts.iter().map(|(&id, target)| {
                (
                    id,
                    self.thread_scope_key(&target.thread_id),
                    ReconcileKind::ThreadSnapshot(target.thread_id.clone()),
                )
            });
            let forks = self.pending_forks.iter().map(|(&id, target)| {
                (
                    id,
                    self.thread_scope_key(&target.source_thread_id),
                    ReconcileKind::Threads,
                )
            });
            let renames = self.pending_renames.iter().map(|(&id, target)| {
                (
                    id,
                    self.thread_scope_key(&target.thread_id),
                    ReconcileKind::ThreadSnapshot(target.thread_id.clone()),
                )
            });
            let deletes = self.pending_deletes.iter().map(|(&id, target)| {
                (
                    id,
                    self.thread_scope_key(&target.thread_id),
                    ReconcileKind::Threads,
                )
            });
            let memory_modes = self.pending_memory_modes.iter().map(|(&id, target)| {
                (
                    id,
                    self.thread_scope_key(&target.thread_id),
                    ReconcileKind::ThreadSnapshot(target.thread_id.clone()),
                )
            });
            let uncertain: Vec<_> = sends
                .chain(steers)
                .chain(readers)
                .chain(reverts)
                .chain(forks)
                .chain(renames)
                .chain(deletes)
                .chain(memory_modes)
                .collect();
            for (id, scope, kind) in uncertain {
                if self.runtime.write_executing(id) {
                    self.retiring_writes.entry(scope.clone()).or_insert(id);
                }
                if self.reconcile_blocked_scopes.insert(scope.clone()) {
                    self.reconcile_kinds.insert(scope.clone(), kind);
                    let order = self.next_order();
                    self.reconcile_min_orders.insert(scope.clone(), order);
                    self.set_send_error(
                        &scope,
                        "Connection restarted before the request outcome was known. Refreshing server state without resending the write.".to_owned(),
                        None,
                    );
                }
            }
        }
        let mut changed = self.turn_state.retire_all_live();
        self.turn_state.cancel_approval_resolutions();
        self.pending_requests.clear();
        // Task 07.04: downloads never survive a generation change (their old
        // replies are dropped), and in-flight uncertain sends keep their
        // attachment watch so the reconciling snapshot can still consume
        // chips the server accepted. An origin change drops server-specific
        // bytes and watches entirely.
        self.pending_attachment_downloads.clear();
        let interrupted_exports: Vec<PendingExport> = self
            .pending_exports
            .drain()
            .map(|(_, pending)| pending)
            .collect();
        for pending in interrupted_exports {
            self.export_statuses.insert(
                pending.scope_key,
                ExportStatus::Failed("Export interrupted by connection restart".to_owned()),
            );
        }
        if origin_changed {
            self.downloaded_attachments.clear();
            self.attachment_download_errors.clear();
            self.pending_attachment_reconciliations.clear();
        } else {
            for send in self.active_sends.values() {
                if matches!(
                    Self::reconcile_kind_for_send(send),
                    ReconcileKind::ThreadSnapshot(_)
                ) && !send.attachment_local_ids.is_empty()
                {
                    self.pending_attachment_reconciliations.insert(
                        self.recovery_scope_for_send(send),
                        PendingAttachmentReconcile {
                            client_message_id: send.client_message_id.clone(),
                            scopes: vec![send.attachment_draft_key.clone(), send.draft_key.clone()],
                            local_ids: send.attachment_local_ids.clone(),
                            draft_key: send.draft_key.clone(),
                            prompt: send.prompt.clone(),
                        },
                    );
                }
            }
            for steer in self.active_steers.values() {
                if !steer.attachment_local_ids.is_empty() {
                    self.pending_attachment_reconciliations.insert(
                        self.recovery_scope_for_steer(steer),
                        PendingAttachmentReconcile {
                            client_message_id: steer.client_message_id.clone(),
                            scopes: vec![
                                steer.attachment_draft_key.clone(),
                                steer.draft_key.clone(),
                            ],
                            local_ids: steer.attachment_local_ids.clone(),
                            draft_key: steer.draft_key.clone(),
                            prompt: steer.prompt.clone(),
                        },
                    );
                }
            }
        }
        let _ = self.dismiss_comparison();
        self.active_sends.clear();
        self.active_steers.clear();
        self.active_streams.clear();
        self.pending_interrupts.clear();
        self.requested_interrupts.clear();
        self.pending_approval_decisions.clear();
        self.pending_reverts.clear();
        self.pending_comparison_reverts.clear();
        self.pending_forks.clear();
        self.pending_renames.clear();
        self.pending_deletes.clear();
        self.pending_project_creates.clear();
        self.pending_project_updates.clear();
        self.pending_project_deletes.clear();
        self.pending_thread_projects.clear();
        self.pending_memory_modes.clear();
        self.queued_memory_modes.clear();
        self.memory_mode_errors.clear();
        self.pending_mcp_requests.clear();
        self.pending_mcp_updates.clear();
        self.queued_mcp_updates.clear();
        self.mcp_update_errors.clear();
        self.mcp_server_update_orders.clear();
        self.discarded_mcp_requests.clear();
        self.mcp_settings.servers = None;
        self.mcp_settings.status = LoadState::Idle;
        self.mcp_settings.request_generation = self.mcp_settings.request_generation.wrapping_add(1);
        self.pending_copilot_auth.clear();
        self.pending_copilot_start.clear();
        self.pending_copilot_polls.clear();
        self.pending_copilot_disconnect.clear();
        self.discarded_copilot_requests.clear();
        self.copilot.flow = None;
        self.copilot.auth = None;
        self.copilot.auth_status = LoadState::Idle;
        self.copilot.error = None;
        self.copilot.generation = self.copilot.generation.wrapping_add(1);
        self.copilot.auth_seq = self.copilot.auth_seq.wrapping_add(1);
        self.pending_quota_requests.clear();
        self.discarded_quota_requests.clear();
        self.settings.quota = None;
        self.settings.status = LoadState::Idle;
        self.settings.quota_stale = false;
        self.settings.request_generation = self.settings.request_generation.wrapping_add(1);
        self.pending_memory_snapshots.clear();
        self.pending_profile_updates.clear();
        self.pending_fact_creates.clear();
        self.pending_fact_updates.clear();
        self.pending_fact_deletes.clear();
        self.pending_episode_deletes.clear();
        self.pending_memory_feedback.clear();
        self.pending_uploads.clear();
        if origin_changed {
            self.staged_attachments.clear();
            self.pending_attachment_deletes.clear();
            self.attachment_cleanup_issued.clear();
            self.attachment_cleanup_failures.clear();
            self.attachment_drop_hover = false;
        } else {
            // Old-generation removal replies are dropped too: chips stuck in
            // `Removing…` become removable again with a visible error, and
            // their IDs leave the issued set so an explicit retry may send
            // the cleanup the interrupted attempt never confirmed.
            let interrupted_deletes: Vec<String> = self
                .pending_attachment_deletes
                .values()
                .map(|target| target.attachment_id.clone())
                .collect();
            self.pending_attachment_deletes.clear();
            for attachment_id in &interrupted_deletes {
                self.attachment_cleanup_issued.remove(attachment_id);
            }
            for entries in self.staged_attachments.values_mut() {
                for entry in entries.iter_mut() {
                    if entry.removing {
                        entry.removing = false;
                        entry.delete_error =
                            Some("Removal interrupted by connection restart".to_owned());
                    }
                }
            }
            // The old generation's upload replies are dropped; never leave
            // in-flight staged files stuck in `Uploading` or let a stale
            // reply flip them to Ready after the connection restarted.
            for entries in self.staged_attachments.values_mut() {
                for entry in entries.iter_mut() {
                    if entry.status == AttachmentStageStatus::Uploading {
                        entry.status = AttachmentStageStatus::Error;
                        entry.error = Some("Upload interrupted by connection restart".to_owned());
                    }
                }
            }
        }
        self.memory_facts = MemoryFactsUi::default();
        self.memory_manage = MemoryManageUi::default();
        self.memory_inspector.snapshot = None;
        self.memory_inspector.loaded_scope_key = None;
        self.memory_inspector.status = LoadState::Idle;
        self.memory_inspector.status_scope_key = None;
        self.memory_inspector.highlighted_memory_id = None;
        self.memory_inspector.inspected_turn_id = None;
        self.memory_inspector.request_generation =
            self.memory_inspector.request_generation.wrapping_add(1);
        self.memory_mode_menu_open = false;
        self.project_editor = None;
        self.project_action_error = None;
        self.thread_project_menu_open = None;
        self.thread_action_errors.clear();
        self.thread_menu_open = None;
        self.renaming_thread_id = None;
        self.rename_title.replace_text("");
        self.delete_confirmation_thread_id = None;
        self.branch_errors.clear();
        self.branch_error = None;
        self.fork_errors.clear();
        self.pending_snapshot_refreshes.clear();
        self.pending_reconciliations.clear();
        self.pending_submissions.clear();
        self.submit_intents.clear();
        self.steer_intents.clear();
        if origin_changed {
            self.authoritative_running_turns.clear();
            self.stream_accept_orders.clear();
            self.running_recovery_notices.clear();
            self.health = None;
            self.catalog = None;
            self.projects = None;
            self.threads = None;
            self.health_status = LoadState::Idle;
            self.catalog_status = LoadState::Idle;
            self.projects_status = LoadState::Idle;
            self.threads_status = LoadState::Idle;
            self.selected_thread_id = None;
            self.selected_project_id = None;
            self.selected_snapshot = None;
            self.selected_snapshot_order = 0;
            self.snapshot_status = LoadState::Idle;
            self.selected_model = None;
            self.selection_seq = 0;
            self.model_picker_open = false;
            self.model_filter = rune::TextEdit::default();
            self.model_fallback_notice = None;
            self.branch_parent = None;
            self.thread_refresh_serial.clear();
            self.completed_refresh_turns.clear();
            self.turn_terminal_orders.clear();
            self.thread_snapshot_watermarks.clear();
            self.thread_list_watermark = 0;
            self.thread_orders.clear();
            self.thread_memory_modes.clear();
            self.new_chat_memory_modes.clear();
            self.queued_memory_modes.clear();
            self.unresolved_thread_scopes.clear();
            self.unreconciled_terminal_turns.clear();
            self.removed_thread_ids.clear();
            self.server_incognito_scopes.clear();
            self.incognito_scopes = self.local_incognito_scopes.clone();
        } else {
            self.selected_snapshot = None;
            self.selected_snapshot_order = 0;
            self.snapshot_status = LoadState::Idle;
        }
        self.startup_started = true;
        self.dispatch_startup_requests();
        if let Some(thread_id) = self.selected_thread_id.clone() {
            self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
            let scope = self.thread_scope_key(&thread_id);
            self.unresolved_thread_scopes.insert(scope.clone());
            if !self.reconcile_blocked_scopes.contains(&scope)
                || self.retiring_writes.contains_key(&scope)
            {
                self.dispatch_thread_snapshot(&thread_id);
            }
        }
        for (scope, kind) in self.reconcile_kinds.clone() {
            if !self.retiring_writes.contains_key(&scope) {
                self.dispatch_reconciliation_read(&scope, kind);
            }
        }
        let new_scope = self.draft_key();
        if old_scope != new_scope {
            self.transition_scope(old_scope, new_scope);
        }
        if origin_changed && self.settings.open {
            let active_origin = self
                .runtime
                .server_url()
                .unwrap_or(DEFAULT_SERVER_URL)
                .to_owned();
            if self.server_url_input.text != active_origin {
                self.server_url_input.replace_text(active_origin);
            }
        }
        self.sync_turn_thread_flags();
        changed |= self.sync_visible_diagnostics();
        if self.memory_inspector.open {
            let _ = self.dispatch_memory_snapshot(false);
        }
        if self.mcp_settings.open {
            let _ = self.dispatch_mcp_servers(McpRequestKind::List);
        }
        if self.copilot.open {
            let _ = self.dispatch_copilot_auth();
        }
        if self.settings.open {
            let _ = self.dispatch_quota_request();
        }
        let _ = changed;
        Ok(generation)
    }

    /// Retries the current server origin (or the loopback default), invalidating stale replies.
    /// In managed mode this asks the controller to reuse a live healthy child or restart a
    /// crashed one; the runtime reconnects only after the next verified ready event. Failed
    /// packaged-installation discovery fails closed instead of reconnecting to an unverified
    /// fallback listener; an explicit external target remains retryable as itself.
    pub fn retry(&mut self) -> bool {
        if let ManagedServerInstallation::DiscoveryFailed(error) = &self.managed_installation {
            let explicit_external_active =
                !self.managed_active && self.runtime.server_url().is_some();
            if !explicit_external_active {
                let error = error.clone();
                return self.apply_managed_failure(error);
            }
        }
        if self.managed_active && self.managed_server.is_configured() {
            self.managed_ready = false;
            self.runtime.suspend_network();
            self.connection_status = ConnectionStatus::Connecting;
            self.health_status = LoadState::Loading;
            self.last_error = None;
            self.managed_server.request_start();
            return true;
        }
        let origin = self
            .runtime
            .server_url()
            .unwrap_or(DEFAULT_SERVER_URL)
            .to_owned();
        match self.reconnect(&origin) {
            Ok(_) => true,
            Err(error) => {
                let error = BackendError::from(error);
                let changed = self.last_error.as_ref() != Some(&error);
                self.connection_status = ConnectionStatus::Error(error.clone());
                self.health_status = LoadState::Failed(error.clone());
                self.last_error = Some(error);
                changed
            }
        }
    }

    fn dispatch_startup_requests(&mut self) {
        self.connection_status = ConnectionStatus::Connecting;
        self.last_error = None;
        for kind in [
            ResourceKind::Health,
            ResourceKind::Catalog,
            ResourceKind::Projects,
            ResourceKind::Threads,
        ] {
            self.dispatch_resource(kind);
        }
    }

    fn dispatch_resource(&mut self, kind: ResourceKind) {
        let dispatch_order = self.next_order();
        self.set_resource_status(kind, LoadState::Loading);
        let pending = PendingRequest {
            kind,
            selection_seq: self.selection_seq,
            thread_id: None,
            snapshot_token: 0,
            dispatch_order,
        };
        let result = match kind {
            ResourceKind::Health => self.runtime.request_health(),
            ResourceKind::Catalog => self.runtime.request_catalog(),
            ResourceKind::Projects => self.runtime.request_projects(),
            ResourceKind::Threads => self.runtime.request_threads(),
            ResourceKind::ThreadSnapshot => return,
        };
        match result {
            Ok(request_id) => {
                self.pending_requests.insert(request_id, pending);
            }
            Err(error) => {
                self.apply_resource_error(kind, BackendError::from(error));
            }
        }
    }

    pub fn schedule_at(&mut self, due_at: f64, work: ScheduledWork) -> u64 {
        self.runtime.schedule_at(due_at, work)
    }

    fn drain_inbox(&mut self, t: f64, tx: &mut Tx) -> bool {
        let mut changed = false;
        for _ in 0..MAX_MESSAGES_PER_POLL {
            match self.runtime.poll_inbox() {
                InboxPoll::Message(message) => {
                    if self.apply(*message) {
                        changed = true;
                    }
                }
                InboxPoll::Empty | InboxPoll::Disconnected => return changed,
            }
        }
        // Bounded work per frame: wake immediately to continue on the next turn.
        tx.wake_at(t);
        changed
    }

    fn run_due_work(&mut self, now: f64) -> bool {
        let mut changed = false;
        while let Some(work) = self.runtime.take_due(now) {
            match work {
                ScheduledWork::Apply(message) => {
                    if self.apply(*message) {
                        changed = true;
                    }
                }
                ScheduledWork::Submit(command) => {
                    if self.runtime.is_network_suspended()
                        || command.generation() != self.runtime.generation()
                    {
                        continue;
                    }
                    if let Err(error) = self.runtime.try_send(command) {
                        let error = BackendError::from(error);
                        if self.apply_resource_error(ResourceKind::Health, error) {
                            changed = true;
                        }
                    }
                }
            }
        }
        changed
    }
}

/// Builds the root element tree for `anvil-desktop`.
pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    crate::views::markdown::prepare_view(state);
    crate::views::sources::prepare_view(state);
    cx.zoom(state.text_scale());
    match state.scene {
        SceneMode::Shell => shell_view(state, cx),
        SceneMode::RenderingProbe => crate::views::probe::view(state, cx),
        SceneMode::Workspace => workspace_view(state, cx),
    }
}

fn workspace_view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let (window_width, window_height) = cx.window_size();
    let drawer_width = if window_width < 900.0 { 216.0 } else { 304.0 };
    let mcp_width = if window_width < 900.0 { 248.0 } else { 360.0 };
    let copilot_width = if window_width < 900.0 { 248.0 } else { 360.0 };
    let settings_width = if window_width < 700.0 {
        window_width
    } else if window_width < 900.0 {
        248.0
    } else {
        360.0
    };
    let compare_width = if window_width <= 520.0 {
        window_width
    } else if window_width < 900.0 {
        248.0
    } else {
        360.0
    };
    let main = crate::views::timeline::view(state, cx)
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0);
    let workspace = crate::views::sidebar::view_with_main(state, cx, main)
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0);
    let narrow_compare_full = state.comparison.open && window_width <= 520.0;
    let narrow_settings_full = state.settings.open && window_width < 700.0;
    let mut body = row()
        .key("workspace-body")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .min_w(0.0);
    if !narrow_compare_full && !narrow_settings_full {
        body = body.child(workspace);
    }
    if let Some(dialog) = crate::views::dialogs::mcp::view(state, &kit, &tokens, mcp_width) {
        body = body.child(dialog);
    } else if let Some(dialog) =
        crate::views::dialogs::copilot::view(state, &kit, &tokens, copilot_width)
    {
        body = body.child(dialog);
    } else if let Some(dialog) =
        crate::views::dialogs::settings::view(state, &kit, &tokens, settings_width)
    {
        body = body.child(dialog);
    } else if let Some(dialog) =
        crate::views::dialogs::compare::view(state, &kit, &tokens, compare_width)
    {
        body = body.child(dialog);
    } else if let Some(drawer) = crate::views::memory::view(state, &kit, &tokens, drawer_width) {
        body = body.child(drawer);
    }
    let mut root = col()
        .key("workspace-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(crate::views::topbar::view(state, window_width))
        .child(body);
    if let Some(overlay) =
        crate::views::dialogs::switcher::view(state, &kit, &tokens, window_width, window_height)
    {
        root = root.child(overlay);
    }
    root
}

fn shell_view(state: &AppState, _cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let action_text = if state.activations == 0 {
        "Activate control".to_string()
    } else {
        format!("Activated ({})", state.activations)
    };
    let theme_name = if state.dark { "dark" } else { "light" };
    let toggle_label = if state.dark {
        "Theme: Dark"
    } else {
        "Theme: Light"
    };

    let action_button = el()
        .key("shell-action")
        .role("button")
        .label("Verify focus action")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(16.0)
        .py(10.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_accent)
        .on_press(|s: &mut AppState| s.activations += 1)
        .child(
            text(action_text)
                .font(kit.ty.ui_medium)
                .color(kit.c.submit_fg),
        );

    let theme_toggle = el()
        .key("theme-toggle")
        .role("switch")
        .label(format!("Toggle dark theme ({toggle_label})"))
        .checked(state.dark)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(16.0)
        .py(10.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong)
        .on_press(|s: &mut AppState| {
            let _ = s.toggle_theme_preference();
        })
        .child(
            text(toggle_label)
                .font(kit.ty.ui_medium)
                .color(tokens.secondary_foreground),
        );

    let controls = row()
        .key("shell-controls")
        .gap(12.0)
        .child(action_button)
        .child(theme_toggle);

    let mono_regular = kit.ty.mono;
    let mono_bold = TextStyle {
        weight: 700.0,
        ..mono_regular
    };
    let mono_italic = mono_regular.italic();

    let code_sample = col()
        .key("code-sample-card")
        .role("region")
        .label("Code sample")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Code sample · OpenMono")
                .key("code-sample-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_accent),
        )
        .child(
            text("fn theme_token(dark: bool) -> &'static str { \"#000000\" }")
                .key("code-sample-regular")
                .font(mono_regular)
                .color(kit.c.text_base),
        )
        .child(
            text("// Bold: OpenMono 700 — 0123456789 != === ->")
                .key("code-sample-bold")
                .font(mono_bold)
                .color(kit.c.text_base),
        )
        .child(
            text("/* Italic: café — λx. x + 1 */")
                .key("code-sample-italic")
                .font(mono_italic)
                .color(kit.c.text_muted),
        );

    let content_region = col()
        .key("content-region")
        .role("region")
        .label("Anvil Workspace")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_h(0.0)
        .padding(24.0)
        .gap(16.0)
        .radius(kit.radius.lg)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text("Anvil Desktop")
                .key("shell-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base),
        )
        .child(
            text(format!(
                "Shell ready (activations: {}, theme: {})",
                state.activations, theme_name
            ))
            .key("shell-status")
            .font(kit.ty.ui)
            .color(kit.c.text_muted),
        )
        .child(controls)
        .child(crate::views::status::view(state))
        .child(
            text("Unicode coverage: café — naïve · λx → x · αβγ · 日本語 · ✓")
                .key("non-ascii-sample")
                .font(kit.ty.ui)
                .color(kit.c.text_base),
        )
        .child(code_sample)
        .child(
            text("OpenMono 1.001 (SIL OFL 1.1) · System sans + glyph fallback")
                .key("font-license")
                .font(kit.ty.caption())
                .color(kit.c.text_faint),
        );

    col()
        .key("shell")
        .role("main")
        .label("Anvil Desktop")
        .w_full()
        .h_full()
        .fill(kit.c.page)
        .padding(24.0)
        .items_center()
        .justify_center()
        .child(content_region)
}

/// Wires both the math worker waker and the backend worker runtime into Rune's frame loop.
pub fn setup(state: &mut AppState, wake: Waker) {
    state.math.0.set_waker(wake.clone());
    state.draft_store.set_waker(wake.clone());
    state.preferences_store.set_waker(wake.clone());
    state.managed_server.set_waker(wake.clone());
    state.runtime.setup(wake);
    state.managed_server.start();
}

/// Backwards-compatible setup hook name from 00.04; wires the full app runtime.
pub fn setup_math_waker(state: &mut AppState, wake: Waker) {
    setup(state, wake);
}

/// Polls math changes, drains ordered backend messages, runs due work and schedules the
/// earliest remaining deadline. Returns true only when visible state changed.
pub fn poll(state: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    let mut changed = state.math.0.changed();
    if changed {
        state.math_generation = state.math_generation.wrapping_add(1);
    }
    for copy_state in state.markdown_copy_states.values_mut() {
        if copy_state.poll(t) {
            changed = true;
        }
    }
    for copy_state in state.answer_copy_states.values_mut() {
        if copy_state.poll(t) {
            changed = true;
        }
    }
    for copy_state in state.artifact_copy_states.values_mut() {
        if copy_state.poll(t) {
            changed = true;
        }
    }
    if state.apply_draft_acks() {
        changed = true;
    }
    if state.apply_preferences_acks() {
        changed = true;
    }
    if state.apply_managed_server_events() {
        changed = true;
    }
    if state.dispatch_pending_sends() {
        changed = true;
    }
    if state.dispatch_pending_steers() {
        changed = true;
    }
    state.turn_state.set_clock(state.runtime.clock());
    if state.drain_inbox(t, tx) {
        changed = true;
    }
    changed |= state.resume_retired_writes();
    let now = state.runtime.now();
    if state.run_due_work(now) {
        changed = true;
    }
    if state.step_copilot() {
        changed = true;
    }
    if state.turn_state.step() {
        changed = true;
        state.sync_turn_thread_flags();
    }
    state.record_turn_terminals();
    if state.prune_settled_approval_decisions() {
        changed = true;
    }
    if state.sync_visible_diagnostics() {
        changed = true;
    }
    if state.prune_sources_drawer() {
        changed = true;
    }
    if state.maybe_dispatch_completion_refreshes() {
        changed = true;
    }
    let due_at = match (
        state.runtime.next_deadline(),
        state.turn_state.next_deadline(),
    ) {
        (Some(runtime), Some(turn)) => Some(if runtime <= turn { runtime } else { turn }),
        (runtime, turn) => runtime.or(turn),
    };
    let due_at = match (due_at, state.copilot_next_deadline()) {
        (Some(current), Some(copilot)) => Some(if current <= copilot { current } else { copilot }),
        (current, copilot) => current.or(copilot),
    };
    if let Some(due_at) = due_at {
        let delay = (due_at - now).max(0.0);
        tx.wake_at(t + delay);
    }
    changed
}

/// Backwards-compatible poll hook name from 00.04; delegates to the app runtime poll.
pub fn poll_math_changes(state: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    poll(state, t, tx)
}

/// In-window shortcut chords, quick switcher navigation and layered Escape handling. Registered
/// both as the window key capture and the fallback `on_key` hook.
pub fn handle_key(state: &mut AppState, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    crate::shortcuts::handle_key(state, ev, tx)
}

/// Returns the deterministic `AppSpec` with registered scenes and bundled OpenMono faces.
pub fn app_spec() -> AppSpec<AppState> {
    AppSpec {
        scenes: scenes::SCENES,
        fonts: theme::BUNDLED_FONT_FACES,
        families: (theme::SANS_FAMILY_STACK, theme::MONO_FAMILY_STACK),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(handle_key),
        ..AppSpec::new("Anvil", DEFAULT_WINDOW_SIZE, AppState::default, view)
    }
}

/// Builds the Rune `App` configured for keyboard-accessible shell navigation.
pub fn app() -> App<AppState> {
    let app = App::new(app_spec())
        .on_key_capture(handle_key)
        .tab_visits_controls(true)
        .on_visibility(|state, visible, _tx| {
            state.set_window_visible(visible);
        })
        .on_close(|state, _tx| {
            state.shutdown_managed_server_blocking();
        })
        .on_quit(|state, _tx| {
            state.shutdown_managed_server_blocking();
        });
    let handle = app.handle();
    app.on_ready(move |_| {
        handle.update(|state, _tx| {
            state.begin_startup();
        });
    })
}

/// Builds the Rune `App` seeded with `scene` before `setup` runs.
pub fn app_with_scene(scene: fn(&mut AppState)) -> App<AppState> {
    let mut state = AppState::default();
    scene(&mut state);
    app().with_state(state)
}

/// Starts the desktop application with server selection and Rune CLI/tooling flags.
///
/// Server precedence: CLI `--server`, then `ANVIL_SERVER_URL`, then the saved preferences
/// server URL, then a discovered packaged backend when available, then `http://127.0.0.1:3001`.
/// Deterministic `--scene` runs never read or write user settings or discover a managed server.
/// Explicit CLI/env/saved targets stay external and apply to this run without overwriting the
/// saved preference. A packaged backend starts off-thread and is never killed on exit when it was
/// an explicit external target.
pub fn run() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let deterministic_hint = raw_args
        .iter()
        .any(|arg| arg == "--scene" || arg.starts_with("--scene="));
    let env_server = std::env::var(crate::worker::SERVER_ENV_VAR).ok();
    let preferences_path = if deterministic_hint {
        None
    } else {
        crate::preferences::default_preferences_path()
    };
    let loaded = preferences_path
        .as_deref()
        .map(crate::preferences::load_preferences_file)
        .unwrap_or_default();
    let saved_preference = loaded.preferences.server_url.clone();
    let managed_lookup = if deterministic_hint {
        Ok(None)
    } else {
        match std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|parent| parent.to_path_buf()))
        {
            Some(install_dir) => discover_managed_server(&install_dir),
            None => Ok(None),
        }
    };
    let config = match resolve_startup_plan(
        raw_args,
        env_server.as_deref(),
        saved_preference.as_deref(),
        managed_lookup.clone(),
    ) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("anvil-desktop: {error}");
            std::process::exit(2);
        }
    };
    let mut state = AppState::default();
    if !config.deterministic {
        state.scene = SceneMode::Workspace;
        state.local_date =
            LocalDate::from_unix_millis(crate::views::sidebar::system_unix_millis(), 0);
        if let Err(error) = state.configure_startup_server(&config, managed_lookup) {
            eprintln!("anvil-desktop: {error}");
            std::process::exit(2);
        }
        if let Some(path) = preferences_path {
            state.attach_preferences_loaded(
                Arc::new(crate::preferences::FilePreferencesRepository::new(path)),
                loaded.preferences,
                loaded.warning,
            );
        } else {
            let _ = state.apply_preferences_values(loaded.preferences);
            state.preferences_notice = loaded.warning;
        }
        let active_origin = state
            .runtime
            .server_url()
            .unwrap_or(&config.server_url)
            .to_owned();
        state.server_url_input.replace_text(active_origin);
        if let Some(path) = crate::drafts::default_drafts_path() {
            state.attach_draft_repository(Arc::new(crate::drafts::FileDraftRepository::new(path)));
        }
    }
    #[cfg(target_os = "windows")]
    rune::set_app_icon_resource(1);
    #[cfg(not(target_os = "windows"))]
    let _ = rune::set_app_icon(include_bytes!("../assets/anvil-icon.png").to_vec());
    app().args(config.rune_args).with_state(state).run();
}
