use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{ModelCatalog, ThreadSnapshot, ThreadSummary};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ComparisonPhase, ComparisonUi, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState,
    PendingRequest, RenameTarget, ResourceKind, SceneMode, SettingsUi, StreamBinding,
};
use anvil_desktop::drafts::{
    APP_DIR_ID, FileDraftRepository, drafts_path_for_dirs, load_drafts_file,
};
use anvil_desktop::preferences::{
    DEFAULT_TEXT_SCALE_PERCENT, FilePreferencesRepository, MAX_PREFERENCES_FILE_BYTES,
    MAX_TEXT_SCALE_PERCENT, MIN_TEXT_SCALE_PERCENT, PREFERENCES_FILE_NAME,
    PREFERENCES_SCHEMA_VERSION, Preferences, PreferencesAck, PreferencesLoad,
    PreferencesRepository, TEXT_SCALE_PRESETS, ThemePreference, decode_preferences,
    encode_preferences, load_preferences_file, preferences_path_for_dirs, save_preferences_file,
};
use anvil_desktop::uploads::{AttachmentStageStatus, StagedAttachment};
use anvil_desktop::views::dialogs::settings::{
    SETTINGS_APPEARANCE_RESET_KEY, SETTINGS_DIALOG_CLOSE_KEY, SETTINGS_DIALOG_KEY,
    SETTINGS_DIALOG_METERS_KEY, SETTINGS_DIALOG_PROVIDER_KEY, SETTINGS_DIALOG_REFRESH_KEY,
    SETTINGS_DIALOG_STATUS_KEY, SETTINGS_DIALOG_TITLE_KEY, SETTINGS_PREFERENCES_ERROR_KEY,
    SETTINGS_PREFERENCES_RETRY_KEY, SETTINGS_PREFERENCES_SECTION_KEY,
    SETTINGS_PREFERENCES_TITLE_KEY, SETTINGS_PREFERENCES_WARNING_KEY, SETTINGS_SCALE_CURRENT_KEY,
    SETTINGS_SCALE_GROUP_KEY, SETTINGS_SERVER_BLOCKED_KEY, SETTINGS_SERVER_CURRENT_KEY,
    SETTINGS_SERVER_ERROR_KEY, SETTINGS_SERVER_INPUT_KEY, SETTINGS_SERVER_PRECEDENCE_KEY,
    SETTINGS_SERVER_RESET_KEY, SETTINGS_SERVER_SAVED_KEY, SETTINGS_SERVER_SECTION_KEY,
    SETTINGS_SERVER_SWITCH_KEY, SETTINGS_THEME_CURRENT_KEY, SETTINGS_THEME_DARK_KEY,
    SETTINGS_THEME_GROUP_KEY, SETTINGS_THEME_LIGHT_KEY, quota_meter_key, text_scale_option_key,
};
use anvil_desktop::views::topbar::ANVIL_LOGO_KEY;
use anvil_desktop::worker::{
    BackendMsg, BackendPayload, BackendReply, DEFAULT_SERVER_URL, FakeClock, RuntimeState,
    Transport, resolve_startup,
};
use anvil_desktop::{app, app_spec, scenes};
use rune::dirs::AppDirs;
use rune::{Env, Ime, Key, KeyEvent, KeyPlatform, Mods, Runtime};

const SERVER_A: &str = "http://127.0.0.1:4010";
const SERVER_B: &str = "http://127.0.0.1:4020";
const SERVER_ENV: &str = "http://127.0.0.1:4030";
const SERVER_CLI: &str = "http://127.0.0.1:4040";

#[derive(Default)]
struct MockTransportState {
    calls: usize,
    health_version: String,
    snapshot_title: String,
}

#[derive(Clone)]
struct MockTransport {
    state: Arc<Mutex<MockTransportState>>,
}

impl std::fmt::Debug for MockTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MockTransport")
            .field("calls", &self.total_calls())
            .finish()
    }
}

impl MockTransport {
    fn new(health_version: &str) -> Self {
        Self {
            state: Arc::new(Mutex::new(MockTransportState {
                calls: 0,
                health_version: health_version.to_owned(),
                snapshot_title: format!("{health_version} snapshot"),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MockTransportState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn total_calls(&self) -> usize {
        self.lock().calls
    }

    fn set_health_version(&self, version: &str) {
        self.lock().health_version = version.to_owned();
    }

    fn set_snapshot_title(&self, title: &str) {
        self.lock().snapshot_title = title.to_owned();
    }
}

impl Transport for MockTransport {
    fn health(&self) -> Result<Health, ClientError> {
        let mut state = self.lock();
        state.calls += 1;
        Ok(Health {
            ok: true,
            version: state.health_version.clone(),
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.lock().calls += 1;
        Ok(empty_catalog())
    }

    fn catalog_with_quota(&self) -> Result<ModelCatalog, ClientError> {
        self.lock().calls += 1;
        Ok(empty_catalog())
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.lock().calls += 1;
        Ok(Vec::new())
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.lock().calls += 1;
        Ok(Vec::new())
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let mut state = self.lock();
        state.calls += 1;
        let title = state.snapshot_title.clone();
        Ok(ThreadSnapshot {
            thread: thread(thread_id, &title),
            turns: Vec::new(),
            active_path_turn_ids: Vec::new(),
        })
    }
}

fn empty_catalog() -> ModelCatalog {
    ModelCatalog {
        default_model_id: "auto".to_owned(),
        models: Vec::new(),
        skills: Vec::new(),
        quota: None,
    }
}

fn thread(id: &str, title: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: None,
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn project(id: &str, name: &str) -> Project {
    Project {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        name: name.to_owned(),
        description: String::new(),
        custom_instructions: String::new(),
        created_at: "2026-12-18T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-18T10:00:00.000Z".to_owned(),
    }
}

fn snapshot_for(thread_id: &str, title: &str) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: thread(thread_id, title),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    }
}

struct FakePrefsRepository {
    initial: Preferences,
    saved: Mutex<Option<Preferences>>,
    load_warning: Option<String>,
    failures_remaining: AtomicUsize,
    attempts: AtomicUsize,
    saves: Mutex<Vec<(u64, Preferences, ThreadId)>>,
}

impl std::fmt::Debug for FakePrefsRepository {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FakePrefsRepository")
            .field("saves", &self.save_count())
            .field("attempts", &self.attempts.load(Ordering::SeqCst))
            .finish()
    }
}

impl FakePrefsRepository {
    fn new(initial: Preferences) -> Self {
        Self {
            initial,
            saved: Mutex::new(None),
            load_warning: None,
            failures_remaining: AtomicUsize::new(0),
            attempts: AtomicUsize::new(0),
            saves: Mutex::new(Vec::new()),
        }
    }

    fn current(&self) -> Preferences {
        self.saved
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
            .unwrap_or_else(|| self.initial.clone())
    }

    fn save_count(&self) -> usize {
        self.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len()
    }

    fn attempt_count(&self) -> usize {
        self.attempts.load(Ordering::SeqCst)
    }

    fn saves(&self) -> Vec<(u64, Preferences, ThreadId)> {
        self.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl PreferencesRepository for FakePrefsRepository {
    fn load(&self) -> PreferencesLoad {
        PreferencesLoad {
            preferences: self.current(),
            warning: self.load_warning.clone(),
        }
    }

    fn save(&self, revision: u64, preferences: &Preferences) -> Result<(), String> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let remaining = self.failures_remaining.load(Ordering::SeqCst);
        if remaining > 0 {
            self.failures_remaining.fetch_sub(1, Ordering::SeqCst);
            return Err("simulated disk failure".to_owned());
        }
        self.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push((revision, preferences.clone(), std::thread::current().id()));
        *self.saved.lock().unwrap_or_else(|error| error.into_inner()) = Some(preferences.clone());
        Ok(())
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
            "anvil-preferences-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn prefs_path(&self) -> PathBuf {
        let dirs = AppDirs::rooted(self.path.clone(), APP_DIR_ID);
        preferences_path_for_dirs(&dirs)
    }

    fn drafts_path(&self) -> PathBuf {
        let dirs = AppDirs::rooted(self.path.clone(), APP_DIR_ID);
        drafts_path_for_dirs(&dirs)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn base_state(transport: &MockTransport, origin: &str) -> AppState {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(Arc::new(transport.clone()), clock);
    runtime.connect(origin).expect("connect mock origin");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = anvil_desktop::views::sidebar::LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = true;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(Vec::new());
    state.threads_status = LoadState::Ready;
    state
}

fn open_settings_ready(state: &mut AppState, origin: &str) {
    state.settings = SettingsUi::scene_ready(None);
    state.server_url_input.replace_text(origin);
}

fn render(state: AppState, size: (f32, f32), env_dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .wheel_glide(false)
        .with_state(state)
        .headless_runtime(size, Env::new(env_dark, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

fn find_by_key<S: 'static>(rt: &Runtime<S>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn has_key<S: 'static>(rt: &Runtime<S>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn subtree_text<S: 'static>(rt: &Runtime<S>, key: &str) -> String {
    let root = find_by_key(rt, key);
    let prefix = format!("{}/", root.path);
    rt.elements()
        .into_iter()
        .filter(|element| element.path == root.path || element.path.starts_with(&prefix))
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn press_key(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent {
        key: key.clone(),
        mods: Mods::default(),
    });
    rt.key_up(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn focus_key(rt: &mut Runtime<AppState>, key: &str) {
    let key = key.to_owned();
    rt.update(move |_state, tx| tx.focus(key, true));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn settle_frames(rt: &mut Runtime<AppState>, frames: usize) {
    for _ in 0..frames {
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn wait_prefs_ok(rt: &mut Runtime<AppState>, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        let store = &rt.state.preferences_store;
        if store.latest_revision() > 0 && !store.is_saving() && store.last_error().is_none() {
            rt.settle_all();
            rt.frame(1.0 / 60.0);
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for preferences save ({label}): latest={} acked={} saving={} error={:?}",
                store.latest_revision(),
                store.acked_revision(),
                store.is_saving(),
                store.last_error()
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_prefs_error(rt: &mut Runtime<AppState>, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        let store = &rt.state.preferences_store;
        if store.last_error().is_some() {
            rt.settle_all();
            rt.frame(1.0 / 60.0);
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for preferences save error ({label}): latest={} acked={} saving={} error={:?}",
                store.latest_revision(),
                store.acked_revision(),
                store.is_saving(),
                store.last_error()
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_drafts_ok(rt: &mut Runtime<AppState>, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        let store = &rt.state.draft_store;
        if store.latest_revision() > 0 && !store.is_saving() && store.last_error().is_none() {
            rt.settle_all();
            rt.frame(1.0 / 60.0);
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for draft save ({label}): latest={} acked={} saving={} error={:?}",
                store.latest_revision(),
                store.acked_revision(),
                store.is_saving(),
                store.last_error()
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_until(
    rt: &mut Runtime<AppState>,
    label: &str,
    mut predicate: impl FnMut(&Runtime<AppState>) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        if predicate(rt) {
            rt.settle_all();
            rt.frame(1.0 / 60.0);
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for {label}: origin={:?} gen={} pending_requests={} pending_quota={} health={:?} snapshot={:?}",
                rt.state.runtime.server_url(),
                rt.state.runtime.generation(),
                rt.state.pending_requests.len(),
                rt.state.pending_quota_requests.len(),
                rt.state.health,
                rt.state
                    .selected_snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.thread.title.clone())
            );
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_server_idle(rt: &mut Runtime<AppState>, label: &str) {
    wait_until(rt, label, |rt| {
        rt.state.pending_requests.is_empty()
            && rt.state.pending_quota_requests.is_empty()
            && rt.state.runtime.active_request_count() == 0
    });
}

fn assert_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
    assert!(
        rt.duplicate_keys().is_empty(),
        "{label} duplicate keys: {:?}",
        rt.duplicate_keys()
    );
}

#[test]
fn preferences_helpers_round_trip_and_corrupt_variants_are_safe() {
    let temp = TempDir::new("helpers");
    let dirs = AppDirs::rooted(temp.path.clone(), APP_DIR_ID);
    assert_eq!(
        preferences_path_for_dirs(&dirs),
        temp.path
            .join("data")
            .join(APP_DIR_ID)
            .join(PREFERENCES_FILE_NAME)
    );

    let preferences = Preferences {
        theme: ThemePreference::Dark,
        text_scale_percent: MAX_TEXT_SCALE_PERCENT,
        server_url: Some(SERVER_A.to_owned()),
    };
    let encoded = encode_preferences(&preferences);
    assert!(encoded.starts_with("ANVIL-PREFERENCES-V1\n"));
    assert!(encoded.contains(&format!("version\t{PREFERENCES_SCHEMA_VERSION}\n")));
    assert!(encoded.contains("theme\tdark\n"));
    assert!(encoded.contains("text_scale\t120\n"));
    assert_eq!(
        decode_preferences(&encoded),
        PreferencesLoad {
            preferences: preferences.clone(),
            warning: None,
        }
    );
    let with_unknown = format!("{encoded}future_field\tignored\n");
    assert_eq!(decode_preferences(&with_unknown).preferences, preferences);

    for corrupt in [
        "",
        "{not json",
        "OTHER\nversion\t1\ntheme\tdark\n",
        "ANVIL-PREFERENCES-V1\nmissing-tab",
        "ANVIL-PREFERENCES-V1\nversion\t2\ntheme\tdark\n",
        "ANVIL-PREFERENCES-V1\nversion\t1\ntheme\tdark\nkey\tbad\\",
    ] {
        let load = decode_preferences(corrupt);
        assert_eq!(load.preferences, Preferences::default(), "{corrupt:?}");
        assert!(load.warning.is_some(), "{corrupt:?} must warn safely");
    }

    let invalid_fields = concat!(
        "ANVIL-PREFERENCES-V1\n",
        "version\t1\n",
        "theme\tneon\n",
        "text_scale\t999\n",
        "server_url\thttp://user:secret@127.0.0.1:3001\n",
    );
    let load = decode_preferences(invalid_fields);
    assert_eq!(load.preferences, Preferences::default());
    let warning = load.warning.expect("invalid fields warning");
    assert!(warning.contains("Saved"), "{warning}");
    assert!(!warning.contains("secret"), "{warning}");
    assert!(!warning.contains("127.0.0.1"), "{warning}");

    let path = temp.prefs_path();
    save_preferences_file(&path, &preferences).expect("save preferences file");
    assert_eq!(
        load_preferences_file(&path),
        PreferencesLoad {
            preferences: preferences.clone(),
            warning: None,
        }
    );
    assert!(
        !path
            .with_file_name(format!("{PREFERENCES_FILE_NAME}.tmp"))
            .exists(),
        "atomic save must remove its temp sibling"
    );

    std::fs::write(&path, "garbage").expect("write corrupt");
    let load = load_preferences_file(&path);
    assert_eq!(load.preferences, Preferences::default());
    assert!(load.warning.is_some());

    std::fs::write(
        &path,
        format!(
            "ANVIL-PREFERENCES-V1\n{}",
            "x".repeat(MAX_PREFERENCES_FILE_BYTES as usize + 8)
        ),
    )
    .expect("write oversized");
    let load = load_preferences_file(&path);
    assert_eq!(load.preferences, Preferences::default());
    assert!(
        load.warning
            .as_deref()
            .is_some_and(|warning| warning.contains("too large")),
        "{:?}",
        load.warning
    );

    std::fs::write(&path, [0xff, 0xfe, 0xfd]).expect("write non-utf8");
    let load = load_preferences_file(&path);
    assert_eq!(load.preferences, Preferences::default());
    assert!(load.warning.is_some());

    assert_eq!(TEXT_SCALE_PRESETS, [80, 100, 120]);
    assert_eq!(MIN_TEXT_SCALE_PERCENT, 80);
    assert_eq!(DEFAULT_TEXT_SCALE_PERCENT, 100);
    assert_eq!(MAX_TEXT_SCALE_PERCENT, 120);
}

#[test]
fn restart_persistence_restores_theme_scale_and_saved_server() {
    let temp = TempDir::new("restart");
    let path = temp.prefs_path();
    let repo = Arc::new(FilePreferencesRepository::new(path.clone()));
    let transport = MockTransport::new("restart-server");
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    state.attach_preferences_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    focus_key(&mut rt, "theme-toggle");
    press_key(&mut rt, Key::Enter);
    assert!(rt.state.dark);
    assert_eq!(rt.state.preferences.theme, ThemePreference::Dark);

    rt.update(|state, _tx| {
        assert!(state.set_text_scale_percent(120));
    });
    settle_frames(&mut rt, 2);
    assert!((rt.zoom() - 1.2).abs() < 0.001);

    rt.update(|state, _tx| {
        assert!(state.switch_server(SERVER_B));
    });
    wait_server_idle(&mut rt, "restart switch server");
    wait_prefs_ok(&mut rt, "restart preferences save");

    let expected = Preferences {
        theme: ThemePreference::Dark,
        text_scale_percent: 120,
        server_url: Some(SERVER_B.to_owned()),
    };
    assert_eq!(
        load_preferences_file(&path),
        PreferencesLoad {
            preferences: expected.clone(),
            warning: None,
        }
    );
    let raw = std::fs::read_to_string(&path).expect("saved preferences");
    assert!(raw.contains("ANVIL-PREFERENCES-V1\n"));
    assert!(raw.contains("version\t1\n"));
    assert!(raw.contains("theme\tdark\n"));
    assert!(raw.contains("text_scale\t120\n"));
    assert!(raw.contains(&format!("server_url\t{SERVER_B}\n")));
    drop(rt);

    let transport2 = MockTransport::new("restart-server-2");
    let loaded = load_preferences_file(&path);
    assert_eq!(loaded.warning, None);
    let mut relaunched = base_state(&transport2, DEFAULT_SERVER_URL);
    relaunched
        .runtime
        .connect(
            loaded
                .preferences
                .server_url
                .as_deref()
                .expect("saved server"),
        )
        .expect("connect restored origin");
    relaunched.attach_preferences_loaded(repo, loaded.preferences, loaded.warning);
    open_settings_ready(&mut relaunched, SERVER_B);
    let rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    assert!(rt2.state.dark);
    assert_eq!(rt2.state.preferences, expected);
    assert!((rt2.zoom() - 1.2).abs() < 0.001);
    assert_eq!(rt2.state.runtime.server_url(), Some(SERVER_B));
    assert_eq!(
        find_by_key(&rt2, "theme-toggle").label.as_deref(),
        Some("Toggle dark theme (Theme: Dark)")
    );
    assert_eq!(
        find_by_key(&rt2, SETTINGS_SCALE_CURRENT_KEY)
            .text
            .as_deref(),
        Some("Text scale: 120%")
    );
    assert_eq!(
        find_by_key(&rt2, SETTINGS_SERVER_CURRENT_KEY)
            .text
            .as_deref(),
        Some("Current server: http://127.0.0.1:4020")
    );
}

#[test]
fn startup_precedence_cli_env_saved_default_and_overrides_preserve_saved_preference() {
    let cli = resolve_startup(
        vec!["--server".to_owned(), SERVER_CLI.to_owned()],
        Some(SERVER_ENV),
        Some(SERVER_A),
    )
    .expect("CLI override resolves");
    assert_eq!(cli.server_url, SERVER_CLI);

    let env = resolve_startup(Vec::new(), Some(SERVER_ENV), Some(SERVER_A))
        .expect("environment override resolves");
    assert_eq!(env.server_url, SERVER_ENV);

    let saved =
        resolve_startup(Vec::new(), None, Some(SERVER_A)).expect("saved preference resolves");
    assert_eq!(saved.server_url, SERVER_A);

    let default = resolve_startup(Vec::new(), None, None).expect("default resolves");
    assert_eq!(default.server_url, DEFAULT_SERVER_URL);

    let invalid_saved = decode_preferences(concat!(
        "ANVIL-PREFERENCES-V1\n",
        "version\t1\n",
        "theme\tdark\n",
        "text_scale\t100\n",
        "server_url\thttp://user:secret@127.0.0.1:3001\n",
    ));
    assert_eq!(invalid_saved.preferences.server_url, None);
    assert!(invalid_saved.warning.is_some());
    let fallback = resolve_startup(
        Vec::new(),
        None,
        invalid_saved.preferences.server_url.as_deref(),
    )
    .expect("invalid saved preference was dropped before startup");
    assert_eq!(fallback.server_url, DEFAULT_SERVER_URL);

    let temp = TempDir::new("precedence");
    let path = temp.prefs_path();
    let saved_preferences = Preferences {
        theme: ThemePreference::Light,
        text_scale_percent: 100,
        server_url: Some(SERVER_A.to_owned()),
    };
    save_preferences_file(&path, &saved_preferences).expect("save saved preference");
    let loaded = load_preferences_file(&path);
    let cli_config = resolve_startup(
        vec!["--server".to_owned(), SERVER_CLI.to_owned()],
        Some(SERVER_ENV),
        loaded.preferences.server_url.as_deref(),
    )
    .expect("CLI override with saved preference resolves");
    assert_eq!(cli_config.server_url, SERVER_CLI);

    let transport = MockTransport::new("precedence-server");
    let mut state = base_state(&transport, &cli_config.server_url);
    let repo = Arc::new(FilePreferencesRepository::new(path.clone()));
    state.attach_preferences_loaded(repo.clone(), loaded.preferences, loaded.warning);
    assert_eq!(state.runtime.server_url(), Some(SERVER_CLI));
    assert_eq!(state.preferences.server_url.as_deref(), Some(SERVER_A));
    assert_eq!(state.preferences_store.next_revision(), 0);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_key(&mut rt, "theme-toggle");
    press_key(&mut rt, Key::Text(" ".into()));
    wait_prefs_ok(&mut rt, "theme preference under CLI override");
    let persisted = load_preferences_file(&path);
    assert_eq!(persisted.warning, None);
    assert_eq!(persisted.preferences.theme, ThemePreference::Dark);
    assert_eq!(persisted.preferences.server_url.as_deref(), Some(SERVER_A));
    drop(rt);

    let env_config = resolve_startup(Vec::new(), Some(SERVER_ENV), Some(SERVER_A))
        .expect("env override resolves");
    assert_eq!(env_config.server_url, SERVER_ENV);
    let loaded = load_preferences_file(&path);
    let transport2 = MockTransport::new("precedence-env");
    let mut env_state = base_state(&transport2, &env_config.server_url);
    env_state.attach_preferences_loaded(repo, loaded.preferences, loaded.warning);
    assert_eq!(env_state.runtime.server_url(), Some(SERVER_ENV));
    assert_eq!(env_state.preferences.server_url.as_deref(), Some(SERVER_A));
    assert_eq!(env_state.preferences_store.next_revision(), 0);
    let mut env_rt = render(env_state, DEFAULT_WINDOW_SIZE, false);
    env_rt.update(|state, _tx| {
        assert!(state.set_theme_preference(ThemePreference::Light));
    });
    wait_prefs_ok(&mut env_rt, "theme preference under env override");
    let persisted = load_preferences_file(&path);
    assert_eq!(persisted.warning, None);
    assert_eq!(persisted.preferences.theme, ThemePreference::Light);
    assert_eq!(persisted.preferences.server_url.as_deref(), Some(SERVER_A));
}

#[test]
fn invalid_server_targets_are_rejected_without_echoing_secrets_or_mutating_state() {
    let transport = MockTransport::new("invalid-active");
    let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
    let mut state = base_state(&transport, SERVER_A);
    state.attach_preferences_repository(repo.clone());
    state.preferences.server_url = Some(SERVER_A.to_owned());
    state.selected_thread_id = Some("thread-keep".to_owned());
    state.selected_snapshot = Some(snapshot_for("thread-keep", "Keep this snapshot"));
    state.snapshot_status = LoadState::Ready;
    state.catalog = Some(ModelCatalog {
        default_model_id: "keep-model".to_owned(),
        ..empty_catalog()
    });
    state.catalog_status = LoadState::Ready;
    state.projects = Some(vec![project("project-keep", "Keep")]);
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread("thread-keep", "Keep this snapshot")]);
    state.threads_status = LoadState::Ready;

    let generation = state.runtime.generation();
    let preferences = state.preferences.clone();
    let calls = transport.total_calls();
    let rejected = [
        "",
        "   ",
        "https://127.0.0.1:3001",
        "http://example.test:3001",
        "http://10.0.0.5:3001",
        "http://user:secret@127.0.0.1:3001",
        "http://127.0.0.1:3001/api",
        "http://127.0.0.1:3001/?token=secret",
        "http://127.0.0.1:3001/#frag",
        "ftp://127.0.0.1:3001",
        "not a url",
    ];
    for url in rejected {
        assert!(!state.switch_server(url), "must reject {url:?}");
        let error = state
            .server_switch_error
            .as_deref()
            .expect("rejected target error");
        assert!(
            error.contains("Invalid server URL") || error.contains("Enter a server URL"),
            "unexpected error for {url:?}: {error}"
        );
        for forbidden in ["secret", "example.test", "10.0.0.5", "token"] {
            assert!(
                !error.contains(forbidden),
                "diagnostic leaked {forbidden} for {url:?}: {error}"
            );
        }
        assert_eq!(state.runtime.generation(), generation);
        assert_eq!(state.runtime.server_url(), Some(SERVER_A));
        assert_eq!(state.preferences, preferences);
        assert_eq!(state.selected_thread_id.as_deref(), Some("thread-keep"));
        assert!(state.selected_snapshot.is_some());
        assert!(state.projects.is_some());
        assert!(state.threads.is_some());
        assert_eq!(repo.attempt_count(), 0);
        assert_eq!(state.preferences_store.next_revision(), 0);
        assert_eq!(transport.total_calls(), calls);
    }

    // The settings UI preserves typed input and shows a safe alert for a credential URL.
    open_settings_ready(&mut state, SERVER_A);
    state
        .server_url_input
        .replace_text("http://user:secret@127.0.0.1:3001");
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_key(&mut rt, SETTINGS_SERVER_SWITCH_KEY);
    press_key(&mut rt, Key::Enter);
    let alert = find_by_key(&rt, SETTINGS_SERVER_ERROR_KEY);
    assert_eq!(alert.role, "alert");
    let alert_text = subtree_text(&rt, SETTINGS_SERVER_ERROR_KEY);
    assert!(alert_text.contains("credentials"), "{alert_text}");
    assert!(!alert_text.contains("secret"), "{alert_text}");
    assert!(!alert_text.contains("127.0.0.1"), "{alert_text}");
    assert_eq!(
        rt.state.server_url_input.text,
        "http://user:secret@127.0.0.1:3001"
    );
    let rendered_alert = format!(
        "{}\n{}",
        subtree_text(&rt, SETTINGS_SERVER_ERROR_KEY),
        alert.label.as_deref().unwrap_or_default()
    );
    assert!(!rendered_alert.contains("secret"), "{rendered_alert}");
    assert_eq!(rt.state.runtime.server_url(), Some(SERVER_A));
    assert_eq!(rt.state.runtime.generation(), generation);
}

#[test]
fn live_work_blocks_server_switch_with_disabled_control_and_no_reconnect_or_persist() {
    type BlockCase = (&'static str, Box<dyn FnOnce(&mut AppState)>);
    let cases: Vec<BlockCase> = vec![
        (
            "pending live turn",
            Box::new(|state: &mut AppState| {
                state.turn_state.accept_turn(
                    "thread-live",
                    "Stream an answer",
                    "opencode-go/deepseek-v4.1-flash",
                );
            }),
        ),
        (
            "running live turn",
            Box::new(|state: &mut AppState| {
                state.turn_state.accept_turn(
                    "thread-running",
                    "Stream an answer",
                    "opencode-go/deepseek-v4.1-flash",
                );
                let events = br#"data: {"type":"turn/started","threadId":"thread-running","turnId":"turn-running-live","clientMessageId":"msg-running-live","route":{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}}

data: {"type":"turn/completed","threadId":"thread-running","turnId":"turn-running-live","status":"completed"}

"#;
                let mut decoded = Vec::new();
                anvil_client::read_events(&events[..], |event| decoded.push(event))
                    .expect("turn started fixture parses");
                state
                    .turn_state
                    .apply_event("thread-running", 1, &decoded[0]);
            }),
        ),
        (
            "active turn stream",
            Box::new(|state: &mut AppState| {
                state.active_streams.insert(
                    55,
                    StreamBinding {
                        client_message_id: "desktop-running".to_owned(),
                        thread_id: "thread-stream".to_owned(),
                        draft_key: format!("{SERVER_A}|thread:thread-stream"),
                        submit_id: 1,
                        prompt: "Stream".to_owned(),
                        model_id: "auto".to_owned(),
                        attachment_records: Vec::new(),
                        turn_id: Some("turn-stream-live".to_owned()),
                        comparison: false,
                    },
                );
            }),
        ),
        (
            "pending server request",
            Box::new(|state: &mut AppState| {
                state.pending_requests.insert(
                    99,
                    PendingRequest {
                        kind: ResourceKind::Health,
                        selection_seq: 0,
                        thread_id: None,
                        snapshot_token: 0,
                        dispatch_order: 1,
                    },
                );
            }),
        ),
        (
            "running comparison",
            Box::new(|state: &mut AppState| {
                state.comparison = ComparisonUi {
                    open: true,
                    phase: ComparisonPhase::Streaming,
                    ..ComparisonUi::default()
                };
            }),
        ),
        (
            "pending server write",
            Box::new(|state: &mut AppState| {
                state.pending_renames.insert(
                    7,
                    RenameTarget {
                        thread_id: "thread-rename".to_owned(),
                    },
                );
            }),
        ),
        (
            "pending interrupt",
            Box::new(|state: &mut AppState| {
                state
                    .requested_interrupts
                    .insert("thread-stop".to_owned(), "turn-stop".to_owned());
            }),
        ),
        (
            "uploading attachment",
            Box::new(|state: &mut AppState| {
                let key = state.draft_key();
                state
                    .staged_attachments
                    .entry(key.clone())
                    .or_default()
                    .push(StagedAttachment {
                        local_id: "local-upload".to_owned(),
                        draft_key: key,
                        thread_id: None,
                        path: PathBuf::from("C:\\temp\\upload.txt"),
                        filename: "upload.txt".to_owned(),
                        mime_type: "text/plain".to_owned(),
                        size_bytes: 12,
                        status: AttachmentStageStatus::Uploading,
                        record: None,
                        error: None,
                        removing: false,
                        delete_error: None,
                    });
            }),
        ),
    ];

    for (label, mutate) in cases {
        let transport = MockTransport::new("blocked-active");
        let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
        let mut state = base_state(&transport, SERVER_A);
        state.attach_preferences_repository(repo.clone());
        open_settings_ready(&mut state, SERVER_A);
        mutate(&mut state);
        let generation = state.runtime.generation();
        let preferences = state.preferences.clone();
        let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

        let blocked = find_by_key(&rt, SETTINGS_SERVER_BLOCKED_KEY);
        assert_eq!(blocked.role, "status", "{label}");
        assert!(
            blocked
                .text
                .as_deref()
                .unwrap_or_default()
                .contains("Server switching is unavailable"),
            "{label}: {blocked:?}"
        );
        let switch = find_by_key(&rt, SETTINGS_SERVER_SWITCH_KEY);
        assert!(switch.disabled && !switch.focusable, "{label}: {switch:?}");
        assert!(
            switch
                .description
                .as_deref()
                .unwrap_or_default()
                .contains("Wait"),
            "{label}: {switch:?}"
        );
        let reset = find_by_key(&rt, SETTINGS_SERVER_RESET_KEY);
        assert!(reset.disabled && !reset.focusable, "{label}: {reset:?}");

        rt.update(|state, _tx| {
            assert!(!state.switch_server(SERVER_B), "{label} switch must fail");
            assert!(!state.reset_server_preference(), "{label} reset must fail");
        });
        settle_frames(&mut rt, 2);
        assert_eq!(rt.state.runtime.generation(), generation, "{label}");
        assert_eq!(rt.state.runtime.server_url(), Some(SERVER_A), "{label}");
        assert_eq!(rt.state.preferences, preferences, "{label}");
        assert_eq!(repo.attempt_count(), 0, "{label}");
        assert_eq!(rt.state.preferences_store.next_revision(), 0, "{label}");
        assert_eq!(transport.total_calls(), 0, "{label}");
        assert!(has_key(&rt, SETTINGS_SERVER_ERROR_KEY), "{label}");
    }
}

#[test]
fn valid_server_switch_persists_reconnects_clears_caches_and_isolates_drafts_and_snapshots() {
    let temp = TempDir::new("switch");
    let transport = MockTransport::new("server-a-reply");
    let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
    let mut state = base_state(&transport, SERVER_A);
    state.attach_preferences_repository(repo.clone());
    state.attach_draft_repository(Arc::new(FileDraftRepository::new(temp.drafts_path())));
    state.selected_thread_id = Some("shared".to_owned());
    state.thread_selection_seq = 1;
    state.selected_snapshot = Some(snapshot_for("shared", "Server A snapshot"));
    state.snapshot_status = LoadState::Ready;
    state.health = Some(Health {
        ok: true,
        version: "cached-a".to_owned(),
    });
    state.health_status = LoadState::Ready;
    state.catalog = Some(ModelCatalog {
        default_model_id: "server-a-model".to_owned(),
        ..empty_catalog()
    });
    state.catalog_status = LoadState::Ready;
    state.projects = Some(vec![project("project-a", "Server A project")]);
    state.projects_status = LoadState::Ready;
    state.threads = Some(vec![thread("shared", "Server A snapshot")]);
    state.threads_status = LoadState::Ready;
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    rt.update(|state, _tx| {
        state.set_draft_text("Draft on A");
    });
    wait_drafts_ok(&mut rt, "draft on A");

    let generation_a = rt.state.runtime.generation();
    transport.set_health_version("server-b-reply");
    rt.update(|state, _tx| {
        assert!(state.switch_server(SERVER_B));
    });
    wait_server_idle(&mut rt, "server B startup replies");
    wait_prefs_ok(&mut rt, "server B preference save");
    assert_eq!(rt.state.runtime.generation(), generation_a + 1);
    assert_eq!(rt.state.runtime.server_url(), Some(SERVER_B));
    assert_eq!(rt.state.preferences.server_url.as_deref(), Some(SERVER_B));
    assert_eq!(
        repo.current().server_url.as_deref(),
        Some(SERVER_B),
        "switch must persist saved server off-thread"
    );
    assert_eq!(rt.state.selected_thread_id, None);
    assert!(rt.state.selected_snapshot.is_none());
    assert_eq!(
        rt.state
            .health
            .as_ref()
            .map(|health| health.version.as_str()),
        Some("server-b-reply"),
        "new generation replies must apply"
    );
    assert_eq!(
        rt.state
            .catalog
            .as_ref()
            .map(|catalog| catalog.default_model_id.as_str()),
        Some("auto"),
        "old server catalog cache must be cleared"
    );
    assert_eq!(rt.state.projects, Some(Vec::new()));
    assert_eq!(rt.state.threads, Some(Vec::new()));
    assert_eq!(rt.state.selected_model_request_id(), "auto");

    // A delayed reply from the retired generation is rejected before any mutation.
    let stale = BackendMsg {
        generation: generation_a,
        request_id: 1,
        payload: BackendPayload::Reply(Ok(BackendReply::Health(Health {
            ok: false,
            version: "stale-a-reply".to_owned(),
        }))),
    };
    assert!(!rt.state.apply(stale.clone()));
    let _ = rt.state.runtime.inject_backend(stale);
    settle_frames(&mut rt, 2);
    assert_eq!(
        rt.state
            .health
            .as_ref()
            .map(|health| health.version.as_str()),
        Some("server-b-reply")
    );

    // Server B has its own draft for the same thread ID.
    transport.set_snapshot_title("Shared on B");
    rt.update(|state, _tx| {
        assert!(state.select_thread("shared"));
    });
    wait_until(&mut rt, "server B snapshot", |rt| {
        rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.thread.id == "shared" && snapshot.thread.title == "Shared on B"
        }) && rt.state.snapshot_status == LoadState::Ready
            && rt.state.pending_requests.is_empty()
    });
    assert_eq!(rt.state.draft.text, "");
    rt.update(|state, _tx| {
        state.set_draft_text("Draft on B");
    });
    wait_drafts_ok(&mut rt, "draft on B");

    // Switching back clears B's cache/snapshot and restores A's draft for the same thread.
    transport.set_snapshot_title("Shared on A second");
    let generation_b = rt.state.runtime.generation();
    rt.update(|state, _tx| {
        assert!(state.switch_server(SERVER_A));
    });
    wait_server_idle(&mut rt, "server A return startup replies");
    wait_prefs_ok(&mut rt, "server A return preference save");
    assert_eq!(rt.state.runtime.generation(), generation_b + 1);
    assert_eq!(rt.state.runtime.server_url(), Some(SERVER_A));
    assert!(rt.state.selected_snapshot.is_none());
    assert_eq!(rt.state.selected_thread_id, None);
    assert_eq!(rt.state.selected_model_request_id(), "auto");
    rt.update(|state, _tx| {
        assert!(state.select_thread("shared"));
    });
    wait_until(&mut rt, "server A second snapshot", |rt| {
        rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.thread.id == "shared" && snapshot.thread.title == "Shared on A second"
        }) && rt.state.snapshot_status == LoadState::Ready
            && rt.state.pending_requests.is_empty()
    });
    assert_eq!(rt.state.draft.text, "Draft on A");
    assert_eq!(
        rt.state
            .scoped_drafts
            .get(&format!("{SERVER_B}|thread:shared"))
            .map(String::as_str),
        Some("Draft on B")
    );
    let saved = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        saved
            .get(&format!("{SERVER_A}|thread:shared"))
            .map(String::as_str),
        Some("Draft on A")
    );
    assert_eq!(
        saved
            .get(&format!("{SERVER_B}|thread:shared"))
            .map(String::as_str),
        Some("Draft on B")
    );
    assert!(!saved.contains_key("shared"));

    // Switching to B again restores B's own draft and clears A's snapshot.
    transport.set_snapshot_title("Shared on B second");
    rt.update(|state, _tx| {
        assert!(state.switch_server(SERVER_B));
    });
    wait_server_idle(&mut rt, "server B second startup replies");
    wait_prefs_ok(&mut rt, "server B second preference save");
    assert!(rt.state.selected_snapshot.is_none());
    rt.update(|state, _tx| {
        assert!(state.select_thread("shared"));
    });
    wait_until(&mut rt, "server B second snapshot", |rt| {
        rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
            snapshot.thread.id == "shared" && snapshot.thread.title == "Shared on B second"
        }) && rt.state.snapshot_status == LoadState::Ready
            && rt.state.pending_requests.is_empty()
    });
    assert_eq!(rt.state.draft.text, "Draft on B");
    assert_eq!(repo.current().server_url.as_deref(), Some(SERVER_B));
}

#[test]
fn server_url_input_accepts_keyboard_editing_and_switch_control_validates() {
    let transport = MockTransport::new("editable-input");
    let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    state.attach_preferences_repository(repo.clone());
    open_settings_ready(&mut state, DEFAULT_SERVER_URL);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    focus_key(&mut rt, SETTINGS_SERVER_INPUT_KEY);
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    press_key(&mut rt, Key::Backspace);
    assert_eq!(rt.state.server_url_input.text, "");
    for ch in SERVER_B.chars() {
        press_key(&mut rt, Key::Text(ch.to_string()));
    }
    assert_eq!(rt.state.server_url_input.text, SERVER_B);
    focus_key(&mut rt, SETTINGS_SERVER_SWITCH_KEY);
    press_key(&mut rt, Key::Enter);
    wait_server_idle(&mut rt, "keyboard server switch");
    wait_prefs_ok(&mut rt, "keyboard server switch save");
    assert_eq!(rt.state.runtime.server_url(), Some(SERVER_B));
    assert_eq!(rt.state.server_url_input.text, SERVER_B);
    assert_eq!(rt.state.preferences.server_url.as_deref(), Some(SERVER_B));
    assert_eq!(repo.current().server_url.as_deref(), Some(SERVER_B));
    assert!(!has_key(&rt, SETTINGS_SERVER_ERROR_KEY));

    // Invalid typed URL is rejected and shown without echoing the credential.
    focus_key(&mut rt, SETTINGS_SERVER_INPUT_KEY);
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    press_key(&mut rt, Key::Backspace);
    let secret_url = "http://user:secret@127.0.0.1:4010";
    for ch in secret_url.chars() {
        press_key(&mut rt, Key::Text(ch.to_string()));
    }
    focus_key(&mut rt, SETTINGS_SERVER_SWITCH_KEY);
    press_key(&mut rt, Key::Enter);
    assert_eq!(rt.state.server_url_input.text, secret_url);
    assert_eq!(rt.state.runtime.server_url(), Some(SERVER_B));
    let alert = subtree_text(&rt, SETTINGS_SERVER_ERROR_KEY);
    assert!(alert.contains("credentials"), "{alert}");
    assert!(!alert.contains("secret"), "{alert}");
    assert_eq!(repo.current().server_url.as_deref(), Some(SERVER_B));
}

#[test]
fn reset_appearance_and_server_restore_defaults_and_persist() {
    let transport = MockTransport::new("reset-server");
    let initial = Preferences {
        theme: ThemePreference::Dark,
        text_scale_percent: 120,
        server_url: Some(SERVER_B.to_owned()),
    };
    let repo = Arc::new(FakePrefsRepository::new(initial));
    let mut state = base_state(&transport, SERVER_B);
    state.attach_preferences_repository(repo.clone());
    open_settings_ready(&mut state, SERVER_B);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    assert!(rt.state.dark);
    assert_eq!(rt.state.preferences.text_scale_percent, 120);
    assert!((rt.zoom() - 1.2).abs() < 0.001);

    focus_key(&mut rt, SETTINGS_APPEARANCE_RESET_KEY);
    press_key(&mut rt, Key::Enter);
    wait_prefs_ok(&mut rt, "reset appearance");
    assert!(!rt.state.dark);
    assert_eq!(rt.state.preferences.theme, ThemePreference::Light);
    assert_eq!(rt.state.preferences.text_scale_percent, 100);
    assert_eq!(rt.state.preferences.server_url.as_deref(), Some(SERVER_B));
    assert!((rt.zoom() - 1.0).abs() < 0.001);
    assert_eq!(
        repo.current(),
        Preferences {
            theme: ThemePreference::Light,
            text_scale_percent: 100,
            server_url: Some(SERVER_B.to_owned()),
        }
    );
    assert_eq!(
        find_by_key(&rt, SETTINGS_THEME_CURRENT_KEY).text.as_deref(),
        Some("Theme: Light")
    );
    assert_eq!(
        find_by_key(&rt, SETTINGS_SCALE_CURRENT_KEY).text.as_deref(),
        Some("Text scale: 100%")
    );

    focus_key(&mut rt, SETTINGS_SERVER_RESET_KEY);
    press_key(&mut rt, Key::Enter);
    wait_server_idle(&mut rt, "reset server startup replies");
    wait_prefs_ok(&mut rt, "reset server preference save");
    assert_eq!(rt.state.runtime.server_url(), Some(DEFAULT_SERVER_URL));
    assert_eq!(rt.state.preferences.server_url, None);
    assert_eq!(repo.current().server_url, None);
    assert_eq!(rt.state.server_url_input.text, DEFAULT_SERVER_URL);
    assert_eq!(
        find_by_key(&rt, SETTINGS_SERVER_CURRENT_KEY)
            .text
            .as_deref(),
        Some("Current server: http://127.0.0.1:3001")
    );

    // Resetting the server is also blocked during live work without mutating state.
    let transport2 = MockTransport::new("reset-blocked");
    let repo2 = Arc::new(FakePrefsRepository::new(Preferences::default()));
    let mut blocked = base_state(&transport2, SERVER_B);
    blocked.attach_preferences_repository(repo2.clone());
    open_settings_ready(&mut blocked, SERVER_B);
    blocked
        .turn_state
        .accept_turn("thread-live", "Running", "model");
    let generation = blocked.runtime.generation();
    assert!(!blocked.reset_server_preference());
    assert_eq!(blocked.runtime.generation(), generation);
    assert_eq!(blocked.runtime.server_url(), Some(SERVER_B));
    assert_eq!(repo2.attempt_count(), 0);
}

#[test]
fn extreme_text_scale_bounds_are_applied_rejected_safely_and_layout_is_safe() {
    let transport = MockTransport::new("scale");
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    assert!(state.set_text_scale_percent(MAX_TEXT_SCALE_PERCENT));
    assert_eq!(state.preferences.text_scale_percent, 120);
    assert!(state.set_text_scale_percent(MIN_TEXT_SCALE_PERCENT));
    assert_eq!(state.preferences.text_scale_percent, 80);
    for rejected in [0, 1, 79, 121, 999, u16::MAX] {
        assert!(
            !state.set_text_scale_percent(rejected),
            "scale {rejected} must be rejected"
        );
        assert_eq!(state.preferences.text_scale_percent, 80);
    }
    assert!((state.text_scale() - 0.8).abs() < 0.001);

    for (scale, dark) in [
        (DEFAULT_TEXT_SCALE_PERCENT, false),
        (DEFAULT_TEXT_SCALE_PERCENT, true),
        (MIN_TEXT_SCALE_PERCENT, false),
        (MIN_TEXT_SCALE_PERCENT, true),
        (MAX_TEXT_SCALE_PERCENT, false),
        (MAX_TEXT_SCALE_PERCENT, true),
    ] {
        for (size, size_label) in [
            (DEFAULT_WINDOW_SIZE, "wide 1024x720"),
            ((720.0, 640.0), "compact 720x640"),
            ((480.0, 720.0), "compact 480x720"),
        ] {
            let transport = MockTransport::new("layout");
            let mut layout_state = base_state(&transport, DEFAULT_SERVER_URL);
            layout_state.preferences = Preferences {
                theme: if dark {
                    ThemePreference::Dark
                } else {
                    ThemePreference::Light
                },
                text_scale_percent: scale,
                server_url: Some(DEFAULT_SERVER_URL.to_owned()),
            };
            layout_state.dark = dark;
            open_settings_ready(&mut layout_state, DEFAULT_SERVER_URL);
            let rt = render(layout_state, size, false);
            let label = format!("scale={scale}% dark={dark} {size_label}");
            let zoom = f32::from(scale) / 100.0;
            assert!(
                (rt.zoom() - zoom).abs() < 0.001,
                "{label}: zoom={}",
                rt.zoom()
            );
            let logical_width = size.0 / zoom;
            assert_no_overflow(&rt, &label);
            for key in [
                SETTINGS_DIALOG_KEY,
                SETTINGS_PREFERENCES_SECTION_KEY,
                SETTINGS_PREFERENCES_TITLE_KEY,
                SETTINGS_THEME_CURRENT_KEY,
                SETTINGS_THEME_GROUP_KEY,
                SETTINGS_THEME_LIGHT_KEY,
                SETTINGS_THEME_DARK_KEY,
                SETTINGS_SCALE_CURRENT_KEY,
                SETTINGS_SCALE_GROUP_KEY,
                &text_scale_option_key(MIN_TEXT_SCALE_PERCENT),
                &text_scale_option_key(DEFAULT_TEXT_SCALE_PERCENT),
                &text_scale_option_key(MAX_TEXT_SCALE_PERCENT),
                SETTINGS_APPEARANCE_RESET_KEY,
                SETTINGS_SERVER_SECTION_KEY,
                SETTINGS_SERVER_CURRENT_KEY,
                SETTINGS_SERVER_INPUT_KEY,
                SETTINGS_SERVER_SWITCH_KEY,
                SETTINGS_SERVER_RESET_KEY,
                SETTINGS_SERVER_PRECEDENCE_KEY,
            ] {
                let element = find_by_key(&rt, key);
                assert!(
                    element.rect[2] > 0.0 && element.rect[3] > 0.0,
                    "{label}: key {key} must have usable bounds: {:?}",
                    element.rect
                );
                assert!(
                    element.rect[0] >= -0.5
                        && element.rect[0] + element.rect[2] <= logical_width + 0.5,
                    "{label}: key {key} escaped viewport width {logical_width}: {:?}",
                    element.rect
                );
            }
            let dialog = find_by_key(&rt, SETTINGS_DIALOG_KEY).rect;
            assert!(
                dialog[0] >= -0.5 && dialog[0] + dialog[2] <= logical_width + 0.5,
                "{label}: dialog escaped horizontally: {dialog:?}"
            );
            if dark {
                let shell = find_by_key(&rt, "workspace-root");
                assert!(
                    has_key(&rt, SETTINGS_THEME_DARK_KEY),
                    "{label}: dark theme must render"
                );
                assert!(shell.rect[2] > 0.0);
            }
        }
    }
}

#[test]
fn corrupt_settings_load_defaults_surface_warning_and_reset_rewrites_valid_file() {
    let temp = TempDir::new("corrupt");
    let path = temp.prefs_path();
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    std::fs::write(
        &path,
        concat!(
            "ANVIL-PREFERENCES-V1\n",
            "version\t1\n",
            "theme\tneon\n",
            "text_scale\t999\n",
            "server_url\thttp://user:secret@127.0.0.1:3001\n",
        ),
    )
    .expect("write invalid settings");

    let transport = MockTransport::new("corrupt-load");
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    state.attach_preferences_repository(Arc::new(FilePreferencesRepository::new(path.clone())));
    assert_eq!(state.preferences, Preferences::default());
    assert!(!state.dark);
    open_settings_ready(&mut state, DEFAULT_SERVER_URL);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    let warning = find_by_key(&rt, SETTINGS_PREFERENCES_WARNING_KEY);
    assert_eq!(warning.role, "status");
    let warning_text = subtree_text(&rt, SETTINGS_PREFERENCES_WARNING_KEY);
    assert!(warning_text.contains("Saved"), "{warning_text}");
    let rendered = format!("{}\n{}", all_text(&rt), rt.accessibility_json());
    assert!(!rendered.contains("secret"), "{rendered}");
    assert!(!rendered.contains("127.0.0.1:3001\\n"), "{rendered}");

    // Explicit reset persists valid defaults even when the baseline is already default.
    focus_key(&mut rt, SETTINGS_APPEARANCE_RESET_KEY);
    press_key(&mut rt, Key::Enter);
    wait_prefs_ok(&mut rt, "reset after corrupt load");
    assert!(!has_key(&rt, SETTINGS_PREFERENCES_WARNING_KEY));
    let reloaded = load_preferences_file(&path);
    assert_eq!(reloaded.preferences, Preferences::default());
    assert_eq!(reloaded.warning, None);
    let raw = std::fs::read_to_string(&path).expect("rewritten preferences");
    assert!(raw.starts_with("ANVIL-PREFERENCES-V1\n"));
    assert!(raw.contains("theme\tlight\n"));
    assert!(raw.contains("text_scale\t100\n"));
    assert!(!raw.contains("secret"));
}

#[test]
fn failed_preferences_write_keeps_active_settings_surfaces_error_and_retry_saves_off_thread() {
    let transport = MockTransport::new("failed-write");
    let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
    repo.failures_remaining.store(1, Ordering::SeqCst);
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    state.attach_preferences_repository(repo.clone());
    open_settings_ready(&mut state, DEFAULT_SERVER_URL);
    let main_thread = std::thread::current().id();
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    rt.update(|state, _tx| {
        assert!(state.set_theme_preference(ThemePreference::Dark));
        assert!(state.set_text_scale_percent(120));
    });
    settle_frames(&mut rt, 2);
    assert!(rt.state.dark);
    assert_eq!(rt.state.preferences.text_scale_percent, 120);
    assert!((rt.zoom() - 1.2).abs() < 0.001);

    wait_prefs_error(&mut rt, "first save failure");
    assert!(rt.state.dark, "failed save must not revert active theme");
    assert_eq!(
        rt.state.preferences.text_scale_percent, 120,
        "failed save must not revert active scale"
    );
    assert_eq!(
        find_by_key(&rt, SETTINGS_THEME_CURRENT_KEY).text.as_deref(),
        Some("Theme: Dark")
    );
    assert_eq!(
        find_by_key(&rt, SETTINGS_SCALE_CURRENT_KEY).text.as_deref(),
        Some("Text scale: 120%")
    );
    let alert = find_by_key(&rt, SETTINGS_PREFERENCES_ERROR_KEY);
    assert_eq!(alert.role, "alert");
    let alert_text = subtree_text(&rt, SETTINGS_PREFERENCES_ERROR_KEY);
    assert!(
        alert_text.contains("Could not save settings"),
        "{alert_text}"
    );
    assert!(
        alert_text.contains("simulated disk failure"),
        "{alert_text}"
    );
    assert!(
        alert_text.contains("remain applied in memory"),
        "{alert_text}"
    );
    assert!(has_key(&rt, SETTINGS_PREFERENCES_RETRY_KEY));
    assert_eq!(repo.current(), Preferences::default());

    // Stale, duplicate and out-of-range acknowledgements never mutate active state.
    rt.update(|state, _tx| {
        assert!(!state.apply_preferences_ack(PreferencesAck {
            revision: 0,
            result: Err("stale failure".to_owned()),
        }));
        assert!(!state.apply_preferences_ack(PreferencesAck {
            revision: 999,
            result: Ok(()),
        }));
        assert!(!state.apply_preferences_ack(PreferencesAck {
            revision: 1,
            result: Ok(()),
        }));
    });
    assert!(rt.state.dark);
    assert_eq!(rt.state.preferences.text_scale_percent, 120);

    focus_key(&mut rt, SETTINGS_PREFERENCES_RETRY_KEY);
    press_key(&mut rt, Key::Enter);
    wait_prefs_ok(&mut rt, "retry save");
    assert_eq!(
        repo.current(),
        Preferences {
            theme: ThemePreference::Dark,
            text_scale_percent: 120,
            server_url: None,
        }
    );
    assert!(!has_key(&rt, SETTINGS_PREFERENCES_ERROR_KEY));
    assert_eq!(rt.state.preferences, repo.current());
    let saves = repo.saves();
    assert_eq!(saves.len(), 1);
    assert_ne!(
        saves[0].2, main_thread,
        "preference saves must run on the dedicated writer thread"
    );

    // A later reset succeeds as well.
    rt.update(|state, _tx| {
        assert!(state.reset_appearance_preferences());
    });
    wait_prefs_ok(&mut rt, "later reset save");
    assert_eq!(repo.current(), Preferences::default());
    assert_eq!(rt.state.preferences, Preferences::default());
}

#[test]
fn topbar_theme_toggle_and_settings_controls_activate_by_keyboard_and_persist() {
    let transport = MockTransport::new("theme-controls");
    let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    state.attach_preferences_repository(repo.clone());
    open_settings_ready(&mut state, DEFAULT_SERVER_URL);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    let logo = find_by_key(&rt, ANVIL_LOGO_KEY);
    assert_eq!(logo.role, "img");
    assert_eq!(logo.label.as_deref(), Some("Anvil"));
    assert_eq!(logo.description.as_deref(), Some("Anvil logo"));
    assert!(logo.rect[2] > 0.0 && logo.rect[3] > 0.0, "{:?}", logo.rect);

    assert_eq!(
        find_by_key(&rt, "theme-toggle").label.as_deref(),
        Some("Toggle dark theme (Theme: Light)")
    );
    focus_key(&mut rt, "theme-toggle");
    press_key(&mut rt, Key::Text(" ".into()));
    assert!(rt.state.dark);
    assert_eq!(rt.state.preferences.theme, ThemePreference::Dark);
    assert_eq!(
        find_by_key(&rt, "theme-toggle").label.as_deref(),
        Some("Toggle dark theme (Theme: Dark)")
    );
    assert!(all_text(&rt).contains("Theme: Dark"));
    wait_prefs_ok(&mut rt, "topbar dark theme save");
    assert_eq!(repo.current().theme, ThemePreference::Dark);

    focus_key(&mut rt, "theme-toggle");
    press_key(&mut rt, Key::Enter);
    assert!(!rt.state.dark);
    assert_eq!(rt.state.preferences.theme, ThemePreference::Light);
    wait_prefs_ok(&mut rt, "topbar light theme save");
    assert_eq!(repo.current().theme, ThemePreference::Light);

    focus_key(&mut rt, SETTINGS_THEME_DARK_KEY);
    press_key(&mut rt, Key::Enter);
    assert!(rt.state.dark);
    assert_eq!(rt.state.preferences.theme, ThemePreference::Dark);
    assert_eq!(
        find_by_key(&rt, SETTINGS_THEME_CURRENT_KEY).text.as_deref(),
        Some("Theme: Dark")
    );
    wait_prefs_ok(&mut rt, "settings dark theme save");
    assert_eq!(repo.current().theme, ThemePreference::Dark);

    focus_key(&mut rt, &text_scale_option_key(120));
    press_key(&mut rt, Key::Enter);
    assert_eq!(rt.state.preferences.text_scale_percent, 120);
    assert!((rt.zoom() - 1.2).abs() < 0.001);
    wait_prefs_ok(&mut rt, "settings scale save");
    assert_eq!(
        repo.current(),
        Preferences {
            theme: ThemePreference::Dark,
            text_scale_percent: 120,
            server_url: None,
        }
    );

    focus_key(&mut rt, SETTINGS_APPEARANCE_RESET_KEY);
    press_key(&mut rt, Key::Enter);
    assert!(!rt.state.dark);
    assert_eq!(rt.state.preferences.theme, ThemePreference::Light);
    assert_eq!(rt.state.preferences.text_scale_percent, 100);
    assert!((rt.zoom() - 1.0).abs() < 0.001);
    wait_prefs_ok(&mut rt, "settings reset appearance save");
    assert_eq!(repo.current(), Preferences::default());
}

#[test]
fn settings_scene_is_registered_zero_network_deterministic_and_light_dark_compact_safe() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "settings"),
        "settings scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "settings"),
        "settings scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark_theme: bool| {
        let transport = MockTransport::new("settings-scene");
        let mut state = base_state(&transport, DEFAULT_SERVER_URL);
        let math = state.math.clone();
        scenes::settings(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(state.settings.open);
        assert_eq!(state.settings.status, LoadState::Ready);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(
            state.preferences.server_url.as_deref(),
            Some(DEFAULT_SERVER_URL)
        );
        let repo = Arc::new(FakePrefsRepository::new(Preferences {
            theme: ThemePreference::Light,
            text_scale_percent: 100,
            server_url: Some(DEFAULT_SERVER_URL.to_owned()),
        }));
        state.attach_preferences_repository(repo.clone());
        if dark_theme {
            state.preferences.theme = ThemePreference::Dark;
            state.dark = true;
        }
        let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        rt.settle_all();
        assert_eq!(
            transport.total_calls(),
            0,
            "settings scene must issue zero transport calls"
        );
        assert_eq!(
            repo.attempt_count(),
            0,
            "settings scene must issue zero repository writes"
        );
        let keys = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .collect::<Vec<_>>();
        let texts = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>();
        let labels = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.label)
            .collect::<Vec<_>>();
        let descriptions = rt
            .elements()
            .into_iter()
            .filter_map(|element| element.description)
            .collect::<Vec<_>>();
        (rt, keys, texts, labels, descriptions)
    };

    let (light_rt, keys, texts, labels, descriptions) = render_scene(false);
    assert_no_overflow(&light_rt, "settings scene light");
    let required_keys: Vec<String> = [
        SETTINGS_DIALOG_KEY.to_owned(),
        SETTINGS_DIALOG_TITLE_KEY.to_owned(),
        SETTINGS_DIALOG_STATUS_KEY.to_owned(),
        SETTINGS_DIALOG_PROVIDER_KEY.to_owned(),
        SETTINGS_DIALOG_METERS_KEY.to_owned(),
        SETTINGS_DIALOG_REFRESH_KEY.to_owned(),
        SETTINGS_DIALOG_CLOSE_KEY.to_owned(),
        SETTINGS_PREFERENCES_SECTION_KEY.to_owned(),
        SETTINGS_PREFERENCES_TITLE_KEY.to_owned(),
        SETTINGS_THEME_CURRENT_KEY.to_owned(),
        SETTINGS_THEME_GROUP_KEY.to_owned(),
        SETTINGS_THEME_LIGHT_KEY.to_owned(),
        SETTINGS_THEME_DARK_KEY.to_owned(),
        SETTINGS_SCALE_CURRENT_KEY.to_owned(),
        SETTINGS_SCALE_GROUP_KEY.to_owned(),
        text_scale_option_key(80),
        text_scale_option_key(100),
        text_scale_option_key(120),
        SETTINGS_APPEARANCE_RESET_KEY.to_owned(),
        SETTINGS_SERVER_SECTION_KEY.to_owned(),
        SETTINGS_SERVER_CURRENT_KEY.to_owned(),
        SETTINGS_SERVER_SAVED_KEY.to_owned(),
        SETTINGS_SERVER_INPUT_KEY.to_owned(),
        SETTINGS_SERVER_SWITCH_KEY.to_owned(),
        SETTINGS_SERVER_RESET_KEY.to_owned(),
        SETTINGS_SERVER_PRECEDENCE_KEY.to_owned(),
        quota_meter_key("rolling"),
        quota_meter_key("weekly"),
        quota_meter_key("monthly"),
        "theme-toggle".to_owned(),
        "settings-trigger".to_owned(),
    ]
    .into_iter()
    .collect();
    for key in &required_keys {
        assert!(has_key(&light_rt, key), "settings scene missing key {key}");
        assert!(keys.contains(key), "key list missing {key}");
    }
    let joined = texts.join("\n");
    for expected in [
        "Appearance and server",
        "Theme: Light",
        "Light ✓ Selected",
        "Dark",
        "Text scale: 100%",
        "80%",
        "100% ✓",
        "120%",
        "Reset appearance",
        "Server",
        "Current server: http://127.0.0.1:3001",
        "Saved preference: http://127.0.0.1:3001",
        "Switch server",
        "Reset server",
        "Server precedence: --server, then ANVIL_SERVER_URL, then saved preference, then http://127.0.0.1:3001. CLI or environment overrides apply to this run without overwriting the saved preference.",
        "OpenCode Go usage",
        "5h rolling",
        "Weekly",
        "Monthly",
        "Refresh usage",
        "Close",
    ] {
        assert!(
            joined.contains(expected),
            "settings scene missing {expected:?}:\n{joined}"
        );
    }
    for field in labels.iter().chain(descriptions.iter()) {
        assert!(
            !field.is_empty(),
            "accessible labels/descriptions must be non-empty"
        );
    }
    let dialog = find_by_key(&light_rt, SETTINGS_DIALOG_KEY);
    assert_eq!(dialog.role, "dialog");
    let appearance = find_by_key(&light_rt, SETTINGS_PREFERENCES_SECTION_KEY);
    assert_eq!(appearance.role, "region");
    let reset_rect = find_by_key(&light_rt, SETTINGS_APPEARANCE_RESET_KEY).rect;
    let server_input = find_by_key(&light_rt, SETTINGS_SERVER_INPUT_KEY);
    assert_eq!(server_input.role, "textbox");
    assert!(
        subtree_text(&light_rt, SETTINGS_SERVER_INPUT_KEY).contains(DEFAULT_SERVER_URL),
        "server input must show the active URL: {server_input:?}"
    );

    let (light_rt_again, keys_again, texts_again, labels_again, descriptions_again) =
        render_scene(false);
    assert_no_overflow(&light_rt_again, "deterministic settings scene");
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    assert_eq!(labels, labels_again);
    assert_eq!(descriptions, descriptions_again);

    let (dark_rt, dark_keys, dark_texts, _, _) = render_scene(true);
    assert_no_overflow(&dark_rt, "settings scene dark");
    assert_eq!(dark_keys, keys);
    let dark_joined = dark_texts.join("\n");
    assert!(dark_joined.contains("Theme: Dark"), "{dark_joined}");
    assert!(dark_joined.contains("Dark ✓ Selected"), "{dark_joined}");
    assert!(
        find_by_key(&dark_rt, "settings-dialog").fill
            == anvil_desktop::theme::AnvilKit::kit(true).c.bg_deep
    );
    let _ = reset_rect;

    for size in [(720.0_f32, 640.0_f32), (480.0_f32, 720.0_f32)] {
        let transport = MockTransport::new("settings-scene-compact");
        let mut state = base_state(&transport, DEFAULT_SERVER_URL);
        scenes::settings(&mut state);
        let rt = render(state, size, false);
        assert_no_overflow(&rt, &format!("settings scene {size:?}"));
        for key in [
            SETTINGS_DIALOG_KEY,
            SETTINGS_DIALOG_TITLE_KEY,
            SETTINGS_DIALOG_REFRESH_KEY,
            SETTINGS_DIALOG_CLOSE_KEY,
            SETTINGS_PREFERENCES_TITLE_KEY,
            SETTINGS_THEME_LIGHT_KEY,
            SETTINGS_THEME_DARK_KEY,
            SETTINGS_APPEARANCE_RESET_KEY,
            SETTINGS_SERVER_INPUT_KEY,
            SETTINGS_SERVER_SWITCH_KEY,
            SETTINGS_SERVER_RESET_KEY,
            "theme-toggle",
        ] {
            let element = find_by_key(&rt, key);
            assert!(
                element.rect[2] > 0.0 && element.rect[3] > 0.0,
                "compact settings key {key} missing bounds: {:?}",
                element.rect
            );
            assert!(
                element.rect[0] >= -0.5 && element.rect[0] + element.rect[2] <= size.0 + 0.5,
                "compact settings key {key} escaped width {}: {:?}",
                size.0,
                element.rect
            );
        }
        assert_eq!(transport.total_calls(), 0);
    }
}

#[test]
fn server_url_input_ime_preedit_guards_shortcuts_and_preserves_composing_input() {
    let transport = MockTransport::new("ime-server-input");
    let repo = Arc::new(FakePrefsRepository::new(Preferences::default()));
    let mut state = base_state(&transport, DEFAULT_SERVER_URL);
    state.attach_preferences_repository(repo.clone());
    open_settings_ready(&mut state, DEFAULT_SERVER_URL);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_key(&mut rt, SETTINGS_SERVER_INPUT_KEY);
    let original_text = rt.state.server_url_input.text.clone();
    rt.ime(Ime::Preedit("nihon".to_owned(), Some((0, 5)), Vec::new()));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.server_url_input.is_composing(),
        "focused server URL input must hold the active IME composition"
    );

    let navigation = rt.state.navigation_seq;
    let sidebar_open = rt.state.sidebar_pane.is_open();
    let origin = rt.state.runtime.server_url().map(str::to_owned);
    let preferences = rt.state.preferences.clone();
    let calls = transport.total_calls();
    let attempts = repo.attempt_count();
    let primary = Mods {
        cmd: true,
        ctrl: true,
        ..Mods::default()
    };
    for event in [
        KeyEvent {
            key: Key::Command('n'),
            mods: primary,
        },
        KeyEvent {
            key: Key::Command('b'),
            mods: primary,
        },
        KeyEvent {
            key: Key::Command('k'),
            mods: primary,
        },
        KeyEvent {
            key: Key::Escape,
            mods: Mods::default(),
        },
    ] {
        rt.key(event);
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.navigation_seq, navigation);
    assert_eq!(rt.state.sidebar_pane.is_open(), sidebar_open);
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.runtime.server_url().map(str::to_owned), origin);
    assert_eq!(rt.state.preferences, preferences);
    assert_eq!(rt.state.server_url_input.text, original_text);
    assert!(
        rt.state.server_url_input.is_composing(),
        "preedit must remain composing after guarded keys"
    );
    assert_eq!(transport.total_calls(), calls);
    assert_eq!(repo.attempt_count(), attempts);
    assert!(rt.state.server_switch_error.is_none());

    rt.ime(Ime::Commit("x".to_owned()));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.server_url_input.is_composing());
    assert!(
        rt.state.server_url_input.text.contains('x')
            && rt.state.server_url_input.text != original_text,
        "committed text must land in the server URL input: {:?}",
        rt.state.server_url_input.text
    );
    rt.key(KeyEvent {
        key: Key::Command('b'),
        mods: primary,
    });
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert_ne!(
        rt.state.sidebar_pane.is_open(),
        sidebar_open,
        "shortcuts must resume once the server URL composition commits"
    );
}
