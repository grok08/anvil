use rune::tok::{TextStyle, type_};
use rune::{App, AppSpec, Cx, El, Tx, Waker, col, el, row, text};
use rune_kit::math;

use crate::scenes;
use crate::theme::{self, AnvilKit};

pub const DEFAULT_WINDOW_SIZE: (f32, f32) = (1024.0, 720.0);
pub const CONTENT_MAX_WIDTH: f32 = 736.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SceneMode {
    #[default]
    Shell,
    RenderingProbe,
}

#[derive(Clone, Default)]
pub struct MathClient(pub std::sync::Arc<math::Client>);

impl std::fmt::Debug for MathClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MathClient").finish()
    }
}

impl PartialEq for MathClient {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppState {
    pub activations: u32,
    pub dark: bool,
    pub scene: SceneMode,
    pub clicked_link: Option<String>,
    pub draft: rune::TextEdit,
    pub math: MathClient,
}

/// Builds the root element tree for `anvil-desktop`.
pub fn view(state: &AppState, cx: &mut Cx<AppState>) -> El {
    match state.scene {
        SceneMode::Shell => shell_view(state, cx),
        SceneMode::RenderingProbe => crate::views::probe::view(state, cx),
    }
}

fn shell_view(state: &AppState, _cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let action_text = if state.activations == 0 {
        "Activate control".to_string()
    } else {
        format!("Activated ({})", state.activations)
    };
    let theme_name = if state.dark { "dark" } else { "light" };
    let toggle_label = if state.dark {
        "Theme: Dark"
    } else {
        "Theme: Light"
    };

    let action_button = el()
        .key("shell-action")
        .role("button")
        .label("Verify focus action")
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(16.0)
        .py(10.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_accent)
        .on_press(|s: &mut AppState| s.activations += 1)
        .child(
            text(action_text)
                .font(kit.ty.ui_medium)
                .color(kit.c.submit_fg),
        );

    let theme_toggle = el()
        .key("theme-toggle")
        .role("switch")
        .label(format!("Toggle dark theme ({toggle_label})"))
        .checked(state.dark)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(16.0)
        .py(10.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong)
        .on_press(|s: &mut AppState| s.dark = !s.dark)
        .child(
            text(toggle_label)
                .font(kit.ty.ui_medium)
                .color(tokens.secondary_foreground),
        );

    let controls = row()
        .key("shell-controls")
        .gap(12.0)
        .child(action_button)
        .child(theme_toggle);

    let mono_regular = kit.ty.mono;
    let mono_bold = TextStyle {
        weight: 700.0,
        ..mono_regular
    };
    let mono_italic = mono_regular.italic();

    let code_sample = col()
        .key("code-sample-card")
        .role("region")
        .label("Code sample")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text("Code sample · OpenMono")
                .key("code-sample-label")
                .font(kit.ty.small_medium)
                .color(kit.c.text_accent),
        )
        .child(
            text("fn theme_token(dark: bool) -> &'static str { \"#000000\" }")
                .key("code-sample-regular")
                .font(mono_regular)
                .color(kit.c.text_base),
        )
        .child(
            text("// Bold: OpenMono 700 — 0123456789 != === ->")
                .key("code-sample-bold")
                .font(mono_bold)
                .color(kit.c.text_base),
        )
        .child(
            text("/* Italic: café — λx. x + 1 */")
                .key("code-sample-italic")
                .font(mono_italic)
                .color(kit.c.text_muted),
        );

    let content_region = col()
        .key("content-region")
        .role("region")
        .label("Anvil Workspace")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .min_h(0.0)
        .padding(24.0)
        .gap(16.0)
        .radius(kit.radius.lg)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text("Anvil Desktop")
                .key("shell-title")
                .role("heading")
                .font(type_::TITLE)
                .color(kit.c.text_base),
        )
        .child(
            text(format!(
                "Shell ready (activations: {}, theme: {})",
                state.activations, theme_name
            ))
            .key("shell-status")
            .font(kit.ty.ui)
            .color(kit.c.text_muted),
        )
        .child(controls)
        .child(
            text("Unicode coverage: café — naïve · λx → x · αβγ · 日本語 · ✓")
                .key("non-ascii-sample")
                .font(kit.ty.ui)
                .color(kit.c.text_base),
        )
        .child(code_sample)
        .child(
            text("OpenMono 1.001 (SIL OFL 1.1) · System sans + glyph fallback")
                .key("font-license")
                .font(kit.ty.caption())
                .color(kit.c.text_faint),
        );

    col()
        .key("shell")
        .role("main")
        .label("Anvil Desktop")
        .w_full()
        .h_full()
        .fill(kit.c.page)
        .padding(24.0)
        .items_center()
        .justify_center()
        .child(content_region)
}

/// Wire the `MathClient` waker into Rune's frame loop so background Wasmi math notifies the view.
pub fn setup_math_waker(state: &mut AppState, wake: Waker) {
    state.math.0.set_waker(wake);
}

/// Poll hook reporting finished background math renders so Rune commits updated equation tiles.
pub fn poll_math_changes(state: &mut AppState, _t: f64, _tx: &mut Tx) -> bool {
    state.math.0.changed()
}

/// Returns the deterministic `AppSpec` with registered scenes and bundled OpenMono faces.
pub fn app_spec() -> AppSpec<AppState> {
    AppSpec {
        scenes: scenes::SCENES,
        fonts: theme::BUNDLED_FONT_FACES,
        families: (theme::SANS_FAMILY_STACK, theme::MONO_FAMILY_STACK),
        setup: Some(setup_math_waker),
        poll: Some(poll_math_changes),
        ..AppSpec::new("Anvil", DEFAULT_WINDOW_SIZE, AppState::default, view)
    }
}

/// Builds the Rune `App` configured for keyboard-accessible shell navigation.
pub fn app() -> App<AppState> {
    App::new(app_spec()).tab_visits_controls(true)
}

/// Builds the Rune `App` seeded with `scene` before `setup` runs.
pub fn app_with_scene(scene: fn(&mut AppState)) -> App<AppState> {
    let mut state = AppState::default();
    scene(&mut state);
    app().with_state(state)
}

/// Starts the desktop application, forwarding Rune CLI/tooling flags.
pub fn run() {
    app().run();
}
