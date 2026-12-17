//! Task 07.02: picker/drop staging into scoped per-file upload state.

mod support;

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
use anvil_client::{AttachmentUpload, Client, ClientError};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::scenes;
use anvil_desktop::uploads::AttachmentStageStatus;
use anvil_desktop::views::composer::{COMPOSER_ATTACH_KEY, composer_attachment_key};
use anvil_desktop::views::sidebar::{LocalDate, draft_key_for};
use anvil_desktop::worker::{
    DEFAULT_SERVER_URL, FakeClock, HttpTransport, RuntimeState, Transport,
};
use anvil_desktop::{app, app_spec};
use rune::{Env, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-upload-a";
const THREAD_B: &str = "thread-upload-b";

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

#[derive(Clone, Debug)]
struct RecordedUpload {
    filename: String,
    mime_type: String,
    thread_id: Option<String>,
    bytes: Vec<u8>,
}

#[derive(Debug, Default)]
struct UploadTransportState {
    uploads: Vec<RecordedUpload>,
    results: VecDeque<Result<AttachmentRecord, ClientError>>,
}

/// Scripted transport recording every upload the worker sends it.
#[derive(Clone, Debug, Default)]
struct UploadTransport {
    state: Arc<Mutex<UploadTransportState>>,
    gate: Option<Arc<Gate>>,
}

impl UploadTransport {
    fn scripted(results: Vec<Result<AttachmentRecord, ClientError>>) -> Self {
        Self {
            state: Arc::new(Mutex::new(UploadTransportState {
                results: results.into(),
                ..UploadTransportState::default()
            })),
            gate: None,
        }
    }

    fn gated(record: AttachmentRecord) -> (Self, Arc<Gate>) {
        let gate = Gate::new();
        (
            Self {
                state: Arc::new(Mutex::new(UploadTransportState {
                    results: VecDeque::from_iter([Ok(record)]),
                    ..UploadTransportState::default()
                })),
                gate: Some(Arc::clone(&gate)),
            },
            gate,
        )
    }

    fn uploads(&self) -> Vec<RecordedUpload> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .uploads
            .clone()
    }
}

impl Transport for UploadTransport {
    fn health(&self) -> Result<anvil_client::Health, ClientError> {
        Ok(anvil_client::Health {
            ok: true,
            version: "test".to_owned(),
        })
    }

    fn upload_attachment(
        &self,
        upload: &AttachmentUpload,
        thread_id: Option<&str>,
    ) -> Result<AttachmentRecord, ClientError> {
        {
            let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            state.uploads.push(RecordedUpload {
                filename: upload.filename.clone(),
                mime_type: upload.mime_type.clone(),
                thread_id: thread_id.map(str::to_owned),
                bytes: upload.bytes.clone(),
            });
        }
        if let Some(gate) = &self.gate {
            gate.wait_until_released();
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .results
            .pop_front()
            .unwrap_or_else(|| {
                Err(ClientError::InvalidRequest {
                    parameter: "transport",
                    reason: "no scripted upload response",
                })
            })
    }
}

fn thread_summary(id: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("project-1".to_owned()),
        title: format!("Upload review {id}"),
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

fn record(id: &str, filename: &str, mime_type: &str, size_bytes: u64) -> AttachmentRecord {
    AttachmentRecord {
        id: id.to_owned(),
        thread_id: Some(THREAD_A.to_owned()),
        turn_id: None,
        filename: filename.to_owned(),
        mime_type: mime_type.to_owned(),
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
                    "timed out waiting for {label}; staged={:?} pending_uploads={} selected={:?}",
                    self.rt.state.staged_attachments,
                    self.rt.state.pending_uploads.len(),
                    self.rt.state.selected_thread_id,
                );
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn click_key(&mut self, key: &str) {
        let element = self
            .rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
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
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "anvil-file-input-{label}-{}-{id}",
            std::process::id()
        ));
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

#[test]
fn picker_and_drop_share_one_staging_path_and_upload_on_worker() {
    let temp = TempDir::new("shared");
    let picked = temp.write("picked.txt", b"picked-bytes");
    let dropped = temp.write("dropped.csv", b"a,b\n1,2\n");
    let transport = UploadTransport::scripted(vec![
        Ok(record("att-picked", "picked.txt", "text/plain", 12)),
        Ok(record("att-dropped", "dropped.csv", "text/csv", 8)),
    ]);
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let expected_scope = scope_key(&state);
    let mut rt = TestRuntime::new(state, clock);

    // Native picker: clicking Attach opens the (fake-resolved) multi-file dialog.
    rt.click_key(COMPOSER_ATTACH_KEY);
    assert!(
        rt.rt.file_dialog().is_some(),
        "Attach must open the native file dialog"
    );
    assert!(
        rt.rt.file_dialog_multiple(),
        "picker must allow multiple files"
    );
    rt.rt
        .resolve_file_dialog_files(Some(vec![picked.clone()]))
        .expect("resolve picker");
    rt.pump();
    rt.wait_until("picker file ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| {
                entry.filename == "picked.txt" && entry.status == AttachmentStageStatus::Ready
            })
    });

    // Drop target: dropping on the composer stages through the same path.
    assert!(!rt.rt.state.attachment_drop_hover);
    let slot = rt.rt.find("timeline-composer-slot");
    rt.rt.drag_files(vec![dropped.clone()], slot);
    rt.pump();
    assert!(
        rt.rt.state.attachment_drop_hover,
        "drag hover must light the drop target"
    );
    rt.rt.drop_files(vec![dropped.clone()], slot);
    rt.pump();
    assert!(!rt.rt.state.attachment_drop_hover);
    rt.wait_until("dropped file ready", |state| {
        state.staged_attachments_for_current_scope().len() == 2
            && state
                .staged_attachments_for_current_scope()
                .iter()
                .all(|entry| entry.status == AttachmentStageStatus::Ready)
    });

    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 2);
    assert_ne!(
        staged[0].local_id, staged[1].local_id,
        "local IDs must be distinct"
    );
    assert!(
        staged.iter().all(|entry| entry.draft_key == expected_scope),
        "every entry is bound to the draft scope captured before the async read: {staged:?}"
    );
    assert_eq!(
        staged[0].record.as_ref().map(|r| r.id.as_str()),
        Some("att-picked")
    );
    assert_eq!(
        staged[1].record.as_ref().map(|r| r.id.as_str()),
        Some("att-dropped")
    );

    let uploads = transport.uploads();
    assert_eq!(uploads.len(), 2, "{uploads:?}");
    assert_eq!(uploads[0].filename, "picked.txt");
    assert_eq!(uploads[0].mime_type, "text/plain");
    assert_eq!(uploads[0].thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(uploads[0].bytes, b"picked-bytes");
    assert_eq!(uploads[1].filename, "dropped.csv");
    assert_eq!(uploads[1].mime_type, "text/csv");
    assert_eq!(uploads[1].bytes, b"a,b\n1,2\n");

    // Rendered chips expose both files with progress.
    for entry in staged {
        assert!(
            rt.rt.elements().iter().any(|element| element.key.as_deref()
                == Some(composer_attachment_key(&entry.local_id).as_str())),
            "missing chip for {}",
            entry.local_id
        );
    }
}

#[test]
fn picker_cancellation_is_a_noop() {
    let transport = UploadTransport::scripted(vec![]);
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    rt.click_key(COMPOSER_ATTACH_KEY);
    assert!(rt.rt.file_dialog().is_some());
    rt.rt
        .resolve_file_dialog_files(None)
        .expect("resolve cancellation");
    rt.settle();
    rt.pump();

    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "cancellation must not stage anything"
    );
    assert!(rt.rt.state.pending_uploads.is_empty());
    assert!(
        transport.uploads().is_empty(),
        "cancellation must not upload"
    );
}

#[test]
fn duplicate_filenames_get_distinct_local_ids_and_uploads() {
    let temp = TempDir::new("duplicates");
    let first = temp.write("one/notes.txt", b"first");
    let second = temp.write("two/notes.txt", b"second!");
    let transport = UploadTransport::scripted(vec![
        Ok(record("att-dup-1", "notes.txt", "text/plain", 5)),
        Ok(record("att-dup-2", "notes.txt", "text/plain", 7)),
    ]);
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    let changed = rt.rt.state.accept_attachment_files(&[first, second]);
    assert!(changed);
    rt.wait_until("both duplicates ready", |state| {
        state.staged_attachments_for_current_scope().len() == 2
            && state
                .staged_attachments_for_current_scope()
                .iter()
                .all(|entry| entry.status == AttachmentStageStatus::Ready)
    });

    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 2);
    assert_ne!(staged[0].local_id, staged[1].local_id);
    assert!(staged.iter().all(|entry| entry.filename == "notes.txt"));
    let uploads = transport.uploads();
    assert_eq!(uploads.len(), 2);
    // Workers run concurrently, so upload order is not guaranteed.
    let mut payloads: Vec<&[u8]> = uploads
        .iter()
        .map(|upload| upload.bytes.as_slice())
        .collect();
    payloads.sort();
    assert_eq!(payloads, vec![b"first".as_slice(), b"second!".as_slice()]);
}

#[test]
fn directory_unavailable_and_oversize_paths_are_rejected_before_send() {
    let temp = TempDir::new("rejected");
    let folder = temp.path.join("a-folder");
    std::fs::create_dir_all(&folder).expect("create folder fixture");
    let missing = temp.path.join("missing.txt");
    let oversize = temp.write("big.bin", &vec![9u8; 20 * 1024 * 1024 + 1]);
    let good = temp.write("good.txt", b"good");
    let transport =
        UploadTransport::scripted(vec![Ok(record("att-good", "good.txt", "text/plain", 4))]);
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    let slot = rt.rt.find("timeline-composer-slot");
    rt.rt
        .drop_files(vec![folder, missing, oversize, good], slot);
    rt.pump();
    rt.wait_until("good file ready beside rejections", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| {
                entry.filename == "good.txt" && entry.status == AttachmentStageStatus::Ready
            })
    });

    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 4, "{staged:?}");
    let by_name = |name: &str| {
        staged
            .iter()
            .find(|entry| entry.filename == name)
            .unwrap_or_else(|| panic!("missing staged entry {name}"))
    };
    let folder_entry = by_name("a-folder");
    assert_eq!(folder_entry.status, AttachmentStageStatus::Error);
    assert!(
        folder_entry
            .error
            .as_deref()
            .is_some_and(|m| m.contains("folder")),
        "{folder_entry:?}"
    );
    let missing_entry = by_name("missing.txt");
    assert_eq!(missing_entry.status, AttachmentStageStatus::Error);
    assert!(
        missing_entry
            .error
            .as_deref()
            .is_some_and(|m| m.contains("unavailable")),
        "{missing_entry:?}"
    );
    let big_entry = by_name("big.bin");
    assert_eq!(big_entry.status, AttachmentStageStatus::Error);
    assert!(
        big_entry
            .error
            .as_deref()
            .is_some_and(|m| m.contains("20 MiB")),
        "{big_entry:?}"
    );

    let uploads = transport.uploads();
    assert_eq!(
        uploads.len(),
        1,
        "only the valid file may be sent: {uploads:?}"
    );
    assert_eq!(uploads[0].filename, "good.txt");
    assert!(rt.rt.state.pending_uploads.is_empty());
}

#[test]
fn late_upload_result_after_switching_stays_in_original_scope() {
    let temp = TempDir::new("late");
    let file = temp.write("late.txt", b"late-bytes");
    let (transport, gate) =
        UploadTransport::gated(record("att-late", "late.txt", "text/plain", 10));
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let scope_a = scope_key(&state);
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    assert!(
        gate.wait_started(Duration::from_secs(5)),
        "worker upload must start"
    );
    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 1);
    assert_eq!(
        staged[0].status,
        AttachmentStageStatus::Uploading,
        "per-file progress must show while the worker is blocked"
    );
    let local_id = staged[0].local_id.clone();

    // Switch conversations before the worker reply lands.
    rt.rt.state.selected_thread_id = Some(THREAD_B.to_owned());
    rt.rt.state.thread_selection_seq += 1;
    rt.pump();
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "the new scope must not show the other conversation's file"
    );

    gate.release();
    rt.wait_until("late reply applied to original scope", |state| {
        state
            .staged_attachments
            .get(&scope_a)
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry.local_id == local_id && entry.status == AttachmentStageStatus::Ready
                })
            })
    });
    assert!(
        rt.rt
            .state
            .staged_attachments_for_current_scope()
            .is_empty(),
        "late result must not leak into the switched-to scope"
    );

    // Switching back reveals the finished upload.
    rt.rt.state.selected_thread_id = Some(THREAD_A.to_owned());
    rt.rt.state.thread_selection_seq += 1;
    rt.pump();
    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].status, AttachmentStageStatus::Ready);
    assert_eq!(
        staged[0].record.as_ref().map(|r| r.id.as_str()),
        Some("att-late")
    );
}

#[test]
fn worker_upload_reads_path_bytes_and_posts_via_http_client() {
    let temp = TempDir::new("http");
    let file = temp.write("café notes.txt", b"http-bytes");
    let server = TestServer::start(vec![CannedResponse::json(
        201,
        r#"{"attachment":{"id":"att-http","threadId":"thread-upload-a","turnId":null,"filename":"café notes.txt","mimeType":"text/plain","sizeBytes":10,"kind":"text","createdAt":"2026-12-17T10:00:00.000Z"}}"#,
    )]);
    let client = Client::new(&server.base_url()).expect("loopback client");
    let transport = Arc::new(HttpTransport::new(client));
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(&server.base_url())
        .expect("connect http runtime");
    let thread_a = thread_summary(THREAD_A);
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread_a.clone()]);
    state.threads_status = LoadState::Ready;
    state.selected_thread_id = Some(THREAD_A.to_owned());
    state.selected_snapshot = Some(snapshot_for(&thread_a));
    state.snapshot_status = LoadState::Ready;
    state.startup_suppressed = true;

    let mut rt = TestRuntime::new(state, clock);
    assert!(rt.rt.state.accept_attachment_files(&[file]));
    rt.wait_until("http upload ready", |state| {
        state
            .staged_attachments_for_current_scope()
            .iter()
            .any(|entry| entry.status == AttachmentStageStatus::Ready)
    });

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/attachments");
    let body = requests[0].body_text();
    assert!(
        body.contains("http-bytes"),
        "path bytes must reach the client: {body}"
    );
    assert!(
        body.contains("thread-upload-a"),
        "thread scope must be posted: {body}"
    );
    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(
        staged[0].record.as_ref().map(|r| r.id.as_str()),
        Some("att-http")
    );
    assert_eq!(staged[0].filename, "café notes.txt");
}

#[test]
fn reconnect_interrupts_inflight_upload_and_ignores_stale_reply() {
    let temp = TempDir::new("reconnect");
    let file = temp.write("interrupted.txt", b"interrupted-bytes");
    let (transport, gate) =
        UploadTransport::gated(record("att-stale", "interrupted.txt", "text/plain", 17));
    let (state, clock) = base_state(Arc::new(transport.clone()));
    let mut rt = TestRuntime::new(state, clock);

    assert!(rt.rt.state.accept_attachment_files(&[file]));
    assert!(
        gate.wait_started(Duration::from_secs(5)),
        "worker upload must start"
    );
    assert_eq!(
        rt.rt.state.staged_attachments_for_current_scope()[0].status,
        AttachmentStageStatus::Uploading
    );

    assert!(rt.rt.state.reconnect(DEFAULT_SERVER_URL).is_ok());
    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].status, AttachmentStageStatus::Error);
    assert!(
        staged[0]
            .error
            .as_deref()
            .is_some_and(|message| message.contains("interrupted")),
        "{staged:?}"
    );
    assert!(rt.rt.state.pending_uploads.is_empty());

    gate.release();
    rt.pump();
    rt.settle();
    rt.pump();
    let staged = rt.rt.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].status, AttachmentStageStatus::Error);
    assert!(
        staged[0].record.is_none(),
        "stale old-generation reply must not mark the upload ready: {staged:?}"
    );
    assert!(rt.rt.state.pending_uploads.is_empty());
    assert_eq!(transport.uploads().len(), 1);
}

#[test]
fn upload_scene_is_registered_with_progress_states() {
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "upload"),
        "upload scene must be registered"
    );
    let _ = app_spec();
    let mut runtime = app()
        .wheel_glide(false)
        .with_state({
            let mut state = AppState::default();
            scenes::upload(&mut state);
            state
        })
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    runtime.frame(0.0);
    runtime.settle_all();
    runtime.frame(1.0 / 60.0);
    runtime.settle_all();

    assert!(
        runtime.overflow_warnings().is_empty(),
        "upload scene must not overflow: {:?}",
        runtime.overflow_warnings()
    );
    let staged = runtime.state.staged_attachments_for_current_scope();
    assert_eq!(staged.len(), 4, "{staged:?}");
    assert_eq!(staged[0].status, AttachmentStageStatus::Ready);
    assert_eq!(staged[1].status, AttachmentStageStatus::Ready);
    assert_ne!(staged[0].local_id, staged[1].local_id);
    assert_eq!(
        staged[0].filename, staged[1].filename,
        "duplicate filenames in scene"
    );
    assert_eq!(staged[2].status, AttachmentStageStatus::Uploading);
    assert_eq!(staged[3].status, AttachmentStageStatus::Error);

    let elements = runtime.elements();
    assert!(
        elements
            .iter()
            .any(|element| element.key.as_deref() == Some(COMPOSER_ATTACH_KEY)),
        "attach button must render"
    );
    for entry in staged {
        assert!(
            elements.iter().any(|element| {
                element.key.as_deref() == Some(composer_attachment_key(&entry.local_id).as_str())
            }),
            "missing chip {}",
            entry.local_id
        );
    }
    let texts: Vec<String> = elements
        .iter()
        .filter_map(|element| element.text.clone())
        .collect();
    assert!(texts.iter().any(|t| t == "notes.txt"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "café-data.csv"), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("Uploading")), "{texts:?}");
    assert!(texts.iter().any(|t| t.contains("20 MiB")), "{texts:?}");
}
