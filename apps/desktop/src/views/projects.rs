//! Project management section: create/edit forms, confirmed delete, project filters and thread
//! membership assignment through the existing thread update route.

use anvil_client::protocol::memory::Project;
use rune::{El, Tx, col, el, row, text};
use rune_kit::{Kit, TextArea};

use crate::app::{AppState, LoadState, ProjectEditor, ProjectEditorMode};
use crate::theme::AnvilTokens;

pub const PROJECT_NEW_OPEN_KEY: &str = "project-new-open";
pub const PROJECT_CREATE_PANEL_KEY: &str = "project-create-panel";
pub const PROJECT_CREATE_NAME_KEY: &str = "project-create-name";
pub const PROJECT_CREATE_DESCRIPTION_KEY: &str = "project-create-description";
pub const PROJECT_CREATE_INSTRUCTIONS_KEY: &str = "project-create-instructions";
pub const PROJECT_CREATE_SAVE_KEY: &str = "project-create-save";
pub const PROJECT_CREATE_CANCEL_KEY: &str = "project-create-cancel";
pub const PROJECT_ERROR_KEY: &str = "project-error";
pub const PROJECT_PENDING_KEY: &str = "project-pending";

pub fn project_edit_open_key(project_id: &str) -> String {
    format!("project-edit-open-{project_id}")
}

pub fn project_edit_panel_key(project_id: &str) -> String {
    format!("project-edit-panel-{project_id}")
}

pub fn project_edit_name_key(project_id: &str) -> String {
    format!("project-edit-name-{project_id}")
}

pub fn project_edit_description_key(project_id: &str) -> String {
    format!("project-edit-description-{project_id}")
}

pub fn project_edit_instructions_key(project_id: &str) -> String {
    format!("project-edit-instructions-{project_id}")
}

pub fn project_edit_save_key(project_id: &str) -> String {
    format!("project-edit-save-{project_id}")
}

pub fn project_edit_cancel_key(project_id: &str) -> String {
    format!("project-edit-cancel-{project_id}")
}

pub fn project_delete_open_key(project_id: &str) -> String {
    format!("project-delete-open-{project_id}")
}

pub fn project_delete_panel_key(project_id: &str) -> String {
    format!("project-delete-panel-{project_id}")
}

pub fn project_delete_prompt_key(project_id: &str) -> String {
    format!("project-delete-prompt-{project_id}")
}

pub fn project_delete_reason_key(project_id: &str) -> String {
    format!("project-delete-reason-{project_id}")
}

pub fn project_delete_pending_key(project_id: &str) -> String {
    format!("project-delete-pending-{project_id}")
}

pub fn project_delete_confirm_key(project_id: &str) -> String {
    format!("project-delete-confirm-{project_id}")
}

pub fn project_delete_cancel_key(project_id: &str) -> String {
    format!("project-delete-cancel-{project_id}")
}

pub fn thread_project_open_key(thread_id: &str) -> String {
    format!("thread-project-open-{thread_id}")
}

pub fn thread_project_panel_key(thread_id: &str) -> String {
    format!("thread-project-panel-{thread_id}")
}

pub fn thread_project_option_key(thread_id: &str, project_id: Option<&str>) -> String {
    match project_id {
        Some(project_id) => format!("thread-project-option-{thread_id}-{project_id}"),
        None => format!("thread-project-option-{thread_id}-none"),
    }
}

pub fn thread_project_cancel_key(thread_id: &str) -> String {
    format!("thread-project-cancel-{thread_id}")
}

pub fn project_name(projects: Option<&[Project]>, project_id: &str) -> String {
    projects
        .and_then(|items| items.iter().find(|project| project.id == project_id))
        .map(|project| project.name.clone())
        .unwrap_or_else(|| project_id.to_owned())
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
fn option_button(
    key: String,
    label: String,
    text_label: String,
    description: String,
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
        .label(label.clone())
        .description(description)
        .focusable(!disabled)
        .tab_always(!disabled)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .w_full()
        .min_w(0.0)
        .px(8.0)
        .py(4.0)
        .radius(kit.radius.md)
        .fill(if selected {
            tokens.accent
        } else {
            rune::Color::TRANSPARENT
        })
        .border(
            1.0,
            if selected {
                kit.c.text_accent
            } else {
                rune::Color::TRANSPARENT
            },
        )
        .checked(selected)
        .a11y_selected(selected);
    if disabled {
        button = button.disabled(true);
    } else {
        button = button.on_press(on_press);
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
            .truncate()
            .w_full(),
    )
}

fn project_filter_button(
    key: String,
    label: String,
    count: usize,
    selected: bool,
    kit: &Kit,
    tokens: &AnvilTokens,
    project_id: Option<String>,
) -> El {
    let marker = if selected { "✓ " } else { "" };
    let mut button = el()
        .key(key)
        .role("button")
        .label(label.clone())
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .grow(1.0)
        .min_w(0.0)
        .px(10.0)
        .py(5.0)
        .radius(kit.radius.md)
        .fill(if selected {
            tokens.accent
        } else {
            rune::Color::TRANSPARENT
        })
        .checked(selected)
        .a11y_selected(selected);
    if selected {
        button = button
            .description("Selected filter")
            .current(rune::Current::True);
    }
    button
        .on_press(move |state: &mut AppState| {
            state.select_project(project_id.clone());
        })
        .child(
            text(format!("{marker}{label} ({count})"))
                .font(kit.ty.ui_medium)
                .color(if selected {
                    kit.c.text_base
                } else {
                    kit.c.text_muted
                })
                .truncate()
                .w_full(),
        )
}

fn project_input(
    value: &rune::TextEdit,
    label: &'static str,
    placeholder: &'static str,
    rows: usize,
    key: String,
    edit: impl for<'a> Fn(&'a mut AppState) -> &'a mut rune::TextEdit + 'static,
    kit: &Kit,
) -> El {
    TextArea::new(value)
        .label(label)
        .placeholder(placeholder)
        .width(None)
        .rows(rows)
        .max_height(60.0)
        .plain()
        .on_edit(edit)
        .build(kit)
        .key(key)
}

fn create_panel(state: &AppState, editor: &ProjectEditor, kit: &Kit, tokens: &AnvilTokens) -> El {
    let pending = state.project_create_in_flight();
    let name = project_input(
        &editor.name,
        "Project name",
        "Project name",
        1,
        PROJECT_CREATE_NAME_KEY.to_owned(),
        |state| {
            &mut state
                .project_editor
                .as_mut()
                .expect("project create editor")
                .name
        },
        kit,
    );
    let description = project_input(
        &editor.description,
        "Project description",
        "Short description (optional)",
        2,
        PROJECT_CREATE_DESCRIPTION_KEY.to_owned(),
        |state| {
            &mut state
                .project_editor
                .as_mut()
                .expect("project create editor")
                .description
        },
        kit,
    );
    let instructions = project_input(
        &editor.custom_instructions,
        "Project custom instructions",
        "Project instructions (optional)",
        2,
        PROJECT_CREATE_INSTRUCTIONS_KEY.to_owned(),
        |state| {
            &mut state
                .project_editor
                .as_mut()
                .expect("project create editor")
                .custom_instructions
        },
        kit,
    );
    let save = action_button(
        PROJECT_CREATE_SAVE_KEY.to_owned(),
        "Create project".to_owned(),
        if pending {
            "Saving project…".to_owned()
        } else {
            "Validate and create this project".to_owned()
        },
        "Create",
        false,
        pending,
        |state, _tx| {
            state.save_project_editor();
        },
        kit,
        tokens,
    );
    let cancel = action_button(
        PROJECT_CREATE_CANCEL_KEY.to_owned(),
        "Cancel new project".to_owned(),
        "Close the form without creating a project".to_owned(),
        "Cancel",
        false,
        pending,
        |state, tx| {
            if state.cancel_project_editor() {
                tx.focus(PROJECT_NEW_OPEN_KEY, true);
            }
        },
        kit,
        tokens,
    );
    let mut panel = col()
        .key(PROJECT_CREATE_PANEL_KEY)
        .role("form")
        .label("New project")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text("New project")
                .key("project-create-heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(name)
        .child(description)
        .child(instructions);
    if pending {
        panel = panel.child(
            text("Saving project…")
                .key(PROJECT_PENDING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );
    }
    panel.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .justify_end()
            .child(cancel)
            .child(save),
    )
}

fn edit_panel(
    state: &AppState,
    editor: &ProjectEditor,
    project_id: &str,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let pending_update = state.project_update_in_flight_for(project_id);
    let pending_delete = state.project_delete_in_flight_for(project_id);
    let busy = pending_update || pending_delete;
    let blocked_reason = state.project_delete_blocked_reason(project_id);
    let display_name = project_name(state.projects.as_deref(), project_id);

    let name = project_input(
        &editor.name,
        "Project name",
        "Project name",
        1,
        project_edit_name_key(project_id),
        |state| {
            &mut state
                .project_editor
                .as_mut()
                .expect("project edit editor")
                .name
        },
        kit,
    );
    let description = project_input(
        &editor.description,
        "Project description",
        "Description",
        2,
        project_edit_description_key(project_id),
        |state| {
            &mut state
                .project_editor
                .as_mut()
                .expect("project edit editor")
                .description
        },
        kit,
    );
    let instructions = project_input(
        &editor.custom_instructions,
        "Project custom instructions",
        "Project instructions",
        2,
        project_edit_instructions_key(project_id),
        |state| {
            &mut state
                .project_editor
                .as_mut()
                .expect("project edit editor")
                .custom_instructions
        },
        kit,
    );

    let delete_id = project_id.to_owned();
    let delete_description = match blocked_reason {
        Some(reason) if !pending_delete => reason.to_owned(),
        _ => format!("Delete project {display_name}"),
    };
    let delete = action_button(
        project_delete_open_key(project_id),
        format!("Delete project {display_name}"),
        delete_description,
        "Delete",
        true,
        busy || editor.confirming_delete,
        move |state, tx| {
            let confirm_key = project_delete_confirm_key(&delete_id);
            if state.begin_delete_project(&delete_id) {
                tx.focus(confirm_key, true);
            }
        },
        kit,
        tokens,
    );
    let save = action_button(
        project_edit_save_key(project_id),
        format!("Save project {display_name}"),
        if pending_update {
            "Saving project…".to_owned()
        } else {
            "Validate and save this project".to_owned()
        },
        "Save",
        false,
        busy || editor.confirming_delete,
        |state, _tx| {
            state.save_project_editor();
        },
        kit,
        tokens,
    );
    let cancel_id = project_id.to_owned();
    let cancel = action_button(
        project_edit_cancel_key(project_id),
        format!("Cancel editing project {display_name}"),
        "Close the editor without changing this project".to_owned(),
        "Cancel",
        false,
        busy,
        move |state, tx| {
            if state.cancel_project_editor() {
                tx.focus(project_edit_open_key(&cancel_id), true);
            }
        },
        kit,
        tokens,
    );

    let mut panel = col()
        .key(project_edit_panel_key(project_id))
        .role("form")
        .label(format!("Edit project {display_name}"))
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .padding(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text("Edit project")
                .key("project-edit-heading")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base)
                .truncate()
                .w_full(),
        )
        .child(name)
        .child(description)
        .child(instructions);
    if pending_update {
        panel = panel.child(
            text("Saving project…")
                .key(PROJECT_PENDING_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );
    }
    panel = panel.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .justify_end()
            .child(delete)
            .child(save)
            .child(cancel),
    );

    if editor.confirming_delete {
        let confirm_description = if pending_delete {
            "Deleting project…".to_owned()
        } else if let Some(reason) = blocked_reason {
            reason.to_owned()
        } else {
            format!("Permanently delete project {display_name}")
        };
        let confirm_id = project_id.to_owned();
        let confirm = action_button(
            project_delete_confirm_key(project_id),
            format!("Confirm delete project {display_name}"),
            confirm_description,
            "Delete project",
            true,
            busy,
            move |state, _tx| {
                state.confirm_delete_project(&confirm_id);
            },
            kit,
            tokens,
        );
        let cancel_delete = action_button(
            project_delete_cancel_key(project_id),
            format!("Cancel delete project {display_name}"),
            "Keep this project and close the confirmation".to_owned(),
            "Cancel",
            false,
            pending_delete,
            |state, _tx| {
                state.cancel_delete_project();
            },
            kit,
            tokens,
        );
        let mut confirm_panel = col()
            .key(project_delete_panel_key(project_id))
            .role("group")
            .label(format!("Delete project {display_name}"))
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .padding(6.0)
            .radius(kit.radius.md)
            .fill(kit.c.bg_base)
            .border(1.0, kit.c.border_base)
            .child(
                text(format!("Delete \"{display_name}\"?"))
                    .key(project_delete_prompt_key(project_id))
                    .font(kit.ty.small_medium)
                    .color(kit.c.text_base)
                    .wrap()
                    .w_full(),
            )
            .child(
                text("Conversations in this project are kept and become unassigned.")
                    .key("project-delete-detail")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        if let Some(reason) = blocked_reason
            && !pending_delete
        {
            confirm_panel = confirm_panel.child(
                text(reason)
                    .key(project_delete_reason_key(project_id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.danger.fg)
                    .wrap()
                    .w_full(),
            );
        }
        if pending_delete {
            confirm_panel = confirm_panel.child(
                text("Deleting project…")
                    .key(project_delete_pending_key(project_id))
                    .role("status")
                    .font(kit.ty.caption())
                    .color(kit.c.text_muted)
                    .wrap()
                    .w_full(),
            );
        }
        panel = panel.child(
            confirm_panel.child(
                row()
                    .w_full()
                    .min_w(0.0)
                    .gap(4.0)
                    .justify_end()
                    .child(cancel_delete)
                    .child(confirm),
            ),
        );
    }
    panel
}

/// Projects controls shown in the sidebar rail: new/edit/delete forms, filters and edit entries.
pub fn project_section(
    state: &AppState,
    kit: &Kit,
    tokens: &AnvilTokens,
    all_threads: &[anvil_client::protocol::api::ThreadSummary],
) -> El {
    let selected_project = state.selected_project_id.as_deref();
    let new_disabled = state.project_mutation_in_flight();
    let new_button = action_button(
        PROJECT_NEW_OPEN_KEY.to_owned(),
        "New project".to_owned(),
        "Create a new project".to_owned(),
        "New",
        false,
        new_disabled,
        |state, tx| {
            let creating = matches!(
                state.project_editor.as_ref().map(|editor| &editor.mode),
                Some(ProjectEditorMode::Create)
            );
            if creating {
                if state.cancel_project_editor() {
                    tx.focus(PROJECT_NEW_OPEN_KEY, true);
                }
            } else if state.open_project_create() {
                tx.focus(PROJECT_CREATE_NAME_KEY, true);
            }
        },
        kit,
        tokens,
    );

    let mut section = col()
        .key("project-section")
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .padding(0.0);
    let mut filter_col = col()
        .key("project-filters")
        .role("group")
        .label("Project filter")
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .key("project-filters-header")
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(4.0)
                .child(
                    text("Projects")
                        .key("project-filters-heading")
                        .font(kit.ty.caption())
                        .color(kit.c.text_muted)
                        .grow(1.0)
                        .truncate(),
                )
                .child(new_button),
        );
    filter_col = filter_col.child(project_filter_button(
        "project-filter-all".to_owned(),
        "All threads".to_owned(),
        all_threads.len(),
        selected_project.is_none(),
        kit,
        tokens,
        None,
    ));
    if let Some(projects) = state.projects.as_deref() {
        if projects.is_empty() {
            filter_col = filter_col.child(
                text("No projects yet.")
                    .key("project-empty")
                    .font(kit.ty.caption())
                    .color(kit.c.text_faint)
                    .truncate()
                    .w_full(),
            );
        }
        for project in projects {
            let count = all_threads
                .iter()
                .filter(|thread| thread.project_id.as_deref() == Some(project.id.as_str()))
                .count();
            let is_selected = selected_project == Some(project.id.as_str());
            let edit_id = project.id.clone();
            let edit_button = action_button(
                project_edit_open_key(&project.id),
                format!("Edit project {}", project.name),
                "Edit project name, description, instructions or delete it".to_owned(),
                "Edit",
                false,
                new_disabled,
                move |state, tx| {
                    if state.open_project_edit(&edit_id) {
                        tx.focus(project_edit_name_key(&edit_id), true);
                    }
                },
                kit,
                tokens,
            );
            filter_col = filter_col.child(
                row()
                    .key(format!("project-filter-row-{}", project.id))
                    .w_full()
                    .min_w(0.0)
                    .items_center()
                    .gap(2.0)
                    .child(project_filter_button(
                        format!("project-filter-{}", project.id),
                        project.name.clone(),
                        count,
                        is_selected,
                        kit,
                        tokens,
                        Some(project.id.clone()),
                    ))
                    .child(edit_button),
            );
        }
    } else {
        let message = match &state.projects_status {
            LoadState::Failed(_) => "Projects unavailable.",
            LoadState::Loading => "Loading projects…",
            LoadState::Idle | LoadState::Ready => "No projects yet.",
        };
        filter_col = filter_col.child(
            text(message)
                .key("project-empty")
                .font(kit.ty.caption())
                .color(kit.c.text_faint)
                .truncate()
                .w_full(),
        );
    }

    if let Some(editor) = state.project_editor.as_ref() {
        match &editor.mode {
            ProjectEditorMode::Create => {
                section = section.child(create_panel(state, editor, kit, tokens));
            }
            ProjectEditorMode::Edit { project_id } => {
                section = section.child(edit_panel(state, editor, project_id, kit, tokens));
            }
        }
    }
    if let Some(error) = state.project_action_error() {
        section = section.child(
            text(error.to_owned())
                .key(PROJECT_ERROR_KEY)
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.danger.fg)
                .wrap()
                .w_full(),
        );
    }
    section.child(filter_col)
}

/// Inline project picker for one conversation, including an explicit no-project option.
pub fn thread_project_panel(
    state: &AppState,
    thread: &anvil_client::protocol::api::ThreadSummary,
    kit: &Kit,
    tokens: &AnvilTokens,
) -> El {
    let pending = state.thread_project_in_flight_for(&thread.id);
    let current = thread.project_id.as_deref();
    let none_thread = thread.id.clone();
    let none_option = option_button(
        thread_project_option_key(&thread.id, None),
        format!("No project for {}", thread.title),
        "No project".to_owned(),
        if current.is_none() {
            "Selected project".to_owned()
        } else {
            format!("Move {} to no project", thread.title)
        },
        current.is_none(),
        pending,
        move |state, _tx| {
            state.assign_thread_project(&none_thread, None);
        },
        kit,
        tokens,
    );
    let mut panel = col()
        .key(thread_project_panel_key(&thread.id))
        .role("group")
        .label(format!("Project for {}", thread.title))
        .w_full()
        .min_w(0.0)
        .gap(2.0)
        .padding(4.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(
            text("Move to project")
                .key("thread-project-heading")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        )
        .child(none_option);
    if let Some(projects) = state.projects.as_deref() {
        for project in projects {
            let option_thread = thread.id.clone();
            let option_id = project.id.clone();
            let selected = current == Some(project.id.as_str());
            panel = panel.child(option_button(
                thread_project_option_key(&thread.id, Some(&project.id)),
                format!("Move {} to project {}", thread.title, project.name),
                project.name.clone(),
                if selected {
                    "Selected project".to_owned()
                } else {
                    format!("Move {} to {}", thread.title, project.name)
                },
                selected,
                pending,
                move |state, _tx| {
                    state.assign_thread_project(&option_thread, Some(&option_id));
                },
                kit,
                tokens,
            ));
        }
    }
    if pending {
        panel = panel.child(
            text("Updating project…")
                .key("thread-project-pending")
                .role("status")
                .font(kit.ty.caption())
                .color(kit.c.text_muted)
                .truncate()
                .w_full(),
        );
    }
    let cancel = action_button(
        thread_project_cancel_key(&thread.id),
        format!("Cancel project assignment for {}", thread.title),
        "Close the project picker without changing membership".to_owned(),
        "Cancel",
        false,
        pending,
        |state, _tx| {
            state.close_thread_project_menu();
        },
        kit,
        tokens,
    );
    panel.child(
        row()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .justify_end()
            .child(cancel),
    )
}
