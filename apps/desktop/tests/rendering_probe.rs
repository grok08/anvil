use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anvil_desktop::app::{CONTENT_MAX_WIDTH, DEFAULT_WINDOW_SIZE, app_with_scene};
use anvil_desktop::theme::AnvilKit;
use anvil_desktop::{AppState, SceneMode, app_spec, scenes};
use rune::{App, AppSpec, Cx, El, Env, Key, KeyEvent, Mods, Runtime, ScrollSpec, Tx, Waker, col};
use rune_kit::Markdown;

/// Serializes headless probe tests in this binary so parallel OpenMono WOFF2 decoding and layout
/// never starve Rune's global Wasmi math worker past its 250 ms cold-start `WALL_DEADLINE`.
fn lock_probe_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

fn unique_probe_id() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::from(d.subsec_nanos()));
    u64::from(std::process::id())
        .wrapping_mul(1_000_000)
        .wrapping_add((nanos % 100_000).wrapping_mul(100))
        .wrapping_add(seq)
}

fn new_probe_runtime(dark: bool, scale: f32) -> Runtime<AppState> {
    let mut rt = app_with_scene(scenes::rendering)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, scale));
    rt.frame(0.0);
    rt
}

fn click_at(rt: &mut Runtime<AppState>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

fn tap_key(rt: &mut Runtime<AppState>, key: Key) {
    rt.key(KeyEvent {
        key: key.clone(),
        mods: Mods::default(),
    });
    rt.key_up(KeyEvent {
        key,
        mods: Mods::default(),
    });
    rt.frame(1.0 / 60.0);
}

fn type_str(rt: &mut Runtime<AppState>, input: &str) {
    for ch in input.chars() {
        tap_key(rt, Key::Text(ch.to_string()));
    }
}

fn collect_text<S: 'static>(rt: &Runtime<S>) -> String {
    rt.elements()
        .into_iter()
        .filter_map(|el| el.text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn math_img_elements<S: 'static>(rt: &Runtime<S>) -> Vec<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .filter(|el| el.role == "img" && el.key.as_deref() == Some("math"))
        .collect()
}

fn find_by_key(rt: &Runtime<AppState>, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some(key))
        .unwrap_or_else(|| panic!("expected element with key '{key}'"))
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
    ix0 >= ox0 && iy0 >= oy0 && ix1 <= ox1 && iy1 <= oy1
}

#[derive(Default)]
struct WakeSignal {
    count: Mutex<usize>,
    ready: Condvar,
}

impl WakeSignal {
    fn record(&self) {
        let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        *count += 1;
        self.ready.notify_all();
    }

    fn count(&self) -> usize {
        *self.count.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait_until(&self, target: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
        while *count < target {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, result) = self
                .ready
                .wait_timeout(count, remaining)
                .unwrap_or_else(|e| e.into_inner());
            count = guard;
            if result.timed_out() && *count < target {
                return false;
            }
        }
        true
    }
}

type SetupHook = fn(&mut AppState, Waker);
type PollHook = fn(&mut AppState, f64, &mut Tx) -> bool;

thread_local! {
    static MATH_TEST_DOC: RefCell<Option<String>> = const { RefCell::new(None) };
    static PROD_MATH_SETUP: Cell<Option<SetupHook>> = const { Cell::new(None) };
    static PROD_MATH_POLL: Cell<Option<PollHook>> = const { Cell::new(None) };
    static TEST_WAKE_SIGNAL: RefCell<Option<Arc<WakeSignal>>> = const { RefCell::new(None) };
    static TEST_POLL_CALLS: Cell<usize> = const { Cell::new(0) };
    static TEST_POLL_TRUE_HITS: Cell<usize> = const { Cell::new(0) };
}

fn math_test_view(state: &AppState, _cx: &mut Cx<AppState>) -> El {
    let doc = MATH_TEST_DOC
        .with(|slot| slot.borrow().clone())
        .expect("math test view requires a configured document");
    let kit = AnvilKit::kit(state.dark);
    col()
        .w_full()
        .h_full()
        .padding(24.0)
        .scroll(ScrollSpec::default())
        .child(
            Markdown::new(doc)
                .key("math-test-md")
                .streaming_motion(false)
                .build(&kit),
        )
}

fn observed_setup(state: &mut AppState, wake: Waker) {
    let setup = PROD_MATH_SETUP
        .with(Cell::get)
        .expect("production setup hook must be captured from app_spec()");
    let signal = TEST_WAKE_SIGNAL
        .with(|slot| slot.borrow().clone())
        .expect("wake signal must be configured before setup");
    let wrapped: Waker = Arc::new(move || {
        signal.record();
        wake();
    });
    setup(state, wrapped);
}

fn observed_poll(state: &mut AppState, t: f64, tx: &mut Tx) -> bool {
    let poll = PROD_MATH_POLL
        .with(Cell::get)
        .expect("production poll hook must be captured from app_spec()");
    TEST_POLL_CALLS.with(|calls| calls.set(calls.get() + 1));
    let changed = poll(state, t, tx);
    if changed {
        TEST_POLL_TRUE_HITS.with(|hits| hits.set(hits.get() + 1));
    }
    changed
}

fn observed_math_runtime(doc: String) -> (Runtime<AppState>, Arc<WakeSignal>) {
    let prod_spec = app_spec();
    let setup = prod_spec
        .setup
        .expect("app_spec() must register setup_math_waker");
    let poll = prod_spec
        .poll
        .expect("app_spec() must register poll_math_changes");
    let signal = Arc::new(WakeSignal::default());

    MATH_TEST_DOC.with(|slot| *slot.borrow_mut() = Some(doc));
    PROD_MATH_SETUP.with(|slot| slot.set(Some(setup)));
    PROD_MATH_POLL.with(|slot| slot.set(Some(poll)));
    TEST_WAKE_SIGNAL.with(|slot| *slot.borrow_mut() = Some(Arc::clone(&signal)));
    TEST_POLL_CALLS.with(|calls| calls.set(0));
    TEST_POLL_TRUE_HITS.with(|hits| hits.set(0));

    let spec = AppSpec {
        fonts: prod_spec.fonts,
        families: prod_spec.families,
        setup: Some(observed_setup),
        poll: Some(observed_poll),
        ..AppSpec::without_init("Observed Math Probe", DEFAULT_WINDOW_SIZE, math_test_view)
    };
    let mut rt = App::new(spec)
        .with_state(AppState::default())
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    (rt, signal)
}

#[test]
fn rendering_scene_is_registered_and_renders_answer_and_charts() {
    let _guard = lock_probe_test();
    let spec = app_spec();
    let (_, apply_rendering) = spec
        .scenes
        .iter()
        .find(|(name, _)| *name == "rendering")
        .copied()
        .expect("rendering scene must be registered");

    let mut state = AppState::default();
    let initial_math = state.math.clone();
    apply_rendering(&mut state);
    assert_eq!(state.scene, SceneMode::RenderingProbe);
    assert!(
        Arc::ptr_eq(&initial_math.0, &state.math.0),
        "scene switch must preserve the configured MathClient waker handle"
    );

    let rt = new_probe_runtime(false, 1.0);

    // Semantic checks
    let content = rt
        .find_by_role("region", "Rendering Probe Workspace")
        .expect("bounded rendering probe workspace");
    assert!(
        content.rect[2] > 0.0 && content.rect[2] <= CONTENT_MAX_WIDTH,
        "probe content width {} exceeds max width {}",
        content.rect[2],
        CONTENT_MAX_WIDTH
    );

    let bar_group = rt
        .find_by_role("group", "Provider latency (ms)")
        .expect("bar chart landmark");
    assert_eq!(bar_group.key.as_deref(), Some("probe-bar-chart"));

    let line_group = rt
        .find_by_role("group", "Streaming throughput (tok/s)")
        .expect("line chart landmark");
    assert_eq!(line_group.key.as_deref(), Some("probe-line-chart"));

    let all_text = collect_text(&rt);
    for expected in [
        "Rendering Feasibility Answer",
        "Anvil Client",
        "Verified",
        "stream_delta",
        "TurnSummary",
        "Anvil Server",
        "Anvil Local",
        "OpenAI",
        "Anthropic",
        "Tokens",
        "Target",
        "T1",
        "T5",
    ] {
        assert!(
            all_text.contains(expected),
            "rendered probe tree missing expected text {expected:?}:\n{all_text}"
        );
    }
    let has_fenced_math = all_text.contains("binom{n}{k}")
        || math_img_elements(&rt).iter().any(|el| {
            el.label
                .as_deref()
                .is_some_and(|l| l.contains("binom{n}{k}"))
        });
    assert!(
        has_fenced_math,
        "rendered probe tree missing fenced math (either readable fallback or cached img)"
    );

    let a11y = rt.a11y_json();
    assert!(a11y.contains("Provider latency (ms)"));
    assert!(a11y.contains("Streaming throughput (tok/s)"));
    assert!(a11y.contains("Message composer"));
}

#[test]
fn clicking_both_link_forms_returns_expected_destinations() {
    let _guard = lock_probe_test();
    let mut rt = new_probe_runtime(false, 1.0);

    let (cite_x, cite_y) = rt
        .find("anvil-cite:1")
        .expect("citation link target anvil-cite:1 must be clickable");
    click_at(&mut rt, cite_x, cite_y);
    assert_eq!(rt.state.clicked_link.as_deref(), Some("anvil-cite:1"));

    let readout = find_by_key(&rt, "probe-clicked-link");
    assert_eq!(readout.text.as_deref(), Some("Last link: anvil-cite:1"));

    let (ext_x, ext_y) = rt
        .find("https://anvil.example.com/docs")
        .expect("external HTTPS link target must be clickable");
    click_at(&mut rt, ext_x, ext_y);
    assert_eq!(
        rt.state.clicked_link.as_deref(),
        Some("https://anvil.example.com/docs")
    );
}

#[test]
fn composer_pointer_scrolls_clicks_focuses_and_retains_draft() {
    let _guard = lock_probe_test();
    let mut rt = new_probe_runtime(false, 1.0);

    let scroll = find_by_key(&rt, "probe-scroll");
    let initial_composer = rt
        .find_by_role("textbox", "Message composer")
        .expect("composer textbox must exist");
    assert!(
        initial_composer.rect[1] + initial_composer.rect[3] > scroll.rect[1] + scroll.rect[3],
        "composer {:?} expected below initial scroll viewport {:?}",
        initial_composer.rect,
        scroll.rect
    );

    // Scroll the composer fully inside the visible scroll viewport using real wheel input.
    let wheel_x = scroll.rect[0] + scroll.rect[2] * 0.5;
    let wheel_y = scroll.rect[1] + scroll.rect[3] * 0.5;
    let mut in_view = false;
    for _ in 0..30 {
        rt.wheel(wheel_x, wheel_y, -160.0);
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        let cur_scroll = find_by_key(&rt, "probe-scroll");
        let cur_composer = rt
            .find_by_role("textbox", "Message composer")
            .expect("composer remains in tree while scrolling");
        if is_rect_inside(cur_composer.rect, cur_scroll.rect) {
            in_view = true;
            break;
        }
    }
    assert!(
        in_view,
        "composer must scroll completely inside probe-scroll viewport before pointer click"
    );

    let scroll_bounds = find_by_key(&rt, "probe-scroll").rect;
    let visible_composer = rt
        .find_by_role("textbox", "Message composer")
        .expect("re-queried composer bounds");
    let cx = visible_composer.rect[0] + visible_composer.rect[2] * 0.5;
    let cy = visible_composer.rect[1] + visible_composer.rect[3] * 0.5;
    assert!(
        cx >= scroll_bounds[0]
            && cx <= scroll_bounds[0] + scroll_bounds[2]
            && cy >= scroll_bounds[1]
            && cy <= scroll_bounds[1] + scroll_bounds[3]
            && cx >= 0.0
            && cx <= DEFAULT_WINDOW_SIZE.0
            && cy >= 0.0
            && cy <= DEFAULT_WINDOW_SIZE.1,
        "composer click point ({cx}, {cy}) must be visible inside scroll viewport {scroll_bounds:?}"
    );

    // Real pointer click only — no forced focus and no Tab fallback.
    click_at(&mut rt, cx, cy);
    assert!(
        rt.find_by_role("textbox", "Message composer")
            .is_ok_and(|el| el.focused),
        "pointer click at ({cx}, {cy}) must focus the composer textbox directly"
    );

    type_str(&mut rt, "Verify composer draft");
    assert_eq!(rt.state.draft.text, "Verify composer draft");

    // Toggle theme via pinned header button and confirm draft survives full rebuild.
    let (toggle_x, toggle_y) = rt
        .find("theme-toggle")
        .expect("pinned theme-toggle remains reachable after scrolling");
    click_at(&mut rt, toggle_x, toggle_y);
    assert!(rt.state.dark);
    assert_eq!(rt.state.draft.text, "Verify composer draft");
}

#[test]
fn keyboard_tab_navigates_to_toggle_and_composer_independently() {
    let _guard = lock_probe_test();
    let mut rt = new_probe_runtime(false, 1.0);

    // First Tab stop lands on theme-toggle; Enter toggles dark mode.
    tap_key(&mut rt, Key::Tab);
    assert!(
        find_by_key(&rt, "theme-toggle").focused,
        "first Tab must focus pinned theme-toggle"
    );
    tap_key(&mut rt, Key::Enter);
    assert!(rt.state.dark, "Enter must toggle theme to dark");

    // Continue Tabbing cleanly by keyboard alone until the composer receives focus.
    let mut composer_focused = false;
    for _ in 0..16 {
        tap_key(&mut rt, Key::Tab);
        if rt
            .find_by_role("textbox", "Message composer")
            .is_ok_and(|el| el.focused)
        {
            composer_focused = true;
            break;
        }
    }
    assert!(
        composer_focused,
        "keyboard Tab traversal must reach Message composer"
    );

    type_str(&mut rt, "Keyboard path");
    assert_eq!(rt.state.draft.text, "Keyboard path");
}

#[test]
fn math_fallback_renders_readable_source_without_worker_or_for_invalid_tex() {
    let _guard = lock_probe_test();
    let uniq = unique_probe_id();
    let inline_tex = format!("\\badmacro_{uniq}{{x}}");
    let display_tex = format!("\\badmacro_{uniq}");
    let fenced_tex = format!("\\brokenfn_{uniq}(x)");
    // A valid control queued after all three invalid jobs gives completion evidence tied to this
    // test's own FIFO jobs, so unrelated global worker notifications cannot satisfy the wait.
    let control_tex = format!("c_{{{uniq}}} = {uniq}");
    let doc = format!(
        "Fallback inline ${inline_tex}$.\n\n\
         $$\n{display_tex}\n$$\n\n\
         ```math\n{fenced_tex}\n```\n\n\
         $$\n{control_tex}\n$$\n"
    );
    let (mut rt, signal) = observed_math_runtime(doc);
    let control_ready = |rt_ref: &Runtime<AppState>| {
        math_img_elements(rt_ref)
            .iter()
            .any(|el| el.label.as_deref() == Some(control_tex.as_str()))
    };

    // Frame 0 keeps readable source for all three invalid math forms and claims no typeset output.
    assert!(
        math_img_elements(&rt).is_empty(),
        "frame 0 must show math fallback, not typeset images"
    );
    let initial_text = collect_text(&rt);
    for expected in [&inline_tex, &display_tex, &fenced_tex] {
        assert!(
            initial_text.contains(expected),
            "frame 0 fallback must keep readable source {expected:?}:\n{initial_text}"
        );
    }

    // Wait on the observable wake registered by the real setup hook; only frame after a real
    // worker completion and wait for this test's own valid control job to appear through the
    // real poll hook. The control is queued after all three invalid jobs, so it cannot render
    // before they have finished.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut wake_events = 0usize;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || !signal.wait_until(wake_events + 1, remaining) {
            break;
        }
        wake_events = signal.count();
        rt.frame(1.0 / 60.0);
        if control_ready(&rt) {
            break;
        }
    }

    assert!(
        wake_events > 0,
        "worker completion must invoke the production setup Waker"
    );
    assert!(
        TEST_POLL_CALLS.with(Cell::get) > 0,
        "production poll hook must run after the worker wake"
    );
    let poll_true_hits = TEST_POLL_TRUE_HITS.with(Cell::get);
    assert!(
        poll_true_hits > 0,
        "production poll hook must report completion, got poll_true_hits={poll_true_hits} wake_events={wake_events}"
    );
    assert!(
        control_ready(&rt),
        "valid control math queued after the invalid jobs must render, got {:?}",
        math_img_elements(&rt)
    );
    let imgs = math_img_elements(&rt);
    assert_eq!(
        imgs.len(),
        1,
        "only the valid control may produce a math image; invalid inline/display/fenced must stay fallback, got {imgs:?}"
    );
    assert_eq!(imgs[0].label.as_deref(), Some(control_tex.as_str()));
    let settled_text = collect_text(&rt);
    for expected in [&inline_tex, &display_tex, &fenced_tex] {
        assert!(
            settled_text.contains(expected),
            "failed math must keep readable fallback source {expected:?}:\n{settled_text}"
        );
    }
}

#[test]
fn visible_single_letter_math_renders_independently_on_cold_start() {
    let _guard = lock_probe_test();
    let doc = "First visible x: $x$ end.\n\n\
               Second visible y: $y$ end.\n\n\
               Third visible z: $z$ end.\n"
        .to_string();
    let (mut rt, signal) = observed_math_runtime(doc);

    assert!(
        math_img_elements(&rt).is_empty(),
        "frame 0 must not claim typeset math images"
    );
    let initial_text = collect_text(&rt);
    for expected in ["$x$", "$y$", "$z$"] {
        assert!(
            initial_text.contains(expected),
            "frame 0 must keep visible symbol fallback source {expected:?}:\n{initial_text}"
        );
    }
    let paragraph_width = |rt_ref: &Runtime<AppState>, prefix: &str| {
        rt_ref
            .elements()
            .into_iter()
            .find(|el| {
                el.role == "text" && el.text.as_deref().is_some_and(|t| t.starts_with(prefix))
            })
            .unwrap_or_else(|| panic!("missing visible symbol paragraph {prefix:?}"))
            .text_size
            .map_or(0.0, |s| s[0])
    };
    let x_initial = paragraph_width(&rt, "First visible x:");
    let y_initial = paragraph_width(&rt, "Second visible y:");
    let z_initial = paragraph_width(&rt, "Third visible z:");
    assert!(x_initial > 0.0 && y_initial > 0.0 && z_initial > 0.0);

    let deadline = Instant::now() + Duration::from_secs(4);
    let mut wake_events = 0usize;
    let mut x_settled = x_initial;
    let mut y_settled = y_initial;
    let mut z_settled = z_initial;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || !signal.wait_until(wake_events + 1, remaining) {
            break;
        }
        wake_events = signal.count();
        rt.frame(1.0 / 60.0);
        x_settled = paragraph_width(&rt, "First visible x:");
        y_settled = paragraph_width(&rt, "Second visible y:");
        z_settled = paragraph_width(&rt, "Third visible z:");
        if x_settled < x_initial
            && y_settled < y_initial
            && z_settled < z_initial
            && TEST_POLL_TRUE_HITS.with(Cell::get) > 0
        {
            break;
        }
    }

    assert!(
        wake_events > 0 && TEST_POLL_TRUE_HITS.with(Cell::get) > 0,
        "production wake/poll hooks must fire for visible symbols (wake_events={wake_events}, poll_true_hits={})",
        TEST_POLL_TRUE_HITS.with(Cell::get)
    );
    assert!(
        x_settled > 0.0 && x_settled < x_initial,
        "visible $x$ paragraph did not compact from its own raw width ({x_initial} -> {x_settled})"
    );
    assert!(
        y_settled > 0.0 && y_settled < y_initial,
        "visible $y$ paragraph did not compact from its own raw width ({y_initial} -> {y_settled})"
    );
    assert!(
        z_settled > 0.0 && z_settled < z_initial,
        "visible $z$ paragraph did not compact from its own raw width ({z_initial} -> {z_settled})"
    );
}

#[test]
fn math_typesets_inline_display_and_fenced_via_wake_and_poll() {
    let _guard = lock_probe_test();
    let uniq = unique_probe_id();
    let first_inline_tex = format!("\\frac{{a_{{{uniq}}}}}{{b_{{{uniq}}}}}");
    let second_inline_tex = format!("\\frac{{c_{{{uniq}}}}}{{d_{{{uniq}}}}}");
    let display_tex = format!("\\int_0^{{{uniq}}} x^2 \\, dx = \\frac{{1}}{{3}}");
    let fenced_tex = format!("f_{{{uniq}}}(x) = \\sum_{{k=0}}^{{2}} \\binom{{2}}{{k}} x^k");
    let doc = format!(
        "First inline probe: ${first_inline_tex}$ end.\n\n\
         Second inline probe: ${second_inline_tex}$ end.\n\n\
         $$\n{display_tex}\n$$\n\n\
         ```math\n{fenced_tex}\n```\n"
    );
    let (mut rt, signal) = observed_math_runtime(doc);

    // Frame 0 on unique expressions starts in readable TeX fallback with 0 typeset math images.
    assert_eq!(
        math_img_elements(&rt).len(),
        0,
        "unique uncached expressions must not already be rasterized on frame 0"
    );
    let initial_text = collect_text(&rt);
    for expected in [
        &first_inline_tex,
        &second_inline_tex,
        &display_tex,
        &fenced_tex,
    ] {
        assert!(
            initial_text.contains(expected),
            "frame 0 must keep readable fallback source {expected:?}:\n{initial_text}"
        );
    }
    let inline_width = |rt_ref: &Runtime<AppState>, prefix: &str| {
        rt_ref
            .elements()
            .into_iter()
            .find(|el| {
                el.role == "text" && el.text.as_deref().is_some_and(|t| t.starts_with(prefix))
            })
            .unwrap_or_else(|| panic!("missing inline math paragraph {prefix:?}"))
            .text_size
            .map_or(0.0, |s| s[0])
    };
    let first_initial_w = inline_width(&rt, "First inline probe:");
    let second_initial_w = inline_width(&rt, "Second inline probe:");
    assert!(first_initial_w > 0.0 && second_initial_w > 0.0);

    // Wait on the observable wake passed through the production setup hook, then let the
    // production poll hook decide whether the view rebuilds. No unattended frame polling.
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut wake_events = 0usize;
    let mut imgs = Vec::new();
    let mut first_settled_w = first_initial_w;
    let mut second_settled_w = second_initial_w;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || !signal.wait_until(wake_events + 1, remaining) {
            break;
        }
        wake_events = signal.count();
        rt.frame(1.0 / 60.0);
        let poll_true_hits = TEST_POLL_TRUE_HITS.with(Cell::get);
        imgs = math_img_elements(&rt);
        first_settled_w = inline_width(&rt, "First inline probe:");
        second_settled_w = inline_width(&rt, "Second inline probe:");
        let labels: Vec<&str> = imgs.iter().filter_map(|el| el.label.as_deref()).collect();
        if labels.contains(&display_tex.as_str())
            && labels.contains(&fenced_tex.as_str())
            && poll_true_hits > 0
            && first_settled_w < first_initial_w
            && second_settled_w < second_initial_w
        {
            break;
        }
    }

    let poll_calls = TEST_POLL_CALLS.with(Cell::get);
    let poll_true_hits = TEST_POLL_TRUE_HITS.with(Cell::get);
    assert!(
        wake_events > 0,
        "worker completion must invoke the observable Waker passed to production setup"
    );
    assert!(
        poll_calls > 0,
        "production poll hook must run after the worker wake"
    );
    assert!(
        poll_true_hits > 0,
        "production poll hook must report MathClient::changed() == true, got poll_true_hits={poll_true_hits} wake_events={wake_events} imgs={}",
        imgs.len()
    );

    // Semantic checks: fallback-only cannot pass. Both display $$ and fenced ```math blocks must
    // materialize as `role="img"` math elements with accessible labels matching their source.
    assert_eq!(
        imgs.len(),
        2,
        "expected both display $$ and fenced ```math blocks to render as math imgs, got {imgs:?}"
    );
    let labels: Vec<&str> = imgs.iter().filter_map(|el| el.label.as_deref()).collect();
    assert!(
        labels.contains(&display_tex.as_str()),
        "missing display math label {display_tex:?} in {labels:?}"
    );
    assert!(
        labels.contains(&fenced_tex.as_str()),
        "missing fenced math label {fenced_tex:?} in {labels:?}"
    );

    // Visual/geometry checks: display & fenced math images have non-zero bounded rects, and each
    // inline paragraph shrinks from its own raw TeX source width once its formula rasterizes.
    for img in &imgs {
        assert!(
            img.rect[2] > 0.0 && img.rect[2] <= CONTENT_MAX_WIDTH && img.rect[3] > 0.0,
            "math img {:?} has invalid rendered rect {:?}",
            img.label,
            img.rect
        );
    }
    assert!(
        first_settled_w > 0.0 && first_settled_w < first_initial_w,
        "first inline math paragraph width did not compact from raw TeX source ({first_initial_w} -> {first_settled_w}); wake_events={wake_events}, poll_true_hits={poll_true_hits}, imgs={}",
        imgs.len()
    );
    assert!(
        second_settled_w > 0.0 && second_settled_w < second_initial_w,
        "second inline math paragraph width did not compact from raw TeX source ({second_initial_w} -> {second_settled_w}); wake_events={wake_events}, poll_true_hits={poll_true_hits}, imgs={}",
        imgs.len()
    );
}
