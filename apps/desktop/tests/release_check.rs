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
