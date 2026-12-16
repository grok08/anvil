use std::collections::VecDeque;
use std::io::{self, Cursor, Read};

use anvil_client::protocol::events::{TurnCompletionStatus, TurnEvent, TurnStage};
use anvil_client::sse::{SseError, read_events};
use serde_json::{Value, json};

fn delta(text: &str) -> Value {
    json!({
        "type": "item/agentMessage/delta",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "itemId": "itm_01",
        "delta": text
    })
}

fn replace(text: &str) -> Value {
    json!({
        "type": "item/agentMessage/replace",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "itemId": "itm_01",
        "text": text
    })
}

fn stage(stage: &str) -> Value {
    json!({
        "type": "turn/stage",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "stage": stage
    })
}

fn item_completed() -> Value {
    json!({
        "type": "item/completed",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "itemId": "itm_01"
    })
}

fn turn_completed(status: &str) -> Value {
    json!({
        "type": "turn/completed",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "status": status
    })
}

fn record_with(value: &Value, eol: &str) -> String {
    format!("event: turn-event{eol}data: {value}{eol}{eol}")
}

fn run(input: &str) -> (Result<usize, SseError>, Vec<TurnEvent>) {
    let mut events = Vec::new();
    let result = read_events(Cursor::new(input.as_bytes()), |event| {
        events.push(event);
    });
    (result, events)
}

struct ChunkedReader {
    chunks: VecDeque<Vec<u8>>,
}

impl ChunkedReader {
    fn new(chunks: Vec<Vec<u8>>) -> Self {
        Self {
            chunks: chunks.into(),
        }
    }

    fn fixed(input: &[u8], size: usize) -> Self {
        Self::new(input.chunks(size).map(<[u8]>::to_vec).collect())
    }
}

impl Read for ChunkedReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let Some(front) = self.chunks.front_mut() else {
            return Ok(0);
        };
        let count = front.len().min(out.len());
        out[..count].copy_from_slice(&front[..count]);
        front.drain(..count);
        if front.is_empty() {
            self.chunks.pop_front();
        }
        Ok(count)
    }
}

fn run_reader<R: Read>(reader: R) -> (Result<usize, SseError>, Vec<TurnEvent>) {
    let mut events = Vec::new();
    let result = read_events(reader, |event| events.push(event));
    (result, events)
}

fn run_chunks(chunks: Vec<Vec<u8>>) -> (Result<usize, SseError>, Vec<TurnEvent>) {
    run_reader(ChunkedReader::new(chunks))
}

struct ErrorAfterReader {
    data: Vec<u8>,
    position: usize,
}

impl Read for ErrorAfterReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position < self.data.len() {
            let count = out.len().min(self.data.len() - self.position);
            out[..count].copy_from_slice(&self.data[self.position..self.position + count]);
            self.position += count;
            return Ok(count);
        }
        Err(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "simulated read failure",
        ))
    }
}

struct InterruptOnceReader {
    inner: Cursor<Vec<u8>>,
    interrupted: bool,
}

impl Read for InterruptOnceReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "simulated interruption",
            ));
        }
        self.inner.read(out)
    }
}

#[test]
fn stage_then_completion_without_started_emits_in_order() {
    let stream = format!(
        "{}{}",
        record_with(&stage("routing"), "\n"),
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 2);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        TurnEvent::TurnStage(event) if event.stage == TurnStage::Routing
    ));
    assert!(matches!(
        &events[1],
        TurnEvent::TurnCompleted(event) if event.status == TurnCompletionStatus::Completed
    ));
}

#[test]
fn heartbeat_comments_are_ignored_between_and_after_events() {
    let stream = format!(
        ": keep-alive\n\nevent: turn-event\ndata: {}\n\n: keep-alive\r\n\r\n: heartbeat with text\n\n{}: trailing comment after completion\n\n",
        delta("hello"),
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 2);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "hello"
    ));
    assert!(matches!(&events[1], TurnEvent::TurnCompleted(_)));
}

#[test]
fn empty_replacement_is_emitted_without_error() {
    let stream = format!(
        "{}{}",
        record_with(&replace(""), "\n"),
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 2);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageReplace(event) if event.text.is_empty()
    ));
    assert!(matches!(&events[1], TurnEvent::TurnCompleted(_)));
}

#[test]
fn supports_lf_crlf_and_mixed_line_endings() {
    let stream = format!(
        "{}{}{}{}",
        record_with(&stage("searching"), "\r\n"),
        record_with(&delta("mixed"), "\n"),
        record_with(&item_completed(), "\r\n"),
        record_with(&turn_completed("interrupted"), "\r\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 4);
    assert_eq!(events.len(), 4);
    assert!(matches!(
        &events[0],
        TurnEvent::TurnStage(event) if event.stage == TurnStage::Searching
    ));
    assert!(matches!(
        &events[1],
        TurnEvent::AgentMessageDelta(event) if event.delta == "mixed"
    ));
    assert!(matches!(&events[2], TurnEvent::ItemCompleted(_)));
    assert!(matches!(
        &events[3],
        TurnEvent::TurnCompleted(event) if event.status == TurnCompletionStatus::Interrupted
    ));
}

#[test]
fn mixed_chunks_split_lines_crlf_and_contain_multiple_events_per_read() {
    let first = record_with(&delta("one"), "\r\n");
    let second = record_with(&delta("two"), "\n");
    let done = record_with(&turn_completed("completed"), "\r\n");
    let first_bytes = first.as_bytes();
    let first_crlf = first_bytes
        .windows(2)
        .position(|window| window == b"\r\n")
        .expect("first record has CRLF");

    let mut chunks = Vec::new();
    // End the chunk between the CR and LF of the first CRLF pair.
    chunks.push(first_bytes[..first_crlf + 1].to_vec());
    // Continue through part of the unterminated data line.
    let second_end = first_crlf + 21;
    chunks.push(first_bytes[first_crlf + 1..second_end].to_vec());
    // This read finishes the first record and contains the whole second record.
    let mut third = first_bytes[second_end..].to_vec();
    third.extend_from_slice(second.as_bytes());
    chunks.push(third);
    // Split the completion record into small fragments.
    for piece in done.as_bytes().chunks(3) {
        chunks.push(piece.to_vec());
    }

    let (result, events) = run_chunks(chunks);

    assert_eq!(result.expect("stream must complete"), 3);
    assert_eq!(events.len(), 3);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "one"
    ));
    assert!(matches!(
        &events[1],
        TurnEvent::AgentMessageDelta(event) if event.delta == "two"
    ));
    assert!(matches!(&events[2], TurnEvent::TurnCompleted(_)));
}

#[test]
fn multiple_events_in_one_read_are_emitted_in_order() {
    let stream = format!(
        "{}{}{}{}",
        record_with(&delta("a"), "\n"),
        record_with(&delta("b"), "\n"),
        record_with(&delta("c"), "\n"),
        record_with(&turn_completed("completed"), "\n")
    );
    assert!(stream.len() < 8192);
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 4);
    let deltas: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            TurnEvent::AgentMessageDelta(delta) => Some(delta.delta.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(deltas, ["a", "b", "c"]);
    assert!(matches!(&events[3], TurnEvent::TurnCompleted(_)));
}

#[test]
fn split_utf8_scalar_across_chunks_is_decoded() {
    let text = "café — 日本語 🚀 λ";
    let stream = format!(
        ": café 🚀 keep-alive\n\n{}{}",
        record_with(&delta(text), "\n"),
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run_reader(ChunkedReader::fixed(stream.as_bytes(), 1));

    assert_eq!(result.expect("stream must complete"), 2);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == text
    ));
    assert!(matches!(&events[1], TurnEvent::TurnCompleted(_)));
}

#[test]
fn joins_multiline_data_with_newlines_and_ignores_comments_within_record() {
    let stream = format!(
        "event: turn-event\ndata: {{\"type\":\"item/agentMessage/delta\",\n: comment inside record\ndata: \"threadId\":\"thr_01\",\ndata: \"turnId\":\"trn_01\",\ndata: \"itemId\":\"itm_01\",\ndata: \"delta\":\"line one\\nline two\"}}\n\n{}",
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 2);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "line one\nline two"
    ));
    assert!(matches!(&events[1], TurnEvent::TurnCompleted(_)));

    let malformed = "data: first line\ndata: second line\n\n";
    let (result, events) = run(malformed);
    assert!(events.is_empty());
    match result {
        Err(SseError::Parse { record, data, .. }) => {
            assert_eq!(data, "first line\nsecond line");
            assert_eq!(record, "data: first line\ndata: second line");
        }
        other => panic!("expected parse error, got {other:?}"),
    }
}

#[test]
fn unknown_event_tags_are_preserved_between_valid_deltas() {
    let unknown_raw = json!({
        "type": "tool/progress",
        "threadId": "thr_01",
        "turnId": "trn_01",
        "percent": 42
    });
    let stream = format!(
        "{}{}{}{}",
        record_with(&delta("before"), "\n"),
        record_with(&unknown_raw, "\n"),
        record_with(&delta("after"), "\n"),
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(result.expect("stream must complete"), 4);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "before"
    ));
    match &events[1] {
        TurnEvent::Unknown(unknown) => {
            assert_eq!(unknown.event_type, "tool/progress");
            assert_eq!(unknown.raw, unknown_raw);
        }
        other => panic!("expected unknown event, got {other:?}"),
    }
    assert!(matches!(
        &events[2],
        TurnEvent::AgentMessageDelta(event) if event.delta == "after"
    ));
    assert!(matches!(&events[3], TurnEvent::TurnCompleted(_)));
}

#[test]
fn invalid_json_reports_the_record_and_stops_emitting() {
    let stream = format!(
        "{}{}{}",
        record_with(&delta("ok"), "\n"),
        "event: turn-event\ndata: {not json}\n\n",
        record_with(&turn_completed("completed"), "\n")
    );
    let (result, events) = run(&stream);

    assert_eq!(events.len(), 1);
    match result {
        Err(SseError::Parse {
            record,
            data,
            source,
        }) => {
            assert_eq!(record, "event: turn-event\ndata: {not json}");
            assert_eq!(data, "{not json}");
            assert!(!source.to_string().is_empty());
        }
        other => panic!("expected parse error, got {other:?}"),
    }

    let malformed_known = format!(
        "data: {}\n\n",
        json!({
            "type": "turn/completed",
            "threadId": "thr_01",
            "turnId": "trn_01",
            "status": "teleporting"
        })
    );
    let (result, events) = run(&malformed_known);
    assert!(events.is_empty());
    match result {
        Err(SseError::Parse { record, source, .. }) => {
            assert!(record.contains("teleporting"));
            assert!(
                source
                    .to_string()
                    .contains("invalid `turn/completed` event")
            );
        }
        other => panic!("expected parse error, got {other:?}"),
    }
}

#[test]
fn final_data_without_blank_line_is_flushed_at_eof() {
    for suffix in ["", "\n", "\r\n"] {
        let stream = format!(
            "{}data: {}{suffix}",
            record_with(&delta("last"), "\n"),
            turn_completed("completed")
        );
        let (result, events) = run(&stream);

        assert_eq!(
            result.expect("final record must flush"),
            2,
            "suffix {suffix:?}"
        );
        assert_eq!(events.len(), 2, "suffix {suffix:?}");
        assert!(matches!(
            &events[0],
            TurnEvent::AgentMessageDelta(event) if event.delta == "last"
        ));
        assert!(matches!(&events[1], TurnEvent::TurnCompleted(_)));
    }

    let unfinalized = format!("data: {}", delta("still flushed"));
    let (result, events) = run(&unfinalized);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "still flushed"
    ));
    match result {
        Err(SseError::Truncated { events }) => assert_eq!(events, 1),
        other => panic!("expected truncated error, got {other:?}"),
    }
}

#[test]
fn premature_eof_is_truncated_independently_of_item_completion() {
    let stream = format!(
        "{}{}",
        record_with(&delta("partial"), "\n"),
        record_with(&item_completed(), "\n")
    );
    let (result, events) = run(&stream);
    assert_eq!(events.len(), 2);
    assert!(matches!(events[0], TurnEvent::AgentMessageDelta(_)));
    assert!(matches!(
        events[1],
        TurnEvent::ItemCompleted(ref event)
            if event.envelope.item_id == "itm_01"
    ));
    match result {
        Err(SseError::Truncated { events }) => assert_eq!(events, 2),
        other => panic!("expected truncated error, got {other:?}"),
    }

    let only_stage = record_with(&stage("drafting"), "\n");
    let (result, events) = run(&only_stage);
    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        TurnEvent::TurnStage(event) if event.stage == TurnStage::Drafting
    ));
    match result {
        Err(SseError::Truncated { events }) => assert_eq!(events, 1),
        other => panic!("expected truncated error, got {other:?}"),
    }

    let comments_only = ": keep-alive\n\n: another\n\n";
    let (result, events) = run(comments_only);
    assert!(events.is_empty());
    match result {
        Err(SseError::Truncated { events }) => assert_eq!(events, 0),
        other => panic!("expected truncated error, got {other:?}"),
    }
}

#[test]
fn read_errors_are_propagated_after_complete_records_were_emitted() {
    let stream = format!(
        "{}data: {{\"type\":\"item/agentMessage/delta\",",
        record_with(&delta("before error"), "\n")
    );
    let reader = ErrorAfterReader {
        data: stream.into_bytes(),
        position: 0,
    };
    let mut events = Vec::new();
    let error =
        read_events(reader, |event| events.push(event)).expect_err("read failure must propagate");

    assert_eq!(events.len(), 1);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "before error"
    ));
    match &error {
        SseError::Io(io_error) => {
            assert_eq!(io_error.kind(), io::ErrorKind::ConnectionReset);
        }
        other => panic!("expected io error, got {other:?}"),
    }
    assert!(std::error::Error::source(&error).is_some());
    assert!(error.to_string().contains("simulated read failure"));
}

#[test]
fn interrupted_reads_are_retried() {
    let stream = format!(
        "{}{}",
        record_with(&delta("retried"), "\n"),
        record_with(&turn_completed("completed"), "\n")
    );
    let reader = InterruptOnceReader {
        inner: Cursor::new(stream.into_bytes()),
        interrupted: false,
    };
    let mut events = Vec::new();
    let count = read_events(reader, |event| events.push(event)).expect("interrupted read retries");

    assert_eq!(count, 2);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        TurnEvent::AgentMessageDelta(event) if event.delta == "retried"
    ));
    assert!(matches!(&events[1], TurnEvent::TurnCompleted(_)));
}

#[test]
fn diagnostics_do_not_print_message_content() {
    let (result, _) = run(
        "data: {\"type\":\"turn/stage\",\"stage\":\"private-value\",\"threadId\":\"t\",\"turnId\":\"u\"}\n\n",
    );
    let error = result.unwrap_err();
    assert!(!format!("{error} {error:?}").contains("private-value"));
    assert!(matches!(error, SseError::Parse { data, .. } if data.contains("private-value")));
}

#[test]
fn invalid_utf8_reports_the_record() {
    let bytes = b"data: \xff\xfe\n\n".to_vec();
    let mut events = Vec::new();
    let error = read_events(Cursor::new(bytes), |event| events.push(event))
        .expect_err("invalid UTF-8 must fail");

    assert!(events.is_empty());
    match error {
        SseError::InvalidUtf8 { record, source } => {
            assert!(record.contains('\u{FFFD}'));
            assert_eq!(source.valid_up_to(), "data: ".len());
        }
        other => panic!("expected invalid UTF-8 error, got {other:?}"),
    }
}
