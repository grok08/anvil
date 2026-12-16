//! Worker bridge, injected clocks/transports, scheduling and startup configuration.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use anvil_client::protocol::api::{ModelCatalog, ThreadSnapshot, ThreadSummary};
use anvil_client::protocol::events::TurnEvent;
use anvil_client::protocol::memory::Project;
use anvil_client::{Client, ClientError, Health};
use rune::Waker;

pub const DEFAULT_SERVER_URL: &str = "http://127.0.0.1:3001";
pub const SERVER_ENV_VAR: &str = "ANVIL_SERVER_URL";
/// Upper bound for queued UI-to-worker commands.
pub const COMMAND_QUEUE_CAPACITY: usize = 64;
/// Upper bound for backend messages drained during one `poll` call.
pub const MAX_MESSAGES_PER_POLL: usize = 64;

pub type ConnectionGen = u64;
pub type RequestId = u64;
pub type StreamSeq = u64;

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

/// Blocking backend operations available to the worker.
pub trait Transport: Send + Sync + fmt::Debug {
    fn health(&self) -> Result<Health, ClientError>;

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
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

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.client.list_projects()
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.client.list_threads()
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.client.get_thread_snapshot(thread_id)
    }
}

/// Typed backend reply payloads.
#[derive(Clone, Debug, PartialEq)]
pub enum BackendReply {
    Health(Health),
    Catalog(ModelCatalog),
    Projects(Vec<Project>),
    Threads(Vec<ThreadSummary>),
    ThreadSnapshot(ThreadSnapshot),
}

/// URL-free backend or worker error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackendError {
    pub message: String,
}

impl BackendError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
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
        Self::new(error.to_string())
    }
}

impl From<RuntimeError> for BackendError {
    fn from(error: RuntimeError) -> Self {
        Self::new(error.to_string())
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Health {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    Catalog {
        generation: ConnectionGen,
        request_id: RequestId,
    },
    Projects {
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
}

impl Command {
    pub fn generation(&self) -> ConnectionGen {
        match self {
            Self::Health { generation, .. }
            | Self::Catalog { generation, .. }
            | Self::Projects { generation, .. }
            | Self::Threads { generation, .. }
            | Self::ThreadSnapshot { generation, .. } => *generation,
        }
    }

    pub fn request_id(&self) -> RequestId {
        match self {
            Self::Health { request_id, .. }
            | Self::Catalog { request_id, .. }
            | Self::Projects { request_id, .. }
            | Self::Threads { request_id, .. }
            | Self::ThreadSnapshot { request_id, .. } => *request_id,
        }
    }

    fn execute(&self, transport: &dyn Transport) -> BackendMsg {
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
            Self::Projects { .. } => transport
                .list_projects()
                .map(BackendReply::Projects)
                .map_err(BackendError::from),
            Self::Threads { .. } => transport
                .list_threads()
                .map(BackendReply::Threads)
                .map_err(BackendError::from),
            Self::ThreadSnapshot { thread_id, .. } => transport
                .get_thread_snapshot(thread_id)
                .map(BackendReply::ThreadSnapshot)
                .map_err(BackendError::from),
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

/// Handle to the bounded worker command channel and its thread.
pub struct WorkerHandle {
    commands: Option<SyncSender<Command>>,
    join: Option<JoinHandle<()>>,
}

impl fmt::Debug for WorkerHandle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkerHandle")
            .field("connected", &self.commands.is_some())
            .finish()
    }
}

impl WorkerHandle {
    pub fn spawn(
        transport: Arc<dyn Transport>,
        inbox: Sender<BackendMsg>,
        waker: WakerHandle,
    ) -> Self {
        let (command_tx, command_rx) = mpsc::sync_channel(COMMAND_QUEUE_CAPACITY);
        let join = thread::Builder::new()
            .name("anvil-worker".to_owned())
            .spawn(move || worker_loop(transport, command_rx, inbox, waker))
            .expect("spawn anvil worker thread");
        Self {
            commands: Some(command_tx),
            join: Some(join),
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

    /// Closes the UI-to-worker command channel without waiting for the worker.
    pub fn disconnect(&mut self) {
        self.commands.take();
    }

    /// Closes the command channel and waits for the worker thread to exit.
    pub fn join(mut self) -> thread::Result<()> {
        self.commands.take();
        match self.join.take() {
            Some(join) => join.join(),
            None => Ok(()),
        }
    }
}

fn worker_loop(
    transport: Arc<dyn Transport>,
    commands: Receiver<Command>,
    inbox: Sender<BackendMsg>,
    waker: WakerHandle,
) {
    while let Ok(command) = commands.recv() {
        let message = command.execute(transport.as_ref());
        if inbox.send(message).is_err() {
            // The UI receiver was dropped: exit without waking or panicking.
            return;
        }
        waker.wake();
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
    generation: ConnectionGen,
    server_url: Option<String>,
    inbox_tx: Option<Sender<BackendMsg>>,
    inbox_rx: Option<Receiver<BackendMsg>>,
    waker: WakerHandle,
    worker: Option<WorkerHandle>,
    next_request_id: RequestId,
    active_requests: HashSet<RequestId>,
    stream_sequences: HashMap<String, StreamSeq>,
    scheduled: Vec<ScheduledEntry>,
    next_schedule_id: u64,
    applied_messages: u64,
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
        let (inbox_tx, inbox_rx) = mpsc::channel();
        Self {
            clock: Arc::new(SystemClock::new()),
            transport: None,
            generation: 0,
            server_url: None,
            inbox_tx: Some(inbox_tx),
            inbox_rx: Some(inbox_rx),
            waker: WakerHandle::new(),
            worker: None,
            next_request_id: 0,
            active_requests: HashSet::new(),
            stream_sequences: HashMap::new(),
            scheduled: Vec::new(),
            next_schedule_id: 0,
            applied_messages: 0,
        }
    }
}

impl Clone for RuntimeState {
    fn clone(&self) -> Self {
        let (inbox_tx, inbox_rx) = mpsc::channel();
        Self {
            clock: Arc::clone(&self.clock),
            transport: self.transport.clone(),
            generation: self.generation,
            server_url: self.server_url.clone(),
            inbox_tx: Some(inbox_tx),
            inbox_rx: Some(inbox_rx),
            waker: self.waker.clone(),
            worker: None,
            next_request_id: self.next_request_id,
            active_requests: self.active_requests.clone(),
            stream_sequences: self.stream_sequences.clone(),
            scheduled: self.scheduled.clone(),
            next_schedule_id: self.next_schedule_id,
            applied_messages: self.applied_messages,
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
            ..Self::default()
        }
    }

    pub fn with_transport_and_clock(transport: Arc<dyn Transport>, clock: Arc<dyn Clock>) -> Self {
        Self {
            transport: Some(transport),
            clock,
            ..Self::default()
        }
    }

    pub fn set_clock(&mut self, clock: Arc<dyn Clock>) {
        self.clock = clock;
    }

    pub fn set_transport(&mut self, transport: Arc<dyn Transport>) {
        self.transport = Some(transport);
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

    pub fn is_worker_running(&self) -> bool {
        self.worker.is_some()
    }

    pub fn has_transport(&self) -> bool {
        self.transport.is_some()
    }

    pub fn is_request_active(&self, request_id: RequestId) -> bool {
        self.active_requests.contains(&request_id)
    }

    pub fn stream_sequence(&self, thread_id: &str) -> Option<StreamSeq> {
        self.stream_sequences.get(thread_id).copied()
    }

    /// Validates a new endpoint, increments the connection generation and retires pending requests.
    /// Stream sequence watermarks are retained across reconnects. Invalid endpoints leave the
    /// generation and configuration unchanged.
    pub fn connect(&mut self, url: &str) -> Result<ConnectionGen, RuntimeError> {
        let client =
            Client::new(url).map_err(|error| RuntimeError::InvalidEndpoint(error.to_string()))?;
        let origin = client.origin().to_owned();
        self.generation = self.generation.checked_add(1).unwrap_or(ConnectionGen::MAX);
        self.server_url = Some(origin);
        if self.transport.is_none() {
            self.transport = Some(Arc::new(HttpTransport::new(client)));
        }
        self.active_requests.clear();
        Ok(self.generation)
    }

    /// Stores the Rune waker and starts the worker only when a transport is configured.
    pub fn setup(&mut self, wake: Waker) {
        self.waker.set(wake);
        if self.worker.is_some() {
            return;
        }
        let Some(transport) = self.transport.clone() else {
            return;
        };
        let Some(inbox) = self.inbox_tx.clone() else {
            return;
        };
        self.worker = Some(WorkerHandle::spawn(transport, inbox, self.waker.clone()));
    }

    /// Injects a backend message into the UI inbox, used by reply-queue tests.
    pub fn inject_backend(&self, message: BackendMsg) -> bool {
        self.inbox_tx
            .as_ref()
            .is_some_and(|sender| sender.send(message).is_ok())
    }

    /// Drops the runtime's sender handle to simulate a closed inbox channel.
    pub fn close_inbox_sender(&mut self) {
        self.inbox_tx.take();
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

    pub fn request_projects(&mut self) -> Result<RequestId, RuntimeError> {
        self.request_with(|generation, request_id| Command::Projects {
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

    fn request_with(
        &mut self,
        build: impl FnOnce(ConnectionGen, RequestId) -> Command,
    ) -> Result<RequestId, RuntimeError> {
        let request_id = self.reserve_request()?;
        let command = build(self.generation, request_id);
        if let Err(error) = self.try_send(command) {
            self.active_requests.remove(&request_id);
            return Err(error);
        }
        Ok(request_id)
    }

    pub fn try_send(&self, command: Command) -> Result<(), RuntimeError> {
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
/// preference (reserved for 10.04), then the loopback default.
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
}

pub fn resolve_startup<I>(
    args: I,
    env_server: Option<&str>,
    saved_preference: Option<&str>,
) -> Result<StartupConfig, StartupError>
where
    I: IntoIterator<Item = String>,
{
    let parsed = parse_server_args(args)?;
    let server_url = select_server_url(parsed.server.as_deref(), env_server, saved_preference)?;
    let deterministic = parsed
        .rune_args
        .iter()
        .any(|arg| arg == "--scene" || arg.starts_with("--scene="));
    Ok(StartupConfig {
        server_url,
        rune_args: parsed.rune_args,
        deterministic,
    })
}
