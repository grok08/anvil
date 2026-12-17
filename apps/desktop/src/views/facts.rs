//! Editable profile and temporal fact controls for the memory inspector.
//!
//! Forms are scoped to the active memory scope in `AppState`; validation and save failures
//! preserve the user's input, and successful mutations reload the originating scope.

use anvil_client::protocol::memory::{
    Conciseness, ExpertiseLevel, FactBucket, TemporalFact, UnitSystem,
};
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea, TextInput};

use crate::app::AppState;
use crate::theme::AnvilTokens;
use crate::views::memory::fact_bucket_label;

pub const MEMORY_PROFILE_OPEN_KEY: &str = "memory-profile-edit-open";
pub const MEMORY_PROFILE_CANCEL_KEY: &str = "memory-profile-edit-cancel";
pub const MEMORY_PROFILE_SAVE_KEY: &str = "memory-profile-save";
pub const MEMORY_PROFILE_ERROR_KEY: &str = "memory-profile-error";
pub const MEMORY_PROFILE_PENDING_KEY: &str = "memory-profile-pending";
pub const MEMORY_PROFILE_INSTRUCTIONS_KEY: &str = "memory-profile-instructions-input";
pub const MEMORY_PROFILE_TONE_KEY: &str = "memory-profile-tone";
pub const MEMORY_PROFILE_CODE_FIRST_KEY: &str = "memory-profile-code-first";
pub const MEMORY_PROFILE_NEW_DOMAIN_KEY: &str = "memory-profile-new-domain";
pub const MEMORY_PROFILE_ADD_DOMAIN_KEY: &str = "memory-profile-add-domain";

pub const MEMORY_FACT_NEW_OPEN_KEY: &str = "memory-fact-new-open";
pub const MEMORY_FACT_NEW_PANEL_KEY: &str = "memory-fact-new-panel";
pub const MEMORY_FACT_NEW_ENTITY_KEY: &str = "memory-fact-new-entity";
pub const MEMORY_FACT_NEW_STATEMENT_KEY: &str = "memory-fact-new-statement";
pub const MEMORY_FACT_NEW_SCOPE_KEY: &str = "memory-fact-new-scope";
pub const MEMORY_FACT_NEW_PIN_KEY: &str = "memory-fact-new-pin";
pub const MEMORY_FACT_NEW_SAVE_KEY: &str = "memory-fact-new-save";
pub const MEMORY_FACT_NEW_CANCEL_KEY: &str = "memory-fact-new-cancel";
pub const MEMORY_FACT_NEW_PENDING_KEY: &str = "memory-fact-new-pending";
pub const MEMORY_FACTS_ERROR_KEY: &str = "memory-facts-error";

fn sanitize_key(value: &str) -> String {
    let mut safe = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch.is_ascii_alphanumeric() {
            safe.push(ch);
        } else if !safe.ends_with('-') {
            safe.push('-');
        }
    }
    safe.trim_matches('-').to_owned()
}

pub fn memory_profile_conciseness_key(value: Conciseness) -> String {
    let wire = match value {
        Conciseness::Terse => "terse",
        Conciseness::Balanced => "balanced",
        Conciseness::Detailed => "detailed",
    };
    format!("memory-profile-conciseness-{wire}")
}

pub fn memory_profile_units_key(value: UnitSystem) -> String {
    let wire = match value {
        UnitSystem::Auto => "auto",
        UnitSystem::Metric => "metric",
        UnitSystem::Imperial => "imperial",
    };
    format!("memory-profile-units-{wire}")
}

pub fn memory_profile_level_key(value: ExpertiseLevel) -> String {
    let wire = match value {
        ExpertiseLevel::Beginner => "beginner",
        ExpertiseLevel::Intermediate => "intermediate",
        ExpertiseLevel::Expert => "expert",
    };
    format!("memory-profile-level-{wire}")
}

pub fn memory_profile_expertise_chip_key(domain: &str) -> String {
    format!("memory-profile-expertise-chip-{}", sanitize_key(domain))
}

pub fn memory_profile_remove_domain_key(domain: &str) -> String {
    format!("memory-profile-remove-{}", sanitize_key(domain))
}

pub fn memory_fact_new_bucket_key(bucket: FactBucket) -> String {
    let wire = match bucket {
        FactBucket::SavedMemory => "saved",
        FactBucket::GeneralMemory => "general",
    };
    format!("memory-fact-new-bucket-{wire}")
}

pub fn memory_fact_pin_key(fact_id: &str) -> String {
    format!("memory-fact-pin-{}", sanitize_key(fact_id))
}

pub fn memory_fact_edit_key(fact_id: &str) -> String {
    format!("memory-fact-edit-{}", sanitize_key(fact_id))
}

pub fn memory_fact_edit_panel_key(fact_id: &str) -> String {
    format!("memory-fact-edit-panel-{}", sanitize_key(fact_id))
}

pub fn memory_fact_edit_input_key(fact_id: &str) -> String {
    format!("memory-fact-edit-input-{}", sanitize_key(fact_id))
}

pub fn memory_fact_edit_save_key(fact_id: &str) -> String {
    format!("memory-fact-edit-save-{}", sanitize_key(fact_id))
}

pub fn memory_fact_edit_cancel_key(fact_id: &str) -> String {
    format!("memory-fact-edit-cancel-{}", sanitize_key(fact_id))
}

pub fn memory_fact_archive_key(fact_id: &str) -> String {
    format!("memory-fact-archive-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_key(fact_id: &str) -> String {
    format!("memory-fact-delete-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_panel_key(fact_id: &str) -> String {
    format!("memory-fact-delete-panel-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_prompt_key(fact_id: &str) -> String {
    format!("memory-fact-delete-prompt-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_detail_key(fact_id: &str) -> String {
    format!("memory-fact-delete-detail-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_confirm_key(fact_id: &str) -> String {
    format!("memory-fact-delete-confirm-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_cancel_key(fact_id: &str) -> String {
    format!("memory-fact-delete-cancel-{}", sanitize_key(fact_id))
}

pub fn memory_fact_delete_pending_key(fact_id: &str) -> String {
    format!("memory-fact-delete-pending-{}", sanitize_key(fact_id))
}

fn conciseness_label(value: Conciseness) -> &'static str {
    match value {
        Conciseness::Terse => "Terse",
        Conciseness::Balanced => "Balanced",
        Conciseness::Detailed => "Detailed",
    }
}

fn units_label(value: UnitSystem) -> &'static str {
    match value {
        UnitSystem::Auto => "Auto",
        UnitSystem::Metric => "Metric",
        UnitSystem::Imperial => "Imperial",
    }
}

fn expertise_label(value: ExpertiseLevel) -> &'static str {
    match value {
        ExpertiseLevel::Beginner => "Beginner",
        ExpertiseLevel::Intermediate => "Intermediate",
        ExpertiseLevel::Expert => "Expert",
    }
}

#[allow(clippy::too_many_arguments)]
fn action_button(
    key: String,
    label: String,
    description: String,
    text_label: &'static str,
    destructive: bool,
    disabled: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .description(description)
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if disabled {
            kit.c.surface_disabled
        } else {
            kit.c.bg_button_neutral
        })
        .border(1.0, kit.c.border_base);
    if disabled {
        button = button.disabled(true).focusable(false);
    } else {
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(on_press);
    }
    button.child(
        text(text_label)
            .font(kit.ty.small_medium)
            .color(if !disabled && destructive {
                kit.c.danger.fg
            } else {
                tokens.text_secondary
            })
            .truncate(),
    )
}

#[allow(clippy::too_many_arguments)]
fn choice_button(
    key: String,
    label: String,
    description: String,
    text_label: String,
    selected: bool,
    disabled: bool,
    on_press: impl Fn(&mut AppState, &mut Tx) + 'static,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let marker = if selected { "✓ " } else { "" };
    let mut button = el()
        .key(key)
        .role("button")
        .label(label)
        .description(format!(
            "{}{}",
            if selected { "Selected. " } else { "" },
            description
        ))
        .min_w(0.0)
        .px(7.0)
        .py(3.0)
        .radius(kit.radius.md)
        .fill(if selected {
            tokens.accent
        } else {
            kit.c.bg_button_neutral
        })
        .border(
            1.0,
            if selected {
                kit.c.text_accent
            } else {
                kit.c.border_base
            },
        )
        .checked(selected)
        .a11y_selected(selected);
    if disabled {
        button = button.disabled(true).focusable(false);
    } else {
        button = button
            .focusable(true)
            .tab_always(true)
            .press_on_return()
            .focus_ring(2.0, 2.0, kit.c.border_focus)
            .on_press(on_press);
    }
    button.child(
        text(format!("{marker}{text_label}"))
            .font(if selected {
                kit.ty.ui_medium
            } else {
                kit.ty.ui
            })
            .color(if selected {
                kit.c.text_base
            } else {
                kit.c.text_muted
            })
            .truncate(),
    )
}

fn group_label(key: String, label: &'static str, kit: &Kit, tokens: &AnvilTokens) -> El {
    text(label)
        .key(key)
        .font(kit.ty.caption())
        .color(tokens.text_secondary)
        .truncate()
        .w_full()
        .min_w(0.0)
}

fn scope_name(state: &AppState) -> String {
    match &state.selected_project_id {
        Some(project_id) => {
            let name = state
                .projects
                .as_deref()
                .and_then(|projects| projects.iter().find(|project| project.id == *project_id))
                .map(|project| project.name.clone())
                .unwrap_or_else(|| project_id.clone());
            format!("Project {name}")
        }
        None => "Global memory".to_owned(),
    }
}

/// Profile edit toggle and form shown under the profile summary.
pub fn profile_editor(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let editing = state.memory_facts.profile_editing;
    let pending = state.profile_update_in_flight();
    let mut editor = col()
        .key("memory-profile-editor")
        .w_full()
        .min_w(0.0)
        .gap(4.0);
    if !editing {
        let open = action_button(
            MEMORY_PROFILE_OPEN_KEY.to_owned(),
            "Edit profile".to_owned(),
            "Edit profile custom instructions, style and expertise".to_owned(),
            "Edit profile",
            false,
            pending,
            |state, tx| {
                if state.open_profile_editor() {
                    tx.focus(MEMORY_PROFILE_INSTRUCTIONS_KEY, true);
                }
            },
            kit,
            tokens,
        );
        editor = editor.child(open);
    } else {
        let instructions = TextArea::new(&state.memory_facts.profile.custom_instructions)
            .label("Profile custom instructions")
            .description(if pending {
                "Saving the profile…"
            } else {
                "Explicit rules applied unless Incognito."
            })
            .placeholder("Explicit rules applied unless Incognito (e.g. Always use metric units).")
            .width(None)
            .rows(2)
            .max_height(60.0)
            .plain()
            .on_edit(|state: &mut AppState| &mut state.memory_facts.profile.custom_instructions)
            .build(kit)
            .key(MEMORY_PROFILE_INSTRUCTIONS_KEY);

        let tone = TextInput::new(&state.memory_facts.profile.tone)
            .label("Profile tone")
            .placeholder("Tone (e.g. direct)")
            .width(None)
            .on_edit(|state: &mut AppState| &mut state.memory_facts.profile.tone)
            .build(kit)
            .key(MEMORY_PROFILE_TONE_KEY);

        let mut conciseness = row()
            .key("memory-profile-conciseness-options")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .flex_wrap();
        for value in [
            Conciseness::Terse,
            Conciseness::Balanced,
            Conciseness::Detailed,
        ] {
            conciseness = conciseness.child(choice_button(
                memory_profile_conciseness_key(value),
                format!("Conciseness {}", conciseness_label(value)),
                format!(
                    "Use {} conciseness",
                    conciseness_label(value).to_lowercase()
                ),
                conciseness_label(value).to_owned(),
                state.memory_facts.profile.conciseness == value,
                pending,
                move |state, _tx| {
                    state.set_profile_conciseness(value);
                },
                kit,
                tokens,
            ));
        }

        let mut units = row()
            .key("memory-profile-units-options")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .flex_wrap();
        for value in [UnitSystem::Auto, UnitSystem::Metric, UnitSystem::Imperial] {
            units = units.child(choice_button(
                memory_profile_units_key(value),
                format!("Units {}", units_label(value)),
                format!("Use {} units", units_label(value).to_lowercase()),
                units_label(value).to_owned(),
                state.memory_facts.profile.units == value,
                pending,
                move |state, _tx| {
                    state.set_profile_units(value);
                },
                kit,
                tokens,
            ));
        }

        let code_first = choice_button(
            MEMORY_PROFILE_CODE_FIRST_KEY.to_owned(),
            "Code-first answers".to_owned(),
            if state.memory_facts.profile.code_first {
                "Code-first answers are on. Press to turn off.".to_owned()
            } else {
                "Code-first answers are off. Press to turn on.".to_owned()
            },
            format!(
                "Code-first: {}",
                if state.memory_facts.profile.code_first {
                    "On"
                } else {
                    "Off"
                }
            ),
            state.memory_facts.profile.code_first,
            pending,
            |state, _tx| {
                state.toggle_profile_code_first();
            },
            kit,
            tokens,
        );

        let mut expertise = col()
            .key("memory-profile-expertise-editor")
            .w_full()
            .min_w(0.0)
            .gap(3.0)
            .child(group_label(
                "memory-profile-expertise-label".to_owned(),
                "Expertise map",
                kit,
                tokens,
            ));
        if state.memory_facts.profile.expertise_map.is_empty() {
            expertise = expertise.child(
                text("No expertise recorded.")
                    .key("memory-profile-expertise-empty")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .truncate()
                    .w_full()
                    .min_w(0.0),
            );
        } else {
            for (domain, level) in &state.memory_facts.profile.expertise_map {
                let domain_key = sanitize_key(domain);
                let remove_domain = domain.clone();
                expertise = expertise.child(
                    row()
                        .key(memory_profile_expertise_chip_key(domain))
                        .w_full()
                        .min_w(0.0)
                        .items_center()
                        .gap(4.0)
                        .child(
                            text(format!(
                                "{domain} ({})",
                                expertise_label(*level).to_lowercase()
                            ))
                            .key(format!("memory-profile-expertise-chip-{domain_key}-label"))
                            .font(kit.ty.caption())
                            .color(kit.c.text_muted)
                            .grow(1.0)
                            .min_w(0.0)
                            .truncate(),
                        )
                        .child(action_button(
                            memory_profile_remove_domain_key(domain),
                            format!("Remove expertise {domain}"),
                            format!("Remove {domain} from the expertise map"),
                            "Remove",
                            true,
                            pending,
                            move |state, _tx| {
                                state.remove_profile_expertise(&remove_domain);
                            },
                            kit,
                            tokens,
                        )),
                );
            }
        }
        let new_domain = TextInput::new(&state.memory_facts.profile.new_domain)
            .label("New expertise domain")
            .placeholder("domain (e.g. typescript)")
            .width(None)
            .on_edit(|state: &mut AppState| &mut state.memory_facts.profile.new_domain)
            .build(kit)
            .key(MEMORY_PROFILE_NEW_DOMAIN_KEY);
        let mut levels = row()
            .key("memory-profile-level-options")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .flex_wrap();
        for level in [
            ExpertiseLevel::Beginner,
            ExpertiseLevel::Intermediate,
            ExpertiseLevel::Expert,
        ] {
            levels = levels.child(choice_button(
                memory_profile_level_key(level),
                format!("New expertise level {}", expertise_label(level)),
                format!(
                    "Set new expertise level to {}",
                    expertise_label(level).to_lowercase()
                ),
                expertise_label(level).to_owned(),
                state.memory_facts.profile.new_level == level,
                pending,
                move |state, _tx| {
                    state.set_profile_new_level(level);
                },
                kit,
                tokens,
            ));
        }
        let add_domain = action_button(
            MEMORY_PROFILE_ADD_DOMAIN_KEY.to_owned(),
            "Add expertise domain".to_owned(),
            "Add the entered domain at the selected expertise level".to_owned(),
            "Add expertise",
            false,
            pending || state.memory_facts.profile.new_domain.text.trim().is_empty(),
            |state, _tx| {
                state.add_profile_expertise();
            },
            kit,
            tokens,
        );
        expertise = expertise.child(new_domain).child(levels).child(add_domain);

        let save = action_button(
            MEMORY_PROFILE_SAVE_KEY.to_owned(),
            "Save profile".to_owned(),
            if pending {
                "Saving the profile…".to_owned()
            } else {
                "Validate and save profile changes".to_owned()
            },
            "Save profile",
            false,
            pending,
            |state, _tx| {
                state.save_profile();
            },
            kit,
            tokens,
        );
        let cancel = action_button(
            MEMORY_PROFILE_CANCEL_KEY.to_owned(),
            "Cancel profile editing".to_owned(),
            "Close profile editing and discard unsaved changes".to_owned(),
            "Cancel",
            false,
            pending,
            |state, tx| {
                if state.cancel_profile_editor() {
                    tx.focus(MEMORY_PROFILE_OPEN_KEY, true);
                }
            },
            kit,
            tokens,
        );
        editor = editor
            .child(instructions)
            .child(tone)
            .child(group_label(
                "memory-profile-conciseness-label".to_owned(),
                "Conciseness",
                kit,
                tokens,
            ))
            .child(conciseness)
            .child(group_label(
                "memory-profile-units-label".to_owned(),
                "Units",
                kit,
                tokens,
            ))
            .child(units)
            .child(code_first)
            .child(expertise)
            .child(
                row()
                    .key("memory-profile-actions")
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .justify_end()
                    .flex_wrap()
                    .child(cancel)
                    .child(save),
            );
    }
    if pending {
        editor = editor.child(
            text("Saving profile…")
                .key(MEMORY_PROFILE_PENDING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full()
                .min_w(0.0),
        );
    }
    if let Some(error) = state.profile_error() {
        editor = editor.child(
            text(error.to_owned())
                .key(MEMORY_PROFILE_ERROR_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    editor
}

fn new_fact_panel(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let pending = state.fact_create_in_flight();
    let entity = TextInput::new(&state.memory_facts.new_entity)
        .label("Fact entity")
        .placeholder("entity (e.g. primary_editor)")
        .width(None)
        .on_edit(|state: &mut AppState| &mut state.memory_facts.new_entity)
        .build(kit)
        .key(MEMORY_FACT_NEW_ENTITY_KEY);
    let statement = TextArea::new(&state.memory_facts.new_statement)
        .label("Fact statement")
        .description(if pending {
            "Saving the fact…"
        } else {
            "Concise fact saved in the current scope."
        })
        .placeholder("Concise fact (e.g. Primary code editor is Zed.)")
        .width(None)
        .rows(2)
        .max_height(60.0)
        .plain()
        .on_edit(|state: &mut AppState| &mut state.memory_facts.new_statement)
        .build(kit)
        .key(MEMORY_FACT_NEW_STATEMENT_KEY);
    let mut buckets = row()
        .key("memory-fact-new-buckets")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .flex_wrap();
    for bucket in [FactBucket::SavedMemory, FactBucket::GeneralMemory] {
        buckets = buckets.child(choice_button(
            memory_fact_new_bucket_key(bucket),
            format!("Fact bucket {}", fact_bucket_label(bucket)),
            format!("Save in {} bucket", fact_bucket_label(bucket)),
            fact_bucket_label(bucket).to_owned(),
            state.memory_facts.new_bucket == bucket,
            pending,
            move |state, _tx| {
                state.set_new_fact_bucket(bucket);
            },
            kit,
            tokens,
        ));
    }
    let pin = choice_button(
        MEMORY_FACT_NEW_PIN_KEY.to_owned(),
        "Pin new fact".to_owned(),
        if state.memory_facts.new_pinned {
            "New fact is pinned. Press to unpin.".to_owned()
        } else {
            "New fact is not pinned. Press to pin.".to_owned()
        },
        format!(
            "Pin fact: {}",
            if state.memory_facts.new_pinned {
                "On"
            } else {
                "Off"
            }
        ),
        state.memory_facts.new_pinned,
        pending,
        |state, _tx| {
            state.toggle_new_fact_pinned();
        },
        kit,
        tokens,
    );
    let save = action_button(
        MEMORY_FACT_NEW_SAVE_KEY.to_owned(),
        "Save new fact".to_owned(),
        if pending {
            "Saving the new fact…".to_owned()
        } else {
            "Validate and save this fact in the current scope".to_owned()
        },
        "Save fact",
        false,
        pending,
        |state, _tx| {
            state.create_fact();
        },
        kit,
        tokens,
    );
    let cancel = action_button(
        MEMORY_FACT_NEW_CANCEL_KEY.to_owned(),
        "Cancel new fact".to_owned(),
        "Close the form without creating a fact".to_owned(),
        "Cancel",
        false,
        pending,
        |state, tx| {
            if state.cancel_new_fact() {
                tx.focus(MEMORY_FACT_NEW_OPEN_KEY, true);
            }
        },
        kit,
        tokens,
    );
    let mut panel = col()
        .key(MEMORY_FACT_NEW_PANEL_KEY)
        .role("form")
        .label("New temporal fact")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text("New temporal fact")
                .key("memory-fact-new-heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(entity)
        .child(statement)
        .child(group_label(
            "memory-fact-new-bucket-label".to_owned(),
            "Bucket",
            kit,
            tokens,
        ))
        .child(buckets)
        .child(
            text(format!("Scope: {}", scope_name(state)))
                .key(MEMORY_FACT_NEW_SCOPE_KEY)
                .font(kit.ty.caption())
                .color(kit.c.text_accent)
                .truncate()
                .w_full()
                .min_w(0.0),
        )
        .child(pin);
    if pending {
        panel = panel.child(
            text("Saving fact…")
                .key(MEMORY_FACT_NEW_PENDING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full()
                .min_w(0.0),
        );
    }
    panel.child(
        row()
            .key("memory-fact-new-actions")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .justify_end()
            .flex_wrap()
            .child(cancel)
            .child(save),
    )
}

/// Add-fact toggle, creation form and shared fact error line shown inside the facts section.
pub fn facts_toolbar(state: &AppState, kit: &Kit, tokens: &AnvilTokens) -> El {
    let pending = state.fact_create_in_flight();
    let open = state.memory_facts.new_fact_open;
    let mut toolbar = col()
        .key("memory-facts-toolbar")
        .w_full()
        .min_w(0.0)
        .gap(4.0);
    let toggle = action_button(
        MEMORY_FACT_NEW_OPEN_KEY.to_owned(),
        if open {
            "Close new fact form".to_owned()
        } else {
            "Add temporal fact".to_owned()
        },
        if open {
            "Close the new fact form".to_owned()
        } else {
            "Open a form to create a temporal fact in this scope".to_owned()
        },
        if open { "Close form" } else { "Add fact" },
        false,
        pending,
        |state, tx| {
            if state.memory_facts.new_fact_open {
                if state.cancel_new_fact() {
                    tx.focus(MEMORY_FACT_NEW_OPEN_KEY, true);
                }
            } else if state.open_new_fact() {
                tx.focus(MEMORY_FACT_NEW_ENTITY_KEY, true);
            }
        },
        kit,
        tokens,
    );
    toolbar = toolbar.child(
        row()
            .key("memory-facts-toolbar-row")
            .w_full()
            .min_w(0.0)
            .items_center()
            .gap(4.0)
            .flex_wrap()
            .child(toggle),
    );
    if open {
        toolbar = toolbar.child(new_fact_panel(state, kit, tokens));
    }
    if let Some(error) = state.fact_error() {
        toolbar = toolbar.child(
            text(error.to_owned())
                .key(MEMORY_FACTS_ERROR_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    }
    toolbar
}

fn fact_edit_panel(state: &AppState, fact: &TemporalFact, kit: &Kit, tokens: &AnvilTokens) -> El {
    let pending = state.fact_update_in_flight_for(&fact.id);
    let input = TextArea::new(&state.memory_facts.editing_statement)
        .label("Edit fact statement")
        .description(if pending {
            "Saving the fact statement…"
        } else {
            "Edit the fact statement, then save or cancel."
        })
        .placeholder("Fact statement")
        .width(None)
        .rows(2)
        .max_height(60.0)
        .plain()
        .on_edit(|state: &mut AppState| &mut state.memory_facts.editing_statement)
        .build(kit)
        .key(memory_fact_edit_input_key(&fact.id));
    let save_id = fact.id.clone();
    let save = action_button(
        memory_fact_edit_save_key(&fact.id),
        format!("Save fact {}", fact.entity),
        if pending {
            "Saving the fact…".to_owned()
        } else {
            "Validate and save this fact statement".to_owned()
        },
        "Save",
        false,
        pending,
        move |state, _tx| {
            state.save_fact_edit(&save_id);
        },
        kit,
        tokens,
    );
    let cancel_id = fact.id.clone();
    let cancel = action_button(
        memory_fact_edit_cancel_key(&fact.id),
        format!("Cancel editing fact {}", fact.entity),
        "Close the fact editor without changing the statement".to_owned(),
        "Cancel",
        false,
        pending,
        move |state, tx| {
            if state.cancel_edit_fact() {
                tx.focus(memory_fact_edit_key(&cancel_id), true);
            }
        },
        kit,
        tokens,
    );
    col()
        .key(memory_fact_edit_panel_key(&fact.id))
        .role("form")
        .label(format!("Edit fact {}", fact.entity))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(5.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_deep)
        .border(1.0, kit.c.border_base)
        .child(
            text("Edit statement")
                .key(format!(
                    "memory-fact-edit-heading-{}",
                    sanitize_key(&fact.id)
                ))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full()
                .min_w(0.0),
        )
        .child(input)
        .child(
            row()
                .key(format!(
                    "memory-fact-edit-actions-{}",
                    sanitize_key(&fact.id)
                ))
                .w_full()
                .min_w(0.0)
                .gap(4.0)
                .justify_end()
                .flex_wrap()
                .child(cancel)
                .child(save),
        )
}

fn fact_delete_panel(state: &AppState, fact: &TemporalFact, kit: &Kit, tokens: &AnvilTokens) -> El {
    let pending = state.fact_delete_in_flight_for(&fact.id);
    let confirm_id = fact.id.clone();
    let confirm = action_button(
        memory_fact_delete_confirm_key(&fact.id),
        format!("Confirm delete fact {}", fact.entity),
        if pending {
            "Deleting the fact…".to_owned()
        } else {
            format!("Permanently delete fact {}", fact.entity)
        },
        "Delete fact",
        true,
        pending,
        move |state, _tx| {
            state.confirm_delete_fact(&confirm_id);
        },
        kit,
        tokens,
    );
    let cancel_id = fact.id.clone();
    let cancel = action_button(
        memory_fact_delete_cancel_key(&fact.id),
        format!("Cancel delete fact {}", fact.entity),
        "Keep this fact and close the confirmation".to_owned(),
        "Cancel",
        false,
        pending,
        move |state, tx| {
            if state.cancel_delete_fact() {
                tx.focus(memory_fact_delete_key(&cancel_id), true);
            }
        },
        kit,
        tokens,
    );
    let mut panel = col()
        .key(memory_fact_delete_panel_key(&fact.id))
        .role("group")
        .label(format!("Delete fact {}", fact.entity))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(5.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_deep)
        .border(1.0, kit.c.border_base)
        .child(
            text(format!("Delete \"{}\"?", fact.entity))
                .key(memory_fact_delete_prompt_key(&fact.id))
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .wrap()
                .w_full()
                .min_w(0.0),
        )
        .child(
            text("This permanently deletes the fact. Archive keeps it in history instead.")
                .key(memory_fact_delete_detail_key(&fact.id))
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .wrap()
                .w_full()
                .min_w(0.0),
        );
    if pending {
        panel = panel.child(
            text("Deleting fact…")
                .key(memory_fact_delete_pending_key(&fact.id))
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full()
                .min_w(0.0),
        );
    }
    panel.child(
        row()
            .key(format!(
                "memory-fact-delete-actions-{}",
                sanitize_key(&fact.id)
            ))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .justify_end()
            .flex_wrap()
            .child(cancel)
            .child(confirm),
    )
}

/// Per-fact action buttons plus inline edit and confirmed-delete panels.
pub fn fact_controls(state: &AppState, fact: &TemporalFact, kit: &Kit, tokens: &AnvilTokens) -> El {
    let active = fact.valid_to.is_none() && fact.superseded_by_id.is_none();
    let pending = state.fact_mutation_in_flight_for(&fact.id);
    let mut actions = row()
        .key(format!("memory-fact-actions-{}", sanitize_key(&fact.id)))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .flex_wrap();
    if active {
        let pin_id = fact.id.clone();
        actions = actions.child(action_button(
            memory_fact_pin_key(&fact.id),
            if fact.pinned {
                format!("Unpin fact {}", fact.entity)
            } else {
                format!("Pin fact {}", fact.entity)
            },
            if fact.pinned {
                "Currently pinned. Press to unpin.".to_owned()
            } else {
                "Not pinned. Press to pin.".to_owned()
            },
            if fact.pinned { "Unpin" } else { "Pin" },
            false,
            pending,
            move |state, _tx| {
                state.toggle_fact_pinned(&pin_id);
            },
            kit,
            tokens,
        ));
        let edit_id = fact.id.clone();
        let edit_focus_key = memory_fact_edit_input_key(&edit_id);
        actions = actions.child(action_button(
            memory_fact_edit_key(&fact.id),
            format!("Edit fact {}", fact.entity),
            "Edit this fact statement".to_owned(),
            "Edit",
            false,
            pending,
            move |state, tx| {
                if state.begin_edit_fact(&edit_id) {
                    tx.focus(edit_focus_key.clone(), true);
                }
            },
            kit,
            tokens,
        ));
        let archive_id = fact.id.clone();
        actions = actions.child(action_button(
            memory_fact_archive_key(&fact.id),
            format!("Archive fact {}", fact.entity),
            "Archive this fact without deleting its history".to_owned(),
            "Archive",
            false,
            pending,
            move |state, _tx| {
                state.archive_fact(&archive_id);
            },
            kit,
            tokens,
        ));
    }
    let delete_id = fact.id.clone();
    let delete_focus_key = memory_fact_delete_confirm_key(&delete_id);
    actions = actions.child(action_button(
        memory_fact_delete_key(&fact.id),
        format!("Delete fact {}", fact.entity),
        "Open the confirmed delete step for this fact".to_owned(),
        "Delete",
        true,
        pending,
        move |state, tx| {
            if state.begin_delete_fact(&delete_id) {
                tx.focus(delete_focus_key.clone(), true);
            }
        },
        kit,
        tokens,
    ));
    let mut controls = col()
        .key(format!("memory-fact-controls-{}", sanitize_key(&fact.id)))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(actions);
    if state.memory_facts.editing_fact_id.as_deref() == Some(fact.id.as_str()) {
        controls = controls.child(fact_edit_panel(state, fact, kit, tokens));
    }
    if state.memory_facts.confirming_delete_fact_id.as_deref() == Some(fact.id.as_str()) {
        controls = controls.child(fact_delete_panel(state, fact, kit, tokens));
    }
    controls
}
