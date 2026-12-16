use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

use anvil_client::protocol::events::{
    AttemptOutcome, AttemptRecord, AttemptSubsystem, ItemDisplayRole, SourceKind,
    ToolApprovalDecision, TurnCompletionStatus, TurnEvent, TurnItemKind, TurnStage,
};
use anvil_client::protocol::memory::MemoryBucket;
use anvil_client::protocol::route::{EffortTier, MemoryDepth, TaskType};
use serde_json::{Value, json};

fn fixture_dir(group: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("events")
        .join(group)
}

fn fixture_files(group: &str) -> Vec<(String, Value)> {
    let mut paths: Vec<PathBuf> = fs::read_dir(fixture_dir(group))
        .expect("fixture directory must exist")
        .map(|entry| entry.expect("fixture entry").path())
        .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|file_name| file_name.to_str())
                .expect("fixture file name")
                .to_owned();
            let text = fs::read_to_string(&path).expect("read fixture");
            let value: Value = serde_json::from_str(&text).expect("fixture must be valid JSON");
            (name, value)
        })
        .collect()
}

fn fixture_named(group: &str, name: &str) -> Value {
    let path = fixture_dir(group).join(name);
    let text = fs::read_to_string(&path).expect("read fixture");
    serde_json::from_str(&text).expect("fixture must be valid JSON")
}

fn decode(event: Value) -> TurnEvent {
    serde_json::from_value(event).expect("decode turn event")
}

#[test]
fn all_sixteen_known_success_fixtures_decode_and_round_trip() {
    let fixtures = fixture_files("success");
    assert_eq!(fixtures.len(), 16, "expected one success fixture per tag");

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
    let mut decoded_tags = BTreeSet::new();

    for (name, value) in fixtures {
        let source = value.to_string();
        let event: TurnEvent =
            serde_json::from_str(&source).unwrap_or_else(|error| panic!("{name}: {error}"));
        let tag = value["type"].as_str().expect("fixture type string");
        assert_eq!(event.event_type(), tag, "{name}");
        assert!(
            !matches!(event, TurnEvent::Unknown(_)),
            "{name} must decode as a known event"
        );
        assert_eq!(
            event.thread_id(),
            value.get("threadId").and_then(Value::as_str),
            "{name}"
        );
        assert_eq!(
            event.turn_id(),
            value.get("turnId").and_then(Value::as_str),
            "{name}"
        );
        decoded_tags.insert(event.event_type().to_owned());

        let encoded = serde_json::to_value(&event).expect("serialize event");
        assert_eq!(encoded, value, "{name} must round-trip on the wire");
    }

    assert_eq!(decoded_tags, expected_tags);
}

#[test]
fn decodes_all_sixteen_tags_with_expected_typed_values() {
    let started = match decode(fixture_named("success", "turn-started.json")) {
        TurnEvent::TurnStarted(event) => event,
        other => panic!("expected turn/started, got {other:?}"),
    };
    assert_eq!(started.envelope.thread_id, "thr_01");
    assert_eq!(started.envelope.turn_id, "trn_01");
    assert_eq!(started.client_message_id, "msg_01");
    assert_eq!(
        started.resolved_model_id.as_deref(),
        Some("opencode-go/deepseek-v4.1-flash")
    );
    assert_eq!(
        started.escalated_from_model_id.as_deref(),
        Some("opencode-go/glm-5.3")
    );
    assert_eq!(started.route.task_type, TaskType::QuickFact);
    assert_eq!(started.route.effort, EffortTier::Instant);
    assert_eq!(started.route.memory_depth, MemoryDepth::None);
    assert!(started.route.is_fast_path());

    let stage = match decode(fixture_named("success", "turn-stage.json")) {
        TurnEvent::TurnStage(event) => event,
        other => panic!("expected turn/stage, got {other:?}"),
    };
    assert_eq!(stage.envelope.thread_id, "thr_01");
    assert_eq!(stage.stage, TurnStage::Routing);
    assert_eq!(stage.detail.as_deref(), Some("Intent routed"));

    let item_started = match decode(fixture_named("success", "item-started.json")) {
        TurnEvent::ItemStarted(event) => event,
        other => panic!("expected item/started, got {other:?}"),
    };
    assert_eq!(item_started.envelope.item_id, "itm_01");
    assert_eq!(item_started.role, ItemDisplayRole::Bubble);
    assert_eq!(item_started.item_kind, TurnItemKind::AgentMessage);

    match decode(fixture_named("success", "item-agentMessage-delta.json")) {
        TurnEvent::AgentMessageDelta(event) => {
            assert_eq!(event.envelope.item_id, "itm_01");
            assert_eq!(event.delta, "Hello");
        }
        other => panic!("expected item/agentMessage/delta, got {other:?}"),
    }
    match decode(fixture_named("success", "item-agentMessage-replace.json")) {
        TurnEvent::AgentMessageReplace(event) => {
            assert_eq!(event.envelope.item_id, "itm_01");
            assert_eq!(event.text, "Replaced answer");
        }
        other => panic!("expected item/agentMessage/replace, got {other:?}"),
    }
    match decode(fixture_named("success", "item-reasoningSummary-delta.json")) {
        TurnEvent::ReasoningSummaryDelta(event) => {
            assert_eq!(event.summary_index, 0);
            assert_eq!(event.delta, "Checking sources");
        }
        other => panic!("expected item/reasoningSummary/delta, got {other:?}"),
    }
    match decode(fixture_named("success", "item-toolOutput-delta.json")) {
        TurnEvent::ToolOutputDelta(event) => {
            assert_eq!(event.envelope.item_id, "itm_tool");
            assert_eq!(event.delta, "stdout: ok");
        }
        other => panic!("expected item/toolOutput/delta, got {other:?}"),
    }
    match decode(fixture_named("success", "item-artifact-delta.json")) {
        TurnEvent::ArtifactDelta(event) => {
            assert_eq!(event.artifact_id, "art_01");
            assert_eq!(event.mime_type, "text/html");
            assert_eq!(event.title, "Report");
            assert_eq!(event.delta, "<!doctype html>");
        }
        other => panic!("expected item/artifact/delta, got {other:?}"),
    }
    match decode(fixture_named("success", "item-completed.json")) {
        TurnEvent::ItemCompleted(event) => {
            assert_eq!(event.envelope.thread_id, "thr_01");
            assert_eq!(event.envelope.turn_id, "trn_01");
            assert_eq!(event.envelope.item_id, "itm_01");
        }
        other => panic!("expected item/completed, got {other:?}"),
    }
    match decode(fixture_named("success", "source-registered.json")) {
        TurnEvent::SourceRegistered(event) => {
            assert_eq!(event.source.id, 1);
            assert_eq!(event.source.url, "https://example.com/report");
            assert_eq!(event.source.title, "Example Report");
            assert_eq!(event.source.domain, "example.com");
            assert_eq!(event.source.published_at.as_deref(), Some("2026-12-15"));
            assert_eq!(event.source.snippet, "A short snippet.");
            assert_eq!(event.source.extracted_chars, 4200);
            assert_eq!(event.source.kind, SourceKind::Web);
        }
        other => panic!("expected source/registered, got {other:?}"),
    }
    match decode(fixture_named("success", "memory-applied.json")) {
        TurnEvent::MemoryApplied(event) => {
            assert_eq!(event.citations.len(), 1);
            assert_eq!(event.citations[0].memory_id, "fact_01");
            assert_eq!(event.citations[0].bucket, MemoryBucket::SavedMemory);
            assert_eq!(event.citations[0].summary, "Prefers concise answers.");
            assert!((event.citations[0].confidence - 0.92).abs() < f64::EPSILON);
        }
        other => panic!("expected memory/applied, got {other:?}"),
    }
    match decode(fixture_named("success", "attempt-recorded.json")) {
        TurnEvent::AttemptRecorded(event) => {
            assert_eq!(event.attempt.subsystem, AttemptSubsystem::Memory);
            assert_eq!(event.attempt.target, "memory:curator");
            assert_eq!(event.attempt.outcome, AttemptOutcome::Succeeded);
            assert_eq!(
                event.attempt.reason.as_deref(),
                Some("Matched saved preference")
            );
            assert!((event.attempt.duration_ms - 12.25).abs() < f64::EPSILON);
        }
        other => panic!("expected attempt/recorded, got {other:?}"),
    }
    match decode(fixture_named("success", "turn-followups.json")) {
        TurnEvent::TurnFollowups(event) => {
            assert_eq!(
                event.suggestions,
                vec!["Compare with SQLite", "Show the sources"]
            );
        }
        other => panic!("expected turn/followups, got {other:?}"),
    }
    match decode(fixture_named("success", "tool-approvalRequired.json")) {
        TurnEvent::ToolApprovalRequired(event) => {
            assert_eq!(event.envelope.item_id, "itm_tool_01");
            assert_eq!(event.approval_id, "apr_01");
            assert_eq!(event.server, "filesystem");
            assert_eq!(event.tool_name, "write_file");
            assert_eq!(event.args_preview, "{\"path\":\"notes.md\"}");
            assert_eq!(event.reason, "Writes outside the workspace");
        }
        other => panic!("expected tool/approvalRequired, got {other:?}"),
    }
    match decode(fixture_named("success", "tool-approvalResolved.json")) {
        TurnEvent::ToolApprovalResolved(event) => {
            assert_eq!(event.approval_id, "apr_01");
            assert_eq!(event.decision, ToolApprovalDecision::AlwaysAllowSession);
        }
        other => panic!("expected tool/approvalResolved, got {other:?}"),
    }
    match decode(fixture_named("success", "turn-completed.json")) {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.status, TurnCompletionStatus::Completed);
            let usage = event.usage.expect("usage");
            assert_eq!(usage.input_tokens, 120);
            assert_eq!(usage.output_tokens, 340);
            assert_eq!(usage.total_tokens, 460);
            assert_eq!(usage.reasoning_tokens, None);
            assert_eq!(usage.cached_input_tokens, None);
            assert_eq!(usage.cost_usd, None);
            assert_eq!(event.error, None);
        }
        other => panic!("expected turn/completed, got {other:?}"),
    }
}

#[test]
fn unknown_tag_is_preserved_between_valid_deltas() {
    let raw = fixture_named("unknown", "future-event.json");
    let event = decode(raw.clone());
    match &event {
        TurnEvent::Unknown(unknown) => {
            assert_eq!(unknown.event_type, "tool/progress");
            assert_eq!(unknown.raw, raw);
            assert_eq!(unknown.to_string(), "tool/progress");
        }
        other => panic!("expected unknown fallback, got {other:?}"),
    }
    assert_eq!(event.thread_id(), None);
    assert_eq!(event.turn_id(), None);
    assert_eq!(
        serde_json::to_value(&event).expect("serialize unknown"),
        raw
    );

    let left = json!({
        "type": "item/agentMessage/delta",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "itemId": "itm_01",
        "delta": "Hello"
    });
    let right = json!({
        "type": "item/agentMessage/delta",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "itemId": "itm_01",
        "delta": " world"
    });
    let events: Vec<TurnEvent> = [left, raw, right].into_iter().map(decode).collect();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0].event_type(), "item/agentMessage/delta");
    assert!(matches!(&events[1], TurnEvent::Unknown(_)));
    assert_eq!(events[2].event_type(), "item/agentMessage/delta");
    let mut text = String::new();
    for event in events {
        match event {
            TurnEvent::AgentMessageDelta(delta) => text.push_str(&delta.delta),
            TurnEvent::Unknown(unknown) => assert_eq!(unknown.event_type, "tool/progress"),
            other => panic!("unexpected event {other:?}"),
        }
    }
    assert_eq!(text, "Hello world");
}

#[test]
fn known_events_enforce_zod_value_constraints() {
    for (file, pointer, invalid) in [
        ("turn-stage.json", "/turnId", json!("")),
        ("item-completed.json", "/itemId", json!("")),
        ("turn-started.json", "/resolvedModelId", json!("")),
        ("turn-started.json", "/route/searchQueries", json!([""])),
        (
            "turn-started.json",
            "/route/searchQueries",
            json!(["a", "b", "c", "d", "e"]),
        ),
        ("source-registered.json", "/source/id", json!(0)),
        ("attempt-recorded.json", "/attempt/durationMs", json!(-0.1)),
        (
            "memory-applied.json",
            "/citations/0/confidence",
            json!(1.01),
        ),
        ("turn-followups.json", "/suggestions", json!([""])),
        (
            "turn-completed.json",
            "/usage",
            json!({"inputTokens":0,"outputTokens":0,"totalTokens":0,"costUsd":-1}),
        ),
    ] {
        let mut event = fixture_named("success", file);
        *event.pointer_mut(pointer).expect(pointer) = invalid;
        assert!(
            serde_json::from_value::<TurnEvent>(event).is_err(),
            "{file} {pointer}"
        );
    }
}

#[test]
fn invalid_known_events_fail_instead_of_becoming_unknown() {
    let fixtures = fixture_files("invalid");
    assert!(fixtures.len() >= 5, "expected negative fixtures");
    for (name, value) in fixtures {
        let error = serde_json::from_value::<TurnEvent>(value)
            .expect_err("malformed known event must fail");
        let message = error.to_string();
        assert!(
            message.contains("invalid `"),
            "{name}: unexpected error: {message}"
        );
    }

    let malformed = [
        json!([]),
        json!({"threadId": "thr_01"}),
        json!({"type": 7, "threadId": "thr_01"}),
        json!({
            "type": "turn/stage",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "stage": "teleporting"
        }),
        json!({
            "type": "turn/started",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "clientMessageId": "msg_01",
            "resolvedModelId": null,
            "route": {
                "taskType": "quick_fact",
                "effort": "instant",
                "answerShape": "concise_direct",
                "needsWebSearch": false,
                "searchQueries": [],
                "needsCodeSandbox": false,
                "memoryDepth": "none",
                "candidateSkillNames": [],
                "shouldClarify": false
            }
        }),
        json!({
            "type": "source/registered",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "source": {
                "id": 1,
                "url": "https://example.com/report",
                "title": "Example Report",
                "domain": "example.com",
                "publishedAt": null,
                "snippet": "A short snippet.",
                "extractedChars": 4200,
                "kind": "web"
            }
        }),
        json!({
            "type": "attempt/recorded",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "attempt": {
                "subsystem": "search",
                "target": "search:web",
                "outcome": "succeeded",
                "reason": null,
                "durationMs": 1.0
            }
        }),
        json!({
            "type": "turn/completed",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "status": "failed",
            "error": null
        }),
        json!({
            "type": "turn/completed",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "status": "completed",
            "usage": {
                "inputTokens": 1,
                "outputTokens": 2,
                "totalTokens": 3,
                "costUsd": null
            }
        }),
    ];
    for value in malformed {
        assert!(
            serde_json::from_value::<TurnEvent>(value.clone()).is_err(),
            "expected failure for {value}"
        );
    }
}

#[test]
fn accepts_empty_replacement_absent_optionals_and_extra_fields() {
    match decode(json!({
        "type": "item/agentMessage/replace",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "itemId": "itm_01",
        "text": ""
    })) {
        TurnEvent::AgentMessageReplace(event) => assert_eq!(event.text, ""),
        other => panic!("expected replace, got {other:?}"),
    }

    let started = decode(json!({
        "type": "turn/started",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "clientMessageId": "msg_01",
        "futureTopLevel": {"ignored": true},
        "route": {
            "taskType": "general",
            "effort": "instant",
            "answerShape": "concise_direct",
            "needsWebSearch": false,
            "searchQueries": [],
            "needsCodeSandbox": false,
            "memoryDepth": "none",
            "candidateSkillNames": [],
            "shouldClarify": false,
            "futureRouteKey": 1
        }
    }));
    match started {
        TurnEvent::TurnStarted(event) => {
            assert_eq!(event.resolved_model_id, None);
            assert_eq!(event.escalated_from_model_id, None);
        }
        other => panic!("expected turn/started, got {other:?}"),
    }

    match decode(json!({
        "type": "turn/stage",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "stage": "routing",
        "futureStageKey": true
    })) {
        TurnEvent::TurnStage(event) => assert_eq!(event.detail, None),
        other => panic!("expected turn/stage, got {other:?}"),
    }

    match decode(json!({
        "type": "source/registered",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "source": {
            "id": 1,
            "url": "https://example.com/report",
            "title": "Example Report",
            "domain": "example.com",
            "snippet": "",
            "extractedChars": 0,
            "kind": "doc",
            "futureSourceKey": "ignored"
        }
    })) {
        TurnEvent::SourceRegistered(event) => assert_eq!(event.source.published_at, None),
        other => panic!("expected source/registered, got {other:?}"),
    }

    match decode(json!({
        "type": "attempt/recorded",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "attempt": {
            "subsystem": "mcp",
            "target": "mcp:exa",
            "outcome": "skipped",
            "durationMs": 0.0
        }
    })) {
        TurnEvent::AttemptRecorded(event) => assert_eq!(event.attempt.reason, None),
        other => panic!("expected attempt/recorded, got {other:?}"),
    }

    match decode(json!({
        "type": "turn/completed",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "status": "interrupted",
        "futureCompletionKey": "ignored"
    })) {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.usage, None);
            assert_eq!(event.error, None);
        }
        other => panic!("expected turn/completed, got {other:?}"),
    }

    match decode(json!({
        "type": "turn/completed",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "status": "failed",
        "error": {
            "code": "provider_error",
            "message": "Upstream unavailable",
            "retryable": true
        }
    })) {
        TurnEvent::TurnCompleted(event) => {
            let error = event.error.expect("error");
            assert_eq!(error.code, "provider_error");
            assert!(error.retryable);
        }
        other => panic!("expected turn/completed, got {other:?}"),
    }
}

#[test]
fn accepts_fractional_durations_all_subsystems_decisions_and_stages_without_started() {
    let subsystems = [
        ("search", AttemptSubsystem::Search),
        ("fetch", AttemptSubsystem::Fetch),
        ("sandbox", AttemptSubsystem::Sandbox),
        ("skill", AttemptSubsystem::Skill),
        ("model", AttemptSubsystem::Model),
        ("memory", AttemptSubsystem::Memory),
        ("mcp", AttemptSubsystem::Mcp),
    ];
    for (wire, expected) in subsystems {
        let attempt: AttemptRecord = serde_json::from_value(json!({
            "subsystem": wire,
            "target": format!("{wire}:target"),
            "outcome": "succeeded",
            "durationMs": 0.125
        }))
        .expect("decode attempt record");
        assert_eq!(attempt.subsystem, expected);
        assert!((attempt.duration_ms - 0.125).abs() < f64::EPSILON);
    }

    let decisions = [
        ("approve", ToolApprovalDecision::Approve),
        ("deny", ToolApprovalDecision::Deny),
        (
            "always_allow_session",
            ToolApprovalDecision::AlwaysAllowSession,
        ),
    ];
    for (wire, expected) in decisions {
        let event = decode(json!({
            "type": "tool/approvalResolved",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "itemId": "itm_tool_01",
            "approvalId": "apr_01",
            "decision": wire
        }));
        match event {
            TurnEvent::ToolApprovalResolved(event) => assert_eq!(event.decision, expected),
            other => panic!("expected tool/approvalResolved, got {other:?}"),
        }
    }

    let stages = [
        ("routing", TurnStage::Routing),
        ("curating_memory", TurnStage::CuratingMemory),
        ("searching", TurnStage::Searching),
        ("reading_sources", TurnStage::ReadingSources),
        ("running_code", TurnStage::RunningCode),
        ("drafting", TurnStage::Drafting),
        ("verifying", TurnStage::Verifying),
    ];
    for (wire, expected) in stages {
        let event = decode(json!({
            "type": "turn/stage",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "stage": wire
        }));
        match event {
            TurnEvent::TurnStage(event) => assert_eq!(event.stage, expected),
            other => panic!("expected turn/stage, got {other:?}"),
        }
    }

    // Routing progress can precede turn/started; decoding is order-independent.
    let stage = fixture_named("success", "turn-stage.json");
    let started = fixture_named("success", "turn-started.json");
    let ordered: Vec<TurnEvent> = [stage, started].into_iter().map(decode).collect();
    assert_eq!(ordered[0].event_type(), "turn/stage");
    assert_eq!(ordered[1].event_type(), "turn/started");
}
