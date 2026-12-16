use std::path::PathBuf;
use std::sync::Arc;

use anvil_client::protocol::api::TurnStatus;
use anvil_client::protocol::events::{
    AgentMessageDeltaEvent, AttemptOutcome, AttemptSubsystem, ItemDisplayRole, ItemEnvelope,
    SourceKind, TurnEvent, TurnItemKind, TurnStage,
};
use anvil_client::protocol::route::{AnswerShape, EffortTier, MemoryDepth, TaskType};
use anvil_desktop::worker::{BackendMsg, BackendPayload, FakeClock, RuntimeState, StreamPacket};
use anvil_desktop::{
    AppState, DEFAULT_FRAME_DURATION_SECS, DEFAULT_TOOL_BATCH_SECS, TurnState, poll,
};
use rune::Tx;

#[derive(Clone)]
struct ScriptedPacket {
    thread_id: String,
    seq: u64,
    event: TurnEvent,
}

impl ScriptedPacket {
    fn packet(&self) -> StreamPacket {
        StreamPacket {
            thread_id: self.thread_id.clone(),
            seq: self.seq,
            event: self.event.clone(),
        }
    }
}

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("turns")
        .join(name)
}

fn load_fixture(name: &str) -> Vec<ScriptedPacket> {
    let path = fixture_path(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read fixture {}: {error}", path.display()));
    let mut ids = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("id: ") {
            let (thread_id, seq) = rest
                .rsplit_once(':')
                .unwrap_or_else(|| panic!("fixture {name} id must be thread:seq, got {rest}"));
            ids.push((
                thread_id.to_owned(),
                seq.parse::<u64>()
                    .unwrap_or_else(|_| panic!("fixture {name} seq must be numeric, got {seq}")),
            ));
        }
    }
    let mut events = Vec::new();
    anvil_client::read_events(text.as_bytes(), |event| events.push(event))
        .unwrap_or_else(|error| panic!("fixture {name} must parse as an SSE stream: {error}"));
    assert_eq!(
        ids.len(),
        events.len(),
        "fixture {name} must have one id per event"
    );
    ids.into_iter()
        .zip(events)
        .map(|((thread_id, seq), event)| ScriptedPacket {
            thread_id,
            seq,
            event,
        })
        .collect()
}

fn harness() -> (Arc<FakeClock>, TurnState) {
    let clock = Arc::new(FakeClock::new(0.0));
    let turns = TurnState::with_clock(clock.clone());
    (clock, turns)
}

fn apply_all(turns: &mut TurnState, packets: &[ScriptedPacket]) {
    for packet in packets {
        assert!(
            turns.apply_packet(&packet.packet()),
            "packet {} on {} must be accepted",
            packet.seq,
            packet.thread_id
        );
    }
}

fn drain_frames(clock: &FakeClock, turns: &mut TurnState, thread_id: &str) -> usize {
    let mut frames = 0;
    while !turns
        .turn(thread_id)
        .expect("live turn exists")
        .final_status_applied()
    {
        frames += 1;
        assert!(
            frames <= 12,
            "turn did not finish draining within 12 frames"
        );
        clock.advance(DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }
    frames
}

fn message_for(state: &AppState, request_id: u64, packet: StreamPacket) -> BackendMsg {
    BackendMsg {
        generation: state.runtime.generation(),
        request_id,
        payload: BackendPayload::StreamPacket(packet),
    }
}

#[test]
fn all_known_events_map_into_one_indexed_live_turn() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("all_events.sse");
    apply_all(&mut turns, &packets);

    let live = turns.turn("thr_full").expect("live turn created");
    assert_eq!(live.thread_id, "thr_full");
    assert_eq!(live.turn_id, "trn_full");
    assert_eq!(live.stream_seq, 27);
    assert_eq!(live.status, TurnStatus::Running);
    assert!(live.completion_received());
    assert!(!live.final_status_applied());

    assert_eq!(live.stage, Some(TurnStage::Searching));
    assert_eq!(live.stage_detail.as_deref(), Some("Looking up sources"));
    assert_eq!(live.client_message_id.as_deref(), Some("msg_full"));
    assert_eq!(
        live.resolved_model_id.as_deref(),
        Some("opencode-go/deepseek-v4.1-flash")
    );
    assert_eq!(
        live.escalated_from_model_id.as_deref(),
        Some("opencode-go/glm-5.3")
    );
    let route = live.route.as_ref().expect("route retained");
    assert_eq!(route.task_type, TaskType::DeepResearch);
    assert_eq!(route.effort, EffortTier::Deep);
    assert_eq!(route.answer_shape, AnswerShape::StructuredGuide);
    assert!(route.needs_web_search);
    assert_eq!(
        route.search_queries,
        vec!["anvil live state", "rune turn events"]
    );
    assert!(!route.needs_code_sandbox);
    assert_eq!(route.memory_depth, MemoryDepth::FullCurated);
    assert_eq!(route.candidate_skill_names, vec!["research-brief"]);
    assert!(!route.should_clarify);

    let item_ids: Vec<&str> = live.items.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(
        item_ids,
        vec!["itm_reason", "itm_answer", "itm_tool", "itm_artifact"]
    );
    let reason = live.item("itm_reason").expect("reasoning item");
    assert_eq!(reason.role, Some(ItemDisplayRole::Work));
    assert_eq!(reason.kind, Some(TurnItemKind::ReasoningSummary));
    assert!(reason.started);
    assert_eq!(
        reason.summaries.get(&0).map(String::as_str),
        Some("First thought. More first.")
    );
    assert_eq!(
        reason.summaries.get(&1).map(String::as_str),
        Some("Second thought.")
    );

    let answer = live.item("itm_answer").expect("answer item");
    assert_eq!(answer.role, Some(ItemDisplayRole::Bubble));
    assert_eq!(answer.kind, Some(TurnItemKind::AgentMessage));
    assert!(answer.started);
    assert!(answer.completed);
    assert_eq!(answer.text, "Final answer");

    let tool = live.item("itm_tool").expect("tool item");
    assert_eq!(tool.kind, Some(TurnItemKind::ToolCall));
    assert_eq!(tool.tool_output, "line 1\nline 2\n");

    let artifact = live.artifact("art_1").expect("artifact indexed by wire ID");
    assert_eq!(artifact.item_id, "itm_artifact");
    assert_eq!(artifact.mime_type, "text/html");
    assert_eq!(artifact.title, "Report");
    assert_eq!(artifact.content, "<!doctype html><p>ok</p>");
    assert!(artifact.complete);
    assert_eq!(artifact.preview(), Some("<!doctype html><p>ok</p>"));

    assert_eq!(live.sources.keys().copied().collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(
        live.source(1).map(|source| source.title.as_str()),
        Some("Example Report")
    );
    assert_eq!(
        live.source(2).map(|source| source.kind),
        Some(SourceKind::Doc)
    );
    assert_eq!(live.memory_citations.len(), 1);
    assert_eq!(live.memory_citations[0].memory_id, "fact_01");
    assert_eq!(live.attempts.len(), 2);
    assert_eq!(live.attempts[0].subsystem, AttemptSubsystem::Memory);
    assert_eq!(live.attempts[0].outcome, AttemptOutcome::Succeeded);
    assert_eq!(live.attempts[0].duration_ms, 12.25);
    assert_eq!(live.attempts[1].subsystem, AttemptSubsystem::Search);
    assert_eq!(live.attempts[1].outcome, AttemptOutcome::Skipped);
    assert!(live.attempts[1].reason.is_none());
    assert_eq!(
        live.followups,
        vec!["Compare with SQLite", "Show the sources"]
    );
    assert!(live.pending_approvals.is_empty());
    assert!(!live.has_pending_approval("apr_all"));

    let frames = drain_frames(&clock, &mut turns, "thr_full");
    assert!((1..=8).contains(&frames));
    let live = turns.turn("thr_full").expect("live turn retained");
    assert_eq!(live.status, TurnStatus::Completed);
    assert!(live.final_status_applied());
    let usage = live.usage.as_ref().expect("usage retained");
    assert_eq!(usage.input_tokens, 120);
    assert_eq!(usage.output_tokens, 340);
    assert_eq!(usage.reasoning_tokens, Some(40));
    assert_eq!(usage.cached_input_tokens, Some(10));
    assert_eq!(usage.total_tokens, 460);
    assert_eq!(usage.cost_usd, Some(0.0125));
    assert!(live.error.is_none());
    assert_eq!(
        live.item("itm_answer").map(|item| item.text.as_str()),
        Some("Final answer with detail.")
    );
    assert_eq!(turns.next_deadline(), None);
}

#[test]
fn interleaved_threads_keep_live_state_on_their_own_thread() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("interleaved.sse");
    apply_all(&mut turns, &packets);

    let alpha = turns.turn("thr_alpha").expect("alpha live turn");
    assert_eq!(alpha.turn_id, "trn_alpha");
    assert_eq!(alpha.stream_seq, 8);
    assert_eq!(alpha.stage, Some(TurnStage::Drafting));
    assert_eq!(
        alpha.source(1).map(|source| source.title.as_str()),
        Some("Alpha Source")
    );
    assert_eq!(
        alpha
            .item("itm_alpha_answer")
            .map(|item| item.text.as_str()),
        Some("Alpha final")
    );
    assert!(alpha.item("itm_beta_answer").is_none());

    let beta = turns.turn("thr_beta").expect("beta live turn");
    assert_eq!(beta.turn_id, "trn_beta");
    assert_eq!(beta.stream_seq, 8);
    assert_eq!(beta.stage, Some(TurnStage::Routing));
    assert_eq!(
        beta.source(1).map(|source| source.title.as_str()),
        Some("Beta Source")
    );
    assert_eq!(
        beta.item("itm_beta_answer").map(|item| item.text.as_str()),
        Some("Beta final")
    );
    assert!(beta.item("itm_alpha_answer").is_none());

    let mut frames = 0;
    while !turns
        .turn("thr_alpha")
        .is_some_and(|live| live.final_status_applied())
        || !turns
            .turn("thr_beta")
            .is_some_and(|live| live.final_status_applied())
    {
        frames += 1;
        assert!(frames <= 12, "interleaved turns must drain");
        clock.advance(DEFAULT_FRAME_DURATION_SECS);
        turns.step();
    }

    let alpha = turns.turn("thr_alpha").expect("alpha live turn");
    assert_eq!(alpha.status, TurnStatus::Completed);
    assert_eq!(
        alpha
            .item("itm_alpha_answer")
            .map(|item| item.text.as_str()),
        Some("Alpha final line")
    );
    assert_eq!(
        alpha.usage.as_ref().map(|usage| usage.total_tokens),
        Some(33)
    );
    let beta = turns.turn("thr_beta").expect("beta live turn");
    assert_eq!(beta.status, TurnStatus::Completed);
    assert_eq!(
        beta.item("itm_beta_answer").map(|item| item.text.as_str()),
        Some("Beta final line")
    );
    assert_eq!(
        beta.usage.as_ref().map(|usage| usage.total_tokens),
        Some(99)
    );
    assert_eq!(turns.next_deadline(), None);
}

#[test]
fn only_scheduled_content_reaches_visible_text() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("streaming.sse");

    for packet in &packets[..3] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    let reason = turns
        .turn("thr_stream")
        .and_then(|live| live.item("itm_stream_reason"))
        .expect("reasoning item");
    assert_eq!(reason.summaries.get(&0).map(String::as_str), Some("Think"));
    assert_eq!(turns.next_deadline(), None, "reasoning is immediate");

    assert!(turns.apply_packet(&packets[3].packet()));
    assert!(turns.apply_packet(&packets[4].packet()));
    let full_prose = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRST";
    let answer = turns
        .turn("thr_stream")
        .and_then(|live| live.item("itm_stream_answer"))
        .expect("answer item");
    assert!(answer.text.is_empty(), "buffered prose is not visible yet");
    assert_eq!(turns.next_deadline(), Some(DEFAULT_FRAME_DURATION_SECS));
    assert!(!turns.step(), "no frame is due at the current clock");

    clock.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(turns.step());
    assert_eq!(
        turns
            .turn("thr_stream")
            .and_then(|live| live.item("itm_stream_answer"))
            .map(|item| item.text.as_str()),
        Some("0123456789abcdefghijkl")
    );
    let mut visible = "0123456789abcdefghijkl".to_owned();
    while visible.len() < full_prose.len() {
        clock.advance(DEFAULT_FRAME_DURATION_SECS);
        turns.step();
        visible = turns
            .turn("thr_stream")
            .and_then(|live| live.item("itm_stream_answer"))
            .map(|item| item.text.clone())
            .expect("answer item");
        assert!(full_prose.starts_with(&visible));
    }
    assert_eq!(visible, full_prose);
    assert_eq!(turns.next_deadline(), None);

    for packet in &packets[5..8] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    let tool_text = |turns: &TurnState| {
        turns
            .turn("thr_stream")
            .and_then(|live| live.item("itm_stream_tool"))
            .map(|item| item.tool_output.clone())
            .expect("tool item")
    };
    assert!(
        tool_text(&turns).is_empty(),
        "tool output waits for its batch"
    );
    let deadline = turns.next_deadline().expect("tool batch deadline");
    assert!((deadline - (clock.now() + DEFAULT_TOOL_BATCH_SECS)).abs() < 1e-9);
    clock.advance(0.049);
    assert!(!turns.step());
    assert!(tool_text(&turns).is_empty());
    clock.advance(0.001);
    assert!(turns.step());
    assert_eq!(tool_text(&turns), "tool one\ntool two\n");

    assert!(turns.apply_packet(&packets[8].packet()));
    assert_eq!(
        turns
            .turn("thr_stream")
            .and_then(|live| live.item("itm_stream_answer"))
            .map(|item| item.text.as_str()),
        Some(full_prose),
        "tail waits for the next prose frame"
    );
    assert!(turns.next_deadline().is_some());
    assert!(turns.set_hidden(true));
    assert!(turns.is_hidden());
    assert_eq!(
        turns
            .turn("thr_stream")
            .and_then(|live| live.item("itm_stream_answer"))
            .map(|item| item.text.as_str()),
        Some(format!("{full_prose} tail").as_str()),
        "hidden mode flushes pending prose through the scheduler"
    );
    assert_eq!(turns.next_deadline(), None);
    assert!(!turns.set_hidden(false));
    assert!(!turns.is_hidden());

    assert!(turns.apply_packet(&packets[9].packet()));
    let live = turns.turn("thr_stream").expect("live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert_eq!(
        live.item("itm_stream_answer")
            .map(|item| item.text.as_str()),
        Some(format!("{full_prose} tail").as_str())
    );
}

#[test]
fn correction_discards_buffered_draft_and_never_shows_it_again() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("correction.sse");
    for packet in &packets[..3] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    let answer_text = |turns: &TurnState| {
        turns
            .turn("thr_correction")
            .and_then(|live| live.item("itm_correction_answer"))
            .map(|item| item.text.clone())
            .expect("answer item")
    };
    assert_eq!(answer_text(&turns), "");
    clock.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(turns.step());
    assert_eq!(answer_text(&turns), "Provisional draft text");

    assert!(turns.apply_packet(&packets[3].packet()));
    assert_eq!(answer_text(&turns), "Corrected answer");
    assert!(!answer_text(&turns).contains("Provisional"));
    assert_eq!(
        turns.next_deadline(),
        None,
        "discarded prose cancels the pending prose frame"
    );
    clock.advance(1.0);
    assert!(!turns.step());
    assert_eq!(answer_text(&turns), "Corrected answer");

    assert!(turns.apply_packet(&packets[4].packet()));
    assert_eq!(answer_text(&turns), "Corrected answer");
    assert!(turns.apply_packet(&packets[5].packet()));
    let mut frames = 0;
    while !turns
        .turn("thr_correction")
        .is_some_and(|live| live.final_status_applied())
    {
        frames += 1;
        assert!(frames <= 12);
        clock.advance(DEFAULT_FRAME_DURATION_SECS);
        turns.step();
        assert!(!answer_text(&turns).contains("Provisional"));
        assert!(!answer_text(&turns).contains("draft"));
    }
    assert_eq!(answer_text(&turns), "Corrected answer after correction");
    let live = turns.turn("thr_correction").expect("live turn");
    assert_eq!(live.status, TurnStatus::Completed);
}

#[test]
fn duplicate_source_ids_are_ignored_and_sources_stay_sorted() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("duplicate_source.sse");
    apply_all(&mut turns, &packets);

    let live = turns.turn("thr_sources").expect("live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert_eq!(live.sources.keys().copied().collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(
        live.source(1).map(|source| source.title.as_str()),
        Some("First source")
    );
    let second = live.source(2).expect("source 2");
    assert_eq!(second.title, "Second source");
    assert_eq!(second.url, "https://example.com/second");
    assert_eq!(live.sources.len(), 2);
    let _ = clock;
}

#[test]
fn unknown_events_are_ignored_without_disturbing_live_state() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("unknown_event.sse");
    assert!(turns.apply_packet(&packets[0].packet()));
    let unknown = &packets[1];
    assert!(matches!(&unknown.event, TurnEvent::Unknown(_)));
    assert!(
        !turns.apply_packet(&unknown.packet()),
        "unknown events do not mutate live state"
    );
    let live = turns.turn("thr_unknown").expect("live turn");
    assert_eq!(live.turn_id, "trn_unknown");
    assert_eq!(live.stream_seq, 1);
    assert!(live.items.is_empty());

    for packet in &packets[2..] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    let frames = drain_frames(&clock, &mut turns, "thr_unknown");
    assert!(frames <= 8);
    let live = turns.turn("thr_unknown").expect("live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert_eq!(
        live.item("itm_unknown_answer")
            .map(|item| item.text.as_str()),
        Some("Known text")
    );
    match &unknown.event {
        TurnEvent::Unknown(unknown) => {
            assert_eq!(unknown.event_type, "future/progress");
            assert_eq!(
                unknown.raw.get("type").and_then(|value| value.as_str()),
                Some("future/progress")
            );
            assert_eq!(
                unknown.raw.get("percent").and_then(|value| value.as_u64()),
                Some(42)
            );
        }
        _ => unreachable!("fixture must keep unknown event raw"),
    }
}

#[test]
fn completion_waits_for_drain_and_applies_exactly_one_final_status() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("completion.sse");
    for packet in &packets[..4] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    assert_eq!(
        turns.turn("thr_completion").unwrap().status,
        TurnStatus::Running
    );
    assert!(turns.apply_packet(&packets[4].packet()));
    let live = turns.turn("thr_completion").expect("live turn");
    assert_eq!(live.status, TurnStatus::Running);
    assert!(live.completion_received());
    assert!(!live.final_status_applied());
    assert_eq!(
        live.item("itm_completion_answer")
            .map(|item| item.text.as_str()),
        Some("")
    );

    let frames = drain_frames(&clock, &mut turns, "thr_completion");
    assert!(
        frames <= 8,
        "completion drains within eight frames, got {frames}"
    );
    let live = turns.turn("thr_completion").expect("live turn");
    let expected = "Completion answer keeps draining prose across multiple frames so the final status waits before it is applied exactly once.";
    assert_eq!(live.status, TurnStatus::Completed);
    assert!(live.final_status_applied());
    assert_eq!(
        live.item("itm_completion_answer")
            .map(|item| item.text.as_str()),
        Some(expected)
    );
    let usage = live.usage.as_ref().expect("usage retained");
    assert_eq!(usage.total_tokens, 460);
    assert_eq!(usage.cost_usd, Some(0.0125));
    assert!(live.error.is_none());
    assert_eq!(turns.next_deadline(), None);

    let duplicate = &packets[5];
    assert!(!turns.apply_packet(&duplicate.packet()));
    let live = turns.turn("thr_completion").expect("live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert_eq!(
        live.usage.as_ref().map(|usage| usage.total_tokens),
        Some(460)
    );
    assert!(live.error.is_none());

    let late = &packets[6];
    assert!(!turns.apply_packet(&late.packet()));
    clock.advance(DEFAULT_FRAME_DURATION_SECS * 10.0);
    assert!(!turns.step());
    let live = turns.turn("thr_completion").expect("live turn");
    assert_eq!(
        live.item("itm_completion_answer")
            .map(|item| item.text.as_str()),
        Some(expected)
    );
    assert!(!expected.contains("Late ignored"));
}

#[test]
fn failure_applies_terminal_error_status_after_drain() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("failure.sse");
    for packet in &packets[..3] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    assert!(turns.apply_packet(&packets[3].packet()));
    let live = turns.turn("thr_failure").expect("live turn");
    assert_eq!(live.status, TurnStatus::Running);
    assert!(live.completion_received());
    let frames = drain_frames(&clock, &mut turns, "thr_failure");
    assert!(frames <= 8);
    let live = turns.turn("thr_failure").expect("live turn");
    assert_eq!(live.status, TurnStatus::Failed);
    let error = live.error.as_ref().expect("failure error retained");
    assert_eq!(error.code, "provider_error");
    assert_eq!(error.message, "The model provider returned an error.");
    assert!(error.retryable);
    assert!(live.usage.is_none());
    assert_eq!(
        live.item("itm_failure_answer")
            .map(|item| item.text.as_str()),
        Some("Partial failure answer")
    );
    assert!(live.pending_approvals.is_empty());
}

#[test]
fn interruption_applies_terminal_status_and_usage_after_drain() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("interruption.sse");
    for packet in &packets[..3] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    assert!(turns.apply_packet(&packets[3].packet()));
    let live = turns.turn("thr_interrupt").expect("live turn");
    assert_eq!(live.status, TurnStatus::Running);
    let frames = drain_frames(&clock, &mut turns, "thr_interrupt");
    assert!(frames <= 8);
    let live = turns.turn("thr_interrupt").expect("live turn");
    assert_eq!(live.status, TurnStatus::Interrupted);
    let usage = live.usage.as_ref().expect("interrupted usage retained");
    assert_eq!(usage.input_tokens, 10);
    assert_eq!(usage.output_tokens, 4);
    assert_eq!(usage.total_tokens, 14);
    assert!(live.error.is_none());
    assert_eq!(
        live.item("itm_interrupt_answer")
            .map(|item| item.text.as_str()),
        Some("Interrupted answer")
    );
    assert_eq!(turns.next_deadline(), None);
}

#[test]
fn approvals_are_indexed_resolved_and_tracked_while_hidden() {
    let (clock, mut turns) = harness();
    turns.set_hidden(true);
    assert!(turns.is_hidden());
    let packets = load_fixture("approval_resolution.sse");
    for packet in &packets[..5] {
        assert!(turns.apply_packet(&packet.packet()));
    }
    let live = turns.turn("thr_approval").expect("live turn");
    let ids: Vec<&str> = live
        .pending_approvals
        .iter()
        .map(|approval| approval.approval_id.as_str())
        .collect();
    assert_eq!(ids, vec!["apr_first", "apr_second"]);
    let first = live
        .pending_approval("apr_first")
        .expect("duplicate approval keeps first entry");
    assert_eq!(first.item_id, "itm_approval_tool");
    assert_eq!(first.server, "filesystem");
    assert_eq!(first.tool_name, "write_file");
    assert_eq!(first.args_preview, "{\"path\":\"notes.md\"}");
    assert_eq!(first.reason, "Writes outside the workspace");
    let second = live
        .pending_approval("apr_second")
        .expect("second approval");
    assert_eq!(second.server, "shell");
    assert_eq!(second.tool_name, "run");
    assert!(turns.has_pending_approvals("thr_approval"));
    assert!(live.item("itm_approval_tool").is_some());

    assert!(turns.apply_packet(&packets[5].packet()));
    let live = turns.turn("thr_approval").expect("live turn");
    assert_eq!(live.pending_approvals.len(), 1);
    assert!(!live.has_pending_approval("apr_first"));
    assert!(live.has_pending_approval("apr_second"));
    assert!(turns.has_pending_approvals("thr_approval"));

    assert!(turns.apply_packet(&packets[6].packet()));
    let live = turns.turn("thr_approval").expect("live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert!(live.pending_approvals.is_empty());
    assert!(!turns.has_pending_approvals("thr_approval"));
    assert_eq!(turns.next_deadline(), None);
    let _ = clock;
}

#[test]
fn obsolete_packets_and_foreign_turns_are_ignored() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("interleaved.sse");
    let alpha_started = &packets[0];
    let alpha_item = &packets[2];
    let alpha_delta = &packets[4];
    assert_eq!(alpha_started.thread_id, "thr_alpha");
    assert!(turns.apply_packet(&alpha_started.packet()));
    assert!(turns.apply_packet(&alpha_item.packet()));
    assert!(turns.apply_packet(&alpha_delta.packet()));
    assert_eq!(turns.turn("thr_alpha").map(|live| live.stream_seq), Some(3));

    let stale = StreamPacket {
        thread_id: "thr_alpha".to_owned(),
        seq: 3,
        event: alpha_delta.event.clone(),
    };
    assert!(
        !turns.apply_packet(&stale),
        "duplicate sequence is obsolete"
    );
    assert_eq!(turns.turn("thr_alpha").map(|live| live.stream_seq), Some(3));

    clock.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(turns.step());
    assert_eq!(
        turns
            .turn("thr_alpha")
            .and_then(|live| live.item("itm_alpha_answer"))
            .map(|item| item.text.as_str()),
        Some("Alpha provisional")
    );

    let beta_delta = packets
        .iter()
        .find(|packet| packet.thread_id == "thr_beta" && packet.seq == 3)
        .expect("beta delta fixture packet");
    let mismatched = StreamPacket {
        thread_id: "thr_alpha".to_owned(),
        seq: 4,
        event: beta_delta.event.clone(),
    };
    assert!(
        !turns.apply_packet(&mismatched),
        "event thread mismatch is ignored"
    );
    assert!(turns.turn("thr_beta").is_none());

    let foreign_turn = TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: ItemEnvelope {
            thread_id: "thr_alpha".to_owned(),
            turn_id: "trn_foreign".to_owned(),
            item_id: "itm_alpha_answer".to_owned(),
        },
        delta: " foreign".to_owned(),
    });
    let foreign_packet = StreamPacket {
        thread_id: "thr_alpha".to_owned(),
        seq: 5,
        event: foreign_turn,
    };
    assert!(
        !turns.apply_packet(&foreign_packet),
        "foreign active turn is ignored"
    );
    let live = turns.turn("thr_alpha").expect("alpha live turn");
    assert_eq!(live.turn_id, "trn_alpha");
    assert_eq!(live.stream_seq, 3);
    assert_eq!(
        live.item("itm_alpha_answer").map(|item| item.text.as_str()),
        Some("Alpha provisional")
    );

    let alpha_completed = packets
        .iter()
        .find(|packet| packet.thread_id == "thr_alpha" && packet.seq == 8)
        .expect("alpha completion fixture packet");
    assert!(turns.apply_packet(&alpha_completed.packet()));
    let live = turns.turn("thr_alpha").expect("alpha live turn");
    assert_eq!(live.status, TurnStatus::Completed);

    let late = StreamPacket {
        thread_id: "thr_alpha".to_owned(),
        seq: 9,
        event: TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
            envelope: ItemEnvelope {
                thread_id: "thr_alpha".to_owned(),
                turn_id: "trn_alpha".to_owned(),
                item_id: "itm_alpha_answer".to_owned(),
            },
            delta: " late".to_owned(),
        }),
    };
    assert!(
        !turns.apply_packet(&late),
        "events after terminal completion are ignored"
    );
    clock.advance(DEFAULT_FRAME_DURATION_SECS * 5.0);
    assert!(!turns.step());
    assert_eq!(
        turns
            .turn("thr_alpha")
            .and_then(|live| live.item("itm_alpha_answer"))
            .map(|item| item.text.as_str()),
        Some("Alpha provisional")
    );
}

#[test]
fn app_state_tracks_hidden_thread_approvals_and_poll_advances_live_turns() {
    let fake = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_clock(fake.clone());
    assert_eq!(runtime.connect("http://127.0.0.1:3001").unwrap(), 1);
    let mut state = AppState::with_runtime(runtime);
    state.selected_thread_id = Some("thread-visible".to_owned());
    let request = state
        .runtime
        .reserve_request()
        .expect("reserve stream request");

    let approval_packets = load_fixture("approval_resolution.sse");
    for packet in &approval_packets[..6] {
        let message = message_for(&state, request, packet.packet());
        assert!(
            state.apply(message),
            "approval packet {} applied",
            packet.seq
        );
    }
    assert_eq!(
        state.selected_thread_id.as_deref(),
        Some("thread-visible"),
        "background thread state does not change selection"
    );
    assert!(state.running_thread_ids.contains("thr_approval"));
    assert!(state.awaiting_approval_thread_ids.contains("thr_approval"));
    let live = state
        .turn_state
        .turn("thr_approval")
        .expect("hidden thread live turn");
    assert_eq!(live.pending_approvals.len(), 1);
    assert_eq!(live.pending_approvals[0].approval_id, "apr_second");

    let completion_message = message_for(&state, request, approval_packets[6].packet());
    assert!(state.apply(completion_message));
    let live = state
        .turn_state
        .turn("thr_approval")
        .expect("hidden thread live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert!(live.pending_approvals.is_empty());
    assert!(!state.awaiting_approval_thread_ids.contains("thr_approval"));
    assert!(!state.running_thread_ids.contains("thr_approval"));

    let completion_packets = load_fixture("completion.sse");
    for packet in &completion_packets[..5] {
        let message = message_for(&state, request, packet.packet());
        assert!(
            state.apply(message),
            "completion packet {} applied",
            packet.seq
        );
    }
    let live = state
        .turn_state
        .turn("thr_completion")
        .expect("completion live turn");
    assert_eq!(live.status, TurnStatus::Running);
    assert!(state.running_thread_ids.contains("thr_completion"));
    assert_eq!(
        state.turn_state.next_deadline(),
        Some(DEFAULT_FRAME_DURATION_SECS)
    );

    let mut frames = 0;
    while !state
        .turn_state
        .turn("thr_completion")
        .is_some_and(|live| live.final_status_applied())
    {
        frames += 1;
        assert!(frames <= 12, "app poll must drain prose in bounded frames");
        fake.advance(DEFAULT_FRAME_DURATION_SECS);
        let mut tx = Tx::default();
        assert!(poll(&mut state, fake.now(), &mut tx));
    }
    let live = state
        .turn_state
        .turn("thr_completion")
        .expect("completion live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert_eq!(
        live.item("itm_completion_answer")
            .map(|item| item.text.as_str()),
        Some(
            "Completion answer keeps draining prose across multiple frames so the final status waits before it is applied exactly once."
        )
    );
    assert!(!state.running_thread_ids.contains("thr_completion"));
    assert_eq!(state.turn_state.next_deadline(), None);
    let mut tx = Tx::default();
    assert!(!poll(&mut state, fake.now(), &mut tx));
    assert!(!state.awaiting_approval_thread_ids.contains("thr_approval"));
}

#[test]
fn fail_stream_flushes_buffered_prose_and_tool_output_before_failing() {
    let (_clock, mut turns) = harness();
    let packets = load_fixture("all_events.sse");
    for seq in [4u64, 8, 9, 10] {
        let packet = packets
            .iter()
            .find(|packet| packet.seq == seq)
            .expect("fixture packet");
        assert!(turns.apply_packet(&packet.packet()));
    }
    let delta = TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: ItemEnvelope {
            thread_id: "thr_full".to_owned(),
            turn_id: "trn_full".to_owned(),
            item_id: "itm_answer".to_owned(),
        },
        delta: "buffered prose".to_owned(),
    });
    assert!(turns.apply_event("thr_full", 11, &delta));
    let live = turns.turn("thr_full").expect("live turn");
    assert_eq!(
        live.item("itm_answer").map(|item| item.text.as_str()),
        Some(""),
        "prose must still be queued before failure"
    );
    assert_eq!(
        live.item("itm_tool").map(|item| item.tool_output.as_str()),
        Some(""),
        "tool output must still be batched before failure"
    );

    assert!(turns.fail_stream("thr_full", "stream EOF"));
    let live = turns.turn("thr_full").expect("failed live turn");
    assert_eq!(live.status, TurnStatus::Failed);
    assert!(live.final_status_applied());
    assert_eq!(
        live.item("itm_answer").map(|item| item.text.as_str()),
        Some("buffered prose")
    );
    assert_eq!(
        live.item("itm_tool").map(|item| item.tool_output.as_str()),
        Some("line 1\nline 2\n")
    );
    assert_eq!(
        live.error.as_ref().map(|error| error.message.as_str()),
        Some("stream EOF")
    );
}

#[test]
fn fail_stream_before_first_event_and_after_valid_completion_behave_distinctly() {
    let (clock, mut turns) = harness();
    assert!(turns.accept_turn(
        "thr-pending",
        "Submitted prompt",
        "opencode-go/deepseek-v4.1-flash"
    ));
    assert!(turns.fail_stream("thr-pending", "EOF before first event"));
    assert!(turns.pending_turn("thr-pending").is_none());
    assert!(turns.turn("thr-pending").is_none());

    let packets = load_fixture("completion.sse");
    for packet in &packets[..5] {
        assert!(
            turns.apply_packet(&packet.packet()),
            "completion fixture packet {} must apply",
            packet.seq
        );
    }
    let live = turns.turn("thr_completion").expect("completion live turn");
    assert!(live.completion_received());
    assert!(!live.final_status_applied());
    assert!(
        !turns.fail_stream("thr_completion", "late transport error"),
        "a transport error after valid completion must not change the outcome"
    );
    let frames = drain_frames(&clock, &mut turns, "thr_completion");
    assert!(
        frames <= 8,
        "completion must drain in bounded frames: {frames}"
    );
    let live = turns.turn("thr_completion").expect("completed live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert!(live.error.is_none());
    assert_eq!(
        live.item("itm_completion_answer")
            .map(|item| item.text.as_str()),
        Some(
            "Completion answer keeps draining prose across multiple frames so the final status waits before it is applied exactly once."
        )
    );
}

#[test]
fn unfinished_artifacts_stay_non_previewable_until_their_own_item_completes() {
    let (clock, mut turns) = harness();
    let packets = load_fixture("all_events.sse");
    for packet in packets.iter().filter(|packet| packet.seq <= 13) {
        assert!(turns.apply_packet(&packet.packet()));
    }
    let live = turns.turn("thr_full").expect("live turn");
    let partial = live.artifact("art_1").expect("partial artifact");
    assert!(!partial.complete);
    assert_eq!(partial.preview(), None);
    assert_eq!(partial.content, "<!doctype html><p>ok</p>");

    let completion = packets
        .iter()
        .find(|packet| packet.seq == 27)
        .expect("completion packet");
    assert!(turns.apply_packet(&completion.packet()));
    drain_frames(&clock, &mut turns, "thr_full");
    let live = turns.turn("thr_full").expect("completed live turn");
    assert_eq!(live.status, TurnStatus::Completed);
    assert!(
        !live.artifact("art_1").expect("artifact").complete,
        "turn completion without item completion must not make an artifact previewable"
    );

    let (clock2, mut turns2) = harness();
    for packet in packets.iter().filter(|packet| packet.seq <= 14) {
        assert!(turns2.apply_packet(&packet.packet()));
    }
    let live = turns2.turn("thr_full").expect("live turn");
    assert!(live.artifact("art_1").expect("artifact").complete);
    assert_eq!(
        live.artifact("art_1")
            .and_then(|artifact| artifact.preview()),
        Some("<!doctype html><p>ok</p>")
    );

    let (_clock3, mut turns3) = harness();
    for packet in packets
        .iter()
        .filter(|packet| matches!(packet.seq, 1 | 11 | 12))
    {
        assert!(turns3.apply_packet(&packet.packet()));
    }
    assert!(turns3.fail_stream("thr_full", "truncated before artifact item completed"));
    let live = turns3.turn("thr_full").expect("failed live turn");
    assert_eq!(live.status, TurnStatus::Failed);
    assert!(
        !live.artifact("art_1").expect("artifact").complete,
        "failed streams must preserve partial artifact content without making it previewable"
    );
    assert_eq!(
        live.artifact("art_1")
            .and_then(|artifact| artifact.preview()),
        None
    );
    let _ = clock2;
}
