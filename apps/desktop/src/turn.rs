//! Reduction of turn events into live per-thread turn state.
//!
//! One live turn is kept per thread, keyed by its bound server turn ID and
//! guarded by monotonic stream packet sequences. Prose, reasoning summaries and
//! tool output are applied only through the per-thread `StreamScheduler`
//! callbacks; replacements discard buffered prose before overwriting the
//! visible text atomically. Approvals remain indexed per thread even while the
//! thread is not visible.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};

use anvil_client::protocol::api::{AttachmentRecord, TurnStatus};
use anvil_client::protocol::events::{
    AttemptRecord, ItemDisplayRole, SourceRecord, TokenUsage, ToolApprovalRequiredEvent,
    TurnCompletionStatus, TurnError, TurnEvent, TurnItemKind, TurnStage,
};
use anvil_client::protocol::memory::MemoryCitation;
use anvil_client::protocol::route::RouteDecision;

use crate::scheduler::{StreamScheduler, StreamSchedulerCallbacks};
use crate::worker::{Clock, StreamPacket, StreamSeq, SystemClock};

/// One item inside a live turn, indexed by its wire item ID.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveItem {
    pub id: String,
    pub role: Option<ItemDisplayRole>,
    pub kind: Option<TurnItemKind>,
    pub started: bool,
    pub completed: bool,
    /// Visible agent message text, updated only by scheduled prose callbacks or an
    /// atomic replacement event.
    pub text: String,
    /// Reasoning summaries keyed by their wire `summaryIndex`.
    pub summaries: BTreeMap<u32, String>,
    /// Visible tool output text, updated only by scheduled tool callbacks.
    pub tool_output: String,
}

/// Buffered artifact content indexed by its wire artifact ID.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveArtifact {
    pub id: String,
    pub item_id: String,
    pub mime_type: String,
    pub title: String,
    pub content: String,
    /// True once its item completed or the turn reached a terminal status.
    pub complete: bool,
}

impl LiveArtifact {
    /// Returns the artifact content only when it is complete enough to preview.
    pub fn preview(&self) -> Option<&str> {
        self.complete.then_some(self.content.as_str())
    }
}

/// A failed or expired approval decision attached to one approval ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalFailure {
    pub message: String,
    pub expired: bool,
}

/// A tool approval request waiting for a decision, indexed by its wire ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingApproval {
    pub approval_id: String,
    pub item_id: String,
    pub server: String,
    pub tool_name: String,
    pub args_preview: String,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingCompletion {
    status: TurnCompletionStatus,
    usage: Option<TokenUsage>,
    error: Option<TurnError>,
}

/// Scoped expand/collapse UI state for one live turn's work section.
///
/// This is presentation-only state and deliberately lives beside the live turn rather than in
/// protocol/global data. `auto_collapse_applied` records the one-time completion collapse so a
/// later user re-expansion is never overridden by later unrelated updates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkPanelState {
    /// Explicit user choice; `None` follows the lifecycle default (open while active).
    pub user_open: Option<bool>,
    /// True once the single terminal completion auto-collapse was applied.
    pub auto_collapse_applied: bool,
}

impl WorkPanelState {
    /// Current open state for a live turn with `terminal` completion state.
    pub fn is_open(&self, terminal: bool) -> bool {
        match self.user_open {
            Some(open) => open,
            None => !terminal && !self.auto_collapse_applied,
        }
    }

    /// Flips the user's visible toggle and returns the new open state.
    pub fn toggle(&mut self, terminal: bool) -> bool {
        let next = !self.is_open(terminal);
        self.user_open = Some(next);
        next
    }

    /// Sets an explicit open state (used by seeded deterministic scenes and user toggles).
    pub fn set_open(&mut self, open: bool) {
        self.user_open = Some(open);
    }

    /// Auto-collapses once when the turn first becomes terminal.
    pub fn collapse_on_completion(&mut self) -> bool {
        if self.auto_collapse_applied {
            return false;
        }
        self.auto_collapse_applied = true;
        self.user_open = Some(false);
        true
    }
}

/// Accepted user prompt waiting for its first server event to bind a turn ID.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingTurn {
    pub thread_id: String,
    pub prompt: String,
    pub model_id: String,
    /// Server attachment records accepted with this prompt (task 07.04),
    /// shown once here and transferred to the live turn when it binds.
    pub attachments: Vec<AttachmentRecord>,
}

/// Reduced live state for one thread's bound server turn.
#[derive(Clone, Debug, PartialEq)]
pub struct LiveTurn {
    pub thread_id: String,
    pub turn_id: String,
    /// Prompt submitted for this turn once the open was accepted.
    pub user_text: String,
    pub requested_model_id: Option<String>,
    /// Sequence number of the latest accepted stream packet for this turn.
    pub stream_seq: StreamSeq,
    pub client_message_id: Option<String>,
    pub resolved_model_id: Option<String>,
    pub escalated_from_model_id: Option<String>,
    pub route: Option<RouteDecision>,
    pub stage: Option<TurnStage>,
    pub stage_detail: Option<String>,
    pub status: TurnStatus,
    pub usage: Option<TokenUsage>,
    pub error: Option<TurnError>,
    pub items: Vec<LiveItem>,
    item_index: HashMap<String, usize>,
    pub sources: BTreeMap<u32, SourceRecord>,
    /// Attachment records accepted with this turn's prompt (task 07.04),
    /// displayed until the saved snapshot turn renders them instead.
    pub attachments: Vec<AttachmentRecord>,
    pub memory_citations: Vec<MemoryCitation>,
    pub attempts: Vec<AttemptRecord>,
    pub followups: Vec<String>,
    pub artifacts: Vec<LiveArtifact>,
    artifact_index: HashMap<String, usize>,
    pub pending_approvals: Vec<PendingApproval>,
    approval_index: HashMap<String, usize>,
    pub resolving_approvals: BTreeSet<String>,
    pub approval_errors: BTreeMap<String, ApprovalFailure>,
    /// Scoped work-section expansion UI state (presentation-only, not protocol data).
    pub work_panel: WorkPanelState,
    final_status_applied: bool,
    /// The reader failed locally without a server completion.
    pub(crate) stream_failed: bool,
    pending_completion: Option<PendingCompletion>,
}

impl LiveTurn {
    fn new(thread_id: &str, turn_id: &str, stream_seq: StreamSeq) -> Self {
        Self {
            thread_id: thread_id.to_owned(),
            turn_id: turn_id.to_owned(),
            user_text: String::new(),
            requested_model_id: None,
            stream_seq,
            client_message_id: None,
            resolved_model_id: None,
            escalated_from_model_id: None,
            route: None,
            stage: Some(TurnStage::Routing),
            stage_detail: None,
            status: TurnStatus::Running,
            usage: None,
            error: None,
            items: Vec::new(),
            item_index: HashMap::new(),
            sources: BTreeMap::new(),
            attachments: Vec::new(),
            memory_citations: Vec::new(),
            attempts: Vec::new(),
            followups: Vec::new(),
            artifacts: Vec::new(),
            artifact_index: HashMap::new(),
            pending_approvals: Vec::new(),
            approval_index: HashMap::new(),
            resolving_approvals: BTreeSet::new(),
            approval_errors: BTreeMap::new(),
            work_panel: WorkPanelState::default(),
            final_status_applied: false,
            stream_failed: false,
            pending_completion: None,
        }
    }

    pub fn item(&self, item_id: &str) -> Option<&LiveItem> {
        self.item_index
            .get(item_id)
            .and_then(|index| self.items.get(*index))
    }

    pub fn artifact(&self, artifact_id: &str) -> Option<&LiveArtifact> {
        self.artifact_index
            .get(artifact_id)
            .and_then(|index| self.artifacts.get(*index))
    }

    pub fn source(&self, source_id: u32) -> Option<&SourceRecord> {
        self.sources.get(&source_id)
    }

    pub fn pending_approval(&self, approval_id: &str) -> Option<&PendingApproval> {
        self.approval_index
            .get(approval_id)
            .and_then(|index| self.pending_approvals.get(*index))
    }

    pub fn has_pending_approval(&self, approval_id: &str) -> bool {
        self.approval_index.contains_key(approval_id)
    }

    pub fn has_pending_approvals(&self) -> bool {
        !self.pending_approvals.is_empty()
    }

    pub fn is_approval_resolving(&self, approval_id: &str) -> bool {
        self.resolving_approvals.contains(approval_id)
    }

    pub fn approval_error(&self, approval_id: &str) -> Option<&ApprovalFailure> {
        self.approval_errors.get(approval_id)
    }

    /// Marks an actionable approval decision as in-flight and clears its prior failure text.
    pub fn begin_approval_resolution(&mut self, approval_id: &str) -> bool {
        if self.final_status_applied
            || !self.has_pending_approval(approval_id)
            || self.resolving_approvals.contains(approval_id)
        {
            return false;
        }
        self.approval_errors.remove(approval_id);
        self.resolving_approvals.insert(approval_id.to_owned());
        true
    }

    /// Clears pending/in-flight/error approval state after a successful decision or resolved event.
    pub fn complete_approval_resolution(&mut self, approval_id: &str) -> bool {
        let removed_error = self.approval_errors.remove(approval_id).is_some();
        let was_resolving = self.resolving_approvals.remove(approval_id);
        let was_pending = self.has_pending_approval(approval_id);
        if was_pending {
            self.remove_pending_approval(approval_id);
        }
        removed_error || was_resolving || was_pending
    }

    /// Records a failed decision. Expired requests stop being actionable and surface a notice.
    pub fn fail_approval_resolution(
        &mut self,
        approval_id: &str,
        message: String,
        expired: bool,
    ) -> bool {
        if self.final_status_applied {
            return false;
        }
        let was_resolving = self.resolving_approvals.remove(approval_id);
        let was_pending = self.has_pending_approval(approval_id);
        if !was_resolving && !was_pending {
            return false;
        }
        let failure = ApprovalFailure { message, expired };
        let changed_error = self.approval_errors.get(approval_id) != Some(&failure);
        self.approval_errors.insert(approval_id.to_owned(), failure);
        let removed_pending = expired && was_pending;
        if removed_pending {
            self.remove_pending_approval(approval_id);
        }
        was_resolving || removed_pending || changed_error
    }

    /// Clears the in-flight marker without removing the actionable approval or storing an error.
    pub fn cancel_approval_resolution(&mut self, approval_id: &str) -> bool {
        self.resolving_approvals.remove(approval_id)
    }

    /// True once the live turn has reached its terminal status (completion received or stream failed).
    pub fn work_panel_terminal(&self) -> bool {
        self.status != TurnStatus::Running || self.final_status_applied
    }

    /// Current open state of this live turn's work section.
    pub fn work_panel_open(&self) -> bool {
        self.work_panel.is_open(self.work_panel_terminal())
    }

    /// Flips the work section toggle for this live turn and returns the new open state.
    pub fn toggle_work_panel(&mut self) -> bool {
        let terminal = self.work_panel_terminal();
        self.work_panel.toggle(terminal)
    }

    /// Sets an explicit work section open state for this live turn.
    pub fn set_work_panel_open(&mut self, open: bool) {
        self.work_panel.set_open(open);
    }

    /// True once a terminal completion event was accepted, even while prose is still draining.
    pub fn completion_received(&self) -> bool {
        self.pending_completion.is_some() || self.final_status_applied
    }

    /// True once the single terminal status was applied after the scheduler drained.
    pub fn final_status_applied(&self) -> bool {
        self.final_status_applied
    }

    /// Terminal status once completion was received, even before prose drain applies it.
    pub fn terminal_status(&self) -> Option<TurnStatus> {
        if self.final_status_applied {
            return Some(self.status);
        }
        self.pending_completion
            .as_ref()
            .map(|completion| match completion.status {
                TurnCompletionStatus::Completed => TurnStatus::Completed,
                TurnCompletionStatus::Interrupted => TurnStatus::Interrupted,
                TurnCompletionStatus::Failed => TurnStatus::Failed,
            })
    }

    fn ensure_item(&mut self, item_id: &str) -> &mut LiveItem {
        if !self.item_index.contains_key(item_id) {
            let index = self.items.len();
            self.item_index.insert(item_id.to_owned(), index);
            self.items.push(LiveItem {
                id: item_id.to_owned(),
                role: None,
                kind: None,
                started: false,
                completed: false,
                text: String::new(),
                summaries: BTreeMap::new(),
                tool_output: String::new(),
            });
        }
        let index = self.item_index[item_id];
        &mut self.items[index]
    }

    fn item_mut(&mut self, item_id: &str) -> &mut LiveItem {
        let index = self.item_index[item_id];
        &mut self.items[index]
    }

    fn ensure_artifact(
        &mut self,
        artifact_id: &str,
        item_id: &str,
        mime_type: &str,
        title: &str,
    ) -> &mut LiveArtifact {
        if !self.artifact_index.contains_key(artifact_id) {
            let index = self.artifacts.len();
            self.artifact_index.insert(artifact_id.to_owned(), index);
            self.artifacts.push(LiveArtifact {
                id: artifact_id.to_owned(),
                item_id: item_id.to_owned(),
                mime_type: mime_type.to_owned(),
                title: title.to_owned(),
                content: String::new(),
                complete: false,
            });
        }
        let index = self.artifact_index[artifact_id];
        &mut self.artifacts[index]
    }

    fn remove_pending_approval(&mut self, approval_id: &str) {
        if !self.approval_index.contains_key(approval_id) {
            return;
        }
        self.pending_approvals
            .retain(|approval| approval.approval_id != approval_id);
        self.rebuild_approval_index();
    }

    fn rebuild_approval_index(&mut self) {
        self.approval_index.clear();
        for (index, approval) in self.pending_approvals.iter().enumerate() {
            self.approval_index
                .insert(approval.approval_id.clone(), index);
        }
    }

    fn apply_final(&mut self, pending: PendingCompletion) -> bool {
        if self.final_status_applied {
            return false;
        }
        self.status = match pending.status {
            TurnCompletionStatus::Completed => TurnStatus::Completed,
            TurnCompletionStatus::Interrupted => TurnStatus::Interrupted,
            TurnCompletionStatus::Failed => TurnStatus::Failed,
        };
        self.usage = pending.usage;
        self.error = pending.error;
        self.final_status_applied = true;
        self.work_panel.collapse_on_completion();
        self.pending_approvals.clear();
        self.approval_index.clear();
        self.resolving_approvals.clear();
        self.approval_errors.clear();
        // Artifacts become previewable only from their own item completion; interrupted, failed
        // and truncated turns must leave unfinished artifact content non-previewable.
        true
    }
}

#[derive(Debug)]
enum ScheduledUpdate {
    Prose {
        item_id: String,
        delta: String,
    },
    Reasoning {
        item_id: String,
        summary_index: u32,
        delta: String,
    },
    ToolOutput {
        item_id: String,
        delta: String,
    },
}

#[derive(Debug, Default)]
struct SchedulerSink {
    updates: Vec<ScheduledUpdate>,
    completion_ready: bool,
}

struct TurnSchedulerCallbacks {
    sink: Arc<Mutex<SchedulerSink>>,
}

impl StreamSchedulerCallbacks for TurnSchedulerCallbacks {
    fn on_prose_delta(&mut self, item_id: &str, delta: &str) {
        self.sink
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .updates
            .push(ScheduledUpdate::Prose {
                item_id: item_id.to_owned(),
                delta: delta.to_owned(),
            });
    }

    fn on_reasoning_delta(&mut self, item_id: &str, summary_index: u32, delta: &str) {
        self.sink
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .updates
            .push(ScheduledUpdate::Reasoning {
                item_id: item_id.to_owned(),
                summary_index,
                delta: delta.to_owned(),
            });
    }

    fn on_tool_output_delta(&mut self, item_id: &str, delta: &str) {
        self.sink
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .updates
            .push(ScheduledUpdate::ToolOutput {
                item_id: item_id.to_owned(),
                delta: delta.to_owned(),
            });
    }
}

/// A clock delegate that always reads the turn state's current injected clock, so replacing the
/// clock also affects schedulers that were created for an earlier packet.
struct DynamicClock {
    inner: Arc<Mutex<Arc<dyn Clock>>>,
}

impl fmt::Debug for DynamicClock {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("DynamicClock")
    }
}

impl Clock for DynamicClock {
    fn now(&self) -> f64 {
        let clock = self
            .inner
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        clock.now()
    }
}

struct ThreadRunner {
    scheduler: StreamScheduler,
    sink: Arc<Mutex<SchedulerSink>>,
}

fn make_runner(clock: &Arc<Mutex<Arc<dyn Clock>>>) -> ThreadRunner {
    let sink = Arc::new(Mutex::new(SchedulerSink::default()));
    let callbacks = TurnSchedulerCallbacks {
        sink: Arc::clone(&sink),
    };
    let dynamic: Arc<dyn Clock> = Arc::new(DynamicClock {
        inner: Arc::clone(clock),
    });
    let scheduler = StreamScheduler::new(dynamic, callbacks);
    ThreadRunner { scheduler, sink }
}

fn drain_sink(live: &mut LiveTurn, sink: &Arc<Mutex<SchedulerSink>>) -> bool {
    let (updates, completion_ready) = {
        let mut guard = sink.lock().unwrap_or_else(|error| error.into_inner());
        (
            std::mem::take(&mut guard.updates),
            std::mem::replace(&mut guard.completion_ready, false),
        )
    };
    let mut changed = false;
    for update in updates {
        match update {
            ScheduledUpdate::Prose { item_id, delta } => {
                if !delta.is_empty() {
                    live.ensure_item(&item_id).text.push_str(&delta);
                    changed = true;
                }
            }
            ScheduledUpdate::Reasoning {
                item_id,
                summary_index,
                delta,
            } => {
                if !delta.is_empty() {
                    let item = live.ensure_item(&item_id);
                    item.summaries
                        .entry(summary_index)
                        .or_default()
                        .push_str(&delta);
                    changed = true;
                }
            }
            ScheduledUpdate::ToolOutput { item_id, delta } => {
                if !delta.is_empty() {
                    live.ensure_item(&item_id).tool_output.push_str(&delta);
                    changed = true;
                }
            }
        }
    }
    if completion_ready
        && let Some(pending) = live.pending_completion.take()
        && live.apply_final(pending)
    {
        changed = true;
    }
    changed
}

/// Per-thread live turn reducer with per-thread pacing queues.
pub struct TurnState {
    clock: Arc<Mutex<Arc<dyn Clock>>>,
    turns: BTreeMap<String, LiveTurn>,
    pending_turns: BTreeMap<String, PendingTurn>,
    runners: BTreeMap<String, ThreadRunner>,
    last_sequences: BTreeMap<String, StreamSeq>,
    hidden: bool,
}

impl Default for TurnState {
    fn default() -> Self {
        Self {
            clock: Arc::new(Mutex::new(Arc::new(SystemClock::new()))),
            turns: BTreeMap::new(),
            pending_turns: BTreeMap::new(),
            runners: BTreeMap::new(),
            last_sequences: BTreeMap::new(),
            hidden: false,
        }
    }
}

impl fmt::Debug for TurnState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("TurnState")
            .field("turns", &self.turns)
            .field("pending_turns", &self.pending_turns)
            .field("last_sequences", &self.last_sequences)
            .field("hidden", &self.hidden)
            .finish()
    }
}

impl PartialEq for TurnState {
    fn eq(&self, other: &Self) -> bool {
        self.turns == other.turns
            && self.pending_turns == other.pending_turns
            && self.last_sequences == other.last_sequences
            && self.hidden == other.hidden
    }
}

impl Clone for TurnState {
    fn clone(&self) -> Self {
        let current_clock = self
            .clock
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        let clock = Arc::new(Mutex::new(current_clock));
        let mut cloned = Self {
            clock,
            turns: self.turns.clone(),
            pending_turns: self.pending_turns.clone(),
            runners: BTreeMap::new(),
            last_sequences: self.last_sequences.clone(),
            hidden: self.hidden,
        };
        for thread_id in cloned.turns.keys() {
            let mut runner = make_runner(&cloned.clock);
            if cloned.hidden {
                runner.scheduler.set_hidden(true);
            }
            cloned.runners.insert(thread_id.clone(), runner);
        }
        cloned
    }
}

impl TurnState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock: Arc::new(Mutex::new(clock)),
            ..Self::default()
        }
    }

    /// Updates the clock used by existing and future per-thread schedulers.
    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        *self.clock.lock().unwrap_or_else(|error| error.into_inner()) = clock;
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Returns the live turn for one thread, if any.
    pub fn turn(&self, thread_id: &str) -> Option<&LiveTurn> {
        self.turns.get(thread_id)
    }

    /// All live turns keyed by thread ID.
    pub fn turns(&self) -> &BTreeMap<String, LiveTurn> {
        &self.turns
    }

    /// Finds a mutable live turn for one thread/turn pair.
    pub fn live_turn_mut(&mut self, thread_id: &str, turn_id: &str) -> Option<&mut LiveTurn> {
        self.turns
            .get_mut(thread_id)
            .filter(|live| live.turn_id == turn_id)
    }

    /// Toggles the work section for the live turn matching `thread_id` and `turn_id`.
    pub fn toggle_work_panel(&mut self, thread_id: &str, turn_id: &str) -> bool {
        if let Some(live) = self.live_turn_mut(thread_id, turn_id) {
            live.toggle_work_panel();
            return true;
        }
        false
    }

    /// Sets an explicit work section open state for the live turn matching `thread_id`/`turn_id`.
    pub fn set_work_panel_open(&mut self, thread_id: &str, turn_id: &str, open: bool) -> bool {
        if let Some(live) = self.live_turn_mut(thread_id, turn_id) {
            live.set_work_panel_open(open);
            return true;
        }
        false
    }

    /// True when the thread has at least one unresolved approval request.
    pub fn has_pending_approvals(&self, thread_id: &str) -> bool {
        self.turn(thread_id)
            .is_some_and(LiveTurn::has_pending_approvals)
    }

    pub fn begin_approval_resolution(&mut self, thread_id: &str, approval_id: &str) -> bool {
        self.turns
            .get_mut(thread_id)
            .is_some_and(|live| live.begin_approval_resolution(approval_id))
    }

    pub fn complete_approval_resolution(&mut self, thread_id: &str, approval_id: &str) -> bool {
        self.turns
            .get_mut(thread_id)
            .is_some_and(|live| live.complete_approval_resolution(approval_id))
    }

    pub fn fail_approval_resolution(
        &mut self,
        thread_id: &str,
        approval_id: &str,
        message: String,
        expired: bool,
    ) -> bool {
        self.turns
            .get_mut(thread_id)
            .is_some_and(|live| live.fail_approval_resolution(approval_id, message, expired))
    }

    /// Clears per-approval in-flight markers across all threads (for example after reconnect).
    pub fn cancel_approval_resolutions(&mut self) -> bool {
        let mut changed = false;
        for live in self.turns.values_mut() {
            let resolving = std::mem::take(&mut live.resolving_approvals);
            for approval_id in resolving {
                changed |= live.cancel_approval_resolution(&approval_id);
            }
        }
        changed
    }

    /// Applies one ordered stream packet. Obsolete sequences, mismatched threads or turns,
    /// unknown events and events after completion are ignored and return `false`.
    pub fn apply_packet(&mut self, packet: &StreamPacket) -> bool {
        self.apply_packet_parts(&packet.thread_id, packet.seq, &packet.event)
    }

    /// Applies one event with its thread and stream sequence metadata.
    pub fn apply_event(&mut self, thread_id: &str, seq: StreamSeq, event: &TurnEvent) -> bool {
        self.apply_packet_parts(thread_id, seq, event)
    }

    fn apply_packet_parts(&mut self, thread_id: &str, seq: StreamSeq, event: &TurnEvent) -> bool {
        if let Some(&last) = self.last_sequences.get(thread_id)
            && seq <= last
        {
            return false;
        }
        self.last_sequences.insert(thread_id.to_owned(), seq);

        let Some(event_thread) = event.thread_id() else {
            return false;
        };
        let Some(event_turn) = event.turn_id() else {
            return false;
        };
        if event_thread != thread_id {
            return false;
        }

        let create_new = match self.turns.get(thread_id) {
            None => true,
            Some(live) if live.turn_id == event_turn => false,
            Some(live) if live.final_status_applied => true,
            Some(_) => return false,
        };
        if create_new {
            if let Some(mut previous) = self.runners.remove(thread_id) {
                previous.scheduler.dispose();
            }
            let mut live = LiveTurn::new(thread_id, event_turn, seq);
            if let Some(pending) = self.pending_turns.remove(thread_id) {
                live.user_text = pending.prompt;
                live.requested_model_id = Some(pending.model_id);
                live.attachments = pending.attachments;
            }
            self.turns.insert(thread_id.to_owned(), live);
            let mut runner = make_runner(&self.clock);
            if self.hidden {
                runner.scheduler.set_hidden(true);
            }
            self.runners.insert(thread_id.to_owned(), runner);
        }

        let live = self
            .turns
            .get_mut(thread_id)
            .expect("live turn exists for packet thread");
        if live.completion_received() {
            return false;
        }
        live.stream_seq = seq;
        let runner = self
            .runners
            .get_mut(thread_id)
            .expect("runner exists for live turn");
        apply_live_event(live, &mut runner.scheduler, &runner.sink, event)
    }

    /// Advances all per-thread schedulers at their injected clocks and applies any released
    /// content. Returns true when visible live state changed.
    pub fn step(&mut self) -> bool {
        let mut changed = false;
        for (thread_id, runner) in self.runners.iter_mut() {
            runner.scheduler.step();
            if let Some(live) = self.turns.get_mut(thread_id)
                && drain_sink(live, &runner.sink)
            {
                changed = true;
            }
        }
        changed
    }

    /// Hidden mode releases scheduled output immediately for existing and future turns.
    pub fn set_hidden(&mut self, hidden: bool) -> bool {
        if self.hidden == hidden {
            return false;
        }
        self.hidden = hidden;
        let mut changed = false;
        for (thread_id, runner) in self.runners.iter_mut() {
            runner.scheduler.set_hidden(hidden);
            if let Some(live) = self.turns.get_mut(thread_id)
                && drain_sink(live, &runner.sink)
            {
                changed = true;
            }
        }
        changed
    }

    /// Earliest pending prose frame or tool batch deadline across threads.
    pub fn next_deadline(&self) -> Option<f64> {
        self.runners
            .values()
            .filter_map(|runner| runner.scheduler.next_deadline())
            .filter(|deadline| deadline.is_finite())
            .min_by(f64::total_cmp)
    }

    /// Removes a thread's live turn after reconciliation while keeping its stream sequence
    /// watermark monotonic.
    pub fn remove_turn(&mut self, thread_id: &str) -> bool {
        let removed = self.turns.remove(thread_id).is_some();
        if let Some(mut runner) = self.runners.remove(thread_id) {
            runner.scheduler.dispose();
        }
        removed
    }

    /// Removes every live and pending turn after a reconnect while keeping per-thread stream
    /// sequence watermarks monotonic so stale packets stay retired.
    pub fn retire_all_live(&mut self) -> bool {
        let changed = !self.turns.is_empty() || !self.pending_turns.is_empty();
        for (_, mut runner) in std::mem::take(&mut self.runners) {
            runner.scheduler.dispose();
        }
        self.turns.clear();
        self.pending_turns.clear();
        changed
    }

    /// Finish an already received completion before its scheduler is disposed.
    /// Do not synthesize a completion for a still-streaming predecessor.
    pub(crate) fn take_completed_predecessor(&mut self, thread_id: &str) -> Option<LiveTurn> {
        let live = self.turns.get_mut(thread_id)?;
        if !live.completion_received() {
            return None;
        }
        if !live.final_status_applied() {
            let runner = self.runners.get_mut(thread_id)?;
            runner.scheduler.set_hidden(true);
            drain_sink(live, &runner.sink);
        }
        self.turns.remove(thread_id)
    }

    /// Removes one thread's live turn and schedules a new pending turn for an accepted steer,
    /// installing the steer stream's new sequence boundary so stale packets are discarded.
    pub fn accept_steer(
        &mut self,
        thread_id: &str,
        prompt: impl Into<String>,
        model_id: impl Into<String>,
        start_seq: StreamSeq,
    ) -> bool {
        self.accept_steer_with_attachments(thread_id, prompt, model_id, start_seq, Vec::new())
    }

    /// Like [`Self::accept_steer`], keeping the attachment records accepted with the steer so
    /// the pending/live turn renders them once (task 07.04).
    pub fn accept_steer_with_attachments(
        &mut self,
        thread_id: &str,
        prompt: impl Into<String>,
        model_id: impl Into<String>,
        start_seq: StreamSeq,
        attachments: Vec<AttachmentRecord>,
    ) -> bool {
        self.last_sequences
            .insert(thread_id.to_owned(), start_seq.saturating_sub(1));
        if let Some(mut previous) = self.runners.remove(thread_id) {
            previous.scheduler.dispose();
        }
        self.turns.remove(thread_id);
        self.pending_turns.insert(
            thread_id.to_owned(),
            PendingTurn {
                thread_id: thread_id.to_owned(),
                prompt: prompt.into(),
                model_id: model_id.into(),
                attachments,
            },
        );
        true
    }

    /// Records an accepted open turn's prompt so it appears immediately and binds to the first
    /// server event that assigns the real turn ID.
    pub fn accept_turn(
        &mut self,
        thread_id: &str,
        prompt: impl Into<String>,
        model_id: impl Into<String>,
    ) -> bool {
        self.accept_turn_with_attachments(thread_id, prompt, model_id, Vec::new())
    }

    /// Like [`Self::accept_turn`], keeping the attachment records accepted with the prompt so
    /// the pending/live turn renders them once (task 07.04).
    pub fn accept_turn_with_attachments(
        &mut self,
        thread_id: &str,
        prompt: impl Into<String>,
        model_id: impl Into<String>,
        attachments: Vec<AttachmentRecord>,
    ) -> bool {
        self.pending_turns.insert(
            thread_id.to_owned(),
            PendingTurn {
                thread_id: thread_id.to_owned(),
                prompt: prompt.into(),
                model_id: model_id.into(),
                attachments,
            },
        );
        true
    }

    pub fn pending_turn(&self, thread_id: &str) -> Option<&PendingTurn> {
        self.pending_turns.get(thread_id)
    }

    pub fn pending_turns(&self) -> &BTreeMap<String, PendingTurn> {
        &self.pending_turns
    }

    pub fn cancel_pending(&mut self, thread_id: &str) -> bool {
        self.pending_turns.remove(thread_id).is_some()
    }

    /// Applies a terminal stream failure without waiting for completion events. Pending buffered
    /// prose and tool output are flushed first so an immediate EOF after deltas keeps content.
    /// Already completed or drained turns are left untouched.
    pub fn fail_stream(&mut self, thread_id: &str, message: &str) -> bool {
        let removed_pending = self.pending_turns.remove(thread_id).is_some();
        let should_fail = self
            .turns
            .get(thread_id)
            .is_some_and(|live| !live.final_status_applied && !live.completion_received());
        if !should_fail {
            return removed_pending;
        }
        if let Some(runner) = self.runners.get_mut(thread_id) {
            runner.scheduler.flush_all();
        }
        if let (Some(runner), Some(live)) =
            (self.runners.get(thread_id), self.turns.get_mut(thread_id))
        {
            drain_sink(live, &runner.sink);
        }
        if let Some(runner) = self.runners.get_mut(thread_id) {
            runner.scheduler.dispose();
        }
        let Some(live) = self.turns.get_mut(thread_id) else {
            return removed_pending;
        };
        live.stream_failed = true;
        let applied = live.apply_final(PendingCompletion {
            status: TurnCompletionStatus::Failed,
            usage: None,
            error: Some(TurnError {
                code: "stream_error".to_owned(),
                message: message.to_owned(),
                retryable: true,
            }),
        });
        applied || removed_pending
    }
}

fn apply_live_event(
    live: &mut LiveTurn,
    scheduler: &mut StreamScheduler,
    sink: &Arc<Mutex<SchedulerSink>>,
    event: &TurnEvent,
) -> bool {
    match event {
        TurnEvent::TurnStarted(event) => {
            live.client_message_id = Some(event.client_message_id.clone());
            live.route = Some(event.route.clone());
            live.resolved_model_id = event.resolved_model_id.clone();
            live.escalated_from_model_id = event.escalated_from_model_id.clone();
            true
        }
        TurnEvent::TurnStage(event) => {
            live.stage = Some(event.stage);
            live.stage_detail = event.detail.clone();
            true
        }
        TurnEvent::ItemStarted(event) => {
            let item = live.ensure_item(&event.envelope.item_id);
            item.role = Some(event.role);
            item.kind = Some(event.item_kind);
            item.started = true;
            true
        }
        TurnEvent::AgentMessageDelta(event) => {
            live.ensure_item(&event.envelope.item_id);
            scheduler.push_prose(&event.envelope.item_id, &event.delta);
            drain_sink(live, sink);
            true
        }
        TurnEvent::AgentMessageReplace(event) => {
            live.ensure_item(&event.envelope.item_id);
            scheduler.discard_prose(&event.envelope.item_id);
            live.item_mut(&event.envelope.item_id).text = event.text.clone();
            drain_sink(live, sink);
            true
        }
        TurnEvent::ReasoningSummaryDelta(event) => {
            live.ensure_item(&event.envelope.item_id);
            scheduler.push_reasoning(&event.envelope.item_id, event.summary_index, &event.delta);
            drain_sink(live, sink);
            true
        }
        TurnEvent::ToolOutputDelta(event) => {
            live.ensure_item(&event.envelope.item_id);
            scheduler.push_tool_output(&event.envelope.item_id, &event.delta);
            drain_sink(live, sink);
            true
        }
        TurnEvent::ArtifactDelta(event) => {
            live.ensure_item(&event.envelope.item_id);
            let artifact = live.ensure_artifact(
                &event.artifact_id,
                &event.envelope.item_id,
                &event.mime_type,
                &event.title,
            );
            artifact.content.push_str(&event.delta);
            true
        }
        TurnEvent::ItemCompleted(event) => {
            live.ensure_item(&event.envelope.item_id).completed = true;
            for artifact in &mut live.artifacts {
                if artifact.item_id == event.envelope.item_id {
                    artifact.complete = true;
                }
            }
            true
        }
        TurnEvent::SourceRegistered(event) => {
            live.sources
                .entry(event.source.id)
                .or_insert_with(|| event.source.clone());
            true
        }
        TurnEvent::MemoryApplied(event) => {
            live.memory_citations = event.citations.clone();
            true
        }
        TurnEvent::AttemptRecorded(event) => {
            live.attempts.push(event.attempt.clone());
            true
        }
        TurnEvent::TurnFollowups(event) => {
            live.followups = event.suggestions.clone();
            true
        }
        TurnEvent::ToolApprovalRequired(event) => {
            ensure_approval(live, event);
            true
        }
        TurnEvent::ToolApprovalResolved(event) => {
            live.ensure_item(&event.envelope.item_id);
            live.complete_approval_resolution(&event.approval_id);
            true
        }
        TurnEvent::TurnCompleted(event) => {
            live.pending_completion = Some(PendingCompletion {
                status: event.status,
                usage: event.usage.clone(),
                error: event.error.clone(),
            });
            let waiter_sink = Arc::clone(sink);
            scheduler.drain_before(move || {
                let mut guard = waiter_sink
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                guard.completion_ready = true;
            });
            drain_sink(live, sink);
            true
        }
        TurnEvent::Unknown(_) => false,
    }
}

fn ensure_approval(live: &mut LiveTurn, event: &ToolApprovalRequiredEvent) {
    let item_id = event.envelope.item_id.clone();
    live.ensure_item(&item_id);
    if live.approval_index.contains_key(&event.approval_id) {
        return;
    }
    let index = live.pending_approvals.len();
    live.approval_index.insert(event.approval_id.clone(), index);
    live.pending_approvals.push(PendingApproval {
        approval_id: event.approval_id.clone(),
        item_id,
        server: event.server.clone(),
        tool_name: event.tool_name.clone(),
        args_preview: event.args_preview.clone(),
        reason: event.reason.clone(),
    });
}
