use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anvil_client::ClientError;
use anvil_client::Health;
use anvil_client::protocol::api::{ModelCatalog, ThreadSummary};
use anvil_client::protocol::memory::Project;
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode, SettingsUi,
};
use anvil_desktop::drafts::{FileDraftRepository, load_drafts_file};
use anvil_desktop::preferences::{FilePreferencesRepository, Preferences, ThemePreference};
use anvil_desktop::server_process::{
    INSTALL_MARKER_FILE, ManagedServerClient, ManagedServerConfig, ManagedServerError,
    ManagedServerErrorKind, ManagedServerEvent, ManagedServerInstallation, ManagedServerPackage,
    ManagedServerStatus, ServerOwnership, ServerSource, discover_managed_server,
};
use anvil_desktop::views::dialogs::settings::SETTINGS_SERVER_ERROR_KEY;
use anvil_desktop::worker::{
    BackendMsg, BackendPayload, BackendReply, DEFAULT_SERVER_URL, FakeClock, RuntimeState,
    Transport, resolve_startup_plan, validate_server_origin,
};
use anvil_desktop::{app, scenes};
use rune::{CloseResponse, Env, Runtime};

static SERIAL: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn test_root(name: &str) -> PathBuf {
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let root = manifest_dir()
        .join("target")
        .join("test-data")
        .join("server-lifecycle")
        .join(format!("{name}-{}-{id}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("create isolated test directory under apps/desktop/target");
    root
}

fn fixture_script() -> PathBuf {
    manifest_dir()
        .join("tests")
        .join("fixtures")
        .join("server")
        .join("fake_server.ts")
}

fn fake_package() -> ManagedServerPackage {
    let script = fixture_script();
    assert!(script.is_file(), "fake server fixture missing");
    let root = script.parent().expect("fixture parent").to_path_buf();
    ManagedServerPackage::new(
        root.clone(),
        PathBuf::from("bun"),
        vec![OsString::from(script)],
        root.join("web"),
    )
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
    listener.local_addr().expect("ephemeral address").port()
}

fn read_log(log_path: &Path) -> String {
    fs::read_to_string(log_path).unwrap_or_default()
}

fn count_log(log: &str, needle: &str) -> usize {
    log.lines().filter(|line| line.contains(needle)).count()
}

fn log_index(log: &str, needle: &str) -> Option<usize> {
    log.lines().position(|line| line.contains(needle))
}

struct TestFixture {
    dir: PathBuf,
    port: u16,
    origin: String,
    log_path: PathBuf,
    config: ManagedServerConfig,
}

impl TestFixture {
    fn new(name: &str, mode: Option<&str>, extra: &[(&str, &str)]) -> Self {
        let dir = test_root(name);
        let port = free_port();
        let origin = format!("http://127.0.0.1:{port}");
        let log_path = dir.join("fake server.log");
        let app_data = dir.join("app data with spaces");
        let mut config = ManagedServerConfig::for_app_data(fake_package(), &origin, &app_data)
            .expect("managed config for fake fixture");
        config.startup_timeout = Duration::from_secs(5);
        config.health_timeout = Duration::from_millis(500);
        config.shutdown_timeout = Duration::from_secs(2);
        config.extra_env.push((
            "FAKE_SERVER_LOG".to_owned(),
            log_path.to_string_lossy().to_string(),
        ));
        if let Some(mode) = mode {
            config
                .extra_env
                .push(("FAKE_SERVER_MODE".to_owned(), mode.to_owned()));
        }
        for (key, value) in extra {
            config
                .extra_env
                .push(((*key).to_owned(), (*value).to_owned()));
        }
        Self {
            dir,
            port,
            origin,
            log_path,
            config,
        }
    }

    fn log(&self) -> String {
        read_log(&self.log_path)
    }

    fn data_root(&self) -> &Path {
        self.config.data_dir.as_path()
    }
}

fn http(port: u16, method: &str, path: &str, body: Option<&str>) -> std::io::Result<(u16, String)> {
    let address: SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .expect("loopback address");
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let body = body.unwrap_or("");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: */*\r\nConnection: close\r\n"
    );
    if method == "POST" || method == "PUT" || method == "PATCH" {
        request.push_str(&format!(
            "Content-Type: text/plain\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                response.extend_from_slice(&chunk[..count]);
                if let Some(head_end) = response.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let head = String::from_utf8_lossy(&response[..head_end]);
                    let content_length = head.lines().find_map(|line| {
                        let lower = line.to_ascii_lowercase();
                        lower
                            .strip_prefix("content-length:")
                            .and_then(|value| value.trim().parse::<usize>().ok())
                    });
                    if let Some(length) = content_length
                        && response.len() >= head_end + 4 + length
                    {
                        break;
                    }
                }
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock
                    || error.kind() == std::io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    let text = String::from_utf8_lossy(&response).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| std::io::Error::other("incomplete HTTP response"))?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::other("missing HTTP status"))?;
    Ok((status, body.to_owned()))
}

fn wait_health(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    is_healthy_now(port) || {
        while Instant::now() < deadline {
            if is_healthy_now(port) {
                return true;
            }
            thread::sleep(Duration::from_millis(10));
        }
        false
    }
}

fn is_healthy_now(port: u16) -> bool {
    matches!(
        http(port, "GET", "/api/health", None),
        Ok((200, body)) if body.contains("\"ok\":true") && body.contains("\"version\":\"0.1.0\"")
    )
}

fn wait_port_closed(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let address: SocketAddr = format!("127.0.0.1:{port}")
            .parse()
            .expect("loopback address");
        if TcpStream::connect_timeout(&address, Duration::from_millis(100)).is_err() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_event(
    client: &ManagedServerClient,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&ManagedServerEvent) -> bool,
) -> ManagedServerEvent {
    let deadline = Instant::now() + timeout;
    loop {
        for event in client.drain_events() {
            if predicate(&event) {
                return event;
            }
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {label}; status={:?}",
                client.status()
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn wait_ready(client: &ManagedServerClient, timeout: Duration) -> (u64, String, u32, bool) {
    match wait_for_event(client, timeout, "ready event", |event| {
        matches!(event, ManagedServerEvent::Ready { .. })
    }) {
        ManagedServerEvent::Ready {
            generation,
            origin,
            pid,
            ownership,
            reused,
        } => {
            assert_eq!(ownership, ServerOwnership::Spawned);
            (generation, origin, pid, reused)
        }
        _ => unreachable!(),
    }
}

fn wait_failed(client: &ManagedServerClient, timeout: Duration) -> (u64, ManagedServerError) {
    match wait_for_event(client, timeout, "failed event", |event| {
        matches!(event, ManagedServerEvent::Failed { .. })
    }) {
        ManagedServerEvent::Failed { generation, error } => (generation, error),
        _ => unreachable!(),
    }
}

fn wait_exited(client: &ManagedServerClient, timeout: Duration) -> (u64, String) {
    match wait_for_event(client, timeout, "exited event", |event| {
        matches!(event, ManagedServerEvent::Exited { .. })
    }) {
        ManagedServerEvent::Exited {
            generation,
            message,
        } => (generation, message),
        _ => unreachable!(),
    }
}

enum ListenerMode {
    HtmlWrongService,
    AnvilLikeHealthy,
}

struct FakeListener {
    port: u16,
    stop: Arc<AtomicBool>,
    hits: Arc<AtomicUsize>,
    request_lines: Arc<Mutex<Vec<String>>>,
    join: Option<JoinHandle<()>>,
}

impl FakeListener {
    fn start(mode: ListenerMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake listener");
        Self::from_listener(listener, mode)
    }

    fn start_on(port: u16, mode: ListenerMode) -> Self {
        let listener =
            TcpListener::bind(("127.0.0.1", port)).expect("bind replacement listener on port");
        Self::from_listener(listener, mode)
    }

    fn from_listener(listener: TcpListener, mode: ListenerMode) -> Self {
        let port = listener.local_addr().expect("fake listener address").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake listener");
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let request_lines = Arc::new(Mutex::new(Vec::new()));
        let stop_thread = Arc::clone(&stop);
        let hits_thread = Arc::clone(&hits);
        let request_lines_thread = Arc::clone(&request_lines);
        let join = thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                        let mut buffer = [0u8; 2048];
                        let count = stream.read(&mut buffer).unwrap_or(0);
                        if count > 0 {
                            let text = String::from_utf8_lossy(&buffer[..count]);
                            let first_line = text.lines().next().unwrap_or_default().to_owned();
                            request_lines_thread
                                .lock()
                                .unwrap_or_else(|error| error.into_inner())
                                .push(first_line);
                        }
                        hits_thread.fetch_add(1, Ordering::SeqCst);
                        let response = match mode {
                            ListenerMode::HtmlWrongService => {
                                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 18\r\nConnection: close\r\n\r\n<html>wrong</html>"
                            }
                            ListenerMode::AnvilLikeHealthy => {
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 29\r\nConnection: close\r\n\r\n{\"ok\":true,\"version\":\"0.1.0\"}"
                            }
                        };
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            stop,
            hits,
            request_lines,
            join: Some(join),
        }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }

    fn request_lines(&self) -> Vec<String> {
        self.request_lines
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl Drop for FakeListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

struct ExternalFake {
    child: Child,
    stdin: Option<ChildStdin>,
    port: u16,
    origin: String,
    log_path: PathBuf,
}

impl ExternalFake {
    fn start(name: &str) -> Self {
        let dir = test_root(name);
        let port = free_port();
        let origin = format!("http://127.0.0.1:{port}");
        let log_path = dir.join("external fake.log");
        let script = fixture_script();
        let mut child = Command::new("bun")
            .arg(&script)
            .env("ANVIL_HOST", "127.0.0.1")
            .env("ANVIL_PORT", port.to_string())
            .env("ANVIL_DB_PATH", dir.join("external.db"))
            .env("ANVIL_UPLOADS_DIR", dir.join("external uploads"))
            .env("ANVIL_SERVER_TOKEN", "external-token")
            .env("FAKE_SERVER_LOG", &log_path)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn standalone fake external server");
        let stdin = child.stdin.take();
        if !wait_health(port, Duration::from_secs(10)) {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "standalone fake server did not become healthy; log:\n{}",
                read_log(&log_path)
            );
        }
        Self {
            child,
            stdin,
            port,
            origin,
            log_path,
        }
    }

    fn log(&self) -> String {
        read_log(&self.log_path)
    }

    fn is_running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn stop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "shutdown");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(_) => return,
            }
        }
    }
}

impl Drop for ExternalFake {
    fn drop(&mut self) {
        self.stop();
    }
}

fn managed_app_state(fixture: &TestFixture) -> AppState {
    let mut state = AppState {
        scene: SceneMode::Workspace,
        ..AppState::default()
    };
    state.attach_managed_server_config(fixture.config.clone());
    state
}

fn pump_until(
    rt: &mut Runtime<AppState>,
    timeout: Duration,
    label: &str,
    mut predicate: impl FnMut(&Runtime<AppState>) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        rt.frame(1.0 / 60.0);
        if predicate(rt) {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {label}; connection={:?}, health={:?}, managed={:?}, startup_started={}, requests={}",
                rt.state.connection_status,
                rt.state.health_status,
                rt.state.managed_server.status(),
                rt.state.startup_started,
                rt.state.runtime.active_request_count(),
            );
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn connection_label(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some("topbar-connection"))
        .and_then(|element| element.label)
        .unwrap_or_default()
}

#[derive(Default)]
struct CountingTransport {
    calls: AtomicUsize,
}

impl std::fmt::Debug for CountingTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CountingTransport")
            .field("calls", &self.calls())
            .finish()
    }
}

impl CountingTransport {
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn hit(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl Transport for CountingTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.hit();
        Ok(Health {
            ok: true,
            version: "0.1.0".to_owned(),
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.hit();
        Ok(ModelCatalog {
            default_model_id: "auto".to_owned(),
            models: Vec::new(),
            skills: Vec::new(),
            quota: None,
        })
    }

    fn catalog_with_quota(&self) -> Result<ModelCatalog, ClientError> {
        self.catalog()
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.hit();
        Ok(Vec::new())
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.hit();
        Ok(Vec::new())
    }
}

fn write_package_files(install_dir: &Path) {
    for relative in [
        "server/runtime/bun.exe",
        "server/app/launcher.js",
        "server/app/index.js",
        "server/web/index.html",
    ] {
        let path = install_dir.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        fs::create_dir_all(path.parent().expect("package file parent"))
            .expect("create package dirs");
        fs::write(&path, b"fixture").expect("write package file");
    }
}

fn settings_error_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(SETTINGS_SERVER_ERROR_KEY))
        .and_then(|element| element.text)
        .unwrap_or_default()
}

#[test]
fn discovery_recognizes_packaged_layout_and_fails_closed_on_partial_package() {
    let _guard = serial();
    let root = test_root("discovery");

    let unbundled = root.join("unbundled");
    fs::create_dir_all(&unbundled).expect("unbundled dir");
    assert_eq!(
        discover_managed_server(&unbundled).expect("unbundled lookup"),
        None
    );

    let complete = root.join("complete install");
    let files = [
        "server/runtime/bun.exe",
        "server/app/launcher.js",
        "server/app/index.js",
        "server/web/index.html",
    ];
    for relative in files {
        let path = complete.join(relative.replace('/', std::path::MAIN_SEPARATOR_STR));
        fs::create_dir_all(path.parent().expect("parent")).expect("create package dirs");
        fs::write(&path, b"fixture").expect("write package file");
    }
    let package = discover_managed_server(&complete)
        .expect("complete package discovery")
        .expect("complete package present");
    assert_eq!(package.root, complete.join("server"));
    assert_eq!(
        package.program,
        complete.join("server").join("runtime").join("bun.exe")
    );
    assert_eq!(
        package.args,
        vec![
            complete
                .join("server")
                .join("app")
                .join("launcher.js")
                .into_os_string()
        ]
    );
    assert_eq!(package.web_dist, complete.join("server").join("web"));

    let partial = root.join("partial install");
    let partial_runtime = partial.join("server").join("runtime").join("bun.exe");
    fs::create_dir_all(partial_runtime.parent().expect("partial parent")).expect("partial dirs");
    fs::write(&partial_runtime, b"fixture").expect("partial file");
    let error = discover_managed_server(&partial).expect_err("partial package must fail closed");
    assert_eq!(error.kind, ManagedServerErrorKind::Discovery);
    assert!(
        error.message.contains("server/app/launcher.js"),
        "{}",
        error.message
    );
}

#[test]
fn startup_precedence_keeps_explicit_targets_external_and_prefers_managed_only_when_available() {
    let _guard = serial();
    let package = fake_package();
    let args = |values: &[&str]| {
        values
            .iter()
            .map(|value| (*value).to_owned())
            .collect::<Vec<_>>()
    };

    let cli = resolve_startup_plan(
        args(&["--server", "http://127.0.0.1:4110"]),
        Some("http://127.0.0.1:4120"),
        Some("http://127.0.0.1:4130"),
        Ok(Some(package.clone())),
    )
    .expect("CLI plan");
    assert_eq!(cli.server_url, "http://127.0.0.1:4110");
    assert_eq!(cli.source, ServerSource::Cli);
    assert!(cli.managed.is_none());

    let env = resolve_startup_plan(
        Vec::new(),
        Some("http://127.0.0.1:4120/"),
        Some("http://127.0.0.1:4130"),
        Ok(Some(package.clone())),
    )
    .expect("env plan");
    assert_eq!(env.server_url, "http://127.0.0.1:4120");
    assert_eq!(env.source, ServerSource::Environment);
    assert!(env.managed.is_none());

    let saved = resolve_startup_plan(
        Vec::new(),
        None,
        Some("http://127.0.0.1:4130"),
        Ok(Some(package.clone())),
    )
    .expect("saved external plan");
    assert_eq!(saved.server_url, "http://127.0.0.1:4130");
    assert_eq!(saved.source, ServerSource::SavedPreference);
    assert!(saved.managed.is_none());

    let managed = resolve_startup_plan(Vec::new(), None, None, Ok(Some(package.clone())))
        .expect("managed plan");
    assert_eq!(managed.server_url, DEFAULT_SERVER_URL);
    assert_eq!(managed.source, ServerSource::ManagedPackage);
    assert_eq!(managed.managed, Some(package.clone()));
    assert!(managed.managed_error.is_none());

    let development =
        resolve_startup_plan(Vec::new(), None, None, Ok(None)).expect("development default plan");
    assert_eq!(development.server_url, DEFAULT_SERVER_URL);
    assert_eq!(development.source, ServerSource::DevelopmentDefault);
    assert!(development.managed.is_none());

    let scene = resolve_startup_plan(
        args(&["--scene", "empty", "--tree", "tree.json"]),
        None,
        None,
        Ok(Some(package)),
    )
    .expect("scene plan ignores managed package");
    assert!(scene.deterministic);
    assert_eq!(scene.source, ServerSource::DevelopmentDefault);
    assert!(scene.managed.is_none());
    assert_eq!(
        scene.rune_args,
        args(&["--scene", "empty", "--tree", "tree.json"])
    );

    let broken = resolve_startup_plan(
        Vec::new(),
        None,
        None,
        Err(ManagedServerError::new(
            ManagedServerErrorKind::Discovery,
            "packaged local server is incomplete",
        )),
    )
    .expect("broken package still produces a startup plan");
    assert_eq!(broken.source, ServerSource::ManagedPackage);
    assert!(broken.managed.is_none());
    assert_eq!(
        broken.managed_error.as_deref(),
        Some("packaged local server is incomplete")
    );

    assert!(
        resolve_startup_plan(
            args(&["--server", "https://127.0.0.1:4110"]),
            None,
            None,
            Ok(None),
        )
        .is_err()
    );
}

#[test]
fn supervisor_reuses_live_child_configures_paths_with_spaces_and_shuts_down_cleanly() {
    let _guard = serial();
    let fixture = TestFixture::new("reuse spaces", None, &[]);
    assert!(fixture.data_root().to_string_lossy().contains(' '));
    let client = ManagedServerClient::new(fixture.config.clone());
    client.start();
    let (generation, origin, pid, reused) = wait_ready(&client, Duration::from_secs(10));
    assert!(!reused);
    assert_eq!(generation, 1);
    assert_eq!(origin, fixture.origin);
    assert!(pid > 0);
    assert!(fixture.config.db_path.is_file());
    assert!(fixture.config.uploads_dir.join(".fake-ready").is_file());
    assert!(
        fixture
            .config
            .db_path
            .starts_with(fixture.config.data_dir.as_path())
    );
    assert_eq!(count_log(&fixture.log(), "spawn "), 1);

    let (status, body) = http(fixture.port, "GET", "/api/health", None).expect("health request");
    assert_eq!(status, 200);
    assert!(body.contains("\"ok\":true"));
    assert!(body.contains("\"version\":\"0.1.0\""));

    client.request_start();
    let (reused_generation, reused_origin, reused_pid, reused_flag) =
        wait_ready(&client, Duration::from_secs(5));
    assert!(reused_flag);
    assert_eq!(reused_generation, generation);
    assert_eq!(reused_origin, origin);
    assert_eq!(reused_pid, pid);
    assert_eq!(count_log(&fixture.log(), "spawn "), 1);
    assert!(matches!(
        client.status(),
        ManagedServerStatus::Ready { reused: true, .. }
    ));

    let started = Instant::now();
    client.shutdown_blocking();
    assert!(started.elapsed() < Duration::from_secs(2));
    let log = fixture.log();
    assert!(log.contains("shutdown"), "{log}");
    assert!(log.contains("stopped"), "{log}");
    assert_eq!(count_log(&log, "spawn "), 1);
    assert!(
        wait_port_closed(fixture.port, Duration::from_secs(2)),
        "owned child must terminate on shutdown"
    );
    assert_eq!(
        client.status(),
        ManagedServerStatus::Stopped { generation: 1 }
    );
}

#[test]
fn supervisor_fails_closed_on_wrong_services_and_preserves_unrelated_listeners() {
    let _guard = serial();

    let wrong_listener = FakeListener::start(ListenerMode::HtmlWrongService);
    let wrong_fixture = TestFixture::new("wrong listener", None, &[]);
    let mut wrong_config = wrong_fixture.config.clone();
    wrong_config.origin = format!("http://127.0.0.1:{}", wrong_listener.port);
    let mut refreshed =
        ManagedServerConfig::for_app_data(fake_package(), &wrong_config.origin, &wrong_fixture.dir)
            .expect("config for wrong listener");
    refreshed.startup_timeout = Duration::from_secs(2);
    refreshed.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(refreshed);
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::WrongService,
        "{}",
        error.message
    );
    assert!(wrong_listener.hits() >= 1);
    assert!(!wrong_fixture.log_path.exists());
    assert!(matches!(
        http(wrong_listener.port, "GET", "/api/health", None),
        Ok((200, body)) if body.contains("wrong")
    ));
    drop(client);
    assert!(matches!(
        http(wrong_listener.port, "GET", "/api/health", None),
        Ok((200, _))
    ));
    drop(wrong_listener);

    let healthy_listener = FakeListener::start(ListenerMode::AnvilLikeHealthy);
    let healthy_fixture = TestFixture::new("port conflict", None, &[]);
    let origin = format!("http://127.0.0.1:{}", healthy_listener.port);
    let dir = test_root("port conflict config");
    let mut config = ManagedServerConfig::for_app_data(fake_package(), &origin, &dir)
        .expect("config for occupied port");
    config.startup_timeout = Duration::from_secs(2);
    config.health_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(config);
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::PortConflict,
        "{}",
        error.message
    );
    assert!(!healthy_fixture.log_path.exists());
    assert!(healthy_listener.hits() >= 1);
    drop(client);
    assert!(
        matches!(
            http(healthy_listener.port, "GET", "/api/health", None),
            Ok((200, body)) if body.contains("\"ok\":true")
        ),
        "unrelated listener must survive failed managed startup"
    );
}

#[test]
fn supervisor_rejects_unverified_identity_and_wrong_health_payloads() {
    let _guard = serial();
    let cases = [
        ("wrong_ready_token", ManagedServerErrorKind::Identity),
        ("wrong_ready_version", ManagedServerErrorKind::Identity),
        ("wrong_health_version", ManagedServerErrorKind::Health),
        ("wrong_health_payload", ManagedServerErrorKind::Health),
    ];
    for (index, (mode, expected_kind)) in cases.into_iter().enumerate() {
        let mut fixture = TestFixture::new(&format!("identity {index}"), Some(mode), &[]);
        fixture.config.startup_timeout = Duration::from_millis(800);
        fixture.config.shutdown_timeout = Duration::from_millis(300);
        let client = ManagedServerClient::new(fixture.config.clone());
        client.start();
        let (_, error) = wait_failed(&client, Duration::from_secs(5));
        assert_eq!(error.kind, expected_kind, "mode={mode}: {}", error.message);
        assert!(
            !error.message.contains("ANVIL_SERVER_READY"),
            "error must not echo readiness tokens: {}",
            error.message
        );
        assert!(matches!(
            client.status(),
            ManagedServerStatus::Failed { .. }
        ));
        assert!(
            wait_port_closed(fixture.port, Duration::from_secs(2)),
            "failed child mode={mode} must be terminated"
        );
        client.shutdown_blocking();
    }
}

#[test]
fn supervisor_bounds_startup_timeout_and_cleans_owned_child() {
    let _guard = serial();
    let mut fixture = TestFixture::new("startup timeout", Some("hang_start"), &[]);
    fixture.config.startup_timeout = Duration::from_millis(300);
    fixture.config.shutdown_timeout = Duration::from_millis(200);
    let client = ManagedServerClient::new(fixture.config.clone());
    let started = Instant::now();
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    let elapsed = started.elapsed();
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::StartupTimeout,
        "{}",
        error.message
    );
    assert!(
        elapsed >= Duration::from_millis(250),
        "timeout fired too early: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "timeout was not bounded: {elapsed:?}"
    );
    assert_eq!(count_log(&fixture.log(), "spawn "), 1);
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
    client.shutdown_blocking();

    // A fresh supervisor can claim the same port after cleanup, proving the timed-out child is
    // gone rather than still holding the listener.
    let retry_dir = test_root("startup timeout recovery");
    let origin = format!("http://127.0.0.1:{}", fixture.port);
    let mut config = ManagedServerConfig::for_app_data(fake_package(), &origin, &retry_dir)
        .expect("config reused port");
    config.startup_timeout = Duration::from_secs(5);
    config.shutdown_timeout = Duration::from_millis(500);
    let client = ManagedServerClient::new(config);
    client.start();
    let (_, _, _, reused) = wait_ready(&client, Duration::from_secs(10));
    assert!(!reused);
    client.shutdown_blocking();
}

#[test]
fn supervisor_handles_crash_restart_and_preserves_server_data_across_processes() {
    let _guard = serial();
    let fixture = TestFixture::new("crash restart data", None, &[]);
    let client = ManagedServerClient::new(fixture.config.clone());
    client.start();
    let (first_generation, _, first_pid, _) = wait_ready(&client, Duration::from_secs(10));

    let (status, body) = http(
        fixture.port,
        "POST",
        "/api/test/data",
        Some("persisted across crash and restart"),
    )
    .expect("persist data");
    assert_eq!(status, 200);
    assert!(body.contains("\"saved\":true"));
    let (status, body) = http(fixture.port, "GET", "/api/test/data", None).expect("read data");
    assert_eq!(status, 200);
    assert!(body.contains("persisted across crash and restart"));

    let (status, _) = http(fixture.port, "GET", "/api/test/crash", None).expect("crash child");
    assert_eq!(status, 200);
    let (crashed_generation, message) = wait_exited(&client, Duration::from_secs(5));
    assert_eq!(crashed_generation, first_generation);
    assert!(message.contains("exited unexpectedly"), "{message}");
    assert!(
        client.drain_events().is_empty(),
        "no automatic restart event should arrive without an explicit retry"
    );
    assert!(matches!(
        client.status(),
        ManagedServerStatus::Crashed { generation, .. } if generation == first_generation
    ));
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
    assert_eq!(count_log(&fixture.log(), "spawn "), 1);

    client.request_start();
    let (second_generation, _, second_pid, reused) = wait_ready(&client, Duration::from_secs(10));
    assert!(!reused);
    assert!(second_generation > first_generation);
    assert_ne!(second_pid, first_pid);
    assert_eq!(count_log(&fixture.log(), "spawn "), 2);

    let (status, body) = http(fixture.port, "GET", "/api/test/data", None).expect("read restarted");
    assert_eq!(status, 200);
    assert!(
        body.contains("persisted across crash and restart"),
        "server data must survive process restart: {body}"
    );
    assert!(
        fs::metadata(&fixture.config.db_path)
            .expect("db file metadata")
            .len()
            > 0
    );
    assert!(fixture.config.db_path.to_string_lossy().contains(' '));

    client.shutdown_blocking();
    let log = fixture.log();
    assert!(log.contains("stopped"), "{log}");
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
}

#[test]
fn supervisor_forces_only_owned_child_after_shutdown_timeout_and_drop_stops_child() {
    let _guard = serial();
    let mut fixture = TestFixture::new("forced shutdown", Some("ignore_shutdown"), &[]);
    fixture.config.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(fixture.config.clone());
    client.start();
    wait_ready(&client, Duration::from_secs(10));
    let started = Instant::now();
    client.shutdown_blocking();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(250),
        "graceful budget should be respected: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "forced termination must stay bounded: {elapsed:?}"
    );
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
    let log = fixture.log();
    assert!(
        !log.contains("stopped"),
        "ignore_shutdown child was force terminated, not gracefully stopped:\n{log}"
    );

    // Dropping the client (without an explicit shutdown call) must still terminate an owned child.
    let drop_fixture = TestFixture::new("drop shutdown", None, &[]);
    let client = ManagedServerClient::new(drop_fixture.config.clone());
    client.start();
    wait_ready(&client, Duration::from_secs(10));
    drop(client);
    assert!(wait_port_closed(drop_fixture.port, Duration::from_secs(2)));
    let log = drop_fixture.log();
    assert!(
        log.contains("stdin-eof") || log.contains("shutdown"),
        "{log}"
    );
}

#[test]
fn app_managed_startup_waits_for_ready_without_blocking_or_sending_user_requests() {
    let _guard = serial();
    let mut fixture = TestFixture::new(
        "app managed startup",
        Some("slow_ready"),
        &[("FAKE_SERVER_DELAY_MS", "900")],
    );
    fixture.config.startup_timeout = Duration::from_secs(5);
    fixture.config.health_timeout = Duration::from_millis(500);
    fixture.config.shutdown_timeout = Duration::from_secs(2);
    let state = managed_app_state(&fixture);
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));

    let first_frame = Instant::now();
    rt.frame(0.0);
    assert!(
        first_frame.elapsed() < Duration::from_millis(550),
        "initial frame must not block on the delayed server startup: {:?}",
        first_frame.elapsed()
    );
    assert!(rt.state.managed_active);
    assert!(!rt.state.managed_ready);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    assert!(
        rt.state.managed_server.is_configured(),
        "managed client remains configured during startup"
    );

    let starting = Instant::now();
    while starting.elapsed() < Duration::from_millis(220) {
        let frame_start = Instant::now();
        rt.frame(1.0 / 60.0);
        assert!(
            frame_start.elapsed() < Duration::from_millis(500),
            "UI frames must stay responsive while the child starts"
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !rt.state.managed_ready,
        "child is still delayed and must not be treated as ready"
    );
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    assert!(
        rt.state.runtime.server_url().is_none(),
        "runtime must not attach to the managed origin before readiness"
    );
    assert!(!rt.state.startup_started);
    let during_startup = fixture.log();
    assert!(during_startup.contains("spawn "), "{during_startup}");
    assert!(
        !during_startup.contains("/api/models")
            && !during_startup.contains("/api/projects")
            && !during_startup.contains("/api/threads"),
        "no user-facing requests may be sent before readiness:\n{during_startup}"
    );
    assert!(
        connection_label(&rt).starts_with("Connection: Connecting"),
        "label={:?}",
        connection_label(&rt)
    );

    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed server connected",
        |rt| {
            rt.state.managed_ready
                && rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
        },
    );
    assert_eq!(rt.state.managed_generation, 1);
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(
        rt.state.managed_origin.as_deref(),
        Some(fixture.origin.as_str())
    );
    assert!(rt.state.startup_started);
    assert_eq!(rt.state.runtime.generation(), 1);
    assert!(matches!(
        rt.state.managed_server.status(),
        ManagedServerStatus::Ready {
            generation: 1,
            ownership: ServerOwnership::Spawned,
            reused: false,
            ..
        }
    ));
    let log = fixture.log();
    let ready_index = log_index(&log, "ready pid=").expect("fake server ready log");
    let first_user_request = log_index(&log, "request GET /api/models")
        .or_else(|| log_index(&log, "request GET /api/health"))
        .expect("post-ready request");
    assert!(
        ready_index < first_user_request,
        "user-facing requests must follow readiness marker:\n{log}"
    );
    let label = connection_label(&rt);
    assert!(label.starts_with("Connection: Connected"), "{label}");
    assert!(rt.state.runtime.next_deadline().is_none());
    let requests_after_connect = count_log(&fixture.log(), "request ");
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        count_log(&fixture.log(), "request "),
        requests_after_connect,
        "idle app must not poll the managed server"
    );

    assert_eq!(rt.request_close(), CloseResponse::Close);
    let log = fixture.log();
    assert!(log.contains("shutdown"), "{log}");
    assert!(log.contains("stopped"), "{log}");
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
}

#[test]
fn app_managed_failure_surfaces_error_without_requests_and_retry_recovers_with_generation_guard() {
    let _guard = serial();
    let fixture = TestFixture::new("app managed fail once", None, &[]);
    let fail_once = fixture.dir.join("fail-once.marker");
    let mut config = fixture.config.clone();
    config.extra_env.push((
        "FAKE_SERVER_FAIL_ONCE".to_owned(),
        fail_once.to_string_lossy().to_string(),
    ));
    let mut state = AppState {
        scene: SceneMode::Workspace,
        ..AppState::default()
    };
    state.attach_managed_server_config(config);
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(8),
        "managed startup failure surfaced",
        |rt| matches!(rt.state.connection_status, ConnectionStatus::Error(_)),
    );
    assert_eq!(rt.state.managed_generation, 1);
    assert!(!rt.state.managed_ready);
    assert!(
        rt.state.runtime.server_url().is_none(),
        "failed startup must not attach runtime or dispatch requests"
    );
    assert!(!rt.state.startup_started);
    assert!(matches!(rt.state.health_status, LoadState::Failed(_)));
    assert!(connection_label(&rt).starts_with("Connection: Error"));
    let log = fixture.log();
    assert_eq!(count_log(&log, "spawn "), 1);
    assert!(!log.contains("/api/models"), "{log}");
    assert!(!log.contains("/api/threads"), "{log}");
    assert_eq!(
        rt.state.managed_server.status(),
        ManagedServerStatus::Failed {
            generation: 1,
            message: rt
                .state
                .last_error
                .as_ref()
                .map(|error| error.message.clone())
                .unwrap_or_default(),
        }
    );

    assert!(rt.state.retry());
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "retry connected after managed startup failure",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
        },
    );
    assert_eq!(rt.state.managed_generation, 2);
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(count_log(&fixture.log(), "spawn "), 2);
    assert!(rt.state.managed_ready);

    // Stale failure/exit/ready events from generation 1 must be rejected without mutating state.
    assert!(
        !rt.state
            .apply_managed_server_event(ManagedServerEvent::Failed {
                generation: 1,
                error: ManagedServerError::new(
                    ManagedServerErrorKind::Spawn,
                    "stale generation failure",
                ),
            })
    );
    assert!(
        !rt.state
            .apply_managed_server_event(ManagedServerEvent::Exited {
                generation: 1,
                message: "stale generation exit".to_owned(),
            })
    );
    assert!(
        !rt.state
            .apply_managed_server_event(ManagedServerEvent::Ready {
                generation: 1,
                origin: "http://127.0.0.1:4999".to_owned(),
                pid: 1,
                ownership: ServerOwnership::Spawned,
                reused: false,
            })
    );
    assert_eq!(rt.state.managed_generation, 2);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(
        rt.state.managed_origin.as_deref(),
        Some(fixture.origin.as_str())
    );

    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
}

#[test]
fn app_managed_crash_marks_error_and_explicit_retry_restarts_with_stale_generation_protection() {
    let _guard = serial();
    let fixture = TestFixture::new("app managed crash retry", None, &[]);
    let data_root = fixture.dir.join("app data with spaces");
    let drafts_path = data_root.join("drafts.v1");
    let prefs_path = data_root.join("preferences.v1");
    let mut state = managed_app_state(&fixture);
    state.attach_draft_repository(Arc::new(FileDraftRepository::new(drafts_path.clone())));
    state.attach_preferences_loaded(
        Arc::new(FilePreferencesRepository::new(prefs_path.clone())),
        Default::default(),
        None,
    );
    state.set_draft_text("draft survives managed restart");
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed connected before crash",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
        },
    );
    // Flush the draft through the off-thread writer while still connected.
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "draft persisted before crash",
        |_| {
            load_drafts_file(&drafts_path)
                .values()
                .any(|value| value == "draft survives managed restart")
        },
    );
    let (status, _) = http(
        fixture.port,
        "POST",
        "/api/test/data",
        Some("value-before-crash"),
    )
    .expect("seed data");
    assert_eq!(status, 200);

    let (status, _) = http(fixture.port, "GET", "/api/test/crash", None).expect("crash server");
    assert_eq!(status, 200);
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "crash surfaced as connection error",
        |rt| {
            matches!(rt.state.connection_status, ConnectionStatus::Error(_))
                && !rt.state.managed_ready
        },
    );
    assert_eq!(rt.state.managed_generation, 1);
    assert!(rt.state.last_error.is_some());
    assert!(connection_label(&rt).starts_with("Connection: Error"));
    assert_eq!(count_log(&fixture.log(), "spawn "), 1);
    for _ in 0..8 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        count_log(&fixture.log(), "spawn "),
        1,
        "crash must wait for explicit retry rather than spawning behind the UI's back"
    );

    assert!(rt.state.retry());
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed reconnected after retry",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.managed_ready
        },
    );
    assert_eq!(rt.state.managed_generation, 2);
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(count_log(&fixture.log(), "spawn "), 2);
    let (status, body) = http(fixture.port, "GET", "/api/test/data", None).expect("read data");
    assert_eq!(status, 200);
    assert!(body.contains("value-before-crash"), "{body}");
    assert!(
        load_drafts_file(&drafts_path)
            .values()
            .any(|value| value == "draft survives managed restart"),
        "drafts must survive managed server crash/restart"
    );

    assert!(
        !rt.state
            .apply_managed_server_event(ManagedServerEvent::Exited {
                generation: 1,
                message: "stale crash".to_owned(),
            })
    );
    assert!(
        !rt.state
            .apply_managed_server_event(ManagedServerEvent::Failed {
                generation: 1,
                error: ManagedServerError::new(ManagedServerErrorKind::Internal, "stale"),
            })
    );
    assert_eq!(rt.state.managed_generation, 2);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);

    assert_eq!(rt.request_close(), CloseResponse::Close);
    let log = fixture.log();
    assert!(log.contains("shutdown"), "{log}");
    assert!(log.contains("stopped"), "{log}");
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
}

#[test]
fn app_explicit_external_server_is_attached_not_owned_and_survives_exit() {
    let _guard = serial();
    let mut external = ExternalFake::start("external attached");
    let port = external.port;
    let origin = external.origin.clone();
    let mut state = AppState {
        scene: SceneMode::Workspace,
        managed_installation: ManagedServerInstallation::Installed(fake_package()),
        ..AppState::default()
    };
    state
        .runtime
        .connect(&origin)
        .expect("connect explicit external origin");
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "external server connected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
        },
    );
    assert!(!rt.state.managed_active);
    assert!(!rt.state.managed_server.is_configured());
    assert_eq!(rt.state.runtime.server_url(), Some(origin.as_str()));
    assert!(external.is_running());

    assert_eq!(rt.request_close(), CloseResponse::Close);
    drop(rt);
    assert!(
        external.is_running(),
        "explicit external server must not be terminated on exit"
    );
    assert!(
        matches!(http(port, "GET", "/api/health", None), Ok((200, body)) if body.contains("\"ok\":true")),
        "external server must remain reachable after app exit"
    );
    let log = external.log();
    assert!(!log.contains("shutdown"), "{log}");
    assert_eq!(count_log(&log, "spawn "), 1);
    external.stop();
    assert!(wait_port_closed(port, Duration::from_secs(2)));
}

#[test]
fn app_scene_isolation_and_unbundled_default_make_no_managed_spawn_or_changes() {
    let _guard = serial();
    let fixture = TestFixture::new("scene isolation", None, &[]);
    let package = fake_package();
    let scene_plan = resolve_startup_plan(
        vec!["--scene".to_owned(), "empty".to_owned()],
        None,
        None,
        Ok(Some(package)),
    )
    .expect("scene plan");
    assert!(scene_plan.deterministic);
    assert!(scene_plan.managed.is_none());
    assert_eq!(scene_plan.source, ServerSource::DevelopmentDefault);

    let mut scene_state = AppState::default();
    scenes::empty(&mut scene_state);
    assert!(!scene_state.managed_active);
    assert!(!scene_state.managed_server.is_configured());
    let mut rt = app()
        .with_state(scene_state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert!(!fixture.log_path.exists());
    assert_eq!(
        validate_server_origin(&fixture.origin).expect("valid loopback origin"),
        fixture.origin
    );
}

#[test]
fn app_switch_to_external_then_reset_preference_returns_to_managed_package() {
    let _guard = serial();
    let fixture = TestFixture::new("app managed switch reset", None, &[]);
    let mut external = ExternalFake::start("external switch target");
    let external_origin = external.origin.clone();
    let mut state = managed_app_state(&fixture);
    state.managed_installation = ManagedServerInstallation::Installed(fake_package());
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed connected before switch",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
        },
    );

    assert!(rt.state.switch_server(&external_origin));
    assert!(!rt.state.managed_active);
    assert_eq!(
        rt.state.preferences.server_url.as_deref(),
        Some(external_origin.as_str())
    );
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "external target connected after switch",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert_eq!(
        rt.state.runtime.server_url(),
        Some(external_origin.as_str())
    );
    assert!(rt.state.managed_server.is_configured());
    assert!(external.is_running());

    assert!(rt.state.reset_server_preference());
    assert!(rt.state.managed_active);
    assert_eq!(rt.state.preferences.server_url, None);
    assert_eq!(
        rt.state.runtime.server_url(),
        Some(external_origin.as_str()),
        "reset must not reconnect until managed readiness is verified"
    );
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed target reconnected after reset preference",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.managed_ready
        },
    );
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(
        count_log(&fixture.log(), "spawn "),
        1,
        "reset must reuse the live owned child"
    );
    assert!(external.is_running());
    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
    assert!(external.is_running());
    external.stop();
}

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn set(vars: &[(&'static str, &str)]) -> Self {
        let mut saved = Vec::new();
        for (key, value) in vars {
            saved.push((*key, std::env::var_os(key)));
            // SAFETY: all server_lifecycle tests holding SERIAL run serially in this test binary,
            // and every EnvGuard restores the previous process environment on drop.
            unsafe { std::env::set_var(key, value) };
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, value) in self.saved.drain(..) {
            // SAFETY: see EnvGuard::set; this restores the pre-test environment.
            unsafe {
                match value {
                    Some(value) => std::env::set_var(key, value),
                    None => std::env::remove_var(key),
                }
            }
        }
    }
}

fn wait_log_contains(fixture: &TestFixture, needle: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if fixture.log().contains(needle) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn supervisor_rejects_malformed_health_and_bounds_slow_drip_health() {
    let _guard = serial();

    let mut malformed = TestFixture::new("malformed health", Some("malformed_health_payload"), &[]);
    malformed.config.startup_timeout = Duration::from_secs(2);
    malformed.config.health_timeout = Duration::from_millis(400);
    malformed.config.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(malformed.config.clone());
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Health,
        "{}",
        error.message
    );
    assert!(
        wait_port_closed(malformed.port, Duration::from_secs(2)),
        "malformed health payload child must be terminated"
    );
    client.shutdown_blocking();

    let mut drip = TestFixture::new("slow drip health timeout", Some("slow_drip_health"), &[]);
    drip.config.startup_timeout = Duration::from_secs(5);
    drip.config.health_timeout = Duration::from_millis(250);
    drip.config.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(drip.config.clone());
    let started = Instant::now();
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    let elapsed = started.elapsed();
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Health,
        "{}",
        error.message
    );
    assert!(
        elapsed < Duration::from_millis(1600),
        "trickling health response overran its bounded probe: {elapsed:?}"
    );
    assert!(wait_port_closed(drip.port, Duration::from_secs(2)));
    client.shutdown_blocking();

    let mut remaining =
        TestFixture::new("slow drip startup remaining", Some("slow_drip_health"), &[]);
    remaining.config.startup_timeout = Duration::from_millis(400);
    remaining.config.health_timeout = Duration::from_secs(5);
    remaining.config.shutdown_timeout = Duration::from_millis(200);
    let client = ManagedServerClient::new(remaining.config.clone());
    let started = Instant::now();
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    let elapsed = started.elapsed();
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::StartupTimeout,
        "{}",
        error.message
    );
    assert!(
        elapsed < Duration::from_millis(1600),
        "health probe must use remaining startup time: {elapsed:?}"
    );
    assert!(wait_port_closed(remaining.port, Duration::from_secs(2)));
    client.shutdown_blocking();
}

#[test]
fn supervisor_detects_delayed_crash_after_stdout_close_and_held_inherited_pipe() {
    let _guard = serial();

    let mut early = TestFixture::new("early stdout close", Some("early_stdout_close"), &[]);
    early.config.startup_timeout = Duration::from_secs(5);
    early.config.shutdown_timeout = Duration::from_millis(400);
    let client = ManagedServerClient::new(early.config.clone());
    client.start();
    let (generation, _, _, _) = wait_ready(&client, Duration::from_secs(10));
    let ready_at = Instant::now();
    let (exited_generation, message) = wait_exited(&client, Duration::from_secs(4));
    assert_eq!(exited_generation, generation);
    assert!(message.contains("exited unexpectedly"), "{message}");
    assert!(
        ready_at.elapsed() < Duration::from_secs(3),
        "delayed crash after stdout close must be detected: {:?}",
        ready_at.elapsed()
    );
    assert!(early.log().contains("delayed-crash"), "{}", early.log());
    assert!(wait_port_closed(early.port, Duration::from_secs(2)));
    let shutdown_started = Instant::now();
    client.shutdown_blocking();
    assert!(shutdown_started.elapsed() < Duration::from_millis(500));

    let mut held = TestFixture::new(
        "crash with held pipe",
        Some("crash_with_held_pipe"),
        &[("FAKE_SERVER_HOLDER_MS", "1200")],
    );
    held.config.startup_timeout = Duration::from_secs(5);
    held.config.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(held.config.clone());
    client.start();
    let (generation, _, _, _) = wait_ready(&client, Duration::from_secs(10));
    let ready_at = Instant::now();
    let (exited_generation, message) = wait_exited(&client, Duration::from_secs(4));
    assert_eq!(exited_generation, generation);
    assert!(message.contains("exited unexpectedly"), "{message}");
    assert!(
        ready_at.elapsed() < Duration::from_millis(1000),
        "crash must be detected while a descendant holds inherited pipes: {:?}",
        ready_at.elapsed()
    );
    assert!(
        held.log().contains("crash-with-held-pipe"),
        "{}",
        held.log()
    );
    assert!(wait_port_closed(held.port, Duration::from_secs(2)));
    let shutdown_started = Instant::now();
    client.shutdown_blocking();
    assert!(shutdown_started.elapsed() < Duration::from_millis(400));
    assert!(
        wait_log_contains(&held, "holder-exit", Duration::from_secs(3)),
        "bounded fixture holder should exit cleanly: {}",
        held.log()
    );
}

#[test]
fn supervisor_shutdown_stays_bounded_when_descendant_holds_inherited_pipes() {
    let _guard = serial();
    let mut fixture = TestFixture::new(
        "shutdown with held pipe",
        Some("ignore_shutdown_held_pipe"),
        &[("FAKE_SERVER_HOLDER_MS", "1200")],
    );
    fixture.config.startup_timeout = Duration::from_secs(5);
    fixture.config.shutdown_timeout = Duration::from_millis(250);
    let client = ManagedServerClient::new(fixture.config.clone());
    client.start();
    wait_ready(&client, Duration::from_secs(10));
    assert!(fixture.log().contains("holder pid="), "{}", fixture.log());
    let started = Instant::now();
    client.shutdown_blocking();
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(200),
        "graceful shutdown budget should be respected: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(900),
        "shutdown join must stay bounded when a descendant holds pipes: {elapsed:?}"
    );
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
    assert!(
        wait_log_contains(&fixture, "holder-exit", Duration::from_secs(3)),
        "bounded fixture holder should exit cleanly: {}",
        fixture.log()
    );
}

#[test]
fn supervisor_child_errors_do_not_forward_stdout_or_stderr_secrets() {
    let _guard = serial();
    let marker = "SECRET-CHILD-MARKER-1103";

    let mut startup = TestFixture::new(
        "secret startup failure",
        Some("crash_on_start"),
        &[("FAKE_SERVER_SECRET_MARKER", marker)],
    );
    startup.config.startup_timeout = Duration::from_secs(2);
    startup.config.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(startup.config.clone());
    client.start();
    let (_, error) = wait_failed(&client, Duration::from_secs(5));
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Spawn,
        "{}",
        error.message
    );
    assert!(
        !error.message.contains(marker),
        "startup error leaked child output: {}",
        error.message
    );
    if let ManagedServerStatus::Failed { message, .. } = client.status() {
        assert!(
            !message.contains(marker),
            "status leaked child output: {message}"
        );
    }
    client.shutdown_blocking();

    let mut crash = TestFixture::new(
        "secret crash",
        None,
        &[("FAKE_SERVER_SECRET_MARKER", marker)],
    );
    crash.config.startup_timeout = Duration::from_secs(5);
    crash.config.shutdown_timeout = Duration::from_millis(300);
    let client = ManagedServerClient::new(crash.config.clone());
    client.start();
    wait_ready(&client, Duration::from_secs(10));
    let (status, _) = http(crash.port, "GET", "/api/test/crash", None).expect("crash child");
    assert_eq!(status, 200);
    let (_, message) = wait_exited(&client, Duration::from_secs(5));
    assert!(message.contains("exited unexpectedly"), "{message}");
    assert!(
        !message.contains(marker),
        "crash error leaked child output: {message}"
    );
    if let ManagedServerStatus::Crashed { message, .. } = client.status() {
        assert!(
            !message.contains(marker),
            "crash status leaked child output: {message}"
        );
    }
    client.shutdown_blocking();
}

#[test]
fn app_external_first_reset_wires_waker_blocks_external_dispatch_and_connects_managed() {
    let _guard = serial();
    let root = test_root("external first reset");
    let _dirs = EnvGuard::set(&[("RUNE_DIRS_ROOT", root.to_string_lossy().as_ref())]);
    let mut external = ExternalFake::start("external first target");
    let external_origin = external.origin.clone();
    let _slow = EnvGuard::set(&[
        ("FAKE_SERVER_MODE", "slow_ready"),
        ("FAKE_SERVER_DELAY_MS", "700"),
    ]);
    let mut state = AppState {
        scene: SceneMode::Workspace,
        managed_installation: ManagedServerInstallation::Installed(fake_package()),
        ..AppState::default()
    };
    state
        .runtime
        .connect(&external_origin)
        .expect("connect external target");
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "external first target connected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert!(!rt.state.managed_server.is_configured());
    assert!(!rt.state.managed_active);
    rt.state
        .set_draft_text("draft survives switch to managed".to_owned());
    let old_scope = rt.state.draft_key();
    let external_requests_before = count_log(&external.log(), "request ");
    let old_generation = rt.state.runtime.generation();
    let old_health = rt.state.health.clone().expect("external health");

    assert!(rt.state.reset_server_preference());
    assert!(rt.state.managed_active);
    assert!(!rt.state.managed_ready);
    assert!(rt.state.managed_server.is_configured());
    assert!(
        rt.state.managed_server.waker_is_set(),
        "Settings reset must wire a Rune waker onto the newly created managed client"
    );
    assert_eq!(rt.state.preferences.server_url, None);
    assert!(rt.state.runtime.is_network_suspended());
    assert_eq!(
        rt.state.runtime.server_url(),
        Some(external_origin.as_str()),
        "old scope identity must remain until the managed reconnect"
    );
    assert!(
        rt.state.runtime.request_threads().is_err(),
        "premature network call must fail while managed startup is pending"
    );
    assert!(rt.state.runtime.request_health().is_err());
    let stale = BackendMsg {
        generation: old_generation,
        request_id: 999_999,
        payload: BackendPayload::Reply(Ok(BackendReply::Health(old_health))),
    };
    assert!(!rt.state.apply(stale));
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    assert!(!rt.state.managed_ready);

    for _ in 0..8 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(5));
        assert!(
            !rt.state.managed_ready,
            "slow ready child must not report ready prematurely"
        );
    }
    assert_eq!(
        count_log(&external.log(), "request "),
        external_requests_before,
        "suspended runtime must not dispatch user requests to the old external server"
    );
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connecting);
    assert!(!rt.state.managed_ready);
    assert!(rt.state.runtime.is_network_suspended());

    pump_until(
        &mut rt,
        Duration::from_secs(12),
        "managed target connected after external-first reset",
        |rt| {
            rt.state.managed_ready
                && rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert_eq!(rt.state.managed_generation, 1);
    assert_eq!(rt.state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
    assert!(!rt.state.runtime.is_network_suspended());
    assert!(
        rt.state
            .scoped_drafts
            .get(&old_scope)
            .is_some_and(|draft| draft == "draft survives switch to managed"),
        "old server-scoped draft must be preserved across the origin switch"
    );
    assert_eq!(
        count_log(&external.log(), "request "),
        external_requests_before,
        "old external server must receive no further requests after reset"
    );
    assert!(external.is_running());
    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(wait_port_closed(3001, Duration::from_secs(2)));
    assert!(external.is_running());
    external.stop();
}

#[test]
fn app_reset_created_managed_client_inherits_rune_waker() {
    let _guard = serial();
    let root = test_root("waker inheritance");
    let _dirs = EnvGuard::set(&[("RUNE_DIRS_ROOT", root.to_string_lossy().as_ref())]);
    let mut external = ExternalFake::start("waker inheritance external");
    let mut state = AppState {
        scene: SceneMode::Workspace,
        managed_installation: ManagedServerInstallation::Installed(fake_package()),
        ..AppState::default()
    };
    state
        .runtime
        .connect(&external.origin)
        .expect("connect external target");
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    let wake: rune::Waker = Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::SeqCst);
    });
    app::setup(&mut state, wake);
    assert!(state.reset_server_preference());
    assert!(state.managed_server.is_configured());
    assert!(state.managed_server.waker_is_set());
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if wakes.load(Ordering::SeqCst) > 0
            && matches!(
                state.managed_server.status(),
                ManagedServerStatus::Ready { .. }
            )
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "managed Ready event must wake the inherited Rune waker; status={:?}, wakes={}",
            state.managed_server.status(),
            wakes.load(Ordering::SeqCst)
        );
        thread::sleep(Duration::from_millis(10));
    }
    state.shutdown_managed_server_blocking();
    assert!(wait_port_closed(3001, Duration::from_secs(2)));
    external.stop();
}

#[test]
fn app_managed_crash_suspends_dispatch_rejects_stale_replies_and_fails_closed_on_replacement() {
    let _guard = serial();
    let fixture = TestFixture::new("crash replacement listener", None, &[]);
    let data_root = fixture.dir.join("app data with spaces");
    let drafts_path = data_root.join("drafts.v1");
    let mut state = managed_app_state(&fixture);
    state.attach_draft_repository(Arc::new(FileDraftRepository::new(drafts_path.clone())));
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed connected before crash",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    rt.state
        .set_draft_text("draft preserved across crash scope".to_owned());
    rt.state.record_active_draft();
    rt.state.sync_draft_persistence();
    let old_scope = rt.state.draft_key();
    let old_generation = rt.state.runtime.generation();
    let old_health = rt.state.health.clone().expect("managed health");

    let (status, _) = http(fixture.port, "GET", "/api/test/crash", None).expect("crash server");
    assert_eq!(status, 200);
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "managed crash surfaced",
        |rt| {
            matches!(rt.state.connection_status, ConnectionStatus::Error(_))
                && !rt.state.managed_ready
        },
    );
    assert!(rt.state.runtime.is_network_suspended());
    assert_eq!(
        rt.state.runtime.server_url(),
        Some(fixture.origin.as_str()),
        "crash must retain the managed origin as scope identity for retry"
    );
    assert_eq!(rt.state.draft_key(), old_scope);
    assert_eq!(rt.state.draft.text, "draft preserved across crash scope");
    assert_eq!(
        rt.state.scoped_drafts.get(&old_scope).map(String::as_str),
        Some("draft preserved across crash scope")
    );
    assert!(rt.state.runtime.request_threads().is_err());
    assert!(rt.state.runtime.request_health().is_err());
    let stale = BackendMsg {
        generation: old_generation,
        request_id: 424_242,
        payload: BackendPayload::Reply(Ok(BackendReply::Health(old_health))),
    };
    assert!(!rt.state.apply(stale));
    assert!(matches!(
        rt.state.connection_status,
        ConnectionStatus::Error(_)
    ));
    assert!(matches!(rt.state.health_status, LoadState::Failed(_)));
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));

    let replacement = FakeListener::start_on(fixture.port, ListenerMode::AnvilLikeHealthy);
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        replacement.hits(),
        0,
        "suspended runtime must not contact a replacement listener on the crashed port"
    );
    assert!(rt.state.runtime.request_health().is_err());
    assert_eq!(replacement.hits(), 0);
    assert!(matches!(
        rt.state.connection_status,
        ConnectionStatus::Error(_)
    ));

    assert!(rt.state.retry());
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "replacement listener failed closed on retry",
        |rt| {
            matches!(rt.state.connection_status, ConnectionStatus::Error(_))
                && !rt.state.managed_ready
        },
    );
    assert_eq!(
        replacement.hits(),
        1,
        "retry may only perform its bounded port preflight health probe"
    );
    let request_lines = replacement.request_lines();
    assert!(
        request_lines.len() == 1 && request_lines[0].starts_with("GET /api/health "),
        "replacement listener must receive no user requests: {request_lines:?}"
    );
    assert!(rt.state.runtime.is_network_suspended());
    drop(replacement);
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));

    assert!(rt.state.retry());
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed retried after replacement listener removed",
        |rt| {
            rt.state.managed_ready
                && rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert_eq!(rt.state.managed_generation, 2);
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(rt.state.draft_key(), old_scope);
    assert!(rt.state.runtime.generation() > old_generation);
    assert!(!rt.state.runtime.is_network_suspended());
    assert!(
        load_drafts_file(&drafts_path)
            .values()
            .any(|value| value == "draft preserved across crash scope")
    );

    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
}

#[test]
fn app_managed_crash_allows_explicit_external_switch() {
    let _guard = serial();
    let fixture = TestFixture::new("crash switch external", None, &[]);
    let mut external = ExternalFake::start("crash external target");
    let external_origin = external.origin.clone();
    let mut rt = app()
        .with_state(managed_app_state(&fixture))
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "managed connected before explicit switch",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    let (status, _) = http(fixture.port, "GET", "/api/test/crash", None).expect("crash server");
    assert_eq!(status, 200);
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "managed crash before explicit switch",
        |rt| {
            matches!(rt.state.connection_status, ConnectionStatus::Error(_))
                && !rt.state.managed_ready
        },
    );
    assert!(rt.state.runtime.is_network_suspended());
    assert!(rt.state.switch_server(&external_origin));
    assert!(!rt.state.managed_active);
    assert!(!rt.state.runtime.is_network_suspended());
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "explicit external switch connected after managed crash",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.runtime.server_url() == Some(external_origin.as_str())
                && rt.state.pending_requests.is_empty()
        },
    );
    assert!(external.is_running());
    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(external.is_running());
    external.stop();
}

#[test]
fn discovery_fails_closed_for_marked_installations_with_missing_or_invalid_server_layout() {
    let _guard = serial();
    let root = test_root("marked install discovery");

    let missing_server = root.join("marked missing server");
    fs::create_dir_all(&missing_server).expect("marked install dir");
    fs::write(missing_server.join(INSTALL_MARKER_FILE), b"marker").expect("write marker");
    let error = discover_managed_server(&missing_server)
        .expect_err("marked install missing server folder must fail closed");
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Discovery,
        "{}",
        error.message
    );
    assert!(
        error.message.contains("missing server"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains(INSTALL_MARKER_FILE),
        "{}",
        error.message
    );

    let server_file = root.join("marked server file");
    fs::create_dir_all(&server_file).expect("server-file install dir");
    fs::write(server_file.join(INSTALL_MARKER_FILE), b"marker").expect("write marker");
    fs::write(server_file.join("server"), b"not a directory").expect("write server file");
    let error = discover_managed_server(&server_file)
        .expect_err("non-directory server path must fail closed");
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Discovery,
        "{}",
        error.message
    );
    assert!(
        error.message.contains("not a directory"),
        "{}",
        error.message
    );

    let marker_dir = root.join("marker is directory");
    fs::create_dir_all(marker_dir.join(INSTALL_MARKER_FILE)).expect("marker dir");
    write_package_files(&marker_dir);
    let error = discover_managed_server(&marker_dir).expect_err("invalid marker must fail closed");
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Discovery,
        "{}",
        error.message
    );
    assert!(
        error.message.contains("marker is not a file"),
        "{}",
        error.message
    );

    let incomplete_marked = root.join("marked incomplete runtime");
    fs::create_dir_all(incomplete_marked.join("server")).expect("empty server dir");
    fs::write(incomplete_marked.join(INSTALL_MARKER_FILE), b"marker").expect("write marker");
    let error =
        discover_managed_server(&incomplete_marked).expect_err("missing runtime must fail closed");
    assert_eq!(
        error.kind,
        ManagedServerErrorKind::Discovery,
        "{}",
        error.message
    );
    assert!(
        error.message.contains("missing server/runtime/bun.exe"),
        "{}",
        error.message
    );
}

#[test]
fn managed_startup_discovery_failure_reset_and_retry_fail_closed_without_fallback() {
    let _guard = serial();
    let install_dir = test_root("managed startup broken package");
    fs::create_dir_all(install_dir.join("server")).expect("empty server dir");
    let lookup = discover_managed_server(&install_dir);
    let discovery_error = lookup
        .as_ref()
        .err()
        .cloned()
        .expect("empty server directory must fail discovery");
    assert_eq!(
        discovery_error.kind,
        ManagedServerErrorKind::Discovery,
        "{}",
        discovery_error.message
    );
    assert!(
        discovery_error.message.contains("server/runtime/bun.exe"),
        "{}",
        discovery_error.message
    );
    let config = resolve_startup_plan(Vec::new(), None, None, lookup.clone())
        .expect("broken managed package still yields a fail-closed startup plan");
    assert_eq!(config.source, ServerSource::ManagedPackage);
    assert_eq!(config.server_url, DEFAULT_SERVER_URL);
    assert!(config.managed.is_none());
    assert_eq!(
        config.managed_error.as_deref(),
        Some(discovery_error.message.as_str())
    );

    let mut state = AppState {
        scene: SceneMode::Workspace,
        ..AppState::default()
    };
    state
        .configure_startup_server(&config, lookup)
        .expect("configure broken managed startup");
    state.preferences = Preferences {
        theme: ThemePreference::Dark,
        text_scale_percent: 120,
        server_url: None,
    };
    state.dark = true;
    state.server_url_input.replace_text(DEFAULT_SERVER_URL);
    state.settings = SettingsUi::scene_ready(None);

    assert_eq!(
        state.managed_installation,
        ManagedServerInstallation::DiscoveryFailed(discovery_error.clone())
    );
    assert!(state.managed_active);
    assert!(!state.managed_ready);
    assert!(state.managed_server.is_configured());
    assert!(matches!(
        state.connection_status,
        ConnectionStatus::Error(_)
    ));
    assert!(
        state
            .last_error
            .as_ref()
            .is_some_and(|error| error.message.contains("server/runtime/bun.exe"))
    );
    assert!(matches!(state.health_status, LoadState::Failed(_)));
    assert!(!state.runtime.has_transport());
    assert_eq!(state.runtime.server_url(), None);
    assert_eq!(state.runtime.generation(), 0);
    assert_eq!(state.runtime.active_request_count(), 0);

    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.runtime.has_transport());
    assert_eq!(rt.state.runtime.server_url(), None);
    assert_eq!(rt.state.runtime.generation(), 0);
    assert_eq!(rt.state.runtime.active_request_count(), 0);
    assert!(!rt.state.startup_started);

    let managed_generation = rt.state.managed_generation;
    let error_before = rt.state.last_error.clone();
    let preferences_before = rt.state.preferences.clone();
    let input_before = rt.state.server_url_input.text.clone();
    let settings_before = rt.state.settings.clone();

    rt.update(|state, _tx| {
        assert!(!state.reset_server_preference());
    });
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    let reset_error = rt
        .state
        .server_switch_error
        .clone()
        .expect("reset failure must be surfaced in settings");
    assert!(
        reset_error.contains("Could not reset server:"),
        "{reset_error}"
    );
    assert!(
        reset_error.contains("server/runtime/bun.exe"),
        "{reset_error}"
    );
    assert_eq!(rt.state.managed_generation, managed_generation);
    assert_eq!(rt.state.last_error, error_before);
    assert_eq!(rt.state.preferences, preferences_before);
    assert_eq!(rt.state.server_url_input.text, input_before);
    assert_eq!(rt.state.settings, settings_before);
    assert!(!rt.state.runtime.has_transport());
    assert_eq!(rt.state.runtime.server_url(), None);
    assert_eq!(rt.state.runtime.generation(), 0);
    assert_eq!(rt.state.runtime.active_request_count(), 0);
    assert!(rt.state.managed_active);
    assert!(!rt.state.managed_ready);
    assert!(matches!(
        rt.state.managed_server.status(),
        ManagedServerStatus::Failed { .. }
    ));
    let alert_text = settings_error_text(&rt);
    assert!(
        alert_text.contains("Could not reset server:"),
        "{alert_text}"
    );
    assert!(
        alert_text.contains("server/runtime/bun.exe"),
        "{alert_text}"
    );
    assert_eq!(
        rt.state.managed_installation,
        ManagedServerInstallation::DiscoveryFailed(discovery_error.clone())
    );

    rt.update(|state, _tx| {
        assert!(!state.retry());
    });
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(rt.state.managed_generation, managed_generation);
    assert_eq!(rt.state.runtime.generation(), 0);
    assert_eq!(rt.state.runtime.server_url(), None);
    assert!(!rt.state.runtime.has_transport());
    assert_eq!(rt.state.runtime.active_request_count(), 0);
    assert!(matches!(
        rt.state.connection_status,
        ConnectionStatus::Error(_)
    ));
    assert_eq!(rt.state.last_error, error_before);
    assert_eq!(rt.state.preferences, preferences_before);
    assert_eq!(rt.state.server_url_input.text, input_before);
    assert!(matches!(
        rt.state.managed_server.status(),
        ManagedServerStatus::Failed { .. }
    ));
    assert_eq!(
        rt.state.managed_installation,
        ManagedServerInstallation::DiscoveryFailed(discovery_error)
    );
}

#[test]
fn explicit_cli_env_and_saved_startups_with_broken_package_reset_fail_closed() {
    let _guard = serial();
    let install_dir = test_root("explicit external broken package");
    fs::create_dir_all(&install_dir).expect("install dir");
    fs::write(install_dir.join(INSTALL_MARKER_FILE), b"marker").expect("write marker");
    let lookup = discover_managed_server(&install_dir)
        .expect_err("marked install missing server must fail discovery");
    assert_eq!(
        lookup.kind,
        ManagedServerErrorKind::Discovery,
        "{}",
        lookup.message
    );
    let lookup = Err::<Option<ManagedServerPackage>, _>(lookup);

    struct ExplicitVariant {
        label: &'static str,
        origin: &'static str,
        source: ServerSource,
        saved: bool,
        args: &'static [&'static str],
        env: Option<&'static str>,
    }
    let variants = [
        ExplicitVariant {
            label: "cli",
            origin: "http://127.0.0.1:43101",
            source: ServerSource::Cli,
            saved: false,
            args: &["--server", "http://127.0.0.1:43101"],
            env: None,
        },
        ExplicitVariant {
            label: "env",
            origin: "http://127.0.0.1:43102",
            source: ServerSource::Environment,
            saved: false,
            args: &[],
            env: Some("http://127.0.0.1:43102"),
        },
        ExplicitVariant {
            label: "saved",
            origin: "http://127.0.0.1:43103",
            source: ServerSource::SavedPreference,
            saved: true,
            args: &[],
            env: None,
        },
    ];

    for ExplicitVariant {
        label,
        origin,
        source: expected_source,
        saved,
        args,
        env,
    } in variants
    {
        let args: Vec<String> = args.iter().map(|value| (*value).to_owned()).collect();
        let saved_preference = saved.then(|| origin.to_owned());
        let config = resolve_startup_plan(args, env, saved_preference.as_deref(), lookup.clone())
            .expect("explicit startup plan");
        assert_eq!(config.source, expected_source, "{label}");
        assert_eq!(config.server_url, origin, "{label}");
        assert!(config.managed.is_none(), "{label}");
        assert!(config.managed_error.is_none(), "{label}");

        let transport = Arc::new(CountingTransport::default());
        let mut state = AppState::with_runtime(RuntimeState::with_transport_and_clock(
            transport.clone(),
            Arc::new(FakeClock::new(0.0)),
        ));
        state.scene = SceneMode::Workspace;
        state.preferences.server_url = saved_preference.clone();
        state
            .configure_startup_server(&config, lookup.clone())
            .expect("configure explicit startup");
        state.server_url_input.replace_text(origin);
        assert_eq!(
            state.managed_installation,
            ManagedServerInstallation::DiscoveryFailed(lookup.as_ref().err().cloned().unwrap()),
            "{label}"
        );
        assert!(!state.managed_active, "{label}");
        assert!(!state.managed_server.is_configured(), "{label}");
        assert_eq!(state.runtime.server_url(), Some(origin), "{label}");
        assert!(state.runtime.has_transport(), "{label}");

        let mut rt = app()
            .with_state(state)
            .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        pump_until(
            &mut rt,
            Duration::from_secs(5),
            &format!("{label} external startup connected"),
            |rt| {
                rt.state.connection_status == ConnectionStatus::Connected
                    && rt.state.health_status == LoadState::Ready
                    && rt.state.catalog_status == LoadState::Ready
                    && rt.state.projects_status == LoadState::Ready
                    && rt.state.threads_status == LoadState::Ready
                    && rt.state.pending_requests.is_empty()
            },
        );
        let generation = rt.state.runtime.generation();
        let calls = transport.calls();
        assert!(calls >= 4, "{label}: {calls}");
        let preferences_before = rt.state.preferences.clone();
        let health_before = rt.state.health.clone();
        let input_before = rt.state.server_url_input.text.clone();

        rt.update(|state, _tx| {
            assert!(!state.reset_server_preference(), "{label}");
        });
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
            thread::sleep(Duration::from_millis(2));
        }
        let reset_error = rt
            .state
            .server_switch_error
            .clone()
            .expect("reset failure error");
        assert!(
            reset_error.contains("missing server"),
            "{label}: {reset_error}"
        );
        assert_eq!(rt.state.runtime.generation(), generation, "{label}");
        assert_eq!(rt.state.runtime.server_url(), Some(origin), "{label}");
        assert_eq!(transport.calls(), calls, "{label}");
        assert_eq!(
            rt.state.connection_status,
            ConnectionStatus::Connected,
            "{label}"
        );
        assert_eq!(rt.state.health, health_before, "{label}");
        assert_eq!(rt.state.preferences, preferences_before, "{label}");
        assert_eq!(rt.state.server_url_input.text, input_before, "{label}");
        assert_eq!(
            rt.state.managed_installation,
            ManagedServerInstallation::DiscoveryFailed(lookup.as_ref().err().cloned().unwrap()),
            "{label}"
        );
        assert!(!rt.state.managed_active, "{label}");
        assert!(!rt.state.managed_server.is_configured(), "{label}");
        assert!(!rt.state.runtime.is_network_suspended(), "{label}");
        assert!(rt.state.pending_requests.is_empty(), "{label}");
        assert_eq!(rt.request_close(), CloseResponse::Close, "{label}");
    }
}

#[test]
fn external_startup_with_broken_package_reset_preserves_connection_and_allows_switch() {
    let _guard = serial();
    let install_dir = test_root("external broken package install");
    fs::create_dir_all(install_dir.join("server")).expect("empty server dir");
    fs::write(install_dir.join(INSTALL_MARKER_FILE), b"marker").expect("write marker");
    let lookup = discover_managed_server(&install_dir)
        .expect_err("marked incomplete install must fail discovery");
    let lookup = Err::<Option<ManagedServerPackage>, _>(lookup);
    let discovery_message = lookup
        .as_ref()
        .err()
        .map(|error| error.message.clone())
        .expect("discovery message");

    let mut external_one = ExternalFake::start("external broken package first");
    let mut external_two = ExternalFake::start("external broken package switch target");
    let origin_one = external_one.origin.clone();
    let origin_two = external_two.origin.clone();
    let config = resolve_startup_plan(
        vec!["--server".to_owned(), origin_one.clone()],
        None,
        None,
        lookup.clone(),
    )
    .expect("explicit external startup plan");
    assert_eq!(config.source, ServerSource::Cli);

    let mut state = AppState {
        scene: SceneMode::Workspace,
        ..AppState::default()
    };
    state
        .configure_startup_server(&config, lookup)
        .expect("configure external startup");
    state.server_url_input.replace_text(&origin_one);
    state.settings = SettingsUi::scene_ready(None);
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "broken-package external startup connected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert!(matches!(
        rt.state.managed_installation,
        ManagedServerInstallation::DiscoveryFailed(_)
    ));
    assert!(!rt.state.managed_active);
    assert!(!rt.state.managed_server.is_configured());
    assert_eq!(rt.state.runtime.server_url(), Some(origin_one.as_str()));
    let generation_one = rt.state.runtime.generation();
    let external_one_requests = count_log(&external_one.log(), "request ");
    assert!(external_one_requests >= 4, "{external_one_requests}");
    let health_before = rt.state.health.clone();
    let preferences_before = rt.state.preferences.clone();
    let input_before = rt.state.server_url_input.text.clone();

    rt.update(|state, _tx| {
        assert!(!state.reset_server_preference());
    });
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(3));
    }
    let reset_error = rt
        .state
        .server_switch_error
        .clone()
        .expect("reset failure error");
    assert!(
        reset_error.contains("Could not reset server:"),
        "{reset_error}"
    );
    assert!(reset_error.contains(&discovery_message), "{reset_error}");
    assert_eq!(rt.state.runtime.server_url(), Some(origin_one.as_str()));
    assert_eq!(rt.state.runtime.generation(), generation_one);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);
    assert_eq!(rt.state.health, health_before);
    assert_eq!(rt.state.preferences, preferences_before);
    assert_eq!(rt.state.server_url_input.text, input_before);
    assert_eq!(
        count_log(&external_one.log(), "request "),
        external_one_requests,
        "failed reset must not dispatch to the preserved external target"
    );
    assert!(external_one.is_running());
    assert!(settings_error_text(&rt).contains("Could not reset server:"));
    assert!(!rt.state.managed_active);
    assert!(!rt.state.managed_server.is_configured());

    rt.update(|state, _tx| {
        assert!(state.switch_server(&origin_two));
    });
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "intentional external switch after failed reset",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.runtime.server_url() == Some(origin_two.as_str())
                && rt.state.pending_requests.is_empty()
        },
    );
    assert_eq!(
        rt.state.preferences.server_url.as_deref(),
        Some(origin_two.as_str())
    );
    assert_eq!(rt.state.server_url_input.text, origin_two);
    assert!(matches!(
        rt.state.managed_installation,
        ManagedServerInstallation::DiscoveryFailed(_)
    ));
    assert!(!rt.state.managed_active);
    assert!(!rt.state.managed_server.is_configured());
    assert_eq!(
        count_log(&external_one.log(), "request "),
        external_one_requests,
        "switching away must leave the first external target untouched"
    );
    assert!(external_one.is_running());
    assert!(count_log(&external_two.log(), "request ") >= 4);

    let generation_two = rt.state.runtime.generation();
    let external_two_requests = count_log(&external_two.log(), "request ");
    let health_two = rt.state.health.clone();
    let preferences_two = rt.state.preferences.clone();
    rt.update(|state, _tx| {
        assert!(!state.reset_server_preference());
    });
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
        thread::sleep(Duration::from_millis(3));
    }
    assert_eq!(rt.state.runtime.server_url(), Some(origin_two.as_str()));
    assert_eq!(rt.state.runtime.generation(), generation_two);
    assert_eq!(rt.state.connection_status, ConnectionStatus::Connected);
    assert_eq!(rt.state.health, health_two);
    assert_eq!(rt.state.preferences, preferences_two);
    assert_eq!(
        rt.state.preferences.server_url.as_deref(),
        Some(origin_two.as_str())
    );
    assert_eq!(
        count_log(&external_two.log(), "request "),
        external_two_requests,
        "second failed reset must not dispatch to the switched external target"
    );
    assert!(external_two.is_running());
    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(external_one.is_running());
    assert!(external_two.is_running());
    external_one.stop();
}

#[test]
fn unbundled_development_default_reset_reconnects_through_runtime_transport() {
    let _guard = serial();
    let root = test_root("unbundled development default");
    let unbundled = root.join("unbundled");
    fs::create_dir_all(&unbundled).expect("unbundled dir");
    let lookup = discover_managed_server(&unbundled).expect("unbundled discovery");
    assert_eq!(lookup, None);
    let config = resolve_startup_plan(Vec::new(), None, None, Ok(lookup))
        .expect("unbundled development plan");
    assert_eq!(config.source, ServerSource::DevelopmentDefault);
    assert_eq!(config.server_url, DEFAULT_SERVER_URL);
    assert!(config.managed.is_none());
    assert!(config.managed_error.is_none());

    let transport = Arc::new(CountingTransport::default());
    let mut state = AppState::with_runtime(RuntimeState::with_transport_and_clock(
        transport.clone(),
        Arc::new(FakeClock::new(0.0)),
    ));
    state.scene = SceneMode::Workspace;
    state
        .configure_startup_server(&config, Ok(None))
        .expect("configure unbundled development startup");
    assert_eq!(
        state.managed_installation,
        ManagedServerInstallation::Unbundled
    );
    assert!(!state.managed_active);
    assert!(!state.managed_server.is_configured());
    assert_eq!(state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
    assert!(state.runtime.has_transport());
    let generation = state.runtime.generation();

    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "unbundled development startup connected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    let calls_after_startup = transport.calls();
    assert!(calls_after_startup >= 4, "{calls_after_startup}");

    rt.update(|state, _tx| {
        assert!(state.reset_server_preference());
    });
    assert!(!rt.state.managed_active);
    assert_eq!(
        rt.state.managed_installation,
        ManagedServerInstallation::Unbundled
    );
    assert_eq!(rt.state.preferences.server_url, None);
    assert_eq!(rt.state.server_url_input.text, DEFAULT_SERVER_URL);
    assert_eq!(rt.state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
    assert_eq!(rt.state.runtime.generation(), generation + 1);
    pump_until(
        &mut rt,
        Duration::from_secs(5),
        "unbundled development reset reconnected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert!(
        transport.calls() > calls_after_startup,
        "development reset must dispatch through the runtime transport"
    );
    assert!(rt.state.server_switch_error.is_none());
}

#[test]
fn valid_installed_package_discovery_and_managed_reset_succeed_on_dynamic_origin() {
    let _guard = serial();
    let root = test_root("valid installed package");
    let install_dir = root.join("install with spaces");
    fs::create_dir_all(&install_dir).expect("valid install dir");
    fs::write(install_dir.join(INSTALL_MARKER_FILE), b"marker").expect("write marker");
    write_package_files(&install_dir);
    let lookup = discover_managed_server(&install_dir).expect("valid package discovery");
    let discovered = lookup.clone().expect("valid package present");
    assert_eq!(discovered.root, install_dir.join("server"));
    let installation = ManagedServerInstallation::from_lookup(Ok(lookup));
    assert_eq!(
        installation,
        ManagedServerInstallation::Installed(discovered)
    );

    let fixture = TestFixture::new("valid package managed reset", None, &[]);
    assert_ne!(fixture.origin, DEFAULT_SERVER_URL);
    let mut state = managed_app_state(&fixture);
    state.managed_installation = installation.clone();
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "valid installed package managed connected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.managed_ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(count_log(&fixture.log(), "spawn "), 1);

    rt.update(|state, _tx| {
        assert!(state.reset_server_preference());
    });
    assert!(rt.state.managed_active);
    assert!(rt.state.preferences.server_url.is_none());
    assert!(rt.state.server_switch_error.is_none());
    assert_eq!(rt.state.managed_installation, installation);
    pump_until(
        &mut rt,
        Duration::from_secs(10),
        "valid installed package managed reset connected",
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.managed_ready
                && rt.state.pending_requests.is_empty()
        },
    );
    assert_eq!(rt.state.runtime.server_url(), Some(fixture.origin.as_str()));
    assert_eq!(
        count_log(&fixture.log(), "spawn "),
        1,
        "reset must reuse the live managed child instead of falling back"
    );
    assert!(matches!(
        rt.state.managed_server.status(),
        ManagedServerStatus::Ready { reused: true, .. }
    ));
    assert_eq!(rt.request_close(), CloseResponse::Close);
    assert!(wait_port_closed(fixture.port, Duration::from_secs(2)));
}
