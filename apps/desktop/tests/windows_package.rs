#![cfg(windows)]
//! Windows packaging, installer, managed bundled-server, and isolated-fixture integration tests
//! for task 11.04. Every test writes only under `apps/desktop/target/test-data/windows-package`
//! (or reads the packaging output under `apps/desktop/target/windows-package`). No global Bun,
//! Rust, provider credentials or real user profile data are used by spawned processes.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anvil_client::protocol::api::{
    CreateThreadRequest, ModelCatalog, ThreadSnapshot, ThreadSummary, TurnStatus,
};
use anvil_client::protocol::events::TurnItemKind;
use anvil_client::{AttachmentUpload, Client};
use anvil_desktop::app;
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::composer::COMPOSER_INPUT_KEY;
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::worker::{FakeClock, HttpTransport, RuntimeState};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const SYNTHETIC_SECRET: &str = "anvil-synthetic-sentinel-9f3c2e7a-not-a-real-credential";
const BUILTIN_SKILLS: [&str; 5] = [
    "ambiguity-clarifier",
    "code-debug",
    "comparison-decision",
    "structured-explainer",
    "technical-writing",
];

static SERIAL: Mutex<()> = Mutex::new(());
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .canonicalize()
        .expect("canonical repository root")
}

fn package_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("windows-package")
}

fn stage_dir() -> PathBuf {
    package_root().join("stage")
}

fn installer_path() -> PathBuf {
    package_root().join(format!("Anvil-Desktop-Setup-{APP_VERSION}.exe"))
}

fn payload_zip_path() -> PathBuf {
    package_root().join(format!("Anvil-Desktop-Payload-{APP_VERSION}.zip"))
}

fn test_base() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-data")
        .join("windows-package")
}

fn test_root(name: &str) -> PathBuf {
    let base = test_base();
    fs::create_dir_all(&base).expect("create windows-package test base under target");
    let base_canonical = base
        .canonicalize()
        .expect("canonical test base under target");
    let mut attempt = 0u32;
    loop {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after unix epoch")
            .as_nanos();
        let candidate = base.join(format!(
            "{name}-{}-{id}-{nanos}-{attempt}",
            std::process::id()
        ));
        match fs::create_dir(&candidate) {
            Ok(()) => {
                let canonical = candidate.canonicalize().expect("canonical fresh test root");
                assert!(
                    canonical.starts_with(&base_canonical),
                    "test root escaped ignored target base: {}",
                    canonical.display()
                );
                return candidate;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                attempt += 1;
                assert!(
                    attempt < 32,
                    "could not allocate a fresh exclusive test root under {}",
                    base.display()
                );
            }
            Err(error) => panic!(
                "create fresh exclusive test root under {}: {error}",
                candidate.display()
            ),
        }
    }
}

fn require_artifacts() {
    for path in [installer_path(), payload_zip_path(), stage_dir()] {
        assert!(
            path.exists(),
            "packaging artifact missing at {}; run powershell -NoProfile -ExecutionPolicy Bypass -File apps/desktop/packaging/windows/build.ps1 from the repository root first, then run this explicit packaging suite with --include-ignored --test-threads=1",
            path.display()
        );
    }
}

fn system_env_value(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

struct IsolatedPaths {
    home: PathBuf,
    appdata: PathBuf,
    localappdata: PathBuf,
    temp: PathBuf,
    rune_dirs: PathBuf,
    programs: PathBuf,
    desktop: PathBuf,
}

impl IsolatedPaths {
    fn create(root: &Path) -> Self {
        let paths = Self {
            home: root.join("user").join("home"),
            appdata: root.join("user").join("appdata"),
            localappdata: root.join("user").join("localappdata"),
            temp: root.join("user").join("temp"),
            rune_dirs: root.join("rune-dirs"),
            programs: root.join("shell").join("Programs"),
            desktop: root.join("shell").join("Desktop"),
        };
        for dir in [
            &paths.home,
            &paths.appdata,
            &paths.localappdata,
            &paths.temp,
            &paths.rune_dirs,
            &paths.programs,
            &paths.desktop,
        ] {
            fs::create_dir_all(dir).expect("create isolated environment directory");
        }
        paths
    }

    fn app_data_dir(&self) -> PathBuf {
        self.rune_dirs.join("data").join("com.anvil.desktop")
    }

    fn envs(&self, extra: &[(&str, &str)]) -> Vec<(String, String)> {
        let system_root =
            system_env_value("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
        let path = format!(r"{system_root}\System32;{system_root}");
        let mut envs: Vec<(String, String)> = Vec::new();
        for key in [
            "SystemRoot",
            "WINDIR",
            "ComSpec",
            "OS",
            "PATHEXT",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "SystemDrive",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ] {
            if let Some(value) = system_env_value(key) {
                envs.push((key.to_owned(), value));
            }
        }
        let mut set = |key: &str, value: String| {
            if let Some(existing) = envs.iter_mut().find(|(k, _)| k == key) {
                existing.1 = value;
            } else {
                envs.push((key.to_owned(), value));
            }
        };
        set("PATH", path);
        set("USERPROFILE", self.home.display().to_string());
        set("HOME", self.home.display().to_string());
        set("APPDATA", self.appdata.display().to_string());
        set("LOCALAPPDATA", self.localappdata.display().to_string());
        set("TEMP", self.temp.display().to_string());
        set("TMP", self.temp.display().to_string());
        set("RUNE_DIRS_ROOT", self.rune_dirs.display().to_string());
        set(
            "ANVIL_MCP_CONFIG",
            self.home
                .join(".anvil")
                .join("mcp.json")
                .display()
                .to_string(),
        );
        set(
            "ANVIL_AUTH_FILE",
            self.home
                .join(".anvil")
                .join("auth.json")
                .display()
                .to_string(),
        );
        set("ANVIL_SEARCH_PROVIDER", "none".to_owned());
        set("ANVIL_SANDBOX_PREPARE", "off".to_owned());
        set("OPENCODE_API_KEY", SYNTHETIC_SECRET.to_owned());
        set("OPENAI_API_KEY", SYNTHETIC_SECRET.to_owned());
        set("OPENROUTER_API_KEY", SYNTHETIC_SECRET.to_owned());
        set(
            "ANVIL_INSTALLER_PROGRAMS_DIR",
            self.programs.display().to_string(),
        );
        set(
            "ANVIL_INSTALLER_DESKTOP_DIR",
            self.desktop.display().to_string(),
        );
        for (key, value) in extra {
            set(key, (*value).to_owned());
        }
        envs
    }
}

struct CommandOutcome {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

impl CommandOutcome {
    fn success(&self) -> bool {
        self.status.success()
    }

    fn code(&self) -> Option<i32> {
        self.status.code()
    }

    fn diagnostics(&self) -> String {
        format!(
            "status={:?}\nstdout:\n{}\nstderr:\n{}",
            self.status, self.stdout, self.stderr
        )
    }
}

fn run_program(
    program: &Path,
    args: &[String],
    cwd: &Path,
    envs: &[(String, String)],
) -> CommandOutcome {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    let output = command
        .output()
        .unwrap_or_else(|error| panic!("spawn {}: {error}", program.display()));
    CommandOutcome {
        status: output.status,
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn installer_args(install_dir: &Path, log_path: &Path) -> Vec<String> {
    vec![
        "/S".to_owned(),
        format!("/InstallDir={}", install_dir.display()),
        "/NoShellIntegration".to_owned(),
        "/NoLaunch".to_owned(),
        format!("/LogFile={}", log_path.display()),
    ]
}

fn powershell_exe() -> PathBuf {
    let system_root = system_env_value("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
    PathBuf::from(system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
}

fn write_shortcut(
    lnk_path: &Path,
    target_path: &Path,
    envs: &[(String, String)],
    paths: &IsolatedPaths,
) {
    if let Some(parent) = lnk_path.parent() {
        fs::create_dir_all(parent).expect("create isolated shortcut directory");
    }
    let escaped_lnk = lnk_path.display().to_string().replace('\'', "''");
    let escaped_target = target_path.display().to_string().replace('\'', "''");
    let command = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{escaped_lnk}'); $s.TargetPath='{escaped_target}'; $s.Save()"
    );
    let outcome = run_program(
        &powershell_exe(),
        &[
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            command,
        ],
        &paths.temp,
        envs,
    );
    assert!(
        outcome.success(),
        "creating isolated shortcut failed: {}",
        outcome.diagnostics()
    );
}

fn lock_file_exclusive(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(0)
        .open(path)
        .unwrap_or_else(|error| panic!("lock {} exclusively: {error}", path.display()))
}

fn assert_no_synthetic_secret_in_tree(root: &Path, label: &str) {
    let sentinel = SYNTHETIC_SECRET.as_bytes();
    for (relative, path) in all_files(root) {
        let length = fs::metadata(&path)
            .unwrap_or_else(|error| panic!("metadata {}: {error}", path.display()))
            .len();
        if length > 16 * 1024 * 1024 {
            continue;
        }
        let bytes =
            fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        assert!(
            !bytes
                .windows(sentinel.len())
                .any(|window| window == sentinel),
            "{label} file {relative} leaked the synthetic credential sentinel"
        );
    }
}

fn uninstall_args(install_dir: &Path, log_path: &Path) -> Vec<String> {
    vec![
        "/S".to_owned(),
        "/Uninstall".to_owned(),
        format!("/InstallDir={}", install_dir.display()),
        "/NoShellIntegration".to_owned(),
        "/NoLaunch".to_owned(),
        format!("/LogFile={}", log_path.display()),
    ]
}

fn install_no_shell(
    paths: &IsolatedPaths,
    root: &Path,
    install_dir: &Path,
    extra_env: &[(&str, &str)],
) -> CommandOutcome {
    let log = root.join("install.log");
    run_program(
        &installer_path(),
        &installer_args(install_dir, &log),
        &paths.temp,
        &paths.envs(extra_env),
    )
}

fn make_junction(link: &Path, target: &Path, paths: &IsolatedPaths) {
    let system_root = system_env_value("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
    let cmd = PathBuf::from(system_root).join("System32").join("cmd.exe");
    let outcome = run_program(
        &cmd,
        &[
            "/d".to_owned(),
            "/c".to_owned(),
            "mklink".to_owned(),
            "/J".to_owned(),
            link.display().to_string(),
            target.display().to_string(),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        outcome.success(),
        "creating isolated junction failed: {}",
        outcome.diagnostics()
    );
}

fn lock_directory_exclusive(path: &Path) -> File {
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe { win32::create_file_exclusive_directory(wide.as_ptr()) };
    assert!(
        handle != -1,
        "lock directory exclusively {} failed with Win32 handle {handle}",
        path.display()
    );
    unsafe { File::from_raw_handle(handle as RawHandle) }
}

fn stage_relative_files() -> BTreeMap<String, u64> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, u64>) {
        for entry in fs::read_dir(dir).expect("read stage directory") {
            let entry = entry.expect("stage entry");
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let relative = path
                    .strip_prefix(base)
                    .expect("relative stage path")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, entry.metadata().expect("stage metadata").len());
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(&stage_dir(), &stage_dir(), &mut files);
    files
}

fn stage_relative_files_no_manifest() -> BTreeMap<String, u64> {
    let mut files = stage_relative_files();
    files.remove("manifest.json");
    files
}

fn all_files(root: &Path) -> BTreeMap<String, PathBuf> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, PathBuf>) {
        for entry in fs::read_dir(dir).expect("read directory") {
            let entry = entry.expect("directory entry");
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let relative = path
                    .strip_prefix(base)
                    .expect("relative path")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(relative, path);
            }
        }
    }
    let mut files = BTreeMap::new();
    if root.exists() {
        walk(root, root, &mut files);
    }
    files
}

fn assert_installed_matches_stage(install_dir: &Path) {
    let installed = all_files(install_dir);
    let stage = all_files(&stage_dir());
    assert!(
        installed.contains_key(".anvil-install"),
        "installed layout must have an ownership marker"
    );
    for (relative, stage_path) in &stage {
        let installed_path = installed
            .get(relative)
            .unwrap_or_else(|| panic!("installed layout missing {relative}"));
        let stage_len = fs::metadata(stage_path).expect("stage metadata").len();
        let installed_len = fs::metadata(installed_path)
            .expect("installed metadata")
            .len();
        assert_eq!(
            stage_len, installed_len,
            "installed size differs for {relative}"
        );
        if stage_len <= 2 * 1024 * 1024
            || relative == "server/app/index.js"
            || relative == "server/app/pyodide-worker.ts"
        {
            assert_eq!(
                fs::read(stage_path).expect("read stage file"),
                fs::read(installed_path).expect("read installed file"),
                "installed bytes differ for {relative}"
            );
        }
    }
    for relative in installed.keys() {
        assert!(
            relative == ".anvil-install" || stage.contains_key(relative),
            "unexpected installed file {relative}"
        );
    }
    let marker = fs::read_to_string(install_dir.join(".anvil-install")).expect("read marker");
    assert!(marker.contains("app=anvil-desktop\n"));
    assert!(marker.contains(&format!("version={APP_VERSION}\n")));
    let expected_line = format!("install_dir={}\n", install_dir.display());
    assert!(
        marker
            .to_lowercase()
            .contains(&expected_line.to_lowercase()),
        "marker install_dir mismatch:\n{marker}"
    );
}

fn wait_for_dir_gone(path: &Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if !path.exists() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(25));
    }
}

fn wait_for_shortcut_translation(
    lnk_path: &Path,
    envs: &[(String, String)],
    paths: &IsolatedPaths,
) -> String {
    let system_root = system_env_value("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
    let powershell = PathBuf::from(&system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let escaped = lnk_path.display().to_string().replace('\'', "''");
    let command = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{escaped}'); [Console]::Out.Write($s.TargetPath)"
    );
    let outcome = run_program(
        &powershell,
        &[
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            command,
        ],
        &paths.temp,
        envs,
    );
    assert!(
        outcome.success(),
        "PowerShell shortcut inspection failed: {}",
        outcome.diagnostics()
    );
    outcome.stdout.trim().to_owned()
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
    listener.local_addr().expect("ephemeral address").port()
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
        thread::sleep(Duration::from_millis(20));
    }
}

struct RawHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl RawHttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn raw_http_request(
    port: u16,
    method: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
) -> io::Result<RawHttpResponse> {
    let address: SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .expect("loopback address");
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_millis(500))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept: */*\r\nConnection: close\r\n"
    );
    for (name, value) in extra_headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    stream.flush()?;
    let mut response = Vec::new();
    let mut chunk = [0u8; 2048];
    let mut head_end: Option<usize> = None;
    let mut content_length: Option<usize> = None;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                response.extend_from_slice(&chunk[..count]);
                if head_end.is_none()
                    && let Some(pos) = response.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    head_end = Some(pos);
                    let head = String::from_utf8_lossy(&response[..pos]);
                    for line in head.lines().skip(1) {
                        if let Some((name, value)) = line.split_once(':')
                            && name.trim().eq_ignore_ascii_case("content-length")
                        {
                            content_length = value.trim().parse::<usize>().ok();
                        }
                    }
                }
                if let (Some(pos), Some(length)) = (head_end, content_length)
                    && response.len() >= pos + 4 + length
                {
                    response.truncate(pos + 4 + length);
                    break;
                }
            }
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock
                    || error.kind() == io::ErrorKind::TimedOut =>
            {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    let pos = head_end.ok_or_else(|| io::Error::other("incomplete HTTP response headers"))?;
    let head = String::from_utf8_lossy(&response[..pos]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| io::Error::other("missing HTTP status"))?;
    let mut headers = Vec::new();
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Ok(RawHttpResponse {
        status,
        headers,
        body: response[pos + 4..].to_vec(),
    })
}

fn assert_health_contract(port: u16) -> RawHttpResponse {
    let response = raw_http_request(
        port,
        "GET",
        "/api/health",
        &[("Accept", "application/json")],
    )
    .expect("raw health request");
    assert_eq!(response.status, 200, "health HTTP status");
    let content_type = response
        .header("content-type")
        .expect("health Content-Type header");
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    assert_eq!(media_type, "application/json", "health media type");
    assert!(
        response.header("transfer-encoding").is_none(),
        "health must use Content-Length framing"
    );
    let content_length = response
        .header("content-length")
        .expect("health Content-Length header")
        .parse::<usize>()
        .expect("numeric health Content-Length");
    assert_eq!(
        content_length,
        response.body.len(),
        "health Content-Length must match the body"
    );
    let expected = format!("{{\"ok\":true,\"version\":\"{APP_VERSION}\"}}");
    assert_eq!(
        String::from_utf8(response.body.clone()).expect("health UTF-8"),
        expected
    );
    response
}

fn wait_health(port: u16, timeout: Duration) -> RawHttpResponse {
    let deadline = Instant::now() + timeout;
    loop {
        let error = match raw_http_request(
            port,
            "GET",
            "/api/health",
            &[("Accept", "application/json")],
        ) {
            Ok(response) if response.status == 200 => {
                return assert_health_contract(port);
            }
            Ok(response) => format!("HTTP {}", response.status),
            Err(error) => error.to_string(),
        };
        if Instant::now() >= deadline {
            panic!("timed out waiting for managed health on port {port}: {error}");
        }
        thread::sleep(Duration::from_millis(25));
    }
}

#[cfg(windows)]
mod win32 {
    type Hwnd = isize;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumWindows(
            callback: Option<unsafe extern "system" fn(Hwnd, isize) -> i32>,
            lparam: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(hwnd: Hwnd, process_id: *mut u32) -> u32;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, buffer: *mut u16, max_count: i32) -> i32;
        fn PostMessageW(hwnd: Hwnd, message: u32, wparam: usize, lparam: isize) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileW(
            file_name: *const u16,
            desired_access: u32,
            share_mode: u32,
            security_attributes: *mut std::ffi::c_void,
            creation_disposition: u32,
            flags_and_attributes: u32,
            template_file: isize,
        ) -> isize;
    }

    pub unsafe fn create_file_exclusive_directory(file_name: *const u16) -> isize {
        unsafe {
            CreateFileW(
                file_name,
                0x80000000, // GENERIC_READ allows listing, while share mode omits FILE_SHARE_DELETE
                3,          // FILE_SHARE_READ | FILE_SHARE_WRITE, no delete: blocks rename/delete
                std::ptr::null_mut(),
                3,          // OPEN_EXISTING
                0x02000000, // FILE_FLAG_BACKUP_SEMANTICS
                0,
            )
        }
    }

    const WM_CLOSE: u32 = 0x0010;

    struct Search {
        process_id: u32,
        found: Hwnd,
        title: String,
    }

    unsafe extern "system" fn enum_callback(hwnd: Hwnd, lparam: isize) -> i32 {
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        unsafe {
            GetWindowThreadProcessId(hwnd, &mut pid);
        }
        if pid != search.process_id || unsafe { IsWindowVisible(hwnd) } == 0 {
            return 1;
        }
        let mut buffer = [0u16; 512];
        let len = unsafe { GetWindowTextW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len <= 0 {
            return 1;
        }
        let title = String::from_utf16_lossy(&buffer[..len as usize]);
        if title.contains("Anvil") {
            search.found = hwnd;
            search.title = title;
            return 0;
        }
        1
    }

    pub fn find_anvil_window(process_id: u32) -> Option<isize> {
        let mut search = Search {
            process_id,
            found: 0,
            title: String::new(),
        };
        unsafe {
            EnumWindows(Some(enum_callback), (&mut search as *mut Search) as isize);
        }
        if search.found != 0 {
            Some(search.found)
        } else {
            None
        }
    }

    pub fn post_close(hwnd: isize) {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

struct DesktopProcess {
    child: Option<Child>,
    log_path: PathBuf,
    exited: bool,
}

impl DesktopProcess {
    fn launch(install_dir: &Path, paths: &IsolatedPaths, root: &Path) -> Self {
        let log_path = root.join("desktop.log");
        let log = File::create(&log_path).expect("create desktop log");
        let log_err = log.try_clone().expect("clone desktop log");
        let exe = install_dir.join("anvil-desktop.exe");
        let mut command = Command::new(&exe);
        command
            .current_dir(&paths.home)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(log_err));
        for (key, value) in paths.envs(&[]) {
            command.env(key, value);
        }
        let child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn installed desktop {}: {error}", exe.display()));
        Self {
            child: Some(child),
            log_path,
            exited: false,
        }
    }

    fn log(&self) -> String {
        fs::read_to_string(&self.log_path).unwrap_or_default()
    }

    fn close_gracefully(&mut self, expected_port: u16) {
        let pid = self.child.as_ref().expect("running desktop process").id();
        let deadline = Instant::now() + Duration::from_secs(20);
        let hwnd = loop {
            if let Some(hwnd) = win32::find_anvil_window(pid) {
                break hwnd;
            }
            let child = self.child.as_mut().expect("running desktop");
            if let Ok(Some(status)) = child.try_wait() {
                self.exited = true;
                panic!(
                    "desktop exited before opening its window: {status}; log:\n{}",
                    self.log()
                );
            }
            assert!(
                Instant::now() < deadline,
                "desktop did not open a visible Anvil window; log:\n{}",
                self.log()
            );
            thread::sleep(Duration::from_millis(20));
        };
        win32::post_close(hwnd);
        let exit_deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let child = self.child.as_mut().expect("running desktop");
            match child.try_wait().expect("poll desktop process") {
                Some(status) => {
                    self.exited = true;
                    assert!(
                        status.success(),
                        "desktop WM_CLOSE exit was not clean: {status}; log:\n{}",
                        self.log()
                    );
                    break;
                }
                None if Instant::now() >= exit_deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.exited = true;
                    panic!(
                        "desktop did not exit within 10s after WM_CLOSE; log:\n{}",
                        self.log()
                    );
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        }
        assert!(
            wait_port_closed(expected_port, Duration::from_secs(5)),
            "managed server port {expected_port} remained open after desktop exit; log:\n{}",
            self.log()
        );
    }

    fn close_or_kill(&mut self) {
        if self.exited {
            return;
        }
        if let Some(mut child) = self.child.take() {
            if let Ok(None) = child.try_wait() {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        self.exited = true;
    }
}

impl Drop for DesktopProcess {
    fn drop(&mut self) {
        self.close_or_kill();
    }
}

// ---------------------------------------------------------------------------
// Default tests runnable without built packaging artifacts or port 3001
// ---------------------------------------------------------------------------

#[test]
fn test_roots_are_fresh_exclusive_under_ignored_target_without_recursive_removal() {
    let first = test_root("default root check");
    let base = test_base().canonicalize().expect("canonical test base");
    let canonical = first.canonicalize().expect("canonical first root");
    assert!(
        canonical.starts_with(&base),
        "root must stay under ignored target/test-data: {}",
        canonical.display()
    );
    let sentinel = first.join("existing-user-file.txt");
    fs::write(&sentinel, "must survive root allocation").expect("write root sentinel");
    let second = test_root("default root check");
    assert_ne!(first, second, "test roots must be unique");
    assert_eq!(
        fs::read_to_string(&sentinel).expect("read root sentinel"),
        "must survive root allocation",
        "allocating another root must never recursively remove an existing directory"
    );
    assert!(
        second
            .canonicalize()
            .expect("canonical second root")
            .starts_with(&base)
    );
}

#[test]
fn isolated_environment_is_clean_and_uses_synthetic_sentinel_without_real_credentials() {
    let root = test_root("default env check");
    let paths = IsolatedPaths::create(&root);
    let envs = paths.envs(&[]);
    let map: BTreeMap<String, String> = envs.iter().cloned().collect();
    assert_eq!(
        map.get("OPENCODE_API_KEY").map(String::as_str),
        Some(SYNTHETIC_SECRET)
    );
    assert_eq!(
        map.get("OPENAI_API_KEY").map(String::as_str),
        Some(SYNTHETIC_SECRET)
    );
    assert_eq!(
        map.get("OPENROUTER_API_KEY").map(String::as_str),
        Some(SYNTHETIC_SECRET)
    );
    assert_eq!(
        map.get("USERPROFILE").map(PathBuf::from),
        Some(paths.home.clone())
    );
    assert_eq!(map.get("HOME").map(PathBuf::from), Some(paths.home.clone()));
    assert_eq!(
        map.get("APPDATA").map(PathBuf::from),
        Some(paths.appdata.clone())
    );
    assert_eq!(
        map.get("LOCALAPPDATA").map(PathBuf::from),
        Some(paths.localappdata.clone())
    );
    assert_eq!(
        map.get("RUNE_DIRS_ROOT").map(PathBuf::from),
        Some(paths.rune_dirs.clone())
    );
    assert_eq!(
        map.get("ANVIL_INSTALLER_PROGRAMS_DIR").map(PathBuf::from),
        Some(paths.programs.clone())
    );
    assert_eq!(
        map.get("ANVIL_INSTALLER_DESKTOP_DIR").map(PathBuf::from),
        Some(paths.desktop.clone())
    );
    assert!(
        !map.get("PATH")
            .expect("isolated PATH")
            .to_ascii_lowercase()
            .contains("node_modules"),
        "PATH must not inherit repository/global tool directories"
    );
    let allowed = [
        "SystemRoot",
        "WINDIR",
        "ComSpec",
        "OS",
        "PATHEXT",
        "NUMBER_OF_PROCESSORS",
        "PROCESSOR_ARCHITECTURE",
        "SystemDrive",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "PATH",
        "USERPROFILE",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "RUNE_DIRS_ROOT",
        "ANVIL_MCP_CONFIG",
        "ANVIL_AUTH_FILE",
        "ANVIL_SEARCH_PROVIDER",
        "ANVIL_SANDBOX_PREPARE",
        "OPENCODE_API_KEY",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "ANVIL_INSTALLER_PROGRAMS_DIR",
        "ANVIL_INSTALLER_DESKTOP_DIR",
    ];
    for key in map.keys() {
        assert!(
            allowed.contains(&key.as_str()),
            "isolated child environment unexpectedly inherited key {key}"
        );
    }
    let mut command = Command::new("unused");
    command.env_clear();
    for (key, value) in &envs {
        command.env(key, value);
    }
    let applied: BTreeMap<String, String> = command
        .get_envs()
        .filter_map(|(key, value)| {
            Some((
                key.to_string_lossy().into_owned(),
                value?.to_string_lossy().into_owned(),
            ))
        })
        .collect();
    assert_eq!(applied, map);
}

#[test]
fn packaged_documentation_and_installer_sources_keep_accuracy_and_safety_contracts() {
    let packaging = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("packaging")
        .join("windows");
    let readme = fs::read_to_string(packaging.join("README.txt")).expect("packaged README source");
    let readme_normalized = readme.split_whitespace().collect::<Vec<_>>().join(" ");
    for expected in [
        "unauthenticated loopback",
        "not an authentication boundary",
        "readiness token",
        "any other local program",
        "manifest.json",
        "preserved",
        "unrelated same-name shortcuts",
        "ANVIL_INSTALLER_PROGRAMS_DIR",
        "ANVIL_INSTALLER_DESKTOP_DIR",
    ] {
        assert!(
            readme_normalized.contains(expected),
            "README.txt source must document {expected}"
        );
    }
    for forbidden in [
        "Only the Anvil Desktop application may connect",
        "remain outside that boundary",
    ] {
        assert!(
            !readme.contains(forbidden),
            "README.txt source must not contain the false claim: {forbidden}"
        );
    }
    let core = fs::read_to_string(packaging.join("installer").join("InstallerCore.cs"))
        .expect("read InstallerCore.cs");
    for expected in [
        "manifest_sha256",
        "EnsureNoReparseTraversal",
        "EnsureNoReparseTree",
        "BuildOwnedDeletionPlan",
        "ValidateShortcutDestinations",
        "overlaps Anvil Desktop user data",
        "EnsureFilesDeletable",
        "DeleteDisposableTree",
        "Recovery copies were preserved",
    ] {
        assert!(
            core.contains(expected),
            "InstallerCore.cs must keep safety mechanism {expected}"
        );
    }
    let listing = core.to_ascii_lowercase();
    assert!(
        !listing.contains("cmd.exe") && !listing.contains("ping -n 2"),
        "InstallerCore.cs must not schedule shell-based self deletion"
    );
    let uninstaller = fs::read_to_string(packaging.join("installer").join("Uninstaller.cs"))
        .expect("read Uninstaller.cs");
    assert!(
        !uninstaller.to_ascii_lowercase().contains("cmd.exe") && !uninstaller.contains("ping -n 2"),
        "Uninstaller.cs must not spawn cmd.exe or ping for self deletion"
    );
    assert!(
        uninstaller.contains("RetainSelfWithoutShell"),
        "Uninstaller.cs must retain its temporary copy without shell execution"
    );
    let installer = fs::read_to_string(packaging.join("installer").join("Installer.cs"))
        .expect("read Installer.cs");
    assert!(
        installer.contains("/InstallDir requires a non-empty absolute path."),
        "Installer.cs must reject explicit empty /InstallDir"
    );
    let build = fs::read_to_string(packaging.join("build.ps1")).expect("read build.ps1");
    for expected in [
        "Assert-NoReparseChain",
        "Assert-TreeHasNoReparse",
        "Remove-DisposableTree",
        "Remove-SafeFile",
    ] {
        assert!(
            build.contains(expected),
            "build.ps1 must guard staging cleanup with {expected}"
        );
    }
}

// ---------------------------------------------------------------------------
// Task 1: package inventory, layout, manifest, licenses, and secret hygiene
// ---------------------------------------------------------------------------

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn package_layout_inventory_manifest_and_secret_hygiene() {
    let _guard = serial();
    require_artifacts();
    let stage = stage_dir();
    let stage_files = stage_relative_files();
    let stage_no_manifest = stage_relative_files_no_manifest();

    let required = [
        "anvil-desktop.exe",
        "server/runtime/bun.exe",
        "server/app/launcher.js",
        "server/app/index.js",
        "server/app/pyodide-worker.ts",
        "server/app/pyodide.asm.mjs",
        "server/app/pyodide.asm.wasm",
        "server/app/python_stdlib.zip",
        "server/app/pyodide-lock.json",
        "server/web/index.html",
        "server/web/fonts/openmono-1.001/OFL.txt",
        "server/web/fonts/openmono-1.001/OpenMono-Regular.woff2",
        "server/web/fonts/openmono-1.001/OpenMono-Bold.woff2",
        "server/web/fonts/openmono-1.001/OpenMono-Italic.woff2",
        "LICENSE",
        "THIRD_PARTY_NOTICES.txt",
        "README.txt",
        "licenses/OpenMono-OFL.txt",
        "Uninstall.exe",
        "manifest.json",
    ];
    for relative in required {
        let info = fs::metadata(stage.join(relative))
            .unwrap_or_else(|_| panic!("missing packaged file {relative}"));
        assert!(info.len() > 0, "packaged file is empty: {relative}");
    }

    let skill_count = stage_files
        .keys()
        .filter(|path| path.starts_with("server/skills/") && path.ends_with("/SKILL.md"))
        .count();
    assert_eq!(skill_count, BUILTIN_SKILLS.len(), "built-in skill count");
    for skill in BUILTIN_SKILLS {
        let relative = format!("server/skills/{skill}/SKILL.md");
        assert!(
            stage.join(&relative).is_file(),
            "packaged skill missing: {relative}"
        );
        assert_eq!(
            fs::read(stage.join(&relative)).expect("read packaged skill"),
            fs::read(
                repo_root()
                    .join("packages/skills/skills")
                    .join(skill)
                    .join("SKILL.md")
            )
            .expect("read source skill"),
            "packaged skill differs from source: {relative}"
        );
    }

    let bundled_skills = fs::read_dir(stage.join("server/skills"))
        .expect("read packaged skills dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_dir())
        .count();
    assert_eq!(bundled_skills, BUILTIN_SKILLS.len());

    for relative in stage_files.keys() {
        let lower = relative.to_ascii_lowercase();
        let components: Vec<&str> = lower.split('/').collect();
        for component in &components {
            assert!(
                !matches!(
                    *component,
                    "node_modules" | ".git" | ".github" | ".env" | ".anvil"
                ),
                "package must not contain development/secret path: {relative}"
            );
        }
        assert!(
            !component_is_env_file(&lower),
            "package must not contain .env files: {relative}"
        );
    }
    assert!(
        !stage_files.keys().any(|path| {
            path.contains("/target/")
                || path.starts_with("target/")
                || path.starts_with("packages/")
                || path.starts_with("apps/")
        }),
        "package must not contain repository source trees"
    );

    assert_eq!(
        fs::read(stage.join("LICENSE")).expect("packaged LICENSE"),
        fs::read(repo_root().join("LICENSE")).expect("root LICENSE"),
        "root MIT license must be shipped unchanged"
    );
    assert_eq!(
        fs::read(stage.join("licenses/OpenMono-OFL.txt")).expect("packaged OFL license"),
        fs::read(repo_root().join("apps/web/public/fonts/openmono-1.001/OFL.txt"))
            .expect("source OFL license"),
        "OpenMono OFL license must be shipped unchanged"
    );
    let readme = fs::read_to_string(stage.join("README.txt")).expect("packaged README");
    for expected in [
        "%APPDATA%",
        "OPENCODE_API_KEY",
        "ANVIL_SERVER_URL",
        "ANVIL_MCP_CONFIG",
        "No global Bun",
        "shutdown",
        "unauthenticated loopback",
        "not an authentication boundary",
        "readiness token",
        "manifest.json",
        "preserved",
    ] {
        assert!(
            readme.contains(expected),
            "README.txt must document {expected}"
        );
    }
    for forbidden in [
        "Only the Anvil Desktop application may connect",
        "remain outside that boundary",
    ] {
        assert!(
            !readme.contains(forbidden),
            "README.txt must not repeat the false exclusivity claim: {forbidden}"
        );
    }
    let notices = fs::read_to_string(stage.join("THIRD_PARTY_NOTICES.txt"))
        .expect("packaged THIRD_PARTY_NOTICES");
    assert!(notices.contains("OpenMono"));
    assert!(notices.contains("SIL Open Font License"));
    assert!(notices.contains("Pyodide"));
    assert!(notices.contains("Bun"));

    let manifest_path = stage.join("manifest.json");
    let manifest_text = fs::read_to_string(&manifest_path).expect("read manifest.json");
    assert!(
        manifest_text.contains("\"app\":  \"anvil-desktop\"")
            || manifest_text.contains("\"app\": \"anvil-desktop\"")
    );
    assert!(manifest_text.contains(APP_VERSION));
    let manifest_sha_count = manifest_text.matches("\"sha256\"").count();
    assert_eq!(
        manifest_sha_count,
        stage_no_manifest.len(),
        "manifest must hash every payload file except itself"
    );
    for relative in stage_no_manifest.keys() {
        assert!(
            manifest_text.contains(relative),
            "manifest missing payload path {relative}"
        );
    }

    let installer_info = fs::metadata(installer_path()).expect("installer metadata");
    let payload_info = fs::metadata(payload_zip_path()).expect("payload metadata");
    assert!(installer_info.len() > payload_info.len());
    let mut installer = File::open(installer_path()).expect("open installer");
    let total = installer.metadata().expect("installer metadata").len();
    use std::io::{Seek, SeekFrom};
    installer
        .seek(SeekFrom::End(-56))
        .expect("seek installer footer");
    let mut footer = [0u8; 56];
    installer
        .read_exact(&mut footer)
        .expect("read installer footer");
    assert_eq!(&footer[..8], b"ANVILPKG");
    let offset = i64::from_le_bytes(footer[8..16].try_into().unwrap());
    let length = i64::from_le_bytes(footer[16..24].try_into().unwrap());
    assert!(offset > 0 && length > 0);
    assert_eq!(
        offset as u64 + length as u64 + 56,
        total,
        "installer footer bounds must cover the embedded payload"
    );
    assert_eq!(length as u64, payload_info.len());

    // Secret hygiene is checked without reading any real root .env or credentials: the stage
    // inventory forbids development/secret paths and must not contain the synthetic sentinel
    // injected into every isolated child process environment by these tests.
    assert_no_synthetic_secret_in_tree(&stage, "packaged stage");

    let build_info =
        fs::read_to_string(package_root().join("build-info.json")).expect("read build-info.json");
    assert!(build_info.contains(&payload_info.len().to_string()));
    assert!(build_info.contains(&installer_info.len().to_string()));
}

fn component_is_env_file(lower_path: &str) -> bool {
    lower_path
        .split('/')
        .any(|component| component == ".env" || component.starts_with(".env."))
}

// ---------------------------------------------------------------------------
// Task 2: installer isolation, upgrade/rollback/uninstall safety and shortcuts
// ---------------------------------------------------------------------------

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn installer_isolated_upgrade_rollback_uninstall_shortcuts_and_path_safety() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("installer lifecycle");
    let paths = IsolatedPaths::create(&root);

    // Dangerous / unsupported paths fail without touching existing content.
    let unowned = root.join("Not Ours");
    fs::create_dir_all(&unowned).expect("create unowned dir");
    fs::write(unowned.join("keep.txt"), "keep-unowned").expect("write unowned file");
    let rejected = install_no_shell(&paths, &root, &unowned, &[]);
    assert!(
        !rejected.success(),
        "installer must reject unowned existing directory"
    );
    assert_eq!(
        fs::read_to_string(unowned.join("keep.txt")).expect("keep unowned file"),
        "keep-unowned"
    );
    assert!(!unowned.join(".anvil-install").exists());
    assert!(!unowned.join("anvil-desktop.exe").exists());

    let drive_root = format!(
        "{}\\",
        system_env_value("SystemDrive").unwrap_or_else(|| "C:".to_owned())
    );
    let root_rejected = run_program(
        &installer_path(),
        &installer_args(Path::new(&drive_root), &root.join("root-rejected.log")),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !root_rejected.success(),
        "installer must reject a drive root"
    );
    let relative_rejected = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            r"/InstallDir=relative-install".to_owned(),
            "/NoShellIntegration".to_owned(),
            "/NoLaunch".to_owned(),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !relative_rejected.success(),
        "installer must reject relative install paths"
    );

    // Isolated install into a path containing spaces.
    let install_dir = root.join("Install Dir With Spaces");
    let installed = install_no_shell(&paths, &root, &install_dir, &[]);
    assert!(
        installed.success(),
        "isolated installer failed: {}",
        installed.diagnostics()
    );
    assert_installed_matches_stage(&install_dir);
    assert!(
        !root
            .join("shell")
            .join("Programs")
            .join("Anvil Desktop")
            .exists(),
        "NoShellIntegration must not create Start Menu shortcuts"
    );
    assert!(
        !root
            .join("shell")
            .join("Desktop")
            .join("Anvil Desktop.lnk")
            .exists(),
        "NoShellIntegration must not create a desktop shortcut"
    );
    assert!(
        !paths.app_data_dir().exists(),
        "installation must not create or touch per-user app data"
    );

    // Upgrade retains the previous build, restores packed files, and rollback restores it.
    let readme_path = install_dir.join("README.txt");
    let mut first_readme = fs::read_to_string(&readme_path).expect("read installed README");
    first_readme.push_str("\nFIRST_BUILD_MARKER\n");
    fs::write(&readme_path, &first_readme).expect("mark first installed README");
    let upgraded = install_no_shell(&paths, &root, &install_dir, &[]);
    assert!(
        upgraded.success(),
        "upgrade failed: {}",
        upgraded.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("read upgraded README"),
        fs::read_to_string(stage_dir().join("README.txt")).expect("read stage README"),
        "upgrade must restore packaged files"
    );
    let backup_dir = PathBuf::from(format!("{}.anvil-backup", install_dir.display()));
    assert!(
        backup_dir.is_dir(),
        "upgrade must retain prior build backup"
    );
    assert!(
        fs::read_to_string(backup_dir.join("README.txt"))
            .expect("read backup README")
            .contains("FIRST_BUILD_MARKER")
    );

    let rollback_log = root.join("rollback.log");
    let rolled_back = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Rollback".to_owned(),
            format!("/InstallDir={}", install_dir.display()),
            format!("/LogFile={}", rollback_log.display()),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        rolled_back.success(),
        "rollback failed: {}",
        rolled_back.diagnostics()
    );
    assert!(
        fs::read_to_string(&readme_path)
            .expect("read rolled-back README")
            .contains("FIRST_BUILD_MARKER"),
        "rollback must restore the previous build"
    );
    assert!(
        fs::read_to_string(backup_dir.join("README.txt"))
            .expect("read rotated backup README")
            .contains("The bundled local server runs on loopback only"),
        "rollback must keep the replaced version as the new backup"
    );

    // Collision with an unowned backup path fails before modifying the working install.
    let collision_dir = root.join("Collision Install");
    let collision = install_no_shell(&paths, &root, &collision_dir, &[]);
    assert!(collision.success(), "collision baseline install failed");
    let collision_readme = collision_dir.join("README.txt");
    fs::write(&collision_readme, "KEEP_WORKING_BUILD\n").expect("mark collision README");
    let foreign_backup = PathBuf::from(format!("{}.anvil-backup", collision_dir.display()));
    fs::create_dir_all(&foreign_backup).expect("create foreign backup dir");
    fs::write(foreign_backup.join("foreign.txt"), "do-not-delete").expect("write foreign file");
    let collision_upgrade = install_no_shell(&paths, &root, &collision_dir, &[]);
    assert!(
        !collision_upgrade.success(),
        "installer must refuse an unowned backup path"
    );
    assert_eq!(
        fs::read_to_string(&collision_readme).expect("read preserved README"),
        "KEEP_WORKING_BUILD\n",
        "failed upgrade must preserve the prior working install"
    );
    assert_eq!(
        fs::read_to_string(foreign_backup.join("foreign.txt")).expect("read foreign file"),
        "do-not-delete",
        "failed upgrade must not delete unrelated backup content"
    );

    // Rollback without any previous version fails and leaves the install intact.
    let no_backup_dir = root.join("No Backup");
    let no_backup = install_no_shell(&paths, &root, &no_backup_dir, &[]);
    assert!(no_backup.success(), "no-backup baseline install failed");
    let no_backup_rollback = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Rollback".to_owned(),
            format!("/InstallDir={}", no_backup_dir.display()),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !no_backup_rollback.success(),
        "rollback without backup must fail"
    );
    assert_installed_matches_stage(&no_backup_dir);

    // Uninstall refuses unowned directories and standalone uninstaller outside installs.
    let unowned_uninstall = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Uninstall".to_owned(),
            format!("/InstallDir={}", unowned.display()),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !unowned_uninstall.success(),
        "uninstaller must refuse unowned directories"
    );
    assert_eq!(
        fs::read_to_string(unowned.join("keep.txt")).expect("keep unowned file after uninstall"),
        "keep-unowned"
    );
    let standalone_uninstaller = root.join("Standalone Uninstall.exe");
    fs::copy(install_dir.join("Uninstall.exe"), &standalone_uninstaller)
        .expect("copy standalone uninstaller");
    let standalone = run_program(
        &standalone_uninstaller,
        &["/S".to_owned()],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !standalone.success(),
        "standalone uninstaller must refuse to run outside an owned installation"
    );
    assert!(standalone_uninstaller.exists());

    // Normal uninstall via AppData override creates real .lnk shortcuts in isolated dirs.
    let shell_install_dir = root.join("Shell Integration Install");
    let shell_overrides = [
        (
            "ANVIL_INSTALLER_PROGRAMS_DIR",
            paths.programs.to_string_lossy().to_string(),
        ),
        (
            "ANVIL_INSTALLER_DESKTOP_DIR",
            paths.desktop.to_string_lossy().to_string(),
        ),
    ];
    let shell_override_refs: Vec<(&str, &str)> = shell_overrides
        .iter()
        .map(|(key, value)| (*key, value.as_str()))
        .collect();
    let shell_log = root.join("shell-install.log");
    let shell_install = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            format!("/InstallDir={}", shell_install_dir.display()),
            "/NoLaunch".to_owned(),
            format!("/LogFile={}", shell_log.display()),
        ],
        &paths.temp,
        &paths.envs(&shell_override_refs),
    );
    assert!(
        shell_install.success(),
        "shell integration install failed: {}",
        shell_install.diagnostics()
    );
    let start_menu_shortcut = paths
        .programs
        .join("Anvil Desktop")
        .join("Anvil Desktop.lnk");
    let uninstall_shortcut = paths
        .programs
        .join("Anvil Desktop")
        .join("Uninstall Anvil Desktop.lnk");
    let desktop_shortcut = paths.desktop.join("Anvil Desktop.lnk");
    for shortcut in [&start_menu_shortcut, &uninstall_shortcut, &desktop_shortcut] {
        let info = fs::metadata(shortcut)
            .unwrap_or_else(|_| panic!("shortcut missing at {}", shortcut.display()));
        assert!(info.len() > 0, "shortcut must be non-empty");
    }
    let shell_envs = paths.envs(&shell_override_refs);
    assert_eq!(
        PathBuf::from(wait_for_shortcut_translation(
            &start_menu_shortcut,
            &shell_envs,
            &paths
        )),
        shell_install_dir.join("anvil-desktop.exe"),
        "Start Menu shortcut must target the installed desktop exe"
    );
    assert_eq!(
        PathBuf::from(wait_for_shortcut_translation(
            &uninstall_shortcut,
            &shell_envs,
            &paths
        )),
        shell_install_dir.join("Uninstall.exe"),
        "Start Menu uninstall shortcut must target the installed uninstaller"
    );
    assert_eq!(
        PathBuf::from(wait_for_shortcut_translation(
            &desktop_shortcut,
            &shell_envs,
            &paths
        )),
        shell_install_dir.join("anvil-desktop.exe"),
        "desktop shortcut must target the installed desktop exe"
    );

    let user_data = root.join("isolated user data");
    fs::create_dir_all(&user_data).expect("create user data sentinel dir");
    fs::write(user_data.join("keep-user-data.txt"), "conversations stay")
        .expect("write user data sentinel");
    let sibling = root.join("keep-sibling.txt");
    fs::write(&sibling, "unrelated sibling").expect("write sibling sentinel");

    let uninstall_log = root.join("shell-uninstall.log");
    let uninstall = run_program(
        &shell_install_dir.join("Uninstall.exe"),
        &[
            "/S".to_owned(),
            format!("/LogFile={}", uninstall_log.display()),
        ],
        &paths.temp,
        &shell_envs,
    );
    assert_eq!(
        uninstall.code(),
        Some(0),
        "uninstaller launcher failed: {}",
        uninstall.diagnostics()
    );
    assert!(
        wait_for_dir_gone(&shell_install_dir, Duration::from_secs(25)),
        "uninstaller did not remove the owned install dir; log:\n{}",
        fs::read_to_string(&uninstall_log).unwrap_or_default()
    );
    for shortcut in [&start_menu_shortcut, &uninstall_shortcut, &desktop_shortcut] {
        assert!(
            !shortcut.exists(),
            "uninstall must remove owned shortcut {}",
            shortcut.display()
        );
    }
    assert!(
        !paths.programs.join("Anvil Desktop").exists(),
        "empty owned Start Menu folder should be removed"
    );
    assert!(
        sibling.exists(),
        "uninstall must not remove unrelated sibling files"
    );
    assert_eq!(
        fs::read_to_string(user_data.join("keep-user-data.txt")).expect("keep user data"),
        "conversations stay"
    );

    // Uninstall the first install (with an owned rollback backup) and confirm scope.
    let uninstall_first = run_program(
        &install_dir.join("Uninstall.exe"),
        &["/S".to_owned(), "/NoShellIntegration".to_owned()],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert_eq!(
        uninstall_first.code(),
        Some(0),
        "uninstaller failed: {}",
        uninstall_first.diagnostics()
    );
    assert!(
        wait_for_dir_gone(&install_dir.join("manifest.json"), Duration::from_secs(25)),
        "uninstaller did not remove owned package files"
    );
    assert!(
        wait_for_dir_gone(&backup_dir, Duration::from_secs(10)),
        "uninstaller did not remove the owned backup dir"
    );
    assert!(
        !install_dir.join(".anvil-install").exists()
            && !install_dir.join("anvil-desktop.exe").exists()
            && !install_dir.join("Uninstall.exe").exists(),
        "uninstall must remove validated package files and metadata"
    );
    assert_eq!(
        fs::read_to_string(install_dir.join("README.txt")).expect("preserved modified README"),
        first_readme,
        "uninstall must preserve a user-modified package file instead of deleting it"
    );
    assert!(sibling.exists());
    assert!(user_data.join("keep-user-data.txt").exists());
}

// ---------------------------------------------------------------------------
// General installer ownership, recovery, and shortcut safety regressions
// ---------------------------------------------------------------------------

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn uninstall_preserves_unrelated_files_and_fails_closed_on_invalid_metadata_data_overlap_and_reparse()
 {
    let _guard = serial();
    require_artifacts();
    let root = test_root("uninstall safety regression");
    let paths = IsolatedPaths::create(&root);

    // Unrelated top-level and nested files must survive uninstall, while verified package
    // files and ownership metadata are removed.
    let install_dir = root.join("Install With Extras");
    let installed = install_no_shell(&paths, &root, &install_dir, &[]);
    assert!(
        installed.success(),
        "baseline install failed: {}",
        installed.diagnostics()
    );
    fs::write(
        install_dir.join("additional-file.txt"),
        "keep top-level file",
    )
    .expect("write unrelated top-level file");
    let nested = install_dir.join("nested").join("deep");
    fs::create_dir_all(&nested).expect("create unrelated nested dir");
    let nested_bytes = b"\x00\x01nested user data keep\xff".to_vec();
    fs::write(nested.join("extra.bin"), &nested_bytes).expect("write unrelated nested file");
    let uninstall_log = root.join("uninstall-extras.log");
    let uninstalled = run_program(
        &installer_path(),
        &uninstall_args(&install_dir, &uninstall_log),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        uninstalled.success(),
        "uninstall with unrelated files failed: {}",
        uninstalled.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(install_dir.join("additional-file.txt")).expect("read preserved file"),
        "keep top-level file"
    );
    assert_eq!(
        fs::read(nested.join("extra.bin")).expect("read preserved nested file"),
        nested_bytes
    );
    for removed in [
        "anvil-desktop.exe",
        "Uninstall.exe",
        "manifest.json",
        ".anvil-install",
        "server/app/index.js",
    ] {
        assert!(
            !install_dir.join(removed).exists(),
            "uninstall must remove verified package file {removed}"
        );
    }
    let uninstall_log_text = fs::read_to_string(&uninstall_log).unwrap_or_default();
    assert!(
        uninstall_log_text.contains("Preserved"),
        "uninstall log should report preserved items: {uninstall_log_text}"
    );
    assert_no_synthetic_secret_in_tree(&install_dir, "uninstalled leftovers");

    // Tampered manifest metadata must fail closed before mutation.
    let tampered_dir = root.join("Tampered Manifest");
    assert!(
        install_no_shell(&paths, &root, &tampered_dir, &[]).success(),
        "tampered baseline install failed"
    );
    let manifest_path = tampered_dir.join("manifest.json");
    let mut manifest_bytes = fs::read(&manifest_path).expect("read manifest");
    manifest_bytes.extend_from_slice(b"\n");
    fs::write(&manifest_path, &manifest_bytes).expect("tamper manifest");
    let tampered_log = root.join("tampered-uninstall.log");
    let tampered = run_program(
        &installer_path(),
        &uninstall_args(&tampered_dir, &tampered_log),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !tampered.success(),
        "uninstall must reject tampered manifest metadata"
    );
    assert!(
        tampered_dir.join("anvil-desktop.exe").is_file()
            && tampered_dir.join(".anvil-install").is_file()
            && manifest_path.is_file(),
        "tampered metadata failure must occur before mutation"
    );
    assert!(
        tampered.stderr.to_ascii_lowercase().contains("metadata")
            || tampered.stderr.to_ascii_lowercase().contains("manifest")
            || tampered.stderr.to_ascii_lowercase().contains("owned"),
        "tampered metadata failure should explain ownership/manifest verification: {}",
        tampered.diagnostics()
    );

    // A reparse point inside the install tree must fail closed before mutation and must not
    // follow or damage the junction target.
    let reparse_dir = root.join("Reparse Install");
    assert!(
        install_no_shell(&paths, &root, &reparse_dir, &[]).success(),
        "reparse baseline install failed"
    );
    let external = root.join("outside-junction-target");
    fs::create_dir_all(&external).expect("create external junction target");
    fs::write(external.join("victim.txt"), "victim-data").expect("write external victim");
    make_junction(&reparse_dir.join("linked-outside"), &external, &paths);
    let reparse_log = root.join("reparse-uninstall.log");
    let reparse = run_program(
        &installer_path(),
        &uninstall_args(&reparse_dir, &reparse_log),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !reparse.success(),
        "uninstall must reject reparse traversal"
    );
    assert_eq!(
        fs::read_to_string(external.join("victim.txt")).expect("read external victim"),
        "victim-data"
    );
    assert!(
        reparse_dir.join("anvil-desktop.exe").is_file()
            && reparse_dir.join(".anvil-install").is_file(),
        "reparse failure must occur before mutation"
    );
    assert!(
        reparse.stderr.to_ascii_lowercase().contains("reparse"),
        "reparse failure should explain reparse rejection: {}",
        reparse.diagnostics()
    );

    // Explicit empty /InstallDir and data-root overlap must be rejected without touching the
    // real or overridden user-data roots or the default per-user install location.
    for empty_arg in ["/InstallDir=", "/InstallDir=   ", "/InstallDir=\"\""] {
        let empty_log = root.join("empty-install-dir.log");
        let empty = run_program(
            &installer_path(),
            &[
                "/S".to_owned(),
                empty_arg.to_owned(),
                "/NoShellIntegration".to_owned(),
                "/NoLaunch".to_owned(),
                format!("/LogFile={}", empty_log.display()),
            ],
            &paths.temp,
            &paths.envs(&[]),
        );
        assert!(
            !empty.success(),
            "installer must reject explicit empty {empty_arg}"
        );
        assert!(
            !paths
                .localappdata
                .join("Programs")
                .join("Anvil Desktop")
                .exists(),
            "explicit empty /InstallDir must not fall back to the default install path"
        );
    }
    let data_candidates = [
        paths
            .appdata
            .join("com.anvil.desktop")
            .join("Nested Install"),
        paths.rune_dirs.join("data").join("com.anvil.desktop"),
        paths
            .rune_dirs
            .join("data")
            .join("com.anvil.desktop")
            .join("Nested Install"),
    ];
    for (index, candidate) in data_candidates.iter().enumerate() {
        let overlap_log = root.join(format!("overlap-install-{index}.log"));
        let overlap = run_program(
            &installer_path(),
            &installer_args(candidate, &overlap_log),
            &paths.temp,
            &paths.envs(&[]),
        );
        assert!(
            !overlap.success(),
            "installer must reject path overlapping Anvil data root {}: {}",
            candidate.display(),
            overlap.diagnostics()
        );
        assert!(
            !candidate.join("anvil-desktop.exe").exists()
                && !candidate.join(".anvil-install").exists(),
            "rejected data-root overlap must not mutate {}",
            candidate.display()
        );
    }

    let backup_target = root.join("Overlap Backup Target");
    let backup_overlap_root = root.join("Overlap Backup Target.anvil-backup");
    let backup_overlap_root_text = backup_overlap_root.to_string_lossy().into_owned();
    let backup_overlap_log = root.join("overlap-backup.log");
    let backup_overlap = run_program(
        &installer_path(),
        &installer_args(&backup_target, &backup_overlap_log),
        &paths.temp,
        &paths.envs(&[("RUNE_DIRS_ROOT", backup_overlap_root_text.as_str())]),
    );
    assert!(
        !backup_overlap.success(),
        "installer must reject a backup path overlapping the Anvil data root: {}",
        backup_overlap.diagnostics()
    );
    assert!(
        !backup_target.join("anvil-desktop.exe").exists()
            && !backup_target.join(".anvil-install").exists()
            && !backup_overlap_root.exists(),
        "backup/data-root overlap rejection must not mutate either path"
    );

    // A reparse point at the install path itself must be rejected.
    let real_target = root.join("real-install-target");
    fs::create_dir_all(&real_target).expect("create real install target");
    let junction_target = root.join("junction-install-target");
    make_junction(&junction_target, &real_target, &paths);
    let junction_log = root.join("junction-install.log");
    let junction_install = run_program(
        &installer_path(),
        &installer_args(&junction_target, &junction_log),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !junction_install.success(),
        "installer must reject a reparse point install path"
    );
    assert!(
        !real_target.join("anvil-desktop.exe").exists()
            && !real_target.join(".anvil-install").exists(),
        "reparse install target must remain untouched"
    );
}

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn unrelated_same_name_shortcuts_are_not_overwritten_or_deleted() {
    let _guard = serial();
    require_artifacts();

    // Install must refuse before mutation when a same-name shortcut belongs to something else.
    let collision_root = test_root("shortcut install collision");
    let collision_paths = IsolatedPaths::create(&collision_root);
    let collision_envs = collision_paths.envs(&[]);
    let unrelated_target = collision_root.join("Unrelated App.exe");
    fs::write(&unrelated_target, "not an executable").expect("create unrelated target sentinel");
    let desktop_lnk = collision_paths.desktop.join("Anvil Desktop.lnk");
    write_shortcut(
        &desktop_lnk,
        &unrelated_target,
        &collision_envs,
        &collision_paths,
    );
    let collision_install = collision_root.join("Collision Install");
    let collision_log = collision_root.join("collision-install.log");
    let collision = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            format!("/InstallDir={}", collision_install.display()),
            "/NoLaunch".to_owned(),
            format!("/LogFile={}", collision_log.display()),
        ],
        &collision_paths.temp,
        &collision_envs,
    );
    assert!(
        !collision.success(),
        "installer must reject an unrelated same-name shortcut: {}",
        collision.diagnostics()
    );
    assert!(
        !collision_install.join("anvil-desktop.exe").exists()
            && !collision_install.join(".anvil-install").exists(),
        "shortcut collision must fail before installing files"
    );
    assert_eq!(
        PathBuf::from(wait_for_shortcut_translation(
            &desktop_lnk,
            &collision_envs,
            &collision_paths
        )),
        unrelated_target,
        "unrelated desktop shortcut target must remain unchanged"
    );

    // Uninstall must leave an unrelated same-name shortcut and unrelated Start Menu content.
    let uninstall_root = test_root("shortcut uninstall preservation");
    let uninstall_paths = IsolatedPaths::create(&uninstall_root);
    let uninstall_envs = uninstall_paths.envs(&[]);
    let install_dir = uninstall_root.join("Shell Install For Uninstall");
    let install_log = uninstall_root.join("shell-install.log");
    let installed = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            format!("/InstallDir={}", install_dir.display()),
            "/NoLaunch".to_owned(),
            format!("/LogFile={}", install_log.display()),
        ],
        &uninstall_paths.temp,
        &uninstall_envs,
    );
    assert!(
        installed.success(),
        "shell integration baseline install failed: {}",
        installed.diagnostics()
    );
    let unrelated_uninstall_target = uninstall_root.join("Unrelated Uninstall Shortcut.exe");
    fs::write(&unrelated_uninstall_target, "sentinel").expect("write unrelated shortcut target");
    let desktop_lnk = uninstall_paths.desktop.join("Anvil Desktop.lnk");
    write_shortcut(
        &desktop_lnk,
        &unrelated_uninstall_target,
        &uninstall_envs,
        &uninstall_paths,
    );
    let start_menu_dir = uninstall_paths.programs.join("Anvil Desktop");
    fs::write(start_menu_dir.join("keep-unrelated.txt"), "keep start menu")
        .expect("write unrelated Start Menu file");
    let uninstall_log = uninstall_root.join("shell-uninstall.log");
    let uninstalled = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Uninstall".to_owned(),
            format!("/InstallDir={}", install_dir.display()),
            "/NoLaunch".to_owned(),
            format!("/LogFile={}", uninstall_log.display()),
        ],
        &uninstall_paths.temp,
        &uninstall_envs,
    );
    assert!(
        uninstalled.success(),
        "uninstall with unrelated shortcut/file failed: {}",
        uninstalled.diagnostics()
    );
    assert!(
        !install_dir.exists(),
        "owned install directory should be removed when it contains only package files"
    );
    assert_eq!(
        PathBuf::from(wait_for_shortcut_translation(
            &desktop_lnk,
            &uninstall_envs,
            &uninstall_paths
        )),
        unrelated_uninstall_target,
        "uninstall must not delete an unrelated same-name desktop shortcut"
    );
    assert_eq!(
        fs::read_to_string(start_menu_dir.join("keep-unrelated.txt"))
            .expect("read unrelated Start Menu file"),
        "keep start menu"
    );
    assert!(
        !start_menu_dir.join("Anvil Desktop.lnk").exists()
            && !start_menu_dir.join("Uninstall Anvil Desktop.lnk").exists(),
        "uninstall must remove owned Start Menu shortcuts"
    );
}

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn failed_upgrade_rotation_and_rollback_preserve_working_install_and_backup() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("recovery safety");
    let paths = IsolatedPaths::create(&root);
    let install_dir = root.join("Recovery Install");
    let backup_dir = PathBuf::from(format!("{}.anvil-backup", install_dir.display()));
    assert!(
        install_no_shell(&paths, &root, &install_dir, &[]).success(),
        "baseline install failed"
    );
    assert!(
        install_no_shell(&paths, &root, &install_dir, &[]).success(),
        "first upgrade to create backup failed"
    );
    assert!(backup_dir.is_dir(), "upgrade must create a backup");
    let readme_path = install_dir.join("README.txt");
    let current_readme = fs::read_to_string(&readme_path).expect("read current README");
    let marked_current = format!("{current_readme}\nCURRENT_WORKING_BUILD\n");
    fs::write(&readme_path, &marked_current).expect("mark current install README");
    let backup_readme_original =
        fs::read_to_string(backup_dir.join("README.txt")).expect("read backup README");
    assert!(!backup_readme_original.contains("CURRENT_WORKING_BUILD"));

    // Locking the backup directory makes the upgrade's backup rotation fail after the new
    // target has already been staged; the installer must restore the prior install and backup.
    let backup_lock = lock_directory_exclusive(&backup_dir);
    let failed_upgrade = install_no_shell(&paths, &root, &install_dir, &[]);
    drop(backup_lock);
    assert!(
        !failed_upgrade.success(),
        "upgrade must fail while the backup directory is locked"
    );
    assert!(
        failed_upgrade.stderr.contains("Upgrade failed")
            && (failed_upgrade.stderr.contains("restored")
                || failed_upgrade.stderr.contains("preserved")),
        "upgrade rotation failure should report recovery: {}",
        failed_upgrade.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("read restored README"),
        marked_current,
        "failed upgrade must restore the prior working install"
    );
    assert_eq!(
        fs::read_to_string(backup_dir.join("README.txt")).expect("read preserved backup README"),
        backup_readme_original,
        "failed upgrade must preserve the existing backup"
    );
    assert!(
        install_dir.join(".anvil-install").is_file() && backup_dir.join(".anvil-install").is_file(),
        "failed upgrade must leave valid installation and backup metadata"
    );
    let leftover_after_locked_upgrade: Vec<String> = fs::read_dir(&root)
        .expect("read test root")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".anvil-"))
        .collect();
    assert!(
        leftover_after_locked_upgrade.is_empty(),
        "restored failed upgrade should not leave temporary directories: {leftover_after_locked_upgrade:?}"
    );

    // An owned backup containing an unrelated file must fail before any mutation so the
    // unrelated backup file and working install survive untouched.
    let backup_extra = backup_dir.join("additional-backup-file.txt");
    fs::write(&backup_extra, "keep unrelated backup file").expect("write unrelated backup file");
    let blocked_upgrade = install_no_shell(&paths, &root, &install_dir, &[]);
    assert!(
        !blocked_upgrade.success(),
        "upgrade must refuse to replace a backup containing unrelated files"
    );
    assert!(
        blocked_upgrade
            .stderr
            .to_ascii_lowercase()
            .contains("unrelated")
            || blocked_upgrade
                .stderr
                .to_ascii_lowercase()
                .contains("refusing"),
        "backup refusal should explain unrelated-file preservation: {}",
        blocked_upgrade.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("read working README after refusal"),
        marked_current
    );
    assert_eq!(
        fs::read_to_string(&backup_extra).expect("read unrelated backup file"),
        "keep unrelated backup file"
    );
    assert_eq!(
        fs::read_to_string(backup_dir.join("README.txt"))
            .expect("read backup README after refusal"),
        backup_readme_original
    );
    fs::remove_file(&backup_extra).expect("remove unrelated backup file after assertion");

    // Locking the backup directory during rollback makes the version swap fail; the current
    // installation must be restored and the backup left intact.
    let rollback_lock = lock_directory_exclusive(&backup_dir);
    let failed_rollback_log = root.join("rollback-failed.log");
    let failed_rollback = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Rollback".to_owned(),
            format!("/InstallDir={}", install_dir.display()),
            format!("/LogFile={}", failed_rollback_log.display()),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    drop(rollback_lock);
    assert!(
        !failed_rollback.success(),
        "rollback must fail while the backup directory is locked"
    );
    assert!(
        failed_rollback.stderr.contains("Rollback failed")
            && (failed_rollback.stderr.contains("restored")
                || failed_rollback.stderr.contains("preserved")),
        "rollback swap failure should report recovery: {}",
        failed_rollback.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("read current README after failed rollback"),
        marked_current,
        "failed rollback must restore the current installation"
    );
    assert_eq!(
        fs::read_to_string(backup_dir.join("README.txt"))
            .expect("read backup README after failure"),
        backup_readme_original,
        "failed rollback must preserve the previous backup"
    );
    let leftover_after_failed_rollback: Vec<String> = fs::read_dir(&root)
        .expect("read test root")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(".anvil-"))
        .collect();
    assert!(
        leftover_after_failed_rollback.is_empty(),
        "failed rollback with successful restoration must not leave recovery directories: {leftover_after_failed_rollback:?}"
    );

    // Unlocked rollback succeeds and rotates the replaced version into the backup.
    let good_rollback_log = root.join("rollback-success.log");
    let rollback = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Rollback".to_owned(),
            format!("/InstallDir={}", install_dir.display()),
            format!("/LogFile={}", good_rollback_log.display()),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        rollback.success(),
        "unlocked rollback failed: {}",
        rollback.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("read rolled-back README"),
        backup_readme_original
    );
    assert_eq!(
        fs::read_to_string(backup_dir.join("README.txt")).expect("read rotated backup README"),
        marked_current
    );

    // Simulate the final rollback backup-rotation rename failing after the backup has already
    // moved to the target. The current installation must remain in a recovery directory and
    // never be deleted. A watcher occupies the vacated backup path during the rollback window.
    let current_before_watch = fs::read_to_string(&readme_path).expect("read current before watch");
    let backup_for_watcher = backup_dir.clone();
    let stop_watcher = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_watcher_thread = stop_watcher.clone();
    let watcher = thread::spawn(move || {
        while !stop_watcher_thread.load(Ordering::SeqCst) {
            if !backup_for_watcher.exists() && fs::create_dir(&backup_for_watcher).is_ok() {
                return true;
            }
            thread::yield_now();
        }
        false
    });
    let watcher_log = root.join("rollback-rotate-failure.log");
    let rotate_failed = run_program(
        &installer_path(),
        &[
            "/S".to_owned(),
            "/Rollback".to_owned(),
            format!("/InstallDir={}", install_dir.display()),
            format!("/LogFile={}", watcher_log.display()),
        ],
        &paths.temp,
        &paths.envs(&[]),
    );
    stop_watcher.store(true, Ordering::SeqCst);
    let watcher_created_backup = watcher.join().unwrap_or(false);
    assert!(
        watcher_created_backup,
        "test watcher did not observe the vacated backup path; rollback may have completed too quickly"
    );
    assert!(
        !rotate_failed.success(),
        "rollback must fail when the final backup rotation cannot rename: {}",
        rotate_failed.diagnostics()
    );
    assert!(
        rotate_failed
            .stderr
            .contains("Recovery copies were preserved")
            || rotate_failed
                .stderr
                .contains("recovery copies were preserved")
            || rotate_failed.stderr.contains("retained"),
        "rollback rotation failure should report retained recovery copies: {}",
        rotate_failed.diagnostics()
    );
    let recovery_dirs: Vec<PathBuf> = fs::read_dir(&root)
        .expect("read test root")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(".anvil-rollback-"))
        })
        .collect();
    assert_eq!(
        recovery_dirs.len(),
        1,
        "rollback rotation failure must preserve exactly one recovery directory: {recovery_dirs:?}"
    );
    assert_eq!(
        fs::read_to_string(recovery_dirs[0].join("README.txt"))
            .expect("read retained current README"),
        current_before_watch,
        "retained recovery directory must hold the replaced current installation"
    );
    assert!(
        install_dir.join(".anvil-install").is_file(),
        "target should contain the restored/previous version after partial rollback"
    );
}

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn in_use_uninstall_fails_safely_before_mutation() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("in-use uninstall");
    let paths = IsolatedPaths::create(&root);
    let install_dir = root.join("In Use Install");
    let installed = install_no_shell(&paths, &root, &install_dir, &[]);
    assert!(
        installed.success(),
        "in-use baseline install failed: {}",
        installed.diagnostics()
    );
    let extra = install_dir.join("additional-user-file.txt");
    fs::write(&extra, "user file stays").expect("write unrelated file before in-use uninstall");
    let readme = install_dir.join("README.txt");
    let readme_before = fs::read_to_string(&readme).expect("read README before locked uninstall");
    let exe_lock = lock_file_exclusive(&install_dir.join("anvil-desktop.exe"));
    let log = root.join("in-use-uninstall.log");
    let failed = run_program(
        &installer_path(),
        &uninstall_args(&install_dir, &log),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        !failed.success(),
        "uninstall must fail while a package executable is in use"
    );
    assert!(
        failed.stderr.to_ascii_lowercase().contains("in use")
            || failed.stderr.to_ascii_lowercase().contains("inaccessible")
            || failed
                .stderr
                .to_ascii_lowercase()
                .contains("could not read"),
        "in-use uninstall should fail with a useful lock reason: {}",
        failed.diagnostics()
    );
    for preserved in [
        "anvil-desktop.exe",
        "manifest.json",
        ".anvil-install",
        "Uninstall.exe",
        "server/app/index.js",
    ] {
        assert!(
            install_dir.join(preserved).is_file(),
            "in-use uninstall must not delete package file {preserved}"
        );
    }
    assert_eq!(
        fs::read_to_string(&readme).expect("read preserved README"),
        readme_before,
        "in-use uninstall must not modify package files"
    );
    assert_eq!(
        fs::read_to_string(&extra).expect("read unrelated file after failed uninstall"),
        "user file stays"
    );
    drop(exe_lock);
    let retry_log = root.join("in-use-uninstall-retry.log");
    let retried = run_program(
        &installer_path(),
        &uninstall_args(&install_dir, &retry_log),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        retried.success(),
        "uninstall should succeed after the lock is released: {}",
        retried.diagnostics()
    );
    assert!(
        !install_dir.join("anvil-desktop.exe").exists()
            && !install_dir.join(".anvil-install").exists(),
        "retry after unlock must remove verified package files"
    );
    assert_eq!(
        fs::read_to_string(&extra).expect("read unrelated file after successful uninstall"),
        "user file stays"
    );
}

// ---------------------------------------------------------------------------
// Task 3: installed release-quick desktop + bundled server managed lifecycle
// ---------------------------------------------------------------------------

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn installed_release_desktop_managed_server_health_skills_uploads_and_restart_persistence() {
    let _guard = serial();
    require_artifacts();
    // The desktop managed origin is fixed at loopback:3001. Fail visibly if another listener
    // occupies it instead of attaching to or killing an unrelated service.
    let port_probe = TcpListener::bind(("127.0.0.1", 3001))
        .expect("port 3001 must be free before managed desktop test");
    drop(port_probe);

    let root = test_root("installed desktop managed");
    let paths = IsolatedPaths::create(&root);
    // Copy the installer into a fresh directory so the smoke install has no dependency on the
    // repository tree or its current working directory.
    let fresh_installer_dir = root.join("Fresh Windows Directory");
    fs::create_dir_all(&fresh_installer_dir).expect("create fresh installer directory");
    let fresh_installer =
        fresh_installer_dir.join(installer_path().file_name().expect("installer file name"));
    fs::copy(installer_path(), &fresh_installer).expect("copy installer to fresh directory");
    let install_log = fresh_installer_dir.join("install.log");
    let install_dir = root.join("Installed App With Spaces");
    let installed = run_program(
        &fresh_installer,
        &installer_args(&install_dir, &install_log),
        &fresh_installer_dir,
        &paths.envs(&[]),
    );
    assert!(
        installed.success(),
        "isolated installer failed: {}",
        installed.diagnostics()
    );
    assert_installed_matches_stage(&install_dir);

    fs::create_dir_all(paths.temp.join("runtime")).expect("create isolated runtime temp");
    let mut desktop = DesktopProcess::launch(&install_dir, &paths, &root);
    let health = wait_health(3001, Duration::from_secs(20));
    assert_eq!(health.status, 200);
    let health_again = assert_health_contract(3001);
    assert_eq!(health_again.status, 200);

    let client = Client::new("http://127.0.0.1:3001").expect("managed loopback client");
    let catalog: ModelCatalog = client
        .catalog()
        .expect("GET /api/models from bundled server");
    let skill_names: BTreeSet<String> = catalog
        .skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    for expected in BUILTIN_SKILLS {
        assert!(
            skill_names.contains(expected),
            "bundled server catalog missing built-in skill {expected}: {skill_names:?}"
        );
    }

    let thread = client
        .create_thread(&CreateThreadRequest {
            title: Some("Packaged smoke thread".to_owned()),
            ..CreateThreadRequest::default()
        })
        .expect("POST /api/threads against bundled server");
    assert_eq!(thread.title, "Packaged smoke thread");

    let upload_bytes = b"packaged upload smoke bytes\n\x00\x01binary tail".to_vec();
    let upload = AttachmentUpload::new("smoke note.txt", "text/plain", upload_bytes.clone())
        .expect("build attachment upload");
    let attachment = client
        .upload_attachment(&upload, Some(&thread.id))
        .expect("POST /api/attachments against bundled server");
    assert_eq!(attachment.thread_id.as_deref(), Some(thread.id.as_str()));
    assert_eq!(attachment.size_bytes, upload_bytes.len() as u64);
    let download = client
        .download_attachment(&attachment.id)
        .expect("GET /api/attachments/:id against bundled server");
    assert_eq!(download.bytes, upload_bytes);
    assert_eq!(download.filename.as_deref(), Some("smoke note.txt"));

    let app_data = paths.app_data_dir();
    let db_path = app_data.join("server").join("anvil.db");
    let uploads_dir = app_data.join("server").join("uploads");
    assert!(
        db_path.is_file() && fs::metadata(&db_path).expect("db metadata").len() > 0,
        "server database must live in isolated per-user app data: {}",
        db_path.display()
    );
    assert!(
        !install_dir.join("server").join("anvil.db").exists(),
        "server database must not live in the install directory"
    );
    let upload_files: Vec<PathBuf> = all_files(&uploads_dir).into_values().collect();
    assert!(
        upload_files
            .iter()
            .any(|path| fs::read(path).ok().as_deref() == Some(upload_bytes.as_slice())),
        "uploaded bytes must be stored under isolated app data uploads: {}",
        uploads_dir.display()
    );
    assert!(
        !install_dir.join("server").join("uploads").exists(),
        "uploads must not live in the install directory"
    );

    desktop.close_gracefully(3001);
    assert!(
        db_path.is_file(),
        "database must remain after graceful desktop exit"
    );

    // Relaunch the same installed release-quick binary against the same isolated app data.
    let mut relaunched = DesktopProcess::launch(&install_dir, &paths, &root);
    wait_health(3001, Duration::from_secs(20));
    let client = Client::new("http://127.0.0.1:3001").expect("relaunched loopback client");
    let threads: Vec<ThreadSummary> = client
        .list_threads()
        .expect("GET /api/threads after restart");
    assert!(
        threads
            .iter()
            .any(|item| item.id == thread.id && item.title == "Packaged smoke thread"),
        "thread must persist across restart: {threads:?}"
    );
    let snapshot: ThreadSnapshot = client
        .get_thread_snapshot(&thread.id)
        .expect("GET /api/threads/:id after restart");
    assert_eq!(snapshot.thread.id, thread.id);
    assert_eq!(snapshot.thread.title, "Packaged smoke thread");
    let download = client
        .download_attachment(&attachment.id)
        .expect("download upload after restart");
    assert_eq!(download.bytes, upload_bytes);
    assert_eq!(download.filename.as_deref(), Some("smoke note.txt"));
    assert_eq!(
        client
            .health()
            .expect("client health after restart")
            .version,
        APP_VERSION
    );

    relaunched.close_gracefully(3001);
    assert_no_synthetic_secret_in_tree(&paths.app_data_dir(), "isolated managed app data");
}

// ---------------------------------------------------------------------------
// Task 4: installed launcher stdin EOF, occupied port refusal, and Pyodide assets
// ---------------------------------------------------------------------------

struct LauncherRun {
    child: Child,
    stdout_handle: Option<JoinHandle<Vec<String>>>,
    stderr_handle: Option<JoinHandle<String>>,
    stdin: Option<ChildStdin>,
    ready_rx: mpsc::Receiver<String>,
}

impl LauncherRun {
    fn spawn(
        install_dir: &Path,
        root: &Path,
        paths: &IsolatedPaths,
        port: u16,
        token: &str,
    ) -> Self {
        let server = install_dir.join("server");
        let data = root.join("launcher-data");
        fs::create_dir_all(data.join("server").join("uploads")).expect("create launcher data dirs");
        let mut command = Command::new(server.join("runtime").join("bun.exe"));
        command
            .arg(server.join("app").join("launcher.js"))
            .current_dir(&server)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let extra = [
            ("ANVIL_HOST", "127.0.0.1".to_owned()),
            ("ANVIL_PORT", port.to_string()),
            (
                "ANVIL_DB_PATH",
                data.join("server").join("anvil.db").display().to_string(),
            ),
            (
                "ANVIL_UPLOADS_DIR",
                data.join("server").join("uploads").display().to_string(),
            ),
            (
                "ANVIL_WEB_DIST",
                install_dir.join("server").join("web").display().to_string(),
            ),
            ("ANVIL_SERVER_TOKEN", token.to_owned()),
        ];
        for (key, value) in paths.envs(&[]) {
            command.env(key, value);
        }
        for (key, value) in extra {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn packaged launcher directly");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("launcher stdout");
        let stderr = child.stderr.take().expect("launcher stderr");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        let stdout_handle = thread::spawn(move || {
            let mut lines = Vec::new();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if line.starts_with("ANVIL_SERVER_READY ") {
                    let _ = ready_tx.send(line.clone());
                }
                lines.push(line);
            }
            lines
        });
        let stderr_handle = thread::spawn(move || {
            let mut text = String::new();
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                text.push_str(&line);
                text.push('\n');
            }
            text
        });
        Self {
            child,
            stdout_handle: Some(stdout_handle),
            stderr_handle: Some(stderr_handle),
            stdin,
            ready_rx,
        }
    }

    fn wait_ready(&self, timeout: Duration) -> String {
        self.ready_rx
            .recv_timeout(timeout)
            .expect("launcher should print a readiness line")
    }

    fn finish(mut self, timeout: Duration) -> (ExitStatus, Vec<String>, String) {
        let deadline = Instant::now() + timeout;
        let status = loop {
            match self.child.try_wait().expect("poll launcher") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    let status = self.child.wait().expect("reap killed launcher");
                    panic!("launcher did not exit within {timeout:?}; killed with {status:?}");
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        };
        drop(self.stdin.take());
        let lines = self
            .stdout_handle
            .take()
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = self
            .stderr_handle
            .take()
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        (status, lines, stderr)
    }
}

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn installed_launcher_eof_shutdown_occupied_port_and_pyodide_worker_assets() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("installed launcher worker");
    let paths = IsolatedPaths::create(&root);
    let install_dir = root.join("Installed Worker Package");
    let installed = install_no_shell(&paths, &root, &install_dir, &[]);
    assert!(
        installed.success(),
        "isolated installer failed: {}",
        installed.diagnostics()
    );

    // Direct launcher run: verified health, readiness line, then stdin EOF (no shutdown word).
    let port = free_port();
    let token = "eof-probe-token-0.1";
    let mut launcher = LauncherRun::spawn(&install_dir, &root, &paths, port, token);
    let ready_line = launcher.wait_ready(Duration::from_secs(15));
    assert_eq!(
        ready_line,
        format!("ANVIL_SERVER_READY {token} {APP_VERSION}")
    );
    assert_health_contract(port);
    let killed_probe = launcher.stdin.take().is_some();
    assert!(killed_probe);
    // stdin is now dropped/closed: launcher must treat EOF as shutdown.
    let (mut status, lines, stderr) = launcher.finish(Duration::from_secs(6));
    let _ = &mut status;
    assert_eq!(
        status.code(),
        Some(0),
        "stdin EOF shutdown status; stderr:\n{stderr}"
    );
    assert_eq!(
        lines
            .iter()
            .filter(|line| line.starts_with("ANVIL_SERVER_READY "))
            .count(),
        1,
        "readiness line must be printed exactly once: {lines:?}"
    );
    assert!(
        !stderr.contains(token),
        "launcher diagnostics must not leak the readiness token: {stderr}"
    );
    assert!(
        wait_port_closed(port, Duration::from_secs(3)),
        "launcher must release the loopback port after stdin EOF"
    );

    // Occupied port: launcher must fail promptly without printing readiness.
    let occupied = TcpListener::bind("127.0.0.1:0").expect("bind occupied port");
    let occupied_port = occupied.local_addr().expect("occupied addr").port();
    let server = install_dir.join("server");
    let data = root.join("occupied-data");
    fs::create_dir_all(data.join("server").join("uploads")).expect("create occupied data dirs");
    let mut command = Command::new(server.join("runtime").join("bun.exe"));
    command
        .arg(server.join("app").join("launcher.js"))
        .current_dir(&server)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in paths.envs(&[]) {
        command.env(key, value);
    }
    let occupied_port_text = occupied_port.to_string();
    let occupied_db_path = data.join("server").join("anvil.db");
    let occupied_uploads = data.join("server").join("uploads");
    let occupied_web = install_dir.join("server").join("web");
    for (key, value) in [
        ("ANVIL_HOST", "127.0.0.1"),
        ("ANVIL_PORT", occupied_port_text.as_str()),
        ("ANVIL_DB_PATH", occupied_db_path.to_str().unwrap()),
        ("ANVIL_UPLOADS_DIR", occupied_uploads.to_str().unwrap()),
        ("ANVIL_WEB_DIST", occupied_web.to_str().unwrap()),
        ("ANVIL_SERVER_TOKEN", "occupied-token"),
    ] {
        command.env(key, value);
    }
    let occupied_output = command
        .output()
        .expect("run launcher against occupied port");
    assert!(
        !occupied_output.status.success(),
        "launcher must fail when its port is occupied"
    );
    let occupied_stdout = String::from_utf8_lossy(&occupied_output.stdout);
    assert!(
        !occupied_stdout.contains("ANVIL_SERVER_READY"),
        "launcher must not print readiness on bind failure: {occupied_stdout}"
    );
    drop(occupied);

    // Bundled Pyodide worker must resolve its local WASM/stdlib assets from server/app.
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind worker IPC listener");
    let worker_port = listener.local_addr().expect("worker listener addr").port();
    let worker_env_root = root.join("worker-env");
    fs::create_dir_all(worker_env_root.join("home")).expect("create worker home");
    fs::create_dir_all(worker_env_root.join("tmp")).expect("create worker temp");
    let mut worker_command = Command::new(server.join("runtime").join("bun.exe"));
    worker_command
        .arg("run")
        .arg(server.join("app").join("pyodide-worker.ts"))
        .arg(worker_port.to_string())
        .current_dir(worker_env_root.join("tmp"))
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in paths.envs(&[]) {
        worker_command.env(key, value);
    }
    worker_command.env("HOME", worker_env_root.join("home"));
    worker_command.env("TEMP", worker_env_root.join("tmp"));
    worker_command.env("TMP", worker_env_root.join("tmp"));
    let mut worker = worker_command
        .spawn()
        .expect("spawn bundled pyodide worker");
    listener
        .set_nonblocking(false)
        .expect("blocking worker listener");
    let accept_deadline = Instant::now() + Duration::from_secs(15);
    let (stream, _) = loop {
        match listener.accept() {
            Ok(pair) => break pair,
            Err(error) if Instant::now() < accept_deadline => {
                if let Ok(Some(status)) = worker.try_wait() {
                    let output = worker.wait_with_output().ok();
                    panic!(
                        "worker exited before connecting: {status}; stderr:\n{}",
                        output
                            .map(|o| String::from_utf8_lossy(&o.stderr).into_owned())
                            .unwrap_or_default()
                    );
                }
                let _ = error;
                thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("worker did not connect: {error}"),
        }
    };
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("worker read timeout");
    let payload = r#"{"type":"run","id":"packaged-probe","code":"print(1+1)","files":[],"maxOutputBytes":1000}"#;
    (&stream)
        .write_all(format!("{payload}\n").as_bytes())
        .expect("write worker request");
    let mut worker_reader = BufReader::new(stream);
    let mut response_line = String::new();
    worker_reader
        .read_line(&mut response_line)
        .expect("read worker response");
    assert!(
        response_line.contains("\"type\":\"result\"")
            && response_line.contains("\"stdout\":\"2\\n\"")
            && response_line.contains("\"exitCode\":0"),
        "unexpected bundled Pyodide response: {response_line}"
    );
    drop(worker_reader);
    let worker_deadline = Instant::now() + Duration::from_secs(5);
    let worker_status = loop {
        match worker.try_wait().expect("poll worker") {
            Some(status) => break status,
            None if Instant::now() >= worker_deadline => {
                let _ = worker.kill();
                let status = worker.wait().expect("reap worker");
                panic!("pyodide worker did not exit after IPC close: {status:?}");
            }
            None => thread::sleep(Duration::from_millis(20)),
        }
    };
    assert_eq!(worker_status.code(), Some(0));
}

// ---------------------------------------------------------------------------
// Task 5: streamed turn through desktop UI against isolated scripted fixture
// ---------------------------------------------------------------------------

struct FixtureServer {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_handle: Option<JoinHandle<String>>,
    stderr_handle: Option<JoinHandle<String>>,
    base_url: String,
    stopped: bool,
}

impl FixtureServer {
    fn start(paths: &IsolatedPaths, root: &Path) -> Self {
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
            .join("chat")
            .join("fixture.ts");
        assert!(
            fixture.is_file(),
            "chat fixture missing: {}",
            fixture.display()
        );
        // Use the package's own bundled Bun runtime, not a global Bun on PATH, and run from an
        // isolated working directory so the repository root .env is never auto-loaded.
        let bun = stage_dir().join("server").join("runtime").join("bun.exe");
        let fixture_cwd = root.join("fixture-cwd");
        fs::create_dir_all(&fixture_cwd).expect("create fixture working directory");
        let mut command = Command::new(&bun);
        command
            .arg(&fixture)
            .current_dir(&fixture_cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in paths.envs(&[]) {
            command.env(key, value);
        }
        let mut child = command.spawn().expect("spawn isolated chat fixture");
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("fixture stdout");
        let stderr = child.stderr.take().expect("fixture stderr");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        let stdout_handle = thread::spawn(move || {
            let mut captured = String::new();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(url) = line.strip_prefix("ANVIL_CHAT_FIXTURE ") {
                    let _ = ready_tx.send(url.trim().to_owned());
                }
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        });
        let stderr_handle = thread::spawn(move || {
            let mut captured = String::new();
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        });
        match ready_rx.recv_timeout(Duration::from_secs(20)) {
            Ok(base_url) => Self {
                child,
                stdin,
                stdout_handle: Some(stdout_handle),
                stderr_handle: Some(stderr_handle),
                base_url,
                stopped: false,
            },
            Err(error) => {
                let _ = child.kill();
                let status = child.wait();
                let stdout = stdout_handle.join().unwrap_or_default();
                let stderr = stderr_handle.join().unwrap_or_default();
                panic!(
                    "chat fixture did not become ready ({error}); status={status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn continue_stream(&mut self) {
        let stdin = self.stdin.as_mut().expect("fixture stdin open");
        writeln!(stdin, "continue").expect("send continue to fixture");
        stdin.flush().expect("flush fixture continue");
    }

    fn stop(mut self, label: &str) {
        self.stopped = true;
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "shutdown");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match self.child.try_wait().expect("poll fixture") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    break self.child.wait().expect("reap killed fixture");
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        };
        let stdout = self
            .stdout_handle
            .take()
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        let stderr = self
            .stderr_handle
            .take()
            .map(|handle| handle.join().unwrap_or_default())
            .unwrap_or_default();
        assert!(
            status.success(),
            "{label} fixture did not exit cleanly: {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            !stderr.to_ascii_lowercase().contains("panic"),
            "{label} fixture stderr must not report a panic:\n{stderr}"
        );
    }
}

impl Drop for FixtureServer {
    fn drop(&mut self) {
        if !self.stopped {
            if let Some(mut stdin) = self.stdin.take() {
                let _ = writeln!(stdin, "shutdown");
                let _ = stdin.flush();
            }
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() >= deadline => {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        break;
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(10)),
                    Err(_) => break,
                }
            }
        }
        if let Some(handle) = self.stdout_handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.stderr_handle.take() {
            let _ = handle.join();
        }
    }
}

struct UiHarness {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl UiHarness {
    fn new(state: AppState, clock: Arc<FakeClock>) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        Self {
            rt,
            clock,
            time: 0.0,
        }
    }

    fn frame(&mut self) {
        self.time += 1.0 / 60.0;
        self.clock.set(self.time);
        self.rt.frame(self.time);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.frame();
    }

    fn wait_until(
        &mut self,
        label: &str,
        timeout: Duration,
        mut predicate: impl FnMut(&Runtime<AppState>) -> bool,
    ) {
        let deadline = Instant::now() + timeout;
        loop {
            self.frame();
            if predicate(&self.rt) {
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; connection={:?} health={:?} catalog={:?} projects={:?} threads={:?} snapshot={:?} sends={} streams={} send_error={:?}",
                    self.rt.state.connection_status,
                    self.rt.state.health_status,
                    self.rt.state.catalog_status,
                    self.rt.state.projects_status,
                    self.rt.state.threads_status,
                    self.rt.state.snapshot_status,
                    self.rt.state.active_sends.len(),
                    self.rt.state.active_streams.len(),
                    self.rt.state.send_error,
                );
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn click_key(&mut self, key: &str) {
        let element = self
            .rt
            .elements()
            .into_iter()
            .find(|element| element.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("expected element with key '{key}'"));
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "{key} must have a clickable rect, got {:?}",
            element.rect
        );
        let x = element.rect[0] + element.rect[2] * 0.5;
        let y = element.rect[1] + element.rect[3] * 0.5;
        self.rt.pointer_move(x, y);
        self.frame();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.frame();
        self.rt.settle_all();
        self.frame();
    }

    fn focus_composer(&mut self) {
        self.click_key(COMPOSER_INPUT_KEY);
        let composer = self
            .rt
            .find_by_role("textbox", "Message composer")
            .expect("composer textbox");
        assert!(composer.focused, "clicking composer must focus textbox");
    }

    fn type_text(&mut self, text: &str) {
        self.rt.key(KeyEvent {
            key: Key::Text(text.to_owned()),
            mods: Mods::default(),
        });
        self.frame();
    }

    fn plain_enter(&mut self) {
        self.rt.key(KeyEvent::from(Key::Enter));
        self.frame();
    }
}

fn live_fixture_state(base_url: &str) -> (AppState, Arc<FakeClock>) {
    let client = Client::new(base_url).expect("fixture client");
    let transport = Arc::new(HttpTransport::new(client));
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime.connect(base_url).expect("connect fixture server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 19, 0);
    state.verify = false;
    state.startup_suppressed = false;
    (state, clock)
}

fn live_agent_text(rt: &Runtime<AppState>, thread_id: &str) -> String {
    rt.state
        .turn_state
        .turn(thread_id)
        .map(|live| {
            live.items
                .iter()
                .filter(|item| item.kind == Some(TurnItemKind::AgentMessage))
                .map(|item| item.text.as_str())
                .collect::<String>()
        })
        .unwrap_or_default()
}

#[test]
#[ignore = "explicit opt-in Windows packaging test; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test windows_package -- --include-ignored --test-threads=1"]
fn desktop_streams_a_turn_against_an_isolated_scripted_fixture_server() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("desktop fixture stream");
    let paths = IsolatedPaths::create(&root);
    let fixture = FixtureServer::start(&paths, &root);
    let (state, clock) = live_fixture_state(fixture.base_url());
    let mut rt = UiHarness::new(state, clock);
    rt.wait_until(
        "workspace startup against isolated scripted fixture",
        Duration::from_secs(10),
        |rt| {
            rt.state.connection_status == ConnectionStatus::Connected
                && rt.state.health_status == LoadState::Ready
                && rt.state.catalog_status == LoadState::Ready
                && rt.state.projects_status == LoadState::Ready
                && rt.state.threads_status == LoadState::Ready
                && rt.state.selected_model.is_some()
        },
    );
    rt.settle();

    let prompt = "SUCCESS_TURN Describe the saved chat result.";
    let first_delta = "Visible delta before completion ";
    let full_answer = "Visible delta before completion and saved final answer.";
    rt.focus_composer();
    rt.type_text(prompt);
    rt.plain_enter();
    rt.wait_until(
        "first streamed delta visible in desktop timeline",
        Duration::from_secs(10),
        |rt| {
            let Some(thread_id) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(thread_id).is_some_and(|live| {
                live.status == TurnStatus::Running
                    && !live.completion_received()
                    && live.user_text == prompt
                    && live_agent_text(rt, thread_id) == first_delta
            })
        },
    );
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("fixture created selected thread");
    let turn_id = rt
        .rt
        .state
        .turn_state
        .turn(&thread_id)
        .expect("live fixture turn")
        .turn_id
        .clone();
    let mut fixture = fixture;
    fixture.continue_stream();
    rt.wait_until(
        "fixture completion reconciled with saved snapshot",
        Duration::from_secs(10),
        |rt| {
            rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == thread_id
                    && snapshot.turns.iter().any(|turn| {
                        turn.id == turn_id
                            && turn.status == TurnStatus::Completed
                            && turn.items.iter().any(|item| {
                                item.kind == TurnItemKind::AgentMessage
                                    && item.content.text == full_answer
                            })
                    })
            }) && rt.state.turn_state.turn(&thread_id).is_none()
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.send_error, None);
    assert_eq!(rt.rt.state.draft.text, "");
    assert!(
        rt.rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.rt.overflow_warnings()
    );
    fixture.stop("chat");
}
