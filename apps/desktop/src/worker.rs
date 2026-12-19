//! Worker bridge, injected clocks/transports, scheduling and startup configuration.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anvil_client::protocol::api::AttachmentRecord;
use anvil_client::protocol::api::{
    CopilotDeviceFlowPoll, CopilotDeviceFlowStart, CreateMemoryFeedbackRequest,
    CreateProjectRequest, CreateTemporalFactRequest, CreateThreadRequest, ForkThreadRequest,
    InterruptTurnRequest, McpServerStatus, MemoryInspectorSnapshot, ModelCatalog,
    ProviderAuthStatus, ResolveToolApprovalRequest, RevertThreadRequest, StartTurnRequest,
    SteerTurnRequest, ThreadSnapshot, ThreadSummary, UpdateMcpServerRequest, UpdateProjectRequest,
    UpdateTemporalFactRequest, UpdateThreadMemoryModeRequest, UpdateThreadRequest,
    UpdateUserProfileRequest,
};
use anvil_client::protocol::events::TurnEvent;
use anvil_client::protocol::memory::{MemoryFeedback, Project, TemporalFact, UserProfile};
use anvil_client::{
    AcceptedTurnStream, AttachmentDownload, AttachmentUpload, Client, ClientError, Health,
};
use rune::Waker;

use crate::export::{ExportFileWriter, ExportWriteError, SystemExportFileWriter};
use crate::server_process::ManagedServerPackage;

pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:3001";
pub const SERVER_ENV_VAR: &str = "ANVIL_SERVER_URL";
/// Upper bound for queued UI-to-worker commands.
pub const COMMAND_QUEUE_CAPACITY: usize = 64;
/// Upper bound for backend-to-UI messages. Stream readers block instead of growing memory.
pub const MAX_INBOX_MESSAGES: usize = 1024;
/// Upper bound for concurrent blocking worker commands.
pub const WORKER_CONCURRENCY: usize = 8;
/// Upper bound for backend messages drained during one `poll` call.
pub const MAX_MESSAGES_PER_POLL: usize = 64;

/// Shared cancellation token for one accepted or opening stream request.
#[derive(Debug)]
struct StreamControl {
    cancelled: AtomicBool,
}

impl StreamControl {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Request-scoped cancellation registry shared by the UI state, worker and readers.
#[derive(Clone, Debug, Default)]
pub(crate) struct StreamRegistry {
    controls: Arc<Mutex<HashMap<RequestId, Arc<StreamControl>>>>,
    // Shared across worker generations. Never hold this lock during transport I/O.
    executing: Arc<Mutex<HashSet<RequestId>>>,
}

impl StreamRegistry {
    fn register(&self, request_id: RequestId) -> Arc<StreamControl> {
        let mut controls = self
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        Arc::clone(
            controls
                .entry(request_id)
                .or_insert_with(|| Arc::new(StreamControl::new())),
        )
    }

    pub(crate) fn cancel(&self, request_id: RequestId) -> bool {
        let controls = self
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(control) = controls.get(&request_id) {
            control.cancel();
            true
        } else {
            false
        }
    }

    pub(crate) fn cancel_all(&self) {
        let controls = self
            .controls
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        for control in controls.values() {
            control.cancel();
        }
    }

    fn remove(&self, request_id: RequestId) {
        self.controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&request_id);
    }

    fn len(&self) -> usize {
        self.controls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }
}

struct CancellableStream {
    inner: TurnStream,
    control: Arc<StreamControl>,
}

impl CancellableStream {
    fn new(inner: TurnStream, control: Arc<StreamControl>) -> Self {
        Self { inner, control }
    }
}

impl Read for CancellableStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.control.is_cancelled() {
            return Ok(0);
        }
        let count = self.inner.read(buf)?;
        if self.control.is_cancelled() {
            return Ok(0);
        }
        Ok(count)
    }
}

pub type ConnectionGen = u64;
pub type RequestId = u64;
pub type StreamSeq = u64;

/// GitHub Copilot device-flow code. The raw value is a credential: it is only exposed to the
/// client poll request and is always redacted from Debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct CopilotDeviceCode(String);

impl CopilotDeviceCode {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for CopilotDeviceCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("CopilotDeviceCode([redacted])")
    }
}

/// Worker reply for a started device flow with a redacted device code in Debug output.
#[derive(Clone, PartialEq, Eq)]
pub struct CopilotDeviceFlowStartReply {
    pub device_code: CopilotDeviceCode,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u32,
    pub interval: u32,
}

impl fmt::Debug for CopilotDeviceFlowStartReply {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CopilotDeviceFlowStartReply")
            .field("device_code", &"[redacted]")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish()
    }
}

impl From<CopilotDeviceFlowStart> for CopilotDeviceFlowStartReply {
    fn from(start: CopilotDeviceFlowStart) -> Self {
        Self {
            device_code: CopilotDeviceCode::new(start.device_code),
            user_code: start.user_code,
            verification_uri: start.verification_uri,
            expires_in: start.expires_in,
            interval: start.interval,
        }
    }
}

/// Monotonic wall clock in seconds.
pub trait Clock: Send + Sync + fmt::Debug {
    fn now(&self) -> f64;
}

/// Production clock based on a monotonic instant.
#[derive(Debug)]
pub struct SystemClock {
    start: std::time::Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: std::time::Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
}

/// Manually advanced clock for deterministic scheduling tests.
#[derive(Clone, Debug)]
pub struct FakeClock {
    now: Arc<Mutex<f64>>,
}

impl FakeClock {
    pub fn new(start: f64) -> Self {
        Self {
            now: Arc::new(Mutex::new(start)),
        }
    }

    pub fn set(&self, now: f64) {
        *self.now.lock().unwrap_or_else(|err| err.into_inner()) = now;
    }

    pub fn advance(&self, delta: f64) {
        let mut guard = self.now.lock().unwrap_or_else(|err| err.into_inner());
        *guard += delta;
    }

    pub fn now(&self) -> f64 {
        *self.now.lock().unwrap_or_else(|err| err.into_inner())
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new(0.0)
    }
}

impl Clock for FakeClock {
    fn now(&self) -> f64 {
        Self::now(self)
    }
}

/// Platform seam for opening validated external HTTP(S) links.
///
/// The desktop never shells out for citation destinations or unknown schemes; callers must
/// validate the URL before invoking an opener, and tests inject [`RecordingOpener`] so no OS
/// browser is launched.
pub trait ExternalOpener: Send + Sync + fmt::Debug {
    fn open_url(&self, url: &str) -> Result<(), String>;
}

/// Production browser opener backed by Windows' URL protocol handler.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemOpener;

impl ExternalOpener for SystemOpener {
    fn open_url(&self, url: &str) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            std::process::Command::new("rundll32.exe")
                .args(["url.dll,FileProtocolHandler", url])
                .spawn()
                .map(|_| ())
                .map_err(|error| error.to_string())
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = url;
            Err("external opener is unavailable on this platform".to_owned())
        }
    }
}

/// Test opener that records every validated URL without launching an OS process.
#[derive(Clone, Debug, Default)]
pub struct RecordingOpener {
    calls: Arc<Mutex<Vec<String>>>,
}

impl RecordingOpener {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    pub fn count(&self) -> usize {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }
}

impl ExternalOpener for RecordingOpener {
    fn open_url(&self, url: &str) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(url.to_owned());
        Ok(())
    }
}

/// Owned, movable byte stream for an accepted turn response.
pub struct TurnStream {
    reader: Box<dyn Read + Send>,
}

impl TurnStream {
    pub fn new<R>(reader: R) -> Self
    where
        R: Read + Send + 'static,
    {
        Self {
            reader: Box::new(reader),
        }
    }

    pub fn from_accepted(stream: AcceptedTurnStream) -> Self {
        Self::new(stream)
    }
}

impl fmt::Debug for TurnStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.debug_struct("TurnStream").finish_non_exhaustive()
    }
}

impl Read for TurnStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reader.read(buf)
    }
}

/// Blocking backend operations available to the worker.
pub trait Transport: Send + Sync + fmt::Debug {
    fn health(&self) -> Result<Health, ClientError>;

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn catalog_with_quota(&self) -> Result<ModelCatalog, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn create_project(&self, _request: &CreateProjectRequest) -> Result<Project, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn update_project(
        &self,
        _project_id: &str,
        _request: &UpdateProjectRequest,
    ) -> Result<Project, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn delete_project(&self, _project_id: &str) -> Result<(), ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn list_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn reload_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn update_mcp_server(
        &self,
        _name: &str,
        _request: &UpdateMcpServerRequest,
    ) -> Result<Vec<McpServerStatus>, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn provider_auth(&self) -> Result<Vec<ProviderAuthStatus>, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn start_copilot_device_flow(&self) -> Result<CopilotDeviceFlowStart, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn poll_copilot_device_flow(
        &self,
        _device_code: &str,
    ) -> Result<CopilotDeviceFlowPoll, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn disconnect_copilot(&self) -> Result<(), ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn create_thread(&self, _request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn open_turn(
        &self,
        _thread_id: &str,
        _request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn open_steer(
        &self,
        _thread_id: &str,
        _request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn interrupt_turn(
        &self,
        _thread_id: &str,
        _request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn resolve_tool_approval(
        &self,
        _thread_id: &str,
        _approval_id: &str,
        _request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn revert_thread(
        &self,
        _thread_id: &str,
        _request: &RevertThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn fork_thread(
        &self,
        _thread_id: &str,
        _request: &ForkThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn update_thread(
        &self,
        _thread_id: &str,
        _request: &UpdateThreadRequest,
    ) -> Result<ThreadSummary, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn update_thread_memory_mode(
        &self,
        _thread_id: &str,
        _request: &UpdateThreadMemoryModeRequest,
    ) -> Result<ThreadSummary, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn delete_thread(&self, _thread_id: &str) -> Result<(), ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn get_memory_snapshot(
        &self,
        _project_id: Option<&str>,
        _wait_for_extraction: bool,
    ) -> Result<MemoryInspectorSnapshot, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn update_user_profile(
        &self,
        _request: &UpdateUserProfileRequest,
    ) -> Result<UserProfile, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn create_temporal_fact(
        &self,
        _request: &CreateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn update_temporal_fact(
        &self,
        _fact_id: &str,
        _request: &UpdateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn delete_temporal_fact(&self, _fact_id: &str) -> Result<(), ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn delete_episode(&self, _episode_id: &str) -> Result<(), ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn submit_memory_feedback(
        &self,
        _request: &CreateMemoryFeedbackRequest,
    ) -> Result<MemoryFeedback, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn upload_attachment(
        &self,
        _upload: &AttachmentUpload,
        _thread_id: Option<&str>,
    ) -> Result<AttachmentRecord, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn delete_attachment(&self, _attachment_id: &str) -> Result<(), ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }

    fn download_attachment(&self, _attachment_id: &str) -> Result<AttachmentDownload, ClientError> {
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "unsupported in transport",
        })
    }
}

/// Production loopback HTTP transport backed by `anvil_client::Client`.
#[derive(Clone, Debug)]
pub struct HttpTransport {
    client: Client,
}

impl HttpTransport {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    pub fn from_url(url: &str) -> Result<Self, ClientError> {
        Ok(Self::new(Client::new(url)?))
    }

    pub fn client(&self) -> &Client {
        &self.client
    }
}

impl Transport for HttpTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.client.health()
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.client.catalog()
    }

    fn catalog_with_quota(&self) -> Result<ModelCatalog, ClientError> {
        self.client.catalog_with_quota()
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.client.list_projects()
    }

    fn create_project(&self, request: &CreateProjectRequest) -> Result<Project, ClientError> {
        self.client.create_project(request)
    }

    fn update_project(
        &self,
        project_id: &str,
        request: &UpdateProjectRequest,
    ) -> Result<Project, ClientError> {
        self.client.update_project(project_id, request)
    }

    fn delete_project(&self, project_id: &str) -> Result<(), ClientError> {
        self.client.delete_project(project_id)
    }

    fn list_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        self.client.list_mcp_servers()
    }

    fn reload_mcp_servers(&self) -> Result<Vec<McpServerStatus>, ClientError> {
        self.client.reload_mcp_servers()
    }

    fn update_mcp_server(
        &self,
        name: &str,
        request: &UpdateMcpServerRequest,
    ) -> Result<Vec<McpServerStatus>, ClientError> {
        self.client.update_mcp_server(name, request)
    }

    fn provider_auth(&self) -> Result<Vec<ProviderAuthStatus>, ClientError> {
        self.client.provider_auth()
    }

    fn start_copilot_device_flow(&self) -> Result<CopilotDeviceFlowStart, ClientError> {
        self.client.start_copilot_device_flow()
    }

    fn poll_copilot_device_flow(
        &self,
        device_code: &str,
    ) -> Result<CopilotDeviceFlowPoll, ClientError> {
        self.client.poll_copilot_device_flow(device_code)
    }

    fn disconnect_copilot(&self) -> Result<(), ClientError> {
        self.client.disconnect_copilot()
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.client.list_threads()
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.client.get_thread_snapshot(thread_id)
    }

    fn create_thread(&self, request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        self.client.create_thread(request)
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.client
            .open_turn(thread_id, request)
            .map(TurnStream::from_accepted)
    }

    fn open_steer(
        &self,
        thread_id: &str,
        request: &SteerTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        self.client
            .open_steer(thread_id, request)
            .map(TurnStream::from_accepted)
    }

    fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.client.interrupt_turn(thread_id, request)
    }

    fn resolve_tool_approval(
        &self,
        thread_id: &str,
        approval_id: &str,
        request: &ResolveToolApprovalRequest,
    ) -> Result<bool, ClientError> {
        self.client
            .resolve_tool_approval(thread_id, approval_id, request)
    }

    fn revert_thread(
        &self,
        thread_id: &str,
        request: &RevertThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        self.client.revert_thread(thread_id, request)
    }

    fn fork_thread(
        &self,
        thread_id: &str,
        request: &ForkThreadRequest,
    ) -> Result<ThreadSnapshot, ClientError> {
        self.client.fork_thread(thread_id, request)
    }

    fn update_thread(
        &self,
        thread_id: &str,
        request: &UpdateThreadRequest,
    ) -> Result<ThreadSummary, ClientError> {
        self.client.update_thread(thread_id, request)
    }

    fn update_thread_memory_mode(
        &self,
        thread_id: &str,
        request: &UpdateThreadMemoryModeRequest,
    ) -> Result<ThreadSummary, ClientError> {
        self.client.update_thread_memory_mode(thread_id, request)
    }

    fn delete_thread(&self, thread_id: &str) -> Result<(), ClientError> {
        self.client.delete_thread(thread_id)
    }

    fn get_memory_snapshot(
        &self,
        project_id: Option<&str>,
        wait_for_extraction: bool,
    ) -> Result<MemoryInspectorSnapshot, ClientError> {
        self.client
            .get_memory_snapshot(project_id, wait_for_extraction)
    }

    fn update_user_profile(
        &self,
        request: &UpdateUserProfileRequest,
    ) -> Result<UserProfile, ClientError> {
        self.client.update_user_profile(request)
    }

    fn create_temporal_fact(
        &self,
        request: &CreateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        self.client.create_temporal_fact(request)
    }

    fn update_temporal_fact(
        &self,
        fact_id: &str,
        request: &UpdateTemporalFactRequest,
    ) -> Result<TemporalFact, ClientError> {
        self.client.update_temporal_fact(fact_id, request)
    }

    fn delete_temporal_fact(&self, fact_id: &str) -> Result<(), ClientError> {
        self.client.delete_temporal_fact(fact_id)
    }

    fn delete_episode(&self, episode_id: &str) -> Result<(), ClientError> {
        self.client.delete_episode(episode_id)
    }

    fn submit_memory_feedback(
        &self,
        request: &CreateMemoryFeedbackRequest,
    ) -> Result<MemoryFeedback, ClientError> {
        self.client.submit_memory_feedback(request)
    }

    fn upload_attachment(
        &self,
        upload: &AttachmentUpload,
        thread_id: Option<&str>,
    ) -> Result<AttachmentRecord, ClientError> {
        self.client.upload_attachment(upload, thread_id)
    }

    fn delete_attachment(&self, attachment_id: &str) -> Result<(), ClientError> {
        self.client.delete_attachment(attachment_id)
    }

    fn download_attachment(&self, attachment_id: &str) -> Result<AttachmentDownload, ClientError> {
        self.client.download_attachment(attachment_id)
    }
}

/// Typed backend reply payloads.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendReply {
    Health(Health),
    Catalog(ModelCatalog),
    Quota(ModelCatalog),
    Projects(Vec<Project>),
    ProjectCreated(Project),
    ProjectUpdated(Project),
    ProjectDeleted {
        project_id: String,
    },
    McpServers(Vec<McpServerStatus>),
    ProviderAuth(Vec<ProviderAuthStatus>),
    CopilotDeviceFlowStarted(CopilotDeviceFlowStartReply),
    CopilotDeviceFlowPolled(CopilotDeviceFlowPoll),
    CopilotDisconnected,
    Threads(Vec<ThreadSummary>),
    ThreadSnapshot(ThreadSnapshot),
    ThreadCreated(ThreadSummary),
    TurnAccepted {
        thread_id: String,
    },
    TurnSteered {
        thread_id: String,
    },
    TurnInterrupted {
        thread_id: String,
        interrupted: bool,
    },
    ToolApprovalResolved {
        thread_id: String,
        approval_id: String,
        resolved: bool,
    },
    ThreadReverted(ThreadSnapshot),
    ThreadForked(ThreadSnapshot),
    ThreadUpdated(ThreadSummary),
    ThreadMemoryModeUpdated(ThreadSummary),
    ThreadDeleted {
        thread_id: String,
    },
    MemorySnapshot(MemoryInspectorSnapshot),
    UserProfileUpdated(UserProfile),
    TemporalFactCreated(TemporalFact),
    TemporalFactUpdated(TemporalFact),
    TemporalFactDeleted {
        fact_id: String,
    },
    EpisodeDeleted {
        episode_id: String,
    },
    MemoryFeedbackSubmitted(MemoryFeedback),
    AttachmentUploaded {
        local_id: String,
        record: AttachmentRecord,
    },
    AttachmentDeleted {
        attachment_id: String,
    },
    AttachmentDownloaded {
        attachment_id: String,
        download: AttachmentDownload,
    },
    ExportWritten {
        path: PathBuf,
        bytes_written: usize,
    },
    ExportConflict {
        path: PathBuf,
    },
}

/// Structured category attached to a backend or worker failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendFailureKind {
    InvalidRequest,
    Http,
    Transport,
    Protocol,
    Schema,
    Runtime,
    Other,
}

/// URL-free backend or worker error with a structured category and optional HTTP status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendError {
    pub message: String,
    pub kind: BackendFailureKind,
    pub http_status: Option<u16>,
}

impl BackendError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: BackendFailureKind::Other,
            http_status: None,
        }
    }

    pub fn with_kind(
        message: impl Into<String>,
        kind: BackendFailureKind,
        http_status: Option<u16>,
    ) -> Self {
        Self {
            message: message.into(),
            kind,
            http_status,
        }
    }

    /// True when the failure records an HTTP response with exactly `status`.
    pub fn is_http_status(&self, status: u16) -> bool {
        self.kind == BackendFailureKind::Http && self.http_status == Some(status)
    }

    /// True when the server definitely rejected the write before accepting it.
    pub fn is_definite_rejection(&self) -> bool {
        match self.kind {
            BackendFailureKind::InvalidRequest | BackendFailureKind::Runtime => true,
            BackendFailureKind::Http => self
                .http_status
                .is_some_and(|status| (400..500).contains(&status) && status != 408),
            BackendFailureKind::Transport
            | BackendFailureKind::Protocol
            | BackendFailureKind::Schema
            | BackendFailureKind::Other => false,
        }
    }

    /// True when a write may have reached the server even though no usable response arrived.
    pub fn is_ambiguous_write(&self) -> bool {
        match self.kind {
            BackendFailureKind::InvalidRequest | BackendFailureKind::Runtime => false,
            BackendFailureKind::Http => self
                .http_status
                .is_none_or(|status| status == 408 || status >= 500),
            BackendFailureKind::Transport
            | BackendFailureKind::Protocol
            | BackendFailureKind::Schema => true,
            BackendFailureKind::Other => false,
        }
    }
}

impl fmt::Display for BackendError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for BackendError {}

impl From<ClientError> for BackendError {
    fn from(error: ClientError) -> Self {
        match &error {
            ClientError::InvalidEndpoint(_) | ClientError::InvalidRequest { .. } => {
                Self::with_kind(error.to_string(), BackendFailureKind::InvalidRequest, None)
            }
            ClientError::Http(http) => Self::with_kind(
                error.to_string(),
                BackendFailureKind::Http,
                Some(http.status),
            ),
            ClientError::Transport(_) => {
                Self::with_kind(error.to_string(), BackendFailureKind::Transport, None)
            }
            ClientError::ExpectedEventStream | ClientError::ResponseTooLarge { .. } => {
                Self::with_kind(error.to_string(), BackendFailureKind::Protocol, None)
            }
            ClientError::Schema(_) => {
                Self::with_kind(error.to_string(), BackendFailureKind::Schema, None)
            }
        }
    }
}

impl From<RuntimeError> for BackendError {
    fn from(error: RuntimeError) -> Self {
        Self::with_kind(error.to_string(), BackendFailureKind::Runtime, None)
    }
}

/// Runtime configuration or command-dispatch failure. Diagnostics never echo endpoints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RuntimeError {
    InvalidEndpoint(String),
    WorkerUnavailable,
    CommandQueueFull,
    CommandChannelClosed,
    RequestIdExhausted,
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEndpoint(message) => formatter.write_str(message),
            Self::WorkerUnavailable => formatter.write_str("worker is not running"),
            Self::CommandQueueFull => formatter.write_str("worker command queue is full"),
            Self::CommandChannelClosed => formatter.write_str("worker command channel is closed"),
            Self::RequestIdExhausted => formatter.write_str("request ID space exhausted"),
        }
    }
}

impl std::error::Error for RuntimeError {}

/// Startup option or endpoint resolution failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StartupError {
    MissingServerValue,
    EmptyServerValue,
    DuplicateServer,
    InvalidServer(String),
}

impl fmt::Display for StartupError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingServerValue => formatter.write_str("`--server` requires a value"),
            Self::EmptyServerValue => formatter.write_str("`--server` value must not be empty"),
            Self::DuplicateServer => formatter.write_str("`--server` may only be specified once"),
            Self::InvalidServer(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for StartupError {}

/// Command sent to the worker thread.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Health {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    Catalog {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    Quota {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    Projects {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    CreateProject {
        generation: ConnectionGen,
        request_id: RequestId,
        request: CreateProjectRequest,
    },
    UpdateProject {
        generation: ConnectionGen,
        request_id: RequestId,
        project_id: String,
        request: UpdateProjectRequest,
    },
    DeleteProject {
        generation: ConnectionGen,
        request_id: RequestId,
        project_id: String,
    },
    ListMcpServers {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    ReloadMcpServers {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    UpdateMcpServer {
        generation: ConnectionGen,
        request_id: RequestId,
        name: String,
        request: UpdateMcpServerRequest,
    },
    ProviderAuth {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    StartCopilotDeviceFlow {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    PollCopilotDeviceFlow {
        generation: ConnectionGen,
        request_id: RequestId,
        device_code: CopilotDeviceCode,
    },
    DisconnectCopilot {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    Threads {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    ThreadSnapshot {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
    },
    CreateThread {
        generation: ConnectionGen,
        request_id: RequestId,
        request: CreateThreadRequest,
    },
    OpenTurn {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        start_seq: StreamSeq,
        request: StartTurnRequest,
    },
    OpenSteer {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        start_seq: StreamSeq,
        request: SteerTurnRequest,
    },
    InterruptTurn {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        request: InterruptTurnRequest,
    },
    ResolveToolApproval {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        approval_id: String,
        request: ResolveToolApprovalRequest,
    },
    RevertThread {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        request: RevertThreadRequest,
    },
    ForkThread {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        request: ForkThreadRequest,
    },
    UpdateThread {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        request: UpdateThreadRequest,
    },
    UpdateThreadMemoryMode {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
        request: UpdateThreadMemoryModeRequest,
    },
    DeleteThread {
        generation: ConnectionGen,
        request_id: RequestId,
        thread_id: String,
    },
    MemorySnapshot {
        generation: ConnectionGen,
        request_id: RequestId,
        project_id: Option<String>,
        wait_for_extraction: bool,
    },
    UpdateUserProfile {
        generation: ConnectionGen,
        request_id: RequestId,
        request: UpdateUserProfileRequest,
    },
    CreateTemporalFact {
        generation: ConnectionGen,
        request_id: RequestId,
        request: CreateTemporalFactRequest,
    },
    UpdateTemporalFact {
        generation: ConnectionGen,
        request_id: RequestId,
        fact_id: String,
        request: UpdateTemporalFactRequest,
    },
    DeleteTemporalFact {
        generation: ConnectionGen,
        request_id: RequestId,
        fact_id: String,
    },
    DeleteEpisode {
        generation: ConnectionGen,
        request_id: RequestId,
        episode_id: String,
    },
    SubmitMemoryFeedback {
        generation: ConnectionGen,
        request_id: RequestId,
        request: CreateMemoryFeedbackRequest,
    },
    UploadAttachment {
        generation: ConnectionGen,
        request_id: RequestId,
        local_id: String,
        thread_id: Option<String>,
        path: std::path::PathBuf,
    },
    DeleteAttachment {
        generation: ConnectionGen,
        request_id: RequestId,
        attachment_id: String,
    },
    DownloadAttachment {
        generation: ConnectionGen,
        request_id: RequestId,
        attachment_id: String,
    },
    WriteExport {
        generation: ConnectionGen,
        request_id: RequestId,
        path: PathBuf,
        bytes: Vec<u8>,
        overwrite: bool,
    },
}

fn validated_update_title(
    request: &UpdateThreadRequest,
) -> Result<UpdateThreadRequest, BackendError> {
    let Some(raw) = request.title.as_deref() else {
        return Ok(request.clone());
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BackendError::with_kind(
            "Title must not be empty.",
            BackendFailureKind::InvalidRequest,
            None,
        ));
    }
    if trimmed.chars().count() > 160 {
        return Err(BackendError::with_kind(
            "Title must be 160 characters or fewer.",
            BackendFailureKind::InvalidRequest,
            None,
        ));
    }
    if trimmed == raw {
        Ok(request.clone())
    } else {
        Ok(UpdateThreadRequest {
            title: Some(trimmed.to_owned()),
            ..request.clone()
        })
    }
}

impl Command {
    pub fn generation(&self) -> ConnectionGen {
        match self {
            Self::Health { generation, .. }
            | Self::Catalog { generation, .. }
            | Self::Quota { generation, .. }
            | Self::Projects { generation, .. }
            | Self::CreateProject { generation, .. }
            | Self::UpdateProject { generation, .. }
            | Self::DeleteProject { generation, .. }
            | Self::ListMcpServers { generation, .. }
            | Self::ReloadMcpServers { generation, .. }
            | Self::UpdateMcpServer { generation, .. }
            | Self::ProviderAuth { generation, .. }
            | Self::StartCopilotDeviceFlow { generation, .. }
            | Self::PollCopilotDeviceFlow { generation, .. }
            | Self::DisconnectCopilot { generation, .. }
            | Self::Threads { generation, .. }
            | Self::ThreadSnapshot { generation, .. }
            | Self::CreateThread { generation, .. }
            | Self::OpenTurn { generation, .. }
            | Self::OpenSteer { generation, .. }
            | Self::InterruptTurn { generation, .. }
            | Self::ResolveToolApproval { generation, .. }
            | Self::RevertThread { generation, .. }
            | Self::ForkThread { generation, .. }
            | Self::UpdateThread { generation, .. }
            | Self::UpdateThreadMemoryMode { generation, .. }
            | Self::DeleteThread { generation, .. }
            | Self::MemorySnapshot { generation, .. }
            | Self::UpdateUserProfile { generation, .. }
            | Self::CreateTemporalFact { generation, .. }
            | Self::UpdateTemporalFact { generation, .. }
            | Self::DeleteTemporalFact { generation, .. }
            | Self::DeleteEpisode { generation, .. }
            | Self::SubmitMemoryFeedback { generation, .. }
            | Self::UploadAttachment { generation, .. }
            | Self::DeleteAttachment { generation, .. }
            | Self::DownloadAttachment { generation, .. }
            | Self::WriteExport { generation, .. } => *generation,
        }
    }

    pub fn request_id(&self) -> RequestId {
        match self {
            Self::Health { request_id, .. }
            | Self::Catalog { request_id, .. }
            | Self::Quota { request_id, .. }
            | Self::Projects { request_id, .. }
            | Self::CreateProject { request_id, .. }
            | Self::UpdateProject { request_id, .. }
            | Self::DeleteProject { request_id, .. }
            | Self::ListMcpServers { request_id, .. }
            | Self::ReloadMcpServers { request_id, .. }
            | Self::UpdateMcpServer { request_id, .. }
            | Self::ProviderAuth { request_id, .. }
            | Self::StartCopilotDeviceFlow { request_id, .. }
            | Self::PollCopilotDeviceFlow { request_id, .. }
            | Self::DisconnectCopilot { request_id, .. }
            | Self::Threads { request_id, .. }
            | Self::ThreadSnapshot { request_id, .. }
            | Self::CreateThread { request_id, .. }
            | Self::OpenTurn { request_id, .. }
            | Self::OpenSteer { request_id, .. }
            | Self::InterruptTurn { request_id, .. }
            | Self::ResolveToolApproval { request_id, .. }
            | Self::RevertThread { request_id, .. }
            | Self::ForkThread { request_id, .. }
            | Self::UpdateThread { request_id, .. }
            | Self::UpdateThreadMemoryMode { request_id, .. }
            | Self::DeleteThread { request_id, .. }
            | Self::MemorySnapshot { request_id, .. }
            | Self::UpdateUserProfile { request_id, .. }
            | Self::CreateTemporalFact { request_id, .. }
            | Self::UpdateTemporalFact { request_id, .. }
            | Self::DeleteTemporalFact { request_id, .. }
            | Self::DeleteEpisode { request_id, .. }
            | Self::SubmitMemoryFeedback { request_id, .. }
            | Self::UploadAttachment { request_id, .. }
            | Self::DeleteAttachment { request_id, .. }
            | Self::DownloadAttachment { request_id, .. }
            | Self::WriteExport { request_id, .. } => *request_id,
        }
    }

    fn execute(&self, transport: &dyn Transport, writer: &dyn ExportFileWriter) -> BackendMsg {
        let (generation, request_id) = (self.generation(), self.request_id());
        let result = match self {
            Self::Health { .. } => transport
                .health()
                .map(BackendReply::Health)
                .map_err(BackendError::from),
            Self::Catalog { .. } => transport
                .catalog()
                .map(BackendReply::Catalog)
                .map_err(BackendError::from),
            Self::Quota { .. } => transport
                .catalog_with_quota()
                .map(BackendReply::Quota)
                .map_err(BackendError::from),
            Self::Projects { .. } => transport
                .list_projects()
                .map(BackendReply::Projects)
                .map_err(BackendError::from),
            Self::CreateProject { request, .. } => transport
                .create_project(request)
                .map(BackendReply::ProjectCreated)
                .map_err(BackendError::from),
            Self::UpdateProject {
                project_id,
                request,
                ..
            } => transport
                .update_project(project_id, request)
                .map(BackendReply::ProjectUpdated)
                .map_err(BackendError::from),
            Self::DeleteProject { project_id, .. } => transport
                .delete_project(project_id)
                .map(|()| BackendReply::ProjectDeleted {
                    project_id: project_id.clone(),
                })
                .map_err(BackendError::from),
            Self::ListMcpServers { .. } => transport
                .list_mcp_servers()
                .map(BackendReply::McpServers)
                .map_err(BackendError::from),
            Self::ReloadMcpServers { .. } => transport
                .reload_mcp_servers()
                .map(BackendReply::McpServers)
                .map_err(BackendError::from),
            Self::UpdateMcpServer { name, request, .. } => transport
                .update_mcp_server(name, request)
                .map(BackendReply::McpServers)
                .map_err(BackendError::from),
            Self::ProviderAuth { .. } => transport
                .provider_auth()
                .map(BackendReply::ProviderAuth)
                .map_err(BackendError::from),
            Self::StartCopilotDeviceFlow { .. } => transport
                .start_copilot_device_flow()
                .map(CopilotDeviceFlowStartReply::from)
                .map(BackendReply::CopilotDeviceFlowStarted)
                .map_err(BackendError::from),
            Self::PollCopilotDeviceFlow { device_code, .. } => transport
                .poll_copilot_device_flow(device_code.expose())
                .map(BackendReply::CopilotDeviceFlowPolled)
                .map_err(BackendError::from),
            Self::DisconnectCopilot { .. } => transport
                .disconnect_copilot()
                .map(|()| BackendReply::CopilotDisconnected)
                .map_err(BackendError::from),
            Self::Threads { .. } => transport
                .list_threads()
                .map(BackendReply::Threads)
                .map_err(BackendError::from),
            Self::ThreadSnapshot { thread_id, .. } => transport
                .get_thread_snapshot(thread_id)
                .map(BackendReply::ThreadSnapshot)
                .map_err(BackendError::from),
            Self::CreateThread { request, .. } => transport
                .create_thread(request)
                .map(BackendReply::ThreadCreated)
                .map_err(BackendError::from),
            Self::InterruptTurn {
                thread_id, request, ..
            } => transport
                .interrupt_turn(thread_id, request)
                .map(|interrupted| BackendReply::TurnInterrupted {
                    thread_id: thread_id.clone(),
                    interrupted,
                })
                .map_err(BackendError::from),
            Self::ResolveToolApproval {
                thread_id,
                approval_id,
                request,
                ..
            } => transport
                .resolve_tool_approval(thread_id, approval_id, request)
                .map(|resolved| BackendReply::ToolApprovalResolved {
                    thread_id: thread_id.clone(),
                    approval_id: approval_id.clone(),
                    resolved,
                })
                .map_err(BackendError::from),
            Self::RevertThread {
                thread_id, request, ..
            } => transport
                .revert_thread(thread_id, request)
                .map(BackendReply::ThreadReverted)
                .map_err(BackendError::from),
            Self::ForkThread {
                thread_id, request, ..
            } => transport
                .fork_thread(thread_id, request)
                .map(BackendReply::ThreadForked)
                .map_err(BackendError::from),
            Self::UpdateThread {
                thread_id, request, ..
            } => match validated_update_title(request) {
                Ok(request) => transport
                    .update_thread(thread_id, &request)
                    .map(BackendReply::ThreadUpdated)
                    .map_err(BackendError::from),
                Err(error) => Err(error),
            },
            Self::UpdateThreadMemoryMode {
                thread_id, request, ..
            } => transport
                .update_thread_memory_mode(thread_id, request)
                .map(BackendReply::ThreadMemoryModeUpdated)
                .map_err(BackendError::from),
            Self::DeleteThread { thread_id, .. } => transport
                .delete_thread(thread_id)
                .map(|()| BackendReply::ThreadDeleted {
                    thread_id: thread_id.clone(),
                })
                .map_err(BackendError::from),
            Self::MemorySnapshot {
                project_id,
                wait_for_extraction,
                ..
            } => transport
                .get_memory_snapshot(project_id.as_deref(), *wait_for_extraction)
                .map(BackendReply::MemorySnapshot)
                .map_err(BackendError::from),
            Self::UpdateUserProfile { request, .. } => transport
                .update_user_profile(request)
                .map(BackendReply::UserProfileUpdated)
                .map_err(BackendError::from),
            Self::CreateTemporalFact { request, .. } => transport
                .create_temporal_fact(request)
                .map(BackendReply::TemporalFactCreated)
                .map_err(BackendError::from),
            Self::UpdateTemporalFact {
                fact_id, request, ..
            } => transport
                .update_temporal_fact(fact_id, request)
                .map(BackendReply::TemporalFactUpdated)
                .map_err(BackendError::from),
            Self::DeleteTemporalFact { fact_id, .. } => transport
                .delete_temporal_fact(fact_id)
                .map(|()| BackendReply::TemporalFactDeleted {
                    fact_id: fact_id.clone(),
                })
                .map_err(BackendError::from),
            Self::DeleteEpisode { episode_id, .. } => transport
                .delete_episode(episode_id)
                .map(|()| BackendReply::EpisodeDeleted {
                    episode_id: episode_id.clone(),
                })
                .map_err(BackendError::from),
            Self::SubmitMemoryFeedback { request, .. } => transport
                .submit_memory_feedback(request)
                .map(BackendReply::MemoryFeedbackSubmitted)
                .map_err(BackendError::from),
            Self::UploadAttachment {
                local_id,
                thread_id,
                path,
                ..
            } => match crate::uploads::read_attachment_upload(path) {
                Ok(upload) => transport
                    .upload_attachment(&upload, thread_id.as_deref())
                    .map(|record| BackendReply::AttachmentUploaded {
                        local_id: local_id.clone(),
                        record,
                    })
                    .map_err(BackendError::from),
                Err(message) => Err(BackendError::with_kind(
                    message,
                    BackendFailureKind::Runtime,
                    None,
                )),
            },
            Self::DeleteAttachment { attachment_id, .. } => transport
                .delete_attachment(attachment_id)
                .map(|()| BackendReply::AttachmentDeleted {
                    attachment_id: attachment_id.clone(),
                })
                .map_err(BackendError::from),
            Self::DownloadAttachment { attachment_id, .. } => transport
                .download_attachment(attachment_id)
                .map(|download| BackendReply::AttachmentDownloaded {
                    attachment_id: attachment_id.clone(),
                    download,
                })
                .map_err(BackendError::from),
            Self::WriteExport {
                path,
                bytes,
                overwrite,
                ..
            } => match writer.write_export(path, bytes, *overwrite) {
                Ok(bytes_written) => Ok(BackendReply::ExportWritten {
                    path: path.clone(),
                    bytes_written,
                }),
                Err(ExportWriteError::AlreadyExists) => {
                    Ok(BackendReply::ExportConflict { path: path.clone() })
                }
                Err(ExportWriteError::InvalidPath(message)) => Err(BackendError::with_kind(
                    message,
                    BackendFailureKind::InvalidRequest,
                    None,
                )),
                Err(ExportWriteError::Io(message)) => Err(BackendError::with_kind(
                    format!("Could not write file: {message}"),
                    BackendFailureKind::Runtime,
                    None,
                )),
            },
            Self::OpenTurn { .. } | Self::OpenSteer { .. } => {
                unreachable!("streaming opens are dispatched by worker_loop")
            }
        };
        BackendMsg {
            generation,
            request_id,
            payload: BackendPayload::Reply(result),
        }
    }
}

/// Ordered stream packet metadata with its decoded event.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamPacket {
    pub thread_id: String,
    pub seq: StreamSeq,
    pub event: TurnEvent,
}

/// Payload carried by every backend message.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendPayload {
    Reply(Result<BackendReply, BackendError>),
    StreamPacket(StreamPacket),
    StreamClosed {
        thread_id: String,
        error: Option<BackendError>,
    },
}

/// Reply from a worker or stream reader to the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub struct BackendMsg {
    pub generation: ConnectionGen,
    pub request_id: RequestId,
    pub payload: BackendPayload,
}

/// Work that becomes eligible at an absolute clock time.
#[derive(Clone, Debug, PartialEq)]
pub enum ScheduledWork {
    Apply(Box<BackendMsg>),
    Submit(Command),
}

impl ScheduledWork {
    pub fn apply(message: BackendMsg) -> Self {
        Self::Apply(Box::new(message))
    }

    pub fn submit(command: Command) -> Self {
        Self::Submit(command)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct ScheduledEntry {
    id: u64,
    due_at: f64,
    work: ScheduledWork,
}

/// Shared waker cell written by `AppSpec::setup` and read by workers.
#[derive(Clone, Default)]
pub struct WakerHandle {
    inner: Arc<Mutex<Option<Waker>>>,
}

impl fmt::Debug for WakerHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WakerHandle")
            .field("is_set", &self.is_set())
            .finish()
    }
}

impl WakerHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, wake: Waker) {
        *self.inner.lock().unwrap_or_else(|err| err.into_inner()) = Some(wake);
    }

    pub fn is_set(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_some()
    }

    /// Copies the stored wake callback from another handle, used when a managed server client is
    /// created after `AppSpec::setup` already installed Rune's waker.
    pub(crate) fn copy_from(&self, other: &Self) {
        if Arc::ptr_eq(&self.inner, &other.inner) {
            return;
        }
        let wake = other
            .inner
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        *self.inner.lock().unwrap_or_else(|err| err.into_inner()) = wake;
    }

    pub fn wake(&self) {
        let wake = self
            .inner
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone();
        if let Some(wake) = wake {
            wake();
        }
    }
}

/// Handle to the bounded worker command channel and its bounded execution threads.
pub struct WorkerHandle {
    commands: Option<SyncSender<Command>>,
    joins: Vec<JoinHandle<()>>,
}

impl fmt::Debug for WorkerHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkerHandle")
            .field("connected", &self.commands.is_some())
            .field("threads", &self.joins.len())
            .finish()
    }
}

impl WorkerHandle {
    pub fn spawn(
        transport: Arc<dyn Transport>,
        inbox: SyncSender<BackendMsg>,
        waker: WakerHandle,
    ) -> Self {
        Self::spawn_with_registry(
            transport,
            inbox,
            waker,
            StreamRegistry::default(),
            None,
            Arc::new(SystemExportFileWriter),
        )
    }

    pub(crate) fn spawn_with_registry(
        transport: Arc<dyn Transport>,
        inbox: SyncSender<BackendMsg>,
        waker: WakerHandle,
        streams: StreamRegistry,
        generation: Option<Arc<AtomicU64>>,
        export_writer: Arc<dyn ExportFileWriter>,
    ) -> Self {
        let (command_tx, command_rx) = mpsc::sync_channel(COMMAND_QUEUE_CAPACITY);
        let shared_rx = Arc::new(Mutex::new(command_rx));
        let mut joins = Vec::with_capacity(WORKER_CONCURRENCY);
        for index in 0..WORKER_CONCURRENCY {
            let transport = Arc::clone(&transport);
            let receiver = Arc::clone(&shared_rx);
            let inbox = inbox.clone();
            let waker = waker.clone();
            let streams = streams.clone();
            let generation = generation.as_ref().map(Arc::clone);
            let export_writer = Arc::clone(&export_writer);
            match thread::Builder::new()
                .name(format!("anvil-worker-{index}"))
                .spawn(move || {
                    worker_loop(
                        transport,
                        receiver,
                        inbox,
                        waker,
                        streams,
                        generation,
                        export_writer,
                    )
                }) {
                Ok(join) => joins.push(join),
                Err(error) => {
                    if index == 0 {
                        panic!("spawn anvil worker thread: {error}");
                    }
                }
            }
        }
        Self {
            commands: Some(command_tx),
            joins,
        }
    }

    pub fn try_send(&self, command: Command) -> Result<(), RuntimeError> {
        let Some(commands) = self.commands.as_ref() else {
            return Err(RuntimeError::CommandChannelClosed);
        };
        match commands.try_send(command) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(_)) => Err(RuntimeError::CommandQueueFull),
            Err(TrySendError::Disconnected(_)) => Err(RuntimeError::CommandChannelClosed),
        }
    }

    /// Closes the UI-to-worker command channel without waiting for the worker threads.
    pub fn disconnect(&mut self) {
        self.commands.take();
    }

    /// Closes the command channel and waits for every worker thread to exit.
    pub fn join(mut self) -> thread::Result<()> {
        self.commands.take();
        for join in self.joins.drain(..) {
            join.join()?;
        }
        Ok(())
    }
}

fn worker_loop(
    transport: Arc<dyn Transport>,
    commands: Arc<Mutex<Receiver<Command>>>,
    inbox: SyncSender<BackendMsg>,
    waker: WakerHandle,
    streams: StreamRegistry,
    generation: Option<Arc<AtomicU64>>,
    export_writer: Arc<dyn ExportFileWriter>,
) {
    loop {
        let command = {
            let receiver = commands.lock().unwrap_or_else(|error| error.into_inner());
            match receiver.recv() {
                Ok(command) => command,
                Err(_) => return,
            }
        };
        let request_id = command.request_id();
        let command_generation = command.generation();
        let is_write = matches!(
            command,
            Command::CreateThread { .. }
                | Command::CreateProject { .. }
                | Command::UpdateProject { .. }
                | Command::DeleteProject { .. }
                | Command::UpdateMcpServer { .. }
                | Command::DisconnectCopilot { .. }
                | Command::OpenTurn { .. }
                | Command::OpenSteer { .. }
                | Command::RevertThread { .. }
                | Command::ForkThread { .. }
                | Command::UpdateThread { .. }
                | Command::UpdateThreadMemoryMode { .. }
                | Command::DeleteThread { .. }
                | Command::UpdateUserProfile { .. }
                | Command::CreateTemporalFact { .. }
                | Command::UpdateTemporalFact { .. }
                | Command::DeleteTemporalFact { .. }
                | Command::DeleteEpisode { .. }
                | Command::SubmitMemoryFeedback { .. }
                | Command::UploadAttachment { .. }
                | Command::DeleteAttachment { .. }
                | Command::WriteExport { .. }
        );
        let retired = || {
            generation
                .as_ref()
                .is_some_and(|current| current.load(Ordering::SeqCst) != command_generation)
        };
        // Serialize entry with reconnect's inspection of the executing set. An old
        // command is either already visible there or will observe the new generation.
        let obsolete = if is_write {
            let mut executing = streams.executing.lock().unwrap_or_else(|e| e.into_inner());
            let obsolete = retired();
            if !obsolete {
                executing.insert(request_id);
            }
            obsolete
        } else {
            retired()
        };
        if obsolete {
            // Reconnect retired this generation while the command waited in the queue; never
            // execute a queued write against the old transport or retain its stream control.
            if matches!(
                &command,
                Command::OpenTurn { .. } | Command::OpenSteer { .. }
            ) {
                streams.remove(command.request_id());
            }
            continue;
        }
        let keep_running = match command {
            Command::OpenTurn {
                generation,
                request_id,
                thread_id,
                start_seq,
                request,
            } => execute_open_turn(
                transport.as_ref(),
                &inbox,
                &waker,
                &streams,
                generation,
                request_id,
                thread_id,
                start_seq,
                request,
            ),
            Command::OpenSteer {
                generation,
                request_id,
                thread_id,
                start_seq,
                request,
            } => execute_open_steer(
                transport.as_ref(),
                &inbox,
                &waker,
                &streams,
                generation,
                request_id,
                thread_id,
                start_seq,
                request,
            ),
            other => {
                let message = other.execute(transport.as_ref(), export_writer.as_ref());
                send_backend_message(&inbox, &waker, None, message)
            }
        };
        if is_write {
            streams
                .executing
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            if retired() {
                waker.wake();
            }
        }
        if !keep_running {
            return;
        }
    }
}

fn send_backend_message(
    inbox: &SyncSender<BackendMsg>,
    waker: &WakerHandle,
    control: Option<&StreamControl>,
    message: BackendMsg,
) -> bool {
    let Some(control) = control else {
        return send_blocking_message(inbox, waker, message);
    };
    let mut message = message;
    loop {
        if control.is_cancelled() {
            return false;
        }
        match inbox.try_send(message) {
            Ok(()) => {
                waker.wake();
                return true;
            }
            Err(TrySendError::Full(returned)) => {
                message = returned;
                thread::sleep(Duration::from_millis(1));
            }
            Err(TrySendError::Disconnected(_)) => return false,
        }
    }
}

fn send_blocking_message(
    inbox: &SyncSender<BackendMsg>,
    waker: &WakerHandle,
    message: BackendMsg,
) -> bool {
    if inbox.send(message).is_ok() {
        waker.wake();
        true
    } else {
        false
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_open_turn(
    transport: &dyn Transport,
    inbox: &SyncSender<BackendMsg>,
    waker: &WakerHandle,
    registry: &StreamRegistry,
    generation: ConnectionGen,
    request_id: RequestId,
    thread_id: String,
    start_seq: StreamSeq,
    request: StartTurnRequest,
) -> bool {
    let control = registry.register(request_id);
    if control.is_cancelled() {
        registry.remove(request_id);
        return true;
    }
    match transport.open_turn(&thread_id, &request) {
        Ok(stream) => {
            if control.is_cancelled() {
                registry.remove(request_id);
                return true;
            }
            // Acceptance is enqueued before the dedicated reader starts so packets are always
            // applied after the matching open was accepted, even if the stream is already buffered.
            let accepted = BackendMsg {
                generation,
                request_id,
                payload: BackendPayload::Reply(Ok(BackendReply::TurnAccepted {
                    thread_id: thread_id.clone(),
                })),
            };
            if send_backend_message(inbox, waker, Some(&control), accepted) {
                spawn_stream_reader(
                    inbox, waker, registry, control, generation, request_id, thread_id, start_seq,
                    stream,
                );
                true
            } else {
                registry.remove(request_id);
                false
            }
        }
        Err(error) => {
            registry.remove(request_id);
            let message = BackendMsg {
                generation,
                request_id,
                payload: BackendPayload::Reply(Err(BackendError::from(error))),
            };
            send_blocking_message(inbox, waker, message)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_open_steer(
    transport: &dyn Transport,
    inbox: &SyncSender<BackendMsg>,
    waker: &WakerHandle,
    registry: &StreamRegistry,
    generation: ConnectionGen,
    request_id: RequestId,
    thread_id: String,
    start_seq: StreamSeq,
    request: SteerTurnRequest,
) -> bool {
    let control = registry.register(request_id);
    if control.is_cancelled() {
        registry.remove(request_id);
        return true;
    }
    match transport.open_steer(&thread_id, &request) {
        Ok(stream) => {
            if control.is_cancelled() {
                registry.remove(request_id);
                return true;
            }
            // Acceptance is enqueued before any steer packet so the new sequence is installed
            // first and the prior reader can be retired without racing the new stream.
            let accepted = BackendMsg {
                generation,
                request_id,
                payload: BackendPayload::Reply(Ok(BackendReply::TurnSteered {
                    thread_id: thread_id.clone(),
                })),
            };
            if send_backend_message(inbox, waker, Some(&control), accepted) {
                spawn_stream_reader(
                    inbox, waker, registry, control, generation, request_id, thread_id, start_seq,
                    stream,
                );
                true
            } else {
                registry.remove(request_id);
                false
            }
        }
        Err(error) => {
            registry.remove(request_id);
            let message = BackendMsg {
                generation,
                request_id,
                payload: BackendPayload::Reply(Err(BackendError::from(error))),
            };
            send_blocking_message(inbox, waker, message)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_stream_reader(
    inbox: &SyncSender<BackendMsg>,
    waker: &WakerHandle,
    registry: &StreamRegistry,
    control: Arc<StreamControl>,
    generation: ConnectionGen,
    request_id: RequestId,
    thread_id: String,
    start_seq: StreamSeq,
    stream: TurnStream,
) {
    if control.is_cancelled() {
        registry.remove(request_id);
        return;
    }
    let reader_inbox = inbox.clone();
    let reader_waker = waker.clone();
    let reader_registry = registry.clone();
    let reader_control = Arc::clone(&control);
    let reader_thread = thread_id.clone();
    let spawn = thread::Builder::new()
        .name("anvil-turn-reader".to_owned())
        .spawn(move || {
            let reader_control_for_events = Arc::clone(&reader_control);
            let reader_control_for_close = Arc::clone(&reader_control);
            let mut cancellable = CancellableStream::new(stream, reader_control_for_events);
            let mut seq = start_seq.saturating_sub(1);
            let emit_thread = reader_thread.clone();
            let result = anvil_client::read_events(&mut cancellable, |event| {
                if reader_control_for_close.is_cancelled() {
                    return;
                }
                seq = seq.saturating_add(1);
                let message = BackendMsg {
                    generation,
                    request_id,
                    payload: BackendPayload::StreamPacket(StreamPacket {
                        thread_id: emit_thread.clone(),
                        seq,
                        event,
                    }),
                };
                if !send_backend_message(
                    &reader_inbox,
                    &reader_waker,
                    Some(&reader_control_for_close),
                    message,
                ) {
                    // Receiver dropped or traffic was cancelled: stop consuming the stream.
                    reader_control_for_close.cancel();
                }
            });
            if !reader_control.is_cancelled() {
                let closed = BackendMsg {
                    generation,
                    request_id,
                    payload: BackendPayload::StreamClosed {
                        thread_id: reader_thread,
                        error: result
                            .err()
                            .map(|error| BackendError::new(error.to_string())),
                    },
                };
                let _ = send_backend_message(
                    &reader_inbox,
                    &reader_waker,
                    Some(&reader_control),
                    closed,
                );
            }
            reader_registry.remove(request_id);
        });
    if let Err(error) = spawn {
        registry.remove(request_id);
        let closed = BackendMsg {
            generation,
            request_id,
            payload: BackendPayload::StreamClosed {
                thread_id,
                error: Some(BackendError::new(format!(
                    "failed to start turn reader: {error}"
                ))),
            },
        };
        let _ = send_blocking_message(inbox, waker, closed);
    }
}

pub(crate) enum InboxPoll {
    Message(Box<BackendMsg>),
    Empty,
    Disconnected,
}

/// UI-side worker runtime: channels, waker, generation, pending requests and the scheduler.
pub struct RuntimeState {
    clock: Arc<dyn Clock>,
    transport: Option<Arc<dyn Transport>>,
    transport_injected: bool,
    generation: ConnectionGen,
    server_url: Option<String>,
    inbox_tx: Option<SyncSender<BackendMsg>>,
    inbox_rx: Option<Receiver<BackendMsg>>,
    waker: WakerHandle,
    worker: Option<WorkerHandle>,
    worker_generation: Arc<AtomicU64>,
    streams: StreamRegistry,
    next_request_id: RequestId,
    active_requests: HashSet<RequestId>,
    stream_sequences: HashMap<String, StreamSeq>,
    scheduled: Vec<ScheduledEntry>,
    next_schedule_id: u64,
    applied_messages: u64,
    network_suspended: bool,
    opener: Arc<dyn ExternalOpener>,
    export_writer: Arc<dyn ExportFileWriter>,
}

impl fmt::Debug for RuntimeState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RuntimeState")
            .field("generation", &self.generation)
            .field("server_url", &self.server_url)
            .field("worker_running", &self.worker.is_some())
            .field("pending_requests", &self.active_requests.len())
            .field("scheduled", &self.scheduled.len())
            .finish_non_exhaustive()
    }
}

impl Default for RuntimeState {
    fn default() -> Self {
        let (inbox_tx, inbox_rx) = mpsc::sync_channel(MAX_INBOX_MESSAGES);
        Self {
            clock: Arc::new(SystemClock::new()),
            transport: None,
            transport_injected: false,
            generation: 0,
            server_url: None,
            inbox_tx: Some(inbox_tx),
            inbox_rx: Some(inbox_rx),
            waker: WakerHandle::new(),
            worker: None,
            worker_generation: Arc::new(AtomicU64::new(0)),
            streams: StreamRegistry::default(),
            next_request_id: 0,
            active_requests: HashSet::new(),
            stream_sequences: HashMap::new(),
            scheduled: Vec::new(),
            next_schedule_id: 0,
            applied_messages: 0,
            network_suspended: false,
            opener: Arc::new(SystemOpener),
            export_writer: Arc::new(SystemExportFileWriter),
        }
    }
}

impl Clone for RuntimeState {
    fn clone(&self) -> Self {
        let (inbox_tx, inbox_rx) = mpsc::sync_channel(MAX_INBOX_MESSAGES);
        Self {
            clock: Arc::clone(&self.clock),
            transport: self.transport.clone(),
            transport_injected: self.transport_injected,
            generation: self.generation,
            server_url: self.server_url.clone(),
            inbox_tx: Some(inbox_tx),
            inbox_rx: Some(inbox_rx),
            waker: self.waker.clone(),
            worker: None,
            worker_generation: Arc::new(AtomicU64::new(self.generation)),
            streams: self.streams.clone(),
            next_request_id: self.next_request_id,
            active_requests: self.active_requests.clone(),
            stream_sequences: self.stream_sequences.clone(),
            scheduled: self.scheduled.clone(),
            next_schedule_id: self.next_schedule_id,
            applied_messages: self.applied_messages,
            network_suspended: self.network_suspended,
            opener: Arc::clone(&self.opener),
            export_writer: Arc::clone(&self.export_writer),
        }
    }
}

impl PartialEq for RuntimeState {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation
            && self.server_url == other.server_url
            && self.next_request_id == other.next_request_id
            && self.active_requests == other.active_requests
            && self.stream_sequences == other.stream_sequences
            && self.scheduled == other.scheduled
            && self.next_schedule_id == other.next_schedule_id
            && self.applied_messages == other.applied_messages
            && self.network_suspended == other.network_suspended
    }
}

impl RuntimeState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_clock(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    pub fn with_transport(transport: Arc<dyn Transport>) -> Self {
        Self {
            transport: Some(transport),
            transport_injected: true,
            ..Self::default()
        }
    }

    pub fn with_transport_and_clock(transport: Arc<dyn Transport>, clock: Arc<dyn Clock>) -> Self {
        Self {
            transport: Some(transport),
            transport_injected: true,
            clock,
            ..Self::default()
        }
    }

    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = clock;
    }

    pub fn with_opener(mut self, opener: Arc<dyn ExternalOpener>) -> Self {
        self.opener = opener;
        self
    }

    pub fn set_opener(&mut self, opener: Arc<dyn ExternalOpener>) {
        self.opener = opener;
    }

    pub fn with_export_writer(mut self, writer: Arc<dyn ExportFileWriter>) -> Self {
        self.export_writer = writer;
        self
    }

    pub fn set_export_writer(&mut self, writer: Arc<dyn ExportFileWriter>) {
        self.export_writer = writer;
    }

    pub fn open_external_url(&self, url: &str) -> Result<(), String> {
        self.opener.open_url(url)
    }

    pub fn set_transport(&mut self, transport: Arc<dyn Transport>) {
        self.transport = Some(transport);
        self.transport_injected = true;
    }

    pub(crate) fn write_executing(&self, request_id: RequestId) -> bool {
        self.streams
            .executing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(&request_id)
    }

    pub(crate) fn cancel_stream(&self, request_id: RequestId) {
        self.streams.cancel(request_id);
    }

    pub fn now(&self) -> f64 {
        self.clock.now()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    pub fn generation(&self) -> ConnectionGen {
        self.generation
    }

    pub fn server_url(&self) -> Option<&str> {
        self.server_url.as_deref()
    }

    pub fn applied_messages(&self) -> u64 {
        self.applied_messages
    }

    pub fn active_request_count(&self) -> usize {
        self.active_requests.len()
    }

    /// Number of live stream cancellation registrations currently owned by the runtime.
    pub fn stream_registration_count(&self) -> usize {
        self.streams.len()
    }

    pub fn is_worker_running(&self) -> bool {
        self.worker.is_some()
    }

    pub fn has_transport(&self) -> bool {
        self.transport.is_some()
    }

    /// True while network dispatch is suspended between managed-server generations.
    pub fn is_network_suspended(&self) -> bool {
        self.network_suspended
    }

    pub(crate) fn waker_handle(&self) -> WakerHandle {
        self.waker.clone()
    }

    pub fn is_request_active(&self, request_id: RequestId) -> bool {
        self.active_requests.contains(&request_id)
    }

    pub fn stream_sequence(&self, thread_id: &str) -> Option<StreamSeq> {
        self.stream_sequences.get(thread_id).copied()
    }

    /// Validates a new endpoint, increments the connection generation and retires pending requests.
    /// Stream sequence watermarks are retained across reconnects. Invalid endpoints leave the
    /// generation and configuration unchanged. Injected transports are preserved for tests;
    /// production HTTP transports are rebuilt and the worker restarted when the endpoint changes.
    pub fn connect(&mut self, url: &str) -> Result<ConnectionGen, RuntimeError> {
        let client =
            Client::new(url).map_err(|error| RuntimeError::InvalidEndpoint(error.to_string()))?;
        let origin = client.origin().to_owned();
        let replace_transport = !self.transport_injected;
        self.generation = self.generation.checked_add(1).unwrap_or(ConnectionGen::MAX);
        self.worker_generation
            .store(self.generation, Ordering::SeqCst);
        self.server_url = Some(origin);
        self.network_suspended = false;
        if replace_transport {
            self.transport = Some(Arc::new(HttpTransport::new(client)));
        }
        self.active_requests.clear();
        self.streams.cancel_all();
        if replace_transport && self.worker.is_some() {
            self.restart_worker();
        } else if self.worker.is_none()
            && self.waker.is_set()
            && self.transport.is_some()
            && self.inbox_tx.is_some()
        {
            // Managed startup (or reconnect after a suspended generation) connects after setup
            // installed the waker; spawn the worker on that connection too so ready events can
            // dispatch startup requests.
            self.spawn_worker();
        }
        Ok(self.generation)
    }

    /// Suspends all network dispatch at the worker boundary while retaining `server_url` as the
    /// scope identity for the next reconnect. This retires the current generation and streams,
    /// drops the old worker handle without joining it, and prevents queued commands or stale
    /// replies from reaching a server or mutating state until `connect` installs a new generation.
    pub fn suspend_network(&mut self) {
        if self.network_suspended {
            return;
        }
        self.network_suspended = true;
        if self.server_url.is_some() || self.worker.is_some() || !self.active_requests.is_empty() {
            self.generation = self.generation.checked_add(1).unwrap_or(ConnectionGen::MAX);
            self.worker_generation
                .store(self.generation, Ordering::SeqCst);
        }
        self.active_requests.clear();
        self.streams.cancel_all();
        self.scheduled.clear();
        if let Some(mut worker) = self.worker.take() {
            worker.disconnect();
        }
    }

    fn spawn_worker(&mut self) {
        let Some(transport) = self.transport.clone() else {
            return;
        };
        let Some(inbox) = self.inbox_tx.clone() else {
            return;
        };
        self.worker = Some(WorkerHandle::spawn_with_registry(
            transport,
            inbox,
            self.waker.clone(),
            self.streams.clone(),
            Some(Arc::clone(&self.worker_generation)),
            Arc::clone(&self.export_writer),
        ));
    }

    fn restart_worker(&mut self) {
        if let Some(mut previous) = self.worker.take() {
            previous.disconnect();
        }
        self.spawn_worker();
    }

    /// Stores the Rune waker and starts the worker only when a transport is configured.
    pub fn setup(&mut self, wake: Waker) {
        self.waker.set(wake);
        if self.worker.is_some() {
            return;
        }
        self.spawn_worker();
    }

    /// Injects a backend message into the UI inbox, used by reply-queue tests.
    pub fn inject_backend(&self, message: BackendMsg) -> bool {
        self.inbox_tx
            .as_ref()
            .is_some_and(|sender| sender.try_send(message).is_ok())
    }

    /// Drops the runtime's sender handle to simulate a closed inbox channel.
    pub fn close_inbox_sender(&mut self) {
        self.inbox_tx.take();
        self.streams.cancel_all();
    }

    /// Allocates an active request ID without sending work, used for state-level tests.
    pub fn reserve_request(&mut self) -> Result<RequestId, RuntimeError> {
        let next = self
            .next_request_id
            .checked_add(1)
            .ok_or(RuntimeError::RequestIdExhausted)?;
        self.next_request_id = next;
        self.active_requests.insert(next);
        Ok(next)
    }

    pub fn request_health(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::Health {
            generation,
            request_id,
        })
    }

    pub fn request_catalog(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::Catalog {
            generation,
            request_id,
        })
    }

    pub fn request_quota(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::Quota {
            generation,
            request_id,
        })
    }

    pub fn request_projects(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::Projects {
            generation,
            request_id,
        })
    }

    pub fn request_create_project(
        &mut self,
        request: CreateProjectRequest,
    ) -> Result<RequestId, RuntimeError> {
        self.request_with(move |generation, request_id| Command::CreateProject {
            generation,
            request_id,
            request,
        })
    }

    pub fn request_update_project(
        &mut self,
        project_id: &str,
        request: UpdateProjectRequest,
    ) -> Result<RequestId, RuntimeError> {
        let project_id = project_id.to_owned();
        self.request_with(move |generation, request_id| Command::UpdateProject {
            generation,
            request_id,
            project_id,
            request,
        })
    }

    pub fn request_delete_project(&mut self, project_id: &str) -> Result<RequestId, RuntimeError> {
        let project_id = project_id.to_owned();
        self.request_with(move |generation, request_id| Command::DeleteProject {
            generation,
            request_id,
            project_id,
        })
    }

    pub fn request_list_mcp_servers(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::ListMcpServers {
            generation,
            request_id,
        })
    }

    pub fn request_reload_mcp_servers(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::ReloadMcpServers {
            generation,
            request_id,
        })
    }

    pub fn request_update_mcp_server(
        &mut self,
        name: &str,
        request: UpdateMcpServerRequest,
    ) -> Result<RequestId, RuntimeError> {
        let name = name.to_owned();
        self.request_with(move |generation, request_id| Command::UpdateMcpServer {
            generation,
            request_id,
            name,
            request,
        })
    }

    pub fn request_provider_auth(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::ProviderAuth {
            generation,
            request_id,
        })
    }

    pub fn request_start_copilot_device_flow(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::StartCopilotDeviceFlow {
            generation,
            request_id,
        })
    }

    pub fn request_poll_copilot_device_flow(
        &mut self,
        device_code: &str,
    ) -> Result<RequestId, RuntimeError> {
        let device_code = CopilotDeviceCode::new(device_code);
        self.request_with(
            move |generation, request_id| Command::PollCopilotDeviceFlow {
                generation,
                request_id,
                device_code,
            },
        )
    }

    pub fn request_disconnect_copilot(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::DisconnectCopilot {
            generation,
            request_id,
        })
    }

    pub fn request_threads(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::Threads {
            generation,
            request_id,
        })
    }

    pub fn request_thread_snapshot(&mut self, thread_id: &str) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(|generation, request_id| Command::ThreadSnapshot {
            generation,
            request_id,
            thread_id,
        })
    }

    pub fn request_create_thread(
        &mut self,
        request: CreateThreadRequest,
    ) -> Result<RequestId, RuntimeError> {
        self.request_with(move |generation, request_id| Command::CreateThread {
            generation,
            request_id,
            request,
        })
    }

    pub fn request_open_turn(
        &mut self,
        thread_id: &str,
        start_seq: StreamSeq,
        request: StartTurnRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::OpenTurn {
            generation,
            request_id,
            thread_id,
            start_seq,
            request,
        })
    }

    pub fn request_open_steer(
        &mut self,
        thread_id: &str,
        start_seq: StreamSeq,
        request: SteerTurnRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::OpenSteer {
            generation,
            request_id,
            thread_id,
            start_seq,
            request,
        })
    }

    pub fn request_interrupt_turn(
        &mut self,
        thread_id: &str,
        request: InterruptTurnRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::InterruptTurn {
            generation,
            request_id,
            thread_id,
            request,
        })
    }

    pub fn request_resolve_tool_approval(
        &mut self,
        thread_id: &str,
        approval_id: &str,
        request: ResolveToolApprovalRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        let approval_id = approval_id.to_owned();
        self.request_with(move |generation, request_id| Command::ResolveToolApproval {
            generation,
            request_id,
            thread_id,
            approval_id,
            request,
        })
    }

    pub fn request_revert_thread(
        &mut self,
        thread_id: &str,
        request: RevertThreadRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::RevertThread {
            generation,
            request_id,
            thread_id,
            request,
        })
    }

    pub fn request_fork_thread(
        &mut self,
        thread_id: &str,
        request: ForkThreadRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::ForkThread {
            generation,
            request_id,
            thread_id,
            request,
        })
    }

    pub fn request_update_thread(
        &mut self,
        thread_id: &str,
        request: UpdateThreadRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::UpdateThread {
            generation,
            request_id,
            thread_id,
            request,
        })
    }

    pub fn request_update_thread_memory_mode(
        &mut self,
        thread_id: &str,
        request: UpdateThreadMemoryModeRequest,
    ) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(
            move |generation, request_id| Command::UpdateThreadMemoryMode {
                generation,
                request_id,
                thread_id,
                request,
            },
        )
    }

    pub fn request_delete_thread(&mut self, thread_id: &str) -> Result<RequestId, RuntimeError> {
        let thread_id = thread_id.to_owned();
        self.request_with(move |generation, request_id| Command::DeleteThread {
            generation,
            request_id,
            thread_id,
        })
    }

    pub fn request_memory_snapshot(
        &mut self,
        project_id: Option<&str>,
        wait_for_extraction: bool,
    ) -> Result<RequestId, RuntimeError> {
        let project_id = project_id.map(str::to_owned);
        self.request_with(move |generation, request_id| Command::MemorySnapshot {
            generation,
            request_id,
            project_id,
            wait_for_extraction,
        })
    }

    pub fn request_update_user_profile(
        &mut self,
        request: UpdateUserProfileRequest,
    ) -> Result<RequestId, RuntimeError> {
        self.request_with(move |generation, request_id| Command::UpdateUserProfile {
            generation,
            request_id,
            request,
        })
    }

    pub fn request_create_temporal_fact(
        &mut self,
        request: CreateTemporalFactRequest,
    ) -> Result<RequestId, RuntimeError> {
        self.request_with(move |generation, request_id| Command::CreateTemporalFact {
            generation,
            request_id,
            request,
        })
    }

    pub fn request_update_temporal_fact(
        &mut self,
        fact_id: &str,
        request: UpdateTemporalFactRequest,
    ) -> Result<RequestId, RuntimeError> {
        let fact_id = fact_id.to_owned();
        self.request_with(move |generation, request_id| Command::UpdateTemporalFact {
            generation,
            request_id,
            fact_id,
            request,
        })
    }

    pub fn request_delete_temporal_fact(
        &mut self,
        fact_id: &str,
    ) -> Result<RequestId, RuntimeError> {
        let fact_id = fact_id.to_owned();
        self.request_with(move |generation, request_id| Command::DeleteTemporalFact {
            generation,
            request_id,
            fact_id,
        })
    }

    pub fn request_delete_episode(&mut self, episode_id: &str) -> Result<RequestId, RuntimeError> {
        let episode_id = episode_id.to_owned();
        self.request_with(move |generation, request_id| Command::DeleteEpisode {
            generation,
            request_id,
            episode_id,
        })
    }

    pub fn request_submit_memory_feedback(
        &mut self,
        request: CreateMemoryFeedbackRequest,
    ) -> Result<RequestId, RuntimeError> {
        self.request_with(
            move |generation, request_id| Command::SubmitMemoryFeedback {
                generation,
                request_id,
                request,
            },
        )
    }

    pub fn request_upload_attachment(
        &mut self,
        local_id: &str,
        thread_id: Option<&str>,
        path: std::path::PathBuf,
    ) -> Result<RequestId, RuntimeError> {
        let local_id = local_id.to_owned();
        let thread_id = thread_id.map(str::to_owned);
        self.request_with(move |generation, request_id| Command::UploadAttachment {
            generation,
            request_id,
            local_id,
            thread_id,
            path,
        })
    }

    pub fn request_delete_attachment(
        &mut self,
        attachment_id: &str,
    ) -> Result<RequestId, RuntimeError> {
        let attachment_id = attachment_id.to_owned();
        self.request_with(move |generation, request_id| Command::DeleteAttachment {
            generation,
            request_id,
            attachment_id,
        })
    }

    pub fn request_download_attachment(
        &mut self,
        attachment_id: &str,
    ) -> Result<RequestId, RuntimeError> {
        let attachment_id = attachment_id.to_owned();
        self.request_with(move |generation, request_id| Command::DownloadAttachment {
            generation,
            request_id,
            attachment_id,
        })
    }

    pub fn request_write_export(
        &mut self,
        path: PathBuf,
        bytes: Vec<u8>,
        overwrite: bool,
    ) -> Result<RequestId, RuntimeError> {
        self.request_with(move |generation, request_id| Command::WriteExport {
            generation,
            request_id,
            path,
            bytes,
            overwrite,
        })
    }

    fn request_with(
        &mut self,
        build: impl FnOnce(ConnectionGen, RequestId) -> Command,
    ) -> Result<RequestId, RuntimeError> {
        if self.network_suspended {
            return Err(RuntimeError::WorkerUnavailable);
        }
        let request_id = self.reserve_request()?;
        let command = build(self.generation, request_id);
        let is_stream = matches!(
            command,
            Command::OpenTurn { .. } | Command::OpenSteer { .. }
        );
        if is_stream {
            self.streams.register(request_id);
        }
        if let Err(error) = self.try_send(command) {
            self.active_requests.remove(&request_id);
            if is_stream {
                self.streams.remove(request_id);
            }
            return Err(error);
        }
        Ok(request_id)
    }

    pub fn try_send(&self, command: Command) -> Result<(), RuntimeError> {
        if self.network_suspended {
            return Err(RuntimeError::WorkerUnavailable);
        }
        self.worker
            .as_ref()
            .ok_or(RuntimeError::WorkerUnavailable)?
            .try_send(command)
    }

    pub(crate) fn take_request(&mut self, request_id: RequestId) -> Option<RequestId> {
        self.active_requests
            .remove(&request_id)
            .then_some(request_id)
    }

    pub(crate) fn last_stream_sequence(&self, thread_id: &str) -> Option<StreamSeq> {
        self.stream_sequences.get(thread_id).copied()
    }

    pub(crate) fn record_stream_sequence(&mut self, thread_id: String, seq: StreamSeq) {
        self.stream_sequences.insert(thread_id, seq);
    }

    pub(crate) fn remove_stream_sequence(&mut self, thread_id: &str) {
        self.stream_sequences.remove(thread_id);
    }

    pub(crate) fn record_applied(&mut self) {
        self.applied_messages = self.applied_messages.saturating_add(1);
    }

    pub(crate) fn poll_inbox(&mut self) -> InboxPoll {
        let outcome = match self.inbox_rx.as_ref() {
            Some(receiver) => match receiver.try_recv() {
                Ok(message) => InboxPoll::Message(Box::new(message)),
                Err(TryRecvError::Empty) => InboxPoll::Empty,
                Err(TryRecvError::Disconnected) => InboxPoll::Disconnected,
            },
            None => InboxPoll::Disconnected,
        };
        if matches!(outcome, InboxPoll::Disconnected) {
            self.inbox_rx = None;
        }
        outcome
    }

    pub fn schedule(&mut self, due_at: f64, work: ScheduledWork) -> u64 {
        let id = self.next_schedule_id;
        self.next_schedule_id = self.next_schedule_id.saturating_add(1);
        self.scheduled.push(ScheduledEntry { id, due_at, work });
        id
    }

    pub fn schedule_at(&mut self, due_at: f64, work: ScheduledWork) -> u64 {
        self.schedule(due_at, work)
    }

    pub fn next_deadline(&self) -> Option<f64> {
        self.scheduled
            .iter()
            .map(|entry| entry.due_at)
            .filter(|due| due.is_finite())
            .min_by(f64::total_cmp)
    }

    pub fn scheduled_count(&self) -> usize {
        self.scheduled.len()
    }

    pub(crate) fn take_due(&mut self, now: f64) -> Option<ScheduledWork> {
        let mut best: Option<usize> = None;
        for (index, entry) in self.scheduled.iter().enumerate() {
            if entry.due_at > now {
                continue;
            }
            let replace = match best {
                None => true,
                Some(current) => {
                    let current_entry = &self.scheduled[current];
                    entry.due_at.total_cmp(&current_entry.due_at).is_lt()
                        || (entry.due_at == current_entry.due_at && entry.id < current_entry.id)
                }
            };
            if replace {
                best = Some(index);
            }
        }
        best.map(|index| self.scheduled.remove(index).work)
    }
}

/// Parsed command line with `--server` removed and all Rune flags preserved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedArgs {
    pub server: Option<String>,
    pub rune_args: Vec<String>,
}

pub fn parse_server_args<I>(args: I) -> Result<ParsedArgs, StartupError>
where
    I: IntoIterator<Item = String>,
{
    let mut args = args.into_iter();
    let mut rune_args = Vec::new();
    let mut server: Option<String> = None;
    while let Some(arg) = args.next() {
        if arg == "--server" {
            if server.is_some() {
                return Err(StartupError::DuplicateServer);
            }
            let value = match args.next() {
                None => return Err(StartupError::MissingServerValue),
                Some(value) if value.is_empty() => return Err(StartupError::EmptyServerValue),
                Some(value) if value.starts_with("--") => {
                    return Err(StartupError::MissingServerValue);
                }
                Some(value) => value,
            };
            server = Some(value);
        } else if let Some(value) = arg.strip_prefix("--server=") {
            if server.is_some() {
                return Err(StartupError::DuplicateServer);
            }
            if value.is_empty() {
                return Err(StartupError::EmptyServerValue);
            }
            server = Some(value.to_owned());
        } else {
            rune_args.push(arg);
        }
    }
    Ok(ParsedArgs { server, rune_args })
}

pub fn validate_server_origin(url: &str) -> Result<String, StartupError> {
    Client::new(url)
        .map(|client| client.origin().to_owned())
        .map_err(|error| StartupError::InvalidServer(error.to_string()))
}

/// Resolves server precedence: CLI `--server`, then `ANVIL_SERVER_URL`, then the saved
/// preferences server URL, then the loopback default. CLI and environment overrides apply to
/// the current run only; startup never rewrites the saved preference.
pub fn select_server_url(
    cli_server: Option<&str>,
    env_server: Option<&str>,
    saved_preference: Option<&str>,
) -> Result<String, StartupError> {
    let selected = cli_server
        .or(env_server)
        .or(saved_preference)
        .unwrap_or(DEFAULT_SERVER_URL);
    validate_server_origin(selected)
}

/// Complete startup configuration shared by the binary and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StartupConfig {
    pub server_url: String,
    pub rune_args: Vec<String>,
    pub deterministic: bool,
    /// Which precedence source selected the server target.
    pub source: crate::server_process::ServerSource,
    /// Discovered packaged backend when no explicit target was supplied.
    pub managed: Option<ManagedServerPackage>,
    /// Discovery failure for a present but incomplete packaged backend.
    pub managed_error: Option<String>,
}

/// Resolves startup precedence: CLI `--server`, then `ANVIL_SERVER_URL`, then the saved
/// preference, then the managed package when supplied, then the loopback development default.
/// Explicit targets stay external and never select the managed package.
pub fn resolve_startup_plan<I>(
    args: I,
    env_server: Option<&str>,
    saved_preference: Option<&str>,
    managed: Result<Option<ManagedServerPackage>, crate::server_process::ManagedServerError>,
) -> Result<StartupConfig, StartupError>
where
    I: IntoIterator<Item = String>,
{
    let parsed = parse_server_args(args)?;
    let deterministic = parsed
        .rune_args
        .iter()
        .any(|arg| arg == "--scene" || arg.starts_with("--scene="));
    let (server_url, source, managed, managed_error) = if let Some(cli) = parsed.server.as_deref() {
        (
            validate_server_origin(cli)?,
            crate::server_process::ServerSource::Cli,
            None,
            None,
        )
    } else if let Some(env) = env_server {
        (
            validate_server_origin(env)?,
            crate::server_process::ServerSource::Environment,
            None,
            None,
        )
    } else if let Some(saved) = saved_preference {
        (
            validate_server_origin(saved)?,
            crate::server_process::ServerSource::SavedPreference,
            None,
            None,
        )
    } else if deterministic {
        (
            validate_server_origin(DEFAULT_SERVER_URL)?,
            crate::server_process::ServerSource::DevelopmentDefault,
            None,
            None,
        )
    } else {
        match managed {
            Ok(Some(package)) => (
                validate_server_origin(DEFAULT_SERVER_URL)?,
                crate::server_process::ServerSource::ManagedPackage,
                Some(package),
                None,
            ),
            Ok(None) => (
                validate_server_origin(DEFAULT_SERVER_URL)?,
                crate::server_process::ServerSource::DevelopmentDefault,
                None,
                None,
            ),
            Err(error) => (
                validate_server_origin(DEFAULT_SERVER_URL)?,
                crate::server_process::ServerSource::ManagedPackage,
                None,
                Some(error.to_string()),
            ),
        }
    };
    Ok(StartupConfig {
        server_url,
        rune_args: parsed.rune_args,
        deterministic,
        source,
        managed,
        managed_error,
    })
}

pub fn resolve_startup<I>(
    args: I,
    env_server: Option<&str>,
    saved_preference: Option<&str>,
) -> Result<StartupConfig, StartupError>
where
    I: IntoIterator<Item = String>,
{
    resolve_startup_plan(args, env_server, saved_preference, Ok(None))
}
