//! In-window keyboard shortcuts, quick switcher state and Escape routing.
//!
//! Shortcuts use platform chord semantics: Cmd on macOS (`cmd + logo`) and Ctrl on
//! Windows/Linux (`cmd + ctrl`) with no other modifiers. No system-wide shortcuts are
//! registered; every key is handled by the focused window through Rune's key routing.

use anvil_client::protocol::api::ThreadSummary;
use rune::{Key, KeyEvent, KeyPlatform, Mods, Tx};

use crate::app::{AppState, SceneMode};
use crate::views::composer::COMPOSER_INPUT_KEY;
use crate::views::dialogs::switcher::{SWITCHER_CLOSE_KEY, SWITCHER_SEARCH_KEY};
use crate::views::topbar::{
    COPILOT_TRIGGER_KEY, MCP_SETTINGS_TRIGGER_KEY, MEMORY_INSPECTOR_TRIGGER_KEY,
    MEMORY_MODE_TRIGGER_KEY, MODEL_PICKER_TRIGGER_KEY, SETTINGS_TRIGGER_KEY,
};

/// Quick switcher overlay state. The query is local UI state and never leaves this window.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct QuickSwitcherUi {
    pub open: bool,
    pub query: rune::TextEdit,
    pub selected_thread_id: Option<String>,
    /// Element key focused before the switcher opened, restored on dismissal/selection.
    pub return_focus: Option<String>,
    /// Increments each time the switcher opens from closed; used for deterministic tests.
    pub session: u64,
}

/// One-shot global shortcut resolved from an exact platform chord.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalShortcut {
    NewChat,
    ToggleSidebar,
    QuickSwitcher,
}

/// Whether a key event is exactly the platform's primary shortcut modifier with no other
/// modifiers. Rune reports Ctrl on Windows/Linux as `mods.cmd + mods.ctrl` and Cmd on macOS as
/// `mods.cmd + mods.logo`; scripts or tests may also report the bare `mods.cmd` primary.
pub fn exact_primary_modifier(mods: Mods, platform: KeyPlatform) -> bool {
    if mods.alt || mods.shift {
        return false;
    }
    let bare_primary = mods.cmd && !mods.ctrl && !mods.logo;
    match platform {
        KeyPlatform::Mac => bare_primary || (mods.cmd && mods.logo && !mods.ctrl),
        KeyPlatform::Windows | KeyPlatform::Linux => {
            bare_primary || (mods.cmd && mods.ctrl && !mods.logo)
        }
    }
}

/// Resolves N, B and K under the platform's primary modifier without accepting extra modifiers.
pub fn shortcut_for_event(ev: &KeyEvent, platform: KeyPlatform) -> Option<GlobalShortcut> {
    if !exact_primary_modifier(ev.mods, platform) {
        return None;
    }
    let Key::Command(letter) = ev.key else {
        return None;
    };
    match letter.to_ascii_lowercase() {
        'n' => Some(GlobalShortcut::NewChat),
        'b' => Some(GlobalShortcut::ToggleSidebar),
        'k' => Some(GlobalShortcut::QuickSwitcher),
        _ => None,
    }
}

/// True while any app text field holds an active IME composition. Global key handlers stay out
/// of the way of the input method until the composition is committed or cancelled.
pub fn any_text_composing(state: &AppState) -> bool {
    let project_composing = state.project_editor.as_ref().is_some_and(|editor| {
        editor.name.is_composing()
            || editor.description.is_composing()
            || editor.custom_instructions.is_composing()
    });
    let profile = &state.memory_facts.profile;
    state.draft.is_composing()
        || state.switcher.query.is_composing()
        || state.model_filter.is_composing()
        || state.server_url_input.is_composing()
        || state.rename_title.is_composing()
        || project_composing
        || profile.custom_instructions.is_composing()
        || profile.tone.is_composing()
        || profile.new_domain.is_composing()
        || state.memory_facts.new_entity.is_composing()
        || state.memory_facts.new_statement.is_composing()
        || state.memory_facts.editing_statement.is_composing()
        || state.memory_manage.feedback_note.is_composing()
}

/// Case-insensitive title filter over the loaded thread list, preserving list order and stable
/// thread IDs. Removed threads are excluded even if a stale list still contains them.
pub fn switcher_results(state: &AppState) -> Vec<&ThreadSummary> {
    let Some(threads) = state.threads.as_ref() else {
        return Vec::new();
    };
    let needle = state.switcher.query.text.trim().to_lowercase();
    threads
        .iter()
        .filter(|thread| !state.removed_thread_ids.contains(&thread.id))
        .filter(|thread| needle.is_empty() || thread.title.to_lowercase().contains(&needle))
        .collect()
}

fn switcher_result_ids(state: &AppState) -> Vec<String> {
    switcher_results(state)
        .into_iter()
        .map(|thread| thread.id.clone())
        .collect()
}

/// Currently highlighted thread ID; falls back to the first result if the stored selection no
/// longer matches the query.
pub fn effective_switcher_selected_id(state: &AppState) -> Option<String> {
    let ids = switcher_result_ids(state);
    if let Some(selected) = state.switcher.selected_thread_id.as_deref()
        && ids.iter().any(|id| id == selected)
    {
        return Some(selected.to_owned());
    }
    ids.into_iter().next()
}

fn focus_target_still_available(state: &AppState, key: &str) -> bool {
    if key.is_empty() || key == SWITCHER_SEARCH_KEY || key.starts_with("switcher-") {
        return false;
    }
    if matches!(
        key,
        MODEL_PICKER_TRIGGER_KEY
            | MEMORY_MODE_TRIGGER_KEY
            | MEMORY_INSPECTOR_TRIGGER_KEY
            | MCP_SETTINGS_TRIGGER_KEY
            | COPILOT_TRIGGER_KEY
            | SETTINGS_TRIGGER_KEY
    ) {
        return true;
    }
    if key.starts_with("model-") && !state.model_picker_open {
        return false;
    }
    if key.starts_with("memory-mode-") && !state.memory_mode_menu_open {
        return false;
    }
    if key.starts_with("memory-inspector-") && !state.memory_inspector.open {
        return false;
    }
    if key.starts_with("mcp-settings-") && !state.mcp_settings.open {
        return false;
    }
    if key.starts_with("copilot-") && !state.copilot.open {
        return false;
    }
    if key.starts_with("settings-") && !state.settings.open {
        return false;
    }
    if key.starts_with("compare-") && !state.comparison.open {
        return false;
    }
    if let Some(thread_id) = key.strip_prefix("thread-row-")
        && state.removed_thread_ids.contains(thread_id)
    {
        return false;
    }
    true
}

fn captured_focus_key(tx: &Tx) -> Option<String> {
    let key = tx.focused()?;
    if key == "input"
        && let Some(path) = tx.focused_path()
    {
        let mut segments = path.split('/').filter(|segment| !segment.is_empty());
        let last = segments.next_back()?;
        if last == "input"
            && let Some(parent) = segments.next_back()
        {
            return Some(parent.to_owned());
        }
    }
    Some(key.to_owned())
}

impl AppState {
    /// Opens the quick switcher (or keeps it open and focuses search), capturing the focused
    /// element for later focus restoration. Does not dismiss underlying overlays or call network.
    pub fn open_quick_switcher(&mut self, tx: &mut Tx) -> bool {
        if self.switcher.open {
            tx.focus(SWITCHER_SEARCH_KEY, tx.by_keys());
            return false;
        }
        let previous = captured_focus_key(tx).filter(|key| key != SWITCHER_SEARCH_KEY);
        self.switcher.open = true;
        self.switcher.session = self.switcher.session.wrapping_add(1);
        self.switcher.query = rune::TextEdit::default();
        self.switcher.return_focus = previous;
        self.switcher.selected_thread_id = switcher_result_ids(self).into_iter().next();
        tx.focus(SWITCHER_SEARCH_KEY, true);
        true
    }

    fn restore_switcher_focus(&mut self, tx: &mut Tx, ring: bool) {
        let prior = self.switcher.return_focus.take();
        let target = prior
            .filter(|key| focus_target_still_available(self, key))
            .unwrap_or_else(|| COMPOSER_INPUT_KEY.to_owned());
        tx.focus(target, ring);
    }

    /// Dismisses the quick switcher without selecting and restores focus to the prior element
    /// (or the composer when that element is unavailable).
    pub fn dismiss_quick_switcher(&mut self, tx: &mut Tx, ring: bool) -> bool {
        if !self.switcher.open {
            return false;
        }
        self.switcher.open = false;
        self.switcher.query = rune::TextEdit::default();
        self.switcher.selected_thread_id = None;
        self.restore_switcher_focus(tx, ring);
        true
    }

    /// Resets the highlight to the first matching thread whenever the user edits the query.
    pub fn switcher_query_changed(&mut self) {
        if !self.switcher.open {
            return;
        }
        self.switcher.selected_thread_id = switcher_result_ids(self).into_iter().next();
    }

    /// Moves the quick switcher selection by `delta` (clamped, deterministic) and returns the
    /// selected thread ID, or `None` when there are no results.
    pub fn switcher_move_selection(&mut self, delta: i32) -> Option<String> {
        if !self.switcher.open {
            return None;
        }
        let ids = switcher_result_ids(self);
        if ids.is_empty() {
            self.switcher.selected_thread_id = None;
            return None;
        }
        let current = self
            .switcher
            .selected_thread_id
            .as_deref()
            .and_then(|selected| ids.iter().position(|id| id == selected));
        let next = match (delta, current) {
            (step, Some(index)) if step > 0 => {
                index.saturating_add(step as usize).min(ids.len() - 1)
            }
            (step, Some(index)) if step < 0 => index.saturating_sub(step.unsigned_abs() as usize),
            (_, Some(index)) => index,
            (step, None) if step < 0 => ids.len() - 1,
            (_, None) => 0,
        };
        let selected = ids[next].clone();
        self.switcher.selected_thread_id = Some(selected.clone());
        Some(selected)
    }

    /// Selects the highlighted result by its stable thread ID, closes the switcher and restores
    /// focus. Returns false (and leaves the switcher open) when nothing is selectable.
    pub fn switcher_select_current(&mut self, tx: &mut Tx, ring: bool) -> bool {
        if !self.switcher.open {
            return false;
        }
        let Some(selected) = effective_switcher_selected_id(self) else {
            return false;
        };
        self.select_switcher_thread(&selected, tx, ring)
    }

    /// Selects one result by its stable thread ID (click or Enter), closes the switcher and
    /// restores focus to the previous element or the composer fallback.
    pub fn select_switcher_thread(&mut self, thread_id: &str, tx: &mut Tx, ring: bool) -> bool {
        if !self.switcher.open
            || self.removed_thread_ids.contains(thread_id)
            || !self
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread.id == thread_id))
        {
            return false;
        }
        if !self.select_thread(thread_id) {
            return false;
        }
        self.switcher.open = false;
        self.switcher.query = rune::TextEdit::default();
        self.switcher.selected_thread_id = None;
        self.restore_switcher_focus(tx, ring);
        true
    }
}

/// Handles quick switcher navigation keys while the switcher is open. Plain typing and editor
/// chords are left to the focused search field.
pub fn handle_switcher_navigation(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !state.switcher.open || state.scene != SceneMode::Workspace || any_text_composing(state) {
        return false;
    }
    if ev.mods != Mods::default() {
        return false;
    }
    match &ev.key {
        Key::Escape => {
            if tx.key_repeat() {
                return true;
            }
            let ring = tx.by_keys();
            let _ = state.dismiss_quick_switcher(tx, ring);
            true
        }
        Key::Up | Key::Down => {
            let delta = if ev.key == Key::Up { -1 } else { 1 };
            if let Some(selected) = state.switcher_move_selection(delta) {
                tx.scroll_into_view(crate::views::dialogs::switcher::switcher_option_key(
                    &selected,
                ));
            }
            true
        }
        Key::Enter => {
            if tx.key_repeat() {
                return true;
            }
            if tx.focused() == Some(SWITCHER_CLOSE_KEY) {
                return false;
            }
            let ring = tx.by_keys();
            let _ = state.switcher_select_current(tx, ring);
            true
        }
        _ => false,
    }
}

fn handle_escape_priority(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if crate::views::topbar::handle_app_key(state, ev, tx) {
        return true;
    }
    if crate::views::sources::handle_sources_escape(state, ev, tx) {
        return true;
    }
    if crate::views::memory::handle_memory_escape(state, ev, tx) {
        return true;
    }
    if crate::views::dialogs::mcp::handle_mcp_escape(state, ev, tx) {
        return true;
    }
    if crate::views::dialogs::copilot::handle_copilot_escape(state, ev, tx) {
        return true;
    }
    if crate::views::dialogs::settings::handle_settings_escape(state, ev, tx) {
        return true;
    }
    if crate::views::dialogs::compare::handle_compare_escape(state, ev, tx) {
        return true;
    }
    if crate::views::sidebar::handle_sidebar_escape(state, ev, tx) {
        return true;
    }
    if state.stop_target_for_selected().is_some() {
        if state.is_stopping_selected() {
            return true;
        }
        let _ = state.request_stop_selected();
        return true;
    }
    false
}

/// Window-level shortcut and Escape entry point used by both `App::on_key_capture` (before
/// focused fields and editor shortcuts) and `App::on_key` fallback. Returns true when consumed.
pub fn handle_key(state: &mut AppState, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if state.scene != SceneMode::Workspace || any_text_composing(state) {
        return false;
    }
    let platform = tx.key_platform();
    if let Some(shortcut) = shortcut_for_event(ev, platform) {
        if tx.key_repeat() {
            return true;
        }
        match shortcut {
            GlobalShortcut::NewChat => {
                if state.switcher.open {
                    let ring = tx.by_keys();
                    let _ = state.dismiss_quick_switcher(tx, ring);
                }
                let _ = state.start_new_chat();
            }
            GlobalShortcut::ToggleSidebar => {
                state.sidebar_pane.toggle();
            }
            GlobalShortcut::QuickSwitcher => {
                let _ = state.open_quick_switcher(tx);
            }
        }
        return true;
    }
    if state.switcher.open {
        return handle_switcher_navigation(state, ev, tx);
    }
    if ev.key == Key::Escape && ev.mods == Mods::default() {
        if tx.key_repeat() {
            return true;
        }
        return handle_escape_priority(state, ev, tx);
    }
    false
}
