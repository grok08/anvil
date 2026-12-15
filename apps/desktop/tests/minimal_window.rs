use anvil_desktop::app::{CONTENT_MAX_WIDTH, DEFAULT_WINDOW_SIZE};
use anvil_desktop::{AppState, app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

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
}

#[test]
fn empty_scene_is_registered_and_deterministic() {
    let spec = app_spec();
    let (_, apply_empty) = spec
        .scenes
        .iter()
        .find(|(name, _)| *name == "empty")
        .copied()
        .expect("empty scene must be registered");

    let mut state = AppState {
        activations: 7,
        ..AppState::default()
    };
    apply_empty(&mut state);
    assert_eq!(state, AppState::default());
}

#[test]
fn tree_contains_expected_label_and_bounded_content_region() {
    let mut rt = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);

    let main_shell = rt
        .find_by_role("main", "Anvil Desktop")
        .expect("main shell landmark with expected label");
    assert_eq!(main_shell.key.as_deref(), Some("shell"));

    let region = rt
        .find_by_role("region", "Anvil Workspace")
        .expect("bounded workspace content region");
    assert_eq!(region.key.as_deref(), Some("content-region"));
    let region_width = region.rect[2];
    assert!(
        region_width > 0.0 && region_width <= CONTENT_MAX_WIDTH,
        "content region width {region_width} must stay bounded within {CONTENT_MAX_WIDTH}"
    );
    assert!(
        region.rect[0] >= 0.0 && region.rect[0] + region_width <= DEFAULT_WINDOW_SIZE.0,
        "content region {:?} must stay inside window width {}",
        region.rect,
        DEFAULT_WINDOW_SIZE.0
    );

    let action = rt
        .find_by_role("button", "Verify focus action")
        .expect("accessible focusable action button");
    assert!(action.focusable, "action button must be focusable");

    let a11y_json = rt.a11y_json();
    assert!(a11y_json.contains("Anvil Desktop"));
    assert!(a11y_json.contains("Anvil Workspace"));
    assert!(a11y_json.contains("Verify focus action"));
}

#[test]
fn keyboard_activation_changes_state_exactly_once() {
    // Enter activation after Tab focus
    let mut rt_enter = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt_enter.frame(0.0);
    assert_eq!(rt_enter.state.activations, 0);

    press_key(&mut rt_enter, Key::Tab);
    let focused_enter = rt_enter
        .elements()
        .into_iter()
        .find(|el| el.key.as_deref() == Some("shell-action"))
        .expect("shell-action element present");
    assert!(
        focused_enter.focused,
        "Tab must focus the accessible shell-action control"
    );

    press_key(&mut rt_enter, Key::Enter);
    assert_eq!(
        rt_enter.state.activations, 1,
        "Enter activation must change state exactly once"
    );

    // Space activation after Tab focus
    let mut rt_space = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt_space.frame(0.0);
    press_key(&mut rt_space, Key::Tab);
    press_key(&mut rt_space, Key::Text(" ".into()));
    assert_eq!(
        rt_space.state.activations, 1,
        "Space activation must change state exactly once"
    );
}

#[test]
fn two_runs_agree_on_semantic_tree() {
    let run_once = || {
        let mut rt = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
        scenes::empty(&mut rt.state);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        (rt.a11y_json(), rt.accessibility_json())
    };

    let (a11y_a, json_a) = run_once();
    let (a11y_b, json_b) = run_once();
    assert_eq!(a11y_a, a11y_b, "two runs must agree on a11y_json");
    assert_eq!(json_a, json_b, "two runs must agree on accessibility_json");
}

#[test]
fn window_close_request_closes_cleanly() {
    let mut rt = app().headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);
}
