//! Task 07.03: attachment chips (retry/remove), scoped submit blocking, and
//! at-most-once unlinked cleanup including delayed success after removal.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    AttachmentKind, AttachmentRecord, ModelCatalog, ThreadSnapshot, ThreadSummary,
};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{AttachmentUpload, ClientError};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes;
use anvil_desktop::uploads::AttachmentStageStatus;
use anvil_desktop::views::attachments::{attachment_remove_key, attachment_retry_key};
use anvil_desktop::views::composer::{COMPOSER_SEND_KEY, composer_attachment_key};
use anvil_desktop::views::sidebar::{LocalDate, draft_key_for};
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use anvil_desktop::{app, app_spec};
use rune::{Env, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-staging-a";
const THREAD_B: &str = "thread-staging-b";

#[derive(Default)]
struct GateInner {
    started: bool,
    released: bool,
}

struct Gate {
    inner: Mutex<GateInner>,
    changed: Condvar,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Gate").finish_non_exhaustive()
    }
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(GateInner::default()),
            changed: Condvar::new(),
        })
    }

    fn wait_until_released(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.started = true;
        self.changed.notify_all();
        while !inner.released {
            inner = self
                .changed
                .wait(inner)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    fn wait_started(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        while !inner.started {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (guard, _) = self
                .changed
                .wait_timeout(inner, deadline - now)
                .unwrap_or_else(|error| error.into_inner());
            inner = guard;
        }
        true
    }

    fn release(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
        inner.released = true;
        self.changed.notify_all();
    }
}

fn http_error(status: u16, method: &'static str, path: &str) -> ClientError {
    ClientError::Http(anvil_client::HttpError {
        method,
        path: path.to_owned(),
        status,
        error: None,
        message: None,
        body: String::new(),
        body_truncated: false,
    })
}

#[derive(Clone, Debug)]
struct RecordedUpload {
    filename: String,
    bytes: Vec<u8>,
}

#[derive(Debug, Default)]
struct StagingTransportState {
    uploads: Vec<RecordedUpload>,
    deletes: Vec<String>,
    upload_results: VecDeque<Result<AttachmentRecord, ClientError>>,
    delete_results: VecDeque<Result<(), ClientError>>,
}

/// Scripted transport recording uploads and deletes, with optional gates so
/// tests can act while a worker call is deterministically in flight.
#[derive(Clone, Debug, Default)]
struct StagingTransport {
    state: Arc<Mutex<StagingTransportState>>,
    upload_gate: Option<Arc<Gate>>,
}

impl StagingTransport {
    fn new(
        uploads: Vec<Result<AttachmentRecord, ClientError>>,
        deletes: Vec<Result<(), ClientError>>,
    ) -> Self {
        Self {
            state: Arc::new(Mutex::new(StagingTransportState {
                upload_results: uploads.into(),
                delete_results: deletes.into(),
                ..StagingTransportState::default()
            })),
            upload_gate: None,
        }
    }

    fn uploads(&self) -> Vec<RecordedUpload> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .uploads
            .clone()
    }

    fn deletes(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .deletes
            .clone()
    }
}

impl Transport for StagingTransport {
    fn health(&self) -> Result<anvil_client::Health, ClientError> {
        Ok(anvil_client::Health {
            ok: true,
            version: "test".to_owned(),
        })
    }

    fn upload_attachment(
        &self,
        upload: &AttachmentUpload,
        _thread_id: Option<&str>,
    ) -> Result<AttachmentRecord, ClientError> {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.uploads.push(RecordedUpload {
                filename: upload.filename.clone(),
                bytes: upload.bytes.clone(),
            });
        }
        if let Some(gate) = &self.upload_gate {
            gate.wait_until_released();
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .upload_results
            .pop_front()
            .unwrap_or_else(|| {
                Err(ClientError::InvalidRequest {
                    parameter: "transport",
                    reason: "no scripted upload response",
                })
            })
    }

    fn delete_attachment(&self, attachment_id: &str) -> Result<(), ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.deletes.push(attachment_id.to_owned());
        state.delete_results.pop_front().unwrap_or_else(|| {
            Err(ClientError::InvalidRequest {
                parameter: "transport",
                reason: "no scripted delete response",
            })
        })
    }
}

fn thread_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        title: format!("Staging review {id}"),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: Some(format!("turn-{id}")),
        created_at: "2026-12-17T09:00:00.000Z".to_owned(),
        updated_at: "2026-12-17T10:00:00.000Z".to_owned(),
    }
}

fn snapshot_for(thread: &ThreadSummary) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: thread.clone(),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    }
}

fn record(id: &str, filename: &str, size_bytes: u64, turn_id: Option<&str>) -> AttachmentRecord {
    AttachmentRecord {
        id: id.to_owned(),
        thread_id: Some(THREAD_A.to_owned()),
        turn_id: turn_id.map(str::to_owned),
        filename: filename.to_owned(),
        mime_type: "text/plain".to_owned(),
        size_bytes,
        kind: AttachmentKind::Text,
        created_at: "2026-12-17T10:00:00.000Z".to_owned(),
    }
}

fn base_state(transport: Arc<dyn Transport>) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect test runtime");
    let thread_a = thread_summary(THREAD_A);
    let thread_b = thread_summary(THREAD_B);
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.catalog = Some(ModelCatalog {
        default_model_id: MODEL_ID.to_owned(),
        models: Vec::new(),
        skills: Vec::new(),
        quota: None,
    });
    state.catalog_status = LoadState::Ready;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread_a.clone(), thread_b]);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.selected_project_id = Some("project-1".to_owned());
    state.selected_thread_id = Some(THREAD_A.to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot_for(&thread_a));
    state.snapshot_status = LoadState::Ready;
    state.local_date = LocalDate::new(2026, 12, 17, 0);
    state.startup_suppressed = true;
    (state, clock)
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        Self {
            rt,
            clock,
            time: 1.0 / 60.0,
        }
    }

    fn pump(&mut self) {
        self.time += 1.0 / 60.0;
        self.clock.set(self.time);
        self.rt.frame(self.time);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.pump();
    }

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            self.pump();
            if predicate(&self.rt.state) {
                self.settle();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; staged={:?} pending_uploads={} pending_deletes={} selected={:?}",
                    self.rt.state.staged_attachments,
                    self.rt.state.pending_uploads.len(),
                    self.rt.state.pending_attachment_deletes.len(),
                    self.rt.state.selected_thread_id,
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn element(&self, key: &str) -> Option<rune::ElementInfo> {
        self.rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
    }

    fn click_key(&mut self, key: &str) {
        let element = self
            .element(key)
            .unwrap_or_else(|| panic!("expected element with key '{key}'"));
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.pump();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.pump();
        self.settle();
    }

    fn switch_to(&mut self, thread_id: &str) {
        self.rt.state.selected_thread_id = Some(thread_id.to_owned());
        self.rt.state.thread_selection_seq += 1;
        self.pump();
        self.settle();
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path =
            std::env::temp_dir().join(format!("anvil-staging-{label}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("create parent");
        }
        std::fs::write(&path, bytes).expect("write fixture");
        path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn scope_key(state: &AppState) -> String {
    draft_key_for(
        state.runtime.server_url().unwrap_or(DEFAULT_SERVER_URL),
        state.selected_thread_id.as_deref(),
        state.selected_project_id.as_deref(),
    )
}

fn current_entry<'a>(
    state: &'a AppState,
    filename: &str,
) -> &'a anvil_desktop::uploads::StagedAttachment {
    state
        .staged_attachments_for_current_scope()
        .iter()
        .find(|entry| entry.filename == filename)
        .unwrap_or_else(|| panic!("missing staged entry {filename}: {state:?}"))
}

#[test]
fn failed_upload_then_retry_succeeds() {
    let temp = TempDir::new("retry");
    let file = temp.write("retry.txt", b"retry-bytes");
    let transport = StagingTransport::new(
        vec![
            Err(http_error(500, "POST", "/api/attachments")),
            Ok(record("att-retry", "retry.txt", 11, None)),
        ],
        vec![],
    );
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    rt.wait_until("first upload failed", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Error)
    });
    let local_id = current_entry(&rt.rt.state, "retry.txt").local_id.clone();
    let retry_key = attachment_retry_key(&local_id);
    let retry = rt
        .element(&retry_key)
        .unwrap_or_else(|| panic!("failed chip must expose a retry action"));
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    assert_eq!(
        retry.label.as_deref(),
        Some("Retry upload retry.txt"),
        "retry action must be labelled for assistive tech: {retry:?}"
    );
    assert_eq!(transport.uploads().len(), 1);

    rt.click_key(&retry_key);
    rt.wait_until("retry ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Ready)
    });

    let entry = current_entry(&rt.rt.state, "retry.txt");
    assert_eq!(
        entry.local_id, local_id,
        "retry keeps the same chip identity"
    );
    assert_eq!(
        entry.record.as_ref().map(|r| r.id.as_str()),
        Some("att-retry")
    );
    assert!(entry.error.is_none() && entry.delete_error.is_none());
    let uploads = transport.uploads();
    assert_eq!(uploads.len(), 2, "{uploads:?}");
    assert!(
        uploads
            .iter()
            .all(|u| u.filename == "retry.txt" && u.bytes == b"retry-bytes")
    );
    assert!(
        rt.element(&retry_key).is_none(),
        "ready chip must not offer retry"
    );
    assert!(transport.deletes().is_empty());
}

#[test]
fn removing_during_upload_cleans_up_delayed_success_once_without_resurrecting() {
    let temp = TempDir::new("remove-during");
    let file = temp.write("delayed.txt", b"delayed-bytes");
    let gate = Gate::new();
    let mut transport = StagingTransport::new(
        vec![Ok(record("att-delayed", "delayed.txt", 13, None))],
        vec![Ok(())],
    );
    transport.upload_gate = Some(Arc::clone(&gate));
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let scope_a = scope_key(&state);
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    assert!(
        gate.wait_started(Duration::from_secs(5)),
        "upload must start"
    );
    rt.pump();
    rt.settle();
    rt.rt.state.set_draft_text("Summarize the file.");
    assert!(
        !rt.rt.state.can_submit_composer(),
        "submit must block while the upload is unresolved"
    );
    assert!(!rt.rt.state.submit_composer());
    assert!(rt.rt.state.submit_intents.is_empty());
    rt.pump();
    rt.settle();
    let send = rt.element(COMPOSER_SEND_KEY).expect("send button");
    assert!(send.disabled && !send.focusable, "{send:?}");

    let local_id = current_entry(&rt.rt.state, "delayed.txt").local_id.clone();
    rt.click_key(&attachment_remove_key(&local_id));
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "removing during upload drops the chip locally at once"
    );
    assert!(
        transport.deletes().is_empty(),
        "no server record exists yet, so no cleanup may be issued yet"
    );

    gate.release();
    rt.wait_until("delayed cleanup issued", |state| {
        state.attachment_cleanup_issued.contains("att-delayed")
    });
    rt.wait_until("delayed cleanup applied", |state| {
        state.pending_attachment_deletes.is_empty() && state.pending_uploads.is_empty()
    });
    assert_eq!(transport.deletes(), vec!["att-delayed".to_owned()]);
    assert!(
        rt.rt
            .state
            .staged_attachments
            .get(&scope_a)
            .is_none_or(Vec::is_empty),
        "delayed success must not resurrect the removed chip in its scope"
    );

    // Switching away and back must not revive it or re-issue cleanup.
    rt.switch_to(THREAD_B);
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty()
    );
    rt.switch_to(THREAD_A);
    rt.settle();
    rt.pump();
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty()
    );
    assert_eq!(transport.deletes().len(), 1, "cleanup issued at most once");
}

#[test]
fn linked_record_is_never_deleted() {
    let temp = TempDir::new("linked-local");
    let file = temp.write("linked.txt", b"linked-bytes");
    let transport = StagingTransport::new(
        vec![Ok(record("att-linked", "linked.txt", 12, Some("turn-1")))],
        vec![Ok(())],
    );
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    rt.wait_until("linked record ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Ready)
    });
    let local_id = current_entry(&rt.rt.state, "linked.txt").local_id.clone();
    assert!(current_entry(&rt.rt.state, "linked.txt").is_linked());
    let remove = rt
        .element(&attachment_remove_key(&local_id))
        .expect("remove action renders");
    assert!(
        remove.disabled && !remove.focusable,
        "linked chip remove must be disabled: {remove:?}"
    );

    assert!(rt.rt.state.remove_staged_attachment(&local_id));
    rt.settle();
    let entry = current_entry(&rt.rt.state, "linked.txt");
    assert_eq!(
        entry.status,
        AttachmentStageStatus::Ready,
        "chip stays: {entry:?}"
    );
    assert!(
        entry
            .delete_error
            .as_deref()
            .is_some_and(|m| m.contains("linked")),
        "{entry:?}"
    );
    assert!(
        transport.deletes().is_empty(),
        "a record committed to a turn must never be sent DELETE"
    );
    assert!(rt.rt.state.attachment_cleanup_issued.is_empty());
}

#[test]
fn linked_file_409_keeps_chip_and_cleanup_is_issued_once() {
    let temp = TempDir::new("linked-409");
    let file = temp.write("conflict.txt", b"conflict-bytes");
    let transport = StagingTransport::new(
        vec![Ok(record("att-conflict", "conflict.txt", 14, None))],
        vec![Err(http_error(
            409,
            "DELETE",
            "/api/attachments/att-conflict",
        ))],
    );
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    rt.wait_until("conflict record ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Ready)
    });
    let local_id = current_entry(&rt.rt.state, "conflict.txt").local_id.clone();

    rt.click_key(&attachment_remove_key(&local_id));
    rt.wait_until("409 surfaced on chip", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| {
                entry
                    .delete_error
                    .as_deref()
                    .is_some_and(|m| m.contains("linked"))
            })
    });
    let entry = current_entry(&rt.rt.state, "conflict.txt");
    assert_eq!(entry.status, AttachmentStageStatus::Ready);
    assert!(!entry.removing);
    assert_eq!(transport.deletes(), vec!["att-conflict".to_owned()]);

    // A second remove press must not re-issue the cleanup for this ID.
    assert!(!rt.rt.state.remove_staged_attachment(&local_id));
    rt.click_key(&attachment_remove_key(&local_id));
    assert_eq!(
        transport.deletes().len(),
        1,
        "cleanup issued at most once per ID"
    );
    let entry = current_entry(&rt.rt.state, "conflict.txt");
    assert!(
        !entry.removing,
        "already-issued cleanup must not leave the chip stuck Removing: {entry:?}"
    );
    assert!(
        entry
            .delete_error
            .as_deref()
            .is_some_and(|m| m.contains("linked")),
        "409 error must stay visible: {entry:?}"
    );
    assert!(entry.record.is_some());
}

#[test]
fn deletion_failure_keeps_chip_and_cleanup_is_issued_once() {
    let temp = TempDir::new("delete-fails");
    let file = temp.write("keepme.txt", b"keep-bytes");
    let transport = StagingTransport::new(
        vec![Ok(record("att-keep", "keepme.txt", 10, None))],
        vec![Err(http_error(500, "DELETE", "/api/attachments/att-keep"))],
    );
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    rt.wait_until("keepme ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Ready)
    });
    let local_id = current_entry(&rt.rt.state, "keepme.txt").local_id.clone();

    rt.click_key(&attachment_remove_key(&local_id));
    rt.wait_until("delete failure surfaced", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| {
                entry
                    .delete_error
                    .as_deref()
                    .is_some_and(|m| m.contains("Could not remove"))
            })
    });
    let entry = current_entry(&rt.rt.state, "keepme.txt");
    assert_eq!(
        entry.status,
        AttachmentStageStatus::Ready,
        "chip preserved: {entry:?}"
    );
    assert!(!entry.removing);
    assert_eq!(transport.deletes(), vec!["att-keep".to_owned()]);

    assert!(!rt.rt.state.remove_staged_attachment(&local_id));
    assert_eq!(
        transport.deletes().len(),
        1,
        "cleanup issued at most once per ID"
    );
    let entry = current_entry(&rt.rt.state, "keepme.txt");
    assert!(
        !entry.removing,
        "repeated remove after failure must not leave the chip stuck Removing: {entry:?}"
    );
    assert!(
        entry
            .delete_error
            .as_deref()
            .is_some_and(|m| m.contains("Could not remove")),
        "deletion failure must stay visible: {entry:?}"
    );
}

#[test]
fn ready_unlinked_remove_issues_cleanup_once_and_retires_chip() {
    let temp = TempDir::new("remove-ready");
    let file = temp.write("ready.txt", b"ready-bytes");
    let transport = StagingTransport::new(
        vec![Ok(record("att-ready", "ready.txt", 11, None))],
        vec![Ok(())],
    );
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    rt.wait_until("ready record ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Ready)
    });
    let local_id = current_entry(&rt.rt.state, "ready.txt").local_id.clone();
    let remove = rt
        .element(&attachment_remove_key(&local_id))
        .expect("remove button");
    assert!(remove.focusable && !remove.disabled, "{remove:?}");

    // Synchronous double-press: the second must be a no-op (still Removing).
    assert!(rt.rt.state.remove_staged_attachment(&local_id));
    assert!(current_entry(&rt.rt.state, "ready.txt").removing);
    assert!(!rt.rt.state.remove_staged_attachment(&local_id));

    rt.wait_until("chip retired after delete reply", |state| {
        state.staged_attachments_for_current_scope().is_empty()
    });
    assert_eq!(transport.deletes(), vec!["att-ready".to_owned()]);
    assert!(
        rt.element(&composer_attachment_key(&local_id)).is_none(),
        "retired chip must leave the tree"
    );
    assert!(rt.rt.state.pending_attachment_deletes.is_empty());
}

#[test]
fn switching_threads_keeps_queue_scoped_and_submit_gate_scoped() {
    let temp = TempDir::new("switch");
    let file = temp.write("scoped.txt", b"scoped-bytes");
    let gate = Gate::new();
    let mut transport = StagingTransport::new(
        vec![Ok(record("att-scoped", "scoped.txt", 12, None))],
        vec![Ok(())],
    );
    transport.upload_gate = Some(Arc::clone(&gate));
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let scope_a = scope_key(&state);
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    assert!(
        gate.wait_started(Duration::from_secs(5)),
        "upload must start"
    );
    rt.rt.state.set_draft_text("In A.");
    assert!(
        !rt.rt.state.can_submit_composer(),
        "A blocks while uploading"
    );

    rt.switch_to(THREAD_B);
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "B must not show A's chip"
    );
    rt.rt.state.set_draft_text("In B.");
    assert!(
        rt.rt.state.can_submit_composer(),
        "A's unresolved upload must not block B's scope"
    );

    gate.release();
    rt.wait_until("A entry ready after switch", |state| {
        state
            .staged_attachments
            .get(&scope_a)
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.status == AttachmentStageStatus::Ready)
            })
    });
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "late result stays in A"
    );

    rt.switch_to(THREAD_A);
    let local_id = current_entry(&rt.rt.state, "scoped.txt").local_id.clone();
    rt.click_key(&attachment_remove_key(&local_id));
    rt.wait_until("A chip retired", |state| {
        state.staged_attachments_for_current_scope().is_empty()
    });
    assert_eq!(transport.deletes(), vec!["att-scoped".to_owned()]);
}

#[test]
fn staging_scene_is_registered_with_all_chip_states() {
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "staging"),
        "staging scene must be registered"
    );
    let _ = app_spec();
    let mut runtime = app()
        .wheel_glide(false)
        .with_state({
            let mut state = AppState::default();
            scenes::staging(&mut state);
            state
        })
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    runtime.frame(0.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();

    assert!(
        runtime.overflow_warnings().is_empty(),
        "staging scene must not overflow: {:?}",
        runtime.overflow_warnings()
    );
    let staged = runtime.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 4, "{staged:?}");
    assert_eq!(staged[0].status, AttachmentStageStatus::Ready);
    assert_eq!(staged[1].status, AttachmentStageStatus::Ready);
    assert!(staged[1].is_linked(), "second scene record is linked");
    assert_eq!(staged[2].status, AttachmentStageStatus::Uploading);
    assert_eq!(staged[3].status, AttachmentStageStatus::Error);
    assert!(
        !runtime.state.can_submit_composer(),
        "scene draft must not submit while a chip is uploading"
    );

    let elements = runtime.elements();
    for entry in staged {
        assert!(
            elements.iter().any(|element| {
                element.key.as_deref() == Some(composer_attachment_key(&entry.local_id).as_str())
            }),
            "missing chip {}",
            entry.local_id
        );
        assert!(
            elements.iter().any(|element| {
                element.key.as_deref() == Some(attachment_remove_key(&entry.local_id).as_str())
            }),
            "missing remove action for {}",
            entry.local_id
        );
    }
    let retry = elements
        .iter()
        .find(|element| {
            element.key.as_deref() == Some(attachment_retry_key(&staged[3].local_id).as_str())
        })
        .expect("failed scene chip must expose retry");
    assert!(retry.focusable && !retry.disabled, "{retry:?}");
    let linked_remove = elements
        .iter()
        .find(|element| {
            element.key.as_deref() == Some(attachment_remove_key(&staged[1].local_id).as_str())
        })
        .expect("linked scene chip keeps a (disabled) remove action");
    assert!(
        linked_remove.disabled && !linked_remove.focusable,
        "{linked_remove:?}"
    );
    let send = elements
        .iter()
        .find(|element| element.key.as_deref() == Some(COMPOSER_SEND_KEY))
        .expect("send button renders");
    assert!(send.disabled && !send.focusable, "{send:?}");

    let texts: Vec<String> = elements
        .iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("Already linked")),
        "{texts:?}"
    );
    assert!(
        texts.iter().any(|t| t.contains("Could not remove")),
        "{texts:?}"
    );
    assert!(texts.iter().any(|t| t == "Retry"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Remove"), "{texts:?}");
}

#[test]
fn remove_and_retry_keys_are_stable_and_scoped() {
    assert_eq!(
        attachment_remove_key("local-att-9"),
        "composer-attachment-remove-local-att-9"
    );
    assert_eq!(
        attachment_retry_key("local-att-9"),
        "composer-attachment-retry-local-att-9"
    );
    assert_eq!(
        composer_attachment_key("local-att-9"),
        "composer-attachment-local-att-9"
    );
}
