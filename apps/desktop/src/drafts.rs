//! Scoped draft persistence: compacting, a corrupt-safe on-disk format and an off-thread writer.
//!
//! Draft text is local UI state, keyed by server origin plus thread or new-chat project. Saves
//! are serialized by a dedicated writer thread; acknowledgements flow back through an inbox and
//! waker so the UI thread can reject stale replies without ever touching the filesystem.

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use rune::Waker;
use rune::dirs::AppDirs;

use crate::worker::WakerHandle;

/// Reverse-DNS app folder used for local app data.
pub const APP_DIR_ID: &str = "com.anvil.desktop";
/// Draft file inside the app data directory.
pub const DRAFTS_FILE_NAME: &str = "drafts.v1";
/// Upper bound for a readable drafts file; larger or unreadable files are treated as corrupt.
pub const MAX_DRAFTS_FILE_BYTES: u64 = 4 * 1024 * 1024;

const DRAFTS_HEADER: &str = "ANVIL-DRAFTS-V1";

/// Compacted draft entries keyed by scoped draft identity.
pub type DraftMap = BTreeMap<String, String>;

/// Path of the drafts file inside the platform app data directory (`data()`).
pub fn drafts_path_for_dirs(dirs: &AppDirs) -> PathBuf {
    dirs.data().join(DRAFTS_FILE_NAME)
}

/// Platform app data drafts path, or `None` when no home/data folder can be resolved.
pub fn default_drafts_path() -> Option<PathBuf> {
    AppDirs::new(APP_DIR_ID).map(|dirs| drafts_path_for_dirs(&dirs))
}

/// Drops empty and whitespace-only entries so the persisted map stays bounded.
pub fn compact_drafts<I>(drafts: I) -> DraftMap
where
    I: IntoIterator<Item = (String, String)>,
{
    let mut compacted = DraftMap::new();
    for (key, value) in drafts {
        if !key.is_empty() && !value.trim().is_empty() {
            compacted.insert(key, value);
        }
    }
    compacted
}

/// Clears a draft only when its trimmed text still matches the accepted prompt.
pub fn clear_sent_draft(drafts: &mut DraftMap, key: &str, sent_prompt: &str) -> bool {
    let matches = drafts
        .get(key)
        .is_some_and(|current| current.trim() == sent_prompt.trim());
    if matches {
        drafts.remove(key);
    }
    matches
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

/// Encodes compacted drafts into a versioned, line-oriented format with escaped fields.
pub fn encode_drafts(drafts: &DraftMap) -> String {
    let mut out = String::from(DRAFTS_HEADER);
    out.push('\n');
    for (key, value) in drafts {
        if key.is_empty() || value.trim().is_empty() {
            continue;
        }
        out.push_str(&escape_field(key));
        out.push('\t');
        out.push_str(&escape_field(value));
        out.push('\n');
    }
    out
}

/// Decodes the drafts file. Any corrupt header, line or escape yields an empty map.
pub fn decode_drafts(raw: &str) -> DraftMap {
    let mut lines = raw.split('\n');
    let Some(header) = lines.next() else {
        return DraftMap::new();
    };
    if header.trim_end_matches('\r') != DRAFTS_HEADER {
        return DraftMap::new();
    }
    let mut drafts = DraftMap::new();
    for line in lines {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let Some((key_raw, value_raw)) = line.split_once('\t') else {
            return DraftMap::new();
        };
        if key_raw.is_empty() || value_raw.contains('\t') {
            return DraftMap::new();
        }
        let Some(key) = unescape_field(key_raw) else {
            return DraftMap::new();
        };
        let Some(value) = unescape_field(value_raw) else {
            return DraftMap::new();
        };
        if key.is_empty() || value.trim().is_empty() {
            continue;
        }
        drafts.insert(key, value);
    }
    drafts
}

/// Reads compacted drafts; a missing, oversized, undecodable or corrupt file yields an empty map.
pub fn load_drafts_file(path: &Path) -> DraftMap {
    let Ok(metadata) = fs::metadata(path) else {
        return DraftMap::new();
    };
    if metadata.len() > MAX_DRAFTS_FILE_BYTES {
        return DraftMap::new();
    }
    let Ok(raw) = fs::read_to_string(path) else {
        return DraftMap::new();
    };
    compact_drafts(decode_drafts(&raw))
}

/// Writes the compacted drafts atomically through a sibling temporary file.
///
/// The encoded payload must fit the same bound the loader accepts. A replacement failure keeps
/// the previous file intact and removes only the temporary sibling so a later save can retry.
pub fn save_drafts_file(path: &Path, drafts: &DraftMap) -> Result<(), String> {
    let encoded = encode_drafts(drafts);
    if encoded.len() as u64 > MAX_DRAFTS_FILE_BYTES {
        return Err(format!(
            "drafts file exceeds the {MAX_DRAFTS_FILE_BYTES} byte limit"
        ));
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("create drafts directory failed: {}", error.kind()))?;
    }
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(DRAFTS_FILE_NAME);
    let temp = path.with_file_name(format!("{file_name}.tmp"));
    fs::write(&temp, encoded.as_bytes())
        .map_err(|error| format!("write drafts failed: {}", error.kind()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("replace drafts failed: {}", error.kind()));
    }
    Ok(())
}

/// File-backed draft storage rooted at one explicit app data path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileDraftRepository {
    path: PathBuf,
}

impl FileDraftRepository {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Blocking draft repository used by the background writer thread.
pub trait DraftRepository: Send + Sync + fmt::Debug {
    fn load(&self) -> DraftMap;
    fn save(&self, revision: u64, drafts: &DraftMap) -> Result<(), String>;
}

impl DraftRepository for FileDraftRepository {
    fn load(&self) -> DraftMap {
        load_drafts_file(&self.path)
    }

    fn save(&self, _revision: u64, drafts: &DraftMap) -> Result<(), String> {
        save_drafts_file(&self.path, drafts)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftAck {
    pub revision: u64,
    pub result: Result<(), String>,
}

#[derive(Debug)]
struct DraftSaveRequest {
    revision: u64,
    drafts: DraftMap,
}

#[derive(Debug)]
struct DraftSaveShared {
    state: Mutex<DraftSaveState>,
    ready: Condvar,
}

#[derive(Debug, Default)]
struct DraftSaveState {
    pending: Option<DraftSaveRequest>,
    closing: bool,
}

/// Shared writer lifetime. Cloning `DraftStore` shares this owner; the last drop flushes the
/// latest pending save and joins the writer thread.
#[derive(Debug)]
struct DraftWriter {
    shared: Arc<DraftSaveShared>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl Drop for DraftWriter {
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

/// UI-side controller for asynchronous draft saves.
#[derive(Clone, Debug)]
pub struct DraftStore {
    repository: Option<Arc<dyn DraftRepository>>,
    writer: Option<Arc<DraftWriter>>,
    acks: Arc<Mutex<Vec<DraftAck>>>,
    waker: WakerHandle,
    next_revision: u64,
    latest_revision: u64,
    acked_revision: u64,
    last_scheduled: DraftMap,
    last_error: Option<String>,
}

impl Default for DraftStore {
    fn default() -> Self {
        Self {
            repository: None,
            writer: None,
            acks: Arc::new(Mutex::new(Vec::new())),
            waker: WakerHandle::new(),
            next_revision: 0,
            latest_revision: 0,
            acked_revision: 0,
            last_scheduled: DraftMap::new(),
            last_error: None,
        }
    }
}

impl PartialEq for DraftStore {
    fn eq(&self, other: &Self) -> bool {
        self.next_revision == other.next_revision
            && self.latest_revision == other.latest_revision
            && self.acked_revision == other.acked_revision
            && self.last_scheduled == other.last_scheduled
            && self.last_error == other.last_error
    }
}

impl DraftStore {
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

    /// Last snapshot handed to the writer (or loaded at startup).
    pub fn scheduled_snapshot(&self) -> &DraftMap {
        &self.last_scheduled
    }

    /// Attaches a repository, starts its writer thread and adopts `loaded` as the baseline.
    pub fn attach(&mut self, repository: Arc<dyn DraftRepository>, loaded: DraftMap) {
        let waker = self.waker.clone();
        let acks = Arc::clone(&self.acks);
        let repository_for_thread = Arc::clone(&repository);
        let shared = Arc::new(DraftSaveShared {
            state: Mutex::new(DraftSaveState::default()),
            ready: Condvar::new(),
        });
        let shared_for_thread = Arc::clone(&shared);
        let spawned = thread::Builder::new()
            .name("anvil-drafts".to_owned())
            .spawn(move || writer_loop(repository_for_thread, shared_for_thread, acks, waker));
        {
            let mut pending = self.acks.lock().unwrap_or_else(|error| error.into_inner());
            pending.clear();
        }
        self.repository = Some(repository);
        self.writer = match spawned {
            Ok(join) => Some(Arc::new(DraftWriter {
                shared,
                join: Mutex::new(Some(join)),
            })),
            Err(_) => None,
        };
        self.next_revision = 0;
        self.latest_revision = 0;
        self.acked_revision = 0;
        self.last_scheduled = compact_drafts(loaded);
        self.last_error = if self.writer.is_some() {
            None
        } else {
            Some("draft writer unavailable".to_owned())
        };
    }

    /// Coalesces the desired map into one pending save and returns whether the visible save
    /// status changed. A failed save with the same desired map can be retried by calling again.
    pub fn queue_save(&mut self, desired: DraftMap) -> bool {
        if self.repository.is_none() {
            return false;
        }
        let desired = compact_drafts(desired);
        let had_error = self.last_error.is_some();
        if desired == self.last_scheduled && !had_error {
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
            self.last_error = Some("draft writer unavailable".to_owned());
            return true;
        };
        {
            let mut state = writer
                .shared
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // Only the newest unpublished map is retained: coalescing keeps memory bounded
            // while the writer serialises each atomic file replacement off-thread.
            state.pending = Some(DraftSaveRequest {
                revision,
                drafts: desired,
            });
        }
        writer.shared.ready.notify_one();
        changed
    }

    /// Drains acknowledgements delivered by the writer thread.
    pub fn take_acks(&self) -> Vec<DraftAck> {
        let mut pending = self.acks.lock().unwrap_or_else(|error| error.into_inner());
        std::mem::take(&mut *pending)
    }

    /// Applies one acknowledgement. Stale, duplicate and out-of-range revisions are ignored.
    pub fn apply_ack(&mut self, ack: DraftAck) -> bool {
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
    repository: Arc<dyn DraftRepository>,
    shared: Arc<DraftSaveShared>,
    acks: Arc<Mutex<Vec<DraftAck>>>,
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
        let result = repository.save(request.revision, &request.drafts);
        {
            let mut pending = acks.lock().unwrap_or_else(|error| error.into_inner());
            pending.push(DraftAck {
                revision: request.revision,
                result,
            });
        }
        waker.wake();
    }
}
