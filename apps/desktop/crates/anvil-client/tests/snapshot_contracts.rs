use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::fs;
use std::path::PathBuf;

use anvil_client::protocol::api::{
    AttachmentKind, AttachmentRecord, CopilotDeviceFlowPoll, CopilotDeviceFlowPollRequest,
    CopilotDeviceFlowStart, CopilotDeviceFlowStatus, CreateMemoryFeedbackRequest,
    CreateProjectRequest, CreateTemporalFactRequest, CreateThreadRequest, ForkThreadRequest,
    InterruptTurnRequest, McpServerStatus, McpTransport, McpTrust, MemoryInspectorSnapshot,
    NullableField, ParentTurnId, ProviderAuthStatus, ResolveToolApprovalRequest,
    RevertThreadRequest, StartTurnRequest, SteerTurnRequest, ThreadSnapshot, ThreadSummary,
    TurnItemContent, TurnStatus, UpdateMcpServerRequest, UpdateProjectRequest,
    UpdateTemporalFactRequest, UpdateThreadMemoryModeRequest, UpdateThreadRequest,
    UpdateUserProfileRequest,
};
use anvil_client::protocol::artifacts::{
    ChartArtifactSpec, ChartColumnSpec, ChartRowValue, ChartSeriesSpec, ChartType,
};
use anvil_client::protocol::events::{
    ItemDisplayRole, ToolApprovalDecision, TurnEvent, TurnItemKind,
};
use anvil_client::protocol::flags::PartialExperimentFlags;
use anvil_client::protocol::memory::{
    Conciseness, ExpertiseLevel, FactBucket, MemoryFeedbackVerdict, MemoryProposal, Project,
    ThreadMemoryMode, UnitSystem,
};
use anvil_client::protocol::models::ModelSelection;
use anvil_client::protocol::route::EffortTier;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn fixture_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(relative)
}

fn fixture_json(relative: &str) -> Value {
    let path = fixture_path(relative);
    let text = fs::read_to_string(&path).unwrap_or_else(|error| panic!("{relative}: {error}"));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn fixture_files(directory: &str) -> Vec<(String, Value)> {
    let path = fixture_path(directory);
    let mut paths: Vec<PathBuf> = fs::read_dir(&path)
        .unwrap_or_else(|error| panic!("{directory}: {error}"))
        .map(|entry| entry.expect("fixture entry").path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .expect("fixture file name")
                .to_owned();
            let relative = format!("{directory}/{name}");
            let value = fixture_json(&relative);
            (relative, value)
        })
        .collect()
}

fn assert_fixture_round_trip<T>(directory: &str)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let files = fixture_files(directory);
    assert!(
        !files.is_empty(),
        "{directory} must contain shared fixtures"
    );
    for (relative, value) in files {
        let decoded: T = serde_json::from_value(value.clone())
            .unwrap_or_else(|error| panic!("{relative}: {error}"));
        let encoded = serde_json::to_value(&decoded).expect("serialize fixture DTO");
        assert_eq!(encoded, value, "{relative} must round-trip exactly");
    }
}

fn assert_fixture_request<T>(name: &str, request: &T)
where
    T: Serialize + DeserializeOwned + PartialEq + Debug,
{
    let relative = format!("requests/{name}");
    let value = fixture_json(&relative);
    assert_eq!(
        serde_json::to_value(request).expect("serialize request"),
        value,
        "{relative} rust serialization"
    );
    let decoded: T =
        serde_json::from_value(value).unwrap_or_else(|error| panic!("{relative}: {error}"));
    assert_eq!(&decoded, request, "{relative} rust deserialization");
}

fn request_object<T: Serialize>(request: &T) -> serde_json::Map<String, Value> {
    serde_json::to_value(request)
        .expect("serialize request")
        .as_object()
        .expect("request object")
        .clone()
}

#[test]
fn event_fixtures_cover_every_known_tag_and_keep_unknown_and_invalid_separate() {
    let expected_tags: BTreeSet<String> = [
        "attempt/recorded",
        "memory/applied",
        "item/agentMessage/delta",
        "item/agentMessage/replace",
        "item/artifact/delta",
        "item/completed",
        "item/reasoningSummary/delta",
        "item/started",
        "item/toolOutput/delta",
        "source/registered",
        "tool/approvalRequired",
        "tool/approvalResolved",
        "turn/completed",
        "turn/followups",
        "turn/stage",
        "turn/started",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();

    let files = fixture_files("events/success");
    assert_eq!(
        files.len(),
        expected_tags.len(),
        "one success fixture is required per known tag"
    );
    let mut decoded_tags = BTreeSet::new();
    for (relative, value) in files {
        let name = relative.rsplit('/').next().expect("fixture file name");
        let tag = value["type"].as_str().expect("fixture type");
        assert_eq!(
            name,
            format!("{}.json", tag.replace('/', "-")),
            "{relative} must be named after its tag"
        );
        let event: TurnEvent = serde_json::from_value(value.clone())
            .unwrap_or_else(|error| panic!("{relative}: {error}"));
        assert!(!matches!(event, TurnEvent::Unknown(_)), "{relative}");
        assert_eq!(event.event_type(), tag, "{relative}");
        assert_eq!(
            serde_json::to_value(&event).expect("serialize event"),
            value,
            "{relative} must round-trip"
        );
        decoded_tags.insert(tag.to_owned());
    }
    assert_eq!(decoded_tags, expected_tags);

    let unknown_files = fixture_files("events/unknown");
    assert!(!unknown_files.is_empty());
    for (relative, value) in unknown_files {
        let event: TurnEvent = serde_json::from_value(value.clone())
            .unwrap_or_else(|error| panic!("{relative}: {error}"));
        match &event {
            TurnEvent::Unknown(unknown) => {
                assert_eq!(unknown.raw, value, "{relative}");
                assert_eq!(unknown.event_type, value["type"].as_str().unwrap());
            }
            other => panic!("{relative}: expected unknown fallback, got {other:?}"),
        }
        assert_eq!(
            serde_json::to_value(&event).expect("serialize unknown"),
            value,
            "{relative}"
        );
    }

    let invalid_files = fixture_files("events/invalid");
    assert!(!invalid_files.is_empty());
    for (relative, value) in invalid_files {
        let tag = value["type"].as_str();
        assert!(
            tag.is_some_and(|tag| expected_tags.contains(tag)),
            "{relative} must target a known tag"
        );
        assert!(
            serde_json::from_value::<TurnEvent>(value).is_err(),
            "{relative} must fail as an invalid known event"
        );
    }
}

#[test]
fn multi_branch_snapshot_round_trips_and_preserves_item_sequence() {
    let value = fixture_json("snapshots/success/multi-branch-thread.json");
    let snapshot: ThreadSnapshot =
        serde_json::from_value(value.clone()).expect("decode multi-branch snapshot");
    assert_eq!(snapshot.thread.id, "thr_branch");
    assert_eq!(snapshot.thread.project_id.as_deref(), Some("proj_anvil"));
    assert_eq!(snapshot.thread.memory_mode, ThreadMemoryMode::Full);
    assert_eq!(
        snapshot.thread.active_leaf_turn_id.as_deref(),
        Some("trn_leaf_b")
    );
    assert_eq!(
        snapshot.active_path_turn_ids,
        vec!["trn_root", "trn_branch_b", "trn_leaf_b"]
    );
    assert_eq!(snapshot.turns.len(), 4);

    let root = snapshot
        .turns
        .iter()
        .find(|turn| turn.id == "trn_root")
        .expect("root turn");
    assert_eq!(root.parent_turn_id, None);
    assert!(root.route.is_some());
    assert_eq!(root.route.as_ref().unwrap().effort, EffortTier::Deep);
    assert_eq!(root.status, TurnStatus::Completed);
    assert!(root.usage.is_some());
    assert!(root.error.is_none());
    assert!(root.completed_at.is_some());
    assert_eq!(
        root.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert_eq!(
        root.items
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["itm_root_user", "itm_root_agent", "itm_root_artifact"]
    );
    assert_eq!(root.items[1].kind, TurnItemKind::AgentMessage);
    assert_eq!(root.items[0].role, ItemDisplayRole::Bubble);
    assert_eq!(
        root.items[2].content,
        TurnItemContent {
            text: String::new(),
            summary_index: None,
            artifact_id: Some("art_01".to_owned()),
            mime_type: Some("application/vnd.anvil.chart+json".to_owned()),
            title: Some("Quarterly Spend".to_owned()),
        }
    );
    assert_eq!(root.memory_citations.len(), 1);
    assert_eq!(root.attachments.len(), 1);
    assert_eq!(root.attachments[0].kind, AttachmentKind::Csv);

    let branch_a = snapshot
        .turns
        .iter()
        .find(|turn| turn.id == "trn_branch_a")
        .expect("branch a");
    assert_eq!(branch_a.parent_turn_id.as_deref(), Some("trn_root"));
    assert_eq!(branch_a.route, None);
    assert_eq!(branch_a.status, TurnStatus::Interrupted);
    assert!(
        !snapshot.active_path_turn_ids.contains(&branch_a.id),
        "inactive sibling stays in turns but not active path"
    );

    let leaf = snapshot
        .turns
        .iter()
        .find(|turn| turn.id == "trn_leaf_b")
        .expect("leaf b");
    assert_eq!(leaf.parent_turn_id.as_deref(), Some("trn_branch_b"));
    assert_eq!(leaf.route, None);
    assert_eq!(leaf.usage, None);
    assert_eq!(leaf.error, None);
    assert_eq!(leaf.completed_at, None);
    assert_eq!(leaf.status, TurnStatus::Running);
    assert_eq!(
        leaf.items.iter().map(|item| item.seq).collect::<Vec<_>>(),
        vec![0, 1]
    );
    assert_eq!(leaf.items[0].content.summary_index, Some(0));

    let branch_b = snapshot
        .turns
        .iter()
        .find(|turn| turn.id == "trn_branch_b")
        .expect("branch b");
    assert!(branch_b.error.is_some());

    let encoded = serde_json::to_value(&snapshot).expect("serialize snapshot");
    assert_eq!(encoded, value, "multi-branch snapshot round-trips exactly");
    for turn_index in 0..snapshot.turns.len() {
        let original_items = value["turns"][turn_index]["items"]
            .as_array()
            .expect("items array");
        let encoded_items = encoded["turns"][turn_index]["items"]
            .as_array()
            .expect("encoded items array");
        let original_seq: Vec<_> = original_items
            .iter()
            .map(|item| item["seq"].as_u64().expect("seq"))
            .collect();
        let encoded_seq: Vec<_> = encoded_items
            .iter()
            .map(|item| item["seq"].as_u64().expect("seq"))
            .collect();
        assert_eq!(encoded_seq, original_seq);
    }
}

#[test]
fn snapshot_accepts_null_route_and_missing_default_arrays_and_rejects_missing_required_nullables() {
    let value = fixture_json("snapshots/success/null-route-default-arrays.json");
    let snapshot: ThreadSnapshot =
        serde_json::from_value(value.clone()).expect("decode snapshot with defaults");
    assert_eq!(snapshot.thread.project_id, None);
    assert_eq!(snapshot.thread.active_leaf_turn_id, None);
    assert_eq!(snapshot.thread.memory_mode, ThreadMemoryMode::ReadOnly);
    let turn = &snapshot.turns[0];
    assert_eq!(turn.parent_turn_id, None);
    assert_eq!(turn.route, None);
    assert_eq!(turn.usage, None);
    assert_eq!(turn.error, None);
    assert_eq!(turn.completed_at, None);
    assert!(turn.memory_citations.is_empty());
    assert!(turn.attachments.is_empty());
    assert!(turn.items.is_empty());
    assert!(turn.sources.is_empty());

    let mut missing_route = value.clone();
    missing_route["turns"][0]
        .as_object_mut()
        .unwrap()
        .remove("route");
    assert!(serde_json::from_value::<ThreadSnapshot>(missing_route).is_err());

    let mut missing_active_leaf = value.clone();
    missing_active_leaf["thread"]
        .as_object_mut()
        .unwrap()
        .remove("activeLeafTurnId");
    assert!(serde_json::from_value::<ThreadSnapshot>(missing_active_leaf).is_err());

    for field in ["parentTurnId", "usage", "error", "completedAt"] {
        let mut missing_nullable = value.clone();
        missing_nullable["turns"][0]
            .as_object_mut()
            .unwrap()
            .remove(field);
        assert!(
            serde_json::from_value::<ThreadSnapshot>(missing_nullable).is_err(),
            "turn record must require nullable field {field}"
        );
    }

    for field in ["memoryCitations", "attachments"] {
        let mut null_default = value.clone();
        null_default["turns"][0][field] = Value::Null;
        assert!(
            serde_json::from_value::<ThreadSnapshot>(null_default).is_err(),
            "{field} must reject null even though omission defaults to []"
        );
    }

    let summary_json = value["thread"].clone();
    assert!(serde_json::from_value::<ThreadSummary>(summary_json.clone()).is_ok());
    let mut summary_missing = summary_json;
    summary_missing
        .as_object_mut()
        .unwrap()
        .remove("activeLeafTurnId");
    assert!(serde_json::from_value::<ThreadSummary>(summary_missing).is_err());

    let mut null_route_with_value = value;
    null_route_with_value["turns"][0]["route"] = json!({
        "taskType": "general",
        "effort": "grounded",
        "answerShape": "prose",
        "needsWebSearch": false,
        "searchQueries": [],
        "needsCodeSandbox": false,
        "memoryDepth": "none",
        "candidateSkillNames": [],
        "shouldClarify": false
    });
    let decoded: ThreadSnapshot =
        serde_json::from_value(null_route_with_value).expect("route object is accepted");
    assert!(decoded.turns[0].route.is_some());
}

#[test]
fn all_snapshot_success_fixtures_decode_and_invalid_fixtures_fail() {
    let success_files = fixture_files("snapshots/success");
    assert!(success_files.len() >= 2);
    for (relative, value) in success_files {
        let decoded: ThreadSnapshot =
            serde_json::from_value(value).unwrap_or_else(|error| panic!("{relative}: {error}"));
        let encoded = serde_json::to_value(&decoded).expect("serialize snapshot");
        let decoded_again: ThreadSnapshot =
            serde_json::from_value(encoded).expect("re-decode serialized snapshot");
        assert_eq!(decoded_again, decoded, "{relative}");
    }

    let invalid_files = fixture_files("snapshots/invalid");
    assert!(invalid_files.len() >= 3);
    for (relative, value) in invalid_files {
        let error = serde_json::from_value::<ThreadSnapshot>(value)
            .expect_err("invalid snapshot must fail");
        assert!(!error.to_string().is_empty(), "{relative}");
    }
}

#[test]
fn chart_success_fixtures_round_trip_and_invalid_charts_fail() {
    let success_files = fixture_files("charts/success");
    assert!(success_files.len() >= 5);
    assert_fixture_round_trip::<ChartArtifactSpec>("charts/success");

    let bar: ChartArtifactSpec =
        serde_json::from_value(fixture_json("charts/success/bar-data.json"))
            .expect("decode bar chart");
    assert_eq!(bar.chart_type, ChartType::Bar);
    assert_eq!(bar.title.as_deref(), Some("Quarterly Spend"));
    let columns = bar.columns.as_ref().expect("columns");
    assert_eq!(columns.len(), 3);
    assert!(matches!(&columns[0], ChartColumnSpec::Name(name) if name == "quarter"));
    assert!(matches!(&columns[1], ChartColumnSpec::Column(column) if column.key == "compute"));
    let series = bar.series.as_ref().expect("series");
    assert_eq!(series.len(), 2);
    assert!(matches!(&series[0], ChartSeriesSpec::Name(name) if name == "compute"));
    let data = bar.data.as_ref().expect("data");
    assert_eq!(data.len(), 2);
    assert!(matches!(
        data[0].get("active"),
        Some(ChartRowValue::Bool(true))
    ));
    assert!(matches!(data[0].get("note"), Some(ChartRowValue::Null)));
    assert!(matches!(
        data[0].get("compute"),
        Some(ChartRowValue::Number(_))
    ));

    let invalid_files = fixture_files("charts/invalid");
    assert!(invalid_files.len() >= 7);
    for (relative, value) in invalid_files {
        let error = serde_json::from_value::<ChartArtifactSpec>(value)
            .expect_err("invalid chart fixture must fail");
        assert!(!error.to_string().is_empty(), "{relative}");
    }

    let defaulted: ChartArtifactSpec =
        serde_json::from_value(json!({ "data": [{ "label": "Only", "value": 1 }] }))
            .expect("type defaults to bar");
    assert_eq!(defaulted.chart_type, ChartType::Bar);
    let encoded = serde_json::to_value(&defaulted).expect("serialize chart");
    assert_eq!(encoded["type"], "bar");

    for invalid in [
        json!({ "type": "bar" }),
        json!({ "type": "bar", "data": null }),
        json!({ "type": "bar", "rows": null }),
        json!({ "type": "bar", "data": [] }),
        json!({ "type": "bar", "rows": [] }),
        json!({ "type": "radar", "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "title": "   ", "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "title": "x".repeat(161), "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "columns": [""], "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "series": [""], "data": [{ "x": 1 }] }),
        json!({ "type": "bar", "data": [{ "x": [1] }] }),
        json!({ "type": "bar", "sortable": null, "data": [{ "x": 1 }] }),
    ] {
        assert!(
            serde_json::from_value::<ChartArtifactSpec>(invalid.clone()).is_err(),
            "invalid chart must fail: {invalid}"
        );
    }
}

#[test]
fn project_attachment_memory_and_mcp_fixtures_round_trip() {
    assert_fixture_round_trip::<Project>("projects/success");
    assert_fixture_round_trip::<AttachmentRecord>("attachments/success");
    assert_fixture_round_trip::<MemoryInspectorSnapshot>("memory/inspector/success");
    assert_fixture_round_trip::<MemoryProposal>("memory/proposals/success");
    assert_fixture_round_trip::<McpServerStatus>("mcp/success");

    let snapshot: MemoryInspectorSnapshot = serde_json::from_value(fixture_json(
        "memory/inspector/success/memory-snapshot.json",
    ))
    .expect("decode inspector snapshot");
    assert_eq!(snapshot.project_id, None);
    assert_eq!(
        snapshot.profile.expertise_map.get("rust"),
        Some(&ExpertiseLevel::Expert)
    );
    assert_eq!(snapshot.facts.len(), 2);
    assert_eq!(snapshot.facts[0].valid_to, None);
    assert_eq!(
        snapshot.facts[1].superseded_by_id.as_deref(),
        Some("fact_03")
    );
    assert_eq!(snapshot.episodes.len(), 1);
    assert_eq!(snapshot.feedback.len(), 1);
    assert_eq!(snapshot.feedback[0].verdict, MemoryFeedbackVerdict::Helpful);
    assert_eq!(snapshot.feedback[0].note, None);

    let proposals: BTreeMap<String, MemoryProposal> = fixture_files("memory/proposals/success")
        .into_iter()
        .map(|(relative, value)| {
            let proposal =
                serde_json::from_value(value).unwrap_or_else(|error| panic!("{relative}: {error}"));
            (relative, proposal)
        })
        .collect();
    assert!(matches!(
        proposals.get("memory/proposals/success/upsert-fact.json"),
        Some(MemoryProposal::UpsertFact { entity, .. }) if entity == "editor"
    ));
    assert!(matches!(
        proposals.get("memory/proposals/success/update-profile.json"),
        Some(MemoryProposal::UpdateProfile { style_preferences: Some(pref), .. })
            if pref.conciseness == Some(Conciseness::Terse)
    ));
    assert!(matches!(
        proposals.get("memory/proposals/success/create-episode.json"),
        Some(MemoryProposal::CreateEpisode { topic_tags, .. }) if topic_tags.len() == 2
    ));

    let mcp: McpServerStatus = serde_json::from_value(fixture_json("mcp/success/mcp-server.json"))
        .expect("decode MCP server");
    assert_eq!(mcp.transport, McpTransport::Stdio);
    assert_eq!(mcp.trust, McpTrust::Ask);
    assert_eq!(mcp.tool_count, 3);
    assert_eq!(mcp.error, None);

    let unlinked: AttachmentRecord =
        serde_json::from_value(fixture_json("attachments/success/attachment-unlinked.json"))
            .expect("decode unlinked attachment");
    assert_eq!(unlinked.thread_id, None);
    assert_eq!(unlinked.turn_id, None);
    assert_eq!(unlinked.kind, AttachmentKind::Csv);
}

#[test]
fn provider_auth_and_device_flow_fixtures_round_trip() {
    assert_fixture_round_trip::<ProviderAuthStatus>("providers/auth/success");
    assert_fixture_round_trip::<CopilotDeviceFlowStart>("providers/device-start/success");
    assert_fixture_round_trip::<CopilotDeviceFlowPoll>("providers/device-poll/success");

    let connected: ProviderAuthStatus =
        serde_json::from_value(fixture_json("providers/auth/success/connected.json"))
            .expect("decode connected auth");
    assert!(connected.connected);
    assert_eq!(connected.account_label.as_deref(), Some("octocat"));

    let start: CopilotDeviceFlowStart =
        serde_json::from_value(fixture_json("providers/device-start/success/start.json"))
            .expect("decode device start");
    assert_eq!(start.user_code, "ABCD-EFGH");
    assert_eq!(start.expires_in, 900);

    let authorized: CopilotDeviceFlowPoll = serde_json::from_value(fixture_json(
        "providers/device-poll/success/authorized.json",
    ))
    .expect("decode device poll");
    assert_eq!(authorized.status, CopilotDeviceFlowStatus::Authorized);
    assert_eq!(authorized.account_label.as_deref(), Some("octocat"));
}

#[test]
fn request_fixtures_match_serialized_dtos_and_omit_unset_fields() {
    let start_minimal = StartTurnRequest {
        input: "Summarize the release notes.".to_owned(),
        parent_turn_id: ParentTurnId::Omitted,
        client_message_id: None,
        model_id: None,
        read_only_memory: None,
        flags: None,
        attachment_ids: None,
    };
    assert_fixture_request("start-turn-minimal.json", &start_minimal);
    assert_eq!(
        request_object(&start_minimal).keys().collect::<Vec<_>>(),
        vec!["input"],
        "unset optional start fields must be omitted"
    );

    let start_root = StartTurnRequest {
        input: "Start fresh.".to_owned(),
        parent_turn_id: ParentTurnId::Root,
        ..start_minimal.clone()
    };
    assert_fixture_request("start-turn-root.json", &start_root);

    let start_full = StartTurnRequest {
        input: "Summarize the release notes.".to_owned(),
        parent_turn_id: ParentTurnId::turn("trn_01"),
        client_message_id: Some("msg_01".to_owned()),
        model_id: Some(ModelSelection::provider("opencode-go/deepseek-v4.1-flash")),
        read_only_memory: Some(true),
        flags: Some(PartialExperimentFlags::selective_verify_only()),
        attachment_ids: Some(vec!["att_01".to_owned()]),
    };
    assert_fixture_request("start-turn-full.json", &start_full);

    let steer = SteerTurnRequest {
        expected_turn_id: "trn_01".to_owned(),
        input: "Focus on Windows.".to_owned(),
        client_message_id: Some("msg_02".to_owned()),
        model_id: Some(ModelSelection::Auto),
        flags: Some(PartialExperimentFlags::selective_verify_only()),
        attachment_ids: Some(vec!["att_01".to_owned()]),
    };
    assert_fixture_request("steer-turn.json", &steer);

    assert_fixture_request("interrupt-turn.json", &InterruptTurnRequest::default());
    assert_fixture_request(
        "interrupt-turn-id.json",
        &InterruptTurnRequest {
            turn_id: Some("trn_01".to_owned()),
        },
    );

    assert_fixture_request(
        "create-thread.json",
        &CreateThreadRequest {
            title: Some("New chat".to_owned()),
            memory_mode: Some(ThreadMemoryMode::Full),
            project_id: NullableField::Null,
        },
    );
    assert_fixture_request(
        "update-thread-minimal.json",
        &UpdateThreadRequest::default(),
    );
    assert_fixture_request(
        "update-thread.json",
        &UpdateThreadRequest {
            title: Some("Renamed".to_owned()),
            memory_mode: Some(ThreadMemoryMode::Incognito),
            project_id: NullableField::Value("proj_anvil".to_owned()),
        },
    );
    assert_fixture_request(
        "update-thread-memory-mode.json",
        &UpdateThreadMemoryModeRequest {
            memory_mode: ThreadMemoryMode::ReadOnly,
        },
    );

    let create_project = CreateProjectRequest {
        name: "Anvil".to_owned(),
        description: None,
        custom_instructions: None,
    };
    assert_fixture_request("create-project.json", &create_project);
    assert!(
        !request_object(&create_project).contains_key("description"),
        "unset optional project fields must be omitted"
    );
    assert_fixture_request(
        "create-project-full.json",
        &CreateProjectRequest {
            name: "Anvil".to_owned(),
            description: Some("Desktop client".to_owned()),
            custom_instructions: Some("Prefer concise answers.".to_owned()),
        },
    );
    let update_project = UpdateProjectRequest {
        name: Some("Anvil Desktop".to_owned()),
        description: Some("Updated".to_owned()),
        custom_instructions: None,
    };
    assert_fixture_request("update-project.json", &update_project);
    assert!(!request_object(&update_project).contains_key("customInstructions"));

    assert_fixture_request(
        "fork-thread.json",
        &ForkThreadRequest {
            from_turn_id: None,
            title: Some("Forked chat".to_owned()),
        },
    );
    assert_fixture_request(
        "revert-thread.json",
        &RevertThreadRequest {
            to_turn_id: Some("trn_01".to_owned()),
        },
    );

    let mut expertise_map = BTreeMap::new();
    expertise_map.insert("rust".to_owned(), ExpertiseLevel::Expert);
    assert_fixture_request(
        "update-user-profile.json",
        &UpdateUserProfileRequest {
            custom_instructions: Some("Prefer tables.".to_owned()),
            expertise_map: Some(expertise_map),
            style_preferences: Some(anvil_client::protocol::memory::PartialStylePreferences {
                conciseness: Some(Conciseness::Terse),
                code_first: None,
                tone: None,
                units: Some(UnitSystem::Metric),
            }),
        },
    );

    assert_fixture_request(
        "create-temporal-fact.json",
        &CreateTemporalFactRequest {
            bucket: FactBucket::SavedMemory,
            project_id: NullableField::Null,
            entity: "editor".to_owned(),
            statement: "Uses Zed".to_owned(),
            confidence: 0.9,
            pinned: true,
        },
    );
    let update_fact = UpdateTemporalFactRequest {
        confidence: Some(0.8),
        archived: Some(true),
        ..UpdateTemporalFactRequest::default()
    };
    assert_fixture_request("update-temporal-fact.json", &update_fact);
    let update_fact_object = request_object(&update_fact);
    assert_eq!(update_fact_object.len(), 2);
    assert!(!update_fact_object.contains_key("entity"));

    assert_fixture_request(
        "create-memory-feedback.json",
        &CreateMemoryFeedbackRequest {
            memory_id: "fact_01".to_owned(),
            turn_id: NullableField::Null,
            verdict: MemoryFeedbackVerdict::Helpful,
            note: NullableField::Null,
        },
    );
    assert_fixture_request(
        "resolve-tool-approval.json",
        &ResolveToolApprovalRequest {
            decision: ToolApprovalDecision::AlwaysAllowSession,
        },
    );
    assert_fixture_request(
        "update-mcp-server.json",
        &UpdateMcpServerRequest {
            enabled: Some(true),
            trust: Some(McpTrust::Auto),
        },
    );
    assert_fixture_request(
        "device-poll.json",
        &CopilotDeviceFlowPollRequest {
            device_code: "dev_123".to_owned(),
        },
    );
}

#[test]
fn start_and_steer_enforce_the_same_turn_constraints() {
    for invalid in [
        json!({"input": "   "}),
        json!({"input": "x", "flags": {"selectiveVerify": null}}),
        json!({"input": "x", "attachmentIds": [""]}),
        json!({"input": "x", "attachmentIds": vec!["id"; 11]}),
    ] {
        assert!(serde_json::from_value::<StartTurnRequest>(invalid.clone()).is_err());
        let mut steer = invalid;
        steer["expectedTurnId"] = json!("trn_01");
        assert!(serde_json::from_value::<SteerTurnRequest>(steer).is_err());
    }
    assert!(
        serde_json::from_value::<SteerTurnRequest>(json!({"input": "x", "expectedTurnId": ""}))
            .is_err()
    );
    let request: StartTurnRequest = serde_json::from_value(json!({
        "input": "  x  ", "attachmentIds": vec!["id"; 10], "flags": {"selectiveVerify": false}
    }))
    .unwrap();
    assert_eq!(request.input, "x");
    assert_eq!(request.flags.unwrap().selective_verify, Some(false));
}

#[test]
fn request_dtos_reject_null_optionals_and_invalid_values() {
    for invalid in [
        json!({ "input": "x", "clientMessageId": null }),
        json!({ "input": "x", "modelId": null }),
        json!({ "input": "x", "readOnlyMemory": null }),
        json!({ "input": "x", "flags": null }),
        json!({ "input": "x", "attachmentIds": null }),
    ] {
        assert!(
            serde_json::from_value::<StartTurnRequest>(invalid.clone()).is_err(),
            "start request must reject null optional: {invalid}"
        );
    }
    assert!(
        serde_json::from_value::<SteerTurnRequest>(json!({
            "expectedTurnId": "trn_01",
            "input": "x",
            "clientMessageId": null
        }))
        .is_err()
    );
    assert!(serde_json::from_value::<CreateThreadRequest>(json!({ "title": null })).is_err());
    assert!(serde_json::from_value::<CreateThreadRequest>(json!({ "title": "   " })).is_err());
    assert!(serde_json::from_value::<CreateThreadRequest>(json!({ "projectId": "" })).is_err());
    assert!(serde_json::from_value::<UpdateMcpServerRequest>(json!({ "enabled": null })).is_err());
    assert!(serde_json::from_value::<CreateProjectRequest>(json!({ "name": "  " })).is_err());
    assert!(
        serde_json::from_value::<CreateProjectRequest>(json!({
            "name": "Anvil",
            "description": "x".repeat(1_001)
        }))
        .is_err()
    );
    assert!(serde_json::from_value::<ForkThreadRequest>(json!({ "title": "x" })).is_err());
    assert!(
        serde_json::from_value::<CreateTemporalFactRequest>(json!({
            "entity": "editor",
            "statement": "Uses Zed",
            "confidence": 1.1
        }))
        .is_err()
    );
    assert!(
        serde_json::from_value::<CreateTemporalFactRequest>(json!({
            "entity": "editor",
            "statement": "Uses Zed",
            "confidence": null
        }))
        .is_err()
    );
    assert!(serde_json::from_value::<UpdateMcpServerRequest>(json!({ "trust": "never" })).is_err());
    assert!(serde_json::from_value::<UpdateThreadRequest>(json!({ "memoryMode": null })).is_err());

    let omitted_defaults: CreateTemporalFactRequest = serde_json::from_value(json!({
        "entity": "editor",
        "statement": "Uses Zed"
    }))
    .expect("fact defaults");
    assert_eq!(omitted_defaults.bucket, FactBucket::SavedMemory);
    assert!((omitted_defaults.confidence - 0.95).abs() < f64::EPSILON);
    assert!(!omitted_defaults.pinned);
    assert!(omitted_defaults.project_id.is_omitted());
    let omitted_json = request_object(&omitted_defaults);
    assert!(!omitted_json.contains_key("projectId"));
    assert_eq!(omitted_json["bucket"], "SAVED_MEMORY");
}
