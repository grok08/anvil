//! Real Anvil-server integration coverage for the Phase 05 review scenario:
//! create sibling branches, switch to their latest leaves, fork, rename/delete threads and
//! reopen both original and fork while verifying server-persisted history and local drafts.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    ParentTurnId, ThreadSnapshot, ThreadSummary, TurnRecord, TurnStatus,
};
use anvil_client::protocol::events::TurnItemKind;
use anvil_client::{Client, ClientError};
use anvil_desktop::app as desktop_app;
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::answer::{
    branch_counter_key, branch_from_here_key, branch_group_key, branch_next_key, branch_prev_key,
    fork_key,
};
use anvil_desktop::views::composer::{COMPOSER_INPUT_KEY, branch_banner_key};
use anvil_desktop::views::sidebar::{
    LocalDate, draft_key_for, thread_actions_key, thread_delete_confirm_key,
    thread_delete_open_key, thread_delete_panel_key, thread_rename_open_key,
    thread_rename_panel_key, thread_rename_save_key, thread_row_key,
};
use anvil_desktop::views::timeline::scroll_key_for_scope;
use anvil_desktop::worker::{FakeClock, HttpTransport, RuntimeState};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

const ROOT_PROMPT: &str = "History root prompt";
const BRANCH_A_PROMPT: &str = "Branch A prompt";
const BRANCH_A_LEAF_PROMPT: &str = "Branch A leaf prompt";
const BRANCH_B_PROMPT: &str = "Branch B prompt";
const BRANCH_B_LEAF_PROMPT: &str = "Branch B leaf prompt";
const FORK_APPEND_PROMPT: &str = "Fork append prompt";
const DISPOSABLE_PROMPT: &str = "Disposable prompt";

const ORIGINAL_DRAFT: &str = "Original draft survives fork and switching.";
const FORK_DRAFT: &str = "Fork draft stays separate from the original.";
const DISPOSABLE_DRAFT: &str = "Disposable draft must be removed on delete.";
const RENAMED_TITLE: &str = "Renamed original history";

fn expected_answer(prompt: &str) -> String {
    format!("History fixture answer for: {prompt}")
}

// ---------------------------------------------------------------------------
// Isolated Bun server fixture process
// ---------------------------------------------------------------------------

struct StopReport {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

struct BunHistoryFixture {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_handle: Option<JoinHandle<String>>,
    stderr_handle: Option<JoinHandle<String>>,
    base_url: String,
    stopped: bool,
}

impl BunHistoryFixture {
    fn start() -> Self {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let script = manifest_dir
            .join("tests")
            .join("fixtures")
            .join("history")
            .join("fixture.ts");
        let repo_root = manifest_dir
            .join("..")
            .join("..")
            .canonicalize()
            .expect("repository root");
        assert!(
            script.is_file(),
            "history fixture script must exist at {}",
            script.display()
        );
        let mut child = Command::new("bun")
            .arg(&script)
            .current_dir(&repo_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| {
                panic!("spawn Bun history fixture {}: {error}", script.display())
            });
        let stdin = child.stdin.take().expect("fixture stdin pipe");
        let stdout = child.stdout.take().expect("fixture stdout pipe");
        let stderr = child.stderr.take().expect("fixture stderr pipe");
        let (ready_tx, ready_rx) = mpsc::channel::<String>();
        let stdout_handle = thread::spawn(move || {
            let reader = BufReader::new(stdout);
            let mut captured = String::new();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if let Some(url) = line.strip_prefix("ANVIL_HISTORY_FIXTURE ") {
                    let _ = ready_tx.send(url.trim().to_owned());
                }
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        });
        let stderr_handle = thread::spawn(move || {
            let reader = BufReader::new(stderr);
            let mut captured = String::new();
            for line in reader.lines() {
                let Ok(line) = line else { break };
                captured.push_str(&line);
                captured.push('\n');
            }
            captured
        });
        match ready_rx.recv_timeout(Duration::from_secs(30)) {
            Ok(base_url) => Self {
                child,
                stdin: Some(stdin),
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
                    "Bun history fixture did not become ready ({error}); status={status:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
                );
            }
        }
    }

    fn base_url(&self) -> &str {
        &self.base_url
    }

    fn stop_inner(&mut self) -> StopReport {
        if self.stopped {
            panic!("Bun history fixture stopped twice");
        }
        self.stopped = true;
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "shutdown");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            match self.child.try_wait().expect("poll Bun history fixture") {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let _ = self.child.kill();
                    break self.child.wait().expect("reap killed Bun history fixture");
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
        StopReport {
            status,
            stdout,
            stderr,
        }
    }

    fn stop(mut self) -> StopReport {
        self.stop_inner()
    }
}

impl Drop for BunHistoryFixture {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop_inner();
        }
    }
}

fn assert_clean_stop(report: StopReport) {
    assert!(
        report.status.success(),
        "Bun history fixture must exit cleanly: status={:?}\nstdout:\n{}\nstderr:\n{}",
        report.status,
        report.stdout,
        report.stderr
    );
    assert!(
        !report.stderr.to_ascii_lowercase().contains("panic"),
        "Bun history fixture stderr must not report a panic:\n{}",
        report.stderr
    );
}

// ---------------------------------------------------------------------------
// Headless UI harness
// ---------------------------------------------------------------------------

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

impl TestRuntime {
    fn with_on_ready(state: AppState, clock: Arc<FakeClock>) -> Self {
        let mut rt = desktop_app::app()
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
                let selected = self.rt.state.selected_thread_id.clone();
                panic!(
                    "timed out waiting for {label}; selected={selected:?} connection={:?} health={:?} snapshot_status={:?} threads={:?} pending_requests={} pending_submissions={} pending_reverts={:?} pending_forks={:?} pending_renames={:?} pending_deletes={:?} branch_parent={:?} send_error={:?} branch_error={:?} fork_errors={:?} thread_action_errors={:?} snapshot_refreshes={} active_streams={}",
                    self.rt.state.connection_status,
                    self.rt.state.health_status,
                    self.rt.state.snapshot_status,
                    self.rt.state.threads.as_ref().map(|threads| threads
                        .iter()
                        .map(|thread| thread.id.clone())
                        .collect::<Vec<_>>()),
                    self.rt.state.pending_requests.len(),
                    self.rt.state.pending_submissions.len(),
                    self.rt.state.pending_reverts,
                    self.rt.state.pending_forks,
                    self.rt.state.pending_renames,
                    self.rt.state.pending_deletes,
                    self.rt.state.branch_parent,
                    self.rt.state.send_error,
                    self.rt.state.branch_error,
                    self.rt.state.fork_errors,
                    self.rt.state.thread_action_errors,
                    self.rt.state.pending_snapshot_refreshes.len(),
                    self.rt.state.active_streams.len(),
                );
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn click_key(&mut self, key: &str) {
        let element = find_by_key(&self.rt, key);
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

    fn click_timeline_key(&mut self, key: &str) {
        let scroll_key = scroll_key_for_scope(&self.rt.state.timeline_scope());
        for _ in 0..40 {
            let element = find_by_key(&self.rt, key);
            let scroller = find_by_key(&self.rt, &scroll_key);
            if is_rect_inside(element.rect, scroller.rect) {
                break;
            }
            let cx = scroller.rect[0] + scroller.rect[2] * 0.5;
            let cy = scroller.rect[1] + scroller.rect[3] * 0.5;
            let dy = if element.rect[1] + element.rect[3] > scroller.rect[1] + scroller.rect[3] {
                -160.0
            } else {
                160.0
            };
            self.rt.wheel(cx, cy, dy);
            self.frame();
            self.rt.settle_all();
            self.frame();
        }
        let element = find_by_key(&self.rt, key);
        let scroller = find_by_key(&self.rt, &scroll_key);
        assert!(
            is_rect_inside(element.rect, scroller.rect),
            "{key} rect {:?} must be inside scroll viewport {:?} before clicking",
            element.rect,
            scroller.rect
        );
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

    fn set_rename_title(&mut self, text: &str) {
        let text = text.to_owned();
        self.rt.update(|state, _tx| {
            state.rename_title.replace_text(text);
        });
        self.settle();
    }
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

fn is_rect_inside(inner: [f32; 4], outer: [f32; 4]) -> bool {
    let ix0 = inner[0];
    let iy0 = inner[1];
    let ix1 = inner[0] + inner[2];
    let iy1 = inner[1] + inner[3];
    let ox0 = outer[0];
    let oy0 = outer[1];
    let ox1 = outer[0] + outer[2];
    let oy1 = outer[1] + outer[3];
    ix0 >= ox0 - 0.5 && iy0 >= oy0 - 0.5 && ix1 <= ox1 + 0.5 && iy1 <= oy1 + 0.5
}

fn live_state_with_transport(
    base_url: &str,
    transport: Arc<dyn anvil_desktop::worker::Transport>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime.connect(base_url).expect("connect loopback fixture");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.local_date = LocalDate::new(2026, 12, 17, 0);
    state.verify = false;
    state.startup_suppressed = false;
    (state, clock)
}

fn wait_live_startup(rt: &mut TestRuntime) {
    rt.wait_until(
        "workspace startup against Bun history fixture",
        Duration::from_secs(15),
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
}

fn start_live_ui() -> (BunHistoryFixture, TestRuntime, Client) {
    let fixture = BunHistoryFixture::start();
    let base_url = fixture.base_url().to_owned();
    let client = Client::new(&base_url).expect("loopback fixture client");
    let transport = Arc::new(HttpTransport::new(client));
    let (state, clock) = live_state_with_transport(&base_url, transport);
    let mut rt = TestRuntime::with_on_ready(state, clock);
    wait_live_startup(&mut rt);
    let direct = Client::new(&base_url).expect("direct client");
    (fixture, rt, direct)
}

fn wait_for_snapshot(
    rt: &mut TestRuntime,
    label: &str,
    thread_id: &str,
    turn_count: usize,
    active_path_len: usize,
) {
    rt.wait_until(label, Duration::from_secs(20), |rt| {
        rt.state.selected_thread_id.as_deref() == Some(thread_id)
            && rt.state.turn_state.turn(thread_id).is_none()
            && rt.state.pending_submissions.is_empty()
            && rt.state.active_streams.is_empty()
            && rt.state.pending_snapshot_refreshes.is_empty()
            && rt.state.pending_requests.is_empty()
            && rt.state.send_error.is_none()
            && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == thread_id
                    && snapshot.turns.len() == turn_count
                    && snapshot
                        .turns
                        .iter()
                        .all(|turn| turn.status == TurnStatus::Completed)
                    && snapshot.active_path_turn_ids.len() == active_path_len
            })
    });
    rt.settle();
}

fn turn_id_for_prompt(snapshot: &ThreadSnapshot, prompt: &str) -> String {
    snapshot
        .turns
        .iter()
        .find(|turn| turn.user_text == prompt)
        .unwrap_or_else(|| panic!("expected turn with prompt '{prompt}' in snapshot"))
        .id
        .clone()
}

fn assert_agent_answer(turn: &TurnRecord, prompt: &str) {
    let expected = expected_answer(prompt);
    let answer = turn
        .items
        .iter()
        .filter(|item| item.kind == TurnItemKind::AgentMessage)
        .map(|item| item.content.text.as_str())
        .collect::<String>();
    assert_eq!(answer, expected, "agent answer for {prompt:?}");
}

fn assert_contains_once(haystack: &str, needle: &str) {
    assert_eq!(
        haystack.matches(needle).count(),
        1,
        "expected {needle:?} exactly once in:\n{haystack}"
    );
}

fn thread_by_id<'a>(threads: &'a [ThreadSummary], thread_id: &str) -> &'a ThreadSummary {
    threads
        .iter()
        .find(|thread| thread.id == thread_id)
        .unwrap_or_else(|| panic!("thread {thread_id} missing from list"))
}

// ---------------------------------------------------------------------------
// Phase 05 review scenario against the real Anvil server
// ---------------------------------------------------------------------------

#[test]
fn phase05_history_scenario_against_real_anvil_server() {
    let (fixture, mut rt, direct) = start_live_ui();
    let base_url = fixture.base_url().to_owned();

    // 1) Create the original thread from the new-chat composer and complete the root turn.
    rt.focus_composer();
    rt.type_text(ROOT_PROMPT);
    rt.plain_enter();
    rt.wait_until(
        "root turn created original thread and persisted",
        Duration::from_secs(20),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            rt.state.turn_state.turn(selected).is_none()
                && rt.state.pending_submissions.is_empty()
                && rt.state.active_streams.is_empty()
                && rt.state.pending_snapshot_refreshes.is_empty()
                && rt.state.pending_requests.is_empty()
                && rt.state.send_error.is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot.turns.len() == 1
                        && snapshot.turns[0].status == TurnStatus::Completed
                        && snapshot.active_path_turn_ids.len() == 1
                })
        },
    );
    rt.settle();
    let thread_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("original thread selected");
    let root_saved = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved root snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&root_saved));
    assert_eq!(root_saved.thread.title, ROOT_PROMPT);
    assert_eq!(root_saved.turns.len(), 1);
    let root_turn_id = root_saved.turns[0].id.clone();
    assert_eq!(root_saved.turns[0].parent_turn_id, None);
    assert_eq!(root_saved.turns[0].user_text, ROOT_PROMPT);
    assert_agent_answer(&root_saved.turns[0], ROOT_PROMPT);
    assert_eq!(root_saved.active_path_turn_ids, vec![root_turn_id.clone()]);
    assert_eq!(
        root_saved.thread.active_leaf_turn_id.as_deref(),
        Some(root_turn_id.as_str())
    );

    // 2) Branch A from root via Branch from here + composer submission (explicit parentTurnId).
    rt.click_timeline_key(&branch_from_here_key(&thread_id, &root_turn_id));
    assert_eq!(
        rt.rt.state.branch_parent,
        Some(ParentTurnId::turn(root_turn_id.clone()))
    );
    assert!(has_key(
        &rt.rt,
        &branch_banner_key(Some(thread_id.as_str()))
    ));
    rt.focus_composer();
    rt.type_text(BRANCH_A_PROMPT);
    rt.plain_enter();
    wait_for_snapshot(&mut rt, "branch A turn persisted", &thread_id, 2, 2);
    assert_eq!(rt.rt.state.branch_parent, None);
    assert!(!has_key(
        &rt.rt,
        &branch_banner_key(Some(thread_id.as_str()))
    ));
    let saved_after_a = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved snapshot after branch A");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved_after_a));
    let branch_a_id = turn_id_for_prompt(&saved_after_a, BRANCH_A_PROMPT);
    let branch_a = saved_after_a
        .turns
        .iter()
        .find(|turn| turn.id == branch_a_id)
        .expect("branch A turn");
    assert_eq!(
        branch_a.parent_turn_id.as_deref(),
        Some(root_turn_id.as_str()),
        "Branch from here must persist explicit parentTurnId for branch A"
    );
    assert_agent_answer(branch_a, BRANCH_A_PROMPT);
    assert_eq!(
        saved_after_a.active_path_turn_ids,
        vec![root_turn_id.clone(), branch_a_id.clone()]
    );
    assert_eq!(
        saved_after_a.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_id.as_str())
    );

    // Child A1 hangs from A through the normal follow-up submission.
    rt.focus_composer();
    rt.type_text(BRANCH_A_LEAF_PROMPT);
    rt.plain_enter();
    wait_for_snapshot(&mut rt, "branch A leaf turn persisted", &thread_id, 3, 3);
    let saved_after_a1 = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved snapshot after branch A leaf");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&saved_after_a1)
    );
    let branch_a_leaf_id = turn_id_for_prompt(&saved_after_a1, BRANCH_A_LEAF_PROMPT);
    let branch_a_leaf = saved_after_a1
        .turns
        .iter()
        .find(|turn| turn.id == branch_a_leaf_id)
        .expect("branch A leaf turn");
    assert_eq!(
        branch_a_leaf.parent_turn_id.as_deref(),
        Some(branch_a_id.as_str())
    );
    assert_agent_answer(branch_a_leaf, BRANCH_A_LEAF_PROMPT);
    assert_eq!(
        saved_after_a1.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );
    assert_eq!(
        saved_after_a1.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_leaf_id.as_str())
    );

    // Branch B from root again, then child B1 so its latest leaf is B1.
    rt.click_timeline_key(&branch_from_here_key(&thread_id, &root_turn_id));
    assert_eq!(
        rt.rt.state.branch_parent,
        Some(ParentTurnId::turn(root_turn_id.clone()))
    );
    rt.focus_composer();
    rt.type_text(BRANCH_B_PROMPT);
    rt.plain_enter();
    wait_for_snapshot(&mut rt, "branch B turn persisted", &thread_id, 4, 2);
    assert_eq!(rt.rt.state.branch_parent, None);
    let saved_after_b = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved snapshot after branch B");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved_after_b));
    let branch_b_id = turn_id_for_prompt(&saved_after_b, BRANCH_B_PROMPT);
    let branch_b = saved_after_b
        .turns
        .iter()
        .find(|turn| turn.id == branch_b_id)
        .expect("branch B turn");
    assert_eq!(
        branch_b.parent_turn_id.as_deref(),
        Some(root_turn_id.as_str()),
        "Branch from here on root must persist explicit parentTurnId for branch B"
    );
    assert_agent_answer(branch_b, BRANCH_B_PROMPT);
    assert_eq!(
        saved_after_b.active_path_turn_ids,
        vec![root_turn_id.clone(), branch_b_id.clone()]
    );

    rt.focus_composer();
    rt.type_text(BRANCH_B_LEAF_PROMPT);
    rt.plain_enter();
    wait_for_snapshot(&mut rt, "branch B leaf turn persisted", &thread_id, 5, 3);
    let saved_after_b1 = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved snapshot after branch B leaf");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&saved_after_b1)
    );
    let branch_b_leaf_id = turn_id_for_prompt(&saved_after_b1, BRANCH_B_LEAF_PROMPT);
    let branch_b_leaf = saved_after_b1
        .turns
        .iter()
        .find(|turn| turn.id == branch_b_leaf_id)
        .expect("branch B leaf turn");
    assert_eq!(
        branch_b_leaf.parent_turn_id.as_deref(),
        Some(branch_b_id.as_str())
    );
    assert_agent_answer(branch_b_leaf, BRANCH_B_LEAF_PROMPT);
    assert_eq!(
        saved_after_b1.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_b_id.clone(),
            branch_b_leaf_id.clone()
        ]
    );
    assert_eq!(
        saved_after_b1.thread.active_leaf_turn_id.as_deref(),
        Some(branch_b_leaf_id.as_str())
    );

    // Branch counters appear on the selected sibling B (2 / 2) with an enabled Previous control.
    assert_eq!(
        find_by_key(&rt.rt, &branch_group_key(&thread_id, &branch_b_id))
            .label
            .as_deref(),
        Some("Branch 2 of 2")
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(&thread_id, &branch_b_id))
            .text
            .as_deref(),
        Some("2 / 2")
    );
    assert!(!find_by_key(&rt.rt, &branch_prev_key(&thread_id, &branch_b_id)).disabled);
    let text_b = all_text(&rt.rt);
    assert!(text_b.contains(&expected_answer(BRANCH_B_PROMPT)));
    assert!(text_b.contains(&expected_answer(BRANCH_B_LEAF_PROMPT)));
    assert!(!text_b.contains(&expected_answer(BRANCH_A_LEAF_PROMPT)));

    // 3) Switch sibling latest leaves via Previous/Next controls (POST /revert end-to-end).
    rt.click_timeline_key(&branch_prev_key(&thread_id, &branch_b_id));
    rt.wait_until(
        "revert from branch B to latest leaf A1 adopted",
        Duration::from_secs(20),
        |rt| {
            rt.state.pending_reverts.is_empty()
                && rt.state.branch_error.is_none()
                && rt.state.pending_requests.is_empty()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == thread_id
                        && snapshot.active_path_turn_ids
                            == vec![
                                root_turn_id.clone(),
                                branch_a_id.clone(),
                                branch_a_leaf_id.clone(),
                            ]
                })
        },
    );
    rt.settle();
    let saved_path_a = direct
        .get_thread_snapshot(&thread_id)
        .expect("server active path A after revert");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved_path_a));
    assert_eq!(
        saved_path_a.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );
    assert_eq!(
        saved_path_a.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_leaf_id.as_str())
    );
    assert_eq!(saved_path_a.turns.len(), 5, "revert keeps sibling history");
    let text_a = all_text(&rt.rt);
    assert!(text_a.contains(&expected_answer(BRANCH_A_LEAF_PROMPT)));
    assert!(text_a.contains(&expected_answer(BRANCH_A_PROMPT)));
    assert!(!text_a.contains(&expected_answer(BRANCH_B_LEAF_PROMPT)));
    assert_eq!(
        find_by_key(&rt.rt, &branch_group_key(&thread_id, &branch_a_id))
            .label
            .as_deref(),
        Some("Branch 1 of 2")
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(&thread_id, &branch_a_id))
            .text
            .as_deref(),
        Some("1 / 2")
    );
    assert!(!find_by_key(&rt.rt, &branch_next_key(&thread_id, &branch_a_id)).disabled);

    rt.click_timeline_key(&branch_next_key(&thread_id, &branch_a_id));
    rt.wait_until(
        "revert from branch A to latest leaf B1 adopted",
        Duration::from_secs(20),
        |rt| {
            rt.state.pending_reverts.is_empty()
                && rt.state.branch_error.is_none()
                && rt.state.pending_requests.is_empty()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == thread_id
                        && snapshot.active_path_turn_ids
                            == vec![
                                root_turn_id.clone(),
                                branch_b_id.clone(),
                                branch_b_leaf_id.clone(),
                            ]
                })
        },
    );
    rt.settle();
    let saved_path_b = direct
        .get_thread_snapshot(&thread_id)
        .expect("server active path B after revert");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&saved_path_b));
    assert_eq!(
        saved_path_b.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_b_id.clone(),
            branch_b_leaf_id.clone()
        ]
    );
    assert_eq!(
        saved_path_b.thread.active_leaf_turn_id.as_deref(),
        Some(branch_b_leaf_id.as_str())
    );
    assert_eq!(
        find_by_key(&rt.rt, &branch_counter_key(&thread_id, &branch_b_id))
            .text
            .as_deref(),
        Some("2 / 2")
    );

    // Switch back to branch A's latest leaf so the original is left on [root, A, A1].
    rt.click_timeline_key(&branch_prev_key(&thread_id, &branch_b_id));
    rt.wait_until(
        "revert back to latest leaf A1 adopted",
        Duration::from_secs(20),
        |rt| {
            rt.state.pending_reverts.is_empty()
                && rt.state.branch_error.is_none()
                && rt.state.pending_requests.is_empty()
                && rt
                    .state
                    .selected_snapshot
                    .as_ref()
                    .is_some_and(|snapshot| snapshot.thread.id == thread_id)
        },
    );
    rt.settle();
    let original_before_fork = direct
        .get_thread_snapshot(&thread_id)
        .expect("original snapshot before fork");
    assert_eq!(
        original_before_fork.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );
    assert_eq!(
        original_before_fork.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_leaf_id.as_str())
    );

    // 4) Fork from the middle turn A (POST /fork), verify copied/unchanged server state and drafts.
    let original_draft_key = draft_key_for(&base_url, Some(&thread_id), None);
    rt.focus_composer();
    rt.type_text(ORIGINAL_DRAFT);
    assert_eq!(rt.rt.state.draft.text, ORIGINAL_DRAFT);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some(ORIGINAL_DRAFT)
    );

    rt.click_timeline_key(&fork_key(&thread_id, &branch_a_id));
    rt.wait_until(
        "fork selected with copied history and rail refreshed",
        Duration::from_secs(20),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            selected != thread_id
                && rt.state.pending_forks.is_empty()
                && rt.state.fork_errors.is_empty()
                && rt.state.pending_requests.is_empty()
                && rt.state.turn_state.turn(selected).is_none()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot.turns.len() == 2
                        && snapshot
                            .turns
                            .iter()
                            .all(|turn| turn.status == TurnStatus::Completed)
                        && snapshot.active_path_turn_ids.len() == 2
                })
                && rt.state.threads.as_ref().is_some_and(|threads| {
                    threads.iter().any(|thread| thread.id == selected)
                        && threads.iter().any(|thread| thread.id == thread_id)
                })
        },
    );
    rt.settle();
    let fork_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("fork selected");
    let fork_saved = direct
        .get_thread_snapshot(&fork_id)
        .expect("saved fork snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&fork_saved));
    assert_eq!(fork_saved.thread.title, format!("{ROOT_PROMPT} (fork)"));
    assert_eq!(fork_saved.turns.len(), 2);
    let fork_root_id = fork_saved.turns[0].id.clone();
    let fork_middle_id = fork_saved.turns[1].id.clone();
    assert_ne!(fork_root_id, root_turn_id);
    assert_ne!(fork_middle_id, branch_a_id);
    assert_eq!(fork_saved.turns[0].parent_turn_id, None);
    assert_eq!(
        fork_saved.turns[1].parent_turn_id.as_deref(),
        Some(fork_root_id.as_str())
    );
    assert_eq!(fork_saved.turns[0].user_text, ROOT_PROMPT);
    assert_eq!(fork_saved.turns[1].user_text, BRANCH_A_PROMPT);
    assert_agent_answer(&fork_saved.turns[0], ROOT_PROMPT);
    assert_agent_answer(&fork_saved.turns[1], BRANCH_A_PROMPT);
    assert_eq!(
        fork_saved.active_path_turn_ids,
        vec![fork_root_id.clone(), fork_middle_id.clone()]
    );
    assert_eq!(
        fork_saved.thread.active_leaf_turn_id.as_deref(),
        Some(fork_middle_id.as_str())
    );

    let original_after_fork = direct
        .get_thread_snapshot(&thread_id)
        .expect("original unchanged after fork");
    assert_eq!(original_after_fork.turns.len(), 5);
    assert_eq!(
        original_after_fork.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );
    assert_eq!(
        original_after_fork.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_leaf_id.as_str())
    );
    assert_eq!(original_after_fork.thread.title, ROOT_PROMPT);
    assert!(
        original_after_fork
            .turns
            .iter()
            .all(|turn| turn.thread_id == thread_id)
    );

    // Rail includes both threads with the fork selected.
    let rail_fork = find_by_key(&rt.rt, &thread_row_key(&fork_id));
    let rail_original = find_by_key(&rt.rt, &thread_row_key(&thread_id));
    assert!(
        rail_fork
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        rail_fork.label
    );
    assert!(
        rail_original
            .label
            .as_deref()
            .is_some_and(|label| !label.contains("Selected")),
        "{:?}",
        rail_original.label
    );

    // Fork starts with an empty draft; original draft stays in its own scope.
    assert_eq!(rt.rt.state.draft.text, "");
    let fork_draft_key = draft_key_for(&base_url, Some(&fork_id), None);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some(ORIGINAL_DRAFT)
    );
    assert!(
        rt.rt
            .state
            .scoped_drafts
            .get(&fork_draft_key)
            .is_none_or(String::is_empty)
    );

    // Append a new turn in the fork through POST /turns with the omitted parent (active leaf).
    rt.focus_composer();
    rt.type_text(FORK_APPEND_PROMPT);
    rt.plain_enter();
    wait_for_snapshot(&mut rt, "fork append persisted", &fork_id, 3, 3);
    let fork_after_append = direct
        .get_thread_snapshot(&fork_id)
        .expect("fork snapshot after append");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&fork_after_append)
    );
    assert_eq!(fork_after_append.turns.len(), 3);
    let fork_append_id = turn_id_for_prompt(&fork_after_append, FORK_APPEND_PROMPT);
    let fork_append = fork_after_append
        .turns
        .iter()
        .find(|turn| turn.id == fork_append_id)
        .expect("fork appended turn");
    assert_eq!(
        fork_append.parent_turn_id.as_deref(),
        Some(fork_middle_id.as_str())
    );
    assert_agent_answer(fork_append, FORK_APPEND_PROMPT);
    assert_eq!(
        fork_after_append.active_path_turn_ids,
        vec![
            fork_root_id.clone(),
            fork_middle_id.clone(),
            fork_append_id.clone()
        ]
    );
    assert_eq!(
        fork_after_append.thread.active_leaf_turn_id.as_deref(),
        Some(fork_append_id.as_str())
    );
    let original_after_append = direct
        .get_thread_snapshot(&thread_id)
        .expect("original still unchanged after fork append");
    assert_eq!(original_after_append.turns.len(), 5);
    assert_eq!(
        original_after_append.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );

    // Set a distinct fork draft and verify both drafts survive switching original <-> fork.
    rt.focus_composer();
    rt.type_text(FORK_DRAFT);
    assert_eq!(rt.rt.state.draft.text, FORK_DRAFT);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&fork_draft_key)
            .map(String::as_str),
        Some(FORK_DRAFT)
    );
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some(ORIGINAL_DRAFT)
    );

    rt.click_key(&thread_row_key(&thread_id));
    rt.wait_until(
        "original reopened with server persisted history and draft",
        Duration::from_secs(20),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(thread_id.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&original_after_append)
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
                && rt.state.turn_state.turn(&thread_id).is_none()
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, ORIGINAL_DRAFT);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&fork_draft_key)
            .map(String::as_str),
        Some(FORK_DRAFT)
    );
    let original_text = all_text(&rt.rt);
    assert!(original_text.contains(&expected_answer(BRANCH_A_LEAF_PROMPT)));
    assert!(!original_text.contains(&expected_answer(FORK_APPEND_PROMPT)));

    rt.click_key(&thread_row_key(&fork_id));
    rt.wait_until(
        "fork reopened with persisted append and separate draft",
        Duration::from_secs(20),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(fork_id.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&fork_after_append)
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
        },
    );
    rt.settle();
    assert_eq!(rt.rt.state.draft.text, FORK_DRAFT);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some(ORIGINAL_DRAFT)
    );

    // 5) Rename the original via UI (PATCH /threads/:id) and verify server + UI state.
    rt.click_key(&thread_row_key(&thread_id));
    rt.wait_until(
        "original selected before rename",
        Duration::from_secs(20),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(thread_id.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&original_after_append)
                && rt.state.pending_requests.is_empty()
        },
    );
    rt.settle();
    rt.click_key(&thread_actions_key(&thread_id));
    rt.click_key(&thread_rename_open_key(&thread_id));
    assert!(has_key(&rt.rt, &thread_rename_panel_key(&thread_id)));
    rt.set_rename_title(RENAMED_TITLE);
    rt.click_key(&thread_rename_save_key(&thread_id));
    rt.wait_until(
        "rename applied from server response",
        Duration::from_secs(20),
        |rt| {
            rt.state.pending_renames.is_empty()
                && rt.state.pending_requests.is_empty()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == thread_id && snapshot.thread.title == RENAMED_TITLE
                })
                && rt.state.threads.as_ref().is_some_and(|threads| {
                    threads
                        .iter()
                        .any(|thread| thread.id == thread_id && thread.title == RENAMED_TITLE)
                })
        },
    );
    rt.settle();
    let original_renamed = direct
        .get_thread_snapshot(&thread_id)
        .expect("saved renamed original snapshot");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&original_renamed)
    );
    assert_eq!(original_renamed.thread.title, RENAMED_TITLE);
    assert_eq!(original_renamed.turns.len(), 5);
    assert_eq!(
        original_renamed.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );
    assert_eq!(
        original_renamed.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_leaf_id.as_str())
    );
    let server_threads_after_rename = direct.list_threads().expect("server thread list");
    assert_eq!(
        thread_by_id(&server_threads_after_rename, &thread_id).title,
        RENAMED_TITLE
    );
    assert_eq!(
        thread_by_id(&server_threads_after_rename, &fork_id).title,
        format!("{ROOT_PROMPT} (fork)")
    );
    assert_eq!(rt.rt.state.draft.text, ORIGINAL_DRAFT);
    assert!(!has_key(&rt.rt, &thread_rename_panel_key(&thread_id)));
    assert!(
        find_by_key(&rt.rt, &thread_row_key(&thread_id))
            .label
            .as_deref()
            .is_some_and(|label| label.contains(RENAMED_TITLE)),
        "{:?}",
        find_by_key(&rt.rt, &thread_row_key(&thread_id)).label
    );

    // Create a disposable thread from the new-chat composer, set a draft, then delete it.
    rt.click_key("new-chat");
    rt.wait_until(
        "new chat selected for disposable thread",
        Duration::from_secs(20),
        |rt| {
            rt.state.selected_thread_id.is_none()
                && rt.state.selected_snapshot.is_none()
                && rt.state.pending_requests.is_empty()
        },
    );
    rt.settle();
    rt.focus_composer();
    rt.type_text(DISPOSABLE_PROMPT);
    rt.plain_enter();
    rt.wait_until(
        "disposable thread completed",
        Duration::from_secs(20),
        |rt| {
            let Some(selected) = rt.state.selected_thread_id.as_deref() else {
                return false;
            };
            selected != thread_id
                && selected != fork_id
                && rt.state.turn_state.turn(selected).is_none()
                && rt.state.pending_submissions.is_empty()
                && rt.state.active_streams.is_empty()
                && rt.state.pending_requests.is_empty()
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == selected
                        && snapshot.turns.len() == 1
                        && snapshot.turns[0].status == TurnStatus::Completed
                })
        },
    );
    rt.settle();
    let disposable_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("disposable thread selected");
    let disposable_saved = direct
        .get_thread_snapshot(&disposable_id)
        .expect("saved disposable snapshot");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&disposable_saved)
    );
    assert_eq!(disposable_saved.thread.title, DISPOSABLE_PROMPT);
    assert_agent_answer(&disposable_saved.turns[0], DISPOSABLE_PROMPT);
    let disposable_draft_key = draft_key_for(&base_url, Some(&disposable_id), None);
    rt.focus_composer();
    rt.type_text(DISPOSABLE_DRAFT);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&disposable_draft_key)
            .map(String::as_str),
        Some(DISPOSABLE_DRAFT)
    );

    rt.click_key(&thread_actions_key(&disposable_id));
    rt.click_key(&thread_delete_open_key(&disposable_id));
    assert!(has_key(&rt.rt, &thread_delete_panel_key(&disposable_id)));
    let confirm = find_by_key(&rt.rt, &thread_delete_confirm_key(&disposable_id));
    assert!(
        confirm.focusable && !confirm.disabled,
        "idle disposable delete confirmation must be enabled: {confirm:?}"
    );
    rt.click_key(&thread_delete_confirm_key(&disposable_id));
    rt.wait_until(
        "disposable thread deleted and fallback loaded",
        Duration::from_secs(20),
        |rt| {
            rt.state.pending_deletes.is_empty()
                && rt.state.removed_thread_ids.contains(&disposable_id)
                && rt.state.selected_thread_id.is_some()
                && rt
                    .state
                    .selected_thread_id
                    .as_deref()
                    .is_some_and(|selected| selected != disposable_id)
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
                && rt.state.threads.as_ref().is_some_and(|threads| {
                    threads.iter().all(|thread| thread.id != disposable_id)
                        && threads.iter().any(|thread| thread.id == thread_id)
                        && threads.iter().any(|thread| thread.id == fork_id)
                })
                && rt.state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                    snapshot.thread.id == rt.state.selected_thread_id.clone().unwrap_or_default()
                })
        },
    );
    rt.settle();
    let fallback_id = rt
        .rt
        .state
        .selected_thread_id
        .clone()
        .expect("fallback thread selected");
    assert!(
        fallback_id == thread_id || fallback_id == fork_id,
        "fallback must select a remaining thread, got {fallback_id}"
    );
    let fallback_snapshot = direct
        .get_thread_snapshot(&fallback_id)
        .expect("fallback server snapshot");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&fallback_snapshot)
    );
    let expected_fallback_draft = if fallback_id == thread_id {
        ORIGINAL_DRAFT
    } else {
        FORK_DRAFT
    };
    assert_eq!(rt.rt.state.draft.text, expected_fallback_draft);
    assert!(rt.rt.state.draft_key() == draft_key_for(&base_url, Some(&fallback_id), None));
    assert!(
        !rt.rt
            .state
            .scoped_drafts
            .contains_key(&disposable_draft_key)
    );
    let inactive_draft_key = if fallback_id == thread_id {
        &fork_draft_key
    } else {
        &original_draft_key
    };
    let expected_inactive_draft = if fallback_id == thread_id {
        FORK_DRAFT
    } else {
        ORIGINAL_DRAFT
    };
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(inactive_draft_key)
            .map(String::as_str),
        Some(expected_inactive_draft)
    );
    assert!(!has_key(&rt.rt, &thread_row_key(&disposable_id)));
    assert!(!has_key(&rt.rt, &thread_delete_panel_key(&disposable_id)));

    let server_threads_after_delete = direct
        .list_threads()
        .expect("server thread list after delete");
    assert!(
        server_threads_after_delete
            .iter()
            .all(|thread| thread.id != disposable_id)
    );
    assert_eq!(
        thread_by_id(&server_threads_after_delete, &thread_id).title,
        RENAMED_TITLE
    );
    assert_eq!(
        thread_by_id(&server_threads_after_delete, &fork_id).title,
        format!("{ROOT_PROMPT} (fork)")
    );
    match direct.get_thread_snapshot(&disposable_id) {
        Err(ClientError::Http(error)) => assert_eq!(error.status, 404, "{error:?}"),
        other => panic!("expected HTTP 404 for deleted thread, got {other:?}"),
    }
    match direct.delete_thread(&disposable_id) {
        Err(ClientError::Http(error)) => assert_eq!(error.status, 404, "{error:?}"),
        other => panic!("expected HTTP 404 for duplicate delete, got {other:?}"),
    }

    // Reopen both original and fork after all operations and verify persisted history, active
    // paths, titles and drafts survived.
    rt.click_key(&thread_row_key(&thread_id));
    rt.wait_until(
        "original reopened after rename/delete",
        Duration::from_secs(20),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(thread_id.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&original_renamed)
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
                && rt.state.turn_state.turn(&thread_id).is_none()
        },
    );
    rt.settle();
    let original_final = direct
        .get_thread_snapshot(&thread_id)
        .expect("final original snapshot");
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&original_final)
    );
    assert_eq!(original_final.thread.title, RENAMED_TITLE);
    assert_eq!(original_final.turns.len(), 5);
    let parsed_original = [
        (ROOT_PROMPT, None),
        (BRANCH_A_PROMPT, Some(root_turn_id.as_str())),
        (BRANCH_A_LEAF_PROMPT, Some(branch_a_id.as_str())),
        (BRANCH_B_PROMPT, Some(root_turn_id.as_str())),
        (BRANCH_B_LEAF_PROMPT, Some(branch_b_id.as_str())),
    ];
    for (prompt, parent) in parsed_original {
        let turn = original_final
            .turns
            .iter()
            .find(|turn| turn.user_text == prompt)
            .unwrap_or_else(|| panic!("final original missing turn {prompt}"));
        assert_eq!(turn.parent_turn_id.as_deref(), parent);
        assert_eq!(turn.status, TurnStatus::Completed);
        assert_agent_answer(turn, prompt);
    }
    assert_eq!(
        original_final.active_path_turn_ids,
        vec![
            root_turn_id.clone(),
            branch_a_id.clone(),
            branch_a_leaf_id.clone()
        ]
    );
    assert_eq!(
        original_final.thread.active_leaf_turn_id.as_deref(),
        Some(branch_a_leaf_id.as_str())
    );
    assert_eq!(rt.rt.state.draft.text, ORIGINAL_DRAFT);
    assert!(
        find_by_key(&rt.rt, &thread_row_key(&thread_id))
            .label
            .as_deref()
            .is_some_and(|label| label.contains(RENAMED_TITLE) && label.contains("Selected")),
        "{:?}",
        find_by_key(&rt.rt, &thread_row_key(&thread_id)).label
    );
    let original_text = all_text(&rt.rt);
    assert_contains_once(&original_text, &expected_answer(ROOT_PROMPT));
    assert_contains_once(&original_text, &expected_answer(BRANCH_A_PROMPT));
    assert_contains_once(&original_text, &expected_answer(BRANCH_A_LEAF_PROMPT));
    assert!(!original_text.contains(&expected_answer(BRANCH_B_LEAF_PROMPT)));
    assert!(!original_text.contains(&expected_answer(FORK_APPEND_PROMPT)));
    assert!(!original_text.contains(DISPOSABLE_PROMPT));

    rt.click_key(&thread_row_key(&fork_id));
    rt.wait_until(
        "fork reopened after all operations",
        Duration::from_secs(20),
        |rt| {
            rt.state.selected_thread_id.as_deref() == Some(fork_id.as_str())
                && rt.state.selected_snapshot.as_ref() == Some(&fork_after_append)
                && rt.state.snapshot_status == LoadState::Ready
                && rt.state.pending_requests.is_empty()
                && rt.state.turn_state.turn(&fork_id).is_none()
        },
    );
    rt.settle();
    let fork_final = direct
        .get_thread_snapshot(&fork_id)
        .expect("final fork snapshot");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&fork_final));
    assert_eq!(fork_final.thread.title, format!("{ROOT_PROMPT} (fork)"));
    assert_eq!(fork_final.turns.len(), 3);
    let parsed_fork = [
        (ROOT_PROMPT, None, fork_root_id.as_str()),
        (
            BRANCH_A_PROMPT,
            Some(fork_root_id.as_str()),
            fork_middle_id.as_str(),
        ),
        (
            FORK_APPEND_PROMPT,
            Some(fork_middle_id.as_str()),
            fork_append_id.as_str(),
        ),
    ];
    for (prompt, parent, expected_id) in parsed_fork {
        let turn = fork_final
            .turns
            .iter()
            .find(|turn| turn.user_text == prompt)
            .unwrap_or_else(|| panic!("final fork missing turn {prompt}"));
        assert_eq!(turn.id, expected_id);
        assert_eq!(turn.parent_turn_id.as_deref(), parent);
        assert_eq!(turn.status, TurnStatus::Completed);
        assert_agent_answer(turn, prompt);
    }
    assert_eq!(
        fork_final.active_path_turn_ids,
        vec![
            fork_root_id.clone(),
            fork_middle_id.clone(),
            fork_append_id.clone()
        ]
    );
    assert_eq!(
        fork_final.thread.active_leaf_turn_id.as_deref(),
        Some(fork_append_id.as_str())
    );
    assert_eq!(rt.rt.state.draft.text, FORK_DRAFT);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&original_draft_key)
            .map(String::as_str),
        Some(ORIGINAL_DRAFT)
    );
    assert!(
        find_by_key(&rt.rt, &thread_row_key(&fork_id))
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Selected")),
        "{:?}",
        find_by_key(&rt.rt, &thread_row_key(&fork_id)).label
    );
    let fork_text = all_text(&rt.rt);
    assert_contains_once(&fork_text, &expected_answer(ROOT_PROMPT));
    assert_contains_once(&fork_text, &expected_answer(BRANCH_A_PROMPT));
    assert_contains_once(&fork_text, &expected_answer(FORK_APPEND_PROMPT));
    assert!(!fork_text.contains(&expected_answer(BRANCH_A_LEAF_PROMPT)));
    assert!(!fork_text.contains(DISPOSABLE_PROMPT));

    assert_clean_stop(fixture.stop());
}
