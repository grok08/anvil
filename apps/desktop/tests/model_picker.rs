use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{ModelCatalog, ThreadSummary};
use anvil_client::protocol::memory::Project;
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::{ClientError, Health};
use anvil_desktop::app::{AppState, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::topbar::{
    format_context, format_model_label, model_matches_query, model_option_key, picker_option_keys,
    provider_label,
};
use anvil_desktop::worker::{FakeClock, RuntimeState, Transport};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Key, KeyEvent, Mods, Runtime};

fn test_profile(
    id: &str,
    provider: &str,
    tier: ModelTier,
    context_window: u32,
    native_reasoning: bool,
) -> ModelProfile {
    ModelProfile {
        id: id.to_owned(),
        provider: provider.to_owned(),
        tier: Some(tier),
        context_window,
        effective_context_budget: context_window.saturating_mul(3) / 4,
        capabilities: ModelCapabilities {
            native_reasoning,
            strict_json_schema: true,
            parallel_tool_calls: true,
            vision: false,
        },
        calibration: ModelCalibration {
            verbosity_bias: VerbosityBias::Balanced,
            needs_explicit_outline_on_deep: false,
            needs_critic_on_deep: false,
            recommended_temperature: 0.2,
            max_tool_schema_depth: 4,
            helper_max_output_tokens: None,
        },
    }
}

fn test_catalog(default_model_id: &str, models: Vec<ModelProfile>) -> ModelCatalog {
    ModelCatalog {
        default_model_id: default_model_id.to_owned(),
        models,
        skills: Vec::new(),
        quota: None,
    }
}

fn refreshed_catalog() -> ModelCatalog {
    test_catalog(
        "github-copilot/gpt-5.1",
        vec![
            test_profile(
                "github-copilot/gpt-5.1",
                "github-copilot",
                ModelTier::Frontier,
                256_000,
                true,
            ),
            test_profile(
                "github-copilot/hy4-fast",
                "github-copilot",
                ModelTier::Fast,
                64_000,
                false,
            ),
        ],
    )
}

#[derive(Default)]
struct RefreshTransport {
    catalogs: Mutex<VecDeque<Result<ModelCatalog, &'static str>>>,
    total_calls: Mutex<usize>,
}

impl RefreshTransport {
    fn new(catalogs: Vec<Result<ModelCatalog, &'static str>>) -> Self {
        Self {
            catalogs: Mutex::new(catalogs.into()),
            total_calls: Mutex::new(0),
        }
    }

    fn bump(&self) {
        *self
            .total_calls
            .lock()
            .unwrap_or_else(|err| err.into_inner()) += 1;
    }

    fn total_calls(&self) -> usize {
        *self
            .total_calls
            .lock()
            .unwrap_or_else(|err| err.into_inner())
    }
}

impl std::fmt::Debug for RefreshTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RefreshTransport")
            .field("total_calls", &self.total_calls())
            .finish()
    }
}

impl Transport for RefreshTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.bump();
        Ok(Health {
            ok: true,
            version: "test".to_owned(),
        })
    }

    fn catalog(&self) -> Result<ModelCatalog, ClientError> {
        self.bump();
        self.catalogs
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .pop_front()
            .unwrap_or(Err("no scripted catalog response"))
            .map_err(|reason| ClientError::InvalidRequest {
                parameter: "catalog",
                reason,
            })
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        self.bump();
        Ok(Vec::new())
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        self.bump();
        Ok(Vec::new())
    }
}

fn models_state() -> AppState {
    let mut state = AppState::default();
    scenes::models(&mut state);
    state
}

fn render(state: AppState, dark: bool) -> Runtime<AppState> {
    let mut rt = app()
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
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

fn all_text(rt: &Runtime<AppState>) -> String {
    rt.elements()
        .into_iter()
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
}

fn type_text(rt: &mut Runtime<AppState>, text: &str) {
    for ch in text.chars() {
        press_key(rt, Key::Text(ch.to_string()));
    }
}

fn click_at(rt: &mut Runtime<AppState>, x: f32, y: f32) {
    rt.pointer_move(x, y);
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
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
    click_at(rt, x, y);
}

fn wait_for_applied(rt: &mut Runtime<AppState>, target: u64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        rt.frame(1.0 / 60.0);
        if rt.state.runtime.applied_messages() >= target {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {target} applied replies, got {}",
            rt.state.runtime.applied_messages()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn labels_context_and_filter_match_ids_titles_and_provider_labels() {
    let auto = format_model_label("auto");
    assert_eq!(auto.title, "Auto");
    assert_eq!(auto.provider, "hybrid");

    let deepseek = format_model_label("opencode-go/deepseek-v4.1-flash");
    assert_eq!(deepseek.title, "Deepseek v4.1 Flash");
    assert_eq!(deepseek.provider, "opencode-go");
    assert_eq!(provider_label("opencode-go"), "OpenCode Go");
    assert_eq!(provider_label("github-copilot"), "GitHub Copilot");
    assert_eq!(
        format_model_label("github-copilot/hy4-fast").title,
        "HY4 Fast"
    );
    assert_eq!(format_model_label("local-only").provider, "local");
    assert_eq!(format_context(128_000), "128k context");
    assert_eq!(format_context(512), "512 context");

    let glm = test_profile(
        "opencode-go/glm-5",
        "opencode-go",
        ModelTier::Balanced,
        200_000,
        false,
    );
    assert!(model_matches_query(&glm, "GLM"));
    assert!(model_matches_query(&glm, "glm 5"));
    assert!(model_matches_query(&glm, "OPENCODE"));
    assert!(model_matches_query(&glm, "opencode-go/glm-5"));
    assert!(!model_matches_query(&glm, "gpt"));
    assert!(model_matches_query(&glm, "   "));
}

#[test]
fn keyboard_selects_filtered_model_and_updates_label_and_request_id() {
    let mut state = models_state();
    state.close_model_picker();
    let mut rt = render(state, false);
    assert!(!rt.state.model_picker_open);

    // The top bar trigger is the first tab stop in the workspace.
    press_key(&mut rt, Key::Tab);
    let trigger = find_by_key(&rt, "model-picker-trigger");
    assert!(trigger.focused, "first Tab must focus the model trigger");
    assert!(
        trigger
            .label
            .as_deref()
            .unwrap_or_default()
            .contains("Deepseek v4.1 Flash"),
        "trigger label must show the formatted selected model: {:?}",
        trigger.label
    );

    press_key(&mut rt, Key::Enter);
    assert!(rt.state.model_picker_open, "Enter on trigger opens picker");
    assert!(has_key(&rt, "model-search"));
    assert!(has_key(&rt, "model-picker"));

    // Typing goes into the focused search field and filters case-insensitively.
    type_text(&mut rt, "GpT");
    assert_eq!(rt.state.model_filter.text, "GpT");
    let gpt_key = model_option_key("github-copilot/gpt-5.1");
    assert!(
        has_key(&rt, &gpt_key),
        "filtered GPT model option must render"
    );
    assert!(!has_key(
        &rt,
        &model_option_key("opencode-go/deepseek-v4.1-flash")
    ));
    assert!(!has_key(&rt, &model_option_key("opencode-go/glm-5")));
    assert!(has_key(&rt, &model_option_key("auto")));

    // Tab moves from search to Auto, then to the filtered GPT model.
    press_key(&mut rt, Key::Tab);
    assert!(
        find_by_key(&rt, &model_option_key("auto")).focused,
        "first Tab from search focuses Auto"
    );
    press_key(&mut rt, Key::Tab);
    assert!(
        find_by_key(&rt, &gpt_key).focused,
        "second Tab focuses the filtered GPT model"
    );

    press_key(&mut rt, Key::Enter);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.model_picker_open, "selection closes the picker");
    assert_eq!(
        rt.state.selected_model,
        Some(ModelSelection::Provider(
            "github-copilot/gpt-5.1".to_owned()
        ))
    );
    assert_eq!(
        rt.state.selected_model_request_id(),
        "github-copilot/gpt-5.1",
        "request ID must preserve the exact provider wire ID"
    );
    let trigger = find_by_key(&rt, "model-picker-trigger");
    assert!(trigger.focused, "focus returns to the model trigger");
    let trigger_label = trigger.label.unwrap_or_default();
    assert!(trigger_label.contains("GPT 5.1"), "{trigger_label}");
    assert!(
        trigger_label.contains("GitHub Copilot"),
        "trigger must show provider hint: {trigger_label}"
    );
    assert!(all_text(&rt).contains("GPT 5.1"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn escape_dismisses_picker_without_changing_selection_and_reopens_cleanly() {
    let mut state = models_state();
    state.close_model_picker();
    let before_model = state.selected_model.clone();
    let before_request_id = state.selected_model_request_id();
    let before_seq = state.selection_seq;
    let mut rt = render(state, false);

    press_key(&mut rt, Key::Tab);
    press_key(&mut rt, Key::Enter);
    assert!(rt.state.model_picker_open);
    type_text(&mut rt, "gpt");
    assert_eq!(rt.state.model_filter.text, "gpt");

    press_key(&mut rt, Key::Escape);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.model_picker_open, "Escape must close the picker");
    assert!(!has_key(&rt, "model-picker"));
    assert_eq!(rt.state.selected_model, before_model);
    assert_eq!(rt.state.selected_model_request_id(), before_request_id);
    assert_eq!(rt.state.selection_seq, before_seq);
    assert_eq!(rt.state.model_filter.text, "");
    assert!(
        find_by_key(&rt, "model-picker-trigger").focused,
        "Escape restores focus to the trigger"
    );

    // Reopening starts with an empty filter and all options available.
    press_key(&mut rt, Key::Enter);
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.model_picker_open);
    assert_eq!(rt.state.model_filter.text, "");
    assert!(has_key(&rt, &model_option_key("github-copilot/gpt-5.1")));
    assert!(has_key(
        &rt,
        &model_option_key("opencode-go/deepseek-v4.1-flash")
    ));
    assert!(has_key(&rt, &model_option_key("auto")));

    // Escape also works while focus is on an option inside the picker.
    press_key(&mut rt, Key::Down);
    let auto_key = model_option_key("auto");
    assert!(
        find_by_key(&rt, &auto_key).focused,
        "Down from search focuses the first option"
    );
    press_key(&mut rt, Key::Escape);
    assert!(!rt.state.model_picker_open);
    assert_eq!(rt.state.selected_model, before_model);
    assert_eq!(rt.state.selection_seq, before_seq);

    // Space selects a focused option after reopening and filtering.
    press_key(&mut rt, Key::Enter);
    type_text(&mut rt, "hy4");
    press_key(&mut rt, Key::Down);
    press_key(&mut rt, Key::Down);
    let hy4_key = model_option_key("github-copilot/hy4-fast");
    assert!(
        find_by_key(&rt, &hy4_key).focused,
        "Down x2 from search reaches the single filtered model"
    );
    press_key(&mut rt, Key::Text(" ".into()));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.model_picker_open);
    assert_eq!(
        rt.state.selected_model_request_id(),
        "github-copilot/hy4-fast"
    );
    assert!(has_key(&rt, "model-picker-trigger"));
}

#[test]
fn refreshed_catalog_removing_selected_model_falls_back_to_server_default() {
    let fake = Arc::new(RefreshTransport::new(vec![Ok(refreshed_catalog())]));
    let mut runtime =
        RuntimeState::with_transport_and_clock(fake.clone(), Arc::new(FakeClock::new(0.0)));
    runtime.connect("http://127.0.0.1:3001").unwrap();
    let mut state = AppState::with_runtime(runtime);
    scenes::models(&mut state);
    state.close_model_picker();

    let mut rt = app()
        .with_state(state)
        .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(fake.total_calls(), 0);
    assert_eq!(
        rt.state.selected_model_request_id(),
        "opencode-go/deepseek-v4.1-flash"
    );

    assert!(rt.state.reconnect("http://127.0.0.1:3001").is_ok());
    wait_for_applied(&mut rt, 4);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert_eq!(
        rt.state.selected_model,
        Some(ModelSelection::Provider(
            "github-copilot/gpt-5.1".to_owned()
        )),
        "unavailable selected model must fall back to the server default"
    );
    assert_eq!(
        rt.state.selected_model_request_id(),
        "github-copilot/gpt-5.1"
    );
    let notice = rt
        .state
        .model_fallback_notice
        .clone()
        .expect("fallback notice must be recorded");
    assert!(
        notice.contains("opencode-go/deepseek-v4.1-flash"),
        "{notice}"
    );
    assert!(notice.contains("github-copilot/gpt-5.1"), "{notice}");
    let notice_el = find_by_key(&rt, "model-fallback-notice");
    assert_eq!(notice_el.text.as_deref(), Some(notice.as_str()));
    assert!(rt.a11y_json().contains(&notice));
    let trigger = find_by_key(&rt, "model-picker-trigger");
    let trigger_label = trigger.label.unwrap_or_default();
    assert!(trigger_label.contains("GPT 5.1"), "{trigger_label}");
    assert!(trigger_label.contains("Server default"), "{trigger_label}");

    // Reopening the picker lists the refreshed catalog without the removed model.
    click_key(&mut rt, "model-picker-trigger");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.model_picker_open);
    assert!(!has_key(
        &rt,
        &model_option_key("opencode-go/deepseek-v4.1-flash")
    ));
    assert!(has_key(&rt, &model_option_key("github-copilot/gpt-5.1")));
    assert!(has_key(&rt, &model_option_key("github-copilot/hy4-fast")));
    assert!(has_key(&rt, &model_option_key("auto")));

    // Explicitly selecting a model clears the fallback notice.
    click_key(&mut rt, &model_option_key("auto"));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.model_picker_open);
    assert_eq!(rt.state.selected_model, Some(ModelSelection::Auto));
    assert_eq!(rt.state.selected_model_request_id(), "auto");
    assert_eq!(rt.state.model_fallback_notice, None);
    assert!(!has_key(&rt, "model-fallback-notice"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn refreshed_catalog_without_server_default_falls_back_to_auto() {
    let catalog = test_catalog(
        "missing-default",
        vec![test_profile(
            "opencode-go/glm-5",
            "opencode-go",
            ModelTier::Balanced,
            200_000,
            false,
        )],
    );
    let fake = Arc::new(RefreshTransport::new(vec![Ok(catalog)]));
    let mut runtime =
        RuntimeState::with_transport_and_clock(fake.clone(), Arc::new(FakeClock::new(0.0)));
    runtime.connect("http://127.0.0.1:3001").unwrap();
    let mut state = AppState::with_runtime(runtime);
    scenes::models(&mut state);

    let mut rt = app()
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.state.reconnect("http://127.0.0.1:3001").is_ok());
    wait_for_applied(&mut rt, 4);
    rt.settle_all();
    rt.frame(1.0 / 60.0);

    assert_eq!(rt.state.selected_model, Some(ModelSelection::Auto));
    assert_eq!(rt.state.selected_model_request_id(), "auto");
    let notice = rt
        .state
        .model_fallback_notice
        .clone()
        .expect("fallback notice");
    assert!(
        notice.contains("opencode-go/deepseek-v4.1-flash"),
        "{notice}"
    );
    assert!(notice.contains("switched to auto"), "{notice}");
    assert!(rt.a11y_json().contains(&notice));
}

#[test]
fn empty_catalog_renders_auto_with_clear_empty_state() {
    let mut state = models_state();
    let catalog = state.catalog.as_mut().expect("models scene catalog");
    catalog.default_model_id = "auto".to_owned();
    catalog.models.clear();
    state.selected_model = Some(ModelSelection::Auto);
    state.model_picker_open = true;

    let mut rt = render(state, false);
    assert_eq!(rt.state.selected_model_request_id(), "auto");
    let text = all_text(&rt);
    assert!(text.contains("Auto"), "{text}");
    assert!(text.contains("hybrid"), "{text}");
    assert!(
        text.contains("No models are available in the catalog."),
        "{text}"
    );
    assert!(has_key(&rt, "model-picker-empty"));
    assert!(has_key(&rt, &model_option_key("auto")));
    assert!(
        rt.elements().iter().all(|element| element
            .key
            .as_deref()
            .is_none_or(|key| !key.starts_with("model-group-"))),
        "empty catalog must not render provider groups"
    );
    let auto = find_by_key(&rt, &model_option_key("auto"));
    assert_eq!(
        auto.description.as_deref(),
        Some("Selected model. Request ID: auto")
    );
    assert!(
        auto.label
            .as_deref()
            .unwrap_or_default()
            .contains("Selected"),
        "selected state must be conveyed without color alone: {:?}",
        auto.label
    );
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );

    // Auto can still be chosen from the empty catalog and closes the picker.
    press_key(&mut rt, Key::Tab);
    let keys = picker_option_keys(&rt.state);
    assert_eq!(keys, vec![model_option_key("auto")]);
    click_key(&mut rt, &model_option_key("auto"));
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.model_picker_open);
    assert_eq!(rt.state.selected_model, Some(ModelSelection::Auto));
    assert_eq!(rt.state.selected_model_request_id(), "auto");
}

#[test]
fn theme_toggle_preserves_selected_model_and_selection_seq() {
    let mut state = models_state();
    state.close_model_picker();
    state.select_model(ModelSelection::Provider("opencode-go/glm-5".to_owned()));
    let seq = state.selection_seq;
    let mut rt = render(state, false);

    assert!(!rt.state.dark);
    click_key(&mut rt, "theme-toggle");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(rt.state.dark);
    assert_eq!(
        rt.state.selected_model,
        Some(ModelSelection::Provider("opencode-go/glm-5".to_owned()))
    );
    assert_eq!(rt.state.selected_model_request_id(), "opencode-go/glm-5");
    assert_eq!(
        rt.state.selection_seq, seq,
        "theme changes must not advance model selection sequence"
    );
    let trigger = find_by_key(&rt, "model-picker-trigger");
    let label = trigger.label.unwrap_or_default();
    assert!(label.contains("GLM 5"), "{label}");
    assert!(label.contains("OpenCode Go"), "{label}");
    assert!(all_text(&rt).contains("Theme: Dark"));

    click_key(&mut rt, "theme-toggle");
    rt.settle_all();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.dark);
    assert_eq!(rt.state.selected_model_request_id(), "opencode-go/glm-5");
    assert_eq!(rt.state.selection_seq, seq);
    assert!(all_text(&rt).contains("Theme: Light"));
    assert!(
        rt.overflow_warnings().is_empty(),
        "{:?}",
        rt.overflow_warnings()
    );
}

#[test]
fn models_scene_is_registered_zero_network_and_renders_cleanly() {
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "models"),
        "models scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "models"),
        "models scene must be registered in scenes::SCENES"
    );

    let fake = Arc::new(RefreshTransport::new(Vec::new()));
    for dark in [false, true] {
        let mut runtime =
            RuntimeState::with_transport_and_clock(fake.clone(), Arc::new(FakeClock::new(0.0)));
        runtime.connect("http://127.0.0.1:3001").unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::models(&mut state);
        state.dark = dark;
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.runtime.generation(), 1);
        assert!(state.startup_suppressed);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.model_picker_open);
        assert_eq!(state.catalog_status, LoadState::Ready);
        assert!(state.model_picker_open);
        assert_eq!(
            state.selected_model_request_id(),
            "opencode-go/deepseek-v4.1-flash"
        );

        let mut rt = app()
            .with_state(state)
            .headless_runtime_with_on_ready(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);

        assert_eq!(
            fake.total_calls(),
            0,
            "models scene must make zero network requests"
        );
        assert!(
            rt.overflow_warnings().is_empty(),
            "models scene overflow at dark={dark}: {:?}",
            rt.overflow_warnings()
        );
        let text = all_text(&rt);
        for expected in [
            "Auto",
            "hybrid",
            "OpenCode Go",
            "GitHub Copilot",
            "Deepseek v4.1 Flash",
            "GLM 5",
            "GPT 5.1",
            "HY4 Fast",
            "reasoning",
            "128k context",
            "200k context",
            "256k context",
            "64k context",
            "Server default",
            if dark { "Theme: Dark" } else { "Theme: Light" },
        ] {
            assert!(
                text.contains(expected),
                "models scene missing {expected:?} at dark={dark}:\n{text}"
            );
        }
        assert!(has_key(&rt, "model-picker"));
        assert!(has_key(&rt, "model-search"));
        assert!(has_key(&rt, "model-picker-trigger"));
        assert!(has_key(&rt, &model_option_key("auto")));
        assert!(has_key(&rt, &model_option_key("opencode-go/glm-5")));
        assert!(has_key(&rt, &model_option_key("github-copilot/hy4-fast")));
        let trigger = find_by_key(&rt, "model-picker-trigger");
        let label = trigger.label.unwrap_or_default();
        assert!(label.contains("Deepseek v4.1 Flash"), "{label}");
        assert!(label.contains("OpenCode Go"), "{label}");
        assert!(label.contains("Server default"), "{label}");
        let a11y = rt.a11y_json();
        assert!(a11y.contains("Choose model"));
        assert!(a11y.contains("Search models"));
    }
}
