mod support;

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::Duration;

use anvil_client::protocol::api::{StartTurnRequest, SteerTurnRequest};
use anvil_client::protocol::events::{TurnCompletionStatus, TurnEvent};
use anvil_client::{AcceptedTurnStream, Client, ClientError, HttpError, SseError, read_events};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use support::{CannedResponse, ChunkedWriter, TestResponse, TestServer};

const WAIT: Duration = Duration::from_secs(5);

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

fn fixture_dto<T: DeserializeOwned>(relative: &str) -> T {
    serde_json::from_value(fixture_json(relative))
        .unwrap_or_else(|error| panic!("{relative}: {error}"))
}

fn assert_body_matches_fixture<T>(body: &[u8], relative: &str)
where
    T: Serialize + DeserializeOwned,
{
    let expected = fixture_json(relative);
    let actual: Value =
        serde_json::from_slice(body).unwrap_or_else(|error| panic!("{relative}: {error}"));
    assert_eq!(
        actual, expected,
        "{relative}: wire JSON must match shared fixture"
    );
    let dto: T = serde_json::from_value(expected).expect("fixture DTO");
    let compact = serde_json::to_vec(&dto).expect("serialize fixture DTO");
    assert_eq!(
        body,
        compact.as_slice(),
        "{relative}: wire bytes must be compact request serialization"
    );
}

fn sse_event(value: &Value) -> String {
    format!(
        "event: turn-event\ndata: {}\n\n",
        serde_json::to_string(value).expect("serialize turn event")
    )
}

fn delta_event(thread_id: &str, turn_id: &str, item_id: &str, delta: &str) -> Value {
    json!({
        "type": "item/agentMessage/delta",
        "threadId": thread_id,
        "turnId": turn_id,
        "itemId": item_id,
        "delta": delta
    })
}

fn completed_event(thread_id: &str, turn_id: &str) -> Value {
    json!({
        "type": "turn/completed",
        "threadId": thread_id,
        "turnId": turn_id,
        "status": "completed"
    })
}

fn expect_http(error: ClientError) -> HttpError {
    match error {
        ClientError::Http(http) => http,
        other => panic!("expected typed HTTP error, got {other:?}"),
    }
}

struct ReaderHarness {
    events: Receiver<TurnEvent>,
    done: Receiver<Result<usize, SseError>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl ReaderHarness {
    fn spawn(reader: AcceptedTurnStream) -> Self {
        let (event_tx, event_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let handle = thread::spawn(move || {
            let result = read_events(reader, |event| {
                let _ = event_tx.send(event);
            });
            let _ = done_tx.send(result);
        });
        Self {
            events: event_rx,
            done: done_rx,
            handle: Some(handle),
        }
    }

    fn next_event(&self) -> TurnEvent {
        self.events
            .recv_timeout(WAIT)
            .expect("timed out waiting for streamed turn event")
    }

    fn expect_no_event(&self) {
        match self.events.try_recv() {
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                panic!("event reader ended before the server released another chunk")
            }
            Ok(event) => panic!("unexpected event before release: {event:?}"),
        }
    }

    fn finish(mut self) -> Result<usize, SseError> {
        let result = self
            .done
            .recv_timeout(WAIT)
            .expect("timed out waiting for event reader completion");
        if let Some(handle) = self.handle.take() {
            handle
                .join()
                .expect("event reader thread must exit cleanly");
        }
        result
    }
}

fn gate_pair() -> (Sender<()>, Receiver<()>) {
    mpsc::channel()
}

fn wait_gate(gate: &Receiver<()>) -> bool {
    gate.recv_timeout(WAIT).is_ok()
}

#[test]
fn open_turn_returns_send_reader_before_first_chunk_and_streams_comments_to_completion() {
    fn assert_send<T: Send>() {}
    assert_send::<AcceptedTurnStream>();

    let (first_tx, first_rx) = gate_pair();
    let (second_tx, second_rx) = gate_pair();
    let server = TestServer::start_with(vec![TestResponse::streaming(
        200,
        "text/event-stream",
        move |mut writer: ChunkedWriter| {
            // Headers are already flushed before this handler runs. No body
            // byte is written until the test has confirmed the reader exists.
            if !wait_gate(&first_rx) {
                let _ = writer.finish();
                return;
            }
            if writer.write_chunk(b": keep-alive\r\n\r\n").is_err() {
                return;
            }
            let record = sse_event(&fixture_json("events/success/item-agentMessage-delta.json"));
            let bytes = record.as_bytes();
            let split = bytes.len() / 2;
            if writer.write_chunk(&bytes[..split]).is_err() {
                return;
            }
            if writer.write_chunk(&bytes[split..]).is_err() {
                return;
            }
            if !wait_gate(&second_rx) {
                let _ = writer.finish();
                return;
            }
            let _ = writer.write_chunk(b": trailing keep-alive\n\n");
            let _ = writer.write_chunk(
                sse_event(&fixture_json("events/success/turn-completed.json")).as_bytes(),
            );
            let _ = writer.finish();
        },
    )]);
    let client = Client::new(&server.base_url()).unwrap();
    let request: StartTurnRequest = fixture_dto("requests/start-turn-minimal.json");

    // The server holds the body until first_tx, so returning here already
    // proves opening stops at the HTTP 200 headers rather than reading data.
    let reader = client
        .open_turn("thr_01", &request)
        .expect("HTTP 200 headers must yield an accepted reader");

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/api/threads/thr_01/turns");
    assert_eq!(requests[0].header("accept"), Some("text/event-stream"));
    assert_eq!(requests[0].header("content-type"), Some("application/json"));
    assert_eq!(requests[0].header("origin"), None);
    assert_body_matches_fixture::<StartTurnRequest>(
        &requests[0].body,
        "requests/start-turn-minimal.json",
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&requests[0].body)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        1,
        "minimal start request must omit unset optional fields"
    );

    // Moving the reader onto a worker thread proves `Send`; the body is still
    // gated by the server, so no event can arrive yet.
    let harness = ReaderHarness::spawn(reader);
    harness.expect_no_event();
    first_tx.send(()).unwrap();

    match harness.next_event() {
        TurnEvent::AgentMessageDelta(event) => {
            assert_eq!(event.envelope.thread_id, "thr_01");
            assert_eq!(event.envelope.turn_id, "trn_01");
            assert_eq!(event.delta, "Hello");
        }
        other => panic!("expected delta event, got {other:?}"),
    }
    harness.expect_no_event();

    second_tx.send(()).unwrap();
    match harness.next_event() {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.envelope.turn_id, "trn_01");
            assert_eq!(event.status, TurnCompletionStatus::Completed);
        }
        other => panic!("expected turn/completed event, got {other:?}"),
    }
    assert_eq!(harness.finish().expect("turn must complete"), 2);
    assert_eq!(server.request_count(), 1, "opening must not be retried");
}

#[test]
fn json_success_cannot_supersede_a_live_stream() {
    let (release, gate) = gate_pair();
    let server = TestServer::start_with(vec![
        TestResponse::streaming(
            200,
            "text/event-stream; charset=UTF-8",
            move |mut writer| {
                if wait_gate(&gate) {
                    let event = completed_event("thr_01", "trn_01");
                    let _ = writer.write_chunk(sse_event(&event).as_bytes());
                    let _ = writer.finish();
                }
            },
        ),
        CannedResponse::json(200, "{}").into(),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let start = fixture_dto("requests/start-turn-minimal.json");
    let steer = fixture_dto("requests/steer-turn.json");
    let first = ReaderHarness::spawn(client.open_turn("thr_01", &start).unwrap());
    assert!(matches!(
        client.open_steer("thr_01", &steer),
        Err(ClientError::ExpectedEventStream)
    ));
    assert_eq!(
        server.requests()[1].header("accept"),
        Some("text/event-stream")
    );
    release.send(()).unwrap();
    assert!(matches!(first.next_event(), TurnEvent::TurnCompleted(_)));
    assert_eq!(first.finish().unwrap(), 1);
}

#[test]
fn refused_steer_409_preserves_first_reader_and_typed_status() {
    let (gate_tx, gate_rx) = gate_pair();
    let server = TestServer::start_with(vec![
        TestResponse::streaming(
            200,
            "text/event-stream",
            move |mut writer: ChunkedWriter| {
                let _ = writer.write_chunk(
                    sse_event(&fixture_json("events/success/item-agentMessage-delta.json"))
                        .as_bytes(),
                );
                if !wait_gate(&gate_rx) {
                    let _ = writer.finish();
                    return;
                }
                let _ = writer.write_chunk(
                    sse_event(&fixture_json("events/success/turn-completed.json")).as_bytes(),
                );
                let _ = writer.finish();
            },
        ),
        CannedResponse::json(
            409,
            r#"{"error":"SteerConflictError","message":"Another turn is active on this thread"}"#,
        )
        .into(),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let start: StartTurnRequest = fixture_dto("requests/start-turn-minimal.json");
    let reader = client.open_turn("thr_01", &start).unwrap();
    let harness = ReaderHarness::spawn(reader);

    match harness.next_event() {
        TurnEvent::AgentMessageDelta(event) => assert_eq!(event.delta, "Hello"),
        other => panic!("expected first delta event, got {other:?}"),
    }

    let steer: SteerTurnRequest = fixture_dto("requests/steer-turn.json");
    let error = client.open_steer("thr_01", &steer).unwrap_err();
    let http = expect_http(error);
    assert_eq!(http.status, 409);
    assert_eq!(http.error.as_deref(), Some("SteerConflictError"));
    assert_eq!(
        http.message.as_deref(),
        Some("Another turn is active on this thread")
    );
    assert!(!http.body_truncated);
    assert_eq!(http.path, "/api/threads/thr_01/steer");

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "a refused steer must send one request");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/threads/thr_01/steer");
    assert_body_matches_fixture::<SteerTurnRequest>(&requests[1].body, "requests/steer-turn.json");

    gate_tx.send(()).unwrap();
    match harness.next_event() {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.status, TurnCompletionStatus::Completed)
        }
        other => panic!("expected original reader to still complete, got {other:?}"),
    }
    assert_eq!(harness.finish().expect("original reader must finish"), 2);
    assert_eq!(server.request_count(), 2);
}

#[test]
fn cut_short_409_preview_keeps_typed_status_and_does_not_disturb_first_reader() {
    let (gate_tx, gate_rx) = gate_pair();
    let partial_error = br#"{"error":"SteerConflictError","message":"Another turn is active"#;
    let server = TestServer::start_with(vec![
        TestResponse::streaming(
            200,
            "text/event-stream",
            move |mut writer: ChunkedWriter| {
                if !wait_gate(&gate_rx) {
                    let _ = writer.finish();
                    return;
                }
                let _ = writer.write_chunk(b": keep-alive\n\n");
                let _ = writer.write_chunk(
                    sse_event(&fixture_json("events/success/item-agentMessage-delta.json"))
                        .as_bytes(),
                );
                let _ = writer.write_chunk(
                    sse_event(&fixture_json("events/success/turn-completed.json")).as_bytes(),
                );
                let _ = writer.finish();
            },
        ),
        TestResponse::streaming(409, "application/json", move |mut writer: ChunkedWriter| {
            let _ = writer.write_chunk(partial_error);
            // Dropping without writing the terminal zero chunk simulates an
            // error preview cut short mid-body after the HTTP 409 status.
        }),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let start: StartTurnRequest = fixture_dto("requests/start-turn-minimal.json");
    let steer: SteerTurnRequest = fixture_dto("requests/steer-turn.json");
    let reader = client.open_turn("thr_01", &start).unwrap();
    let harness = ReaderHarness::spawn(reader);
    harness.expect_no_event();

    let error = client.open_steer("thr_01", &steer).unwrap_err();
    let http = expect_http(error);
    assert_eq!(http.status, 409);
    assert_eq!(http.error, None);
    assert_eq!(http.message, None);
    assert!(http.body_truncated);
    assert!(
        http.body.starts_with(r#"{"error":"SteerConflictError""#),
        "partial preview should be retained: {:?}",
        http.body
    );
    assert_eq!(server.request_count(), 2);

    gate_tx.send(()).unwrap();
    match harness.next_event() {
        TurnEvent::AgentMessageDelta(event) => assert_eq!(event.delta, "Hello"),
        other => panic!("expected first reader to stay live, got {other:?}"),
    }
    match harness.next_event() {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.status, TurnCompletionStatus::Completed)
        }
        other => panic!("expected turn/completed, got {other:?}"),
    }
    assert_eq!(harness.finish().expect("first reader completes"), 2);
    assert_eq!(server.request_count(), 2, "409 must not be retried");
}

#[test]
fn valid_steer_returns_new_reader_while_first_stream_remains_open() {
    let (first_tx, first_rx) = gate_pair();
    let (steer_tx, steer_rx) = gate_pair();
    let server = TestServer::start_with(vec![
        TestResponse::streaming(
            200,
            "text/event-stream",
            move |mut writer: ChunkedWriter| {
                if !wait_gate(&first_rx) {
                    let _ = writer.finish();
                    return;
                }
                let _ =
                    writer.write_chunk(sse_event(&completed_event("thr_01", "trn_01")).as_bytes());
                let _ = writer.finish();
            },
        ),
        TestResponse::streaming(
            200,
            "text/event-stream",
            move |mut writer: ChunkedWriter| {
                if !wait_gate(&steer_rx) {
                    let _ = writer.finish();
                    return;
                }
                let _ = writer.write_chunk(
                    sse_event(&delta_event(
                        "thr_01",
                        "trn_02",
                        "itm_steer",
                        "Steered answer",
                    ))
                    .as_bytes(),
                );
                let _ =
                    writer.write_chunk(sse_event(&completed_event("thr_01", "trn_02")).as_bytes());
                let _ = writer.finish();
            },
        ),
    ]);
    let client = Client::new(&server.base_url()).unwrap();
    let start: StartTurnRequest = fixture_dto("requests/start-turn-minimal.json");
    let steer: SteerTurnRequest = fixture_dto("requests/steer-turn.json");

    let first_reader = client.open_turn("thr_01", &start).unwrap();
    let first = ReaderHarness::spawn(first_reader);
    first.expect_no_event();

    let steer_reader = client
        .open_steer("thr_01", &steer)
        .expect("valid steer HTTP 200 headers must yield a new reader");
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].target, "/api/threads/thr_01/turns");
    assert_eq!(requests[1].method, "POST");
    assert_eq!(requests[1].target, "/api/threads/thr_01/steer");
    assert_body_matches_fixture::<SteerTurnRequest>(&requests[1].body, "requests/steer-turn.json");

    let second = ReaderHarness::spawn(steer_reader);
    steer_tx.send(()).unwrap();
    match second.next_event() {
        TurnEvent::AgentMessageDelta(event) => {
            assert_eq!(event.envelope.turn_id, "trn_02");
            assert_eq!(event.delta, "Steered answer");
        }
        other => panic!("expected steer delta event, got {other:?}"),
    }
    match second.next_event() {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.envelope.turn_id, "trn_02");
            assert_eq!(event.status, TurnCompletionStatus::Completed);
        }
        other => panic!("expected steer completion, got {other:?}"),
    }
    assert_eq!(second.finish().expect("steer reader completes"), 2);
    first.expect_no_event();

    first_tx.send(()).unwrap();
    match first.next_event() {
        TurnEvent::TurnCompleted(event) => {
            assert_eq!(event.envelope.turn_id, "trn_01");
            assert_eq!(event.status, TurnCompletionStatus::Completed);
        }
        other => panic!("expected first reader completion, got {other:?}"),
    }
    assert_eq!(first.finish().expect("first reader completes"), 1);
    assert_eq!(server.request_count(), 2);
}

#[test]
fn truncated_chunked_turn_stream_ends_as_truncation_error() {
    let server = TestServer::start_with(vec![TestResponse::streaming(
        200,
        "text/event-stream",
        move |mut writer: ChunkedWriter| {
            let _ = writer.write_chunk(b": keep-alive\n\n");
            let _ = writer.write_chunk(
                sse_event(&fixture_json("events/success/item-agentMessage-delta.json")).as_bytes(),
            );
            // Clean chunked EOF without turn/completed is a truncated turn.
            let _ = writer.finish();
        },
    )]);
    let client = Client::new(&server.base_url()).unwrap();
    let start: StartTurnRequest = fixture_dto("requests/start-turn-minimal.json");
    let reader = client.open_turn("thr_01", &start).unwrap();
    let harness = ReaderHarness::spawn(reader);

    match harness.next_event() {
        TurnEvent::AgentMessageDelta(event) => assert_eq!(event.delta, "Hello"),
        other => panic!("expected emitted delta before truncation, got {other:?}"),
    }
    match harness.finish() {
        Err(SseError::Truncated { events }) => assert_eq!(events, 1),
        other => panic!("expected truncation after one event, got {other:?}"),
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_body_matches_fixture::<StartTurnRequest>(
        &requests[0].body,
        "requests/start-turn-minimal.json",
    );
}
