mod support;

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use anvil_client::protocol::api::{
    CreateProjectRequest, CreateThreadRequest, NullableField, StartTurnRequest, ThreadSnapshot,
    ThreadSummary, TurnItemContent, TurnItemRecord, TurnRecord, TurnStatus, UpdateProjectRequest,
    UpdateThreadRequest,
};
use anvil_client::protocol::events::{ItemDisplayRole, TurnItemKind};
use anvil_client::protocol::memory::{Project, ThreadMemoryMode};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::{Client, ClientError, Health};
use anvil_desktop::app::{AppState, ConnectionStatus, DEFAULT_WINDOW_SIZE, LoadState, SceneMode};
use anvil_desktop::views::projects::{
    PROJECT_CREATE_DESCRIPTION_KEY, PROJECT_CREATE_INSTRUCTIONS_KEY, PROJECT_CREATE_NAME_KEY,
    PROJECT_CREATE_PANEL_KEY, PROJECT_CREATE_SAVE_KEY, PROJECT_ERROR_KEY, PROJECT_NEW_OPEN_KEY,
    project_delete_cancel_key, project_delete_confirm_key, project_delete_open_key,
    project_delete_panel_key, project_delete_prompt_key, project_edit_cancel_key,
    project_edit_description_key, project_edit_instructions_key, project_edit_name_key,
    project_edit_open_key, project_edit_panel_key, project_edit_save_key,
    thread_project_cancel_key, thread_project_open_key, thread_project_option_key,
    thread_project_panel_key,
};
use anvil_desktop::views::sidebar::{
    LocalDate, draft_key_for, thread_action_error_key, thread_actions_key, thread_row_key,
};
use anvil_desktop::worker::{DEFAULT_SERVER_URL, FakeClock, RuntimeState, Transport, TurnStream};
use anvil_desktop::{app, app_spec, scenes};
use rune::{Env, Runtime};
use support::{CannedResponse, TestServer};

const MODEL_ID: &str = "opencode-go/deepseek-v4.1-flash";
const THREAD_A: &str = "thread-project-alpha";
const THREAD_B: &str = "thread-project-beta";

fn lock_project_test() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|error| error.into_inner())
}

fn project(id: &str, name: &str, description: &str, instructions: &str) -> Project {
    Project {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        name: name.to_owned(),
        description: description.to_owned(),
        custom_instructions: instructions.to_owned(),
        created_at: "2026-12-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-01T00:00:00.000Z".to_owned(),
    }
}

fn thread_summary(
    id: &str,
    title: &str,
    project_id: Option<&str>,
    active_leaf_turn_id: Option<&str>,
    updated_at: &str,
) -> ThreadSummary {
    ThreadSummary {
        id: id.to_owned(),
        user_id: "local".to_owned(),
        project_id: project_id.map(str::to_owned),
        title: title.to_owned(),
        memory_mode: ThreadMemoryMode::Full,
        active_leaf_turn_id: active_leaf_turn_id.map(str::to_owned),
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        updated_at: updated_at.to_owned(),
    }
}

fn item_record(
    id: &str,
    turn_id: &str,
    seq: u32,
    kind: TurnItemKind,
    text: &str,
) -> TurnItemRecord {
    TurnItemRecord {
        id: id.to_owned(),
        turn_id: turn_id.to_owned(),
        seq,
        role: ItemDisplayRole::Bubble,
        kind,
        content: TurnItemContent {
            text: text.to_owned(),
            summary_index: None,
            artifact_id: None,
            mime_type: None,
            title: None,
        },
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
    }
}

fn turn_record(thread_id: &str, turn_id: &str, prompt: &str, answer: &str) -> TurnRecord {
    TurnRecord {
        id: turn_id.to_owned(),
        thread_id: thread_id.to_owned(),
        parent_turn_id: None,
        client_message_id: format!("client-{turn_id}"),
        user_text: prompt.to_owned(),
        status: TurnStatus::Completed,
        route: None,
        model_id: MODEL_ID.to_owned(),
        usage: None,
        error: None,
        created_at: "2026-12-16T09:00:00.000Z".to_owned(),
        completed_at: Some("2026-12-16T09:00:05.000Z".to_owned()),
        items: vec![
            item_record(
                &format!("item-{turn_id}-user"),
                turn_id,
                1,
                TurnItemKind::UserMessage,
                prompt,
            ),
            item_record(
                &format!("item-{turn_id}-answer"),
                turn_id,
                2,
                TurnItemKind::AgentMessage,
                answer,
            ),
        ],
        sources: Vec::new(),
        memory_citations: Vec::new(),
        attachments: Vec::new(),
    }
}

fn snapshot_for(thread: &ThreadSummary, prompt: &str, answer: &str) -> ThreadSnapshot {
    let turn_id = thread
        .active_leaf_turn_id
        .clone()
        .expect("snapshot thread has active leaf turn");
    ThreadSnapshot {
        thread: thread.clone(),
        turns: vec![turn_record(&thread.id, &turn_id, prompt, answer)],
        active_path_turn_ids: vec![turn_id],
    }
}

fn unsupported(parameter: &'static str) -> ClientError {
    ClientError::InvalidRequest {
        parameter,
        reason: "unexpected projects test transport call",
    }
}

#[derive(Default)]
struct ProjectTransportState {
    projects: Vec<Project>,
    threads: Vec<ThreadSummary>,
    snapshots: HashMap<String, ThreadSnapshot>,
    create_steps: VecDeque<Result<Project, &'static str>>,
    update_steps: VecDeque<Result<Project, &'static str>>,
    delete_steps: VecDeque<Result<(), &'static str>>,
    thread_update_steps: VecDeque<Result<ThreadSummary, &'static str>>,
    create_thread_steps: VecDeque<Result<ThreadSummary, &'static str>>,
    create_project_calls: Vec<CreateProjectRequest>,
    update_project_calls: Vec<(String, UpdateProjectRequest)>,
    delete_project_calls: Vec<String>,
    update_thread_calls: Vec<(String, UpdateThreadRequest)>,
    create_thread_calls: Vec<CreateThreadRequest>,
    open_turn_calls: Vec<(String, StartTurnRequest)>,
    list_projects_calls: usize,
    list_threads_calls: usize,
    snapshot_calls: Vec<String>,
    other_calls: usize,
}

#[derive(Clone, Default)]
struct ProjectTransport {
    state: Arc<Mutex<ProjectTransportState>>,
}

impl std::fmt::Debug for ProjectTransport {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ProjectTransport")
            .field("total_calls", &self.total_calls())
            .finish()
    }
}

impl ProjectTransport {
    fn new(projects: Vec<Project>, threads: Vec<ThreadSummary>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ProjectTransportState {
                projects,
                threads,
                ..ProjectTransportState::default()
            })),
        }
    }

    fn seed_snapshot(&self, snapshot: ThreadSnapshot) {
        if let Some(thread) = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .threads
            .iter_mut()
            .find(|thread| thread.id == snapshot.thread.id)
        {
            *thread = snapshot.thread.clone();
        }
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshots
            .insert(snapshot.thread.id.clone(), snapshot);
    }

    fn push_create_ok(&self, project: Project) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_steps
            .push_back(Ok(project));
    }

    fn push_update_ok(&self, project: Project) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(Ok(project));
    }

    fn push_delete_ok(&self) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_steps
            .push_back(Ok(()));
    }

    fn push_delete_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_steps
            .push_back(Err(reason));
    }

    fn push_update_err(&self, reason: &'static str) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_steps
            .push_back(Err(reason));
    }

    fn remove_project_externally(&self, project_id: &str) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.projects.retain(|item| item.id != project_id);
        for thread in &mut state.threads {
            if thread.project_id.as_deref() == Some(project_id) {
                thread.project_id = None;
            }
        }
        for snapshot in state.snapshots.values_mut() {
            if snapshot.thread.project_id.as_deref() == Some(project_id) {
                snapshot.thread.project_id = None;
            }
        }
    }

    fn push_thread_update_ok(&self, summary: ThreadSummary) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .thread_update_steps
            .push_back(Ok(summary));
    }

    fn push_create_thread_ok(&self, summary: ThreadSummary) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_thread_steps
            .push_back(Ok(summary));
    }

    fn create_project_calls(&self) -> Vec<CreateProjectRequest> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_project_calls
            .clone()
    }

    fn update_project_calls(&self) -> Vec<(String, UpdateProjectRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_project_calls
            .clone()
    }

    fn delete_project_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .delete_project_calls
            .clone()
    }

    fn update_thread_calls(&self) -> Vec<(String, UpdateThreadRequest)> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .update_thread_calls
            .clone()
    }

    fn create_thread_calls(&self) -> Vec<CreateThreadRequest> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .create_thread_calls
            .clone()
    }

    fn list_projects_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_projects_calls
    }

    fn list_threads_calls(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .list_threads_calls
    }

    fn snapshot_calls(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .snapshot_calls
            .clone()
    }

    fn total_calls(&self) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.create_project_calls.len()
            + state.update_project_calls.len()
            + state.delete_project_calls.len()
            + state.update_thread_calls.len()
            + state.create_thread_calls.len()
            + state.open_turn_calls.len()
            + state.snapshot_calls.len()
            + state.list_projects_calls
            + state.list_threads_calls
            + state.other_calls
    }
}

impl Transport for ProjectTransport {
    fn health(&self) -> Result<Health, ClientError> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .other_calls += 1;
        Err(unsupported("health"))
    }

    fn list_projects(&self) -> Result<Vec<Project>, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.list_projects_calls += 1;
        Ok(state.projects.clone())
    }

    fn create_project(&self, request: &CreateProjectRequest) -> Result<Project, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.create_project_calls.push(request.clone());
            state.create_steps.pop_front()
        }
        .ok_or_else(|| unsupported("create_project"))?;
        match step {
            Ok(project) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.projects.retain(|item| item.id != project.id);
                state.projects.insert(0, project.clone());
                Ok(project)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "create_project",
                reason,
            }),
        }
    }

    fn update_project(
        &self,
        project_id: &str,
        request: &UpdateProjectRequest,
    ) -> Result<Project, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .update_project_calls
                .push((project_id.to_owned(), request.clone()));
            state.update_steps.pop_front()
        }
        .ok_or_else(|| unsupported("update_project"))?;
        match step {
            Ok(project) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if let Some(existing) = state.projects.iter_mut().find(|item| item.id == project.id)
                {
                    *existing = project.clone();
                } else {
                    state.projects.insert(0, project.clone());
                }
                Ok(project)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "update_project",
                reason,
            }),
        }
    }

    fn delete_project(&self, project_id: &str) -> Result<(), ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.delete_project_calls.push(project_id.to_owned());
            state.delete_steps.pop_front()
        }
        .ok_or_else(|| unsupported("delete_project"))?;
        match step {
            Ok(()) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.projects.retain(|item| item.id != project_id);
                for thread in &mut state.threads {
                    if thread.project_id.as_deref() == Some(project_id) {
                        thread.project_id = None;
                    }
                }
                for snapshot in state.snapshots.values_mut() {
                    if snapshot.thread.project_id.as_deref() == Some(project_id) {
                        snapshot.thread.project_id = None;
                    }
                }
                Ok(())
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "delete_project",
                reason,
            }),
        }
    }

    fn list_threads(&self) -> Result<Vec<ThreadSummary>, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.list_threads_calls += 1;
        Ok(state.threads.clone())
    }

    fn get_thread_snapshot(&self, thread_id: &str) -> Result<ThreadSnapshot, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.snapshot_calls.push(thread_id.to_owned());
        state
            .snapshots
            .get(thread_id)
            .cloned()
            .ok_or_else(|| ClientError::InvalidRequest {
                parameter: "snapshot",
                reason: "no snapshot for thread",
            })
    }

    fn create_thread(&self, request: &CreateThreadRequest) -> Result<ThreadSummary, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state.create_thread_calls.push(request.clone());
            state.create_thread_steps.pop_front()
        }
        .ok_or_else(|| unsupported("create_thread"))?;
        match step {
            Ok(thread) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                state.threads.retain(|item| item.id != thread.id);
                state.threads.insert(0, thread.clone());
                Ok(thread)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "create_thread",
                reason,
            }),
        }
    }

    fn open_turn(
        &self,
        thread_id: &str,
        request: &StartTurnRequest,
    ) -> Result<TurnStream, ClientError> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state
            .open_turn_calls
            .push((thread_id.to_owned(), request.clone()));
        Err(unsupported("open_turn"))
    }

    fn update_thread(
        &self,
        thread_id: &str,
        request: &UpdateThreadRequest,
    ) -> Result<ThreadSummary, ClientError> {
        let step = {
            let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
            state
                .update_thread_calls
                .push((thread_id.to_owned(), request.clone()));
            state.thread_update_steps.pop_front()
        }
        .ok_or_else(|| unsupported("update_thread"))?;
        match step {
            Ok(summary) => {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                if let Some(existing) = state.threads.iter_mut().find(|item| item.id == summary.id)
                {
                    *existing = summary.clone();
                }
                if let Some(snapshot) = state.snapshots.get_mut(&summary.id) {
                    snapshot.thread = summary.clone();
                }
                Ok(summary)
            }
            Err(reason) => Err(ClientError::InvalidRequest {
                parameter: "update_thread",
                reason,
            }),
        }
    }
}

fn base_state(
    transport: Arc<ProjectTransport>,
    projects: Vec<Project>,
    threads: Vec<ThreadSummary>,
    selected_project_id: Option<&str>,
    selected_thread_id: Option<&str>,
    snapshot: Option<ThreadSnapshot>,
) -> (AppState, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock.clone());
    runtime
        .connect(DEFAULT_SERVER_URL)
        .expect("connect deterministic projects test server");
    let mut state = AppState::with_runtime(runtime);
    state.scene = SceneMode::Workspace;
    state.connection_status = ConnectionStatus::Connected;
    state.projects = Some(projects);
    state.projects_status = LoadState::Ready;
    state.threads = Some(threads);
    state.threads_status = LoadState::Ready;
    state.selected_model = Some(ModelSelection::Provider(MODEL_ID.to_owned()));
    state.selection_seq = 1;
    state.local_date = LocalDate::new(2026, 12, 16, 0);
    state.selected_project_id = selected_project_id.map(str::to_owned);
    state.selected_thread_id = selected_thread_id.map(str::to_owned);
    state.thread_selection_seq = if selected_thread_id.is_some() { 1 } else { 0 };
    state.snapshot_status = if snapshot.is_some() {
        LoadState::Ready
    } else {
        LoadState::Idle
    };
    state.selected_snapshot = snapshot;
    state.startup_suppressed = true;
    (state, clock)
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

fn viewport_has_no_overflow(rt: &Runtime<AppState>, label: &str) {
    assert!(
        rt.overflow_warnings().is_empty(),
        "{label} overflowed: {:?}",
        rt.overflow_warnings()
    );
}

struct TestRuntime {
    rt: Runtime<AppState>,
    clock: Arc<FakeClock>,
    time: f64,
}

#[derive(Clone, Copy)]
enum EditorField {
    Name,
    Description,
    Instructions,
}

impl TestRuntime {
    fn new(state: AppState, clock: Arc<FakeClock>, dark: bool) -> Self {
        let mut rt = app()
            .wheel_glide(false)
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(1.0 / 60.0);
        Self {
            rt,
            clock,
            time: 1.0 / 60.0,
        }
    }

    fn pump(&mut self) {
        self.time += 1.0 / 60.0;
        self.clock.set(self.time);
        self.rt.frame(self.time);
    }

    fn settle(&mut self) {
        self.rt.settle_all();
        self.pump();
    }

    fn wait_until(&mut self, label: &str, mut predicate: impl FnMut(&AppState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.pump();
            if predicate(&self.rt.state) {
                self.settle();
                return;
            }
            if Instant::now() > deadline {
                panic!(
                    "timed out waiting for {label}; selected_project={:?} selected_thread={:?} projects={:?} threads={:?} pending_creates={} pending_updates={:?} pending_deletes={:?} pending_thread_projects={:?} action_error={:?} pending_requests={}",
                    self.rt.state.selected_project_id,
                    self.rt.state.selected_thread_id,
                    self.rt.state.projects.as_ref().map(|projects| projects
                        .iter()
                        .map(|project| project.id.clone())
                        .collect::<Vec<_>>()),
                    self.rt.state.threads.as_ref().map(|threads| threads
                        .iter()
                        .map(|thread| (thread.id.clone(), thread.project_id.clone()))
                        .collect::<Vec<_>>()),
                    self.rt.state.pending_project_creates.len(),
                    self.rt.state.pending_project_updates.len(),
                    self.rt.state.pending_project_deletes.len(),
                    self.rt.state.pending_thread_projects.len(),
                    self.rt.state.project_action_error,
                    self.rt.state.pending_requests.len(),
                );
            }
            std::thread::sleep(Duration::from_millis(2));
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
        self.pump();
        self.rt.pointer_down(x, y);
        self.rt.pointer_up(x, y);
        self.pump();
        self.settle();
    }

    fn set_editor_field(&mut self, field: EditorField, text: &str) {
        let text = text.to_owned();
        self.rt.update(|state, _tx| {
            let editor = state.project_editor.as_mut().expect("project editor open");
            match field {
                EditorField::Name => editor.name.replace_text(text),
                EditorField::Description => editor.description.replace_text(text),
                EditorField::Instructions => editor.custom_instructions.replace_text(text),
            }
        });
        self.settle();
    }
}

fn expect_invalid(error: ClientError, parameter: &str) {
    match error {
        ClientError::InvalidRequest {
            parameter: actual, ..
        } => assert_eq!(actual, parameter),
        other => panic!("expected invalid request for {parameter}, got {other:?}"),
    }
}

#[test]
fn client_project_crud_round_trips_over_loopback_and_validates() {
    let created = r#"{"id":"proj_server","userId":"local","name":"Server project","description":"Server description","customInstructions":"Server instructions","createdAt":"2026-12-17T10:00:00.000Z","updatedAt":"2026-12-17T10:00:00.000Z"}"#;
    let updated = r#"{"id":"proj/a b","userId":"local","name":"Edited","description":"","customInstructions":"New instructions","createdAt":"2026-12-17T10:00:00.000Z","updatedAt":"2026-12-17T10:05:00.000Z"}"#;
    let thread = r#"{"id":"thread-1","userId":"local","projectId":null,"title":"Thread","memoryMode":"full","activeLeafTurnId":null,"createdAt":"2026-12-17T10:00:00.000Z","updatedAt":"2026-12-17T10:05:00.000Z"}"#;
    let server = TestServer::start(vec![
        CannedResponse::json(201, format!(r#"{{"project":{created}}}"#)),
        CannedResponse::json(200, format!(r#"{{"project":{updated}}}"#)),
        CannedResponse::json(200, r#"{"deleted":true}"#),
        CannedResponse::json(200, format!(r#"{{"thread":{thread}}}"#)),
    ]);
    let client = Client::new(&server.base_url()).expect("loopback client");

    let created_project = client
        .create_project(&CreateProjectRequest {
            name: "  Server project  ".to_owned(),
            description: Some("  Server description  ".to_owned()),
            custom_instructions: Some("  Server instructions  ".to_owned()),
        })
        .expect("create project response");
    assert_eq!(created_project.id, "proj_server");
    assert_eq!(created_project.name, "Server project");
    assert_eq!(created_project.description, "Server description");
    assert_eq!(created_project.custom_instructions, "Server instructions");

    let updated_project = client
        .update_project(
            "proj/a b",
            &UpdateProjectRequest {
                name: Some("  Edited  ".to_owned()),
                description: Some("   ".to_owned()),
                custom_instructions: Some("  New instructions  ".to_owned()),
            },
        )
        .expect("update project response");
    assert_eq!(updated_project.name, "Edited");
    assert_eq!(updated_project.description, "");
    assert_eq!(updated_project.custom_instructions, "New instructions");

    client
        .delete_project("proj/a b")
        .expect("delete project response");

    let updated_thread = client
        .update_thread(
            "thread-1",
            &UpdateThreadRequest {
                project_id: NullableField::Null,
                ..UpdateThreadRequest::default()
            },
        )
        .expect("clear thread project response");
    assert_eq!(updated_thread.project_id, None);

    expect_invalid(
        client
            .create_project(&CreateProjectRequest {
                name: "   ".to_owned(),
                description: None,
                custom_instructions: None,
            })
            .unwrap_err(),
        "name",
    );
    expect_invalid(
        client
            .create_project(&CreateProjectRequest {
                name: "a".repeat(121),
                description: None,
                custom_instructions: None,
            })
            .unwrap_err(),
        "name",
    );
    expect_invalid(
        client
            .create_project(&CreateProjectRequest {
                name: "Valid".to_owned(),
                description: Some("d".repeat(1001)),
                custom_instructions: None,
            })
            .unwrap_err(),
        "description",
    );
    expect_invalid(
        client
            .create_project(&CreateProjectRequest {
                name: "Valid".to_owned(),
                description: None,
                custom_instructions: Some("i".repeat(4001)),
            })
            .unwrap_err(),
        "customInstructions",
    );
    expect_invalid(
        client
            .update_project(
                "",
                &UpdateProjectRequest {
                    name: Some("Edited".to_owned()),
                    ..UpdateProjectRequest::default()
                },
            )
            .unwrap_err(),
        "projectId",
    );
    expect_invalid(
        client
            .update_project(
                "proj/a b",
                &UpdateProjectRequest {
                    description: Some("d".repeat(1001)),
                    ..UpdateProjectRequest::default()
                },
            )
            .unwrap_err(),
        "description",
    );
    expect_invalid(client.delete_project("").unwrap_err(), "projectId");

    let requests = server.requests();
    assert_eq!(requests.len(), 4, "{requests:?}");
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/projects");
    assert_eq!(
        requests[0].body_text(),
        r#"{"name":"Server project","description":"Server description","customInstructions":"Server instructions"}"#
    );
    assert_eq!(requests[1].method, "PATCH");
    assert_eq!(requests[1].target, "/api/projects/proj%2Fa%20b");
    assert_eq!(
        requests[1].body_text(),
        r#"{"name":"Edited","description":"","customInstructions":"New instructions"}"#
    );
    assert_eq!(requests[2].method, "DELETE");
    assert_eq!(requests[2].target, "/api/projects/proj%2Fa%20b");
    assert!(requests[2].body.is_empty());
    assert_eq!(requests[3].method, "PATCH");
    assert_eq!(requests[3].target, "/api/threads/thread-1");
    assert_eq!(requests[3].body_text(), r#"{"projectId":null}"#);
}

#[test]
fn project_create_validates_invalid_fields_and_applies_server_record_with_new_chat() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let alpha_thread = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let alpha_snapshot = snapshot_for(&alpha_thread, "Alpha prompt", "Alpha answer.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone()],
        vec![alpha_thread.clone()],
    ));
    transport.seed_snapshot(alpha_snapshot.clone());
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha.clone()],
        vec![alpha_thread.clone()],
        None,
        Some(THREAD_A),
        Some(alpha_snapshot.clone()),
    );
    state.set_draft_text("Alpha thread draft survives project creation.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(PROJECT_NEW_OPEN_KEY);
    assert!(has_key(&rt.rt, PROJECT_CREATE_PANEL_KEY));
    assert!(has_key(&rt.rt, PROJECT_CREATE_NAME_KEY));
    assert!(has_key(&rt.rt, PROJECT_CREATE_DESCRIPTION_KEY));
    assert!(has_key(&rt.rt, PROJECT_CREATE_INSTRUCTIONS_KEY));

    rt.set_editor_field(EditorField::Name, "   ");
    rt.click_key(PROJECT_CREATE_SAVE_KEY);
    assert!(transport.create_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Project name must not be empty.")
    );
    assert!(has_key(&rt.rt, PROJECT_CREATE_PANEL_KEY));

    rt.set_editor_field(EditorField::Name, &"n".repeat(121));
    rt.click_key(PROJECT_CREATE_SAVE_KEY);
    assert!(transport.create_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Project name must be 120 characters or fewer.")
    );

    rt.set_editor_field(EditorField::Name, "New Project");
    rt.set_editor_field(EditorField::Description, &"d".repeat(1001));
    rt.click_key(PROJECT_CREATE_SAVE_KEY);
    assert!(transport.create_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Description must be 1000 characters or fewer.")
    );

    rt.set_editor_field(EditorField::Description, "Draft description");
    rt.set_editor_field(EditorField::Instructions, &"i".repeat(4001));
    rt.click_key(PROJECT_CREATE_SAVE_KEY);
    assert!(transport.create_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Custom instructions must be 4000 characters or fewer.")
    );

    transport.push_create_ok(project(
        "proj-new",
        "New Project",
        "Server-normalized description",
        "Server-normalized instructions",
    ));
    rt.set_editor_field(EditorField::Name, "  New Project  ");
    rt.set_editor_field(EditorField::Description, "  Draft description  ");
    rt.set_editor_field(EditorField::Instructions, "  Draft instructions  ");
    rt.click_key(PROJECT_CREATE_SAVE_KEY);
    rt.wait_until("project created from server record", |state| {
        state.pending_project_creates.is_empty()
            && state.project_editor.is_none()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects.first().is_some_and(|p| p.id == "proj-new"))
            && state.selected_project_id.as_deref() == Some("proj-new")
    });

    assert_eq!(
        transport.create_project_calls(),
        vec![CreateProjectRequest {
            name: "New Project".to_owned(),
            description: Some("Draft description".to_owned()),
            custom_instructions: Some("Draft instructions".to_owned()),
        }]
    );
    let projects = rt.rt.state.projects.as_ref().unwrap();
    assert_eq!(projects.len(), 2);
    assert_eq!(
        projects[0],
        project(
            "proj-new",
            "New Project",
            "Server-normalized description",
            "Server-normalized instructions",
        ),
        "project list must use the server-returned record"
    );
    assert_eq!(projects[1], alpha);
    assert!(rt.rt.state.project_action_error.is_none());
    assert!(!has_key(&rt.rt, PROJECT_ERROR_KEY));
    assert!(rt.rt.state.selected_thread_id.is_none());
    assert!(rt.rt.state.selected_snapshot.is_none());
    assert_eq!(
        rt.rt.state.draft_key(),
        draft_key_for(DEFAULT_SERVER_URL, None, Some("proj-new"))
    );
    assert_eq!(rt.rt.state.draft.text, "");
    let alpha_key = draft_key_for(DEFAULT_SERVER_URL, Some(THREAD_A), None);
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&alpha_key)
            .map(String::as_str),
        Some("Alpha thread draft survives project creation.")
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("New chat in New Project"), "{text}");
    assert!(text.contains("Project scope: New Project"), "{text}");
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-project-1")
            .description
            .as_deref(),
        None
    );
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-proj-new")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(has_key(&rt.rt, "project-edit-open-proj-new"));
    viewport_has_no_overflow(&rt.rt, "project create scene");
}

#[test]
fn project_edit_validates_invalid_edits_applies_server_record_and_preserves_failure_state() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let beta_thread = thread_summary(
        THREAD_B,
        "Beta conversation",
        Some("project-2"),
        Some("turn-beta"),
        "2026-12-16T10:00:00.000Z",
    );
    let beta_snapshot = snapshot_for(&beta_thread, "Beta prompt", "Beta answer remains.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![beta_thread.clone()],
    ));
    transport.seed_snapshot(beta_snapshot.clone());
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha.clone(), beta.clone()],
        vec![beta_thread.clone()],
        Some("project-2"),
        Some(THREAD_B),
        Some(beta_snapshot.clone()),
    );
    state.set_draft_text("Beta draft survives edits.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&project_edit_open_key("project-2"));
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-2")));
    {
        let editor = rt.rt.state.project_editor.as_ref().unwrap();
        assert_eq!(editor.name.text, "Beta");
        assert_eq!(editor.description.text, "Beta description");
        assert_eq!(editor.custom_instructions.text, "Beta instructions");
    }

    rt.set_editor_field(EditorField::Name, "   ");
    rt.click_key(&project_edit_save_key("project-2"));
    assert!(transport.update_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Project name must not be empty.")
    );
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-2")));

    rt.set_editor_field(EditorField::Name, &"n".repeat(121));
    rt.click_key(&project_edit_save_key("project-2"));
    assert!(transport.update_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Project name must be 120 characters or fewer.")
    );

    rt.set_editor_field(EditorField::Name, "Beta");
    rt.set_editor_field(EditorField::Description, &"d".repeat(1001));
    rt.click_key(&project_edit_save_key("project-2"));
    assert!(transport.update_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Description must be 1000 characters or fewer.")
    );

    rt.set_editor_field(EditorField::Description, "Beta description");
    rt.set_editor_field(EditorField::Instructions, &"i".repeat(4001));
    rt.click_key(&project_edit_save_key("project-2"));
    assert!(transport.update_project_calls().is_empty());
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Custom instructions must be 4000 characters or fewer.")
    );
    assert_eq!(
        rt.rt.state.projects.as_ref().unwrap()[1],
        beta,
        "invalid edits must not change the project list"
    );

    let server_updated = project(
        "project-2",
        "Beta Renamed (server)",
        "",
        "Server instructions",
    );
    transport.push_update_ok(server_updated.clone());
    rt.set_editor_field(EditorField::Name, "  Beta Renamed  ");
    rt.set_editor_field(EditorField::Description, "   ");
    rt.set_editor_field(EditorField::Instructions, "  Cite sources  ");
    rt.click_key(&project_edit_save_key("project-2"));
    rt.wait_until("project update applied from server", |state| {
        state.pending_project_updates.is_empty()
            && state.project_editor.is_none()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects.get(1) == Some(&server_updated))
    });

    assert_eq!(
        transport.update_project_calls(),
        vec![(
            "project-2".to_owned(),
            UpdateProjectRequest {
                name: Some("Beta Renamed".to_owned()),
                description: Some(String::new()),
                custom_instructions: Some("Cite sources".to_owned()),
            },
        )]
    );
    assert_eq!(
        rt.rt.state.projects.as_ref().unwrap()[0],
        alpha,
        "other projects stay untouched"
    );
    assert_eq!(
        rt.rt.state.selected_project_id.as_deref(),
        Some("project-2")
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_B));
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&beta_snapshot));
    assert_eq!(rt.rt.state.draft.text, "Beta draft survives edits.");
    let text = all_text(&rt.rt);
    assert!(text.contains("Beta Renamed (server)"), "{text}");
    assert!(
        !text.contains("Beta (1)"),
        "old project name must be replaced: {text}"
    );
    assert!(rt.rt.state.project_action_error.is_none());
    assert!(!has_key(&rt.rt, &project_edit_panel_key("project-2")));

    // A server-side edit refusal keeps the previous record and the open editor text.
    transport.push_update_err("simulated edit refusal");
    rt.click_key(&project_edit_open_key("project-2"));
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-2")));
    rt.set_editor_field(EditorField::Name, "Unsaved failure title");
    rt.click_key(&project_edit_save_key("project-2"));
    rt.wait_until("project edit failure shown", |state| {
        state.pending_project_updates.is_empty()
            && state
                .project_action_error()
                .is_some_and(|error| error.contains("simulated edit refusal"))
    });
    assert_eq!(
        rt.rt.state.projects.as_ref().unwrap()[1],
        server_updated,
        "failed edit must not mutate the project list"
    );
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-2")));
    assert_eq!(
        rt.rt
            .state
            .project_editor
            .as_ref()
            .map(|editor| editor.name.text.as_str()),
        Some("Unsaved failure title")
    );
    assert!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY)
            .text
            .as_deref()
            .is_some_and(|error| error.contains("Could not save project:")
                && error.contains("simulated edit refusal"))
    );
    rt.click_key(&project_edit_cancel_key("project-2"));
    assert!(!has_key(&rt.rt, &project_edit_panel_key("project-2")));
    assert!(rt.rt.state.project_editor.is_none());
}

#[test]
fn project_delete_requires_confirmation_and_failure_preserves_state() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let alpha_thread = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let alpha_snapshot = snapshot_for(&alpha_thread, "Alpha prompt", "Alpha answer stays visible.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone()],
    ));
    transport.seed_snapshot(alpha_snapshot.clone());
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone()],
        Some("project-1"),
        Some(THREAD_A),
        Some(alpha_snapshot.clone()),
    );
    state.set_draft_text("Draft survives failed project delete.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&project_edit_open_key("project-1"));
    rt.click_key(&project_delete_open_key("project-1"));
    assert!(has_key(&rt.rt, &project_delete_panel_key("project-1")));
    assert!(has_key(&rt.rt, &project_delete_prompt_key("project-1")));
    assert!(
        transport.delete_project_calls().is_empty(),
        "delete must wait for explicit confirmation"
    );
    assert_eq!(
        find_by_key(&rt.rt, &project_delete_prompt_key("project-1"))
            .text
            .as_deref(),
        Some("Delete \"Anvil\"?")
    );
    assert!(
        all_text(&rt.rt).contains("Conversations in this project are kept and become unassigned.")
    );
    let confirm = find_by_key(&rt.rt, &project_delete_confirm_key("project-1"));
    assert!(!confirm.disabled);

    transport.push_delete_err("simulated delete refusal");
    rt.click_key(&project_delete_confirm_key("project-1"));
    rt.wait_until("project delete refusal shown", |state| {
        state.pending_project_deletes.is_empty()
            && state
                .project_action_error()
                .is_some_and(|error| error.contains("simulated delete refusal"))
    });
    assert_eq!(
        transport.delete_project_calls(),
        vec!["project-1".to_owned()]
    );
    assert!(transport.list_threads_calls() == 0);
    assert_eq!(
        rt.rt.state.projects.as_ref().unwrap(),
        &vec![alpha.clone(), beta.clone()]
    );
    assert_eq!(
        rt.rt.state.selected_project_id.as_deref(),
        Some("project-1")
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(
        rt.rt.state.selected_snapshot.as_ref(),
        Some(&alpha_snapshot)
    );
    assert_eq!(
        rt.rt.state.draft.text,
        "Draft survives failed project delete."
    );
    assert!(has_key(&rt.rt, &project_delete_panel_key("project-1")));
    assert!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY)
            .text
            .as_deref()
            .is_some_and(|error| error.contains("Could not delete project:")
                && error.contains("simulated delete refusal"))
    );
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));

    rt.click_key(&project_delete_cancel_key("project-1"));
    assert!(!has_key(&rt.rt, &project_delete_panel_key("project-1")));
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-1")));
    assert_eq!(rt.rt.state.projects.as_ref().unwrap(), &vec![alpha, beta]);
}

#[test]
fn project_delete_selected_reconciles_unassigned_threads_from_server_and_keeps_thread_visible() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let alpha_thread = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let beta_thread = thread_summary(
        THREAD_B,
        "Beta conversation",
        Some("project-2"),
        Some("turn-beta"),
        "2026-12-16T11:00:00.000Z",
    );
    let alpha_snapshot = snapshot_for(
        &alpha_thread,
        "Alpha prompt",
        "Surviving alpha answer stays visible after project deletion.",
    );
    let beta_snapshot = snapshot_for(&beta_thread, "Beta prompt", "Beta answer remains.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
    ));
    transport.seed_snapshot(alpha_snapshot.clone());
    transport.seed_snapshot(beta_snapshot);
    transport.push_delete_ok();
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha, beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
        Some("project-1"),
        Some(THREAD_A),
        Some(alpha_snapshot.clone()),
    );
    state.set_draft_text("Alpha thread draft survives project deletion.");
    let deleted_new_chat_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"));
    let all_new_chat_scope = draft_key_for(DEFAULT_SERVER_URL, None, None);
    state.scoped_drafts.insert(
        deleted_new_chat_scope.clone(),
        "Abandoned new chat draft in deleted project.".to_owned(),
    );
    state
        .session_draft_scopes
        .insert(deleted_new_chat_scope.clone());
    state.scoped_drafts.insert(
        all_new_chat_scope.clone(),
        "Global new chat draft.".to_owned(),
    );
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&project_edit_open_key("project-1"));
    rt.click_key(&project_delete_open_key("project-1"));
    rt.click_key(&project_delete_confirm_key("project-1"));
    rt.wait_until("deleted project reconciled from server", |state| {
        state.pending_project_deletes.is_empty()
            && state.pending_requests.is_empty()
            && state.selected_project_id.is_none()
            && state.project_editor.is_none()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects == &vec![beta.clone()])
            && state.selected_thread_id.as_deref() == Some(THREAD_A)
            && state.threads.as_ref().is_some_and(|threads| {
                threads
                    .iter()
                    .any(|thread| thread.id == THREAD_A && thread.project_id.is_none())
            })
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD_A && snapshot.thread.project_id.is_none()
            })
            && state.snapshot_status == LoadState::Ready
    });

    assert_eq!(
        transport.delete_project_calls(),
        vec!["project-1".to_owned()]
    );
    assert!(
        transport.list_threads_calls() >= 1,
        "deleting a project must refresh threads from server state"
    );
    assert!(
        transport.snapshot_calls().iter().any(|id| id == THREAD_A),
        "selected thread must be refreshed from server state"
    );
    assert_eq!(
        rt.rt.state.draft.text,
        "Alpha thread draft survives project deletion."
    );
    assert!(
        !rt.rt
            .state
            .scoped_drafts
            .contains_key(&deleted_new_chat_scope)
    );
    assert!(
        !rt.rt
            .state
            .session_draft_scopes
            .contains(&deleted_new_chat_scope)
    );
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&all_new_chat_scope)
            .map(String::as_str),
        Some("Global new chat draft.")
    );
    assert!(!has_key(&rt.rt, "project-filter-project-1"));
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_B)));
    let row_a = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    let label = row_a.label.unwrap_or_default();
    assert!(label.contains("Alpha conversation"), "{label}");
    assert!(!label.contains("Project"), "{label}");
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Surviving alpha answer stays visible after project deletion."),
        "{text}"
    );
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-all")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(rt.rt.state.project_action_error.is_none());
    assert!(!has_key(&rt.rt, &project_edit_panel_key("project-1")));
    viewport_has_no_overflow(&rt.rt, "project delete scene");
}

#[test]
fn deleting_selected_project_clears_new_chat_scope_and_keeps_other_project_drafts() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let transport = Arc::new(ProjectTransport::new(vec![alpha, beta], Vec::new()));
    transport.push_delete_ok();
    let (mut state, clock) = base_state(
        transport.clone(),
        state_projects(&transport),
        Vec::new(),
        Some("project-1"),
        None,
        None,
    );
    let deleted_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"));
    let all_scope = draft_key_for(DEFAULT_SERVER_URL, None, None);
    let other_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-2"));
    state.scoped_drafts.insert(
        deleted_scope.clone(),
        "Deleted project new chat draft.".to_owned(),
    );
    state.session_draft_scopes.insert(deleted_scope.clone());
    state
        .scoped_drafts
        .insert(all_scope.clone(), "Global draft.".to_owned());
    state
        .scoped_drafts
        .insert(other_scope.clone(), "Beta project draft.".to_owned());
    state.set_draft_text("Deleted project new chat draft.");
    let mut rt = TestRuntime::new(state, clock, false);

    rt.rt.update(|state, _tx| {
        assert!(state.begin_delete_project("project-1"));
        assert!(state.confirm_delete_project("project-1"));
    });
    rt.wait_until("selected project deleted from new chat scope", |state| {
        state.pending_project_deletes.is_empty()
            && state.pending_requests.is_empty()
            && state.selected_project_id.is_none()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects.len() == 1)
    });

    assert_eq!(rt.rt.state.draft_key(), all_scope);
    assert_eq!(rt.rt.state.draft.text, "Global draft.");
    assert!(!rt.rt.state.scoped_drafts.contains_key(&deleted_scope));
    assert!(!rt.rt.state.session_draft_scopes.contains(&deleted_scope));
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&other_scope)
            .map(String::as_str),
        Some("Beta project draft.")
    );
    assert!(transport.list_threads_calls() >= 1);
    assert!(has_key(&rt.rt, "project-filter-all"));
}

// Snapshot the projects back from the transport so the test setup cannot drift.
fn state_projects(transport: &ProjectTransport) -> Vec<Project> {
    transport
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .projects
        .clone()
}

#[test]
fn authoritative_projects_refresh_reconciles_deleted_selected_project_editor_and_thread() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let alpha_thread = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let beta_thread = thread_summary(
        THREAD_B,
        "Beta conversation",
        Some("project-2"),
        Some("turn-beta"),
        "2026-12-16T11:00:00.000Z",
    );
    let alpha_snapshot = snapshot_for(
        &alpha_thread,
        "Alpha prompt",
        "Surviving alpha answer stays visible after external project deletion.",
    );
    let beta_snapshot = snapshot_for(&beta_thread, "Beta prompt", "Beta answer remains.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
    ));
    transport.seed_snapshot(alpha_snapshot.clone());
    transport.seed_snapshot(beta_snapshot);
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
        Some("project-1"),
        Some(THREAD_A),
        Some(alpha_snapshot.clone()),
    );
    state.set_draft_text("Alpha thread draft survives external project deletion.");
    let deleted_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"));
    let all_scope = draft_key_for(DEFAULT_SERVER_URL, None, None);
    let other_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-2"));
    state.scoped_drafts.insert(
        deleted_scope.clone(),
        "Deleted project new chat draft.".to_owned(),
    );
    state.session_draft_scopes.insert(deleted_scope.clone());
    state
        .scoped_drafts
        .insert(all_scope.clone(), "Global draft.".to_owned());
    state
        .scoped_drafts
        .insert(other_scope.clone(), "Beta project draft.".to_owned());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&project_edit_open_key("project-1"));
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-1")));
    // Simulate an authoritative GET /api/projects reply omitting the project.
    transport.remove_project_externally("project-1");
    rt.rt.update(|state, _tx| {
        assert!(state.runtime.request_projects().is_ok());
    });
    rt.wait_until("fresh projects list reconciles deleted scope", |state| {
        state.pending_requests.is_empty()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects == &vec![beta.clone()])
            && state.selected_project_id.is_none()
            && state.project_editor.is_none()
            && state.selected_thread_id.as_deref() == Some(THREAD_A)
            && state.threads.as_ref().is_some_and(|threads| {
                threads
                    .iter()
                    .any(|thread| thread.id == THREAD_A && thread.project_id.is_none())
            })
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD_A && snapshot.thread.project_id.is_none()
            })
            && state.snapshot_status == LoadState::Ready
    });

    assert!(
        transport.list_threads_calls() >= 1,
        "fresh projects list must refresh threads from server state"
    );
    assert!(
        transport.snapshot_calls().iter().any(|id| id == THREAD_A),
        "selected thread belonging to the missing project must refresh its snapshot"
    );
    assert_eq!(
        rt.rt.state.draft.text,
        "Alpha thread draft survives external project deletion."
    );
    assert!(!rt.rt.state.scoped_drafts.contains_key(&deleted_scope));
    assert!(!rt.rt.state.session_draft_scopes.contains(&deleted_scope));
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&all_scope)
            .map(String::as_str),
        Some("Global draft.")
    );
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&other_scope)
            .map(String::as_str),
        Some("Beta project draft.")
    );
    assert!(rt.rt.state.project_action_error.is_none());
    assert!(!has_key(&rt.rt, PROJECT_ERROR_KEY));
    assert!(!has_key(&rt.rt, &project_edit_panel_key("project-1")));
    assert!(!has_key(&rt.rt, "project-filter-project-1"));
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-all")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let row_a = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    let label = row_a.label.unwrap_or_default();
    assert!(label.contains("Alpha conversation"), "{label}");
    assert!(!label.contains("Project"), "{label}");
    let text = all_text(&rt.rt);
    assert!(
        text.contains("Surviving alpha answer stays visible after external project deletion."),
        "{text}"
    );
    viewport_has_no_overflow(&rt.rt, "external delete reconciliation scene");
}

#[test]
fn authoritative_projects_refresh_closes_missing_editor_project_when_another_project_selected() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let alpha_thread = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let beta_thread = thread_summary(
        THREAD_B,
        "Beta conversation",
        Some("project-2"),
        Some("turn-beta"),
        "2026-12-16T11:00:00.000Z",
    );
    let beta_snapshot = snapshot_for(&beta_thread, "Beta prompt", "Beta answer remains.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
    ));
    transport.seed_snapshot(beta_snapshot.clone());
    transport.seed_snapshot(snapshot_for(&alpha_thread, "Alpha prompt", "Alpha answer."));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread, beta_thread.clone()],
        Some("project-2"),
        Some(THREAD_B),
        Some(beta_snapshot.clone()),
    );
    state.set_draft_text("Beta thread draft stays active.");
    let deleted_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"));
    let kept_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-2"));
    state.scoped_drafts.insert(
        deleted_scope.clone(),
        "Edited project new chat draft.".to_owned(),
    );
    state.session_draft_scopes.insert(deleted_scope.clone());
    state
        .scoped_drafts
        .insert(kept_scope.clone(), "Selected project draft.".to_owned());
    let mut rt = TestRuntime::new(state, clock, false);

    rt.click_key(&project_edit_open_key("project-1"));
    assert!(has_key(&rt.rt, &project_edit_panel_key("project-1")));
    rt.set_editor_field(EditorField::Name, "   ");
    rt.click_key(&project_edit_save_key("project-1"));
    assert_eq!(
        find_by_key(&rt.rt, PROJECT_ERROR_KEY).text.as_deref(),
        Some("Project name must not be empty.")
    );

    transport.remove_project_externally("project-1");
    rt.rt.update(|state, _tx| {
        assert!(state.runtime.request_projects().is_ok());
    });
    rt.wait_until("fresh list closes missing editor project", |state| {
        state.pending_requests.is_empty()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects == &vec![beta.clone()])
            && state.selected_project_id.as_deref() == Some("project-2")
            && state.selected_thread_id.as_deref() == Some(THREAD_B)
            && state.project_editor.is_none()
            && state.project_action_error.is_none()
    });

    assert!(transport.list_threads_calls() >= 1);
    assert!(
        transport.snapshot_calls().is_empty(),
        "unrelated selected thread should not refresh its snapshot"
    );
    assert!(!rt.rt.state.scoped_drafts.contains_key(&deleted_scope));
    assert!(!rt.rt.state.session_draft_scopes.contains(&deleted_scope));
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&kept_scope)
            .map(String::as_str),
        Some("Selected project draft.")
    );
    assert_eq!(rt.rt.state.draft.text, "Beta thread draft stays active.");
    assert_eq!(rt.rt.state.selected_snapshot.as_ref(), Some(&beta_snapshot));
    assert!(!has_key(&rt.rt, PROJECT_ERROR_KEY));
    assert!(!has_key(&rt.rt, &project_edit_panel_key("project-1")));
    assert!(!has_key(&rt.rt, "project-filter-project-1"));
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-project-2")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_B)));
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let text = all_text(&rt.rt);
    assert!(text.contains("Beta answer remains."), "{text}");
    viewport_has_no_overflow(&rt.rt, "editor project external delete scene");
}

#[test]
fn same_origin_reconnect_reconciles_selected_project_missing_from_fresh_projects_list() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let alpha_thread = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let beta_thread = thread_summary(
        THREAD_B,
        "Beta conversation",
        Some("project-2"),
        Some("turn-beta"),
        "2026-12-16T11:00:00.000Z",
    );
    let alpha_snapshot = snapshot_for(
        &alpha_thread,
        "Alpha prompt",
        "Alpha answer survives reconnect.",
    );
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
    ));
    transport.seed_snapshot(alpha_snapshot.clone());
    transport.seed_snapshot(snapshot_for(
        &beta_thread,
        "Beta prompt",
        "Beta answer remains.",
    ));
    let (mut state, clock) = base_state(
        transport.clone(),
        vec![alpha, beta.clone()],
        vec![alpha_thread.clone(), beta_thread.clone()],
        Some("project-1"),
        Some(THREAD_A),
        Some(alpha_snapshot),
    );
    state.set_draft_text("Alpha thread draft survives reconnect.");
    let deleted_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"));
    state.scoped_drafts.insert(
        deleted_scope.clone(),
        "Deleted project new chat draft.".to_owned(),
    );
    state.session_draft_scopes.insert(deleted_scope.clone());
    let mut rt = TestRuntime::new(state, clock, false);

    transport.remove_project_externally("project-1");
    rt.rt.update(|state, _tx| {
        assert!(state.reconnect(DEFAULT_SERVER_URL).is_ok());
    });
    rt.wait_until("reconnect reconciles missing selected project", |state| {
        state.pending_requests.is_empty()
            && state
                .projects
                .as_ref()
                .is_some_and(|projects| projects == &vec![beta.clone()])
            && state.selected_project_id.is_none()
            && state.selected_thread_id.as_deref() == Some(THREAD_A)
            && state.threads.as_ref().is_some_and(|threads| {
                threads
                    .iter()
                    .any(|thread| thread.id == THREAD_A && thread.project_id.is_none())
            })
            && state.selected_snapshot.as_ref().is_some_and(|snapshot| {
                snapshot.thread.id == THREAD_A && snapshot.thread.project_id.is_none()
            })
            && state.snapshot_status == LoadState::Ready
    });

    assert!(transport.list_projects_calls() >= 1);
    assert!(transport.list_threads_calls() >= 1);
    assert!(transport.snapshot_calls().iter().any(|id| id == THREAD_A));
    assert!(!rt.rt.state.scoped_drafts.contains_key(&deleted_scope));
    assert!(!rt.rt.state.session_draft_scopes.contains(&deleted_scope));
    assert_eq!(
        rt.rt.state.draft.text,
        "Alpha thread draft survives reconnect."
    );
    assert!(!has_key(&rt.rt, "project-filter-project-1"));
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-all")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let text = all_text(&rt.rt);
    assert!(text.contains("Alpha answer survives reconnect."), "{text}");
    viewport_has_no_overflow(&rt.rt, "reconnect missing project scene");
}

#[test]
fn thread_reassignment_and_clear_membership_use_update_route_and_filters_update() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let thread_a = thread_summary(
        THREAD_A,
        "Alpha conversation",
        Some("project-1"),
        Some("turn-alpha"),
        "2026-12-16T10:00:00.000Z",
    );
    let thread_b = thread_summary(
        THREAD_B,
        "Beta conversation",
        Some("project-2"),
        Some("turn-beta"),
        "2026-12-16T11:00:00.000Z",
    );
    let snapshot_a = snapshot_for(&thread_a, "Alpha prompt", "Alpha selected answer.");
    let transport = Arc::new(ProjectTransport::new(
        vec![alpha.clone(), beta.clone()],
        vec![thread_a.clone(), thread_b.clone()],
    ));
    transport.seed_snapshot(snapshot_a.clone());
    let (state, clock) = base_state(
        transport.clone(),
        vec![alpha, beta],
        vec![thread_a.clone(), thread_b],
        Some("project-1"),
        Some(THREAD_A),
        Some(snapshot_a),
    );
    let mut rt = TestRuntime::new(state, clock, false);
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    assert!(!has_key(&rt.rt, &thread_row_key(THREAD_B)));

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_project_open_key(THREAD_A));
    assert!(has_key(&rt.rt, &thread_project_panel_key(THREAD_A)));
    assert!(has_key(&rt.rt, &thread_project_cancel_key(THREAD_A)));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &thread_project_option_key(THREAD_A, Some("project-1"))
        )
        .description
        .as_deref(),
        Some("Selected project")
    );
    assert_eq!(
        find_by_key(&rt.rt, &thread_project_option_key(THREAD_A, None))
            .description
            .as_deref(),
        Some("Move Alpha conversation to no project")
    );

    let mut moved = thread_a.clone();
    moved.project_id = Some("project-2".to_owned());
    transport.push_thread_update_ok(moved.clone());
    rt.click_key(&thread_project_option_key(THREAD_A, Some("project-2")));
    rt.wait_until("thread reassigned to project 2", |state| {
        state.pending_thread_projects.is_empty()
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread == &moved))
            && state
                .selected_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.thread == moved)
    });
    assert_eq!(
        transport.update_thread_calls(),
        vec![(
            THREAD_A.to_owned(),
            UpdateThreadRequest {
                project_id: NullableField::Value("project-2".to_owned()),
                ..UpdateThreadRequest::default()
            },
        )]
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert_eq!(
        rt.rt.state.selected_project_id.as_deref(),
        Some("project-1")
    );
    assert!(
        !has_key(&rt.rt, &thread_row_key(THREAD_A)),
        "moved thread must leave the project-1 filter"
    );
    assert!(
        all_text(&rt.rt).contains("Alpha selected answer."),
        "selected conversation stays visible after reassignment"
    );
    let text = all_text(&rt.rt);
    assert!(text.contains("Anvil (0)"), "{text}");
    assert!(text.contains("Beta (2)"), "{text}");
    assert!(!has_key(&rt.rt, &thread_project_panel_key(THREAD_A)));

    rt.click_key("project-filter-project-2");
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let row_a = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    assert!(
        row_a
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Alpha conversation")),
        "{:?}",
        row_a.label
    );

    rt.click_key(&thread_actions_key(THREAD_A));
    rt.click_key(&thread_project_open_key(THREAD_A));
    assert_eq!(
        find_by_key(
            &rt.rt,
            &thread_project_option_key(THREAD_A, Some("project-2"))
        )
        .description
        .as_deref(),
        Some("Selected project")
    );
    let mut cleared = moved.clone();
    cleared.project_id = None;
    transport.push_thread_update_ok(cleared.clone());
    rt.click_key(&thread_project_option_key(THREAD_A, None));
    rt.wait_until("thread membership cleared", |state| {
        state.pending_thread_projects.is_empty()
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread == &cleared))
    });
    assert_eq!(
        transport.update_thread_calls(),
        vec![
            (
                THREAD_A.to_owned(),
                UpdateThreadRequest {
                    project_id: NullableField::Value("project-2".to_owned()),
                    ..UpdateThreadRequest::default()
                },
            ),
            (
                THREAD_A.to_owned(),
                UpdateThreadRequest {
                    project_id: NullableField::Null,
                    ..UpdateThreadRequest::default()
                },
            ),
        ]
    );
    assert_eq!(rt.rt.state.selected_thread_id.as_deref(), Some(THREAD_A));
    assert!(
        !has_key(&rt.rt, &thread_row_key(THREAD_A)),
        "cleared thread must leave the project-2 filter"
    );
    rt.click_key("project-filter-all");
    assert!(has_key(&rt.rt, &thread_row_key(THREAD_A)));
    let row_a = find_by_key(&rt.rt, &thread_row_key(THREAD_A));
    let label = row_a.label.unwrap_or_default();
    assert!(label.contains("Alpha conversation"), "{label}");
    assert!(
        !label.contains("Project"),
        "unassigned row has no project marker: {label}"
    );
    let row_b = find_by_key(&rt.rt, &thread_row_key(THREAD_B));
    assert!(
        row_b
            .label
            .as_deref()
            .is_some_and(|label| label.contains("Project")),
        "assigned row retains project marker: {:?}",
        row_b.label
    );
    assert!(rt.rt.state.thread_action_error(THREAD_A).is_none());
    assert!(!has_key(&rt.rt, &thread_action_error_key(THREAD_A)));
}

#[test]
fn first_send_uses_selected_project_and_project_drafts_stay_apart() {
    let _guard = lock_project_test();
    let alpha = project(
        "project-1",
        "Anvil",
        "Alpha description",
        "Alpha instructions",
    );
    let beta = project("project-2", "Beta", "Beta description", "Beta instructions");
    let transport = Arc::new(ProjectTransport::new(vec![alpha, beta], Vec::new()));
    let created = thread_summary(
        "thread-from-send",
        "New thread",
        Some("project-1"),
        None,
        "2026-12-16T12:00:00.000Z",
    );
    transport.push_create_thread_ok(created.clone());
    let (mut state, clock) = base_state(
        transport.clone(),
        state_projects(&transport),
        Vec::new(),
        None,
        None,
        None,
    );
    state.startup_suppressed = false;
    state.select_project(Some("project-1".to_owned()));
    assert_eq!(
        state.draft_key(),
        draft_key_for(DEFAULT_SERVER_URL, None, Some("project-1"))
    );
    state.set_draft_text("Draft for Anvil new chat.");
    state.select_project(Some("project-2".to_owned()));
    assert_eq!(state.draft.text, "");
    state.set_draft_text("Draft for Beta new chat.");
    state.select_project(Some("project-1".to_owned()));
    assert_eq!(state.draft.text, "Draft for Anvil new chat.");
    let beta_scope = draft_key_for(DEFAULT_SERVER_URL, None, Some("project-2"));
    assert_eq!(
        state.scoped_drafts.get(&beta_scope).map(String::as_str),
        Some("Draft for Beta new chat.")
    );

    let mut rt = TestRuntime::new(state, clock, false);
    rt.rt.update(|state, _tx| {
        assert!(state.submit_composer());
    });
    rt.wait_until("first send creates thread in selected project", |state| {
        transport.create_thread_calls().len() == 1
            && state.selected_thread_id.as_deref() == Some("thread-from-send")
            && state
                .threads
                .as_ref()
                .is_some_and(|threads| threads.iter().any(|thread| thread == &created))
    });
    assert_eq!(
        transport.create_thread_calls(),
        vec![CreateThreadRequest {
            title: None,
            memory_mode: Some(ThreadMemoryMode::Full),
            project_id: NullableField::Value("project-1".to_owned()),
        }]
    );
    assert_eq!(
        rt.rt
            .state
            .last_submit_intent
            .as_ref()
            .and_then(|intent| intent.project_id.as_deref()),
        Some("project-1")
    );
    assert_eq!(
        rt.rt
            .state
            .scoped_drafts
            .get(&beta_scope)
            .map(String::as_str),
        Some("Draft for Beta new chat."),
        "other project draft must stay separate after the first send"
    );
}

#[test]
fn projects_scene_is_registered_deterministic_isolated_and_renders_project_controls() {
    let _guard = lock_project_test();
    let spec = app_spec();
    assert!(
        spec.scenes.iter().any(|(name, _)| *name == "projects"),
        "projects scene must be registered in AppSpec"
    );
    assert!(
        scenes::SCENES.iter().any(|(name, _)| *name == "projects"),
        "projects scene must be registered in scenes::SCENES"
    );

    let render_scene = |dark: bool| {
        let transport = Arc::new(ProjectTransport::new(Vec::new(), Vec::new()));
        let clock = Arc::new(FakeClock::new(0.0));
        let mut runtime = RuntimeState::with_transport_and_clock(transport.clone(), clock.clone());
        runtime
            .connect(DEFAULT_SERVER_URL)
            .expect("connect scene runtime");
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        scenes::projects(&mut state);
        assert_eq!(state.scene, SceneMode::Workspace);
        assert!(state.startup_suppressed);
        assert!(Arc::ptr_eq(&math.0, &state.math.0));
        assert_eq!(state.selected_project_id.as_deref(), Some("project-1"));
        assert_eq!(
            state.selected_thread_id.as_deref(),
            Some("thread-project-selected")
        );
        assert_eq!(state.projects.as_ref().map(Vec::len), Some(2));
        assert_eq!(
            state.thread_project_menu_open.as_deref(),
            Some("thread-project-selected")
        );
        assert_eq!(
            state
                .project_editor
                .as_ref()
                .and_then(|editor| editor.project_id()),
            Some("project-1")
        );
        let mut rt = TestRuntime::new(state, clock, dark);
        for _ in 0..6 {
            rt.pump();
        }
        rt.settle();
        assert_eq!(
            transport.total_calls(),
            0,
            "projects scene must make zero network requests"
        );
        let keys = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.key)
            .collect::<Vec<_>>();
        let texts = rt
            .rt
            .elements()
            .into_iter()
            .filter_map(|element| element.text)
            .collect::<Vec<_>>();
        (rt, keys, texts)
    };

    let (rt, keys, texts) = render_scene(false);
    viewport_has_no_overflow(&rt.rt, "projects scene");
    assert!(
        rt.rt.duplicate_keys().is_empty(),
        "{:?}",
        rt.rt.duplicate_keys()
    );
    for key in [
        PROJECT_NEW_OPEN_KEY.to_owned(),
        project_edit_panel_key("project-1"),
        project_edit_name_key("project-1"),
        project_edit_description_key("project-1"),
        project_edit_instructions_key("project-1"),
        project_edit_save_key("project-1"),
        project_edit_cancel_key("project-1"),
        project_delete_open_key("project-1"),
        project_delete_panel_key("project-1"),
        project_delete_prompt_key("project-1"),
        project_delete_confirm_key("project-1"),
        project_delete_cancel_key("project-1"),
        project_edit_open_key("project-2"),
        "project-filter-all".to_owned(),
        "project-filter-project-1".to_owned(),
        "project-filter-project-2".to_owned(),
        thread_project_panel_key("thread-project-selected"),
        thread_project_option_key("thread-project-selected", None),
        thread_project_option_key("thread-project-selected", Some("project-1")),
        thread_project_option_key("thread-project-selected", Some("project-2")),
        thread_project_cancel_key("thread-project-selected"),
    ] {
        assert!(has_key(&rt.rt, &key), "projects scene missing key {key}");
        assert!(keys.contains(&key), "key list missing {key}");
    }
    assert!(!has_key(&rt.rt, PROJECT_CREATE_PANEL_KEY));
    assert_eq!(
        find_by_key(&rt.rt, "project-filter-project-1")
            .description
            .as_deref(),
        Some("Selected filter")
    );
    assert!(
        !find_by_key(&rt.rt, &project_delete_confirm_key("project-1")).disabled,
        "delete confirmation starts enabled"
    );
    assert_eq!(
        find_by_key(
            &rt.rt,
            &thread_project_option_key("thread-project-selected", Some("project-1"))
        )
        .description
        .as_deref(),
        Some("Selected project")
    );
    let joined = texts.join("\n");
    for expected in [
        "Anvil",
        "Recall",
        "Desktop client workspace",
        "Keep changes inside the documented task boundaries.",
        "Edit project",
        "Delete \"Anvil\"?",
        "Conversations in this project are kept and become unassigned.",
        "Move to project",
        "No project",
        "Project workspace review",
        "How are project scopes kept separate?",
        "Each project has its own filter, draft scope and management controls",
    ] {
        assert!(
            joined.contains(expected),
            "projects scene missing {expected:?}:\n{joined}"
        );
    }
    let (_, keys_again, texts_again) = render_scene(false);
    assert_eq!(keys, keys_again);
    assert_eq!(texts, texts_again);
    let (dark_rt, _, _) = render_scene(true);
    viewport_has_no_overflow(&dark_rt.rt, "projects scene dark");
}
