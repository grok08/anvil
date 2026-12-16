use anvil_client::protocol::api::{
    CreateThreadRequest, InterruptTurnRequest, ModelCatalog, NullableField, ParentTurnId,
    ProviderQuotaSummary, ProviderUsageMeter, ProviderUsageMeterStatus, SkillSummary,
    StartTurnRequest, SteerTurnRequest, ThreadSummary, UpdateThreadMemoryModeRequest,
    UpdateThreadRequest,
};
use anvil_client::protocol::flags::{ExperimentFlags, PartialExperimentFlags, RequestPriority};
use anvil_client::protocol::memory::{
    FactBucket, MemoryBucket, MemoryCitation, Project, ThreadMemoryMode,
};
use anvil_client::protocol::models::{
    ModelCalibration, ModelCapabilities, ModelProfile, ModelSelection, ModelTier, VerbosityBias,
};
use anvil_client::protocol::route::{
    AnswerShape, EffortTier, MemoryDepth, RouteDecision, TaskType,
};
use serde_json::{Value, json};

fn empty_start_request(input: &str) -> StartTurnRequest {
    StartTurnRequest {
        input: input.to_owned(),
        parent_turn_id: ParentTurnId::Omitted,
        client_message_id: None,
        model_id: None,
        read_only_memory: None,
        flags: None,
        attachment_ids: None,
    }
}

fn sample_thread_summary() -> ThreadSummary {
    ThreadSummary {
        id: "thr_1".to_owned(),
        user_id: "local".to_owned(),
        project_id: Some("proj_1".to_owned()),
        title: "Wire types".to_owned(),
        memory_mode: ThreadMemoryMode::ReadOnly,
        active_leaf_turn_id: Some("trn_9".to_owned()),
        created_at: "2026-12-16T00:00:00.000Z".to_owned(),
        updated_at: "2026-12-16T00:05:00.000Z".to_owned(),
    }
}

fn sample_route() -> RouteDecision {
    RouteDecision {
        task_type: TaskType::DeepResearch,
        effort: EffortTier::Deep,
        answer_shape: AnswerShape::StructuredGuide,
        needs_web_search: true,
        search_queries: vec![
            "bun sqlite performance 2026".to_owned(),
            "drizzle bun sqlite benchmark".to_owned(),
        ],
        needs_code_sandbox: false,
        memory_depth: MemoryDepth::FullCurated,
        candidate_skill_names: vec!["deep-research".to_owned()],
        should_clarify: false,
    }
}

#[test]
fn model_selection_round_trips_auto_and_provider_ids_without_parsing_ids() {
    for selection in [
        ModelSelection::Auto,
        ModelSelection::provider("opencode-go/deepseek-v4.1-flash"),
    ] {
        let serialized = serde_json::to_string(&selection).expect("serialize selection");
        let decoded: ModelSelection =
            serde_json::from_str(&serialized).expect("deserialize selection");
        assert_eq!(decoded, selection);
    }

    assert_eq!(
        serde_json::to_value(ModelSelection::Auto).expect("serialize auto"),
        json!("auto")
    );
    assert_eq!(
        serde_json::to_value(ModelSelection::provider("github-copilot/gpt-6.1-terra"))
            .expect("serialize provider"),
        json!("github-copilot/gpt-6.1-terra")
    );
    assert_eq!(
        serde_json::from_value::<ModelSelection>(json!("auto")).expect("decode auto"),
        ModelSelection::Auto
    );
    assert_eq!(
        serde_json::from_value::<ModelSelection>(json!("opencode-go/deepseek-v4.1-flash"))
            .expect("decode provider"),
        ModelSelection::Provider("opencode-go/deepseek-v4.1-flash".to_owned())
    );
    assert!(serde_json::from_value::<ModelSelection>(json!("")).is_err());

    let default_request = empty_start_request("Hello");
    assert_eq!(
        serde_json::to_value(&default_request).expect("serialize default request"),
        json!({ "input": "Hello" })
    );

    let mut auto_request = empty_start_request("Explain WAL mode");
    auto_request.client_message_id = Some("msg_1".to_owned());
    auto_request.model_id = Some(ModelSelection::Auto);
    auto_request.read_only_memory = Some(true);
    auto_request.flags = Some(PartialExperimentFlags::selective_verify_only());
    auto_request.attachment_ids = Some(vec!["att_1".to_owned()]);
    let auto_json = serde_json::to_value(&auto_request).expect("serialize auto request");
    assert_eq!(
        auto_json,
        json!({
            "input": "Explain WAL mode",
            "clientMessageId": "msg_1",
            "modelId": "auto",
            "readOnlyMemory": true,
            "flags": { "selectiveVerify": true },
            "attachmentIds": ["att_1"]
        })
    );
    assert_eq!(
        serde_json::from_value::<StartTurnRequest>(auto_json).expect("decode auto request"),
        auto_request
    );

    let mut provider_request = empty_start_request("Use the pinned model");
    provider_request.model_id = Some(ModelSelection::provider("opencode-go/deepseek-v4.1-flash"));
    let provider_json = serde_json::to_value(&provider_request).expect("serialize provider");
    assert_eq!(provider_json["modelId"], "opencode-go/deepseek-v4.1-flash");
    assert_eq!(
        serde_json::from_value::<StartTurnRequest>(provider_json).expect("decode provider"),
        provider_request
    );
}

#[test]
fn every_memory_mode_round_trips_with_wire_spellings() {
    let cases = [
        (ThreadMemoryMode::Full, "full"),
        (ThreadMemoryMode::ReadOnly, "read_only"),
        (ThreadMemoryMode::Incognito, "incognito"),
    ];
    for (mode, wire) in cases {
        assert_eq!(
            serde_json::to_value(mode).expect("serialize mode"),
            json!(wire)
        );
        assert_eq!(
            serde_json::from_value::<ThreadMemoryMode>(json!(wire)).expect("decode mode"),
            mode
        );

        let mut summary = sample_thread_summary();
        summary.memory_mode = mode;
        let summary_json = serde_json::to_value(&summary).expect("serialize summary");
        assert_eq!(summary_json["memoryMode"], wire);
        assert_eq!(
            serde_json::from_value::<ThreadSummary>(summary_json).expect("decode summary"),
            summary
        );

        let update_mode = UpdateThreadMemoryModeRequest { memory_mode: mode };
        let update_mode_json = serde_json::to_value(&update_mode).expect("serialize mode update");
        assert_eq!(update_mode_json, json!({ "memoryMode": wire }));

        let create = CreateThreadRequest {
            memory_mode: Some(mode),
            ..CreateThreadRequest::default()
        };
        let create_json = serde_json::to_value(&create).expect("serialize create");
        assert_eq!(create_json, json!({ "memoryMode": wire }));
    }
}

#[test]
fn start_request_distinguishes_omitted_null_and_explicit_parent_ids() {
    let omitted = empty_start_request("Follow the leaf");
    let omitted_json = serde_json::to_value(&omitted).expect("serialize omitted");
    assert_eq!(omitted_json, json!({ "input": "Follow the leaf" }));
    assert!(
        !omitted_json
            .as_object()
            .expect("object")
            .contains_key("parentTurnId")
    );
    assert_eq!(
        serde_json::from_value::<StartTurnRequest>(json!({ "input": "Follow the leaf" }))
            .expect("decode omitted"),
        omitted
    );
    assert!(ParentTurnId::Omitted.is_omitted());

    let mut root = empty_start_request("Start a root turn");
    root.parent_turn_id = ParentTurnId::Root;
    let root_json = serde_json::to_value(&root).expect("serialize root");
    assert_eq!(
        root_json,
        json!({ "input": "Start a root turn", "parentTurnId": null })
    );
    assert_eq!(
        serde_json::from_value::<StartTurnRequest>(json!({
            "input": "Start a root turn",
            "parentTurnId": null
        }))
        .expect("decode root"),
        root
    );

    let mut explicit = empty_start_request("Branch under a turn");
    explicit.parent_turn_id = ParentTurnId::turn("trn_4");
    let explicit_json = serde_json::to_value(&explicit).expect("serialize explicit parent");
    assert_eq!(
        explicit_json,
        json!({ "input": "Branch under a turn", "parentTurnId": "trn_4" })
    );
    assert_eq!(
        serde_json::from_value::<StartTurnRequest>(json!({
            "input": "Branch under a turn",
            "parentTurnId": "trn_4"
        }))
        .expect("decode explicit parent"),
        explicit
    );
    assert!(serde_json::to_value(ParentTurnId::Omitted).is_err());
    assert!(serde_json::from_value::<ParentTurnId>(json!("")).is_err());
}

#[test]
fn request_payloads_use_camel_case_names_and_omit_unset_fields() {
    let steer = SteerTurnRequest {
        expected_turn_id: "trn_1".to_owned(),
        input: "Use bun:sqlite instead".to_owned(),
        client_message_id: Some("msg_2".to_owned()),
        model_id: Some(ModelSelection::provider("opencode-go/deepseek-v4.1-flash")),
        flags: Some(PartialExperimentFlags::selective_verify_only()),
        attachment_ids: None,
    };
    let steer_json = serde_json::to_value(&steer).expect("serialize steer");
    assert_eq!(
        steer_json,
        json!({
            "expectedTurnId": "trn_1",
            "input": "Use bun:sqlite instead",
            "clientMessageId": "msg_2",
            "modelId": "opencode-go/deepseek-v4.1-flash",
            "flags": { "selectiveVerify": true }
        })
    );
    assert_eq!(
        serde_json::from_value::<SteerTurnRequest>(steer_json).expect("decode steer"),
        steer
    );

    assert!(
        serde_json::from_value::<SteerTurnRequest>(json!({ "input": "missing expected turn" }))
            .is_err()
    );
    assert_eq!(
        serde_json::to_value(InterruptTurnRequest::default()).expect("serialize interrupt"),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(InterruptTurnRequest {
            turn_id: Some("trn_1".to_owned())
        })
        .expect("serialize interrupt"),
        json!({ "turnId": "trn_1" })
    );

    assert_eq!(
        serde_json::to_value(UpdateThreadRequest::default()).expect("serialize update"),
        json!({})
    );
    assert_eq!(
        serde_json::to_value(UpdateThreadRequest {
            title: Some("Renamed".to_owned()),
            memory_mode: Some(ThreadMemoryMode::Incognito),
            project_id: NullableField::Null,
        })
        .expect("serialize update"),
        json!({ "title": "Renamed", "memoryMode": "incognito", "projectId": null })
    );
    assert_eq!(
        serde_json::to_value(UpdateThreadRequest {
            project_id: NullableField::Value("proj_1".to_owned()),
            ..UpdateThreadRequest::default()
        })
        .expect("serialize update"),
        json!({ "projectId": "proj_1" })
    );
    assert_eq!(
        serde_json::from_value::<UpdateThreadRequest>(json!({})).expect("decode omitted project"),
        UpdateThreadRequest::default()
    );
    assert_eq!(
        serde_json::from_value::<UpdateThreadRequest>(json!({ "projectId": null }))
            .expect("decode null project"),
        UpdateThreadRequest {
            project_id: NullableField::Null,
            ..UpdateThreadRequest::default()
        }
    );
    assert_eq!(
        serde_json::from_value::<CreateThreadRequest>(json!({
            "title": "Fresh",
            "memoryMode": "full",
            "projectId": "proj_1"
        }))
        .expect("decode create"),
        CreateThreadRequest {
            title: Some("Fresh".to_owned()),
            memory_mode: Some(ThreadMemoryMode::Full),
            project_id: NullableField::Value("proj_1".to_owned()),
        }
    );
    assert_eq!(
        serde_json::to_value(NullableField::Value("x".to_owned())).expect("serialize value"),
        json!("x")
    );
    assert_eq!(
        serde_json::to_value(NullableField::<String>::Null).expect("serialize null"),
        Value::Null
    );
    assert!(serde_json::to_value(NullableField::<String>::Omitted).is_err());
}

#[test]
fn response_dtos_accept_extra_keys_and_nullable_or_missing_optional_fields() {
    let catalog_json = json!({
        "defaultModelId": "opencode-go/deepseek-v4.1-flash",
        "models": [{
            "id": "opencode-go/deepseek-v4.1-flash",
            "provider": "opencode-go",
            "tier": "fast",
            "contextWindow": 128000,
            "effectiveContextBudget": 96000,
            "capabilities": {
                "nativeReasoning": true,
                "strictJsonSchema": false,
                "parallelToolCalls": true,
                "vision": false,
                "futureCapability": "ignored"
            },
            "calibration": {
                "verbosityBias": "balanced",
                "needsExplicitOutlineOnDeep": true,
                "needsCriticOnDeep": false,
                "recommendedTemperature": 0.2,
                "maxToolSchemaDepth": 4,
                "helperMaxOutputTokens": 16384,
                "futureCalibrationKey": 1
            },
            "futureModelKey": true
        }],
        "skills": [{
            "name": "code-debug",
            "description": "Fix code bugs.",
            "futureSkillKey": "ignored"
        }],
        "quota": {
            "provider": "opencode-go",
            "rolling": {
                "status": "ok",
                "percent": 12.5,
                "resetsAt": "2026-12-16T01:00:00.000Z",
                "futureMeterKey": 1
            },
            "weekly": {
                "status": "rate-limited",
                "percent": 100.0,
                "resetsAt": "2026-12-21T00:00:00.000Z"
            },
            "monthly": {
                "status": "ok",
                "percent": 40.0,
                "resetsAt": "2027-01-01T00:00:00.000Z"
            },
            "futureQuotaKey": "ignored"
        },
        "futureCatalogKey": { "nested": true }
    });

    let catalog: ModelCatalog = serde_json::from_value(catalog_json).expect("decode catalog");
    assert_eq!(catalog.default_model_id, "opencode-go/deepseek-v4.1-flash");
    assert_eq!(catalog.models.len(), 1);
    let model = &catalog.models[0];
    assert_eq!(model.id, "opencode-go/deepseek-v4.1-flash");
    assert_eq!(model.provider, "opencode-go");
    assert_eq!(model.tier, Some(ModelTier::Fast));
    assert_eq!(model.context_window, 128_000);
    assert_eq!(model.effective_context_budget, 96_000);
    assert!(model.capabilities.native_reasoning);
    assert_eq!(model.calibration.verbosity_bias, VerbosityBias::Balanced);
    assert_eq!(model.calibration.helper_max_output_tokens, Some(16_384));
    assert_eq!(catalog.skills[0].name, "code-debug");
    let quota = catalog.quota.as_ref().expect("quota");
    assert_eq!(quota.provider, "opencode-go");
    assert_eq!(quota.rolling.status, ProviderUsageMeterStatus::Ok);
    assert_eq!(quota.rolling.percent, 12.5);
    assert_eq!(quota.weekly.status, ProviderUsageMeterStatus::RateLimited);
    assert_eq!(quota.monthly.percent, 40.0);

    let encoded = serde_json::to_value(&catalog).expect("encode catalog");
    assert_eq!(
        serde_json::from_value::<ModelCatalog>(encoded).expect("re-decode catalog"),
        catalog
    );

    let null_quota_catalog: ModelCatalog = serde_json::from_value(json!({
        "defaultModelId": "opencode-go/deepseek-v4.1-flash",
        "models": [],
        "skills": [],
        "quota": null
    }))
    .expect("decode null quota catalog");
    assert!(null_quota_catalog.quota.is_none());

    let summary: ThreadSummary = serde_json::from_value(json!({
        "id": "thr_1",
        "userId": "local",
        "title": "No project",
        "memoryMode": "full",
        "activeLeafTurnId": null,
        "createdAt": "2026-12-16T00:00:00.000Z",
        "updatedAt": "2026-12-16T00:00:00.000Z",
        "futureThreadKey": "ignored"
    }))
    .expect("decode thread summary with extra key");
    assert_eq!(summary.project_id, None);
    assert_eq!(summary.active_leaf_turn_id, None);

    let project: Project = serde_json::from_value(json!({
        "id": "proj_1",
        "userId": "local",
        "name": "Anvil",
        "description": "",
        "customInstructions": "Be concise.",
        "createdAt": "2026-12-16T00:00:00.000Z",
        "updatedAt": "2026-12-16T00:00:00.000Z",
        "futureProjectKey": 42
    }))
    .expect("decode project with extra key");
    assert_eq!(project.custom_instructions, "Be concise.");
}

#[test]
fn missing_required_thread_id_is_rejected() {
    let missing_id = json!({
        "userId": "local",
        "title": "New chat",
        "memoryMode": "full",
        "activeLeafTurnId": null,
        "createdAt": "2026-12-16T00:00:00.000Z",
        "updatedAt": "2026-12-16T00:00:00.000Z"
    });
    let error = serde_json::from_value::<ThreadSummary>(missing_id)
        .expect_err("thread summary without id must fail");
    assert!(
        error.to_string().contains("missing field `id`"),
        "unexpected error: {error}"
    );

    let missing_id_project = json!({
        "userId": "local",
        "name": "Anvil",
        "description": "",
        "customInstructions": "",
        "createdAt": "2026-12-16T00:00:00.000Z",
        "updatedAt": "2026-12-16T00:00:00.000Z"
    });
    assert!(serde_json::from_value::<Project>(missing_id_project).is_err());
}

#[test]
fn route_decisions_flags_and_citations_round_trip_with_wire_spellings() {
    let route = sample_route();
    let route_json = serde_json::to_value(&route).expect("serialize route");
    assert_eq!(
        route_json,
        json!({
            "taskType": "deep_research",
            "effort": "deep",
            "answerShape": "structured_guide",
            "needsWebSearch": true,
            "searchQueries": [
                "bun sqlite performance 2026",
                "drizzle bun sqlite benchmark"
            ],
            "needsCodeSandbox": false,
            "memoryDepth": "full_curated",
            "candidateSkillNames": ["deep-research"],
            "shouldClarify": false
        })
    );
    assert_eq!(
        serde_json::from_value::<RouteDecision>(route_json).expect("decode route"),
        route
    );
    assert!(!route.is_fast_path());
    let fast = RouteDecision {
        task_type: TaskType::QuickFact,
        effort: EffortTier::Instant,
        search_queries: Vec::new(),
        needs_web_search: false,
        needs_code_sandbox: false,
        ..sample_route()
    };
    assert!(fast.is_fast_path());
    assert!(
        !RouteDecision {
            needs_web_search: true,
            ..fast.clone()
        }
        .is_fast_path()
    );
    assert!(
        !RouteDecision {
            needs_code_sandbox: true,
            ..fast
        }
        .is_fast_path()
    );

    assert_eq!(
        serde_json::to_value(TaskType::MathData).expect("serialize task"),
        json!("math_data")
    );
    assert_eq!(
        serde_json::to_value(AnswerShape::ComparisonTable).expect("serialize shape"),
        json!("comparison_table")
    );
    assert_eq!(
        serde_json::to_value(MemoryDepth::ProfileOnly).expect("serialize depth"),
        json!("profile_only")
    );
    assert_eq!(
        serde_json::to_value(EffortTier::Grounded).expect("serialize effort"),
        json!("grounded")
    );

    let flags = ExperimentFlags::default();
    let flags_json = serde_json::to_value(&flags).expect("serialize flags");
    assert_eq!(
        flags_json,
        json!({
            "intentRouter": true,
            "fullPageSearch": true,
            "memoryCuration": true,
            "progressiveSkills": true,
            "codeSandbox": true,
            "selectiveVerify": false,
            "autoModelEscalation": true,
            "agenticTools": true,
            "citationValidation": true
        })
    );
    assert_eq!(
        serde_json::from_value::<ExperimentFlags>(flags_json).expect("decode flags"),
        flags
    );
    let partial_defaults: ExperimentFlags = serde_json::from_value(json!({
        "intentRouter": false,
        "fullPageSearch": false,
        "memoryCuration": false,
        "progressiveSkills": false,
        "codeSandbox": false,
        "selectiveVerify": false,
        "citationValidation": false
    }))
    .expect("decode flags with defaulted fields");
    assert!(partial_defaults.auto_model_escalation);
    assert!(partial_defaults.agentic_tools);

    let partial = PartialExperimentFlags {
        selective_verify: Some(true),
        ..PartialExperimentFlags::default()
    };
    assert_eq!(
        serde_json::to_value(&partial).expect("serialize partial flags"),
        json!({ "selectiveVerify": true })
    );
    assert_eq!(
        serde_json::from_value::<PartialExperimentFlags>(json!({}))
            .expect("decode empty partial flags"),
        PartialExperimentFlags::default()
    );
    assert_eq!(
        serde_json::to_value(RequestPriority::Background).expect("serialize priority"),
        json!("background")
    );

    let citation = MemoryCitation {
        memory_id: "fact_1".to_owned(),
        bucket: MemoryBucket::SavedMemory,
        summary: "Prefers concise answers.".to_owned(),
        confidence: 0.92,
    };
    let citation_json = serde_json::to_value(&citation).expect("serialize citation");
    assert_eq!(
        citation_json,
        json!({
            "memoryId": "fact_1",
            "bucket": "SAVED_MEMORY",
            "summary": "Prefers concise answers.",
            "confidence": 0.92
        })
    );
    assert_eq!(
        serde_json::from_value::<MemoryCitation>(citation_json).expect("decode citation"),
        citation
    );
    assert_eq!(
        serde_json::to_value(MemoryBucket::CustomInstructions).expect("serialize bucket"),
        json!("CUSTOM_INSTRUCTIONS")
    );
    assert_eq!(
        serde_json::to_value(FactBucket::GeneralMemory).expect("serialize fact bucket"),
        json!("GENERAL_MEMORY")
    );
}

#[test]
fn usage_meters_and_summaries_serialize_camel_case_fields() {
    let quota = ProviderQuotaSummary {
        provider: "opencode-go".to_owned(),
        rolling: ProviderUsageMeter {
            status: ProviderUsageMeterStatus::RateLimited,
            percent: 100.0,
            resets_at: "2026-12-16T01:00:00.000Z".to_owned(),
        },
        weekly: ProviderUsageMeter {
            status: ProviderUsageMeterStatus::Ok,
            percent: 25.5,
            resets_at: "2026-12-21T00:00:00.000Z".to_owned(),
        },
        monthly: ProviderUsageMeter {
            status: ProviderUsageMeterStatus::Ok,
            percent: 10.0,
            resets_at: "2027-01-01T00:00:00.000Z".to_owned(),
        },
    };
    let quota_json = serde_json::to_value(&quota).expect("serialize quota");
    assert_eq!(quota_json["rolling"]["status"], "rate-limited");
    assert_eq!(quota_json["rolling"]["percent"], 100.0);
    assert_eq!(
        quota_json["rolling"]["resetsAt"],
        "2026-12-16T01:00:00.000Z"
    );
    assert_eq!(
        serde_json::from_value::<ProviderQuotaSummary>(quota_json).expect("decode quota"),
        quota
    );

    let summary = sample_thread_summary();
    let summary_json = serde_json::to_value(&summary).expect("serialize summary");
    assert_eq!(
        summary_json,
        json!({
            "id": "thr_1",
            "userId": "local",
            "projectId": "proj_1",
            "title": "Wire types",
            "memoryMode": "read_only",
            "activeLeafTurnId": "trn_9",
            "createdAt": "2026-12-16T00:00:00.000Z",
            "updatedAt": "2026-12-16T00:05:00.000Z"
        })
    );

    let skill = SkillSummary {
        name: "code-debug".to_owned(),
        description: "Fix code bugs.".to_owned(),
    };
    assert_eq!(
        serde_json::to_value(&skill).expect("serialize skill"),
        json!({ "name": "code-debug", "description": "Fix code bugs." })
    );

    let profile = ModelProfile {
        id: "github-copilot/gpt-6.1-terra".to_owned(),
        provider: "github-copilot".to_owned(),
        tier: None,
        context_window: 200_000,
        effective_context_budget: 150_000,
        capabilities: ModelCapabilities {
            native_reasoning: true,
            strict_json_schema: true,
            parallel_tool_calls: true,
            vision: true,
        },
        calibration: ModelCalibration {
            verbosity_bias: VerbosityBias::Terse,
            needs_explicit_outline_on_deep: false,
            needs_critic_on_deep: true,
            recommended_temperature: 0.1,
            max_tool_schema_depth: 3,
            helper_max_output_tokens: None,
        },
    };
    let profile_json: Value = serde_json::to_value(&profile).expect("serialize profile");
    assert_eq!(profile_json["id"], "github-copilot/gpt-6.1-terra");
    assert_eq!(profile_json["contextWindow"], 200_000);
    assert_eq!(profile_json["effectiveContextBudget"], 150_000);
    assert!(profile_json.get("tier").is_none());
    assert!(
        profile_json["calibration"]
            .get("helperMaxOutputTokens")
            .is_none()
    );
    assert_eq!(
        serde_json::from_value::<ModelProfile>(profile_json).expect("decode profile"),
        profile
    );
}
