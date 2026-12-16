use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use anvil_client::Health;
use anvil_client::protocol::api::{ModelCatalog, ThreadSnapshot, ThreadSummary, TurnStatus};
use anvil_client::protocol::memory::Project;
use anvil_client::protocol::models::{AUTO_MODEL_ID, ModelSelection};
use rune::tok::{TextStyle, type_};
use rune::{App, AppSpec, Cx, El, Tx, Waker, col, el, row, text};
use rune_kit::math;
use rune_kit::shell::PaneState;

use crate::views::sidebar::{LocalDate, SIDEBAR_WIDTH, draft_key_for};

use crate::scenes;
use crate::theme::{self, AnvilKit};
use crate::turn::TurnState;
use crate::worker::{
    BackendError, BackendMsg, BackendPayload, BackendReply, Clock, ConnectionGen,
    DEFAULT_SERVER_URL, InboxPoll, MAX_MESSAGES_PER_POLL, RequestId, RuntimeError, RuntimeState,
    ScheduledWork, StreamPacket, Transport, resolve_startup,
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

    /// Test/diagnostic snapshot of all tracked scopes.
    pub fn scopes(&self) -> HashMap<String, TimelineScrollState> {
        self.lock().clone()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppState {
    pub activations: u32,
    pub dark: bool,
    pub scene: SceneMode,
    pub clicked_link: Option<String>,
    pub draft: rune::TextEdit,
    pub math: MathClient,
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
    pub selected_project_id: Option<String>,
    pub selected_thread_id: Option<String>,
    pub thread_selection_seq: u64,
    pub selected_snapshot: Option<ThreadSnapshot>,
    pub snapshot_status: LoadState,
    pub scoped_drafts: HashMap<String, String>,
    pub timeline_scroll: TimelineScrollStore,
    pub running_thread_ids: HashSet<String>,
    pub awaiting_approval_thread_ids: HashSet<String>,
    pub sidebar_pane: PaneState,
    pub local_date: LocalDate,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            activations: 0,
            dark: false,
            scene: SceneMode::Shell,
            clicked_link: None,
            draft: rune::TextEdit::default(),
            math: MathClient::default(),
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
            selected_project_id: None,
            selected_thread_id: None,
            thread_selection_seq: 0,
            selected_snapshot: None,
            snapshot_status: LoadState::default(),
            scoped_drafts: HashMap::new(),
            timeline_scroll: TimelineScrollStore::default(),
            running_thread_ids: HashSet::new(),
            awaiting_approval_thread_ids: HashSet::new(),
            sidebar_pane: PaneState::new(SIDEBAR_WIDTH),
            local_date: LocalDate::default(),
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

impl AppState {
    pub fn with_runtime(runtime: RuntimeState) -> Self {
        Self {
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

    /// Applies one backend message after validating generation, active request and stream order.
    /// Returns whether visible state changed; rejected messages leave state untouched.
    pub fn apply(&mut self, message: BackendMsg) -> bool {
        if message.generation != self.runtime.generation() {
            return false;
        }
        let request_id = message.request_id;
        if !self.runtime.is_request_active(request_id) {
            return false;
        }
        match message.payload {
            BackendPayload::Reply(result) => {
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
                        let changed = self.projects.as_ref() != Some(&projects)
                            || self.projects_status != LoadState::Ready;
                        self.projects = Some(projects);
                        self.projects_status = LoadState::Ready;
                        changed
                    }
                    Ok(BackendReply::Threads(threads)) => {
                        let changed = self.threads.as_ref() != Some(&threads)
                            || self.threads_status != LoadState::Ready;
                        self.threads = Some(threads);
                        self.threads_status = LoadState::Ready;
                        changed
                    }
                    Ok(BackendReply::ThreadSnapshot(snapshot)) => {
                        self.apply_thread_snapshot(pending.as_ref(), snapshot)
                    }
                    Ok(BackendReply::ThreadCreated(_))
                    | Ok(BackendReply::TurnAccepted { .. })
                    | Ok(BackendReply::TurnSteered { .. })
                    | Ok(BackendReply::TurnInterrupted { .. })
                    | Ok(BackendReply::ToolApprovalResolved { .. }) => false,
                    Err(error) => {
                        if pending
                            .as_ref()
                            .is_some_and(|item| item.kind == ResourceKind::ThreadSnapshot)
                        {
                            self.apply_snapshot_error(pending.as_ref(), error)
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
                if let Some(last) = self.runtime.last_stream_sequence(&packet.thread_id)
                    && packet.seq <= last
                {
                    return false;
                }
                self.runtime
                    .record_stream_sequence(packet.thread_id.clone(), packet.seq);
                self.turn_state.set_clock(self.runtime.clock());
                self.turn_state.apply_packet(&packet);
                self.sync_turn_thread_flags();
                self.last_stream = Some(packet);
                self.runtime.record_applied();
                true
            }
            BackendPayload::StreamClosed { error, .. } => {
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
        let thread_id = snapshot.thread.id.as_str();
        let accepted = pending.is_some_and(|item| {
            item.kind == ResourceKind::ThreadSnapshot
                && item.thread_id.as_deref() == Some(thread_id)
                && item.snapshot_token == self.thread_selection_seq
        }) && self.selected_thread_id.as_deref() == Some(thread_id);
        if !accepted {
            return false;
        }
        let changed = self.selected_snapshot.as_ref() != Some(&snapshot)
            || self.snapshot_status != LoadState::Ready;
        self.selected_snapshot = Some(snapshot);
        self.snapshot_status = LoadState::Ready;
        changed
    }

    fn apply_snapshot_error(
        &mut self,
        pending: Option<&PendingRequest>,
        error: BackendError,
    ) -> bool {
        let accepted = pending.is_some_and(|item| {
            item.kind == ResourceKind::ThreadSnapshot
                && item.thread_id.as_deref() == self.selected_thread_id.as_deref()
                && item.snapshot_token == self.thread_selection_seq
        });
        if !accepted {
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

    fn transition_scope(&mut self, old_scope: String, new_scope: String) {
        if old_scope == new_scope {
            return;
        }
        self.scoped_drafts
            .insert(old_scope, self.draft.text.clone());
        let next = self.scoped_drafts.remove(&new_scope).unwrap_or_default();
        if self.draft.text != next {
            self.draft.replace_text(next);
        }
        self.draft.focused = false;
        self.timeline_scroll.mark_scope_entered(&new_scope);
    }

    /// Filters the sidebar by project (`None` shows all threads) without mutating any thread.
    pub fn select_project(&mut self, project_id: Option<String>) -> bool {
        let old_scope = self.draft_key();
        let changed = self.selected_project_id != project_id;
        self.selected_project_id = project_id;
        if changed {
            let new_scope = self.draft_key();
            self.transition_scope(old_scope, new_scope);
        }
        changed
    }

    /// Starts a local empty chat. No server thread is created until the first send.
    pub fn start_new_chat(&mut self) -> bool {
        let old_scope = self.draft_key();
        let changed = self.selected_thread_id.is_some()
            || self.selected_snapshot.is_some()
            || self.snapshot_status != LoadState::Idle;
        self.selected_thread_id = None;
        self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
        self.selected_snapshot = None;
        self.snapshot_status = LoadState::Idle;
        let new_scope = self.draft_key();
        self.transition_scope(old_scope, new_scope);
        changed
    }

    /// Selects an existing thread, advances the snapshot selection token and dispatches a
    /// snapshot fetch while preserving the current project filter and draft scope.
    pub fn select_thread(&mut self, thread_id: &str) -> bool {
        let old_scope = self.draft_key();
        let same_thread = self.selected_thread_id.as_deref() == Some(thread_id);
        self.selected_thread_id = Some(thread_id.to_owned());
        self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
        if !same_thread {
            self.selected_snapshot = None;
        }
        self.dispatch_thread_snapshot(thread_id);
        let new_scope = self.draft_key();
        self.transition_scope(old_scope, new_scope);
        true
    }

    fn dispatch_thread_snapshot(&mut self, thread_id: &str) {
        self.snapshot_status = LoadState::Loading;
        let pending = PendingRequest {
            kind: ResourceKind::ThreadSnapshot,
            selection_seq: self.selection_seq,
            thread_id: Some(thread_id.to_owned()),
            snapshot_token: self.thread_selection_seq,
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
        self.model_picker_open = !self.model_picker_open;
        self.model_filter = rune::TextEdit::default();
    }

    /// Closes the model picker and clears its search query without changing the selection.
    pub fn close_model_picker(&mut self) {
        self.model_picker_open = false;
        self.model_filter = rune::TextEdit::default();
    }

    /// Starts the independent startup loads once after the first frame when a live transport
    /// exists. Deterministic scenes suppress this by leaving no transport or setting the flag.
    pub fn begin_startup(&mut self) -> bool {
        if self.startup_started || self.startup_suppressed || !self.runtime.has_transport() {
            return false;
        }
        self.startup_started = true;
        self.dispatch_startup_requests();
        true
    }

    /// Advances the connection generation, retires previous pending work and re-issues the four
    /// startup requests independently.
    pub fn reconnect(&mut self, origin: &str) -> Result<ConnectionGen, RuntimeError> {
        let generation = self.runtime.connect(origin)?;
        self.pending_requests.clear();
        self.startup_started = true;
        self.dispatch_startup_requests();
        if let Some(thread_id) = self.selected_thread_id.clone() {
            self.thread_selection_seq = self.thread_selection_seq.wrapping_add(1);
            self.dispatch_thread_snapshot(&thread_id);
        }
        Ok(generation)
    }

    /// Retries the current server origin (or the loopback default), invalidating stale replies.
    pub fn retry(&mut self) -> bool {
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
        self.set_resource_status(kind, LoadState::Loading);
        let pending = PendingRequest {
            kind,
            selection_seq: self.selection_seq,
            thread_id: None,
            snapshot_token: 0,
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
    match state.scene {
        SceneMode::Shell => shell_view(state, cx),
        SceneMode::RenderingProbe => crate::views::probe::view(state, cx),
        SceneMode::Workspace => workspace_view(state, cx),
    }
}

fn workspace_view(state: &AppState, cx: &mut Cx<AppState>) -> El {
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
    col()
        .key("workspace-root")
        .w_full()
        .h_full()
        .min_h(0.0)
        .min_w(0.0)
        .child(crate::views::topbar::view(state))
        .child(workspace)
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
        .on_press(|s: &mut AppState| s.dark = !s.dark)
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
    state.runtime.setup(wake);
}

/// Backwards-compatible setup hook name from 00.04; wires the full app runtime.
pub fn setup_math_waker(state: &mut AppState, wake: Waker) {
    setup(state, wake);
}

/// Polls math changes, drains ordered backend messages, runs due work and schedules the
/// earliest remaining deadline. Returns true only when visible state changed.
pub fn poll(state: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    let mut changed = state.math.0.changed();
    if state.drain_inbox(t, tx) {
        changed = true;
    }
    let now = state.runtime.now();
    if state.run_due_work(now) {
        changed = true;
    }
    if state.turn_state.step() {
        changed = true;
        state.sync_turn_thread_flags();
    }
    let due_at = match (state.runtime.next_deadline(), state.turn_state.next_deadline()) {
        (Some(runtime), Some(turn)) => Some(runtime.min(turn)),
        (runtime, turn) => runtime.or(turn),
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

/// Closes the model picker on Escape when focus is outside the picker surface.
pub fn handle_key(state: &mut AppState, ev: &rune::KeyEvent, tx: &mut Tx) -> bool {
    crate::views::topbar::handle_app_key(state, ev, tx)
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
    let app = App::new(app_spec()).tab_visits_controls(true);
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
pub fn run() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let env_server = std::env::var(crate::worker::SERVER_ENV_VAR).ok();
    let config = match resolve_startup(raw_args, env_server.as_deref(), None) {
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
        if let Err(error) = state.runtime.connect(&config.server_url) {
            eprintln!("anvil-desktop: {error}");
            std::process::exit(2);
        }
    }
    app().args(config.rune_args).with_state(state).run();
}
