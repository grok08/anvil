use crate::app::AppState;

/// Deterministic empty shell scene isolated from network and persistence.
pub fn empty(state: &mut AppState) {
    *state = AppState::default();
}

/// Deterministic dark-palette scene exercising OpenMono code faces and Anvil dark tokens.
pub fn theme_dark(state: &mut AppState) {
    *state = AppState {
        dark: true,
        ..AppState::default()
    };
}

/// Named scene entry (`(scene_name, setup_fn)`).
pub type SceneEntry = (&'static str, fn(&mut AppState));

/// Registered deterministic scenes for headless snapshots and inspection.
pub const SCENES: &[SceneEntry] = &[("empty", empty), ("theme-dark", theme_dark)];
