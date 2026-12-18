//! Versioned appearance and server preferences with corrupt-safe file I/O and an off-thread
//! writer.
//!
//! Preferences contain the explicit theme, text scale percentage and optional saved server URL.
//! Server precedence is documented in [`crate::worker::resolve_startup`]: CLI `--server`, then
//! `ANVIL_SERVER_URL`, then the saved preference, then the loopback default. The saved server
//! URL is validated before it is accepted and diagnostics never echo raw URLs or credentials.
//! Saves are serialized by a dedicated `anvil-preferences` thread; acknowledgements return
//! through a shared inbox and waker so the UI thread never performs filesystem writes.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use rune::Waker;
use rune::dirs::AppDirs;

use crate::drafts::APP_DIR_ID;
use crate::worker::WakerHandle;

/// Preferences file inside the app data directory.
pub const PREFERENCES_FILE_NAME: &str = "preferences.v1";
/// Upper bound for a readable or writable preferences file.
pub const MAX_PREFERENCES_FILE_BYTES: u64 = 64 * 1024;
/// Version recorded in the preferences file header and `version` field.
pub const PREFERENCES_SCHEMA_VERSION: u32 = 1;
/// Default text scale percentage.
pub const DEFAULT_TEXT_SCALE_PERCENT: u16 = 100;
/// Minimum supported text scale percentage.
pub const MIN_TEXT_SCALE_PERCENT: u16 = 80;
/// Maximum supported text scale percentage.
pub const MAX_TEXT_SCALE_PERCENT: u16 = 120;
/// Explicit text scale choices offered by the settings dialog (minimum, default, maximum).
pub const TEXT_SCALE_PRESETS: [u16; 3] = [
    MIN_TEXT_SCALE_PERCENT,
    DEFAULT_TEXT_SCALE_PERCENT,
    MAX_TEXT_SCALE_PERCENT,
];

const PREFERENCES_HEADER: &str = "ANVIL-PREFERENCES-V1";

/// Explicit light/dark appearance preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePreference {
    #[default]
    Light,
    Dark,
}

impl ThemePreference {
    pub fn wire_value(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    pub fn is_dark(self) -> bool {
        self == Self::Dark
    }
}

/// Persisted appearance and saved server preference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferences {
    pub theme: ThemePreference,
    pub text_scale_percent: u16,
    pub server_url: Option<String>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemePreference::Light,
            text_scale_percent: DEFAULT_TEXT_SCALE_PERCENT,
            server_url: None,
        }
    }
}

impl Preferences {
    /// Applies the text scale percentage as a multiplier for `Cx::zoom`.
    pub fn text_scale(&self) -> f32 {
        let percent = self
            .text_scale_percent
            .clamp(MIN_TEXT_SCALE_PERCENT, MAX_TEXT_SCALE_PERCENT);
        f32::from(percent) / 100.0
    }

    /// Returns validated preferences and an optional safe warning when a field was reset.
    ///
    /// Invalid or out-of-range fields fall back to their defaults without echoing raw server
    /// URLs or credentials.
    pub fn validated(mut self) -> (Self, Option<String>) {
        let mut warning: Option<String> = None;
        if !(MIN_TEXT_SCALE_PERCENT..=MAX_TEXT_SCALE_PERCENT).contains(&self.text_scale_percent) {
            self.text_scale_percent = DEFAULT_TEXT_SCALE_PERCENT;
            warning = Some(
                "Saved text scale was out of range; the default 100% scale is in use.".to_owned(),
            );
        }
        if let Some(raw) = self.server_url.take() {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                self.server_url = None;
            } else {
                match crate::worker::validate_server_origin(trimmed) {
                    Ok(origin) => self.server_url = Some(origin),
                    Err(_) => {
                        self.server_url = None;
                        let message =
                            "Saved server preference was invalid and was ignored.".to_owned();
                        warning = Some(match warning {
                            Some(existing) => format!("{existing} {message}"),
                            None => message,
                        });
                    }
                }
            }
        }
        (self, warning)
    }
}

/// Result of loading preferences, including a safe warning for corrupt or invalid data.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PreferencesLoad {
    pub preferences: Preferences,
    pub warning: Option<String>,
}

impl PreferencesLoad {
    pub fn defaults() -> Self {
        Self::default()
    }

    fn warning(message: impl Into<String>) -> Self {
        Self {
            preferences: Preferences::default(),
            warning: Some(message.into()),
        }
    }
}

/// Path of the preferences file inside the platform app data directory (`data()`).
pub fn preferences_path_for_dirs(dirs: &AppDirs) -> PathBuf {
    dirs.data().join(PREFERENCES_FILE_NAME)
}

/// Platform app data preferences path, or `None` when no home/data folder can be resolved.
pub fn default_preferences_path() -> Option<PathBuf> {
    AppDirs::new(APP_DIR_ID).map(|dirs| preferences_path_for_dirs(&dirs))
}

fn escape_field(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_field(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.next()? {
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                _ => return None,
            },
            '\t' | '\r' => return None,
            other => out.push(other),
        }
    }
    Some(out)
}

/// Encodes preferences into the versioned line-oriented format with escaped fields.
pub fn encode_preferences(preferences: &Preferences) -> String {
    let mut out = String::from(PREFERENCES_HEADER);
    out.push('\n');
    out.push_str(&format!("version\t{PREFERENCES_SCHEMA_VERSION}\n"));
    out.push_str(&format!("theme\t{}\n", preferences.theme.wire_value()));
    out.push_str(&format!("text_scale\t{}\n", preferences.text_scale_percent));
    if let Some(server_url) = preferences
        .server_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        out.push_str("server_url\t");
        out.push_str(&escape_field(server_url));
        out.push('\n');
    }
    out
}

/// Decodes preferences leniently per field: corrupt structure or unsupported versions fall back
/// to defaults, invalid or out-of-range fields reset individually and return safe warnings.
pub fn decode_preferences(raw: &str) -> PreferencesLoad {
    let mut lines = raw.split('\n');
    let Some(header) = lines.next() else {
        return PreferencesLoad::warning("Saved settings could not be read; defaults are in use.");
    };
    if header.trim_end_matches('\r') != PREFERENCES_HEADER {
        return PreferencesLoad::warning(
            "Saved settings were unreadable or from an unsupported version; defaults are in use.",
        );
    }

    let mut version: Option<u32> = None;
    let mut theme_raw: Option<String> = None;
    let mut scale_raw: Option<String> = None;
    let mut server_raw: Option<String> = None;
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some((key_raw, value_raw)) = line.split_once('\t') else {
            return PreferencesLoad::warning("Saved settings were corrupt; defaults are in use.");
        };
        if key_raw.is_empty() || value_raw.contains('\t') {
            return PreferencesLoad::warning("Saved settings were corrupt; defaults are in use.");
        }
        let Some(key) = unescape_field(key_raw) else {
            return PreferencesLoad::warning("Saved settings were corrupt; defaults are in use.");
        };
        match key.as_str() {
            "version" | "theme" | "text_scale" | "server_url" => {
                let Some(value) = unescape_field(value_raw) else {
                    return PreferencesLoad::warning(
                        "Saved settings were corrupt; defaults are in use.",
                    );
                };
                match key.as_str() {
                    "version" => {
                        if version.is_some() {
                            return PreferencesLoad::warning(
                                "Saved settings were corrupt; defaults are in use.",
                            );
                        }
                        version = value.trim().parse::<u32>().ok();
                    }
                    "theme" => theme_raw = Some(value),
                    "text_scale" => scale_raw = Some(value),
                    "server_url" => server_raw = Some(value),
                    _ => {}
                }
            }
            // Unknown future fields are ignored safely, but must still be well-formed escaped data.
            _ => {
                if unescape_field(value_raw).is_none() {
                    return PreferencesLoad::warning(
                        "Saved settings were corrupt; defaults are in use.",
                    );
                }
            }
        }
    }

    let Some(version) = version else {
        return PreferencesLoad::warning(
            "Saved settings are missing a schema version; defaults are in use.",
        );
    };
    if version != PREFERENCES_SCHEMA_VERSION {
        return PreferencesLoad::warning(format!(
            "Saved settings use unsupported version {version}; defaults are in use."
        ));
    }

    let mut warnings: Vec<String> = Vec::new();
    let theme = match theme_raw.as_deref().map(str::trim) {
        None => ThemePreference::default(),
        Some("light") => ThemePreference::Light,
        Some("dark") => ThemePreference::Dark,
        Some(_) => {
            warnings.push("Saved theme was invalid; using Light.".to_owned());
            ThemePreference::default()
        }
    };
    let text_scale_percent = match scale_raw.as_deref().map(str::trim) {
        None => DEFAULT_TEXT_SCALE_PERCENT,
        Some(raw) => match raw.parse::<u16>() {
            Ok(percent) if (MIN_TEXT_SCALE_PERCENT..=MAX_TEXT_SCALE_PERCENT).contains(&percent) => {
                percent
            }
            _ => {
                warnings
                    .push("Saved text scale was invalid or out of range; using 100%.".to_owned());
                DEFAULT_TEXT_SCALE_PERCENT
            }
        },
    };
    let server_url = match server_raw.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(raw) => match crate::worker::validate_server_origin(raw) {
            Ok(origin) => Some(origin),
            Err(_) => {
                warnings.push("Saved server preference was invalid and was ignored.".to_owned());
                None
            }
        },
    };
    let warning = if warnings.is_empty() {
        None
    } else {
        Some(warnings.join(" "))
    };
    PreferencesLoad {
        preferences: Preferences {
            theme,
            text_scale_percent,
            server_url,
        },
        warning,
    }
}

/// Reads preferences safely. Missing files use defaults with no warning; oversized, unreadable,
/// corrupt or unsupported files fall back to defaults with a safe warning.
pub fn load_preferences_file(path: &Path) -> PreferencesLoad {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return PreferencesLoad::defaults();
        }
        Err(_) => {
            return PreferencesLoad::warning(
                "Saved settings could not be read; defaults are in use.",
            );
        }
    };
    if metadata.len() > MAX_PREFERENCES_FILE_BYTES {
        return PreferencesLoad::warning("Saved settings file is too large; defaults are in use.");
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return PreferencesLoad::warning("Saved settings could not be read; defaults are in use.");
    };
    decode_preferences(&raw)
}

/// Writes preferences atomically through a sibling temporary file.
pub fn save_preferences_file(path: &Path, preferences: &Preferences) -> Result<(), String> {
    let encoded = encode_preferences(preferences);
    if encoded.len() as u64 > MAX_PREFERENCES_FILE_BYTES {
        return Err(format!(
            "preferences file exceeds the {MAX_PREFERENCES_FILE_BYTES} byte limit"
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create preferences directory failed: {}", error.kind()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(PREFERENCES_FILE_NAME);
    let temp = path.with_file_name(format!("{file_name}.tmp"));
    fs::write(&temp, encoded.as_bytes())
        .map_err(|error| format!("write preferences failed: {}", error.kind()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("replace preferences failed: {}", error.kind()));
    }
    Ok(())
}

/// File-backed preferences storage rooted at one explicit app data path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FilePreferencesRepository {
    path: PathBuf,
}

impl FilePreferencesRepository {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Blocking preferences repository used by the background writer thread.
pub trait PreferencesRepository: Send + Sync + fmt::Debug {
    fn load(&self) -> PreferencesLoad;
    fn save(&self, revision: u64, preferences: &Preferences) -> Result<(), String>;
}

impl PreferencesRepository for FilePreferencesRepository {
    fn load(&self) -> PreferencesLoad {
        load_preferences_file(&self.path)
    }

    fn save(&self, _revision: u64, preferences: &Preferences) -> Result<(), String> {
        save_preferences_file(&self.path, preferences)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreferencesAck {
    pub revision: u64,
    pub result: Result<(), String>,
}

#[derive(Debug)]
struct PreferencesSaveRequest {
    revision: u64,
    preferences: Preferences,
}

#[derive(Debug)]
struct PreferencesSaveShared {
    state: Mutex<PreferencesSaveState>,
    ready: Condvar,
}

#[derive(Debug, Default)]
struct PreferencesSaveState {
    pending: Option<PreferencesSaveRequest>,
    closing: bool,
}

#[derive(Debug)]
struct PreferencesWriter {
    shared: Arc<PreferencesSaveShared>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Drop for PreferencesWriter {
    fn drop(&mut self) {
        {
            let mut state = self
                .shared
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.closing = true;
        }
        self.shared.ready.notify_all();
        if let Some(join) = self
            .join
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take()
        {
            let _ = join.join();
        }
    }
}

/// UI-side controller for asynchronous preference saves.
#[derive(Clone, Debug)]
pub struct PreferencesStore {
    repository: Option<Arc<dyn PreferencesRepository>>,
    writer: Option<Arc<PreferencesWriter>>,
    acks: Arc<Mutex<Vec<PreferencesAck>>>,
    waker: WakerHandle,
    next_revision: u64,
    latest_revision: u64,
    acked_revision: u64,
    last_scheduled: Preferences,
    last_error: Option<String>,
}

impl Default for PreferencesStore {
    fn default() -> Self {
        Self {
            repository: None,
            writer: None,
            acks: Arc::new(Mutex::new(Vec::new())),
            waker: WakerHandle::new(),
            next_revision: 0,
            latest_revision: 0,
            acked_revision: 0,
            last_scheduled: Preferences::default(),
            last_error: None,
        }
    }
}

impl PartialEq for PreferencesStore {
    fn eq(&self, other: &Self) -> bool {
        self.next_revision == other.next_revision
            && self.latest_revision == other.latest_revision
            && self.acked_revision == other.acked_revision
            && self.last_scheduled == other.last_scheduled
            && self.last_error == other.last_error
    }
}

impl PreferencesStore {
    /// Installs the waker used by the writer thread when an acknowledgement arrives.
    pub fn set_waker(&self, wake: Waker) {
        self.waker.set(wake);
    }

    pub fn has_repository(&self) -> bool {
        self.repository.is_some()
    }

    /// True while a scheduled save has not yet been acknowledged.
    pub fn is_saving(&self) -> bool {
        self.repository.is_some() && self.latest_revision > self.acked_revision
    }

    pub fn next_revision(&self) -> u64 {
        self.next_revision
    }

    pub fn latest_revision(&self) -> u64 {
        self.latest_revision
    }

    pub fn acked_revision(&self) -> u64 {
        self.acked_revision
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Last preferences snapshot handed to the writer (or loaded at startup).
    pub fn scheduled_snapshot(&self) -> &Preferences {
        &self.last_scheduled
    }

    /// Attaches a repository, starts its writer thread and adopts `loaded` as the baseline.
    pub fn attach(&mut self, repository: Arc<dyn PreferencesRepository>, loaded: Preferences) {
        let waker = self.waker.clone();
        let acks = Arc::clone(&self.acks);
        let repository_for_thread = Arc::clone(&repository);
        let shared = Arc::new(PreferencesSaveShared {
            state: Mutex::new(PreferencesSaveState::default()),
            ready: Condvar::new(),
        });
        let shared_for_thread = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("anvil-preferences".to_owned())
            .spawn(move || writer_loop(repository_for_thread, shared_for_thread, acks, waker));
        {
            let mut pending = self.acks.lock().unwrap_or_else(|error| error.into_inner());
            pending.clear();
        }
        self.repository = Some(repository);
        self.writer = match spawned {
            Ok(join) => Some(Arc::new(PreferencesWriter {
                shared,
                join: Mutex::new(Some(join)),
            })),
            Err(_) => None,
        };
        self.next_revision = 0;
        self.latest_revision = 0;
        self.acked_revision = 0;
        self.last_scheduled = loaded;
        self.last_error = if self.writer.is_some() {
            None
        } else {
            Some("preferences writer unavailable".to_owned())
        };
    }

    /// Coalesces the desired preferences into one pending save and returns whether the visible
    /// save status changed. A failed save with the same desired snapshot can be retried.
    pub fn queue_save(&mut self, desired: &Preferences) -> bool {
        self.queue_save_inner(desired, false)
    }

    /// Schedules an explicit reset save even when the desired snapshot matches the loaded baseline.
    pub fn queue_save_force(&mut self, desired: &Preferences) -> bool {
        self.queue_save_inner(desired, true)
    }

    fn queue_save_inner(&mut self, desired: &Preferences, force: bool) -> bool {
        if self.repository.is_none() {
            return false;
        }
        let had_error = self.last_error.is_some();
        if !force && desired == &self.last_scheduled && !had_error {
            return false;
        }
        let was_saving = self.is_saving();
        self.next_revision = self.next_revision.saturating_add(1);
        let revision = self.next_revision;
        self.latest_revision = revision;
        self.last_scheduled = desired.clone();
        self.last_error = None;
        let changed = !was_saving || had_error;
        let Some(writer) = self.writer.as_ref() else {
            self.last_error = Some("preferences writer unavailable".to_owned());
            return true;
        };
        {
            let mut state = writer
                .shared
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.pending = Some(PreferencesSaveRequest {
                revision,
                preferences: desired.clone(),
            });
        }
        writer.shared.ready.notify_one();
        changed
    }

    /// Drains acknowledgements delivered by the writer thread.
    pub fn take_acks(&self) -> Vec<PreferencesAck> {
        let mut pending = self.acks.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *pending)
    }

    /// Applies one acknowledgement. Stale, duplicate and out-of-range revisions are ignored.
    pub fn apply_ack(&mut self, ack: PreferencesAck) -> bool {
        if ack.revision == 0
            || ack.revision > self.latest_revision
            || ack.revision <= self.acked_revision
        {
            return false;
        }
        match ack.result {
            Ok(()) => {
                let was_saving = self.is_saving();
                let had_error = self.last_error.is_some();
                self.acked_revision = ack.revision;
                if ack.revision == self.latest_revision {
                    self.last_error = None;
                }
                let now_saving = self.is_saving();
                (was_saving && !now_saving) || (had_error && self.last_error.is_none())
            }
            Err(message) => {
                // An older failure cannot override the newer save that is already queued.
                if ack.revision != self.latest_revision {
                    return false;
                }
                self.acked_revision = ack.revision;
                let changed = self.last_error.as_deref() != Some(message.as_str());
                self.last_error = Some(message);
                changed
            }
        }
    }
}

fn writer_loop(
    repository: Arc<dyn PreferencesRepository>,
    shared: Arc<PreferencesSaveShared>,
    acks: Arc<Mutex<Vec<PreferencesAck>>>,
    waker: WakerHandle,
) {
    loop {
        let request = {
            let mut state = shared
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            loop {
                if let Some(request) = state.pending.take() {
                    break Some(request);
                }
                if state.closing {
                    break None;
                }
                state = shared
                    .ready
                    .wait(state)
                    .unwrap_or_else(|error| error.into_inner());
            }
        };
        let Some(request) = request else {
            return;
        };
        let result = repository.save(request.revision, &request.preferences);
        {
            let mut pending = acks.lock().unwrap_or_else(|error| error.into_inner());
            pending.push(PreferencesAck {
                revision: request.revision,
                result,
            });
        }
        waker.wake();
    }
}
