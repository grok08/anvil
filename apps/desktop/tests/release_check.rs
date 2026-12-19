#![cfg(windows)]
//! Task 11.05 release qualification checks for the exact local Anvil Desktop Windows build.
//!
//! Default tests run on a clean checkout without packaging artifacts, GUI or network:
//! they verify the release identity fixture, required scenario/web-parity/phase-evidence
//! matrices, fixture integrity, isolated environment whitelist and the test SHA-256 helper.
//!
//! Explicit opt-in tests (`#[ignore]`) require the local artifacts produced by
//! `apps/desktop/packaging/windows/build.ps1` under ignored `apps/desktop/target/windows-package`.
//! They compute real SHA-256 hashes, run the copied installer through clean install, upgrade,
//! rollback and uninstall, launch the installed `release-quick` desktop with a clean isolated
//! environment (no global Bun/Rust on PATH), verify its bundled managed server and metadata
//! persistence, prove offline start/reconnect and external-listener preservation, and drive the
//! installed GUI via Windows UI Automation against an isolated scripted fixture server for the
//! explicit math/chart/HTML web-parity outcomes plus a long saved thread, 120-delta candidate
//! stream, approval card and comparison adoption.
//!
//! Nothing in this target reads real `.env`, credentials, personal chats or unrelated processes.
//! All live test installs, shortcuts, app data, logs and screenshots stay in fresh exclusive
//! directories under ignored `apps/desktop/target/test-data/release-check/`. The clean host
//! evidence is a fresh disposable environment on the current Windows host, not a pristine VM.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anvil_client::protocol::api::{
    CreateProjectRequest, CreateTemporalFactRequest, CreateThreadRequest, ModelCatalog,
    NullableField, ThreadSnapshot, UpdateProjectRequest, UpdateUserProfileRequest,
};
use anvil_client::protocol::memory::{ExpertiseLevel, FactBucket, ThreadMemoryMode};
use anvil_client::{AttachmentUpload, Client};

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

fn release_fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("release")
}

fn test_base() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test-data")
        .join("release-check")
}

fn test_root(name: &str) -> PathBuf {
    let base = test_base();
    fs::create_dir_all(&base).expect("create release-check test base under target");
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
                let canonical = candidate
                    .canonicalize()
                    .expect("canonical fresh release test root");
                assert!(
                    canonical.starts_with(&base_canonical),
                    "release test root escaped ignored target base: {}",
                    canonical.display()
                );
                return candidate;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                attempt += 1;
                assert!(
                    attempt < 32,
                    "could not allocate a fresh exclusive release test root under {}",
                    base.display()
                );
            }
            Err(error) => panic!(
                "create fresh exclusive release test root under {}: {error}",
                candidate.display()
            ),
        }
    }
}

fn require_artifacts() {
    for path in [installer_path(), payload_zip_path(), stage_dir()] {
        assert!(
            path.exists(),
            "release artifact missing at {}; run powershell -NoProfile -ExecutionPolicy Bypass -File apps/desktop/packaging/windows/build.ps1 from the repository root first, then run release_check with --include-ignored --test-threads=1",
            path.display()
        );
    }
    for relative in [
        "release_fixture.ts",
        "uia_probe.ps1",
        "answer.md",
        "artifact_svg.svg",
        "artifact_html.html",
    ] {
        let path = release_fixture_dir().join(relative);
        assert!(
            path.is_file(),
            "release fixture missing: {}",
            path.display()
        );
    }
}

fn system_env_value(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

fn powershell_exe() -> PathBuf {
    let system_root = system_env_value("SystemRoot").unwrap_or_else(|| r"C:\Windows".to_owned());
    PathBuf::from(system_root)
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe")
}

fn load_key_values(relative: &str) -> BTreeMap<String, String> {
    let path = release_fixture_dir().join(relative);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read release fixture {}: {error}", path.display()));
    let mut values = BTreeMap::new();
    for (index, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            panic!(
                "malformed key=value line {} in {}",
                index + 1,
                path.display()
            );
        };
        let previous = values.insert(key.trim().to_owned(), value.trim().to_owned());
        assert!(
            previous.is_none(),
            "duplicate key {} in {}",
            key.trim(),
            path.display()
        );
    }
    values
}

fn load_tsv(relative: &str) -> Vec<BTreeMap<String, String>> {
    let path = release_fixture_dir().join(relative);
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read release fixture {}: {error}", path.display()));
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let header_line = lines
        .next()
        .unwrap_or_else(|| panic!("release fixture {} has no header", path.display()));
    let headers: Vec<String> = header_line
        .split('\t')
        .map(|column| column.trim().to_owned())
        .collect();
    assert!(
        headers.iter().all(|column| !column.is_empty()),
        "release fixture {} header has blank column",
        path.display()
    );
    let mut rows = Vec::new();
    for (offset, line) in lines.enumerate() {
        let columns: Vec<&str> = line.split('\t').collect();
        assert_eq!(
            columns.len(),
            headers.len(),
            "release fixture {} data row {} has {} cells, expected {}",
            path.display(),
            offset + 2,
            columns.len(),
            headers.len()
        );
        let row: BTreeMap<String, String> = headers
            .iter()
            .cloned()
            .zip(columns.iter().map(|value| (*value).trim().to_owned()))
            .collect();
        for key in &headers {
            assert!(
                !row.get(key).map(String::as_str).unwrap_or("").is_empty(),
                "release fixture {} row {} has blank column {key}",
                path.display(),
                offset + 2
            );
        }
        rows.push(row);
    }
    assert!(
        !rows.is_empty(),
        "release fixture {} has no rows",
        path.display()
    );
    rows
}

fn load_identity() -> BTreeMap<String, String> {
    let identity = load_key_values("build_identity.txt");
    for key in [
        "app",
        "version",
        "build_profile",
        "rust_toolchain",
        "bun_version",
        "installer",
        "installer_bytes",
        "installer_sha256",
        "payload",
        "payload_bytes",
        "payload_sha256",
        "desktop_exe",
        "desktop_exe_bytes",
        "desktop_exe_sha256",
        "bun_runtime",
        "bun_runtime_bytes",
        "bun_runtime_sha256",
        "server_entry",
        "server_entry_bytes",
        "server_entry_sha256",
        "launcher",
        "launcher_bytes",
        "launcher_sha256",
        "pyodide_worker",
        "pyodide_worker_bytes",
        "pyodide_worker_sha256",
        "web_index",
        "web_index_bytes",
        "web_index_sha256",
        "uninstaller",
        "uninstaller_bytes",
        "uninstaller_sha256",
        "manifest",
        "manifest_bytes",
        "manifest_sha256",
        "payload_files",
        "payload_manifest_bytes",
        "bundled_skills",
        "stage_files",
        "stage_bytes",
    ] {
        assert!(
            identity.get(key).is_some_and(|value| !value.is_empty()),
            "build_identity.txt missing required key {key}"
        );
    }
    identity
}

fn identity_u64(identity: &BTreeMap<String, String>, key: &str) -> u64 {
    identity
        .get(key)
        .unwrap_or_else(|| panic!("build_identity.txt missing required key {key}"))
        .parse()
        .unwrap_or_else(|error| {
            panic!("build_identity.txt key {key} must be an unsigned integer: {error}")
        })
}

// ---------------------------------------------------------------------------
// Pure-Rust SHA-256 helper (no dependency change; verified against known vectors)
// ---------------------------------------------------------------------------

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256(data: &[u8]) -> [u8; 32] {
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    for chunk in padded.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (index, word) in words.iter_mut().take(16).enumerate() {
            let base = index * 4;
            *word = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        let deltas = [a, b, c, d, e, f, g, h];
        for (slot, delta) in state.iter_mut().zip(deltas) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut digest = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        digest[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn hex_32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn sha256_file(path: &Path) -> String {
    let bytes = fs::read(path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    hex_32(&sha256(&bytes))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

// ---------------------------------------------------------------------------
// Isolated environment and process helpers
// ---------------------------------------------------------------------------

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
            fs::create_dir_all(dir).expect("create isolated release environment directory");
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

fn copy_installer_to_fresh_dir(paths: &IsolatedPaths, root: &Path) -> PathBuf {
    let fresh_dir = root.join("Fresh Installer Directory");
    fs::create_dir_all(&fresh_dir).expect("create fresh installer directory");
    let copied = fresh_dir.join(installer_path().file_name().expect("installer file name"));
    fs::copy(installer_path(), &copied).expect("copy installer to fresh directory");
    assert_eq!(
        sha256_file(&copied),
        load_identity()["installer_sha256"],
        "copied installer must match qualified checksum"
    );
    let _ = paths;
    copied
}

fn installer_args(install_dir: &Path, log_path: &Path, with_shell: bool) -> Vec<String> {
    let mut args = vec![
        "/S".to_owned(),
        format!("/InstallDir={}", install_dir.display()),
        "/NoLaunch".to_owned(),
        format!("/LogFile={}", log_path.display()),
    ];
    if !with_shell {
        args.push("/NoShellIntegration".to_owned());
    }
    args
}

fn wait_path_gone(label: &str, path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if !path.exists() {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "timed out waiting for {label} to disappear: {}",
                path.display()
            );
        }
        thread::sleep(Duration::from_millis(25));
    }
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

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral loopback port");
    listener.local_addr().expect("ephemeral address").port()
}

fn ensure_port_free(port: u16) {
    let listener = TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|error| {
        panic!(
            "port {port} must be free before this isolated release check; stop any unrelated listener first: {error}"
        )
    });
    drop(listener);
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

/// Own exclusive unrelated loopback listener used to prove the broken-install path never
/// attempts even a transport connection before or after Reset server.
struct ExclusiveLoopbackListener {
    listener: TcpListener,
    observed: Vec<String>,
}

impl ExclusiveLoopbackListener {
    fn bind(port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|error| {
            panic!(
                "port {port} must be free for the exclusive broken-install regression listener; stop any unrelated listener first: {error}"
            )
        });
        listener
            .set_nonblocking(true)
            .expect("set exclusive regression listener nonblocking");
        Self {
            listener,
            observed: Vec::new(),
        }
    }

    fn drain_connections(&mut self) {
        loop {
            match self.listener.accept() {
                Ok((mut stream, address)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(150)));
                    let mut buffer = [0u8; 2048];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let request_line = String::from_utf8_lossy(&buffer[..read])
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_owned();
                    self.observed.push(format!("{address} {request_line}"));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => {
                    self.observed.push(format!(
                        "listener error indicating a connection attempt: {error}"
                    ));
                    break;
                }
            }
        }
    }

    fn assert_no_connections_for(&mut self, label: &str, duration: Duration) {
        let deadline = Instant::now() + duration;
        loop {
            self.drain_connections();
            assert!(
                self.observed.is_empty(),
                "{label}: observed unexpected connection(s) to the exclusive unrelated listener on 127.0.0.1:3001: {:?}",
                self.observed
            );
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            thread::sleep((deadline - now).min(Duration::from_millis(25)));
        }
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
    headers: &[(&str, &str)],
    body: &[u8],
) -> io::Result<RawHttpResponse> {
    let address: SocketAddr = format!("127.0.0.1:{port}")
        .parse()
        .expect("loopback address");
    let mut stream = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if !body.is_empty() {
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()?;
    let mut response = Vec::new();
    stream.take(4 * 1024 * 1024).read_to_end(&mut response)?;
    let head_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| io::Error::other("incomplete HTTP response headers"))?;
    let head = String::from_utf8_lossy(&response[..head_end]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| io::Error::other("missing HTTP status"))?;
    let mut parsed_headers = Vec::new();
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            parsed_headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Ok(RawHttpResponse {
        status,
        headers: parsed_headers,
        body: response[head_end + 4..].to_vec(),
    })
}

fn assert_health_contract(port: u16) {
    let response = raw_http_request(
        port,
        "GET",
        "/api/health",
        &[("Accept", "application/json")],
        &[],
    )
    .expect("raw health request");
    assert_eq!(response.status, 200, "health HTTP status");
    let media_type = response
        .header("content-type")
        .expect("health Content-Type")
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
    let content_length: usize = response
        .header("content-length")
        .expect("health Content-Length")
        .parse()
        .expect("numeric health Content-Length");
    assert_eq!(content_length, response.body.len());
    let expected = format!("{{\"ok\":true,\"version\":\"{APP_VERSION}\"}}");
    assert_eq!(String::from_utf8_lossy(&response.body), expected);
}

fn wait_health(port: u16, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        match raw_http_request(
            port,
            "GET",
            "/api/health",
            &[("Accept", "application/json")],
            &[],
        ) {
            Ok(response) if response.status == 200 => {
                assert_health_contract(port);
                return;
            }
            Ok(response) => {
                if Instant::now() >= deadline {
                    panic!(
                        "timed out waiting for health on port {port}; last HTTP status {}",
                        response.status
                    );
                }
            }
            Err(error) => {
                if Instant::now() >= deadline {
                    panic!("timed out waiting for health on port {port}: {error}");
                }
            }
        }
        thread::sleep(Duration::from_millis(50));
    }
}

// ---------------------------------------------------------------------------
// Win32 window, process-image and UIA helpers
// ---------------------------------------------------------------------------

mod win32 {
    use std::path::Path;

    type Hwnd = isize;

    #[repr(C)]
    struct ProcessEntry32W {
        size: u32,
        usage: u32,
        process_id: u32,
        default_heap_id: usize,
        module_id: u32,
        threads: u32,
        parent_process_id: u32,
        pri_class_base: i32,
        flags: u32,
        exe_file: [u16; 260],
    }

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
        fn CreateToolhelp32Snapshot(flags: u32, process_id: u32) -> isize;
        fn Process32FirstW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(snapshot: isize, entry: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(access: u32, inherit: i32, process_id: u32) -> isize;
        fn QueryFullProcessImageNameW(
            process: isize,
            flags: u32,
            exe_name: *mut u16,
            size: *mut u32,
        ) -> i32;
        fn CloseHandle(handle: isize) -> i32;
    }

    const WM_CLOSE: u32 = 0x0010;

    struct Search {
        process_id: u32,
        found: Hwnd,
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
        if title == "Anvil" {
            search.found = hwnd;
            return 0;
        }
        1
    }

    pub fn find_anvil_window(process_id: u32) -> Option<isize> {
        let mut search = Search {
            process_id,
            found: 0,
        };
        unsafe {
            EnumWindows(Some(enum_callback), (&mut search as *mut Search) as isize);
        }
        (search.found != 0).then_some(search.found)
    }

    pub fn post_close(hwnd: isize) {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }

    pub fn processes_under(root: &Path) -> Vec<(u32, String)> {
        let normalized_root = root
            .canonicalize()
            .unwrap_or_else(|_| root.to_path_buf())
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        let prefix = if normalized_root.ends_with('\\') {
            normalized_root
        } else {
            format!("{normalized_root}\\")
        };
        let mut found = Vec::new();
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(0x0000_0002, 0);
            if snapshot == -1 || snapshot == 0 {
                return found;
            }
            let mut entry: ProcessEntry32W = std::mem::zeroed();
            entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
            let mut ok = Process32FirstW(snapshot, &mut entry) != 0;
            while ok {
                let pid = entry.process_id;
                if pid != 0 {
                    let handle = OpenProcess(0x1000, 0, pid);
                    if handle != 0 {
                        let mut buffer = [0u16; 1024];
                        let mut size = buffer.len() as u32;
                        if QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size)
                            != 0
                        {
                            let path = String::from_utf16_lossy(&buffer[..size as usize])
                                .to_ascii_lowercase();
                            if path.starts_with(&prefix) {
                                found.push((
                                    pid,
                                    String::from_utf16_lossy(&buffer[..size as usize]),
                                ));
                            }
                        }
                        CloseHandle(handle);
                    }
                }
                entry.size = std::mem::size_of::<ProcessEntry32W>() as u32;
                ok = Process32NextW(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
        }
        found
    }
}

fn assert_no_processes_under(root: &Path, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let found = win32::processes_under(root);
        if found.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            panic!(
                "{label}: orphaned processes still run from {}: {found:?}",
                root.display()
            );
        }
        thread::sleep(Duration::from_millis(50));
    }
}

struct DesktopProcess {
    child: Option<Child>,
    log_path: PathBuf,
    exited: bool,
}

impl DesktopProcess {
    fn launch(
        install_dir: &Path,
        args: &[String],
        paths: &IsolatedPaths,
        root: &Path,
        label: &str,
    ) -> Self {
        let log_path = root.join(format!("{label}-desktop.log"));
        let log = File::create(&log_path).expect("create desktop log");
        let log_err = log.try_clone().expect("clone desktop log");
        let exe = install_dir.join("anvil-desktop.exe");
        let mut command = Command::new(&exe);
        command
            .args(args)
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

    fn wait_window(&mut self) -> isize {
        let pid = self.child.as_ref().expect("running desktop process").id();
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            if let Some(hwnd) = win32::find_anvil_window(pid) {
                return hwnd;
            }
            let child = self.child.as_mut().expect("running desktop");
            if let Ok(Some(status)) = child.try_wait() {
                self.exited = true;
                panic!(
                    "installed desktop exited before opening its window: {status}; log:\n{}",
                    self.log()
                );
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                self.exited = true;
                panic!(
                    "installed desktop did not open a visible Anvil window; log:\n{}",
                    self.log()
                );
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn close_gracefully(&mut self, expected_port: Option<u16>) {
        let pid = self.child.as_ref().expect("running desktop process").id();
        let hwnd = self
            .wait_window_or_running(pid)
            .expect("Anvil window handle");
        win32::post_close(hwnd);
        let exit_deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let child = self.child.as_mut().expect("running desktop");
            match child.try_wait().expect("poll desktop process") {
                Some(status) => {
                    self.exited = true;
                    assert!(
                        status.success(),
                        "installed desktop WM_CLOSE exit was not clean: {status}; log:\n{}",
                        self.log()
                    );
                    break;
                }
                None if Instant::now() >= exit_deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.exited = true;
                    panic!(
                        "installed desktop did not exit within 15s after WM_CLOSE; log:\n{}",
                        self.log()
                    );
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        }
        if let Some(port) = expected_port {
            assert!(
                wait_port_closed(port, Duration::from_secs(5)),
                "managed server port {port} remained open after installed desktop exit; log:\n{}",
                self.log()
            );
        }
    }

    fn wait_window_or_running(&self, pid: u32) -> Option<isize> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(hwnd) = win32::find_anvil_window(pid) {
                return Some(hwnd);
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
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

struct ReleaseFixtureServer {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_handle: Option<JoinHandle<String>>,
    stderr_handle: Option<JoinHandle<String>>,
    base_url: String,
    log_path: PathBuf,
    stopped: bool,
}

impl ReleaseFixtureServer {
    fn start(paths: &IsolatedPaths, root: &Path, port: Option<u16>, label: &str) -> Self {
        let bun = stage_dir().join("server").join("runtime").join("bun.exe");
        let script = release_fixture_dir().join("release_fixture.ts");
        let log_path = root.join(format!("{label}-fixture.log"));
        let cwd = root.join(format!("{label}-fixture-cwd"));
        fs::create_dir_all(&cwd).expect("create fixture working directory");
        let log_path_text = log_path.display().to_string();
        let extra = [("ANVIL_RELEASE_FIXTURE_LOG", log_path_text.as_str())];
        let args = vec![script.display().to_string(), port.unwrap_or(0).to_string()];
        let mut command = Command::new(&bun);
        command
            .args(&args)
            .current_dir(&cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (key, value) in paths.envs(&extra) {
            command.env(key, value);
        }
        let mut child = command
            .spawn()
            .unwrap_or_else(|error| panic!("spawn release fixture {}: {error}", script.display()));
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().expect("fixture stdout");
        let stderr = child.stderr.take().expect("fixture stderr");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        let stdout_handle = thread::spawn(move || {
            let mut captured = String::new();
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if let Some(url) = line.strip_prefix("ANVIL_RELEASE_FIXTURE ") {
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
                log_path,
                stopped: false,
            },
            Err(error) => {
                let _ = child.kill();
                let status = child.wait();
                let stdout = stdout_handle.join().unwrap_or_default();
                let stderr = stderr_handle.join().unwrap_or_default();
                panic!(
                    "release fixture did not become ready ({error}); status={status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn log_text(&self) -> String {
        fs::read_to_string(&self.log_path).unwrap_or_default()
    }

    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn wait_log_contains(&self, needle: &str, timeout: Duration) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = self.log_text();
            if text.contains(needle) {
                return text;
            }
            if Instant::now() >= deadline {
                panic!("timed out waiting for fixture log to contain {needle:?}; log:\n{text}");
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(mut self, label: &str) {
        self.stopped = true;
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "shutdown");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match self.child.try_wait().expect("poll release fixture") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    break self.child.wait().expect("reap killed release fixture");
                }
                None => thread::sleep(Duration::from_millis(20)),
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
            "{label} release fixture did not exit cleanly: {status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
        assert!(
            !stderr.to_ascii_lowercase().contains("panic"),
            "{label} release fixture stderr reported a panic:\n{stderr}"
        );
    }
}

impl Drop for ReleaseFixtureServer {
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
                    Ok(None) => thread::sleep(Duration::from_millis(20)),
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

fn run_uia(
    pid: u32,
    action: &str,
    name: Option<&str>,
    out: Option<&Path>,
    name_contains: bool,
    paths: &IsolatedPaths,
) -> CommandOutcome {
    let mut args = vec![
        "-NoProfile".to_owned(),
        "-ExecutionPolicy".to_owned(),
        "Bypass".to_owned(),
        "-File".to_owned(),
        release_fixture_dir()
            .join("uia_probe.ps1")
            .display()
            .to_string(),
        "-ProcessId".to_owned(),
        pid.to_string(),
        "-Action".to_owned(),
        action.to_owned(),
    ];
    if let Some(name) = name {
        args.push("-Name".to_owned());
        args.push(name.to_owned());
    }
    if name_contains {
        args.push("-NameContains".to_owned());
    }
    if let Some(out) = out {
        args.push("-Out".to_owned());
        args.push(out.display().to_string());
    }
    run_program(&powershell_exe(), &args, &paths.temp, &paths.envs(&[]))
}

fn uia_dump(pid: u32, paths: &IsolatedPaths) -> String {
    let outcome = run_uia(pid, "dump", None, None, false, paths);
    assert!(
        outcome.success(),
        "UIA dump failed for pid {pid}: {}",
        outcome.diagnostics()
    );
    outcome.stdout
}

fn wait_uia_contains(
    pid: u32,
    label: &str,
    needles: &[&str],
    timeout: Duration,
    paths: &IsolatedPaths,
) -> String {
    let deadline = Instant::now() + timeout;
    loop {
        let dump = match run_uia(pid, "dump", None, None, false, paths) {
            outcome if outcome.success() => outcome.stdout,
            outcome => format!("UIA dump error: {}", outcome.diagnostics()),
        };
        if needles.iter().all(|needle| dump.contains(needle)) {
            return dump;
        }
        if Instant::now() >= deadline {
            let tail: String = dump
                .lines()
                .rev()
                .take(160)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("\n");
            panic!(
                "timed out waiting for UIA {label}; expected {needles:?}; last dump tail:\n{tail}"
            );
        }
        thread::sleep(Duration::from_millis(150));
    }
}

fn uia_invoke(pid: u32, name: &str, name_contains: bool, paths: &IsolatedPaths) {
    let outcome = run_uia(pid, "invoke", Some(name), None, name_contains, paths);
    assert!(
        outcome.success(),
        "UIA invoke {name:?} failed: {}",
        outcome.diagnostics()
    );
    assert!(
        outcome.stdout.contains("invoked="),
        "UIA invoke {name:?} did not report invoked: {}",
        outcome.diagnostics()
    );
}

// ---------------------------------------------------------------------------
// Default tests: clean checkout, no artifacts, no GUI, no network
// ---------------------------------------------------------------------------

#[test]
fn build_identity_fixture_matches_workspace_versions_and_qualified_hashes() {
    let identity = load_identity();
    assert_eq!(APP_VERSION, "0.1.0");
    assert_eq!(identity["app"], "anvil-desktop");
    assert_eq!(identity["version"], APP_VERSION);
    assert_eq!(identity["build_profile"], "release-quick");
    assert_eq!(identity["rust_toolchain"], "1.99.1");
    assert_eq!(identity["bun_version"], "1.4.2");
    assert_eq!(
        identity["installer"],
        format!("Anvil-Desktop-Setup-{APP_VERSION}.exe")
    );
    assert_eq!(
        identity["payload"],
        format!("Anvil-Desktop-Payload-{APP_VERSION}.zip")
    );

    let sha_keys = [
        "installer_sha256",
        "payload_sha256",
        "desktop_exe_sha256",
        "bun_runtime_sha256",
        "server_entry_sha256",
        "launcher_sha256",
        "pyodide_worker_sha256",
        "web_index_sha256",
        "uninstaller_sha256",
        "manifest_sha256",
    ];
    let mut distinct_hashes = BTreeSet::new();
    for key in sha_keys {
        assert!(
            is_sha256_hex(&identity[key]),
            "{key} must be 64 lowercase hex characters: {}",
            identity[key]
        );
        distinct_hashes.insert(identity[key].as_str());
    }
    assert_eq!(
        distinct_hashes.len(),
        sha_keys.len(),
        "each pinned artifact hash should be distinct"
    );
    assert_eq!(identity["desktop_exe"], "stage/anvil-desktop.exe");
    assert_eq!(identity["uninstaller"], "stage/Uninstall.exe");
    assert_eq!(identity["manifest"], "stage/manifest.json");

    let installer_bytes = identity_u64(&identity, "installer_bytes");
    let payload_bytes = identity_u64(&identity, "payload_bytes");
    let desktop_bytes = identity_u64(&identity, "desktop_exe_bytes");
    let payload_files = identity_u64(&identity, "payload_files");
    let stage_files = identity_u64(&identity, "stage_files");
    let stage_bytes = identity_u64(&identity, "stage_bytes");
    let manifest_bytes = identity_u64(&identity, "manifest_bytes");
    let payload_manifest_bytes = identity_u64(&identity, "payload_manifest_bytes");
    let uninstaller_bytes = identity_u64(&identity, "uninstaller_bytes");
    assert!(installer_bytes > payload_bytes && payload_bytes > desktop_bytes && desktop_bytes > 0);
    assert!(uninstaller_bytes > 0 && manifest_bytes > 0 && payload_files > 0);
    assert_eq!(
        stage_files,
        payload_files + 1,
        "stage contains every manifest payload file plus manifest.json"
    );
    assert_eq!(
        payload_manifest_bytes + manifest_bytes,
        stage_bytes,
        "stage bytes equal manifest-listed payload bytes plus manifest.json"
    );
    assert_eq!(
        identity_u64(&identity, "bundled_skills"),
        BUILTIN_SKILLS.len() as u64
    );

    let repo = repo_root();
    for (relative, expected) in [
        ("package.json", "\"version\": \"0.1.0\""),
        ("apps/server/package.json", "\"version\": \"0.1.0\""),
        ("apps/web/package.json", "\"version\": \"0.1.0\""),
        ("apps/desktop/Cargo.toml", "version = \"0.1.0\""),
    ] {
        let text = fs::read_to_string(repo.join(relative))
            .unwrap_or_else(|error| panic!("read {relative}: {error}"));
        assert!(
            text.contains(expected),
            "{relative} must declare {expected}"
        );
    }
    let base_revision = &identity["base_revision"];
    assert_eq!(base_revision.len(), 40);
    assert!(base_revision.bytes().all(|byte| byte.is_ascii_hexdigit()));
    assert!(
        identity["working_tree"].contains("uncommitted"),
        "identity must record the dirty working tree explicitly"
    );
}

#[test]
fn release_fixtures_cover_every_required_scenario_web_parity_item_and_phase_evidence() {
    let scenarios = load_tsv("scenarios.tsv");
    let scenario_map: BTreeMap<&str, &BTreeMap<String, String>> = scenarios
        .iter()
        .map(|row| (row["id"].as_str(), row))
        .collect();
    for required in [
        "exact_artifact_checksums",
        "clean_install",
        "clean_host_no_global_bun_or_rust",
        "upgrade",
        "rollback",
        "uninstall",
        "preserved_data",
        "offline_start",
        "reconnect",
        "external_server_survives",
        "managed_port_conflict_preserves_unrelated_listener",
        "broken_install_reset_no_unrelated_connection",
        "no_orphan_owned_server",
        "memory",
        "files",
        "long_turn",
        "approval",
        "comparison_adopt",
        "export",
        "web_parity_math",
        "web_parity_charts",
        "web_parity_html",
        "manual_gaps",
    ] {
        assert!(
            scenario_map.contains_key(required),
            "scenarios.tsv missing required scenario {required}"
        );
    }
    for row in &scenarios {
        assert!(
            row["evidence_kind"].contains("installed")
                || row["evidence_kind"].contains("headless_fixture")
                || row["evidence_kind"].contains("manual_gap"),
            "scenario {} must distinguish evidence kind, got {}",
            row["id"],
            row["evidence_kind"]
        );
        let manual_gap = row["evidence_kind"].contains("manual_gap")
            && row["target"].contains("apps/desktop/reports/");
        assert!(
            row["target"].contains("_opt_in") || manual_gap,
            "scenario {} must reference an opt-in test or documented manual gap: {}",
            row["id"],
            row["target"]
        );
    }
    assert!(
        scenario_map["manual_gaps"]["target"].contains("release.md"),
        "manual gaps must point at the release report"
    );

    let parity = load_tsv("web_parity.tsv");
    let parity_map: BTreeMap<&str, &BTreeMap<String, String>> = parity
        .iter()
        .map(|row| (row["area"].as_str(), row))
        .collect();
    for required in [
        "protocol_transport",
        "shell_sidebar",
        "streaming_chat",
        "markdown_math",
        "citations_sources",
        "work_timeline",
        "answer_actions",
        "history_branching",
        "thread_management",
        "projects",
        "memory_modes",
        "memory_inspector_profile_facts_feedback",
        "attachments",
        "chart_data_table",
        "native_bar_line_charts",
        "area_pie_fallbacks",
        "svg_preview_export",
        "html_handoff",
        "mcp_status_settings",
        "copilot_device_flow",
        "provider_quota",
        "comparison_adoption",
        "shortcuts_preferences_accessibility",
    ] {
        assert!(
            parity_map.contains_key(required),
            "web_parity.tsv missing required area {required}"
        );
    }
    let math = &parity_map["markdown_math"]["explicit_outcome"];
    assert!(
        math.contains("typeset") && math.contains("invalid"),
        "explicit math outcome must document valid typesetting and invalid fallback: {math}"
    );
    let native_charts = &parity_map["native_bar_line_charts"]["explicit_outcome"];
    assert!(
        native_charts.contains("bar")
            && native_charts.contains("line")
            && native_charts.contains("native"),
        "explicit native chart outcome must name bar and line native charts: {native_charts}"
    );
    let fallback_charts = &parity_map["area_pie_fallbacks"]["explicit_outcome"];
    assert!(
        fallback_charts.contains("Area")
            && fallback_charts.contains("Pie")
            && fallback_charts.contains("table"),
        "explicit Area/Pie outcome must document labeled table fallbacks: {fallback_charts}"
    );
    let html = &parity_map["html_handoff"]["explicit_outcome"];
    assert!(
        html.contains("never executed") && html.contains("inert") && html.contains("Export .html"),
        "explicit HTML outcome must document inert source, no execution and export: {html}"
    );
    for area in [
        "markdown_math",
        "native_bar_line_charts",
        "area_pie_fallbacks",
        "html_handoff",
    ] {
        assert!(
            parity_map[area]["evidence"].contains("installed"),
            "web parity area {area} must record installed-app evidence"
        );
    }

    let phases = load_tsv("phase_evidence.tsv");
    let phase_map: BTreeMap<&str, &BTreeMap<String, String>> = phases
        .iter()
        .map(|row| (row["phase"].as_str(), row))
        .collect();
    for phase in [
        "00", "01", "02", "03", "04", "05", "06", "07", "08", "09", "10",
    ] {
        let row = phase_map
            .get(phase)
            .unwrap_or_else(|| panic!("phase_evidence.tsv missing phase {phase}"));
        assert_eq!(
            row["status"], "approved",
            "phase {phase} must be approved before release"
        );
        assert!(
            row["primary_evidence"].contains("PROGRESS.md"),
            "phase {phase} must cite tracker evidence"
        );
        assert!(
            !row["gaps"].is_empty(),
            "phase {phase} must record its documented gaps"
        );
    }
    // phase_evidence.tsv is a pre-review qualification snapshot for task 11.05. It records that
    // Phase 11 had no independent phase decision from this task and must not encode the eventual
    // phase decision; the tracker review owns that separate decision.
    let phase11 = &phase_map["11"];
    assert_eq!(phase11["status"], "pre_review_qualification");
    assert!(phase11["tasks"].contains("11.05"));
    for gap in [
        "Pristine",
        "screen-reader",
        "OS save dialog",
        "unsigned",
        "phase decision deferred",
    ] {
        assert!(
            phase11["gaps"].contains(gap),
            "phase 11 gap record must mention {gap}: {}",
            phase11["gaps"]
        );
    }

    let identity = load_identity();
    let report_path = repo_root()
        .join("apps")
        .join("desktop")
        .join("reports")
        .join("release.md");
    let report = fs::read_to_string(&report_path)
        .unwrap_or_else(|error| panic!("read {}: {error}", report_path.display()));
    for required in [
        "## Result",
        "## Build identity and checksums",
        "## Scenario results",
        "## Web parity verification",
        "## Phase evidence audit",
        "## Commands and results",
        "## Limitations and manual gaps",
        "## Release recommendation",
        "## Blockers",
        identity["installer_sha256"].as_str(),
        identity["payload_sha256"].as_str(),
        identity["desktop_exe_sha256"].as_str(),
        identity["uninstaller_sha256"].as_str(),
        identity["manifest_sha256"].as_str(),
        "not a pristine",
        "live screen-reader speech",
        "OS save",
        "does not approve",
    ] {
        assert!(
            report.contains(required),
            "release report must document {required}"
        );
    }
}

#[test]
fn sha256_helper_matches_known_vectors_and_release_fixture_assets_define_outcomes() {
    assert_eq!(
        hex_32(&sha256(b"")),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        hex_32(&sha256(b"abc")),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        hex_32(&sha256(
            b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
        )),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let fixture = release_fixture_dir();
    let answer =
        fs::read_to_string(fixture.join("answer.md")).expect("read release answer fixture");
    for expected in [
        "$E = mc^2$",
        "\\int_0^1 x^2 \\, dx = \\frac{1}{3}",
        "```math",
        "(anvil-cite:1)",
        "Parity math answer ready",
    ] {
        assert!(
            answer.contains(expected),
            "release answer fixture must contain {expected}"
        );
    }
    for (file, expected_type) in [
        ("chart_bar.json", "\"type\":\"bar\""),
        ("chart_line.json", "\"type\":\"line\""),
        ("chart_area.json", "\"type\":\"area\""),
        ("chart_pie.json", "\"type\":\"pie\""),
        ("chart_table.json", "\"type\":\"table\""),
    ] {
        let content = fs::read_to_string(fixture.join(file))
            .unwrap_or_else(|error| panic!("read {file}: {error}"));
        assert!(
            content.contains(expected_type),
            "{file} must define {expected_type}"
        );
        assert!(
            content.contains("\"data\"") || content.contains("\"rows\""),
            "{file} must carry chart data or rows"
        );
    }
    let html = fs::read_to_string(fixture.join("artifact_html.html")).expect("read HTML fixture");
    assert!(html.contains("<script>"));
    assert!(html.contains("window.__anvil_release_html_executed"));
    assert!(html.contains("https://example.invalid/release-tracker.css"));
    let svg = fs::read_to_string(fixture.join("artifact_svg.svg")).expect("read SVG fixture");
    assert!(svg.contains("<svg"));
    let fixture_script =
        fs::read_to_string(fixture.join("release_fixture.ts")).expect("read fixture server");
    for expected in [
        "ANVIL_RELEASE_FIXTURE",
        "tool/approvalRequired",
        "keeps exact order.",
        "Candidate stream complete.",
        "/revert",
        "turn-long-1000",
        "Long saved answer 1000 displays the tail.",
        "Parity answer review",
        "Compare approval review",
    ] {
        assert!(
            fixture_script.contains(expected),
            "release_fixture.ts must implement {expected}"
        );
    }
    let uia = fs::read_to_string(fixture.join("uia_probe.ps1")).expect("read UIA probe");
    assert!(uia.contains("InvokePattern"));
    assert!(uia.contains("PrintWindow"));
    assert!(uia.contains("ControlType"));
}

#[test]
fn isolated_release_environment_excludes_global_tools_and_real_credentials() {
    let first = test_root("default env root");
    let base = test_base().canonicalize().expect("canonical test base");
    let sentinel = first.join("existing-user-file.txt");
    fs::write(&sentinel, "must survive release root allocation").expect("write root sentinel");
    let second = test_root("default env root");
    assert_ne!(first, second, "test roots must be unique");
    assert_eq!(
        fs::read_to_string(&sentinel).expect("read root sentinel"),
        "must survive release root allocation"
    );
    assert!(
        second
            .canonicalize()
            .expect("canonical second root")
            .starts_with(&base)
    );
    let paths = IsolatedPaths::create(&first);
    let envs = paths.envs(&[]);
    let map: BTreeMap<String, String> = envs.iter().cloned().collect();
    for key in ["OPENCODE_API_KEY", "OPENAI_API_KEY", "OPENROUTER_API_KEY"] {
        assert_eq!(
            map.get(key).map(String::as_str),
            Some(SYNTHETIC_SECRET),
            "{key} must use the synthetic sentinel"
        );
    }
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
    assert_eq!(map.get("TEMP").map(PathBuf::from), Some(paths.temp.clone()));
    assert_eq!(
        map.get("RUNE_DIRS_ROOT").map(PathBuf::from),
        Some(paths.rune_dirs.clone())
    );
    assert!(
        paths.app_data_dir().starts_with(&first),
        "app data must stay under isolated root"
    );
    let path_lower = map.get("PATH").expect("isolated PATH").to_ascii_lowercase();
    let system_root = system_env_value("SystemRoot")
        .unwrap_or_else(|| r"C:\Windows".to_owned())
        .to_ascii_lowercase();
    assert_eq!(
        path_lower,
        format!("{system_root}\\system32;{system_root}"),
        "PATH must contain only isolated Windows system directories"
    );
    for forbidden in [
        "bun",
        "cargo",
        "rustc",
        "node_modules",
        ".cargo",
        ".bun",
        "anvil",
    ] {
        assert!(
            !path_lower.contains(forbidden),
            "isolated PATH must not resolve global/dev tool {forbidden}: {path_lower}"
        );
    }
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
            "isolated environment inherited unexpected key {key}"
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

// ---------------------------------------------------------------------------
// Opt-in real packaging / installed app tests
// ---------------------------------------------------------------------------

#[test]
#[ignore = "explicit opt-in release qualification; requires local packaging build; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1"]
fn release_artifacts_match_qualified_identity_checksums_and_manifest_opt_in() {
    let _guard = serial();
    require_artifacts();
    let identity = load_identity();
    let installer = installer_path();
    let payload = payload_zip_path();
    assert_eq!(
        fs::metadata(&installer)
            .expect("installer metadata")
            .len()
            .to_string(),
        identity["installer_bytes"]
    );
    assert_eq!(sha256_file(&installer), identity["installer_sha256"]);
    assert_eq!(
        fs::metadata(&payload)
            .expect("payload metadata")
            .len()
            .to_string(),
        identity["payload_bytes"]
    );
    assert_eq!(sha256_file(&payload), identity["payload_sha256"]);

    let stage = stage_dir();
    for (path_key, bytes_key, sha_key) in [
        ("desktop_exe", "desktop_exe_bytes", "desktop_exe_sha256"),
        ("bun_runtime", "bun_runtime_bytes", "bun_runtime_sha256"),
        ("server_entry", "server_entry_bytes", "server_entry_sha256"),
        ("launcher", "launcher_bytes", "launcher_sha256"),
        (
            "pyodide_worker",
            "pyodide_worker_bytes",
            "pyodide_worker_sha256",
        ),
        ("web_index", "web_index_bytes", "web_index_sha256"),
        ("uninstaller", "uninstaller_bytes", "uninstaller_sha256"),
        ("manifest", "manifest_bytes", "manifest_sha256"),
    ] {
        let relative = identity[path_key]
            .strip_prefix("stage/")
            .unwrap_or(&identity[path_key]);
        let path = stage.join(relative);
        assert!(path.is_file(), "stage artifact missing: {}", path.display());
        assert_eq!(
            fs::metadata(&path)
                .expect("stage artifact metadata")
                .len()
                .to_string(),
            identity[bytes_key],
            "stage size mismatch for {relative}"
        );
        assert_eq!(
            sha256_file(&path),
            identity[sha_key],
            "stage hash mismatch for {relative}"
        );
    }

    // Installer footer: ANVILPKG + offset + length + 32-byte payload SHA-256.
    let mut file = File::open(&installer).expect("open installer");
    let total = file.metadata().expect("installer metadata").len();
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::End(-56)).expect("seek footer");
    let mut footer = [0u8; 56];
    file.read_exact(&mut footer).expect("read footer");
    assert_eq!(&footer[..8], b"ANVILPKG");
    let offset = i64::from_le_bytes(footer[8..16].try_into().unwrap());
    let length = i64::from_le_bytes(footer[16..24].try_into().unwrap());
    let footer_hash = hex_32(footer[24..56].try_into().unwrap());
    assert_eq!(offset as u64 + length as u64 + 56, total);
    assert_eq!(length.to_string(), identity["payload_bytes"]);
    assert_eq!(footer_hash, identity["payload_sha256"]);

    let stage_files = all_files(&stage);
    assert_eq!(stage_files.len().to_string(), identity["stage_files"]);
    let stage_bytes: u64 = stage_files
        .values()
        .map(|path| fs::metadata(path).expect("stage file metadata").len())
        .sum();
    assert_eq!(stage_bytes.to_string(), identity["stage_bytes"]);
    let manifest_payload_bytes: u64 = stage_files
        .iter()
        .filter(|(relative, _)| relative.as_str() != "manifest.json")
        .map(|(_, path)| fs::metadata(path).expect("payload file metadata").len())
        .sum();
    assert_eq!(
        manifest_payload_bytes.to_string(),
        identity["payload_manifest_bytes"]
    );

    let manifest = fs::read_to_string(stage.join("manifest.json")).expect("read manifest");
    assert_eq!(
        manifest.matches("\"path\"").count().to_string(),
        identity["payload_files"],
        "manifest must list every payload file"
    );
    assert_eq!(
        manifest.matches("\"sha256\"").count().to_string(),
        identity["payload_files"],
        "manifest must hash every payload file"
    );
    for relative in stage_files
        .keys()
        .filter(|relative| relative.as_str() != "manifest.json")
    {
        assert!(
            manifest.contains(relative.as_str()),
            "manifest missing payload path {relative}"
        );
    }
    assert!(manifest.contains("\"version\":"));
    assert!(manifest.contains("\"0.1.0\""));
    assert!(manifest.contains(&identity["desktop_exe_sha256"]));
    assert!(manifest.contains(&identity["uninstaller_sha256"]));
    assert!(manifest.contains("server/app/index.js"));
    assert!(manifest.contains("server/web/index.html"));
    assert!(manifest.contains("server/skills"));

    let build_info =
        fs::read_to_string(package_root().join("build-info.json")).expect("read build-info");
    for expected in [
        identity["app"].as_str(),
        identity["version"].as_str(),
        identity["build_profile"].as_str(),
        identity["rust_toolchain"].as_str(),
        identity["bun_version"].as_str(),
        identity["installer_sha256"].as_str(),
        identity["payload_sha256"].as_str(),
        identity["installer_bytes"].as_str(),
        identity["payload_bytes"].as_str(),
        identity["stage_files"].as_str(),
        identity["stage_bytes"].as_str(),
        identity["payload_files"].as_str(),
        identity["payload_manifest_bytes"].as_str(),
        identity["bundled_skills"].as_str(),
    ] {
        assert!(
            build_info.contains(expected),
            "build-info.json missing {expected}"
        );
    }
    assert!(build_info.contains("\"bundled_skills\""));
    assert!(build_info.contains("\"payload_manifest_files\""));
    assert!(build_info.contains("\"stage\""));

    let sums = fs::read_to_string(package_root().join("SHA256SUMS.txt")).expect("read SHA256SUMS");
    let expected_sums = [
        (
            format!("Anvil-Desktop-Setup-{APP_VERSION}.exe"),
            "installer_sha256",
            false,
        ),
        (
            format!("Anvil-Desktop-Payload-{APP_VERSION}.zip"),
            "payload_sha256",
            false,
        ),
        (
            "stage/anvil-desktop.exe".to_owned(),
            "desktop_exe_sha256",
            true,
        ),
        (
            "stage/server/runtime/bun.exe".to_owned(),
            "bun_runtime_sha256",
            true,
        ),
        (
            "stage/server/app/index.js".to_owned(),
            "server_entry_sha256",
            true,
        ),
        (
            "stage/server/app/launcher.js".to_owned(),
            "launcher_sha256",
            true,
        ),
        (
            "stage/server/app/pyodide-worker.ts".to_owned(),
            "pyodide_worker_sha256",
            true,
        ),
        (
            "stage/server/web/index.html".to_owned(),
            "web_index_sha256",
            true,
        ),
        ("stage/Uninstall.exe".to_owned(), "uninstaller_sha256", true),
        ("stage/manifest.json".to_owned(), "manifest_sha256", true),
    ];
    let mut expected_lines = BTreeSet::new();
    for (relative, sha_key, in_stage) in &expected_sums {
        let path = if *in_stage {
            stage.join(
                relative
                    .strip_prefix("stage/")
                    .expect("stage-relative sum path"),
            )
        } else {
            package_root().join(relative)
        };
        let computed = sha256_file(&path);
        assert_eq!(
            &computed, &identity[*sha_key],
            "SHA256SUMS artifact hash mismatch for {relative}"
        );
        expected_lines.insert(format!("{computed}  {relative}"));
    }
    let actual_lines: BTreeSet<String> = sums
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    assert_eq!(
        actual_lines, expected_lines,
        "SHA256SUMS.txt must list the exact verified release artifacts"
    );
    let skills = stage_files
        .keys()
        .filter(|path| path.starts_with("server/skills/") && path.ends_with("/SKILL.md"))
        .count();
    assert_eq!(skills, BUILTIN_SKILLS.len());
    assert_eq!(
        fs::read(stage.join("LICENSE")).expect("stage LICENSE"),
        fs::read(repo_root().join("LICENSE")).expect("repo LICENSE")
    );
    assert_no_synthetic_secret_in_tree(&stage, "qualified package stage");
}

#[test]
#[ignore = "explicit opt-in release qualification; requires local packaging build; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1"]
fn installed_release_lifecycle_upgrade_rollback_uninstall_preserves_data_opt_in() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("installed lifecycle");
    let paths = IsolatedPaths::create(&root);
    let app_data = paths.app_data_dir();
    fs::create_dir_all(app_data.join("server")).expect("create isolated app data server dir");
    let user_file = app_data.join("server").join("user-keep.bin");
    let user_bytes = b"\x00\x01release user data must survive\xff".to_vec();
    fs::write(&user_file, &user_bytes).expect("write user data sentinel");
    let preferences_file = app_data.join("preferences.v1");
    fs::write(&preferences_file, "saved appearance and server preference").expect("write prefs");
    let drafts_file = app_data.join("drafts.v1");
    fs::write(&drafts_file, "saved drafts").expect("write drafts");
    let data_hashes = [
        (user_file.clone(), sha256_file(&user_file)),
        (preferences_file.clone(), sha256_file(&preferences_file)),
        (drafts_file.clone(), sha256_file(&drafts_file)),
    ];

    let copied_installer = copy_installer_to_fresh_dir(&paths, &root);
    let install_dir = root.join("Installed Release With Spaces");
    let log = root.join("install.log");
    let installed = run_program(
        &copied_installer,
        &installer_args(&install_dir, &log, false),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        installed.success(),
        "clean isolated install failed: {}",
        installed.diagnostics()
    );
    assert_eq!(
        sha256_file(&install_dir.join("anvil-desktop.exe")),
        load_identity()["desktop_exe_sha256"],
        "installed desktop binary must match qualified release binary"
    );
    assert!(install_dir.join(".anvil-install").is_file());
    let stage_readme = fs::read_to_string(stage_dir().join("README.txt")).expect("stage README");
    assert_eq!(
        fs::read_to_string(install_dir.join("README.txt")).expect("installed README"),
        stage_readme
    );
    for (path, hash) in &data_hashes {
        assert_eq!(&sha256_file(path), hash, "data changed during install");
    }

    let readme_path = install_dir.join("README.txt");
    let mut first_build_readme =
        fs::read_to_string(&readme_path).expect("read README before marking build");
    first_build_readme.push_str("\nFIRST_RELEASE_MARKER\n");
    fs::write(&readme_path, &first_build_readme).expect("mark previous build README");
    let upgrade_log = root.join("upgrade.log");
    let upgraded = run_program(
        &copied_installer,
        &installer_args(&install_dir, &upgrade_log, false),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        upgraded.success(),
        "isolated upgrade failed: {}",
        upgraded.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("upgraded README"),
        stage_readme,
        "upgrade must restore packaged files"
    );
    let backup_dir = PathBuf::from(format!("{}.anvil-backup", install_dir.display()));
    assert_eq!(
        fs::read_to_string(backup_dir.join("README.txt")).expect("backup README"),
        first_build_readme,
        "upgrade must retain the previous working build in the backup"
    );
    for (path, hash) in &data_hashes {
        assert_eq!(&sha256_file(path), hash, "data changed during upgrade");
    }

    let rollback_log = root.join("rollback.log");
    let rolled_back = run_program(
        &copied_installer,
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
        "isolated rollback failed: {}",
        rolled_back.diagnostics()
    );
    assert_eq!(
        fs::read_to_string(&readme_path).expect("rolled-back README"),
        first_build_readme,
        "rollback must restore the previous build"
    );
    assert_eq!(
        fs::read_to_string(backup_dir.join("README.txt")).expect("rotated backup README"),
        stage_readme,
        "rollback must keep the replaced build as the new backup"
    );
    for (path, hash) in &data_hashes {
        assert_eq!(&sha256_file(path), hash, "data changed during rollback");
    }

    let uninstall = run_program(
        &install_dir.join("Uninstall.exe"),
        &["/S".to_owned(), "/NoShellIntegration".to_owned()],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert_eq!(
        uninstall.status.code(),
        Some(0),
        "uninstaller failed: {}",
        uninstall.diagnostics()
    );
    for removed in [
        install_dir.join("anvil-desktop.exe"),
        install_dir.join("Uninstall.exe"),
        install_dir.join("manifest.json"),
        install_dir.join(".anvil-install"),
        backup_dir.clone(),
    ] {
        wait_path_gone(
            &format!("package file {}", removed.display()),
            &removed,
            Duration::from_secs(25),
        );
    }
    assert_eq!(
        fs::read_to_string(&readme_path).expect("preserved modified README"),
        first_build_readme,
        "uninstall must preserve a user-modified package file"
    );
    for (path, hash) in &data_hashes {
        assert_eq!(
            &sha256_file(path),
            hash,
            "uninstall must preserve user data"
        );
    }

    // Isolated shell-integration install/uninstall: real .lnk shortcuts are created in isolated
    // override folders, then removed by the owned uninstaller; no real shell folders are touched.
    let shortcut_dir = root.join("Release Shortcut Install");
    let shortcut_log = root.join("shortcut-install.log");
    let shortcut_install = run_program(
        &copied_installer,
        &installer_args(&shortcut_dir, &shortcut_log, true),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        shortcut_install.success(),
        "isolated shell-integration install failed: {}",
        shortcut_install.diagnostics()
    );
    let start_menu = paths.programs.join("Anvil Desktop");
    for shortcut in [
        start_menu.join("Anvil Desktop.lnk"),
        start_menu.join("Uninstall Anvil Desktop.lnk"),
        paths.desktop.join("Anvil Desktop.lnk"),
    ] {
        assert!(
            shortcut.is_file(),
            "shortcut missing: {}",
            shortcut.display()
        );
        assert!(fs::metadata(&shortcut).expect("shortcut metadata").len() > 0);
    }
    let shortcut_uninstall = run_program(
        &shortcut_dir.join("Uninstall.exe"),
        &["/S".to_owned()],
        &paths.temp,
        &paths.envs(&[]),
    );
    assert_eq!(
        shortcut_uninstall.status.code(),
        Some(0),
        "shortcut uninstaller failed: {}",
        shortcut_uninstall.diagnostics()
    );
    wait_path_gone(
        "shortcut install dir",
        &shortcut_dir,
        Duration::from_secs(25),
    );
    wait_path_gone(
        "owned Start Menu shortcuts",
        &start_menu,
        Duration::from_secs(10),
    );
    wait_path_gone(
        "owned desktop shortcut",
        &paths.desktop.join("Anvil Desktop.lnk"),
        Duration::from_secs(10),
    );
    for (path, hash) in &data_hashes {
        assert_eq!(&sha256_file(path), hash, "shortcut uninstall changed data");
    }
}

#[test]
#[ignore = "explicit opt-in release qualification; requires local packaging build; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1"]
fn installed_release_gui_managed_server_memory_files_restart_no_orphan_opt_in() {
    let _guard = serial();
    require_artifacts();
    ensure_port_free(3001);
    let root = test_root("installed managed server");
    let paths = IsolatedPaths::create(&root);
    fs::create_dir_all(paths.temp.join("runtime")).expect("create isolated runtime temp");
    let copied_installer = copy_installer_to_fresh_dir(&paths, &root);
    let install_dir = root.join("Managed Install With Spaces");
    let log = root.join("managed-install.log");
    let installed = run_program(
        &copied_installer,
        &installer_args(&install_dir, &log, false),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        installed.success(),
        "isolated managed install failed: {}",
        installed.diagnostics()
    );
    assert_eq!(
        sha256_file(&install_dir.join("anvil-desktop.exe")),
        load_identity()["desktop_exe_sha256"]
    );

    let mut desktop = DesktopProcess::launch(&install_dir, &[], &paths, &root, "managed");
    let pid = desktop.child.as_ref().expect("desktop process").id();
    desktop.wait_window();
    wait_health(3001, Duration::from_secs(30));
    wait_uia_contains(
        pid,
        "managed installed desktop connected",
        &["Connection: Connected"],
        Duration::from_secs(15),
        &paths,
    );

    // Packaged web client is also served by the bundled server.
    let web_index = raw_http_request(3001, "GET", "/", &[], &[]).expect("web index request");
    assert_eq!(web_index.status, 200);
    let content_type = web_index.header("content-type").unwrap_or("");
    assert!(
        content_type.to_ascii_lowercase().contains("text/html"),
        "web index Content-Type: {content_type}"
    );
    let web_html = String::from_utf8_lossy(&web_index.body);
    assert!(
        web_html.contains("<div id=\"root\">"),
        "web index body: {web_html}"
    );
    assert!(
        web_html.contains("/assets/index-"),
        "web index script missing"
    );

    let client = Client::new("http://127.0.0.1:3001").expect("managed loopback client");
    assert_eq!(client.health().expect("client health").version, APP_VERSION);
    let catalog: ModelCatalog = client.catalog().expect("managed catalog");
    let skill_names: BTreeSet<String> = catalog
        .skills
        .iter()
        .map(|skill| skill.name.clone())
        .collect();
    for expected in BUILTIN_SKILLS {
        assert!(
            skill_names.contains(expected),
            "bundled catalog missing skill {expected}: {skill_names:?}"
        );
    }

    let project = client
        .create_project(&CreateProjectRequest {
            name: "Release Qualification Project".to_owned(),
            description: Some("Installed memory and files".to_owned()),
            custom_instructions: Some("Keep release verification isolated.".to_owned()),
        })
        .expect("create installed project");
    let updated_project = client
        .update_project(
            &project.id,
            &UpdateProjectRequest {
                name: None,
                description: Some("Updated installed project description".to_owned()),
                custom_instructions: None,
            },
        )
        .expect("update installed project");
    assert_eq!(
        updated_project.description,
        "Updated installed project description"
    );
    let projects = client.list_projects().expect("list installed projects");
    assert!(
        projects.iter().any(|item| item.id == project.id
            && item.description == "Updated installed project description"),
        "installed project must be listed: {projects:?}"
    );

    let mut expertise = BTreeMap::new();
    expertise.insert("rust".to_owned(), ExpertiseLevel::Expert);
    let profile = client
        .update_user_profile(&UpdateUserProfileRequest {
            custom_instructions: Some("Installed release profile instructions.".to_owned()),
            expertise_map: Some(expertise),
            style_preferences: None,
        })
        .expect("update installed profile");
    assert_eq!(
        profile.custom_instructions,
        "Installed release profile instructions."
    );
    let fact = client
        .create_temporal_fact(&CreateTemporalFactRequest {
            bucket: FactBucket::SavedMemory,
            project_id: NullableField::Null,
            entity: "release".to_owned(),
            statement: "Installed local release data persists.".to_owned(),
            confidence: 0.9,
            pinned: false,
        })
        .expect("create installed temporal fact");
    let memory = client
        .get_memory_snapshot(None, false)
        .expect("read installed memory");
    assert_eq!(
        memory.profile.custom_instructions,
        "Installed release profile instructions."
    );
    assert!(
        memory
            .facts
            .iter()
            .any(|item| item.id == fact.id
                && item.statement == "Installed local release data persists."),
        "installed memory fact missing: {memory:?}"
    );

    let thread = client
        .create_thread(&CreateThreadRequest {
            title: Some("Installed release persistence".to_owned()),
            memory_mode: Some(ThreadMemoryMode::Full),
            project_id: NullableField::Value(project.id.clone()),
        })
        .expect("create installed thread");
    assert_eq!(thread.project_id.as_deref(), Some(project.id.as_str()));
    let upload_bytes = b"installed release binary file\n\x00\x01\xffpayload".to_vec();
    let upload = AttachmentUpload::new(
        "installed-release.bin",
        "application/octet-stream",
        upload_bytes.clone(),
    )
    .expect("build installed upload");
    let attachment = client
        .upload_attachment(&upload, Some(&thread.id))
        .expect("upload installed attachment");
    assert_eq!(attachment.thread_id.as_deref(), Some(thread.id.as_str()));
    assert_eq!(attachment.size_bytes, upload_bytes.len() as u64);
    let downloaded = client
        .download_attachment(&attachment.id)
        .expect("download installed attachment");
    assert_eq!(downloaded.bytes, upload_bytes);
    assert_eq!(
        downloaded.filename.as_deref(),
        Some("installed-release.bin")
    );

    let app_data = paths.app_data_dir();
    let db_path = app_data.join("server").join("anvil.db");
    let uploads_dir = app_data.join("server").join("uploads");
    assert!(
        db_path.is_file() && fs::metadata(&db_path).expect("db metadata").len() > 0,
        "installed DB missing in isolated app data: {}",
        db_path.display()
    );
    assert!(
        !install_dir.join("server").join("anvil.db").exists()
            && !install_dir.join("server").join("uploads").exists(),
        "server data must not live in the install folder"
    );
    assert!(
        all_files(&uploads_dir)
            .values()
            .any(|path| fs::read(path).ok().as_deref() == Some(upload_bytes.as_slice())),
        "uploaded bytes missing from isolated app data uploads"
    );

    desktop.close_gracefully(Some(3001));
    assert_no_processes_under(&install_dir, "after managed desktop exit");

    // Relaunch the installed desktop against the same isolated app data.
    let mut relaunched =
        DesktopProcess::launch(&install_dir, &[], &paths, &root, "managed-relaunch");
    relaunched.wait_window();
    wait_health(3001, Duration::from_secs(30));
    let client = Client::new("http://127.0.0.1:3001").expect("relaunched client");
    let projects = client.list_projects().expect("projects after restart");
    assert!(
        projects.iter().any(|item| item.id == project.id
            && item.description == "Updated installed project description"),
        "project must persist across installed restart"
    );
    let memory = client
        .get_memory_snapshot(None, false)
        .expect("memory after restart");
    assert_eq!(
        memory.profile.custom_instructions,
        "Installed release profile instructions."
    );
    assert!(
        memory
            .facts
            .iter()
            .any(|item| item.id == fact.id
                && item.statement == "Installed local release data persists."),
        "memory fact must persist across installed restart"
    );
    let threads = client.list_threads().expect("threads after restart");
    assert!(
        threads
            .iter()
            .any(|item| item.id == thread.id && item.title == "Installed release persistence"),
        "thread must persist across installed restart: {threads:?}"
    );
    let snapshot: ThreadSnapshot = client
        .get_thread_snapshot(&thread.id)
        .expect("thread snapshot after restart");
    assert_eq!(snapshot.thread.id, thread.id);
    let downloaded = client
        .download_attachment(&attachment.id)
        .expect("download attachment after restart");
    assert_eq!(downloaded.bytes, upload_bytes);
    assert_eq!(
        downloaded.filename.as_deref(),
        Some("installed-release.bin")
    );

    relaunched.close_gracefully(Some(3001));
    assert_no_processes_under(&install_dir, "after relaunched desktop exit");
    assert_no_synthetic_secret_in_tree(&app_data, "isolated installed app data");
}

#[test]
#[ignore = "explicit opt-in release qualification; requires local packaging build; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1"]
fn installed_release_gui_offline_reconnect_survival_and_port_conflict_opt_in() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("installed offline reconnect");
    let paths = IsolatedPaths::create(&root);
    fs::create_dir_all(paths.temp.join("runtime")).expect("create isolated runtime temp");
    let copied_installer = copy_installer_to_fresh_dir(&paths, &root);
    let install_dir = root.join("Offline Install With Spaces");
    let log = root.join("offline-install.log");
    let installed = run_program(
        &copied_installer,
        &installer_args(&install_dir, &log, false),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        installed.success(),
        "isolated offline install failed: {}",
        installed.diagnostics()
    );

    let port = free_port();
    let server_arg = format!("--server=http://127.0.0.1:{port}");
    let mut desktop = DesktopProcess::launch(&install_dir, &[server_arg], &paths, &root, "offline");
    let pid = desktop.child.as_ref().expect("desktop process").id();
    desktop.wait_window();
    wait_uia_contains(
        pid,
        "offline installed desktop error status",
        &["Connection: Error", "Provider usage and settings: closed"],
        Duration::from_secs(20),
        &paths,
    );
    let offline_dump = uia_dump(pid, &paths);
    assert!(
        offline_dump.contains("connection refused") || offline_dump.contains("Connection: Error"),
        "offline start should surface the connection failure:\n{offline_dump}"
    );
    let offline_processes = win32::processes_under(&install_dir);
    assert!(
        offline_processes
            .iter()
            .all(|(_, path)| !path.to_ascii_lowercase().ends_with("bun.exe")),
        "explicit external target must not spawn managed bundled Bun: {offline_processes:?}"
    );

    let fixture = ReleaseFixtureServer::start(&paths, &root, Some(port), "reconnect");
    assert_eq!(fixture.base_url(), format!("http://127.0.0.1:{port}"));
    uia_invoke(pid, "Provider usage and settings: closed", false, &paths);
    wait_uia_contains(
        pid,
        "settings dialog server controls",
        &["Switch server", "Server URL"],
        Duration::from_secs(15),
        &paths,
    );
    uia_invoke(pid, "Switch server", false, &paths);
    wait_uia_contains(
        pid,
        "reconnected installed desktop",
        &["Connection: Connected", "Parity answer review"],
        Duration::from_secs(20),
        &paths,
    );
    let fixture_log = fixture.wait_log_contains("GET /api/threads", Duration::from_secs(5));
    for request in [
        "GET /api/health",
        "GET /api/models",
        "GET /api/projects",
        "GET /api/threads",
    ] {
        assert!(
            fixture_log.contains(request),
            "external fixture did not receive startup request {request}:\n{fixture_log}"
        );
    }

    let mut fixture = fixture;
    assert!(fixture.is_alive());
    desktop.close_gracefully(None);
    assert_no_processes_under(&install_dir, "after external-target desktop exit");
    assert!(
        fixture.is_alive(),
        "closing the installed desktop must not terminate an explicit external server"
    );
    assert_health_contract(port);
    fixture.stop("reconnect");
    assert!(
        wait_port_closed(port, Duration::from_secs(5)),
        "stopped fixture should release its port"
    );

    // A pre-existing healthy listener on the managed origin 3001 must never be adopted or killed.
    ensure_port_free(3001);
    let listener = ReleaseFixtureServer::start(&paths, &root, Some(3001), "port-conflict");
    let conflict_desktop =
        DesktopProcess::launch(&install_dir, &[], &paths, &root, "port-conflict");
    let conflict_pid = conflict_desktop
        .child
        .as_ref()
        .expect("desktop process")
        .id();
    let conflict_dump = wait_uia_contains(
        conflict_pid,
        "managed port conflict visible",
        &["Connection: Error", "Provider usage and settings: closed"],
        Duration::from_secs(20),
        &paths,
    );
    assert!(
        !conflict_dump.contains("Connection: Connected"),
        "occupied managed port must fail closed rather than attach:\n{conflict_dump}"
    );
    let conflict_log = listener.log_text();
    assert!(
        !conflict_log.contains("GET /api/models") && !conflict_log.contains("GET /api/threads"),
        "installed desktop must not dispatch startup requests to an occupied managed port:\n{conflict_log}"
    );
    let mut conflict_desktop = conflict_desktop;
    conflict_desktop.close_gracefully(None);
    assert_no_processes_under(&install_dir, "after port-conflict desktop exit");
    let mut listener = listener;
    assert!(
        listener.is_alive(),
        "occupied managed port listener must survive the installed desktop"
    );
    assert_health_contract(3001);
    listener.stop("port-conflict");
    assert!(
        wait_port_closed(3001, Duration::from_secs(5)),
        "port-conflict fixture should release 3001 after stop"
    );
}

#[test]
#[ignore = "explicit opt-in release qualification; requires local packaging build; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1"]
fn installed_release_gui_broken_install_reset_fails_closed_zero_unrelated_connections_opt_in() {
    let _guard = serial();
    require_artifacts();
    let identity = load_identity();
    let root = test_root("installed broken install reset");
    let paths = IsolatedPaths::create(&root);
    fs::create_dir_all(paths.temp.join("runtime")).expect("create isolated runtime temp");
    let released_exe = stage_dir().join("anvil-desktop.exe");
    assert_eq!(
        fs::metadata(&released_exe)
            .expect("released desktop exe metadata")
            .len()
            .to_string(),
        identity["desktop_exe_bytes"],
        "verified released desktop exe size must match the pinned identity"
    );
    assert_eq!(
        sha256_file(&released_exe),
        identity["desktop_exe_sha256"],
        "verified released desktop exe hash must match the pinned identity"
    );

    let install_dir = root.join("Broken Install With Spaces");
    fs::create_dir_all(install_dir.join("server"))
        .expect("create incomplete empty server directory");
    let copied_exe = install_dir.join("anvil-desktop.exe");
    fs::copy(&released_exe, &copied_exe)
        .expect("copy verified released app exe beside incomplete server directory");
    assert_eq!(
        sha256_file(&copied_exe),
        identity["desktop_exe_sha256"],
        "copied released app exe must remain byte-identical"
    );
    assert!(
        fs::read_dir(install_dir.join("server"))
            .expect("read incomplete server directory")
            .next()
            .is_none(),
        "server directory must remain empty/incomplete for the broken-install regression"
    );

    let mut listener = ExclusiveLoopbackListener::bind(3001);
    let mut desktop =
        DesktopProcess::launch(&install_dir, &[], &paths, &root, "broken-install-reset");
    let pid = desktop.child.as_ref().expect("desktop process").id();
    desktop.wait_window();
    let startup_dump = wait_uia_contains(
        pid,
        "broken installation discovery error",
        &[
            "Connection: Error",
            "packaged local server is incomplete: missing server/runtime/bun.exe",
            "Provider usage and settings: closed",
        ],
        Duration::from_secs(20),
        &paths,
    );
    assert!(
        !startup_dump.contains("Connection: Connected"),
        "broken installation must fail closed at startup:\n{startup_dump}"
    );
    let startup_processes = win32::processes_under(&install_dir);
    assert!(
        startup_processes
            .iter()
            .all(|(_, path)| !path.to_ascii_lowercase().ends_with("bun.exe")),
        "broken installation must not spawn a managed bundled Bun process: {startup_processes:?}"
    );
    listener.assert_no_connections_for("after broken-install startup", Duration::from_millis(500));

    uia_invoke(pid, "Provider usage and settings: closed", false, &paths);
    wait_uia_contains(
        pid,
        "broken installation settings server controls",
        &["Switch server", "Reset server", "Server URL"],
        Duration::from_secs(15),
        &paths,
    );
    listener.assert_no_connections_for(
        "after opening settings on broken installation",
        Duration::from_millis(300),
    );

    uia_invoke(pid, "Reset server", false, &paths);
    let reset_dump = wait_uia_contains(
        pid,
        "broken installation reset failure message",
        &[
            "Could not reset server:",
            "packaged local server is incomplete: missing server/runtime/bun.exe",
        ],
        Duration::from_secs(10),
        &paths,
    );
    assert!(
        reset_dump.lines().any(|line| {
            line.contains("Could not reset server:")
                && line.contains("missing server/runtime/bun.exe")
        }),
        "Reset server must surface the discovery failure as one visible alert:\n{reset_dump}"
    );
    listener.assert_no_connections_for(
        "after Reset server on broken installation (including health)",
        Duration::from_millis(1200),
    );

    desktop.close_gracefully(None);
    assert_no_processes_under(&install_dir, "after broken-install desktop exit");
    listener.assert_no_connections_for(
        "after closing broken-install desktop",
        Duration::from_millis(300),
    );
}

#[test]
#[ignore = "explicit opt-in release qualification; requires local packaging build; run cargo +1.99.1 test --manifest-path apps/desktop/Cargo.toml --locked -j 1 -p anvil-desktop --test release_check -- --include-ignored --test-threads=1"]
fn installed_release_gui_web_parity_and_comparison_opt_in() {
    let _guard = serial();
    require_artifacts();
    let root = test_root("installed web parity");
    let paths = IsolatedPaths::create(&root);
    fs::create_dir_all(paths.temp.join("runtime")).expect("create isolated runtime temp");
    let copied_installer = copy_installer_to_fresh_dir(&paths, &root);
    let install_dir = root.join("Web Parity Install With Spaces");
    let log = root.join("parity-install.log");
    let installed = run_program(
        &copied_installer,
        &installer_args(&install_dir, &log, false),
        &paths.temp,
        &paths.envs(&[]),
    );
    assert!(
        installed.success(),
        "isolated web-parity install failed: {}",
        installed.diagnostics()
    );

    let fixture = ReleaseFixtureServer::start(&paths, &root, None, "parity");
    let port: u16 = fixture
        .base_url()
        .rsplit(':')
        .next()
        .and_then(|value| value.parse().ok())
        .expect("fixture port");
    let server_arg = format!("--server={}", fixture.base_url());
    let mut desktop = DesktopProcess::launch(&install_dir, &[server_arg], &paths, &root, "parity");
    let pid = desktop.child.as_ref().expect("desktop process").id();
    desktop.wait_window();

    wait_uia_contains(
        pid,
        "connected installed parity desktop",
        &["Connection: Connected", "Parity answer review"],
        Duration::from_secs(20),
        &paths,
    );

    // Select the parity answer thread through the installed app's real sidebar.
    uia_invoke(pid, "Parity answer review", true, &paths);
    let parity_dump = wait_uia_contains(
        pid,
        "installed parity math, charts and HTML outcomes",
        &[
            "Parity math answer ready",
            "\\int_0^1 x^2 \\, dx = \\frac{1}{3}",
            "Chart preview: Latency by release train",
            "Chart preview: Cached response trend",
            "Requested chart type: Area",
            "Requested chart type: Pie",
            "SVG preview image: Release Metrics Diagram",
            "HTML source preview: Release Checklist",
            "Export .html",
        ],
        Duration::from_secs(25),
        &paths,
    );
    assert!(
        parity_dump.contains("Open in Browser is unavailable")
            || parity_dump.contains("Open in Browser is unavailable:")
            || parity_dump.contains("inert"),
        "installed HTML preview must expose inert/unavailable guidance:\n{parity_dump}"
    );
    assert!(
        !parity_dump
            .lines()
            .any(|line| line.starts_with("Heading\tRelease Checklist")),
        "HTML fixture must remain inert source, not rendered heading markup:\n{parity_dump}"
    );
    let screenshot = root.join("installed-parity.png");
    let shot = run_uia(pid, "screenshot", None, Some(&screenshot), false, &paths);
    assert!(
        shot.success(),
        "installed parity screenshot capture failed: {}",
        shot.diagnostics()
    );
    assert!(
        screenshot.is_file()
            && fs::metadata(&screenshot)
                .expect("screenshot metadata")
                .len()
                > 0,
        "installed parity screenshot missing at {}; capture output: {}",
        screenshot.display(),
        shot.stdout
    );

    // Long saved conversation: 1000 parent-linked turns; virtualized tail remains readable.
    uia_invoke(pid, "Long saved conversation", true, &paths);
    wait_uia_contains(
        pid,
        "installed long saved conversation tail",
        &["Long saved answer 1000 displays the tail."],
        Duration::from_secs(20),
        &paths,
    );

    // Comparison + approval + 120-segment candidate stream + explicit adoption.
    uia_invoke(pid, "Compare approval review", true, &paths);
    wait_uia_contains(
        pid,
        "installed compare thread selected",
        &["Original compare answer."],
        Duration::from_secs(20),
        &paths,
    );
    uia_invoke(pid, "Compare with another model", false, &paths);
    wait_uia_contains(
        pid,
        "comparison split view opened",
        &["Compare models", "Run candidate"],
        Duration::from_secs(15),
        &paths,
    );
    uia_invoke(pid, "Run candidate", false, &paths);
    let turn_log = fixture.wait_log_contains("TURN thread=thread-compare", Duration::from_secs(15));
    for expected in [
        "\"parentTurnId\":null",
        "\"modelId\":\"opencode-go/glm-5\"",
        "\"readOnlyMemory\":true",
        "\"input\":\"Compare release readiness.\"",
        "\"clientMessageId\":\"desktop-",
    ] {
        assert!(
            turn_log.contains(expected),
            "comparison candidate wire request missing {expected}:\n{turn_log}"
        );
    }
    wait_uia_contains(
        pid,
        "comparison candidate approval card",
        &["Approve", "Always allow in thread", "Deny"],
        Duration::from_secs(20),
        &paths,
    );
    uia_invoke(pid, "Approve", false, &paths);
    fixture.wait_log_contains(
        "APPROVAL thread=thread-compare approval=apr-release-turn-compare-candidate-1 body={\"decision\":\"approve\"}",
        Duration::from_secs(10),
    );
    fixture.wait_log_contains(
        "SSE_COMPLETE thread=thread-compare",
        Duration::from_secs(30),
    );
    let restored_dump = wait_uia_contains(
        pid,
        "comparison candidate completed and original branch restored",
        &[
            "Candidate stream complete.",
            "Original branch active; candidate branch preserved.",
            "Adopt candidate",
        ],
        Duration::from_secs(25),
        &paths,
    );
    assert!(
        !restored_dump.contains("Candidate stream failed"),
        "candidate must complete cleanly"
    );
    fixture.wait_log_contains(
        "REVERT thread=thread-compare body={\"toTurnId\":\"turn-compare-1\"}",
        Duration::from_secs(10),
    );
    uia_invoke(pid, "Adopt candidate", false, &paths);
    wait_uia_contains(
        pid,
        "comparison adopted candidate branch",
        &["Candidate branch active; original branch preserved."],
        Duration::from_secs(20),
        &paths,
    );
    fixture.wait_log_contains(
        "REVERT thread=thread-compare body={\"toTurnId\":\"turn-compare-candidate-1\"}",
        Duration::from_secs(10),
    );
    let verify_log = fixture.log_text();
    assert_eq!(
        verify_log.matches("TURN thread=thread-compare").count(),
        1,
        "exactly one comparison candidate POST expected:\n{verify_log}"
    );
    assert_eq!(
        verify_log.matches("APPROVAL thread=thread-compare").count(),
        1,
        "exactly one approval decision POST expected:\n{verify_log}"
    );

    let mut fixture = fixture;
    assert!(fixture.is_alive());
    desktop.close_gracefully(None);
    assert_no_processes_under(&install_dir, "after web-parity desktop exit");
    assert!(
        fixture.is_alive(),
        "web-parity external fixture must survive installed desktop exit"
    );
    fixture.stop("parity");
    assert!(
        wait_port_closed(port, Duration::from_secs(5)),
        "web-parity fixture should release its port after stop"
    );
}
