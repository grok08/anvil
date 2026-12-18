use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    InterruptTurnRequest, MemoryInspectorSnapshot, ThreadSnapshot, ThreadSummary,
};
use anvil_client::protocol::memory::{
    Conciseness, StylePreferences, ThreadMemoryMode, UnitSystem, UserProfile,
};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, MemoryInspectorUi, SceneMode,
};
use anvil_desktop::scenes;
use anvil_desktop::shortcuts::{GlobalShortcut, exact_primary_modifier, shortcut_for_event};
use anvil_desktop::turn::TurnState;
use anvil_desktop::views::composer::COMPOSER_INPUT_KEY;
use anvil_desktop::views::dialogs::switcher::{
    SWITCHER_BACKDROP_KEY, SWITCHER_CLOSE_KEY, SWITCHER_DIALOG_KEY, SWITCHER_EMPTY_KEY,
    SWITCHER_HINT_KEY, SWITCHER_LIST_KEY, SWITCHER_SEARCH_KEY, SWITCHER_SHORTCUTS_KEY,
    SWITCHER_STATUS_KEY, SWITCHER_TITLE_KEY, switcher_option_key, switcher_option_selected_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::views::topbar::{
    MEMORY_INSPECTOR_TRIGGER_KEY, MODEL_PICKER_TRIGGER_KEY, MODEL_SEARCH_KEY,
};
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use anvil_desktop::{app, app_spec};
use rune::{Env, Ime, Key, KeyEvent, KeyPlatform, Mods, Runtime};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const ROUTE: &str = r#"{"taskType":"quick_fact","effort":"instant","answerShape":"concise_direct","needsWebSearch":false,"searchQueries":[],"needsCodeSandbox":false,"memoryDepth":"none","candidateSkillNames":[],"shouldClarify":false}"#;

#[derive(Default)]
struct TransportState {
    calls: usize,
    snapshot_calls: Vec<String>,
    interrupt_calls: Vec<(String, InterruptTurnRequest)>,
    interrupt_gate: Option<Arc<Gate>>,
}

struct ShortcutTransport {
    state: Mutex<TransportState>,
    threads: Mutex<Vec<ThreadSummary>>,
    calls: AtomicUsize,
}

impl ShortcutTransport {
    fn new(threads: Vec<ThreadSummary>) -> Self {
        Self {
            state: Mutex::new(TransportState::default()),
            threads: Mutex::new(threads),
            calls: AtomicUsize::new(0),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, TransportState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn bump(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.lock().calls += 1;
    }

    fn total_calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.lock().snapshot_calls.clone()
    }

    fn interrupt_calls(&self) -> Vec<(String, InterruptTurnRequest)> {
        self.lock().interrupt_calls.clone()
    }

    fn set_interrupt_gate(&self, gate: Option<Arc<Gate>>) {
        self.lock().interrupt_gate = gate;
    }
}

impl std::fmt::Debug for ShortcutTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ShortcutTransport")
            .field("calls", &self.total_calls())
            .field("snapshot_calls", &self.lock().snapshot_calls.len())
            .field("interrupt_calls", &self.lock().interrupt_calls.len())
            .finish()
    }
}

impl Transport for ShortcutTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.bump();
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "shortcut tests should not start health requests",
        })
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Ok(self
            .threads
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone())
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump();
        let mut state = self.lock();
        state.snapshot_calls.push(thread_id.to_owned());
        let threads = self
            .threads
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let thread = threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .cloned()
            .ok_or_else(|| ClientError::InvalidRequest {
                parameter: "thread",
                reason: "unknown thread snapshot in shortcut test",
            })?;
        Ok(ThreadSnapshot {
            thread,
            turns: Vec::new(),
            active_path_turn_ids: Vec::new(),
        })
    }

    fn interrupt_turn(
        &self,
        thread_id: &str,
        request: &InterruptTurnRequest,
    ) -> Result<bool, ClientError> {
        self.bump();
        let gate = {
            let mut state = self.lock();
            state
                .interrupt_calls
                .push((thread_id.to_owned(), request.clone()));
            state.interrupt_gate.clone()
        };
        if let Some(gate) = gate {
            gate.wait();
        }
        Ok(true)
    }
}

struct Gate {
    pair: (Mutex<bool>, Condvar),
}

impl Gate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            pair: (Mutex::new(false), Condvar::new()),
        })
    }

    fn wait(&self) {
        let (lock, ready) = &self.pair;
        let guard = lock.lock().unwrap_or_else(|error| error.into_inner());
        let _guard = ready
            .wait_while(guard, |open| !*open)
            .unwrap_or_else(|error| error.into_inner());
    }

    fn open(&self) {
        let (lock, ready) = &self.pair;
        *lock.lock().unwrap_or_else(|error| error.into_inner()) = true;
        ready.notify_all();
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

fn snapshot_for(thread_id: &str, title: &str) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: thread(thread_id, title),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    }
}

fn base_state(
    threads: Vec<ThreadSummary>,
    selected_thread_id: Option<&str>,
    selected_snapshot: Option<ThreadSnapshot>,
    transport: &Arc<ShortcutTransport>,
) -> AppState {
    let mut runtime =
        RuntimeState::with_transport_and_clock(transport.clone(), Arc::new(FakeClock::new(0.0)));
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect shortcut test runtime");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(Vec::new());
    state.projects_status = LoadState::Ready;
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.selected_thread_id = selected_thread_id.map(str::to_owned);
    state.thread_selection_seq = u64::from(selected_thread_id.is_some());
    state.snapshot_status = if selected_snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.selected_snapshot = selected_snapshot;
    state.local_date = LocalDate::new(2026, 12, 18, 0);
    state.startup_suppressed = true;
    state
}

fn render(state: AppState, size: (f32, f32)) -> Runtime<AppState> {
    let mut rt = app()
        .wheel_glide(false)
        .with_state(state)
        .headless_runtime(size, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|element| element.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
}

fn has_key(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|element| element.key.as_deref() == Some(key))
}

fn focused_element(rt: &Runtime<AppState>) -> Option<rune::ElementInfo> {
    rt.elements().into_iter().find(|element| element.focused)
}

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|element| element.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn click_key(rt: &mut Runtime<AppState>, key: &str) {
    let element = find_by_key(rt, key);
    assert!(
        element.rect[2] > 0.0 && element.rect[3] > 0.0,
        "{key} must have a clickable rect, got {:?}",
        element.rect
    );
    let x = element.rect[0] + element.rect[2] * 0.5;
    let y = element.rect[1] + element.rect[3] * 0.5;
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn focus_key(rt: &mut Runtime<AppState>, key: &str) {
    rt.update(|_, tx| tx.focus(key, true));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn focus_composer(rt: &mut Runtime<AppState>) {
    click_key(rt, COMPOSER_INPUT_KEY);
    let composer = rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox");
    assert!(composer.focused, "clicking the composer must focus it");
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for ch in text.chars() {
        rt.key(KeyEvent {
            key: Key::Text(ch.to_string()),
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn send_key(rt: &mut Runtime<AppState>, key: Key, mods: Mods) {
    rt.key(KeyEvent { key, mods });
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn send_event(rt: &mut Runtime<AppState>, event: KeyEvent) {
    rt.key(event);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn repeat_event(rt: &mut Runtime<AppState>, event: KeyEvent) {
    rt.repeat_key(event);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn primary_mods(platform: KeyPlatform) -> Mods {
    match platform {
        KeyPlatform::Mac => Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
        KeyPlatform::Windows | KeyPlatform::Linux => Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    }
}

fn primary_event(platform: KeyPlatform, letter: char) -> KeyEvent {
    KeyEvent {
        key: Key::Command(letter),
        mods: primary_mods(platform),
    }
}

fn wrong_platform_event(platform: KeyPlatform, letter: char) -> KeyEvent {
    let mods = match platform {
        KeyPlatform::Mac => Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
        KeyPlatform::Windows | KeyPlatform::Linux => Mods {
            cmd: true,
            logo: true,
            ..Mods::default()
        },
    };
    KeyEvent {
        key: Key::Command(letter),
        mods,
    }
}

fn plain_escape() -> KeyEvent {
    KeyEvent::from(Key::Escape)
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
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {label}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn seed_live_turns(state: &mut AppState, turns: &[(&str, &str)]) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut turn_state = TurnState::with_clock(clock);
    for (thread_id, turn_id) in turns {
        assert!(
            turn_state.accept_turn(thread_id, "Running prompt", MODEL_ID),
            "accept live turn for {thread_id}"
        );
        let payload = format!(
            "data: {{\"type\":\"turn/started\",\"threadId\":\"{thread_id}\",\"turnId\":\"{turn_id}\",\"clientMessageId\":\"msg-{turn_id}\",\"route\":{ROUTE}}}\n\n"
        );
        let mut events = Vec::new();
        let _ = anvil_client::read_events(payload.as_bytes(), |event| events.push(event));
        assert_eq!(
            events.len(),
            1,
            "turn/started fixture must decode one event"
        );
        let mut seq = 0u64;
        for event in events {
            seq = seq.saturating_add(1);
            assert!(
                turn_state.apply_event(thread_id, seq, &event),
                "turn/started must bind {turn_id}"
            );
        }
        state.running_thread_ids.insert((*thread_id).to_owned());
    }
    state.turn_state = turn_state;
}

fn empty_memory_snapshot() -> MemoryInspectorSnapshot {
    MemoryInspectorSnapshot {
        project_id: None,
        profile: UserProfile {
            user_id: "local".to_owned(),
            custom_instructions: String::new(),
            expertise_map: BTreeMap::new(),
            style_preferences: StylePreferences {
                conciseness: Conciseness::Balanced,
                code_first: false,
                tone: "neutral".to_owned(),
                units: UnitSystem::Auto,
            },
            updated_at: "2026-12-18T00:00:00.000Z".to_owned(),
        },
        facts: Vec::new(),
        episodes: Vec::new(),
        feedback: Vec::new(),
    }
}

#[test]
fn platform_shortcut_chords_trigger_once_ignore_repeat_and_reject_extra_modifiers() {
    let shortcut_source = include_str!("../src/shortcuts.rs");
    let app_source = include_str!("../src/app.rs");
    assert!(
        !shortcut_source.contains(".shortcuts(")
            && !app_source.contains(".shortcuts(")
            && !shortcut_source.contains("global_shortcut"),
        "shortcuts must stay in-window with no system-wide registration"
    );
    assert_eq!(
        shortcut_for_event(&primary_event(KeyPlatform::Mac, 'k'), KeyPlatform::Mac),
        Some(GlobalShortcut::QuickSwitcher)
    );
    assert_eq!(
        shortcut_for_event(
            &primary_event(KeyPlatform::Windows, 'b'),
            KeyPlatform::Windows
        ),
        Some(GlobalShortcut::ToggleSidebar)
    );
    assert!(exact_primary_modifier(
        primary_mods(KeyPlatform::Linux),
        KeyPlatform::Linux
    ));

    for platform in [KeyPlatform::Windows, KeyPlatform::Linux, KeyPlatform::Mac] {
        let threads = vec![thread("thread-a", "Alpha"), thread("thread-b", "Beta")];
        let transport = Arc::new(ShortcutTransport::new(threads.clone()));
        let mut state = base_state(
            threads,
            Some("thread-a"),
            Some(snapshot_for("thread-a", "Alpha")),
            &transport,
        );
        state.selected_project_id = Some("project-scope".to_owned());
        state.draft.replace_text("Keep this draft");
        let mut rt = render(state, DEFAULT_WINDOW_SIZE);
        rt.set_key_platform(platform);

        // Sidebar toggle: one toggle per press; repeats and extra modifiers do nothing.
        assert!(rt.state.sidebar_pane.is_open());
        send_event(&mut rt, primary_event(platform, 'b'));
        assert!(
            !rt.state.sidebar_pane.is_open(),
            "primary B must toggle the sidebar once on {platform:?}"
        );
        repeat_event(&mut rt, primary_event(platform, 'b'));
        assert!(
            !rt.state.sidebar_pane.is_open(),
            "held B repeat must not toggle the sidebar again"
        );
        send_event(&mut rt, primary_event(platform, 'b'));
        assert!(rt.state.sidebar_pane.is_open());

        let opened = rt.state.sidebar_pane.is_open();
        let mut shifted = primary_event(platform, 'b');
        shifted.mods.shift = true;
        send_event(&mut rt, shifted);
        assert_eq!(rt.state.sidebar_pane.is_open(), opened);
        let mut extra = primary_event(platform, 'b');
        extra.mods.alt = true;
        send_event(&mut rt, extra);
        assert_eq!(rt.state.sidebar_pane.is_open(), opened);
        let mut wrong_extra = primary_event(platform, 'b');
        if platform == KeyPlatform::Mac {
            wrong_extra.mods.ctrl = true;
        } else {
            wrong_extra.mods.logo = true;
        }
        send_event(&mut rt, wrong_extra);
        assert_eq!(rt.state.sidebar_pane.is_open(), opened);
        send_event(&mut rt, wrong_platform_event(platform, 'b'));
        assert_eq!(rt.state.sidebar_pane.is_open(), opened);
        send_event(&mut rt, primary_event(platform, 'x'));
        assert_eq!(rt.state.sidebar_pane.is_open(), opened);

        // New chat: navigation advances exactly once and keeps the project scope.
        let navigation = rt.state.navigation_seq;
        send_event(&mut rt, primary_event(platform, 'n'));
        assert_eq!(
            rt.state.navigation_seq,
            navigation + 1,
            "primary N must start exactly one new chat on {platform:?}"
        );
        assert_eq!(rt.state.selected_thread_id, None);
        assert_eq!(
            rt.state.selected_project_id.as_deref(),
            Some("project-scope")
        );
        repeat_event(&mut rt, primary_event(platform, 'n'));
        assert_eq!(
            rt.state.navigation_seq,
            navigation + 1,
            "held N repeat must not start another chat"
        );
        let mut shifted_n = primary_event(platform, 'n');
        shifted_n.mods.shift = true;
        send_event(&mut rt, shifted_n);
        assert_eq!(rt.state.navigation_seq, navigation + 1);

        // Quick switcher: K opens once, focuses search and ignores repeats/extras.
        send_event(&mut rt, wrong_platform_event(platform, 'k'));
        assert!(!rt.state.switcher.open);
        send_event(&mut rt, primary_event(platform, 'k'));
        assert!(
            rt.state.switcher.open,
            "primary K must open the quick switcher on {platform:?}"
        );
        assert_eq!(rt.state.switcher.session, 1);
        let focused = focused_element(&rt).expect("switcher search focused");
        assert_eq!(focused.role, "textbox");
        assert_eq!(focused.label.as_deref(), Some("Search conversations"));
        repeat_event(&mut rt, primary_event(platform, 'k'));
        assert!(rt.state.switcher.open);
        assert_eq!(rt.state.switcher.session, 1);
        let mut shifted_k = primary_event(platform, 'k');
        shifted_k.mods.shift = true;
        send_event(&mut rt, shifted_k);
        assert!(rt.state.switcher.open);
        assert_eq!(rt.state.switcher.session, 1);
        send_event(&mut rt, primary_event(platform, 'k'));
        assert!(rt.state.switcher.open);
        assert_eq!(
            rt.state.switcher.session, 1,
            "pressing K while already open must not open a second switcher"
        );
    }
}

#[test]
fn switcher_search_arrows_enter_selects_exact_stable_id_and_restores_focus() {
    let threads = vec![
        thread("thread-dup-a", "Bun release notes"),
        thread("thread-dup-b", "Bun release notes"),
        thread("thread-similar", "Bun release retrospective"),
        thread("thread-other", "SQLite WAL checklist"),
    ];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let state = base_state(
        threads,
        Some("thread-other"),
        Some(snapshot_for("thread-other", "SQLite WAL checklist")),
        &transport,
    );
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);
    type_text(&mut rt, "Keep draft");

    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    let focused = focused_element(&rt).expect("search focused on open");
    assert_eq!(focused.role, "textbox");
    assert_eq!(focused.label.as_deref(), Some("Search conversations"));
    assert_eq!(rt.state.draft.text, "Keep draft");
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-a")
    );

    type_text(&mut rt, "BUN RELEASE");
    assert_eq!(rt.state.switcher.query.text, "BUN RELEASE");
    assert!(has_key(&rt, &switcher_option_key("thread-dup-a")));
    assert!(has_key(&rt, &switcher_option_key("thread-dup-b")));
    assert!(has_key(&rt, &switcher_option_key("thread-similar")));
    assert!(!has_key(&rt, &switcher_option_key("thread-other")));
    assert_eq!(
        find_by_key(&rt, SWITCHER_STATUS_KEY).text.as_deref(),
        Some("3 conversations match \"BUN RELEASE\".")
    );
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-a"),
        "editing the query resets the selection to the first matching result"
    );

    send_key(&mut rt, Key::Down, Mods::default());
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-b")
    );
    let selected = find_by_key(&rt, &switcher_option_key("thread-dup-b"));
    assert_eq!(
        selected.description.as_deref(),
        Some("Selected conversation; stable ID: thread-dup-b")
    );
    assert_eq!(
        find_by_key(&rt, &switcher_option_selected_key("thread-dup-b"))
            .text
            .as_deref(),
        Some("Selected")
    );
    assert!(!has_key(&rt, &switcher_option_selected_key("thread-dup-a")));
    let accessibility = rt.accessibility_json().to_string();
    assert!(accessibility.contains("list-box-option"), "{accessibility}");
    assert!(accessibility.contains("\"selected\""), "{accessibility}");

    send_key(&mut rt, Key::Down, Mods::default());
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-similar")
    );
    send_key(&mut rt, Key::Down, Mods::default());
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-similar"),
        "selection clamps at the last result"
    );
    send_key(&mut rt, Key::Up, Mods::default());
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-b")
    );
    send_key(&mut rt, Key::Up, Mods::default());
    send_key(&mut rt, Key::Up, Mods::default());
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-a"),
        "selection clamps at the first result"
    );
    send_key(&mut rt, Key::Down, Mods::default());
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-b")
    );

    assert_eq!(rt.state.draft.text, "Keep draft");
    send_key(&mut rt, Key::Enter, Mods::default());
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-dup-b"));
    assert_eq!(
        rt.state.draft.text, "",
        "search text must never leak into the destination thread draft"
    );
    wait_until(&mut rt, "snapshot request for selected thread ID", |_| {
        transport.snapshot_calls() == vec!["thread-dup-b".to_owned()]
    });
    let focused = focused_element(&rt).expect("composer focus restored after selection");
    assert_eq!(focused.role, "textbox");
    assert_eq!(focused.label.as_deref(), Some("Message composer"));

    // Extra Enter after the switcher closed does not repeat the selection or snapshot request.
    send_key(&mut rt, Key::Enter, Mods::default());
    rt.frame(1.0 / 60.0);
    assert_eq!(transport.snapshot_calls(), vec!["thread-dup-b".to_owned()]);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-dup-b"));
}

#[test]
fn switcher_click_selection_and_escape_restore_focus_without_duplicate_actions() {
    let threads = vec![
        thread("thread-dup-a", "Bun release notes"),
        thread("thread-dup-b", "Bun release notes"),
        thread("thread-similar", "Bun release retrospective"),
    ];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let state = base_state(
        threads,
        Some("thread-similar"),
        Some(snapshot_for("thread-similar", "Bun release retrospective")),
        &transport,
    );
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);

    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    type_text(&mut rt, "bun");
    click_key(&mut rt, &switcher_option_key("thread-dup-b"));
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-dup-b"));
    wait_until(&mut rt, "click selection snapshot request", |_| {
        transport.snapshot_calls() == vec!["thread-dup-b".to_owned()]
    });
    let focused = focused_element(&rt).expect("composer focus restored after click selection");
    assert_eq!(focused.label.as_deref(), Some("Message composer"));

    // Escape dismisses without selecting and restores focus to the composer.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    type_text(&mut rt, "dup");
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-dup-b"));
    assert_eq!(rt.state.switcher.query.text, "");
    assert_eq!(transport.snapshot_calls(), vec!["thread-dup-b".to_owned()]);
    let focused = focused_element(&rt).expect("composer focus restored after Escape");
    assert_eq!(focused.label.as_deref(), Some("Message composer"));

    // Escape on an empty/closed switcher is harmless.
    send_event(&mut rt, plain_escape());
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-dup-b"));
    assert_eq!(transport.interrupt_calls().len(), 0);

    // A rapid duplicate click selects the stable ID once and dispatches one snapshot request.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    type_text(&mut rt, "bun");
    let option = find_by_key(&rt, &switcher_option_key("thread-dup-a"));
    let (x, y) = (
        option.rect[0] + option.rect[2] * 0.5,
        option.rect[1] + option.rect[3] * 0.5,
    );
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-dup-a"));
    wait_until(&mut rt, "duplicate click single snapshot request", |_| {
        transport.snapshot_calls() == vec!["thread-dup-b".to_owned(), "thread-dup-a".to_owned()]
    });
    assert_eq!(transport.snapshot_calls().len(), 2);
    assert_eq!(transport.interrupt_calls().len(), 0);
}

#[test]
fn switcher_no_results_and_empty_thread_list_show_visible_state_and_noop_navigation() {
    let threads = vec![
        thread("thread-other", "SQLite WAL checklist"),
        thread("thread-notes", "Release notes"),
    ];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let state = base_state(
        threads,
        Some("thread-other"),
        Some(snapshot_for("thread-other", "SQLite WAL checklist")),
        &transport,
    );
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);

    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    type_text(&mut rt, "zzz-no-match");
    assert_eq!(
        find_by_key(&rt, SWITCHER_EMPTY_KEY).text.as_deref(),
        Some("No conversations match \"zzz-no-match\".")
    );
    assert!(!has_key(&rt, &switcher_option_key("thread-other")));
    assert_eq!(all_text(&rt).matches("No conversations match").count(), 1);
    for key in [Key::Up, Key::Down, Key::Enter] {
        send_key(&mut rt, key, Mods::default());
        assert!(
            rt.state.switcher.open,
            "no-result navigation must keep switcher open"
        );
        assert_eq!(rt.state.switcher.selected_thread_id, None);
        assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-other"));
        assert_eq!(transport.snapshot_calls().len(), 0);
    }
    let focused = focused_element(&rt).expect("search remains focused after no-results keys");
    assert_eq!(focused.label.as_deref(), Some("Search conversations"));
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-other"));
    assert_eq!(transport.snapshot_calls().len(), 0);
    assert_eq!(transport.interrupt_calls().len(), 0);
    let focused = focused_element(&rt).expect("composer focus restored after no-results Escape");
    assert_eq!(focused.label.as_deref(), Some("Message composer"));

    // Empty thread list also has a visible empty state and inert navigation.
    let empty_transport = Arc::new(ShortcutTransport::new(Vec::new()));
    let empty_state = base_state(Vec::new(), None, None, &empty_transport);
    let mut empty_rt = render(empty_state, DEFAULT_WINDOW_SIZE);
    empty_rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut empty_rt);
    send_event(&mut empty_rt, primary_event(KeyPlatform::Windows, 'k'));
    assert_eq!(
        find_by_key(&empty_rt, SWITCHER_EMPTY_KEY).text.as_deref(),
        Some("No conversations available yet.")
    );
    assert!(!has_key(&empty_rt, SWITCHER_STATUS_KEY));
    for key in [Key::Up, Key::Down, Key::Enter] {
        send_key(&mut empty_rt, key, Mods::default());
        assert!(empty_rt.state.switcher.open);
        assert_eq!(empty_rt.state.switcher.selected_thread_id, None);
        assert_eq!(empty_transport.snapshot_calls().len(), 0);
    }
    send_event(&mut empty_rt, plain_escape());
    assert!(!empty_rt.state.switcher.open);
    assert_eq!(empty_transport.snapshot_calls().len(), 0);
}

#[test]
fn switcher_close_button_focused_enter_dismisses_without_selecting_with_and_without_results() {
    let threads = vec![
        thread("thread-dup-a", "Bun release notes"),
        thread("thread-dup-b", "Bun release notes"),
        thread("thread-other", "SQLite WAL checklist"),
    ];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let state = base_state(
        threads,
        Some("thread-other"),
        Some(snapshot_for("thread-other", "SQLite WAL checklist")),
        &transport,
    );
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);

    let tab_to_close = |rt: &mut Runtime<AppState>| {
        for _ in 0..8 {
            if focused_element(rt)
                .and_then(|element| element.key)
                .as_deref()
                == Some(SWITCHER_CLOSE_KEY)
            {
                return;
            }
            send_key(rt, Key::Tab, Mods::default());
        }
        panic!(
            "could not Tab to switcher Close; focused={:?}",
            focused_element(rt).map(|element| (element.key, element.label, element.role))
        );
    };

    // With results present, Enter on the focused Close button must dismiss, not select.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    assert_eq!(
        rt.state.switcher.selected_thread_id.as_deref(),
        Some("thread-dup-a")
    );
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-other"));
    tab_to_close(&mut rt);
    let focused = focused_element(&rt).expect("Close button focused");
    assert_eq!(focused.key.as_deref(), Some(SWITCHER_CLOSE_KEY));
    assert_eq!(focused.label.as_deref(), Some("Close quick switcher"));
    send_key(&mut rt, Key::Enter, Mods::default());
    assert!(
        !rt.state.switcher.open,
        "Enter on Close must dismiss the switcher with results present"
    );
    assert_eq!(
        rt.state.selected_thread_id.as_deref(),
        Some("thread-other"),
        "Enter on Close must not select the highlighted result"
    );
    assert_eq!(rt.state.switcher.selected_thread_id, None);
    assert!(transport.snapshot_calls().is_empty());
    assert!(
        focused_element(&rt)
            .and_then(|element| element.label)
            .as_deref()
            == Some("Message composer"),
        "dismissing via Close must restore composer focus"
    );

    // With no results, Enter on the focused Close button also dismisses without state changes.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    type_text(&mut rt, "zzz-no-match");
    assert!(has_key(&rt, SWITCHER_EMPTY_KEY));
    assert_eq!(rt.state.switcher.selected_thread_id, None);
    tab_to_close(&mut rt);
    send_key(&mut rt, Key::Enter, Mods::default());
    assert!(
        !rt.state.switcher.open,
        "Enter on Close must dismiss the no-results switcher"
    );
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-other"));
    assert_eq!(rt.state.switcher.selected_thread_id, None);
    assert!(transport.snapshot_calls().is_empty());
    assert_eq!(
        focused_element(&rt)
            .and_then(|element| element.label)
            .as_deref(),
        Some("Message composer")
    );
}

#[test]
fn escape_closes_switcher_then_topbar_then_drawer_before_targeted_stop_once() {
    let live = thread("thread-live", "Running conversation");
    let background = thread("thread-bg", "Background running conversation");
    let threads = vec![live.clone(), background.clone()];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let gate = Gate::new();
    transport.set_interrupt_gate(Some(gate.clone()));
    let mut state = base_state(
        threads,
        Some("thread-live"),
        Some(snapshot_for("thread-live", "Running conversation")),
        &transport,
    );
    seed_live_turns(
        &mut state,
        &[("thread-live", "turn-live-1"), ("thread-bg", "turn-bg-1")],
    );
    let mut memory_inspector =
        MemoryInspectorUi::ready("global", empty_memory_snapshot(), None, None);
    memory_inspector.trigger_scope = Some("topbar".to_owned());
    memory_inspector.trigger_key = Some(MEMORY_INSPECTOR_TRIGGER_KEY.to_owned());
    state.memory_inspector = memory_inspector;
    state.model_picker_open = true;
    state.model_filter = rune::TextEdit::default();
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_key(&mut rt, MODEL_SEARCH_KEY);
    let focused = focused_element(&rt).expect("model search focused");
    assert_eq!(focused.label.as_deref(), Some("Search models"));

    // Open the switcher over both underlying overlays without dismissing either.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    assert!(rt.state.model_picker_open);
    assert!(rt.state.memory_inspector.open);
    assert_eq!(
        focused_element(&rt).and_then(|element| element.label),
        Some("Search conversations".to_owned())
    );
    assert_eq!(transport.interrupt_calls().len(), 0);

    // First Escape closes only the switcher and restores focus to the model search.
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.switcher.open);
    assert!(rt.state.model_picker_open);
    assert!(rt.state.memory_inspector.open);
    let focused = focused_element(&rt).expect("focus restored to model search");
    assert_eq!(focused.label.as_deref(), Some("Search models"));
    assert_eq!(transport.interrupt_calls().len(), 0);

    // Second Escape closes the topbar transient picker before the docked drawer.
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.model_picker_open);
    assert!(rt.state.memory_inspector.open);
    assert_eq!(
        focused_element(&rt).and_then(|element| element.key),
        Some(MODEL_PICKER_TRIGGER_KEY.to_owned())
    );
    assert_eq!(transport.interrupt_calls().len(), 0);

    // Third Escape closes the drawer and restores its topbar trigger.
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.memory_inspector.open);
    assert_eq!(
        focused_element(&rt).and_then(|element| element.key),
        Some(MEMORY_INSPECTOR_TRIGGER_KEY.to_owned())
    );
    assert_eq!(transport.interrupt_calls().len(), 0);

    // With no overlay left, Escape requests exactly one targeted stop for the selected turn.
    send_event(&mut rt, plain_escape());
    wait_until(&mut rt, "targeted stop request for selected turn", |_| {
        transport.interrupt_calls().len() == 1
    });
    let calls = transport.interrupt_calls();
    assert_eq!(calls[0].0, "thread-live");
    assert_eq!(calls[0].1.turn_id.as_deref(), Some("turn-live-1"));
    assert_ne!(calls[0].0, "thread-bg");
    assert!(rt.state.is_stopping_selected());

    // Repeated Escape while pending does not duplicate the interrupt.
    for _ in 0..3 {
        send_event(&mut rt, plain_escape());
    }
    assert_eq!(transport.interrupt_calls().len(), 1);
    gate.open();
    wait_until(&mut rt, "accepted interrupt reply", |rt| {
        rt.state.pending_interrupts.is_empty()
    });
    assert!(rt.state.is_stopping_selected());
    for _ in 0..3 {
        send_event(&mut rt, plain_escape());
    }
    rt.frame(1.0 / 60.0);
    assert_eq!(
        transport.interrupt_calls().len(),
        1,
        "accepted stop must not be duplicated by repeated Escape"
    );
    assert_eq!(rt.state.selected_thread_id.as_deref(), Some("thread-live"));
}

#[test]
fn ime_preedit_guards_shortcuts_and_escape_and_preserves_composing_draft() {
    let threads = vec![thread("thread-live", "Running conversation")];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let mut state = base_state(
        threads,
        Some("thread-live"),
        Some(snapshot_for("thread-live", "Running conversation")),
        &transport,
    );
    seed_live_turns(&mut state, &[("thread-live", "turn-live-1")]);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);
    type_text(&mut rt, "Hello");
    rt.ime(Ime::Preedit(
        "preedit".to_owned(),
        Some((0, "preedit".len())),
        Vec::new(),
    ));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    assert!(rt.state.draft.is_composing());
    let navigation = rt.state.navigation_seq;
    let sidebar_open = rt.state.sidebar_pane.is_open();
    let draft_text = rt.state.draft.text.clone();
    let selected = rt.state.selected_thread_id.clone();

    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'n'));
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'b'));
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    send_event(&mut rt, plain_escape());
    assert_eq!(rt.state.navigation_seq, navigation);
    assert_eq!(rt.state.sidebar_pane.is_open(), sidebar_open);
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.selected_thread_id, selected);
    assert_eq!(rt.state.draft.text, draft_text);
    assert!(
        rt.state.draft.is_composing(),
        "preedit must remain composing"
    );
    assert_eq!(transport.interrupt_calls().len(), 0);

    rt.ime(Ime::Commit("漢字".to_owned()));
    rt.frame(1.0 / 60.0);
    rt.settle_all();
    assert!(!rt.state.draft.is_composing());
    assert_eq!(rt.state.draft.text, "Hello漢字");

    // Shortcuts work again after the composition commits.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'b'));
    assert_eq!(rt.state.sidebar_pane.is_open(), !sidebar_open);
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.switcher.open);
    assert_eq!(transport.interrupt_calls().len(), 0);

    // Plain typed n/b/k insert text instead of firing shortcuts.
    let nav_before_typing = rt.state.navigation_seq;
    let sidebar_before_typing = rt.state.sidebar_pane.is_open();
    type_text(&mut rt, "nbk");
    assert_eq!(rt.state.draft.text, "Hello漢字nbk");
    assert_eq!(rt.state.navigation_seq, nav_before_typing);
    assert_eq!(rt.state.sidebar_pane.is_open(), sidebar_before_typing);
    assert!(!rt.state.switcher.open);
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'n'));
    assert_eq!(rt.state.navigation_seq, nav_before_typing + 1);
}

#[test]
fn editor_shortcuts_stay_with_composer_and_switcher_restores_composer_focus() {
    let threads = vec![thread("thread-a", "Alpha conversation")];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let state = base_state(
        threads,
        Some("thread-a"),
        Some(snapshot_for("thread-a", "Alpha conversation")),
        &transport,
    );
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);
    type_text(&mut rt, "Alpha beta");
    let navigation = rt.state.navigation_seq;
    assert_eq!(rt.state.draft.text, "Alpha beta");

    // Select all + Backspace + Undo act on the field, not on global shortcuts.
    send_event(
        &mut rt,
        KeyEvent {
            key: Key::Command('a'),
            mods: primary_mods(KeyPlatform::Windows),
        },
    );
    assert_eq!(rt.state.draft.text, "Alpha beta");
    send_key(&mut rt, Key::Backspace, Mods::default());
    assert_eq!(rt.state.draft.text, "");
    send_event(
        &mut rt,
        KeyEvent {
            key: Key::Command('z'),
            mods: primary_mods(KeyPlatform::Windows),
        },
    );
    assert_eq!(rt.state.draft.text, "Alpha beta");
    assert_eq!(rt.state.navigation_seq, navigation);
    assert!(rt.state.sidebar_pane.is_open());
    assert!(!rt.state.switcher.open);

    // Select-all + type replaces only the field text.
    send_event(
        &mut rt,
        KeyEvent {
            key: Key::Command('a'),
            mods: primary_mods(KeyPlatform::Windows),
        },
    );
    type_text(&mut rt, "Replaced");
    assert_eq!(rt.state.draft.text, "Replaced");
    assert_eq!(rt.state.navigation_seq, navigation);
    assert!(!rt.state.switcher.open);

    // Opening the switcher from the composer works and Escape restores focus/draft.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    assert_eq!(rt.state.draft.text, "Replaced");
    let focused = focused_element(&rt).expect("switcher search focused");
    assert_eq!(focused.label.as_deref(), Some("Search conversations"));
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.switcher.open);
    assert_eq!(rt.state.draft.text, "Replaced");
    let focused = focused_element(&rt).expect("composer focus restored");
    assert_eq!(focused.role, "textbox");
    assert_eq!(focused.label.as_deref(), Some("Message composer"));
    assert_eq!(rt.state.navigation_seq, navigation);
    assert!(rt.state.sidebar_pane.is_open());
}

#[test]
fn running_turn_shortcuts_do_not_interrupt_and_escape_only_stops_eligible_selected_turn() {
    let live = thread("thread-live", "Running conversation");
    let background = thread("thread-bg", "Background running conversation");
    let threads = vec![live.clone(), background.clone()];
    let transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let gate = Gate::new();
    transport.set_interrupt_gate(Some(gate.clone()));
    let mut state = base_state(
        threads.clone(),
        Some("thread-live"),
        Some(snapshot_for("thread-live", "Running conversation")),
        &transport,
    );
    seed_live_turns(
        &mut state,
        &[("thread-live", "turn-live-1"), ("thread-bg", "turn-bg-1")],
    );
    let mut rt = render(state, DEFAULT_WINDOW_SIZE);
    rt.set_key_platform(KeyPlatform::Windows);
    focus_composer(&mut rt);
    assert_eq!(
        rt.state.stop_target_for_selected(),
        Some(("thread-live".to_owned(), "turn-live-1".to_owned()))
    );

    // B and K each perform one action without interrupting the running turn.
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'b'));
    assert!(!rt.state.sidebar_pane.is_open());
    assert_eq!(transport.interrupt_calls().len(), 0);
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'k'));
    assert!(rt.state.switcher.open);
    assert_eq!(transport.interrupt_calls().len(), 0);
    send_event(&mut rt, plain_escape());
    assert!(!rt.state.switcher.open);
    assert_eq!(transport.interrupt_calls().len(), 0);
    assert_eq!(
        rt.state.stop_target_for_selected(),
        Some(("thread-live".to_owned(), "turn-live-1".to_owned()))
    );

    // N starts a new local chat without interrupting the background turn.
    let navigation = rt.state.navigation_seq;
    send_event(&mut rt, primary_event(KeyPlatform::Windows, 'n'));
    assert_eq!(rt.state.navigation_seq, navigation + 1);
    assert_eq!(rt.state.selected_thread_id, None);
    assert_eq!(transport.interrupt_calls().len(), 0);
    assert!(
        rt.state
            .turn_state
            .turn("thread-live")
            .is_some_and(|turn| turn.status == anvil_client::protocol::api::TurnStatus::Running),
        "new chat must not interrupt the background running turn"
    );

    // Reselect the live thread through the normal path; Escape targets that exact turn once.
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-live"));
    });
    wait_until(&mut rt, "reselect live thread", |rt| {
        rt.state.selected_thread_id.as_deref() == Some("thread-live")
    });
    assert_eq!(
        rt.state.stop_target_for_selected(),
        Some(("thread-live".to_owned(), "turn-live-1".to_owned()))
    );
    send_event(&mut rt, plain_escape());
    wait_until(&mut rt, "one targeted stop request", |_| {
        transport.interrupt_calls().len() == 1
    });
    let calls = transport.interrupt_calls();
    assert_eq!(calls[0].0, "thread-live");
    assert_eq!(calls[0].1.turn_id.as_deref(), Some("turn-live-1"));
    assert_eq!(transport.snapshot_calls(), vec!["thread-live".to_owned()]);
    gate.open();
    wait_until(&mut rt, "stop accepted", |rt| {
        rt.state.pending_interrupts.is_empty()
    });
    send_event(&mut rt, plain_escape());
    assert_eq!(transport.interrupt_calls().len(), 1);

    // No running turn or only a pending turn without a bound ID never issues an interrupt.
    let idle_transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let idle_state = base_state(
        threads.clone(),
        Some("thread-live"),
        Some(snapshot_for("thread-live", "Running conversation")),
        &idle_transport,
    );
    let mut idle_rt = render(idle_state, DEFAULT_WINDOW_SIZE);
    idle_rt.set_key_platform(KeyPlatform::Windows);
    assert_eq!(idle_rt.state.stop_target_for_selected(), None);
    send_event(&mut idle_rt, plain_escape());
    rt.frame(1.0 / 60.0);
    assert_eq!(idle_transport.interrupt_calls().len(), 0);
    assert_eq!(
        idle_rt.state.selected_thread_id.as_deref(),
        Some("thread-live")
    );

    let pending_transport = Arc::new(ShortcutTransport::new(threads.clone()));
    let mut pending_state = base_state(
        threads,
        Some("thread-live"),
        Some(snapshot_for("thread-live", "Running conversation")),
        &pending_transport,
    );
    let clock = Arc::new(FakeClock::new(0.0));
    let mut pending_turns = TurnState::with_clock(clock);
    assert!(pending_turns.accept_turn("thread-live", "Pending prompt", MODEL_ID));
    pending_state.turn_state = pending_turns;
    let mut pending_rt = render(pending_state, DEFAULT_WINDOW_SIZE);
    pending_rt.set_key_platform(KeyPlatform::Windows);
    assert_eq!(pending_rt.state.stop_target_for_selected(), None);
    send_event(&mut pending_rt, plain_escape());
    pending_rt.frame(1.0 / 60.0);
    assert_eq!(pending_transport.interrupt_calls().len(), 0);
}

fn scene_state(transport: Arc<ShortcutTransport>) -> (AppState, Arc<rune_kit::math::Client>) {
    let mut runtime =
        RuntimeState::with_transport_and_clock(transport, Arc::new(FakeClock::new(0.0)));
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect switcher scene runtime");
    let mut state = AppState::with_runtime(runtime);
    let math = state.math.0.clone();
    scenes::switcher(&mut state);
    (state, math)
}

#[test]
fn switcher_scene_is_registered_zero_network_deterministic_light_dark_and_compact_safe() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "switcher"),
        "switcher scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "switcher"),
        "switcher scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(ShortcutTransport::new(Vec::new()));
        let (state, math) = scene_state(transport.clone());
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math, &state.math.0));
        assert!(state.switcher.open);
        assert_eq!(state.switcher.query.text, "bun");
        assert_eq!(
            state.switcher.selected_thread_id.as_deref(),
            Some("thread-switcher-bun-2")
        );
        assert_eq!(
            state.selected_thread_id.as_deref(),
            Some("thread-switcher-bun-2")
        );
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        for _ in 0..4 {
            rt.frame(1.0 / 60.0);
        }
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        assert_eq!(
            transport.total_calls(),
            0,
            "switcher scene must make zero transport calls"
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
        (rt, keys, texts)
    };

    let (rt, keys, texts) = render_scene(false);
    assert!(
        rt.overflow_warnings().is_empty(),
        "switcher scene overflow: {:?}",
        rt.overflow_warnings()
    );
    assert!(
        rt.duplicate_keys().is_empty(),
        "duplicate keys in switcher scene: {:?}",
        rt.duplicate_keys()
    );
    for key in [
        SWITCHER_BACKDROP_KEY.to_owned(),
        SWITCHER_DIALOG_KEY.to_owned(),
        SWITCHER_TITLE_KEY.to_owned(),
        SWITCHER_SHORTCUTS_KEY.to_owned(),
        SWITCHER_SEARCH_KEY.to_owned(),
        SWITCHER_STATUS_KEY.to_owned(),
        SWITCHER_LIST_KEY.to_owned(),
        SWITCHER_HINT_KEY.to_owned(),
        SWITCHER_CLOSE_KEY.to_owned(),
        switcher_option_key("thread-switcher-bun-1"),
        switcher_option_key("thread-switcher-bun-2"),
        switcher_option_key("thread-switcher-bun-3"),
        switcher_option_selected_key("thread-switcher-bun-2"),
    ] {
        assert!(has_key(&rt, &key), "switcher scene missing key {key}");
        assert!(keys.contains(&key), "switcher scene key list missing {key}");
    }
    assert!(!has_key(&rt, &switcher_option_key("thread-switcher-other")));
    assert!(!has_key(&rt, SWITCHER_EMPTY_KEY));
    let dialog = find_by_key(&rt, SWITCHER_DIALOG_KEY);
    assert_eq!(dialog.role, "dialog");
    assert_eq!(dialog.label.as_deref(), Some("Quick switcher"));
    assert_eq!(find_by_key(&rt, SWITCHER_LIST_KEY).role, "listbox");
    for key in [
        SWITCHER_BACKDROP_KEY,
        SWITCHER_DIALOG_KEY,
        SWITCHER_SEARCH_KEY,
        SWITCHER_STATUS_KEY,
        SWITCHER_LIST_KEY,
        SWITCHER_CLOSE_KEY,
        SWITCHER_HINT_KEY,
    ] {
        let element = find_by_key(&rt, key);
        assert!(
            element.rect[2] > 0.0 && element.rect[3] > 0.0,
            "switcher scene key {key} must have a non-zero rect: {:?}",
            element.rect
        );
        assert!(
            element.rect[0] >= -0.5
                && element.rect[1] >= -0.5
                && element.rect[0] + element.rect[2] <= 1024.5
                && element.rect[1] + element.rect[3] <= 720.5,
            "switcher scene key {key} must stay inside viewport: {:?}",
            element.rect
        );
    }
    let selected_key = switcher_option_key("thread-switcher-bun-2");
    let selected = find_by_key(&rt, &selected_key);
    assert_eq!(selected.role, "option");
    assert_eq!(
        selected.description.as_deref(),
        Some("Selected conversation; stable ID: thread-switcher-bun-2")
    );
    assert!(selected.rect[2] > 0.0 && selected.rect[3] > 0.0);
    assert!(selected.rect[0] >= 250.0 && selected.rect[0] + selected.rect[2] <= 775.0);
    assert!(selected.rect[1] >= 180.0 && selected.rect[1] + selected.rect[3] <= 540.0);
    assert!(keys.contains(&switcher_option_selected_key("thread-switcher-bun-2")));
    assert_eq!(
        focused_element(&rt).and_then(|element| element.label),
        Some("Search conversations".to_owned())
    );
    let joined = texts.join("\n");
    for expected in [
        "Quick switcher",
        "3 conversations match \"bun\".",
        "Bun test runner upgrade notes",
        "Bun failure triage",
        "ID: thread-switcher-bun-1",
        "ID: thread-switcher-bun-2",
        "ID: thread-switcher-bun-3",
        "Selected",
        "Search conversations by title. Shortcut: Ctrl+K (Windows/Linux) or Cmd+K (macOS).",
        "Type to filter by title. Up/Down moves the selection. Enter opens it. Escape closes without selecting.",
    ] {
        assert!(
            joined.contains(expected),
            "switcher scene missing {expected:?}:\n{joined}"
        );
    }
    let a11y = rt.accessibility_json().to_string();
    for expected in [
        "Quick switcher",
        "Search conversations",
        "Conversation results",
        "list-box-option",
        "\"selected\"",
    ] {
        assert!(
            a11y.contains(expected),
            "switcher accessibility tree missing {expected:?}"
        );
    }
    assert!(rt.a11y_json().contains("Quick switcher"));
    assert!(rt.a11y_json().contains("Search conversations"));

    let (rt_again, keys_again, texts_again) = render_scene(false);
    assert!(rt_again.overflow_warnings().is_empty());
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);

    let (dark_rt, dark_keys, dark_texts) = render_scene(true);
    assert!(
        dark_rt.overflow_warnings().is_empty(),
        "dark switcher scene overflow: {:?}",
        dark_rt.overflow_warnings()
    );
    assert!(dark_rt.duplicate_keys().is_empty());
    assert_eq!(dark_keys, keys);
    assert_eq!(dark_texts, texts);

    for size in [(720.0_f32, 640.0_f32), (480.0_f32, 720.0_f32)] {
        let transport = Arc::new(ShortcutTransport::new(Vec::new()));
        let (compact_state, math) = scene_state(transport.clone());
        assert!(Arc::ptr_eq(&math, &compact_state.math.0));
        let mut compact_rt = app()
            .wheel_glide(false)
            .with_state(compact_state)
            .headless_runtime(size, Env::new(false, 1.0));
        compact_rt.frame(0.0);
        compact_rt.settle_all();
        compact_rt.frame(1.0 / 60.0);
        for _ in 0..4 {
            compact_rt.frame(1.0 / 60.0);
        }
        compact_rt.settle_all();
        compact_rt.frame(1.0 / 60.0);
        assert_eq!(transport.total_calls(), 0);
        assert!(
            compact_rt.overflow_warnings().is_empty(),
            "compact {size:?} switcher scene overflowed: {:?}",
            compact_rt.overflow_warnings()
        );
        assert!(
            compact_rt.duplicate_keys().is_empty(),
            "duplicate keys in compact {size:?} switcher scene: {:?}",
            compact_rt.duplicate_keys()
        );
        for key in [
            SWITCHER_DIALOG_KEY,
            SWITCHER_SEARCH_KEY,
            SWITCHER_LIST_KEY,
            SWITCHER_CLOSE_KEY,
            &selected_key,
        ] {
            let element = find_by_key(&compact_rt, key);
            assert!(
                element.rect[2] > 0.0 && element.rect[3] > 0.0,
                "compact {size:?} key {key} must have a non-zero rect: {:?}",
                element.rect
            );
            assert!(
                element.rect[0] >= -0.5
                    && element.rect[1] >= -0.5
                    && element.rect[0] + element.rect[2] <= size.0 + 0.5
                    && element.rect[1] + element.rect[3] <= size.1 + 0.5,
                "compact {size:?} key {key} must stay inside viewport: {:?}",
                element.rect
            );
        }
        let panel = find_by_key(&compact_rt, SWITCHER_DIALOG_KEY).rect;
        assert!(
            panel[0] >= 0.0 && panel[0] + panel[2] <= size.0 + 0.5,
            "compact {size:?} switcher panel width must fit: {panel:?}"
        );
        assert!(
            panel[1] >= 0.0 && panel[1] + panel[3] <= size.1 + 0.5,
            "compact {size:?} switcher panel height must fit: {panel:?}"
        );
    }
}
