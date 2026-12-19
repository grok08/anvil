//! Optional managed local server lifecycle for packaged desktop builds.
//!
//! An explicit CLI, environment or saved server target is always treated as an attached external
//! server: this module never starts, probes as an owner, or terminates it. Only when no explicit
//! target exists and a packaged backend is discovered does the app spawn an owned loopback server.
//!
//! The owned child protocol is intentionally private and verifiable:
//!
//! 1. The desktop validates the loopback origin and refuses to start while any listener occupies
//!    the port (fail closed on port conflicts, even for a healthy Anvil-like listener).
//! 2. The desktop creates the writable app data and upload directories, generates a per-launch
//!    token, and passes it in `ANVIL_SERVER_TOKEN` together with `ANVIL_HOST`, `ANVIL_PORT`,
//!    `ANVIL_DB_PATH`, `ANVIL_UPLOADS_DIR` and `ANVIL_WEB_DIST`.
//! 3. The launcher prints exactly one `ANVIL_SERVER_READY <token> <version>` line after its own
//!    health check. The desktop requires the exact token and version and independently probes
//!    `GET /api/health` with bounded socket timeouts before reporting readiness.
//! 4. Shutdown writes `shutdown\n` and closes stdin. The owned child exits gracefully; if it does
//!    not within the bounded shutdown timeout the desktop terminates only that owned child.
//!
//! All blocking work (discovery is filesystem-only and quick; spawn, readiness wait, health
//! probes, monitoring and shutdown) runs on a dedicated controller thread. The UI thread only
//! sends commands and drains events woken through [`WakerHandle`], with no idle timers or polling.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rune::Waker;

use crate::worker::WakerHandle;

/// Relative directory containing the optional bundled backend.
pub const MANAGED_SERVER_DIR: &str = "server";
/// Ownership marker written at the install root by the Windows installer.
pub const INSTALL_MARKER_FILE: &str = ".anvil-install";
/// Bundled Bun runtime relative to the install directory.
pub const MANAGED_RUNTIME_REL: &str = "server/runtime/bun.exe";
/// Launcher wrapper relative to the install directory.
pub const MANAGED_LAUNCHER_REL: &str = "server/app/launcher.js";
/// Existing server entry point relative to the install directory.
pub const MANAGED_SERVER_ENTRY_REL: &str = "server/app/index.js";
/// Built web client entry relative to the install directory.
pub const MANAGED_WEB_ENTRY_REL: &str = "server/web/index.html";
/// Environment variable carrying the per-launch readiness token.
pub const MANAGED_TOKEN_ENV: &str = "ANVIL_SERVER_TOKEN";
/// Launcher readiness line prefix.
pub const SERVER_READY_PREFIX: &str = "ANVIL_SERVER_READY";
/// Graceful shutdown line written to the child's stdin before closing it.
pub const SERVER_SHUTDOWN_LINE: &str = "shutdown\n";
/// Expected packaged server version.
pub const EXPECTED_SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Bounded default startup budget.
pub const DEFAULT_STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
/// Bounded default socket timeout for one health probe.
pub const DEFAULT_HEALTH_TIMEOUT: Duration = Duration::from_millis(750);
/// Bounded default graceful shutdown budget.
pub const DEFAULT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

const MAX_HTTP_RESPONSE_BYTES: usize = 8 * 1024;
/// Bounded wait after force-killing an owned child before detaching its handles.
const FORCE_KILL_GRACE: Duration = Duration::from_millis(500);
/// Controller process-liveness tick; only the background controller polls, never the UI loop.
const CONTROLLER_LIVENESS_INTERVAL: Duration = Duration::from_millis(100);

/// Source that selected the active server target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerSource {
    Cli,
    Environment,
    SavedPreference,
    ManagedPackage,
    DevelopmentDefault,
}

/// Whether the app owns the process or merely attaches to an explicit external target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerOwnership {
    /// External server selected by CLI, environment or saved preference.
    Attached,
    /// Packaged child process spawned by this app instance.
    Spawned,
}

impl ServerOwnership {
    pub fn label(self) -> &'static str {
        match self {
            Self::Attached => "attached",
            Self::Spawned => "spawned",
        }
    }
}

/// A discovered packaged backend command and its bundled assets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedServerPackage {
    pub root: PathBuf,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub web_dist: PathBuf,
}

impl ManagedServerPackage {
    /// Constructs a package description for a fake or test launcher.
    pub fn new(
        root: impl Into<PathBuf>,
        program: impl Into<PathBuf>,
        args: Vec<OsString>,
        web_dist: impl Into<PathBuf>,
    ) -> Self {
        Self {
            root: root.into(),
            program: program.into(),
            args,
            web_dist: web_dist.into(),
        }
    }

    fn placeholder(install_dir: &Path) -> Self {
        let root = install_dir.join(MANAGED_SERVER_DIR);
        let launcher = root.join("app").join("launcher.js");
        Self {
            program: install_dir.join("server").join("runtime").join("bun.exe"),
            args: vec![launcher.into_os_string()],
            web_dist: root.join("web"),
            root,
        }
    }
}

/// Discovery failure for a packaged server directory that exists but is incomplete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedServerError {
    pub kind: ManagedServerErrorKind,
    pub message: String,
}

impl ManagedServerError {
    pub fn new(kind: ManagedServerErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl fmt::Display for ManagedServerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for ManagedServerError {}

/// Stable failure categories for managed server lifecycle errors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManagedServerErrorKind {
    Discovery,
    Configuration,
    DataDirectory,
    PortConflict,
    WrongService,
    Spawn,
    StartupTimeout,
    Identity,
    Health,
    Crashed,
    Internal,
}

/// Startup state of the optional packaged local server installation.
///
/// Retained independently of the active connection so an explicit CLI, environment or saved
/// external target stays external while the packaged installation state is not lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ManagedServerInstallation {
    /// No packaged server directory and no install marker: unbundled development behavior.
    #[default]
    Unbundled,
    /// A complete packaged backend was discovered at the install root.
    Installed(ManagedServerPackage),
    /// Discovery could not inspect a present or marked installation and must fail closed.
    DiscoveryFailed(ManagedServerError),
}

impl ManagedServerInstallation {
    /// Converts the original discovery lookup into the preserved three-state installation value.
    pub fn from_lookup(lookup: Result<Option<ManagedServerPackage>, ManagedServerError>) -> Self {
        match lookup {
            Ok(Some(package)) => Self::Installed(package),
            Ok(None) => Self::Unbundled,
            Err(error) => Self::DiscoveryFailed(error),
        }
    }

    pub fn package(&self) -> Option<&ManagedServerPackage> {
        match self {
            Self::Installed(package) => Some(package),
            _ => None,
        }
    }

    pub fn discovery_error(&self) -> Option<&ManagedServerError> {
        match self {
            Self::DiscoveryFailed(error) => Some(error),
            _ => None,
        }
    }
}

/// Discovers the bundled backend under `<install_dir>/server` without launching anything.
///
/// Returns `Ok(None)` only for an unmarked development directory with no server directory. A
/// present but incomplete package, a marked installation whose entire server directory is
/// missing, or a path that cannot be inspected fails closed with a discovery error.
pub fn discover_managed_server(
    install_dir: &Path,
) -> Result<Option<ManagedServerPackage>, ManagedServerError> {
    let marker = install_dir.join(INSTALL_MARKER_FILE);
    let marked_installation = match fs::metadata(&marker) {
        Ok(metadata) if metadata.is_file() => true,
        Ok(_) => {
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Discovery,
                format!("installed local server marker is not a file: {INSTALL_MARKER_FILE}"),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Discovery,
                format!(
                    "could not inspect installed local server marker {INSTALL_MARKER_FILE}: {error}"
                ),
            ));
        }
    };

    let root = install_dir.join(MANAGED_SERVER_DIR);
    match fs::metadata(&root) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Discovery,
                format!(
                    "packaged local server is incomplete: {MANAGED_SERVER_DIR} is not a directory"
                ),
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if marked_installation {
                return Err(ManagedServerError::new(
                    ManagedServerErrorKind::Discovery,
                    format!(
                        "installed local server is incomplete: missing {MANAGED_SERVER_DIR} ({INSTALL_MARKER_FILE} marker is present)"
                    ),
                ));
            }
            return Ok(None);
        }
        Err(error) => {
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Discovery,
                format!(
                    "could not inspect packaged local server directory {MANAGED_SERVER_DIR}: {error}"
                ),
            ));
        }
    }

    for relative in [
        MANAGED_RUNTIME_REL,
        MANAGED_LAUNCHER_REL,
        MANAGED_SERVER_ENTRY_REL,
        MANAGED_WEB_ENTRY_REL,
    ] {
        let path = install_dir.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(ManagedServerError::new(
                    ManagedServerErrorKind::Discovery,
                    format!("packaged local server is incomplete: missing {relative}"),
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(ManagedServerError::new(
                    ManagedServerErrorKind::Discovery,
                    format!("packaged local server is incomplete: missing {relative}"),
                ));
            }
            Err(error) => {
                return Err(ManagedServerError::new(
                    ManagedServerErrorKind::Discovery,
                    format!("could not inspect packaged local server file {relative}: {error}"),
                ));
            }
        }
    }
    Ok(Some(ManagedServerPackage::placeholder(install_dir)))
}

/// Configuration for one owned loopback server lifecycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManagedServerConfig {
    pub package: ManagedServerPackage,
    pub origin: String,
    pub host: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub db_path: PathBuf,
    pub uploads_dir: PathBuf,
    pub startup_timeout: Duration,
    pub health_timeout: Duration,
    pub shutdown_timeout: Duration,
    pub expected_version: String,
    /// Extra environment entries for controlled test/fixture launchers; empty in production.
    pub extra_env: Vec<(String, String)>,
}

impl ManagedServerConfig {
    /// Configures writable server data under `<app_data>/server` for a validated loopback origin.
    pub fn for_app_data(
        package: ManagedServerPackage,
        origin: &str,
        app_data_dir: &Path,
    ) -> Result<Self, ManagedServerError> {
        let normalized = anvil_client::Client::new(origin)
            .map_err(|error| {
                ManagedServerError::new(ManagedServerErrorKind::Configuration, error.to_string())
            })?
            .origin()
            .to_owned();
        let (host, port) = parse_loopback_origin(&normalized)?;
        let data_dir = app_data_dir.join("server");
        Ok(Self {
            package,
            origin: normalized,
            host,
            port,
            db_path: data_dir.join("anvil.db"),
            uploads_dir: data_dir.join("uploads"),
            data_dir,
            startup_timeout: DEFAULT_STARTUP_TIMEOUT,
            health_timeout: DEFAULT_HEALTH_TIMEOUT,
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
            expected_version: EXPECTED_SERVER_VERSION.to_owned(),
            extra_env: Vec::new(),
        })
    }
}

fn parse_loopback_origin(origin: &str) -> Result<(String, u16), ManagedServerError> {
    let authority = origin.strip_prefix("http://").ok_or_else(|| {
        ManagedServerError::new(
            ManagedServerErrorKind::Configuration,
            "local server origin must use http:// on loopback",
        )
    })?;
    let (host, port_text) = if let Some(rest) = authority.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or_else(|| {
            ManagedServerError::new(
                ManagedServerErrorKind::Configuration,
                "local server origin has an invalid IPv6 host",
            )
        })?;
        let port = tail.strip_prefix(':').ok_or_else(|| {
            ManagedServerError::new(
                ManagedServerErrorKind::Configuration,
                "local server origin needs an explicit port",
            )
        })?;
        (host.to_owned(), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        (host.to_owned(), port)
    } else {
        ("127.0.0.1".to_owned(), "80")
    };
    let port = port_text.parse::<u16>().map_err(|_| {
        ManagedServerError::new(
            ManagedServerErrorKind::Configuration,
            "local server origin has an invalid port",
        )
    })?;
    if port == 0 {
        return Err(ManagedServerError::new(
            ManagedServerErrorKind::Configuration,
            "local server origin port must be between 1 and 65535",
        ));
    }
    Ok((host, port))
}

/// Last known lifecycle state for the managed server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagedServerStatus {
    Disabled,
    Starting {
        generation: u64,
    },
    Ready {
        generation: u64,
        origin: String,
        pid: u32,
        ownership: ServerOwnership,
        reused: bool,
    },
    Failed {
        generation: u64,
        message: String,
    },
    Crashed {
        generation: u64,
        message: String,
    },
    Stopped {
        generation: u64,
    },
}

/// Event delivered from the controller thread to the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManagedServerEvent {
    Ready {
        generation: u64,
        origin: String,
        pid: u32,
        ownership: ServerOwnership,
        reused: bool,
    },
    Failed {
        generation: u64,
        error: ManagedServerError,
    },
    Exited {
        generation: u64,
        message: String,
    },
}

impl ManagedServerEvent {
    pub fn generation(&self) -> u64 {
        match self {
            Self::Ready { generation, .. }
            | Self::Failed { generation, .. }
            | Self::Exited { generation, .. } => *generation,
        }
    }
}

enum WorkerInput {
    Start,
    Shutdown { ack: SyncSender<()> },
    StreamLine { generation: u64, line: String },
}

struct OwnedChild {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    generation: u64,
    token: String,
    pid: u32,
    ready: bool,
}

impl OwnedChild {
    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// Detaches pipe readers instead of joining them. A descendant process can inherit the
    /// child's stdout/stderr handles and keep the pipes open after the owned child exits, so an
    /// unbounded `join()` here would hang controller shutdown. Readers exit on their own once the
    /// last writer closes the pipe.
    fn detach_readers(&mut self) {
        self.stdout_thread.take();
        self.stderr_thread.take();
    }
}

struct ManagedRuntimeInner {
    tx: Mutex<Option<Sender<WorkerInput>>>,
    thread: Mutex<Option<JoinHandle<()>>>,
    events: Arc<Mutex<VecDeque<ManagedServerEvent>>>,
    status: Arc<Mutex<ManagedServerStatus>>,
    waker: WakerHandle,
    started: AtomicBool,
    shutdown_requested: AtomicBool,
    failed: Option<ManagedServerError>,
    shutdown_timeout: Duration,
}

impl ManagedRuntimeInner {
    fn send(&self, input: WorkerInput) -> bool {
        let sender = self
            .tx
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        match sender {
            Some(sender) => sender.send(input).is_ok(),
            None => false,
        }
    }

    fn push_event(&self, event: ManagedServerEvent) {
        {
            let mut queue = self
                .events
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if queue.len() >= 128 {
                queue.pop_front();
            }
            queue.push_back(event);
        }
        self.waker.wake();
    }

    fn set_status(&self, status: ManagedServerStatus) {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = status;
    }

    fn emit_failed_without_thread(&self) {
        let error = self.failed.clone().unwrap_or_else(|| {
            ManagedServerError::new(
                ManagedServerErrorKind::Internal,
                "local server is unavailable",
            )
        });
        self.set_status(ManagedServerStatus::Failed {
            generation: 1,
            message: error.message.clone(),
        });
        self.push_event(ManagedServerEvent::Failed {
            generation: 1,
            error,
        });
    }

    fn shutdown(&self) {
        if self.shutdown_requested.swap(true, Ordering::SeqCst) {
            return;
        }
        if self.failed.is_some() {
            return;
        }
        let (ack_tx, ack_rx) = mpsc::sync_channel(0);
        if self.send(WorkerInput::Shutdown { ack: ack_tx }) {
            let _ = ack_rx.recv_timeout(self.shutdown_timeout + Duration::from_secs(2));
        }
        if let Some(handle) = self
            .thread
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            // Never block the UI exit hook on an unbounded join. The controller only sends the
            // ack immediately before returning, so a finished handle joins instantly; otherwise
            // detach and let its bounded cleanup finish independently.
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for ManagedRuntimeInner {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// UI-side handle for the optional managed server lifecycle.
#[derive(Clone)]
pub struct ManagedServerClient {
    inner: Option<Arc<ManagedRuntimeInner>>,
}

impl fmt::Debug for ManagedServerClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let configured = self.inner.is_some();
        let status = self.status();
        formatter
            .debug_struct("ManagedServerClient")
            .field("configured", &configured)
            .field("status", &status)
            .finish()
    }
}

impl PartialEq for ManagedServerClient {
    fn eq(&self, other: &Self) -> bool {
        match (&self.inner, &other.inner) {
            (Some(left), Some(right)) => Arc::ptr_eq(left, right),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Default for ManagedServerClient {
    fn default() -> Self {
        Self::disabled()
    }
}

impl ManagedServerClient {
    pub fn disabled() -> Self {
        Self { inner: None }
    }

    pub fn new(config: ManagedServerConfig) -> Self {
        let (tx, rx) = mpsc::channel();
        let events = Arc::new(Mutex::new(VecDeque::new()));
        let status = Arc::new(Mutex::new(ManagedServerStatus::Disabled));
        let waker = WakerHandle::new();
        let shutdown_timeout = config.shutdown_timeout;
        let inner = Arc::new(ManagedRuntimeInner {
            tx: Mutex::new(Some(tx.clone())),
            thread: Mutex::new(None),
            events: Arc::clone(&events),
            status: Arc::clone(&status),
            waker: waker.clone(),
            started: AtomicBool::new(false),
            shutdown_requested: AtomicBool::new(false),
            failed: None,
            shutdown_timeout,
        });
        let controller = Controller {
            config,
            rx,
            tx,
            events: Arc::clone(&events),
            status: Arc::clone(&status),
            waker,
            next_generation: 0,
        };
        match thread::Builder::new()
            .name("anvil-managed-server".to_owned())
            .spawn(move || controller.run())
        {
            Ok(handle) => {
                *inner
                    .thread
                    .lock()
                    .unwrap_or_else(|error| error.into_inner()) = Some(handle);
            }
            Err(_) => {
                // Keep the client usable as a failed configuration even if the thread could not
                // start; no child exists and retry cannot silently fall back to a dev default.
                drop(inner);
                return Self::failed(ManagedServerError::new(
                    ManagedServerErrorKind::Internal,
                    "local server controller thread could not start",
                ));
            }
        }
        Self { inner: Some(inner) }
    }

    pub fn failed(error: ManagedServerError) -> Self {
        let inner = Arc::new(ManagedRuntimeInner {
            tx: Mutex::new(None),
            thread: Mutex::new(None),
            events: Arc::new(Mutex::new(VecDeque::new())),
            status: Arc::new(Mutex::new(ManagedServerStatus::Failed {
                generation: 1,
                message: error.message.clone(),
            })),
            waker: WakerHandle::new(),
            started: AtomicBool::new(false),
            shutdown_requested: AtomicBool::new(false),
            failed: Some(error),
            shutdown_timeout: DEFAULT_SHUTDOWN_TIMEOUT,
        });
        Self { inner: Some(inner) }
    }

    pub fn is_configured(&self) -> bool {
        self.inner.is_some()
    }

    pub fn set_waker(&self, wake: Waker) {
        if let Some(inner) = &self.inner {
            inner.waker.set(wake);
        }
    }

    /// Inherits an already-installed Rune waker, for clients created during Settings reset after
    /// `AppSpec::setup` ran on the initially external packaged startup path.
    pub(crate) fn set_waker_from(&self, waker: &WakerHandle) {
        if let Some(inner) = &self.inner {
            inner.waker.copy_from(waker);
        }
    }

    /// True once a Rune waker has been wired for controller events.
    pub fn waker_is_set(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.waker.is_set())
    }

    /// Starts the managed server once per configured client.
    pub fn start(&self) {
        if let Some(inner) = &self.inner {
            if inner.started.swap(true, Ordering::SeqCst) {
                return;
            }
            if inner.failed.is_some() {
                inner.emit_failed_without_thread();
                return;
            }
            inner.send(WorkerInput::Start);
        }
    }

    /// Requests readiness again, reusing a live healthy owned child or restarting a crashed one.
    pub fn request_start(&self) {
        if let Some(inner) = &self.inner {
            if inner.failed.is_some() {
                inner.emit_failed_without_thread();
                return;
            }
            inner.started.store(true, Ordering::SeqCst);
            inner.send(WorkerInput::Start);
        }
    }

    pub fn shutdown_blocking(&self) {
        if let Some(inner) = &self.inner {
            inner.shutdown();
        }
    }

    pub fn drain_events(&self) -> Vec<ManagedServerEvent> {
        match &self.inner {
            Some(inner) => {
                let mut queue = inner
                    .events
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                queue.drain(..).collect()
            }
            None => Vec::new(),
        }
    }

    pub fn status(&self) -> ManagedServerStatus {
        match &self.inner {
            Some(inner) => inner
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone(),
            None => ManagedServerStatus::Disabled,
        }
    }
}

struct Controller {
    config: ManagedServerConfig,
    rx: Receiver<WorkerInput>,
    tx: Sender<WorkerInput>,
    events: Arc<Mutex<VecDeque<ManagedServerEvent>>>,
    status: Arc<Mutex<ManagedServerStatus>>,
    waker: WakerHandle,
    next_generation: u64,
}

enum StartOutcome {
    Ready {
        generation: u64,
        pid: u32,
        reused: bool,
    },
    Shutdown(SyncSender<()>),
}

impl Controller {
    fn run(mut self) {
        let mut current: Option<OwnedChild> = None;
        loop {
            // While a child exists, wake periodically to inspect process liveness directly
            // instead of relying on a single stdout-EOF edge (which a descendant holding an
            // inherited pipe can suppress, or which can fire before a delayed crash). The UI is
            // only notified through controller events, not by this internal tick.
            let input = match current.as_ref() {
                Some(_) => match self.rx.recv_timeout(CONTROLLER_LIVENESS_INTERVAL) {
                    Ok(input) => Some(input),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => {
                        if let Some(mut child) = current.take() {
                            terminate_owned(&mut child, &self.config, true);
                        }
                        return;
                    }
                },
                None => match self.rx.recv() {
                    Ok(input) => Some(input),
                    Err(_) => return,
                },
            };
            match input {
                Some(WorkerInput::Start) => match self.handle_start(&mut current) {
                    Ok(StartOutcome::Ready {
                        generation,
                        pid,
                        reused,
                    }) => {
                        self.set_status(ManagedServerStatus::Ready {
                            generation,
                            origin: self.config.origin.clone(),
                            pid,
                            ownership: ServerOwnership::Spawned,
                            reused,
                        });
                        self.push_event(ManagedServerEvent::Ready {
                            generation,
                            origin: self.config.origin.clone(),
                            pid,
                            ownership: ServerOwnership::Spawned,
                            reused,
                        });
                    }
                    Ok(StartOutcome::Shutdown(ack)) => {
                        if let Some(mut child) = current.take() {
                            terminate_owned(&mut child, &self.config, true);
                        }
                        self.set_status(ManagedServerStatus::Stopped {
                            generation: self.next_generation,
                        });
                        let _ = ack.send(());
                        return;
                    }
                    Err(error) => {
                        if let Some(mut child) = current.take() {
                            terminate_owned(&mut child, &self.config, true);
                        }
                        let generation = self.next_generation;
                        self.set_status(ManagedServerStatus::Failed {
                            generation,
                            message: error.message.clone(),
                        });
                        self.push_event(ManagedServerEvent::Failed { generation, error });
                    }
                },
                Some(WorkerInput::Shutdown { ack }) => {
                    if let Some(mut child) = current.take() {
                        terminate_owned(&mut child, &self.config, true);
                    }
                    self.set_status(ManagedServerStatus::Stopped {
                        generation: self.next_generation,
                    });
                    let _ = ack.send(());
                    return;
                }
                Some(WorkerInput::StreamLine { .. }) => {
                    // Readiness lines are consumed by the bounded startup loop; ordinary output
                    // is only drained and is never surfaced in user-facing errors.
                }
                None => {}
            }
            self.poll_child_exit(&mut current);
        }
    }

    /// Emits one `Exited` event when an owned child exits unexpectedly after readiness. Called on
    /// every controller tick (and after each command) so crash detection does not depend on a
    /// pipe EOF edge.
    fn poll_child_exit(&mut self, current: &mut Option<OwnedChild>) {
        let Some(child) = current.as_mut() else {
            return;
        };
        match child.child.try_wait() {
            Ok(Some(status)) => {
                let generation = child.generation;
                let message = format!("local server exited unexpectedly ({status})");
                let mut child = current.take().expect("checked child");
                child.close_stdin();
                child.detach_readers();
                self.set_status(ManagedServerStatus::Crashed {
                    generation,
                    message: message.clone(),
                });
                self.push_event(ManagedServerEvent::Exited {
                    generation,
                    message,
                });
            }
            Ok(None) => {}
            Err(_) => {}
        }
    }

    fn preflight_port(&self) -> Result<(), ManagedServerError> {
        let (host, port) = parse_loopback_origin(&self.config.origin)?;
        let address = resolve_loopback(&host, port).ok_or_else(|| {
            ManagedServerError::new(
                ManagedServerErrorKind::Configuration,
                "local server loopback address could not be resolved",
            )
        })?;
        match TcpListener::bind(address) {
            Ok(listener) => {
                drop(listener);
                Ok(())
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::AddrInUse
                    || error.kind() == std::io::ErrorKind::PermissionDenied =>
            {
                match probe_health(&self.config.origin, self.config.health_timeout) {
                    Ok(HealthProbe::Healthy { version })
                        if version == self.config.expected_version =>
                    {
                        Err(ManagedServerError::new(
                            ManagedServerErrorKind::PortConflict,
                            "the local server port is already in use by another service; close it before retrying",
                        ))
                    }
                    _ => Err(ManagedServerError::new(
                        ManagedServerErrorKind::WrongService,
                        "the local server port is occupied by a service that did not verify as Anvil",
                    )),
                }
            }
            Err(error) => Err(ManagedServerError::new(
                ManagedServerErrorKind::Configuration,
                format!("could not prepare the local server port: {}", error.kind()),
            )),
        }
    }

    fn handle_start(
        &mut self,
        current: &mut Option<OwnedChild>,
    ) -> Result<StartOutcome, ManagedServerError> {
        if let Some(child) = current.as_mut() {
            match child.child.try_wait() {
                Ok(Some(status)) => {
                    let message = format!("local server exited before retry ({status})");
                    let generation = child.generation;
                    let mut child = current.take().expect("checked child");
                    child.close_stdin();
                    child.detach_readers();
                    self.push_event(ManagedServerEvent::Exited {
                        generation,
                        message,
                    });
                }
                Ok(None) => {
                    if health_matches(&self.config).unwrap_or(false) {
                        let generation = child.generation;
                        let pid = child.pid;
                        return Ok(StartOutcome::Ready {
                            generation,
                            pid,
                            reused: true,
                        });
                    }
                    let mut child = current.take().expect("checked child");
                    terminate_owned(&mut child, &self.config, false);
                }
                Err(error) => {
                    let mut child = current.take().expect("checked child");
                    terminate_owned(&mut child, &self.config, false);
                    return Err(ManagedServerError::new(
                        ManagedServerErrorKind::Internal,
                        format!("could not inspect local server process: {}", error.kind()),
                    ));
                }
            }
        }

        // Fail closed on any listener on the managed port. Only a port with no listener may be
        // claimed by an owned child; existing Anvil-like services are never attached or killed.
        self.preflight_port()?;

        fs::create_dir_all(&self.config.data_dir)
            .and_then(|_| fs::create_dir_all(&self.config.uploads_dir))
            .map_err(|error| {
                ManagedServerError::new(
                    ManagedServerErrorKind::DataDirectory,
                    format!(
                        "could not create local server data directory: {}",
                        error.kind()
                    ),
                )
            })?;

        self.next_generation = self.next_generation.saturating_add(1);
        let generation = self.next_generation;
        self.set_status(ManagedServerStatus::Starting { generation });

        let token = generate_token();
        let mut command = Command::new(&self.config.package.program);
        command
            .args(&self.config.package.args)
            .current_dir(&self.config.package.root)
            .env("ANVIL_HOST", &self.config.host)
            .env("ANVIL_PORT", self.config.port.to_string())
            .env("ANVIL_DB_PATH", &self.config.db_path)
            .env("ANVIL_UPLOADS_DIR", &self.config.uploads_dir)
            .env("ANVIL_WEB_DIST", &self.config.package.web_dist)
            .env(MANAGED_TOKEN_ENV, &token)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in &self.config.extra_env {
            command.env(key, value);
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|error| {
            ManagedServerError::new(
                ManagedServerErrorKind::Spawn,
                format!(
                    "could not start the packaged local server: {}",
                    error.kind()
                ),
            )
        })?;
        let pid = child.id();
        let stdin = child.stdin.take();
        let Some(stdout) = child.stdout.take() else {
            kill_child_bounded(&mut child);
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Internal,
                "local server stdout pipe was unavailable",
            ));
        };
        let Some(stderr) = child.stderr.take() else {
            kill_child_bounded(&mut child);
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Internal,
                "local server stderr pipe was unavailable",
            ));
        };

        let stdout_thread = {
            let tx = self.tx.clone();
            thread::Builder::new()
                .name("anvil-server-stdout".to_owned())
                .spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { break };
                        // Only forward readiness candidates to the controller. Arbitrary child
                        // output stays out of controller events and user-facing errors.
                        if parse_ready_line(&line).is_some()
                            && tx
                                .send(WorkerInput::StreamLine { generation, line })
                                .is_err()
                        {
                            break;
                        }
                    }
                })
        };
        let Ok(stdout_thread) = stdout_thread else {
            kill_child_bounded(&mut child);
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Internal,
                "local server output reader could not start",
            ));
        };
        let stderr_thread = {
            thread::Builder::new()
                .name("anvil-server-stderr".to_owned())
                .spawn(move || {
                    let mut reader = BufReader::new(stderr);
                    let _ = std::io::copy(&mut reader, &mut std::io::sink());
                })
        };
        let Ok(stderr_thread) = stderr_thread else {
            kill_child_bounded(&mut child);
            // The stdout reader is never joined here: detach and let it observe pipe closure.
            drop(stdout_thread);
            return Err(ManagedServerError::new(
                ManagedServerErrorKind::Internal,
                "local server error reader could not start",
            ));
        };

        *current = Some(OwnedChild {
            child,
            stdin,
            stdout_thread: Some(stdout_thread),
            stderr_thread: Some(stderr_thread),
            generation,
            token,
            pid,
            ready: false,
        });

        let deadline = Instant::now() + self.config.startup_timeout;
        let mut ready_claimed = false;
        loop {
            let child = current.as_mut().expect("spawned child");
            if let Ok(Some(status)) = child.child.try_wait() {
                return Err(ManagedServerError::new(
                    if child.ready {
                        ManagedServerErrorKind::Crashed
                    } else {
                        ManagedServerErrorKind::Spawn
                    },
                    format!("local server exited during startup ({status})"),
                ));
            }
            let now = Instant::now();
            if now >= deadline {
                let message = if ready_claimed {
                    "local server did not pass the bounded health check before the startup timeout"
                } else {
                    "local server did not report readiness before the startup timeout"
                };
                return Err(ManagedServerError::new(
                    ManagedServerErrorKind::StartupTimeout,
                    message,
                ));
            }
            let wait = (deadline - now).min(Duration::from_millis(25));
            match self.rx.recv_timeout(wait) {
                Ok(WorkerInput::StreamLine {
                    generation: line_gen,
                    line,
                }) if line_gen == generation => {
                    if let Some((line_token, line_version)) = parse_ready_line(&line) {
                        let child = current.as_mut().expect("spawned child");
                        if line_token != child.token {
                            return Err(ManagedServerError::new(
                                ManagedServerErrorKind::Identity,
                                "local server readiness token did not match this launch",
                            ));
                        }
                        if line_version != self.config.expected_version {
                            return Err(ManagedServerError::new(
                                ManagedServerErrorKind::Identity,
                                "local server readiness version did not match the expected version",
                            ));
                        }
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            return Err(ManagedServerError::new(
                                ManagedServerErrorKind::StartupTimeout,
                                "local server did not pass the bounded health check before the startup timeout",
                            ));
                        }
                        let probe_timeout = self.config.health_timeout.min(remaining);
                        match probe_health(&self.config.origin, probe_timeout) {
                            Ok(HealthProbe::Healthy { version })
                                if version == self.config.expected_version =>
                            {
                                child.ready = true;
                                let pid = child.pid;
                                return Ok(StartOutcome::Ready {
                                    generation,
                                    pid,
                                    reused: false,
                                });
                            }
                            Ok(HealthProbe::Healthy { .. }) => {
                                return Err(ManagedServerError::new(
                                    ManagedServerErrorKind::Health,
                                    "local server health check returned a different version",
                                ));
                            }
                            Ok(HealthProbe::WrongService) => {
                                return Err(ManagedServerError::new(
                                    ManagedServerErrorKind::Health,
                                    "local server health check did not return the Anvil health contract",
                                ));
                            }
                            Err(ProbeError::NotListening) => {
                                ready_claimed = true;
                            }
                            Err(ProbeError::Timeout)
                                if probe_timeout < self.config.health_timeout
                                    || Instant::now() >= deadline =>
                            {
                                return Err(ManagedServerError::new(
                                    ManagedServerErrorKind::StartupTimeout,
                                    "local server did not pass the bounded health check before the startup timeout",
                                ));
                            }
                            Err(_) => {
                                return Err(ManagedServerError::new(
                                    ManagedServerErrorKind::Health,
                                    "local server health check failed with an unexpected response",
                                ));
                            }
                        }
                    }
                }
                Ok(WorkerInput::StreamLine { .. }) => {}
                Ok(WorkerInput::Shutdown { ack }) => {
                    return Ok(StartOutcome::Shutdown(ack));
                }
                // A duplicate start during an in-progress startup is ignored; the current
                // attempt still terminates at its bounded deadline.
                Ok(WorkerInput::Start) => {}
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ManagedServerError::new(
                        ManagedServerErrorKind::Internal,
                        "local server controller channel closed",
                    ));
                }
            }
        }
    }

    fn set_status(&self, status: ManagedServerStatus) {
        *self
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = status;
    }

    fn push_event(&self, event: ManagedServerEvent) {
        {
            let mut queue = self
                .events
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if queue.len() >= 128 {
                queue.pop_front();
            }
            queue.push_back(event);
        }
        self.waker.wake();
    }
}

fn generate_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{pid:x}{seq:04x}{nanos:x}")
}

fn parse_ready_line(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.split_whitespace();
    if parts.next()? != SERVER_READY_PREFIX {
        return None;
    }
    let token = parts.next()?;
    let version = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    Some((token, version))
}

fn wait_for_exit(child: &mut Child, budget: Duration) -> Option<std::process::ExitStatus> {
    let deadline = Instant::now() + budget;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() >= deadline => return None,
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => return None,
        }
    }
}

fn kill_child_bounded(child: &mut Child) {
    let _ = child.kill();
    let _ = wait_for_exit(child, FORCE_KILL_GRACE);
}

fn terminate_owned(child: &mut OwnedChild, config: &ManagedServerConfig, graceful: bool) {
    if graceful && let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(SERVER_SHUTDOWN_LINE.as_bytes());
        let _ = stdin.flush();
    }
    child.close_stdin();
    let budget = if graceful {
        config.shutdown_timeout
    } else {
        Duration::from_millis(200)
    };
    if wait_for_exit(&mut child.child, budget).is_none() {
        kill_child_bounded(&mut child.child);
    }
    child.detach_readers();
}

fn health_matches(config: &ManagedServerConfig) -> Result<bool, ProbeError> {
    match probe_health(&config.origin, config.health_timeout)? {
        HealthProbe::Healthy { version } => Ok(version == config.expected_version),
        HealthProbe::WrongService => Ok(false),
    }
}

#[derive(Debug)]
enum ProbeError {
    NotListening,
    Timeout,
    Io,
    Protocol,
}

enum HealthProbe {
    Healthy { version: String },
    WrongService,
}

fn remaining_until(deadline: Instant) -> Result<Duration, ProbeError> {
    let now = Instant::now();
    if now >= deadline {
        Err(ProbeError::Timeout)
    } else {
        Ok(deadline - now)
    }
}

fn probe_health(origin: &str, timeout: Duration) -> Result<HealthProbe, ProbeError> {
    let deadline = Instant::now() + timeout;
    let (host, port) = parse_loopback_origin(origin).map_err(|_| ProbeError::Protocol)?;
    let address = resolve_loopback(&host, port).ok_or(ProbeError::Protocol)?;
    let remaining = remaining_until(deadline)?;
    let connect_timeout = remaining.min(Duration::from_millis(500));
    let stream = TcpStream::connect_timeout(&address, connect_timeout)
        .map_err(|_| ProbeError::NotListening)?;
    let mut stream = stream;
    let host_header = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let request = format!(
        "GET /api/health HTTP/1.1\r\nHost: {host_header}\r\nAccept: application/json\r\nConnection: close\r\n\r\n"
    );
    let write_budget = remaining_until(deadline)?;
    stream
        .set_write_timeout(Some(write_budget))
        .map_err(map_io_probe_error)?;
    stream
        .write_all(request.as_bytes())
        .map_err(map_io_probe_error)?;
    stream.flush().map_err(map_io_probe_error)?;
    let mut response = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let read_budget = remaining_until(deadline)?;
        stream
            .set_read_timeout(Some(read_budget))
            .map_err(map_io_probe_error)?;
        match stream.read(&mut buffer) {
            Ok(0) => return Err(ProbeError::Protocol),
            Ok(count) => {
                response.extend_from_slice(&buffer[..count]);
                if response.len() > MAX_HTTP_RESPONSE_BYTES {
                    return Err(ProbeError::Protocol);
                }
                if let Some(total) = framed_response_len(&response)? {
                    if response.len() == total {
                        return parse_health_response(&response);
                    }
                    if response.len() > total {
                        return Err(ProbeError::Protocol);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(map_io_probe_error(error)),
        }
    }
}

fn map_io_probe_error(error: std::io::Error) -> ProbeError {
    match error.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => ProbeError::Timeout,
        std::io::ErrorKind::ConnectionRefused => ProbeError::NotListening,
        _ => ProbeError::Io,
    }
}

fn resolve_loopback(host: &str, port: u16) -> Option<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .ok()?
        .find(|address| address.ip().is_loopback())
}

struct HealthHead {
    status: u16,
    content_length: usize,
    content_type_json: bool,
}

fn parse_http_head(head: &str) -> Result<HealthHead, ProbeError> {
    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or(ProbeError::Protocol)?;
    let mut parts = status_line.split_whitespace();
    if !parts
        .next()
        .is_some_and(|value| value.starts_with("HTTP/1."))
    {
        return Err(ProbeError::Protocol);
    }
    let status = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or(ProbeError::Protocol)?;
    let mut content_length = None;
    let mut content_type_json = false;
    let mut has_transfer_encoding = false;
    for line in lines {
        let (name, value) = line.split_once(':').ok_or(ProbeError::Protocol)?;
        let name = name.trim();
        if name.is_empty() {
            return Err(ProbeError::Protocol);
        }
        let value = value.trim();
        match name.to_ascii_lowercase().as_str() {
            "content-length" => {
                if content_length.is_some()
                    || value.is_empty()
                    || !value.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return Err(ProbeError::Protocol);
                }
                let length = value.parse::<usize>().map_err(|_| ProbeError::Protocol)?;
                if length > MAX_HTTP_RESPONSE_BYTES {
                    return Err(ProbeError::Protocol);
                }
                content_length = Some(length);
            }
            "transfer-encoding" => has_transfer_encoding = true,
            "content-type" => {
                let media_type = value.split(';').next().unwrap_or("").trim();
                if media_type.eq_ignore_ascii_case("application/json") {
                    content_type_json = true;
                }
            }
            _ => {}
        }
    }
    if has_transfer_encoding {
        return Err(ProbeError::Protocol);
    }
    let content_length = content_length.ok_or(ProbeError::Protocol)?;
    Ok(HealthHead {
        status,
        content_length,
        content_type_json,
    })
}

fn header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

fn framed_response_len(response: &[u8]) -> Result<Option<usize>, ProbeError> {
    if response.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err(ProbeError::Protocol);
    }
    let Some(head_end) = header_end(response) else {
        return Ok(None);
    };
    let head_text = std::str::from_utf8(&response[..head_end]).map_err(|_| ProbeError::Protocol)?;
    let head = parse_http_head(head_text)?;
    let total = head_end
        .checked_add(4)
        .and_then(|value| value.checked_add(head.content_length))
        .ok_or(ProbeError::Protocol)?;
    if total > MAX_HTTP_RESPONSE_BYTES {
        return Err(ProbeError::Protocol);
    }
    Ok(Some(total))
}

fn parse_health_response(bytes: &[u8]) -> Result<HealthProbe, ProbeError> {
    if bytes.len() > MAX_HTTP_RESPONSE_BYTES {
        return Err(ProbeError::Protocol);
    }
    let head_end = header_end(bytes).ok_or(ProbeError::Protocol)?;
    let head_text = std::str::from_utf8(&bytes[..head_end]).map_err(|_| ProbeError::Protocol)?;
    let head = parse_http_head(head_text)?;
    let total = head_end
        .checked_add(4)
        .and_then(|value| value.checked_add(head.content_length))
        .ok_or(ProbeError::Protocol)?;
    if total != bytes.len() {
        return Err(ProbeError::Protocol);
    }
    if head.status != 200 {
        return Err(ProbeError::Protocol);
    }
    if !head.content_type_json {
        return Ok(HealthProbe::WrongService);
    }
    let body = std::str::from_utf8(&bytes[head_end + 4..]).map_err(|_| ProbeError::Protocol)?;
    match parse_health_body(body) {
        Some(version) => Ok(HealthProbe::Healthy {
            version: version.to_owned(),
        }),
        None => Ok(HealthProbe::WrongService),
    }
}

/// Strictly accepts the first-party compact health contract emitted by the Bun server:
/// `{"ok":true,"version":"<version>"}` with no extra keys, whitespace, nesting, escapes or
/// trailing bytes. Rejects malformed/nested impostor payloads.
fn parse_health_body(body: &str) -> Option<&str> {
    let rest = body.strip_prefix("{\"ok\":true,\"version\":\"")?;
    let version = rest.strip_suffix("\"}")?;
    if version.is_empty()
        || version.len() > 64
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+'))
    {
        return None;
    }
    Some(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;

    fn framed(body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .into_bytes()
    }

    #[test]
    fn health_contract_requires_exact_compact_json_and_complete_framing() {
        let healthy = framed("{\"ok\":true,\"version\":\"0.1.0\"}");
        assert!(matches!(
            parse_health_response(&healthy),
            Ok(HealthProbe::Healthy { version }) if version == "0.1.0"
        ));

        for body in [
            "{\"ok\":truegarbage,\"version\":\"0.1.0\"}",
            "{\"ok\":true,\"version\":\"0.1.0\",\"extra\":{}}",
            "{\"ok\":true,\"version\":\"0.1.0\",\"nested\":{\"ok\":true,\"version\":\"0.1.0\"}}",
            "{\"ok\":true, \"version\":\"0.1.0\"}",
            "{\"ok\":true,\"version\":\"0.1.0\"} ",
            "{\"ok\":false,\"version\":\"0.1.0\"}",
            "{\"ok\":true,\"version\":\"0.1.0\"",
        ] {
            let response = framed(body);
            match parse_health_response(&response) {
                Ok(HealthProbe::WrongService) => {}
                Ok(HealthProbe::Healthy { version }) => {
                    panic!("impostor body accepted as healthy {version}: {body:?}")
                }
                Err(error) => panic!(
                    "malformed JSON body must be rejected as wrong service, got {error:?}: {body:?}"
                ),
            }
        }

        let mut truncated = healthy.clone();
        truncated.pop();
        assert!(matches!(
            parse_health_response(&truncated),
            Err(ProbeError::Protocol)
        ));

        let missing_length = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true,\"version\":\"0.1.0\"}";
        assert!(matches!(
            parse_health_response(missing_length),
            Err(ProbeError::Protocol)
        ));

        let oversize =
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 999999\r\n\r\n";
        assert!(matches!(
            parse_health_response(oversize),
            Err(ProbeError::Protocol)
        ));

        let html = b"HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 18\r\n\r\n<html>wrong</html>";
        assert!(matches!(
            parse_health_response(html),
            Ok(HealthProbe::WrongService)
        ));

        let wrong_status = b"HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: 29\r\n\r\n{\"ok\":true,\"version\":\"0.1.0\"}";
        assert!(matches!(
            parse_health_response(wrong_status),
            Err(ProbeError::Protocol)
        ));

        assert_eq!(
            parse_ready_line("ANVIL_SERVER_READY token 0.1.0"),
            Some(("token", "0.1.0"))
        );
        assert_eq!(
            parse_ready_line("ANVIL_SERVER_READY token 0.1.0 extra"),
            None
        );
    }

    #[test]
    fn probe_health_enforces_absolute_deadline_on_trickling_response() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind trickle listener");
        let port = listener.local_addr().expect("local address").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let join = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut request = [0u8; 512];
                let _ = stream.read(&mut request);
                let body = b"{\"ok\":true,\"version\":\"0.1.0\"}";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.flush();
                let mut index = 0usize;
                while !stop_thread.load(Ordering::SeqCst) {
                    if index < body.len() {
                        let _ = stream.write_all(&body[index..index + 1]);
                        let _ = stream.flush();
                        index += 1;
                    }
                    thread::sleep(Duration::from_millis(60));
                }
            }
        });
        let started = Instant::now();
        let result = probe_health(
            &format!("http://127.0.0.1:{port}"),
            Duration::from_millis(250),
        );
        let elapsed = started.elapsed();
        stop.store(true, Ordering::SeqCst);
        let _ = join.join();
        match result {
            Err(ProbeError::Timeout) => {}
            Err(other) => panic!("expected timeout, got {other:?}"),
            Ok(_) => panic!("trickling response must not be accepted"),
        }
        assert!(
            elapsed >= Duration::from_millis(200),
            "deadline fired too early: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_millis(900),
            "trickle overran the absolute deadline: {elapsed:?}"
        );
    }

    #[test]
    fn probe_health_returns_on_complete_framed_response_without_waiting_for_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind framed listener");
        let port = listener.local_addr().expect("local address").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let join = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut request = [0u8; 512];
                let _ = stream.read(&mut request);
                let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 29\r\nConnection: keep-alive\r\n\r\n{\"ok\":true,\"version\":\"0.1.0\"}";
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
                while !stop_thread.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let started = Instant::now();
        let result = probe_health(&format!("http://127.0.0.1:{port}"), Duration::from_secs(2));
        let elapsed = started.elapsed();
        stop.store(true, Ordering::SeqCst);
        let _ = join.join();
        assert!(
            matches!(
                result,
                Ok(HealthProbe::Healthy { ref version }) if version == "0.1.0"
            ),
            "framed health response must be accepted without EOF"
        );
        assert!(
            elapsed < Duration::from_millis(700),
            "complete framed response waited for EOF: {elapsed:?}"
        );
    }
}
