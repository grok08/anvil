use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{ModelCatalog, ThreadSnapshot, ThreadSummary};
use anvil_client::protocol::memory::ThreadMemoryMode;
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{
    AppState, DEFAULT_WINDOW_SIZE, LoadState, PendingRequest, ResourceKind, SceneMode,
};
use anvil_desktop::drafts::{
    APP_DIR_ID, DRAFTS_FILE_NAME, DraftAck, DraftMap, DraftRepository, FileDraftRepository,
    MAX_DRAFTS_FILE_BYTES, clear_sent_draft, compact_drafts, decode_drafts, drafts_path_for_dirs,
    encode_drafts, load_drafts_file, save_drafts_file,
};
use anvil_desktop::views::composer::{
    COMPOSER_INPUT_KEY, COMPOSER_NOTE_KEY, COMPOSER_REGION_KEY, COMPOSER_SAVE_STATUS_KEY,
    COMPOSER_SEND_KEY, COMPOSER_VERIFY_KEY, STARTER_PROMPTS, starter_prompt_key,
};
use anvil_desktop::views::sidebar::LocalDate;
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport};
use anvil_desktop::{BackendMsg, BackendPayload, BackendReply, app, app_spec, scenes};
use rune::dirs::AppDirs;
use rune::{Env, Ime, Key, KeyEvent, Mods, Runtime};

fn thread(id: &str, title: &str) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: None,
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: None,
        created_at: "2026-12-16T10:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T10:00:00.000Z".to_owned(),
    }
}

fn snapshot_for(thread_id: &str, title: &str) -> ThreadSnapshot {
    ThreadSnapshot {
        thread: thread(thread_id, title),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    }
}

fn base_state(selected_thread_id: Option<&str>, snapshot: Option<ThreadSnapshot>) -> AppState {
    let mut state = AppState {
        scene: SceneMode::Workspace,
        local_date: LocalDate::new(2026, 12, 16, 0),
        startup_suppressed: true,
        projects: Some(Vec::new()),
        projects_status: LoadState::Ready,
        threads: Some(Vec::new()),
        threads_status: LoadState::Ready,
        selected_model: Some(ModelSelection::Provider(
            "opencode-go/deepseek-v4.1-flash".to_owned(),
        )),
        selection_seq: 1,
        selected_thread_id: selected_thread_id.map(str::to_owned),
        thread_selection_seq: u64::from(selected_thread_id.is_some()),
        snapshot_status: if snapshot.is_some() {
            LoadState::Ready
        } else {
            LoadState::Idle
        },
        selected_snapshot: snapshot,
        ..AppState::default()
    };
    let runtime = RuntimeState::with_transport_and_clock(
        Arc::new(CountingTransport::default()),
        Arc::new(FakeClock::new(0.0)),
    );
    state.runtime = runtime;
    state.runtime.connect(DEFAULT_SERVER_URL).unwrap();
    state
}

fn render(state: AppState, size: (f32, f32), dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .wheel_glide(false)
        .with_state(state)
        .headless_runtime(size, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    rt
}

fn render_with_on_ready(state: AppState, size: (f32, f32), dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(size, Env::new(dark, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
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

fn settle_frames(rt: &mut Runtime<AppState>, frames: usize) {
    for _ in 0..frames {
        rt.frame(1.0 / 60.0);
    }
    rt.settle_all();
    rt.frame(1.0 / 60.0);
}

fn focus_composer(rt: &mut Runtime<AppState>) {
    click_key(rt, COMPOSER_INPUT_KEY);
    let composer = rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox");
    assert!(
        composer.focused,
        "clicking the composer must focus its textbox, got {:?}",
        composer
    );
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    rt.key(KeyEvent {
        key: Key::Text(text.to_owned()),
        mods: Mods::default(),
    });
    rt.frame(0.0);
}

fn plain_enter(rt: &mut Runtime<AppState>) {
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(0.0);
}

fn shift_enter(rt: &mut Runtime<AppState>) {
    rt.key(KeyEvent {
        key: Key::Enter,
        mods: Mods::SHIFT,
    });
    rt.frame(0.0);
}

fn select_all_and_delete(rt: &mut Runtime<AppState>) {
    rt.key(KeyEvent {
        key: Key::Command('a'),
        mods: Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        },
    });
    rt.frame(0.0);
    rt.key(KeyEvent::from(Key::Backspace));
    rt.frame(0.0);
}

fn wait_for_saved(rt: &mut Runtime<AppState>, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        let store = &rt.state.draft_store;
        if store.latest_revision() > 0 && !store.is_saving() && store.last_error().is_none() {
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
            return;
        }
        if Instant::now() > deadline {
            panic!(
                "timed out waiting for {label}: latest={} acked={} error={:?}",
                rt.state.draft_store.latest_revision(),
                rt.state.draft_store.acked_revision(),
                rt.state.draft_store.last_error()
            );
        }
        std::thread::sleep(Duration::from_millis(5));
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
            "anvil-composer-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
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

fn attach_file_persistence(state: &mut AppState, temp: &TempDir) {
    state.attach_draft_repository(Arc::new(FileDraftRepository::new(temp.drafts_path())));
}

#[test]
fn draft_helpers_round_trip_compact_and_reject_corruption() {
    let temp = TempDir::new("helpers");
    let dirs = AppDirs::rooted(temp.path.clone(), APP_DIR_ID);
    assert_eq!(
        drafts_path_for_dirs(&dirs),
        temp.path
            .join("data")
            .join(APP_DIR_ID)
            .join(DRAFTS_FILE_NAME)
    );

    let compacted = compact_drafts([
        (
            "keep".to_owned(),
            " value \nwith\ttabs\\and unicode 日本語".to_owned(),
        ),
        ("empty".to_owned(), String::new()),
        ("spaces".to_owned(), "   \n\t ".to_owned()),
        (String::new(), "dropped".to_owned()),
    ]);
    assert_eq!(compacted.len(), 1);
    assert!(compacted.contains_key("keep"));

    let encoded = encode_drafts(&compacted);
    assert!(encoded.starts_with("ANVIL-DRAFTS-V1\n"));
    assert_eq!(decode_drafts(&encoded), compacted);

    for corrupt in [
        "",
        "{not json",
        "ANVIL-DRAFTS-V1\nmissing-tab",
        "ANVIL-DRAFTS-V1\nkey\tbad\\",
        "ANVIL-DRAFTS-V1\nkey\tvalue\textra",
        "ANVIL-DRAFTS-V1\n\tvalue",
        "OTHER\nkey\tvalue",
    ] {
        assert!(
            decode_drafts(corrupt).is_empty(),
            "corrupt payload must decode empty: {corrupt:?}"
        );
    }

    let mut drafts = DraftMap::from([("a".to_owned(), "sent text".to_owned())]);
    assert!(!clear_sent_draft(&mut drafts, "a", "different"));
    assert_eq!(drafts.get("a").map(String::as_str), Some("sent text"));
    assert!(clear_sent_draft(&mut drafts, "a", "  sent text  "));
    assert!(drafts.is_empty());
    assert!(!clear_sent_draft(&mut drafts, "missing", "sent text"));
}

#[test]
fn keyboard_ime_multiline_and_empty_input_paths_emit_single_intent() {
    // Keyboard, Shift+Enter newline, empty input and Verify/selected settings.
    let mut rt = render(base_state(None, None), DEFAULT_WINDOW_SIZE, false);
    assert!(has_key(&rt, COMPOSER_INPUT_KEY));
    assert!(has_key(&rt, COMPOSER_REGION_KEY));
    assert!(has_key(&rt, COMPOSER_VERIFY_KEY));
    assert!(has_key(&rt, COMPOSER_SEND_KEY));
    assert!(has_key(&rt, COMPOSER_NOTE_KEY));
    assert!(
        find_by_key(&rt, COMPOSER_SEND_KEY).disabled,
        "empty composer must disable Send"
    );
    assert!(
        all_text(&rt).contains("Enter to send · Shift+Enter for a new line"),
        "{}",
        all_text(&rt)
    );

    focus_composer(&mut rt);

    // Empty and whitespace-only input emit no intent.
    plain_enter(&mut rt);
    type_text(&mut rt, "   ");
    plain_enter(&mut rt);
    assert!(
        rt.state.last_submit_intent.is_none(),
        "empty input must not emit an intent"
    );
    assert!(rt.state.submit_intents.is_empty());
    select_all_and_delete(&mut rt);
    assert_eq!(rt.state.draft.text, "");

    // Starter prompt honors focus and populates the draft.
    click_key(&mut rt, &starter_prompt_key(1));
    assert_eq!(rt.state.draft.text, STARTER_PROMPTS[1].prompt);
    assert!(
        rt.find_by_role("textbox", "Message composer")
            .expect("composer")
            .focused,
        "starter prompt must focus the composer"
    );
    select_all_and_delete(&mut rt);
    assert_eq!(rt.state.draft.text, "");

    focus_composer(&mut rt);
    type_text(&mut rt, "First line");
    shift_enter(&mut rt);
    assert_eq!(rt.state.draft.text, "First line\n");
    assert!(rt.state.last_submit_intent.is_none());
    type_text(&mut rt, "Second line");
    assert_eq!(rt.state.draft.text, "First line\nSecond line");

    // Keyboard activation toggles Verify and exposes state in text and description.
    click_key(&mut rt, COMPOSER_VERIFY_KEY);
    assert!(rt.state.verify);
    let verify = find_by_key(&rt, COMPOSER_VERIFY_KEY);
    assert_eq!(verify.label.as_deref(), Some("Turn verification off"));
    assert!(
        verify
            .description
            .as_deref()
            .unwrap_or_default()
            .contains("Fact-check pass on"),
        "{verify:?}"
    );
    assert!(all_text(&rt).contains("Verify: On"));

    // Plain Enter emits exactly one intent with selected settings; held repeat does not duplicate.
    focus_composer(&mut rt);
    plain_enter(&mut rt);
    assert!(rt.state.submit_intents.is_empty());
    let intent = rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("submitted intent")
        .clone();
    let first_submit_id = intent.submit_id;
    assert_eq!(intent.prompt, "First line\nSecond line");
    assert_eq!(intent.model_id, "opencode-go/deepseek-v4.1-flash");
    assert!(intent.verify);
    assert_eq!(intent.thread_id, None);
    assert_eq!(intent.project_id, None);
    assert_eq!(intent.server_origin, DEFAULT_SERVER_URL);
    assert_eq!(intent.draft_key, rt.state.draft_key());
    assert_eq!(rt.state.draft.text, "First line\nSecond line");

    rt.repeat_key(KeyEvent::from(Key::Enter));
    rt.frame(0.0);
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(first_submit_id),
        "key repeat must not emit another intent"
    );
    plain_enter(&mut rt);
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(first_submit_id),
        "duplicate submit while pending must not emit another intent"
    );

    // IME preedit guards Enter and Shift+Enter; commit updates text and Enter then submits.
    let mut rt_ime = render(base_state(None, None), DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt_ime);
    type_text(&mut rt_ime, "Hello");
    rt_ime.ime(Ime::Preedit(
        "かん".into(),
        Some((0, "かん".len())),
        Vec::new(),
    ));
    rt_ime.frame(0.0);
    assert!(rt_ime.state.draft.is_composing());
    assert!(!rt_ime.state.can_submit_composer());
    plain_enter(&mut rt_ime);
    shift_enter(&mut rt_ime);
    assert_eq!(rt_ime.state.draft.text, "Hello");
    assert!(rt_ime.state.draft.is_composing());
    assert!(rt_ime.state.last_submit_intent.is_none());
    rt_ime.ime(Ime::Commit("漢字".into()));
    rt_ime.frame(0.0);
    assert!(!rt_ime.state.draft.is_composing());
    assert_eq!(rt_ime.state.draft.text, "Hello漢字");
    assert!(rt_ime.state.last_submit_intent.is_none());
    plain_enter(&mut rt_ime);
    let ime_intent = rt_ime
        .state
        .last_submit_intent
        .as_ref()
        .expect("IME commit intent");
    assert_eq!(ime_intent.prompt, "Hello漢字");
    assert!(!ime_intent.verify);
    assert!(rt_ime.state.submit_intents.is_empty());
}

#[test]
fn saving_draft_status_does_not_shift_composer_hint() {
    let repo = Arc::new(GatedRepository::default());
    let (started, release) = repo.gate();
    let mut state = base_state(None, None);
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    settle_frames(&mut rt, 2);

    let baseline = find_by_key(&rt, COMPOSER_NOTE_KEY);
    assert_eq!(
        baseline.text.as_deref(),
        Some("Enter to send · Shift+Enter for a new line")
    );
    assert!(!has_key(&rt, COMPOSER_SAVE_STATUS_KEY));

    type_text(&mut rt, "typing");
    assert!(
        wait_gate_started(&started, Duration::from_secs(5)),
        "draft save must be in flight"
    );
    settle_frames(&mut rt, 2);
    assert!(rt.state.draft_store.is_saving());

    let during = find_by_key(&rt, COMPOSER_NOTE_KEY);
    let saving = find_by_key(&rt, COMPOSER_SAVE_STATUS_KEY);
    let send = find_by_key(&rt, COMPOSER_SEND_KEY);
    assert_eq!(
        during.text.as_deref(),
        Some("Enter to send · Shift+Enter for a new line"),
        "saving status must not replace the hint text"
    );
    assert_eq!(
        during.rect[0], baseline.rect[0],
        "hint must stay anchored while a draft save is in flight"
    );
    assert_eq!(saving.text.as_deref(), Some("Saving draft…"));
    assert_eq!(saving.role, "status");
    assert!(
        saving.rect[2] > 0.0 && saving.rect[3] > 0.0,
        "saving status must be visible: {:?}",
        saving.rect
    );
    assert!(
        saving.rect[0] + saving.rect[2] <= send.rect[0] + 0.5,
        "saving status must fit before Send: saving={:?} send={:?}",
        saving.rect,
        send.rect
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "saving status overflowed the composer: {:?}",
        rt.overflow_warnings()
    );

    release_gate(&release);
    wait_until(&mut rt, "draft save completes", |rt| {
        !rt.state.draft_store.is_saving()
    });
    settle_frames(&mut rt, 2);
    assert!(!has_key(&rt, COMPOSER_SAVE_STATUS_KEY));
    let restored = find_by_key(&rt, COMPOSER_NOTE_KEY);
    assert_eq!(
        restored.text.as_deref(),
        Some("Enter to send · Shift+Enter for a new line")
    );
    assert_eq!(restored.rect[0], baseline.rect[0]);
}

#[test]
fn multiline_draft_saves_off_thread_and_restores_on_relaunch_with_compaction() {
    let temp = TempDir::new("relaunch");
    let mut state = base_state(
        Some("thread-relaunch"),
        Some(snapshot_for("thread-relaunch", "Relaunch")),
    );
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    let key = rt.state.draft_key();

    focus_composer(&mut rt);
    type_text(&mut rt, "Line one");
    shift_enter(&mut rt);
    type_text(&mut rt, "Line two");
    wait_for_saved(&mut rt, "multiline draft");
    assert_eq!(
        find_by_key(&rt, COMPOSER_NOTE_KEY).text.as_deref(),
        Some("Enter to send · Shift+Enter for a new line")
    );

    let on_disk = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        on_disk.get(&key).map(String::as_str),
        Some("Line one\nLine two")
    );

    // Clearing removes the entry instead of persisting an empty value.
    select_all_and_delete(&mut rt);
    assert_eq!(rt.state.draft.text, "");
    wait_for_saved(&mut rt, "empty draft removal");
    assert!(load_drafts_file(&temp.drafts_path()).is_empty());
    let raw = std::fs::read_to_string(temp.drafts_path()).expect("drafts file");
    assert_eq!(raw, "ANVIL-DRAFTS-V1\n");
    assert!(!raw.contains(&key));

    // Save a fresh multiline draft for relaunch.
    type_text(&mut rt, "Persisted first line");
    shift_enter(&mut rt);
    type_text(&mut rt, "Persisted second line");
    wait_for_saved(&mut rt, "relaunch draft");
    drop(rt);

    // Relaunch: a fresh state loading the same app data path restores the exact text.
    let mut relaunched = base_state(
        Some("thread-relaunch"),
        Some(snapshot_for("thread-relaunch", "Relaunch")),
    );
    attach_file_persistence(&mut relaunched, &temp);
    assert_eq!(
        relaunched.draft.text,
        "Persisted first line\nPersisted second line"
    );
    let rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    assert_eq!(
        rt2.state.draft.text,
        "Persisted first line\nPersisted second line"
    );
    assert_eq!(
        rt2.state.scoped_drafts.get(&key).map(String::as_str),
        Some("Persisted first line\nPersisted second line")
    );
}

#[test]
fn corrupt_drafts_file_is_ignored_and_replaced_by_next_save() {
    let temp = TempDir::new("corrupt");
    let path = temp.drafts_path();
    std::fs::create_dir_all(path.parent().unwrap()).expect("create parent");
    std::fs::write(&path, "ANVIL-DRAFTS-V1\nbroken\\").expect("write corrupt file");

    let mut state = base_state(None, None);
    attach_file_persistence(&mut state, &temp);
    assert!(state.draft_store.has_repository());
    assert!(state.scoped_drafts.is_empty());
    assert_eq!(state.draft.text, "");
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    type_text(&mut rt, "Recovered after corrupt file");
    wait_for_saved(&mut rt, "recovered draft");
    let reloaded = load_drafts_file(&path);
    assert_eq!(
        reloaded.get(&rt.state.draft_key()).map(String::as_str),
        Some("Recovered after corrupt file")
    );

    // Non-UTF8 garbage is also handled as corrupt rather than failing startup.
    std::fs::write(&path, [0xff, 0xfe, 0xfd]).expect("write binary garbage");
    assert!(load_drafts_file(&path).is_empty());
}

#[test]
fn projects_threads_and_servers_stay_isolated_across_relaunch() {
    let temp = TempDir::new("scopes");
    let mut state = base_state(None, None);
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);

    // New chat scope with all projects.
    focus_composer(&mut rt);
    type_text(&mut rt, "All projects new chat");
    wait_for_saved(&mut rt, "all-project draft");

    // Project 1 new chat.
    rt.update(|state, _tx| {
        state.select_project(Some("project-1".to_owned()));
    });
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "");
    focus_composer(&mut rt);
    type_text(&mut rt, "Project one draft");
    wait_for_saved(&mut rt, "project one draft");

    // Project 2 new chat keeps its own key.
    rt.update(|state, _tx| {
        state.select_project(Some("project-2".to_owned()));
    });
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "");
    focus_composer(&mut rt);
    type_text(&mut rt, "Project two draft");
    wait_for_saved(&mut rt, "project two draft");

    // Per-thread drafts are isolated from each other and from project new chats.
    rt.update(|state, _tx| {
        state.select_thread("thread-a");
    });
    settle_frames(&mut rt, 4);
    rt.update(|state, _tx| {
        state.selected_snapshot = Some(snapshot_for("thread-a", "Thread A"));
        state.snapshot_status = LoadState::Ready;
    });
    assert_eq!(rt.state.draft.text, "");
    focus_composer(&mut rt);
    type_text(&mut rt, "Thread A draft");
    wait_for_saved(&mut rt, "thread A draft");

    rt.update(|state, _tx| {
        state.select_thread("thread-b");
    });
    settle_frames(&mut rt, 4);
    rt.update(|state, _tx| {
        state.selected_snapshot = Some(snapshot_for("thread-b", "Thread B"));
        state.snapshot_status = LoadState::Ready;
    });
    assert_eq!(rt.state.draft.text, "");
    focus_composer(&mut rt);
    type_text(&mut rt, "Thread B draft");
    wait_for_saved(&mut rt, "thread B draft");

    // Switching back restores each scope from memory without leaking another scope's text.
    rt.update(|state, _tx| {
        state.select_thread("thread-a");
    });
    settle_frames(&mut rt, 4);
    rt.update(|state, _tx| {
        state.selected_snapshot = Some(snapshot_for("thread-a", "Thread A"));
        state.snapshot_status = LoadState::Ready;
    });
    assert_eq!(rt.state.draft.text, "Thread A draft");

    rt.update(|state, _tx| {
        state.select_project(Some("project-1".to_owned()));
        state.start_new_chat();
    });
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft.text, "Project one draft");

    let key_all = format!("{DEFAULT_SERVER_URL}|new:all");
    let key_p1 = format!("{DEFAULT_SERVER_URL}|new:project-1");
    let key_p2 = format!("{DEFAULT_SERVER_URL}|new:project-2");
    let key_a = format!("{DEFAULT_SERVER_URL}|thread:thread-a");
    let key_b = format!("{DEFAULT_SERVER_URL}|thread:thread-b");
    let saved = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        saved.get(&key_all).map(String::as_str),
        Some("All projects new chat")
    );
    assert_eq!(
        saved.get(&key_p1).map(String::as_str),
        Some("Project one draft")
    );
    assert_eq!(
        saved.get(&key_p2).map(String::as_str),
        Some("Project two draft")
    );
    assert_eq!(
        saved.get(&key_a).map(String::as_str),
        Some("Thread A draft")
    );
    assert_eq!(
        saved.get(&key_b).map(String::as_str),
        Some("Thread B draft")
    );
    drop(rt);

    // Relaunch restores every project/thread draft in its own scope.
    let mut relaunched = base_state(None, None);
    attach_file_persistence(&mut relaunched, &temp);
    assert_eq!(relaunched.draft.text, "All projects new chat");
    let mut rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    rt2.update(|state, _tx| {
        state.select_project(Some("project-1".to_owned()));
    });
    settle_frames(&mut rt2, 3);
    assert_eq!(rt2.state.draft.text, "Project one draft");
    rt2.update(|state, _tx| {
        state.select_project(Some("project-2".to_owned()));
    });
    settle_frames(&mut rt2, 3);
    assert_eq!(rt2.state.draft.text, "Project two draft");
    rt2.update(|state, _tx| {
        state.select_thread("thread-b");
    });
    settle_frames(&mut rt2, 4);
    rt2.update(|state, _tx| {
        state.selected_snapshot = Some(snapshot_for("thread-b", "Thread B"));
        state.snapshot_status = LoadState::Ready;
    });
    assert_eq!(rt2.state.draft.text, "Thread B draft");
    rt2.update(|state, _tx| {
        state.select_thread("thread-a");
    });
    settle_frames(&mut rt2, 4);
    rt2.update(|state, _tx| {
        state.selected_snapshot = Some(snapshot_for("thread-a", "Thread A"));
        state.snapshot_status = LoadState::Ready;
    });
    assert_eq!(rt2.state.draft.text, "Thread A draft");
    drop(rt2);

    // A different server origin never sees drafts from the first server.
    let mut other_server = base_state(None, None);
    other_server
        .runtime
        .connect("http://127.0.0.1:4111")
        .unwrap();
    attach_file_persistence(&mut other_server, &temp);
    assert_eq!(other_server.draft.text, "");
    assert!(
        !other_server
            .scoped_drafts
            .contains_key("http://127.0.0.1:4111|new:all")
    );
    let mut rt3 = render(other_server, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt3);
    type_text(&mut rt3, "Other server draft");
    wait_for_saved(&mut rt3, "other server draft");
    let saved_after = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        saved_after
            .get("http://127.0.0.1:4111|new:all")
            .map(String::as_str),
        Some("Other server draft")
    );
    assert_eq!(
        saved_after.get(&key_all).map(String::as_str),
        Some("All projects new chat")
    );
}

#[test]
fn incognito_drafts_stay_in_memory_and_remove_persisted_copies() {
    let temp = TempDir::new("incognito");
    let mut state = base_state(None, None);
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    let incognito_key = rt.state.draft_key();

    focus_composer(&mut rt);
    type_text(&mut rt, "Stored before incognito");
    wait_for_saved(&mut rt, "pre-incognito draft");
    assert!(load_drafts_file(&temp.drafts_path()).contains_key(&incognito_key));

    // Enabling incognito removes the previously saved copy but keeps in-memory text.
    rt.update(|state, _tx| {
        assert!(state.set_draft_incognito(true));
    });
    settle_frames(&mut rt, 2);
    wait_for_saved(&mut rt, "incognito removal");
    assert_eq!(rt.state.draft.text, "Stored before incognito");
    assert!(rt.state.is_draft_incognito());
    assert!(!load_drafts_file(&temp.drafts_path()).contains_key(&incognito_key));
    assert!(
        all_text(&rt).contains("Incognito draft · kept in memory only"),
        "{}",
        all_text(&rt)
    );

    // Further typing in incognito schedules no write and never reaches disk.
    let revision_before = rt.state.draft_store.latest_revision();
    assert!(
        rt.find_by_role("textbox", "Message composer")
            .expect("composer")
            .focused,
        "composer should keep focus while toggling incognito from state"
    );
    type_text(&mut rt, " plus secret");
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "Stored before incognito plus secret");
    assert_eq!(
        rt.state.draft_store.latest_revision(),
        revision_before,
        "incognito edits must not queue persistence writes"
    );
    let raw = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
    assert!(
        !raw.contains("secret"),
        "incognito text leaked to disk: {raw}"
    );
    assert!(
        !raw.contains("incognito"),
        "incognito text leaked to disk: {raw}"
    );

    // A normal project draft still persists alongside the incognito session.
    rt.update(|state, _tx| {
        state.select_project(Some("project-1".to_owned()));
    });
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "");
    focus_composer(&mut rt);
    type_text(&mut rt, "Normal project one");
    wait_for_saved(&mut rt, "normal project draft");
    let saved = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        saved
            .get(&format!("{DEFAULT_SERVER_URL}|new:project-1"))
            .map(String::as_str),
        Some("Normal project one")
    );
    assert!(!saved.contains_key(&incognito_key));
    drop(rt);

    // Relaunch keeps normal drafts but has no incognito draft.
    let mut relaunched = base_state(None, None);
    attach_file_persistence(&mut relaunched, &temp);
    assert_eq!(relaunched.draft.text, "");
    assert_eq!(relaunched.scoped_drafts.len(), 1);
    let mut rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    rt2.update(|state, _tx| {
        state.select_project(Some("project-1".to_owned()));
    });
    settle_frames(&mut rt2, 3);
    assert_eq!(rt2.state.draft.text, "Normal project one");
}

#[test]
fn stale_draft_acks_are_ignored_and_newer_edits_survive_in_flight_saves() {
    // Deterministic acknowledgement revisions without running poll.
    let mut state = base_state(None, None);
    let repo = Arc::new(RecordingRepository::default());
    state.attach_draft_repository(repo);
    state.set_draft_text("first");
    assert_eq!(state.draft_store.latest_revision(), 1);
    state.set_draft_text("first then second");
    assert_eq!(state.draft_store.latest_revision(), 2);

    assert!(!state.apply_draft_ack(DraftAck {
        revision: 1,
        result: Err("stale failure".to_owned()),
    }));
    assert_eq!(state.draft_store.last_error(), None);
    assert_eq!(state.draft_store.acked_revision(), 0);
    assert!(!state.apply_draft_ack(DraftAck {
        revision: 1,
        result: Ok(()),
    }));
    assert_eq!(state.draft_store.acked_revision(), 1);
    assert!(state.draft_store.is_saving());
    assert!(state.apply_draft_ack(DraftAck {
        revision: 2,
        result: Ok(()),
    }));
    assert_eq!(state.draft_store.acked_revision(), 2);
    assert!(!state.draft_store.is_saving());
    assert!(!state.apply_draft_ack(DraftAck {
        revision: 2,
        result: Ok(()),
    }));
    assert!(!state.apply_draft_ack(DraftAck {
        revision: 1,
        result: Err("stale failure".to_owned()),
    }));
    assert_eq!(state.draft_store.last_error(), None);
    assert_eq!(state.draft_store.acked_revision(), 2);
    assert_eq!(state.draft.text, "first then second");

    // Runtime-level gated saves: a newer edit made while a save is in flight must survive and
    // end up on disk after the newer save is acknowledged.
    let repo = Arc::new(GatedRepository::default());
    let (first_started, first_release) = repo.gate();
    let (second_started, second_release) = repo.gate();
    let mut state = base_state(None, None);
    state.attach_draft_repository(repo.clone());
    let main_thread = std::thread::current().id();
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);

    type_text(&mut rt, "first");
    assert!(
        wait_gate_started(&first_started, Duration::from_secs(5)),
        "first save must start off-thread"
    );
    assert_eq!(rt.state.draft_store.latest_revision(), 1);
    assert!(rt.state.draft_store.is_saving());

    // Edit again while revision 1 is blocked in the repository.
    type_text(&mut rt, " second");
    assert_eq!(rt.state.draft_store.latest_revision(), 2);
    assert_eq!(rt.state.draft.text, "first second");

    release_gate(&first_release);
    wait_until(&mut rt, "first save ack while second pending", |rt| {
        rt.state.draft_store.acked_revision() == 1
    });
    assert!(rt.state.draft_store.is_saving());
    assert_eq!(rt.state.draft.text, "first second");
    assert_eq!(
        repo.saved().get(&rt.state.draft_key()).map(String::as_str),
        Some("first")
    );

    assert!(
        wait_gate_started(&second_started, Duration::from_secs(5)),
        "second save must start after first finishes"
    );
    release_gate(&second_release);
    wait_until(&mut rt, "second save ack", |rt| {
        rt.state.draft_store.acked_revision() == 2
    });
    assert!(!rt.state.draft_store.is_saving());
    assert_eq!(rt.state.draft.text, "first second");
    assert_eq!(
        repo.saved().get(&rt.state.draft_key()).map(String::as_str),
        Some("first second")
    );
    assert_eq!(rt.state.draft_store.last_error(), None);
    let threads = repo.save_threads();
    assert_eq!(threads.len(), 2);
    assert!(
        threads.iter().all(|thread| *thread != main_thread),
        "draft saves must run off the UI thread: {threads:?}"
    );
}

#[test]
fn submission_acknowledgement_preserves_newer_edits_and_blocks_duplicates() {
    let temp = TempDir::new("submit-ack");
    let mut state = base_state(None, None);
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);

    type_text(&mut rt, "Send this");
    wait_for_saved(&mut rt, "pre-submit draft");
    plain_enter(&mut rt);
    assert!(rt.state.submit_intents.is_empty());
    let first_id = rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("first intent")
        .submit_id;
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some("Send this")
    );

    // Newer edit while submission is in flight; duplicate submit is rejected before any ack.
    type_text(&mut rt, " plus edit");
    wait_for_saved(&mut rt, "edit during submission");
    assert_eq!(rt.state.draft.text, "Send this plus edit");
    assert!(load_drafts_file(&temp.drafts_path()).contains_key(&rt.state.draft_key()));
    plain_enter(&mut rt);
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(first_id)
    );
    assert_eq!(rt.state.pending_submissions.len(), 1);
    assert!(rt.state.submit_intents.is_empty());

    // The accepted acknowledgement retires the original pending submission but cannot clear
    // the newer edit because its text no longer matches the sent prompt.
    rt.update(|state, _tx| {
        assert!(!state.acknowledge_submission(first_id));
    });
    assert_eq!(rt.state.draft.text, "Send this plus edit");
    assert!(rt.state.pending_submissions.is_empty());

    // After that acceptance a fresh submit of the newer edited draft is allowed.
    plain_enter(&mut rt);
    assert!(rt.state.submit_intents.is_empty());
    let second_id = rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("second intent")
        .submit_id;
    assert_ne!(second_id, first_id);
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some("Send this plus edit")
    );

    // Stale ack for the first submit cannot clear the second pending submission.
    rt.update(|state, _tx| {
        assert!(!state.acknowledge_submission(first_id));
    });
    assert_eq!(rt.state.pending_submissions.len(), 1);

    // The matching latest acknowledgement clears only the unchanged sent text and disk entry.
    rt.update(|state, _tx| {
        assert!(state.acknowledge_submission(second_id));
    });
    wait_for_saved(&mut rt, "cleared after accepted submit");
    assert_eq!(rt.state.draft.text, "");
    assert!(rt.state.pending_submissions.is_empty());
    assert!(!load_drafts_file(&temp.drafts_path()).contains_key(&rt.state.draft_key()));

    // Duplicate acknowledgement is stale and cannot clear a newer draft.
    focus_composer(&mut rt);
    type_text(&mut rt, "Brand new draft");
    rt.update(|state, _tx| {
        assert!(!state.acknowledge_submission(second_id));
    });
    assert_eq!(rt.state.draft.text, "Brand new draft");

    // Acknowledgement still clears an inactive scope when its text is unchanged.
    plain_enter(&mut rt);
    let third_id = rt
        .state
        .last_submit_intent
        .as_ref()
        .expect("third intent")
        .submit_id;
    assert_ne!(third_id, second_id);
    rt.update(|state, _tx| {
        state.select_project(Some("project-2".to_owned()));
    });
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "");
    rt.update(|state, _tx| {
        assert!(state.acknowledge_submission(third_id));
    });
    assert_eq!(
        rt.state
            .scoped_drafts
            .get(&format!("{DEFAULT_SERVER_URL}|new:all")),
        None
    );
}
#[test]
fn immediate_runtime_drop_flushes_latest_draft_to_disk() {
    let temp = TempDir::new("immediate-shutdown");
    let key = format!("{DEFAULT_SERVER_URL}|new:all");
    let mut state = base_state(None, None);
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    type_text(&mut rt, "Saved by shutdown flush");
    drop(rt);
    let saved = load_drafts_file(&temp.drafts_path());
    assert_eq!(
        saved.get(&key).map(String::as_str),
        Some("Saved by shutdown flush")
    );
}

#[test]
fn coalesced_saves_and_shutdown_flush_write_only_latest_snapshot() {
    let repo = Arc::new(GatedRepository::default());
    let (started, release) = repo.gate();
    let mut state = base_state(None, None);
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    let key = rt.state.draft_key();
    type_text(&mut rt, "draft 0");
    assert!(
        wait_gate_started(&started, Duration::from_secs(5)),
        "first save must be blocked off-thread"
    );
    for index in 1..=10 {
        rt.update(|state, _tx| {
            state.set_draft_text(format!("draft {index}"));
        });
    }
    assert!(rt.state.draft_store.latest_revision() >= 11);
    let controller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(35));
        release_gate(&release);
    });
    drop(rt);
    controller.join().expect("release save gate");
    let saved = repo.saved();
    assert_eq!(
        saved.get(&key).map(String::as_str),
        Some("draft 10"),
        "shutdown must flush the latest coalesced snapshot"
    );
    assert_eq!(repo.save_threads().len(), 2, "intermediate edits coalesce");
}

fn thread_with_mode(id: &str, title: &str, mode: ThreadMemoryMode) -> ThreadSummary {
    let mut summary = thread(id, title);
    summary.memory_mode = mode;
    summary
}

#[test]
fn entering_known_incognito_threads_preserves_each_outgoing_draft() {
    for source in [None, Some("normal")] {
        let temp = TempDir::new("private-switch");
        let setup = || {
            let mut state = base_state(source, source.map(|id| snapshot_for(id, "Normal")));
            state.threads = Some(vec![
                thread("normal", "Normal"),
                thread_with_mode("a", "A", ThreadMemoryMode::Incognito),
                thread_with_mode("b", "B", ThreadMemoryMode::Incognito),
            ]);
            attach_file_persistence(&mut state, &temp);
            state
        };
        let mut rt = render(setup(), DEFAULT_WINDOW_SIZE, false);
        let original = rt.state.draft_key();
        focus_composer(&mut rt);
        type_text(&mut rt, "Keep this draft");
        wait_for_saved(&mut rt, "outgoing draft");
        let revision = rt.state.draft_store.latest_revision();
        rt.update(|state, _| {
            state.select_thread("a");
            assert!(state.is_draft_incognito());
            assert!(state.draft.text.is_empty());
            state.set_draft_text("Secret A");
            state.select_thread("b");
            assert!(state.is_draft_incognito());
            assert!(state.draft.text.is_empty());
            state.set_draft_text("Secret B");
            state.select_thread("a");
            assert_eq!(state.draft.text, "Secret A");
            state.select_thread("b");
            assert_eq!(state.draft.text, "Secret B");
        });
        settle_frames(&mut rt, 4);
        assert_eq!(rt.state.draft_store.latest_revision(), revision);
        drop(rt);
        let saved = load_drafts_file(&temp.drafts_path());
        assert_eq!(saved.len(), 1);
        assert_eq!(saved[&original], "Keep this draft");
        let mut relaunched = setup();
        assert_eq!(relaunched.draft.text, "Keep this draft");
        for id in ["a", "b"] {
            relaunched.select_thread(id);
            assert!(relaunched.draft.text.is_empty());
        }
    }
}

#[test]
fn incognito_thread_metadata_keeps_drafts_memory_only_and_cleans_disk_copies() {
    let temp = TempDir::new("incognito-metadata");
    let incognito_key = format!("{DEFAULT_SERVER_URL}|thread:thread-incognito");
    let normal_key = format!("{DEFAULT_SERVER_URL}|thread:thread-normal");
    let snapshot_key = format!("{DEFAULT_SERVER_URL}|thread:thread-snapshot");
    save_drafts_file(
        &temp.drafts_path(),
        &DraftMap::from([
            (incognito_key.clone(), "Leaked incognito draft".to_owned()),
            (normal_key.clone(), "Normal saved draft".to_owned()),
            (snapshot_key.clone(), "Leaked snapshot draft".to_owned()),
        ]),
    )
    .unwrap();

    let mut incognito = thread_with_mode(
        "thread-incognito",
        "Incognito thread",
        ThreadMemoryMode::Incognito,
    );
    incognito.id = "thread-incognito".to_owned();
    let normal = thread("thread-normal", "Normal thread");

    let mut state = base_state(None, None);
    state.threads = Some(vec![incognito.clone(), normal.clone()]);
    attach_file_persistence(&mut state, &temp);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-incognito"));
    });
    settle_frames(&mut rt, 4);
    wait_for_saved(&mut rt, "incognito metadata cleanup");
    assert_eq!(rt.state.draft.text, "");
    assert!(rt.state.is_draft_incognito());
    let saved = load_drafts_file(&temp.drafts_path());
    assert!(!saved.contains_key(&incognito_key));
    assert_eq!(
        saved.get(&normal_key).map(String::as_str),
        Some("Normal saved draft")
    );

    // Typing in an incognito thread never queues another persistence revision.
    let revision_before = rt.state.draft_store.latest_revision();
    focus_composer(&mut rt);
    type_text(&mut rt, "Secret incognito session draft");
    settle_frames(&mut rt, 3);
    assert_eq!(rt.state.draft.text, "Secret incognito session draft");
    assert_eq!(rt.state.draft_store.latest_revision(), revision_before);
    let raw = std::fs::read_to_string(temp.drafts_path()).unwrap_or_default();
    assert!(!raw.contains("Secret incognito"), "{raw}");

    // Navigation keeps the incognito draft in memory during the session and restores the
    // normal thread's persisted draft from its own scope.
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-normal"));
    });
    settle_frames(&mut rt, 4);
    assert!(!rt.state.is_draft_incognito());
    assert_eq!(rt.state.draft.text, "Normal saved draft");
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-incognito"));
    });
    settle_frames(&mut rt, 4);
    assert!(rt.state.is_draft_incognito());
    assert_eq!(rt.state.draft.text, "Secret incognito session draft");
    drop(rt);

    // Relaunch with the same server metadata never restores the incognito draft.
    let mut relaunched = base_state(None, None);
    relaunched.threads = Some(vec![incognito, normal]);
    attach_file_persistence(&mut relaunched, &temp);
    let mut rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    rt2.update(|state, _tx| {
        assert!(state.select_thread("thread-incognito"));
    });
    settle_frames(&mut rt2, 4);
    assert!(rt2.state.is_draft_incognito());
    assert_eq!(rt2.state.draft.text, "");
    let saved = load_drafts_file(&temp.drafts_path());
    assert!(!saved.contains_key(&incognito_key));
    assert_eq!(
        saved.get(&normal_key).map(String::as_str),
        Some("Normal saved draft")
    );

    // Snapshot metadata arriving during snapshot loading also removes a persisted copy.
    let mut snap_state = base_state(None, None);
    attach_file_persistence(&mut snap_state, &temp);
    snap_state.selected_thread_id = Some("thread-snapshot".to_owned());
    snap_state.thread_selection_seq = 1;
    snap_state.snapshot_status = LoadState::Loading;
    let request = snap_state.runtime.reserve_request().unwrap();
    snap_state.pending_requests.insert(
        request,
        PendingRequest {
            kind: ResourceKind::ThreadSnapshot,
            selection_seq: snap_state.selection_seq,
            thread_id: Some("thread-snapshot".to_owned()),
            snapshot_token: 1,
            dispatch_order: snap_state.next_state_order,
        },
    );
    let snapshot = ThreadSnapshot {
        thread: thread_with_mode(
            "thread-snapshot",
            "Snapshot incognito",
            ThreadMemoryMode::Incognito,
        ),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    assert!(snap_state.apply(BackendMsg {
        generation: snap_state.runtime.generation(),
        request_id: request,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(snapshot))),
    }));
    assert!(snap_state.is_draft_incognito());
    assert!(!snap_state.scoped_drafts.contains_key(&snapshot_key));
    let mut rt_snap = render(snap_state, DEFAULT_WINDOW_SIZE, false);
    settle_frames(&mut rt_snap, 4);
    wait_for_saved(&mut rt_snap, "snapshot incognito cleanup");
    let saved = load_drafts_file(&temp.drafts_path());
    assert!(!saved.contains_key(&snapshot_key));
    assert_eq!(
        saved.get(&normal_key).map(String::as_str),
        Some("Normal saved draft")
    );
}

#[test]
fn scope_change_resets_text_edit_history_and_ime_even_with_identical_text() {
    let mut state = base_state(None, None);
    let project_key = format!("{DEFAULT_SERVER_URL}|new:project-1");
    state
        .scoped_drafts
        .insert(project_key, "Same text".to_owned());
    state.draft.replace_text("Same text");
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    type_text(&mut rt, "!");
    assert_eq!(rt.state.draft.text, "Same text!");
    assert!(rt.state.draft.has_history());
    rt.key(KeyEvent::from(Key::Backspace));
    rt.frame(0.0);
    rt.settle_all();
    assert_eq!(rt.state.draft.text, "Same text");
    assert!(rt.state.draft.has_history());

    rt.ime(Ime::Preedit(
        "かな".into(),
        Some((0, "かな".len())),
        Vec::new(),
    ));
    rt.frame(0.0);
    assert!(rt.state.draft.is_composing());

    rt.update(|state, _tx| {
        assert!(state.select_project(Some("project-1".to_owned())));
    });
    settle_frames(&mut rt, 2);
    assert_eq!(rt.state.draft.text, "Same text");
    assert!(
        !rt.state.draft.has_history(),
        "undo history must be reset on every scope change"
    );
    assert!(
        !rt.state.draft.is_composing(),
        "IME composition must be cancelled on every scope change"
    );
}

#[test]
fn shutdown_flushes_pending_save_and_slow_storage_coalesces_edits() {
    let repo = Arc::new(GatedRepository::default());
    let (started, release) = repo.gate();
    let mut state = base_state(None, None);
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    let key = rt.state.draft_key();
    focus_composer(&mut rt);
    type_text(&mut rt, "first");
    assert!(
        wait_gate_started(&started, Duration::from_secs(5)),
        "first save must start on the writer thread"
    );
    for index in 0..12 {
        rt.update(|state, _tx| {
            state.set_draft_text(format!("coalesced draft {index}"));
        });
    }
    assert_eq!(rt.state.draft.text, "coalesced draft 11");
    assert_eq!(rt.state.draft_store.latest_revision(), 13);
    let controller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(30));
        release_gate(&release);
    });
    drop(rt);
    controller.join().unwrap();
    let threads = repo.save_threads();
    assert_eq!(
        threads.len(),
        2,
        "twelve edits made while the writer was busy must coalesce into one pending save"
    );
    assert_eq!(
        repo.saved().get(&key).map(String::as_str),
        Some("coalesced draft 11"),
        "shutdown must flush the latest coalesced draft"
    );

    // Immediate drop after a fresh edit still flushes the latest pending map.
    let repo2 = Arc::new(GatedRepository::default());
    let (started2, release2) = repo2.gate();
    let mut state2 = base_state(None, None);
    state2.attach_draft_repository(repo2.clone());
    let mut rt2 = render(state2, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt2);
    type_text(&mut rt2, "shutdown draft");
    assert!(wait_gate_started(&started2, Duration::from_secs(5)));
    let controller2 = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(20));
        release_gate(&release2);
    });
    drop(rt2);
    controller2.join().unwrap();
    assert_eq!(
        repo2
            .saved()
            .get(&format!("{DEFAULT_SERVER_URL}|new:all"))
            .map(String::as_str),
        Some("shutdown draft")
    );
}

#[derive(Debug, Default)]
struct FlakyRepository {
    attempts: AtomicUsize,
    saved: Mutex<DraftMap>,
}

impl DraftRepository for FlakyRepository {
    fn load(&self) -> DraftMap {
        DraftMap::new()
    }

    fn save(&self, _revision: u64, drafts: &DraftMap) -> Result<(), String> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            return Err("transient disk failure".to_owned());
        }
        *self.saved.lock().unwrap_or_else(|error| error.into_inner()) = drafts.clone();
        Ok(())
    }
}

#[test]
#[allow(clippy::permissions_set_readonly_false)]
fn failed_save_is_retryable_and_oversized_or_failed_replacement_preserves_last_valid_file() {
    let temp = TempDir::new("failed-save");
    let repo = Arc::new(FlakyRepository::default());
    let mut state = base_state(None, None);
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    type_text(&mut rt, "Retry this draft");
    settle_frames(&mut rt, 4);
    wait_until(&mut rt, "first save failure", |rt| {
        rt.state
            .draft_store
            .last_error()
            .is_some_and(|error| error.contains("transient disk failure"))
    });
    assert_eq!(rt.state.draft.text, "Retry this draft");
    assert!(
        repo.saved
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty()
    );
    rt.update(|state, _tx| {
        assert!(
            state.sync_draft_persistence(),
            "same desired map must be retryable"
        );
    });
    wait_until(&mut rt, "retry save succeeds", |rt| {
        rt.state.draft_store.last_error().is_none()
            && rt.state.draft_store.acked_revision() == rt.state.draft_store.latest_revision()
    });
    assert_eq!(repo.attempts.load(Ordering::SeqCst), 2);
    assert_eq!(
        repo.saved
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&format!("{DEFAULT_SERVER_URL}|new:all"))
            .map(String::as_str),
        Some("Retry this draft")
    );

    // Oversized files are rejected before replacement and leave the last valid file readable.
    let path = temp.drafts_path();
    let valid = DraftMap::from([(
        format!("{DEFAULT_SERVER_URL}|new:all"),
        "valid old draft".to_owned(),
    )]);
    save_drafts_file(&path, &valid).unwrap();
    let oversized = DraftMap::from([(
        format!("{DEFAULT_SERVER_URL}|new:all"),
        "x".repeat(MAX_DRAFTS_FILE_BYTES as usize + 16),
    )]);
    let error = save_drafts_file(&path, &oversized).unwrap_err();
    assert!(error.contains("exceeds"), "{error}");
    assert_eq!(load_drafts_file(&path), valid);

    // A failed replacement keeps the previous valid file intact and can be retried.
    #[cfg(windows)]
    {
        let mut readonly = std::fs::metadata(&path).unwrap().permissions();
        readonly.set_readonly(true);
        std::fs::set_permissions(&path, readonly).unwrap();
        let replacement = DraftMap::from([(
            format!("{DEFAULT_SERVER_URL}|new:all"),
            "replacement draft".to_owned(),
        )]);
        assert!(
            save_drafts_file(&path, &replacement).is_err(),
            "readonly destination must reject replacement"
        );
        assert_eq!(load_drafts_file(&path), valid);
        let mut writable = std::fs::metadata(&path).unwrap().permissions();
        writable.set_readonly(false);
        std::fs::set_permissions(&path, writable).unwrap();
        save_drafts_file(&path, &replacement).unwrap();
        assert_eq!(load_drafts_file(&path), replacement);
    }
}

#[test]
fn repeated_submissions_consume_pending_intents_without_retention() {
    let state = base_state(None, None);
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    focus_composer(&mut rt);
    for index in 0..40 {
        type_text(&mut rt, &format!("repeated prompt {index}"));
        plain_enter(&mut rt);
        assert!(
            rt.state.submit_intents.is_empty(),
            "dispatched submit intent must be consumed"
        );
        let intent = rt
            .state
            .last_submit_intent
            .as_ref()
            .expect("emitted intent");
        assert_eq!(intent.prompt, format!("repeated prompt {index}"));
        assert_eq!(intent.submit_id, index + 1);
        assert_eq!(rt.state.pending_submissions.len(), 1);
        rt.update(|state, _tx| {
            assert!(state.acknowledge_submission(index + 1));
        });
        settle_frames(&mut rt, 1);
        assert_eq!(rt.state.draft.text, "");
        assert!(rt.state.pending_submissions.is_empty());
    }
    settle_frames(&mut rt, 2);
    assert!(rt.state.submit_intents.is_empty());
    assert_eq!(
        rt.state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.submit_id),
        Some(40)
    );
}

#[derive(Default)]
struct RecordingRepository {
    saves: Mutex<Vec<(u64, DraftMap)>>,
    saved: Mutex<DraftMap>,
    loads: AtomicUsize,
}

impl RecordingRepository {
    fn with_drafts(initial: DraftMap) -> Self {
        Self {
            saved: Mutex::new(initial),
            ..Self::default()
        }
    }

    fn current(&self) -> DraftMap {
        self.saved
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl std::fmt::Debug for RecordingRepository {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RecordingRepository")
            .field("saves", &self.saves.lock().unwrap().len())
            .field("loads", &self.loads.load(Ordering::SeqCst))
            .finish()
    }
}

impl DraftRepository for RecordingRepository {
    fn load(&self) -> DraftMap {
        self.loads.fetch_add(1, Ordering::SeqCst);
        self.current()
    }

    fn save(&self, revision: u64, drafts: &DraftMap) -> Result<(), String> {
        self.saves.lock().unwrap().push((revision, drafts.clone()));
        *self.saved.lock().unwrap_or_else(|error| error.into_inner()) = drafts.clone();
        Ok(())
    }
}

type GateFlag = Arc<(Mutex<bool>, Condvar)>;

struct Gate {
    started: GateFlag,
    release: GateFlag,
}

#[derive(Default)]
struct GatedRepository {
    gates: Mutex<VecDeque<Gate>>,
    saved: Mutex<DraftMap>,
    save_threads: Mutex<Vec<ThreadId>>,
}

impl std::fmt::Debug for GatedRepository {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatedRepository")
            .field("saved", &self.saved.lock().unwrap())
            .finish()
    }
}

impl GatedRepository {
    fn gate(&self) -> (GateFlag, GateFlag) {
        let gate = Gate {
            started: Arc::new((Mutex::new(false), Condvar::new())),
            release: Arc::new((Mutex::new(false), Condvar::new())),
        };
        let handles = (Arc::clone(&gate.started), Arc::clone(&gate.release));
        self.gates.lock().unwrap().push_back(gate);
        handles
    }

    fn saved(&self) -> DraftMap {
        self.saved.lock().unwrap().clone()
    }

    fn save_threads(&self) -> Vec<ThreadId> {
        self.save_threads.lock().unwrap().clone()
    }
}

impl DraftRepository for GatedRepository {
    fn load(&self) -> DraftMap {
        self.saved()
    }

    fn save(&self, _revision: u64, drafts: &DraftMap) -> Result<(), String> {
        self.save_threads
            .lock()
            .unwrap()
            .push(std::thread::current().id());
        let gate = self.gates.lock().unwrap().pop_front();
        if let Some(gate) = gate {
            {
                let (lock, condvar) = &*gate.started;
                *lock.lock().unwrap() = true;
                condvar.notify_all();
            }
            {
                let (lock, condvar) = &*gate.release;
                let guard = lock.lock().unwrap();
                let _ = condvar
                    .wait_timeout_while(guard, Duration::from_secs(10), |released| !*released)
                    .unwrap();
            }
        }
        *self.saved.lock().unwrap() = drafts.clone();
        Ok(())
    }
}

fn wait_gate_started(flag: &GateFlag, timeout: Duration) -> bool {
    let (lock, condvar) = &**flag;
    let guard = lock.lock().unwrap();
    let (guard, _) = condvar
        .wait_timeout_while(guard, timeout, |started| !*started)
        .unwrap();
    *guard
}

fn release_gate(flag: &GateFlag) {
    let (lock, condvar) = &**flag;
    *lock.lock().unwrap() = true;
    condvar.notify_all();
}

#[derive(Default)]
struct CountingTransport {
    calls: AtomicUsize,
}

impl CountingTransport {
    fn bump(&self) -> Result<(), ClientError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(ClientError::InvalidRequest {
            parameter: "transport",
            reason: "composer scene must not perform network calls",
        })
    }

    fn total_calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl std::fmt::Debug for CountingTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CountingTransport")
            .field("calls", &self.total_calls())
            .finish()
    }
}

impl Transport for CountingTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.bump()?;
        unreachable!()
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump()?;
        unreachable!()
    }

    fn list_projects(&self) -> Result<Vec<anvil_client::protocol::memory::Project>, ClientError> {
        self.bump()?;
        unreachable!()
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump()?;
        unreachable!()
    }

    fn get_thread_snapshot(&self, _thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        self.bump()?;
        unreachable!()
    }
}

#[test]
fn composer_scene_is_registered_makes_zero_requests_and_renders_expected_controls() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "composer"),
        "composer scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "composer"),
        "composer scene must be registered in scenes::SCENES"
    );

    fn fresh_scene_state() -> AppState {
        let mut state = AppState::with_runtime(RuntimeState::with_transport_and_clock(
            Arc::new(CountingTransport::default()),
            Arc::new(FakeClock::new(0.0)),
        ));
        scenes::composer(&mut state);
        state
    }

    let expected_draft =
        "Review the scoped draft before sending.\nSecond line stays on its own row.";
    let baseline_tree =
        render_with_on_ready(fresh_scene_state(), DEFAULT_WINDOW_SIZE, false).a11y_json();
    assert_eq!(
        render_with_on_ready(fresh_scene_state(), DEFAULT_WINDOW_SIZE, false).a11y_json(),
        baseline_tree,
        "composer scene must be deterministic across runs"
    );
    for dark in [false, true] {
        let transport = Arc::new(CountingTransport::default());
        let runtime = RuntimeState::with_transport_and_clock(
            transport.clone(),
            Arc::new(FakeClock::new(0.0)),
        );
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        let repo = Arc::new(RecordingRepository::default());
        state.attach_draft_repository(repo.clone());
        let writes_before = repo.saves.lock().unwrap().len();
        state.runtime.connect(DEFAULT_SERVER_URL).unwrap();
        let math_before = state.math.clone();
        scenes::composer(&mut state);
        assert!(Arc::ptr_eq(&math_before.0, &state.math.0));
        assert_eq!(state.runtime.generation(), 1);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(state.verify);
        assert!(state.selected_thread_id.as_deref() == Some("thread-composer"));
        assert_eq!(state.draft.text, expected_draft);
        assert!(
            !state.draft_store.has_repository(),
            "composer scene must be isolated from persistent storage"
        );
        assert_eq!(repo.saves.lock().unwrap().len(), writes_before);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));

        let mut rt = render_with_on_ready(state, DEFAULT_WINDOW_SIZE, dark);
        assert_eq!(transport.total_calls(), 0);
        assert!(
            rt.overflow_warnings().is_empty(),
            "composer scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Composer draft review",
            "Verify: On",
            "Enter to send · Shift+Enter for a new line",
        ] {
            assert!(
                text.contains(expected),
                "composer scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        let verify = find_by_key(&rt, COMPOSER_VERIFY_KEY);
        assert_eq!(verify.label.as_deref(), Some("Turn verification off"));
        assert!(
            verify
                .description
                .as_deref()
                .unwrap_or_default()
                .contains("Fact-check pass on"),
            "{verify:?}"
        );
        let send = find_by_key(&rt, COMPOSER_SEND_KEY);
        assert!(!send.disabled, "non-empty scene draft enables Send");
        assert_eq!(send.label.as_deref(), Some("Send message"));
        assert!(has_key(&rt, COMPOSER_INPUT_KEY));
        assert!(has_key(&rt, COMPOSER_REGION_KEY));
        assert!(rt.a11y_json().contains("Message composer"));
        assert!(
            rt.a11y_json()
                .contains("Review the scoped draft before sending."),
            "composer accessibility value must contain the multiline draft"
        );

        // Interaction in the headless runtime: submitting the scene draft emits one intent with
        // the selected model and Verify setting.
        focus_composer(&mut rt);
        plain_enter(&mut rt);
        assert!(rt.state.submit_intents.is_empty());
        let intent = rt
            .state
            .last_submit_intent
            .as_ref()
            .expect("scene submit intent");
        assert_eq!(intent.prompt, expected_draft);
        assert_eq!(intent.model_id, "opencode-go/deepseek-v4.1-flash");
        assert!(intent.verify);
        assert_eq!(intent.thread_id.as_deref(), Some("thread-composer"));
    }

    // Clicking the enabled Send control also emits exactly one intent.
    let mut rt_send = render(fresh_scene_state(), DEFAULT_WINDOW_SIZE, false);
    click_key(&mut rt_send, COMPOSER_SEND_KEY);
    assert!(rt_send.state.submit_intents.is_empty());
    assert_eq!(
        rt_send
            .state
            .last_submit_intent
            .as_ref()
            .map(|intent| intent.prompt.as_str()),
        Some(expected_draft)
    );
}

#[test]
fn delayed_incognito_snapshot_fails_closed_before_resolution_and_keeps_memory_only_draft() {
    let thread_key = format!("{DEFAULT_SERVER_URL}|thread:thread-delayed");
    let stale_full = thread_with_mode(
        "thread-delayed",
        "Stale full metadata",
        ThreadMemoryMode::Full,
    );
    let repo = Arc::new(RecordingRepository::default());
    let mut state = base_state(None, None);
    state.threads = Some(vec![stale_full]);
    state.threads_status = LoadState::Ready;
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-delayed"));
    });
    settle_frames(&mut rt, 4);
    let revision_before = rt.state.draft_store.latest_revision();
    focus_composer(&mut rt);
    type_text(&mut rt, "Top secret before incognito resolution");
    settle_frames(&mut rt, 4);
    assert_eq!(
        rt.state.draft_store.latest_revision(),
        revision_before,
        "unresolved thread memory mode must fail closed before persistence"
    );
    assert!(rt.state.scoped_drafts.contains_key(&thread_key));
    assert!(
        repo.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "no persistence write may include text typed before metadata resolves"
    );

    let incognito_snapshot = ThreadSnapshot {
        thread: thread_with_mode(
            "thread-delayed",
            "Delayed incognito thread",
            ThreadMemoryMode::Incognito,
        ),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let mut request_id = 0;
    rt.update(|state, _tx| {
        request_id = state.runtime.reserve_request().expect("snapshot request");
        state.pending_requests.insert(
            request_id,
            PendingRequest {
                kind: ResourceKind::ThreadSnapshot,
                selection_seq: state.selection_seq,
                thread_id: Some("thread-delayed".to_owned()),
                snapshot_token: state.thread_selection_seq,
                dispatch_order: state.next_state_order.wrapping_add(1),
            },
        );
    });
    let mut applied = false;
    rt.update(|state, _tx| {
        applied = state.apply(BackendMsg {
            generation: state.runtime.generation(),
            request_id,
            payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(incognito_snapshot))),
        });
    });
    assert!(applied, "delayed incognito snapshot must apply metadata");
    settle_frames(&mut rt, 4);
    assert!(rt.state.is_draft_incognito());
    assert_eq!(
        rt.state.draft.text,
        "Top secret before incognito resolution"
    );
    assert_eq!(
        rt.state.draft_store.latest_revision(),
        revision_before,
        "incognito draft edits must never queue persistence"
    );
    drop(rt);
    assert!(
        repo.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "delayed incognito metadata must never have persisted the draft"
    );
}

#[test]
fn navigation_away_before_incognito_resolution_preserves_unsent_draft_in_memory_only() {
    let thread_key = format!("{DEFAULT_SERVER_URL}|thread:thread-delayed-nav");
    let normal_key = format!("{DEFAULT_SERVER_URL}|thread:thread-normal-delayed");
    let stale_full = thread_with_mode(
        "thread-delayed-nav",
        "Stale full navigation metadata",
        ThreadMemoryMode::Full,
    );
    let normal = thread("thread-normal-delayed", "Normal delayed-peer thread");
    let repo = Arc::new(RecordingRepository::with_drafts(DraftMap::from([(
        normal_key.clone(),
        "Normal saved draft".to_owned(),
    )])));
    let mut state = base_state(None, None);
    state.threads = Some(vec![stale_full, normal.clone()]);
    state.threads_status = LoadState::Ready;
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-delayed-nav"));
    });
    settle_frames(&mut rt, 4);
    let revision_before = rt.state.draft_store.latest_revision();
    focus_composer(&mut rt);
    type_text(&mut rt, "Secret before navigation and metadata");
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft_store.latest_revision(), revision_before);

    rt.update(|state, _tx| {
        assert!(state.start_new_chat());
    });
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft.text, "");
    assert_eq!(
        rt.state.scoped_drafts.get(&thread_key).map(String::as_str),
        Some("Secret before navigation and metadata")
    );
    assert_eq!(
        rt.state.draft_store.latest_revision(),
        revision_before,
        "navigating away must not write the unresolved draft under either scope"
    );
    assert!(
        repo.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "no write may occur while navigating away before metadata resolves"
    );

    let late_incognito_snapshot = ThreadSnapshot {
        thread: thread_with_mode(
            "thread-delayed-nav",
            "Late incognito metadata",
            ThreadMemoryMode::Incognito,
        ),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let mut request_id = 0;
    rt.update(|state, _tx| {
        request_id = state
            .runtime
            .reserve_request()
            .expect("late snapshot request");
        let order = state.next_state_order.wrapping_add(1);
        state.next_state_order = order;
        state.pending_requests.insert(
            request_id,
            PendingRequest {
                kind: ResourceKind::ThreadSnapshot,
                selection_seq: state.selection_seq,
                thread_id: Some("thread-delayed-nav".to_owned()),
                snapshot_token: state.thread_selection_seq,
                dispatch_order: order,
            },
        );
    });
    let mut applied = false;
    rt.update(|state, _tx| {
        applied = state.apply(BackendMsg {
            generation: state.runtime.generation(),
            request_id,
            payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(
                late_incognito_snapshot,
            ))),
        });
    });
    assert!(applied, "late incognito snapshot metadata must still apply");
    settle_frames(&mut rt, 4);
    assert_eq!(
        rt.state.scoped_drafts.get(&thread_key).map(String::as_str),
        Some("Secret before navigation and metadata"),
        "incognito metadata must not destroy an unsent session draft"
    );
    assert_eq!(
        rt.state.draft_store.latest_revision(),
        revision_before,
        "fresh session text must never enter persistence"
    );
    assert!(
        repo.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .iter()
            .all(|(_, drafts)| drafts
                .values()
                .all(|text| !text.contains("Secret before navigation and metadata"))),
        "no persistence write may ever contain incognito session text"
    );

    // Returning after metadata resolution restores the exact in-memory draft.
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-delayed-nav"));
    });
    settle_frames(&mut rt, 4);
    assert!(rt.state.is_draft_incognito());
    assert_eq!(rt.state.draft.text, "Secret before navigation and metadata");
    assert!(!rt.state.scoped_drafts.contains_key(&thread_key));

    // Normal thread drafts remain unaffected.
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-normal-delayed"));
    });
    settle_frames(&mut rt, 4);
    assert!(!rt.state.is_draft_incognito());
    assert_eq!(rt.state.draft.text, "Normal saved draft");
    let saved = repo.current();
    assert_eq!(
        saved.get(&normal_key).map(String::as_str),
        Some("Normal saved draft")
    );
    assert!(!saved.contains_key(&thread_key));
    let saves = repo.saves.lock().unwrap_or_else(|error| error.into_inner());
    for (_, drafts) in saves.iter() {
        for value in drafts.values() {
            assert!(
                !value.contains("Secret before navigation and metadata"),
                "incognito session text leaked to a persistence write: {drafts:?}"
            );
        }
    }
    drop(saves);
    drop(rt);

    // Relaunch never restores the incognito session draft.
    let mut relaunched = base_state(None, None);
    relaunched.threads = Some(vec![
        normal,
        thread_with_mode(
            "thread-delayed-nav",
            "Late incognito metadata",
            ThreadMemoryMode::Incognito,
        ),
    ]);
    relaunched.attach_draft_repository(repo.clone());
    let mut rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    rt2.update(|state, _tx| {
        assert!(state.select_thread("thread-delayed-nav"));
    });
    settle_frames(&mut rt2, 4);
    assert_eq!(rt2.state.draft.text, "");
    let saved = repo.current();
    assert!(!saved.contains_key(&thread_key));
    assert_eq!(
        saved.get(&normal_key).map(String::as_str),
        Some("Normal saved draft")
    );
}

#[test]
fn edited_persisted_draft_survives_late_incognito_resolution_without_persisting_edits() {
    let thread_key = format!("{DEFAULT_SERVER_URL}|thread:thread-persisted-secret");
    let normal_key = format!("{DEFAULT_SERVER_URL}|thread:thread-persisted-normal");
    let repo = Arc::new(RecordingRepository::with_drafts(DraftMap::from([
        (
            thread_key.clone(),
            "Persisted draft before incognito".to_owned(),
        ),
        (normal_key.clone(), "Normal persisted draft".to_owned()),
    ])));
    let mut state = base_state(None, None);
    state.threads = Some(vec![
        thread_with_mode(
            "thread-persisted-secret",
            "Persisted secret thread",
            ThreadMemoryMode::Full,
        ),
        thread("thread-persisted-normal", "Normal persisted thread"),
    ]);
    state.threads_status = LoadState::Ready;
    state.attach_draft_repository(repo.clone());
    let mut rt = render(state, DEFAULT_WINDOW_SIZE, false);
    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-persisted-secret"));
    });
    settle_frames(&mut rt, 4);
    assert_eq!(rt.state.draft.text, "Persisted draft before incognito");
    focus_composer(&mut rt);
    type_text(&mut rt, " and session edit");
    settle_frames(&mut rt, 4);
    assert_eq!(
        rt.state.draft.text,
        "Persisted draft before incognito and session edit"
    );
    assert!(
        repo.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "unresolved thread edits stay memory-only before metadata resolves"
    );

    rt.update(|state, _tx| {
        assert!(state.start_new_chat());
    });
    settle_frames(&mut rt, 4);
    let late_snapshot = ThreadSnapshot {
        thread: thread_with_mode(
            "thread-persisted-secret",
            "Persisted secret thread",
            ThreadMemoryMode::Incognito,
        ),
        turns: Vec::new(),
        active_path_turn_ids: Vec::new(),
    };
    let request_id = rt
        .state
        .runtime
        .reserve_request()
        .expect("late incognito snapshot request");
    let order = {
        let next = rt.state.next_state_order.wrapping_add(1);
        rt.state.next_state_order = next;
        next
    };
    rt.state.pending_requests.insert(
        request_id,
        PendingRequest {
            kind: ResourceKind::ThreadSnapshot,
            selection_seq: rt.state.selection_seq,
            thread_id: Some("thread-persisted-secret".to_owned()),
            snapshot_token: rt.state.thread_selection_seq,
            dispatch_order: order,
        },
    );
    let generation = rt.state.runtime.generation();
    assert!(rt.state.apply(BackendMsg {
        generation,
        request_id,
        payload: BackendPayload::Reply(Ok(BackendReply::ThreadSnapshot(late_snapshot))),
    }));
    settle_frames(&mut rt, 4);
    wait_for_saved(&mut rt, "edited incognito draft persistence cleanup");
    assert_eq!(
        rt.state.scoped_drafts.get(&thread_key).map(String::as_str),
        Some("Persisted draft before incognito and session edit"),
        "the session-edited draft must remain in memory"
    );
    let saved = repo.current();
    assert!(!saved.contains_key(&thread_key));
    assert_eq!(
        saved.get(&normal_key).map(String::as_str),
        Some("Normal persisted draft")
    );
    let saves = repo.saves.lock().unwrap_or_else(|error| error.into_inner());
    for (_, drafts) in saves.iter() {
        for value in drafts.values() {
            assert!(
                !value.contains("and session edit"),
                "session edit leaked to persistence: {drafts:?}"
            );
        }
    }
    drop(saves);

    rt.update(|state, _tx| {
        assert!(state.select_thread("thread-persisted-secret"));
    });
    settle_frames(&mut rt, 4);
    assert_eq!(
        rt.state.draft.text,
        "Persisted draft before incognito and session edit"
    );
    assert!(rt.state.is_draft_incognito());
    drop(rt);

    let mut relaunched = base_state(None, None);
    relaunched.threads = Some(vec![
        thread("thread-persisted-normal", "Normal persisted thread"),
        thread_with_mode(
            "thread-persisted-secret",
            "Persisted secret thread",
            ThreadMemoryMode::Incognito,
        ),
    ]);
    relaunched.attach_draft_repository(repo.clone());
    let mut rt2 = render(relaunched, DEFAULT_WINDOW_SIZE, false);
    rt2.update(|state, _tx| {
        assert!(state.select_thread("thread-persisted-secret"));
    });
    settle_frames(&mut rt2, 4);
    assert_eq!(rt2.state.draft.text, "");
    assert!(!repo.current().contains_key(&thread_key));
}

#[test]
fn newer_thread_list_metadata_wins_over_observed_installed_snapshot() {
    let thread_id = "thread-meta-order";
    let thread_key = format!("{DEFAULT_SERVER_URL}|thread:{thread_id}");
    let stale_snapshot = snapshot_for(thread_id, "Installed full snapshot");
    let repo = Arc::new(RecordingRepository::default());
    let mut state = base_state(Some(thread_id), Some(stale_snapshot.clone()));
    state.unresolved_thread_scopes.insert(thread_key.clone());
    state.attach_draft_repository(repo.clone());

    let request_id = state
        .runtime
        .reserve_request()
        .expect("thread list request");
    state.next_state_order = 50;
    state.pending_requests.insert(
        request_id,
        PendingRequest {
            kind: ResourceKind::Threads,
            selection_seq: state.selection_seq,
            thread_id: None,
            snapshot_token: 0,
            dispatch_order: 50,
        },
    );
    let generation = state.runtime.generation();
    assert!(state.apply(BackendMsg {
        generation,
        request_id,
        payload: BackendPayload::Reply(Ok(BackendReply::Threads(vec![thread_with_mode(
            thread_id,
            "Server incognito metadata",
            ThreadMemoryMode::Incognito,
        )]))),
    }));
    assert_eq!(
        state.thread_memory_modes.get(&thread_key),
        Some(&(ThreadMemoryMode::Incognito, 50))
    );
    assert!(state.is_draft_incognito());

    // Ordinary editing observes the older installed snapshot (order 0) but must not overwrite
    // the newer server metadata with a synthetic newer order.
    state.set_draft_text("Session secret after newer metadata");
    assert_eq!(
        state.thread_memory_modes.get(&thread_key),
        Some(&(ThreadMemoryMode::Incognito, 50))
    );
    assert!(state.is_draft_incognito());
    assert_eq!(state.next_state_order, 50);
    assert_eq!(
        state.selected_snapshot.as_ref(),
        Some(&stale_snapshot),
        "metadata observation must not rewrite the conversation snapshot"
    );
    assert!(
        repo.saves
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_empty(),
        "incognito session edit must never persist"
    );
}

#[test]
fn resolved_thread_edits_reuse_snapshot_metadata_without_new_order_or_snapshot_rewrite() {
    let thread_id = "thread-resolved-edit";
    let thread_key = format!("{DEFAULT_SERVER_URL}|thread:{thread_id}");
    let snapshot = snapshot_for(thread_id, "Resolved thread");
    let repo = Arc::new(RecordingRepository::default());
    let mut state = base_state(Some(thread_id), Some(snapshot.clone()));
    state
        .thread_memory_modes
        .insert(thread_key.clone(), (ThreadMemoryMode::Full, 7));
    state.selected_snapshot_order = 7;
    state.next_state_order = 100;
    state.attach_draft_repository(repo);

    for index in 0..8 {
        state.set_draft_text(format!("resolved edit {index}"));
        assert_eq!(
            state.thread_memory_modes.get(&thread_key),
            Some(&(ThreadMemoryMode::Full, 7)),
            "ordinary resolved edits must not rewrite metadata ordering"
        );
        assert_eq!(
            state.next_state_order, 100,
            "ordinary resolved edits must not allocate metadata observation orders"
        );
        assert_eq!(
            state.selected_snapshot.as_ref(),
            Some(&snapshot),
            "ordinary resolved edits must not replace or rewrite the snapshot"
        );
        assert_eq!(state.selected_snapshot_order, 7);
    }
    assert!(state.draft_store.latest_revision() > 0);
}
