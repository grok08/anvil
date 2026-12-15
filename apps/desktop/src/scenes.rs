use crate::app::{AppState, SceneMode};

/// Deterministic empty shell scene isolated from network and persistence, preserving any
/// registered `MathClient` waker.
pub fn empty(state: &mut AppState) {
    let math = state.math.clone();
    *state = AppState {
        math,
        ..AppState::default()
    };
}

/// Deterministic dark-palette scene exercising OpenMono code faces and Anvil dark tokens.
pub fn theme_dark(state: &mut AppState) {
    let math = state.math.clone();
    *state = AppState {
        dark: true,
        math,
        ..AppState::default()
    };
}

/// Deterministic rendering probe scene with Markdown, math, Mermaid, links, charts, and composer.
pub fn rendering(state: &mut AppState) {
    let math = state.math.clone();
    *state = AppState {
        scene: SceneMode::RenderingProbe,
        math,
        ..AppState::default()
    };
}

/// Named scene entry (`(scene_name, setup_fn)`).
pub type SceneEntry = (&'static str, fn(&mut AppState));

/// Registered deterministic scenes for headless snapshots and inspection.
pub const SCENES: &[SceneEntry] = &[
    ("empty", empty),
    ("theme-dark", theme_dark),
    ("rendering", rendering),
];
