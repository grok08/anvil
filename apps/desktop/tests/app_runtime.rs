mod support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use anvil_client::protocol::events::{AgentMessageDeltaEvent, ItemEnvelope, TurnEvent};
use anvil_client::{Client, Health};
use anvil_desktop::app::{DEFAULT_WINDOW_SIZE, SceneMode};
use anvil_desktop::worker::{
    BackendError, BackendMsg, BackendPayload, BackendReply, Command, ConnectionGen,
    DEFAULT_SERVER_URL, FakeClock, HttpTransport, RuntimeState, ScheduledWork, StartupError,
    StreamPacket, WakerHandle, WorkerHandle, parse_server_args, resolve_startup,
};
use anvil_desktop::{AppState, app, app_spec, poll, scenes};
use rune::{Env, Tx, Waker};
use support::{CannedResponse, FakeTransport, TestServer};

fn health(version: &str) -> Health {
    Health {
        ok: true,
        version: version.to_owned(),
    }
}

fn reply_msg(
    generation: ConnectionGen,
    request_id: u64,
    result: Result<Health, BackendError>,
) -> BackendMsg {
    BackendMsg {
        generation,
        request_id,
        payload: BackendPayload::Reply(result.map(BackendReply::Health)),
    }
}

fn delta_event(thread_id: &str, delta: &str) -> TurnEvent {
    TurnEvent::AgentMessageDelta(AgentMessageDeltaEvent {
        envelope: ItemEnvelope {
            thread_id: thread_id.to_owned(),
            turn_id: "turn-1".to_owned(),
            item_id: "item-1".to_owned(),
        },
        delta: delta.to_owned(),
    })
}

fn stream_msg(
    generation: ConnectionGen,
    request_id: u64,
    thread_id: &str,
    seq: u64,
    delta: &str,
) -> BackendMsg {
    BackendMsg {
        generation,
        request_id,
        payload: BackendPayload::StreamPacket(StreamPacket {
            thread_id: thread_id.to_owned(),
            seq,
            event: delta_event(thread_id, delta),
        }),
    }
}

#[derive(Default)]
struct WakeSignal {
    count: Mutex<usize>,
    ready: Condvar,
}

impl WakeSignal {
    fn waker(self: &Arc<Self>) -> Waker {
        let signal = Arc::clone(self);
        Arc::new(move || {
            let mut count = signal.count.lock().unwrap_or_else(|err| err.into_inner());
            *count += 1;
            signal.ready.notify_all();
        })
    }

    fn count(&self) -> usize {
        *self.count.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn wait_until(&self, target: usize, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut count = self.count.lock().unwrap_or_else(|err| err.into_inner());
        while *count < target {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, result) = self
                .ready
                .wait_timeout(count, remaining)
                .unwrap_or_else(|err| err.into_inner());
            count = guard;
            if result.timed_out() && *count < target {
                return false;
            }
        }
        true
    }
}

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn startup_option_precedence_preserves_rune_flags_and_rejects_bad_server_flags() {
    let cli_args = args(&[
        "--server",
        "http://127.0.0.1:4010/",
        "--scene",
        "empty",
        "--snap",
        "apps/desktop/target/empty.png",
        "--tree",
        "apps/desktop/target/empty.json",
        "--settle",
        "--at",
        "2",
        "--realtime",
        "--help",
    ]);
    let config = resolve_startup(
        cli_args,
        Some("http://127.0.0.1:4020"),
        Some("http://127.0.0.1:4030"),
    )
    .expect("CLI server override resolves");
    assert_eq!(config.server_url, "http://127.0.0.1:4010");
    assert!(config.deterministic);
    assert_eq!(
        config.rune_args,
        args(&[
            "--scene",
            "empty",
            "--snap",
            "apps/desktop/target/empty.png",
            "--tree",
            "apps/desktop/target/empty.json",
            "--settle",
            "--at",
            "2",
            "--realtime",
            "--help",
        ])
    );

    let equals_form = resolve_startup(
        args(&["--server=http://127.0.0.1:4011", "--tree", "tree.json"]),
        Some("http://127.0.0.1:4020"),
        None,
    )
    .expect("--server=<url> form resolves");
    assert_eq!(equals_form.server_url, "http://127.0.0.1:4011");
    assert_eq!(equals_form.rune_args, args(&["--tree", "tree.json"]));
    assert!(!equals_form.deterministic);

    let env_config = resolve_startup(
        args(&["--settle"]),
        Some("http://127.0.0.1:4020/"),
        Some("http://127.0.0.1:4030"),
    )
    .expect("environment override resolves");
    assert_eq!(env_config.server_url, "http://127.0.0.1:4020");
    assert_eq!(env_config.rune_args, args(&["--settle"]));

    let preference_config = resolve_startup(args(&[]), None, Some("http://127.0.0.1:4030/"))
        .expect("saved preference resolves");
    assert_eq!(preference_config.server_url, "http://127.0.0.1:4030");

    let default_config = resolve_startup(Vec::new(), None, None).expect("default resolves");
    assert_eq!(default_config.server_url, DEFAULT_SERVER_URL);
    assert_eq!(default_config.server_url, "http://127.0.0.1:3001");
    assert!(!default_config.deterministic);

    assert_eq!(
        resolve_startup(args(&["--server"]), None, None).unwrap_err(),
        StartupError::MissingServerValue
    );
    assert_eq!(
        resolve_startup(args(&["--server", "--scene", "empty"]), None, None).unwrap_err(),
        StartupError::MissingServerValue
    );
    assert_eq!(
        resolve_startup(args(&["--server="]), None, None).unwrap_err(),
        StartupError::EmptyServerValue
    );
    assert_eq!(
        resolve_startup(args(&["--server", ""]), None, None).unwrap_err(),
        StartupError::EmptyServerValue
    );
    assert_eq!(
        resolve_startup(
            args(&[
                "--server=http://127.0.0.1:3001",
                "--server",
                "http://127.0.0.1:3002"
            ]),
            None,
            None
        )
        .unwrap_err(),
        StartupError::DuplicateServer
    );
    assert_eq!(
        resolve_startup(
            args(&[
                "--server",
                "http://127.0.0.1:3001",
                "--server=http://127.0.0.1:3002"
            ]),
            None,
            None
        )
        .unwrap_err(),
        StartupError::DuplicateServer
    );
    assert_eq!(
        parse_server_args(args(&["--server", "http://127.0.0.1:3001"])).unwrap(),
        anvil_desktop::worker::ParsedArgs {
            server: Some("http://127.0.0.1:3001".to_owned()),
            rune_args: Vec::new(),
        }
    );
}

#[test]
fn malformed_endpoints_are_rejected_without_echoing_credentials_or_mutating_generation() {
    let rejected = [
        "https://127.0.0.1:3001",
        "http://10.0.0.5:3001",
        "http://example.test:3001",
        "http://user:secret@127.0.0.1:3001",
        "http://127.0.0.1:3001/api",
        "http://127.0.0.1:3001/?token=secret",
        "http://127.0.0.1:3001/#frag",
    ];
    for endpoint in rejected {
        let error = resolve_startup(args(&["--server", endpoint]), None, None).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("invalid server endpoint"),
            "unexpected diagnostic for rejected endpoint: {message}"
        );
        assert!(
            !message.contains("secret"),
            "diagnostic leaked secret: {message}"
        );
        assert!(
            !message.contains("example.test"),
            "diagnostic echoed host: {message}"
        );
    }
    let env_error = resolve_startup(Vec::new(), Some("http://user:secret@127.0.0.1:3001"), None)
        .unwrap_err()
        .to_string();
    assert!(!env_error.contains("secret"));

    let mut runtime = RuntimeState::with_clock(Arc::new(FakeClock::new(0.0)));
    assert_eq!(runtime.generation(), 0);
    for endpoint in rejected.into_iter().chain([""]) {
        let error = runtime.connect(endpoint).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains("invalid server endpoint"),
            "unexpected runtime diagnostic: {message}"
        );
        assert!(
            !message.contains("secret"),
            "runtime diagnostic leaked secret: {message}"
        );
        assert!(
            !message.contains("example.test"),
            "runtime diagnostic echoed host: {message}"
        );
        assert_eq!(runtime.generation(), 0);
        assert!(runtime.server_url().is_none());
    }

    assert_eq!(runtime.connect("http://127.0.0.1:3001/").unwrap(), 1);
    assert_eq!(runtime.generation(), 1);
    assert_eq!(runtime.server_url(), Some("http://127.0.0.1:3001"));
    assert!(runtime.connect("https://127.0.0.1:3001").is_err());
    assert_eq!(runtime.generation(), 1);
    assert_eq!(runtime.server_url(), Some("http://127.0.0.1:3001"));
}

#[test]
fn burst_of_replies_is_drained_in_order_wakes_ui_and_updates_state() {
    let count = 24u64;
    let fake = Arc::new(FakeTransport::with_health(
        (0..count).map(|index| health(&format!("v{index}"))),
    ));
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(fake.clone(), clock);
    runtime
        .connect("http://127.0.0.1:3001")
        .expect("connect validates");
    let signal = Arc::new(WakeSignal::default());
    runtime.setup(signal.waker());
    assert!(runtime.is_worker_running());

    let mut request_ids = Vec::new();
    for _ in 0..count {
        request_ids.push(runtime.request_health().expect("queue health request"));
    }
    assert_eq!(runtime.active_request_count(), count as usize);
    let mut state = AppState::with_runtime(runtime);

    assert!(
        signal.wait_until(count as usize, Duration::from_secs(5)),
        "worker must enqueue and wake for every reply, got {} wakes",
        signal.count()
    );
    assert_eq!(signal.count(), count as usize);

    let changed = poll(&mut state, 0.0, &mut Tx::default());
    assert!(changed, "draining replies changed visible state");
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some(format!("v{}", count - 1).as_str())
    );
    assert_eq!(state.runtime.applied_messages(), count);
    assert_eq!(state.runtime.active_request_count(), 0);
    assert_eq!(fake.health_calls(), count as usize);
    assert_eq!(signal.count(), count as usize);

    // Injected stream packets drain in order as well.
    let stream_request = state
        .runtime
        .reserve_request()
        .expect("reserve stream request");
    for seq in 1..=8 {
        assert!(state.runtime.inject_backend(stream_msg(
            1,
            stream_request,
            "thread-1",
            seq,
            &format!("delta-{seq}"),
        )));
    }
    assert!(poll(&mut state, 0.0, &mut Tx::default()));
    let last = state.last_stream.as_ref().expect("stream packet applied");
    assert_eq!(last.thread_id, "thread-1");
    assert_eq!(last.seq, 8);
    assert_eq!(last.event, delta_event("thread-1", "delta-8"));
}

#[test]
fn stale_generations_unknown_and_retired_request_ids_are_rejected_before_mutation() {
    let mut state = AppState::with_runtime(RuntimeState::with_clock(Arc::new(FakeClock::new(0.0))));
    assert_eq!(state.runtime.connect("http://127.0.0.1:3001").unwrap(), 1);

    let request = state.runtime.reserve_request().unwrap();
    let first = reply_msg(1, request, Ok(health("first")));
    assert!(state.apply(first.clone()));
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some("first")
    );
    let applied = state.runtime.applied_messages();

    // Already retired request IDs cannot mutate state again.
    assert!(!state.apply(first));
    assert_eq!(state.runtime.applied_messages(), applied);
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some("first")
    );

    // Unknown request IDs are rejected and do not retire live requests.
    let live = state.runtime.reserve_request().unwrap();
    let unknown = reply_msg(1, live + 10_000, Ok(health("unknown")));
    assert!(!state.apply(unknown));
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some("first")
    );
    assert!(state.runtime.is_request_active(live));

    // Connecting increments generation, clears active requests and rejects old-generation replies.
    let next_gen = state.runtime.connect("http://127.0.0.1:3001").unwrap();
    assert_eq!(next_gen, 2);
    assert!(!state.runtime.is_request_active(live));
    let new_request = state.runtime.reserve_request().unwrap();
    let stale_generation = reply_msg(1, new_request, Ok(health("stale")));
    assert!(!state.apply(stale_generation));
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some("first")
    );
    assert!(state.runtime.is_request_active(new_request));

    // A stale reply arriving through the inbox makes poll return false.
    assert!(
        state
            .runtime
            .inject_backend(reply_msg(1, new_request, Ok(health("stale-inbox"))))
    );
    assert!(!poll(&mut state, 0.0, &mut Tx::default()));
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some("first")
    );
    assert!(state.runtime.is_request_active(new_request));

    let current = reply_msg(2, new_request, Ok(health("second")));
    assert!(state.apply(current));
    assert_eq!(
        state.health.as_ref().map(|item| item.version.as_str()),
        Some("second")
    );
}

#[test]
fn stale_stream_sequences_are_rejected_before_mutation_and_retained_across_reconnect() {
    let mut state = AppState::with_runtime(RuntimeState::with_clock(Arc::new(FakeClock::new(0.0))));
    assert_eq!(state.runtime.connect("http://127.0.0.1:3001").unwrap(), 1);
    let request = state.runtime.reserve_request().unwrap();

    let first = stream_msg(1, request, "thread-a", 5, "five");
    assert!(state.apply(first));
    assert_eq!(state.runtime.stream_sequence("thread-a"), Some(5));
    assert_eq!(state.last_stream.as_ref().map(|packet| packet.seq), Some(5));

    for stale_seq in [0, 1, 5] {
        let stale = stream_msg(1, request, "thread-a", stale_seq, "stale");
        assert!(!state.apply(stale), "sequence {stale_seq} must be rejected");
        assert_eq!(state.runtime.stream_sequence("thread-a"), Some(5));
        assert_eq!(state.last_stream.as_ref().map(|packet| packet.seq), Some(5));
    }

    // A stale sequence through the inbox makes poll return false without mutating state.
    assert!(
        state
            .runtime
            .inject_backend(stream_msg(1, request, "thread-a", 4, "stale-inbox"))
    );
    assert!(!poll(&mut state, 0.0, &mut Tx::default()));
    assert_eq!(state.runtime.stream_sequence("thread-a"), Some(5));
    assert_eq!(
        state
            .last_stream
            .as_ref()
            .and_then(|packet| match &packet.event {
                TurnEvent::AgentMessageDelta(event) => Some(event.delta.as_str()),
                _ => None,
            }),
        Some("five")
    );

    let next = stream_msg(1, request, "thread-a", 6, "six");
    assert!(state.apply(next));
    assert_eq!(
        state
            .last_stream
            .as_ref()
            .and_then(|packet| match &packet.event {
                TurnEvent::AgentMessageDelta(event) => Some(event.delta.as_str()),
                _ => None,
            }),
        Some("six")
    );

    // Reconnecting retires requests and advances generation, but keeps stream watermarks.
    assert_eq!(state.runtime.connect("http://127.0.0.1:3001").unwrap(), 2);
    let reconnected = state.runtime.reserve_request().unwrap();
    let stale_after_reconnect = stream_msg(2, reconnected, "thread-a", 6, "stale-reconnect");
    assert!(!state.apply(stale_after_reconnect));
    assert_eq!(state.runtime.stream_sequence("thread-a"), Some(6));
    assert!(state.apply(stream_msg(2, reconnected, "thread-a", 7, "seven")));
    assert_eq!(state.runtime.stream_sequence("thread-a"), Some(7));
}

#[test]
fn dropped_receivers_exit_cleanly_without_panics_or_wakes() {
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_clone = Arc::clone(&wakes);
    let waker: Waker = Arc::new(move || {
        wakes_clone.fetch_add(1, Ordering::SeqCst);
    });

    // Worker -> UI receiver dropped before the worker sends its reply.
    let (inbox_tx, inbox_rx) = mpsc::channel::<BackendMsg>();
    drop(inbox_rx);
    let waker_handle = WakerHandle::new();
    waker_handle.set(waker.clone());
    let transport = Arc::new(FakeTransport::with_health([health("dropped")]));
    let worker = WorkerHandle::spawn(transport.clone(), inbox_tx, waker_handle);
    worker
        .try_send(Command::Health {
            generation: 1,
            request_id: 1,
        })
        .expect("send command");
    worker.join().expect("worker exits cleanly");
    assert_eq!(transport.health_calls(), 1);
    assert_eq!(wakes.load(Ordering::SeqCst), 0);

    // UI -> worker command channel disconnected without any commands.
    let (inbox_tx, inbox_rx) = mpsc::channel::<BackendMsg>();
    let waker_handle = WakerHandle::new();
    waker_handle.set(waker);
    let mut worker = WorkerHandle::spawn(
        Arc::new(FakeTransport::with_health([health("unused")])),
        inbox_tx,
        waker_handle,
    );
    worker.disconnect();
    worker
        .join()
        .expect("worker exits on disconnected command channel");
    assert_eq!(wakes.load(Ordering::SeqCst), 0);
    assert!(matches!(
        inbox_rx.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    ));

    // A disconnected inbox is handled once and never panics or keeps waking.
    let mut state = AppState::default();
    state.runtime.close_inbox_sender();
    assert!(
        !state
            .runtime
            .inject_backend(reply_msg(0, 1, Ok(health("gone"))))
    );
    assert!(!poll(&mut state, 0.0, &mut Tx::default()));
    assert!(!poll(&mut state, 0.0, &mut Tx::default()));
    assert_eq!(state.runtime.applied_messages(), 0);
}

#[test]
fn empty_inbox_idle_poll_returns_false_and_schedules_nothing() {
    let mut state = AppState::default();
    let mut tx = Tx::default();
    assert!(!poll(&mut state, 0.0, &mut tx));

    let mut rt = app()
        .with_state(AppState::default())
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(!rt.frame(1.0 / 60.0));
    assert_eq!(
        rt.wake_deadline(),
        None,
        "idle poll must not arm an idle wake timer"
    );
}

#[test]
fn due_work_schedules_earliest_deadline_and_executes_only_due_work() {
    let clock = Arc::new(FakeClock::new(0.0));
    let mut state = AppState::default();
    state.runtime.set_clock(clock.clone());

    let due_five = state.runtime.reserve_request().unwrap();
    let due_ten = state.runtime.reserve_request().unwrap();
    state.schedule_at(
        5.0,
        ScheduledWork::apply(reply_msg(0, due_five, Ok(health("due-5")))),
    );
    state.schedule_at(
        10.0,
        ScheduledWork::apply(reply_msg(0, due_ten, Ok(health("due-10")))),
    );
    assert_eq!(state.runtime.next_deadline(), Some(5.0));

    let mut rt = app()
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    assert!(rt.state.health.is_none(), "future work must not run early");
    assert_eq!(rt.wake_deadline(), Some(5.0));

    clock.set(4.0);
    rt.frame(4.0);
    assert!(rt.state.health.is_none(), "work at 5.0 must not run at 4.0");
    assert_eq!(rt.wake_deadline(), Some(5.0));

    clock.set(5.0);
    rt.frame(1.0);
    assert_eq!(
        rt.state.health.as_ref().map(|item| item.version.as_str()),
        Some("due-5"),
        "only the due work may execute"
    );
    assert_eq!(
        rt.state.runtime.scheduled_count(),
        1,
        "future work must remain scheduled"
    );
    assert_eq!(rt.wake_deadline(), Some(10.0));

    clock.set(10.0);
    rt.frame(5.0);
    assert_eq!(
        rt.state.health.as_ref().map(|item| item.version.as_str()),
        Some("due-10")
    );
    assert_eq!(rt.state.runtime.scheduled_count(), 0);
    assert_eq!(
        rt.wake_deadline(),
        None,
        "no wake remains after all scheduled work drains"
    );
    assert!(!rt.frame(1.0 / 60.0));
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn poll_drains_at_most_the_frame_cap_and_wakes_for_remainder() {
    let total = anvil_desktop::worker::MAX_MESSAGES_PER_POLL + 6;
    let mut state = AppState::default();
    for index in 0..total {
        let request = state.runtime.reserve_request().unwrap();
        assert!(state.runtime.inject_backend(reply_msg(
            0,
            request,
            Ok(health(&format!("burst-{index}"))),
        )));
    }
    let mut rt = app()
        .with_state(state)
        .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(false, 1.0));
    rt.frame(0.0);
    assert_eq!(
        rt.state.runtime.applied_messages(),
        anvil_desktop::worker::MAX_MESSAGES_PER_POLL as u64
    );
    assert!(
        rt.wake_deadline().is_some(),
        "bounded drain must arm an immediate continuation wake"
    );
    rt.frame(0.0);
    assert_eq!(rt.state.runtime.applied_messages(), total as u64);
    assert_eq!(
        rt.state.health.as_ref().map(|item| item.version.as_str()),
        Some(format!("burst-{}", total - 1).as_str())
    );
    assert_eq!(rt.wake_deadline(), None);
}

#[test]
fn existing_scenes_stay_isolated_from_network() {
    let spec = app_spec();
    for (name, dark, mode) in [
        ("empty", false, SceneMode::Shell),
        ("theme-dark", true, SceneMode::Shell),
        ("rendering", false, SceneMode::RenderingProbe),
    ] {
        let (_, apply_scene) = spec
            .scenes
            .iter()
            .find(|(scene_name, _)| *scene_name == name)
            .copied()
            .unwrap_or_else(|| panic!("scene {name} must be registered"));

        let transport = Arc::new(FakeTransport::new());
        let mut runtime = RuntimeState::with_transport_and_clock(
            transport.clone(),
            Arc::new(FakeClock::new(0.0)),
        );
        runtime.connect("http://127.0.0.1:3001").unwrap();
        let mut state = AppState::with_runtime(runtime);
        let math = state.math.clone();
        apply_scene(&mut state);
        assert!(
            Arc::ptr_eq(&math.0, &state.math.0),
            "scene {name} must preserve the math client handle"
        );
        assert_eq!(state.dark, dark);
        assert_eq!(state.scene, mode);
        assert_eq!(state.runtime.generation(), 1);

        let mut rt = app()
            .with_state(state)
            .headless_runtime(DEFAULT_WINDOW_SIZE, Env::new(dark, 1.0));
        rt.frame(0.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            transport.health_calls(),
            0,
            "scene {name} must not perform network work"
        );
    }

    assert!(scenes::SCENES.len() >= 4);
    assert_eq!(spec.scenes.len(), scenes::SCENES.len());

    let mut default_state = AppState::default();
    assert!(!default_state.runtime.has_transport());
    assert!(!default_state.runtime.is_worker_running());
    default_state.runtime.setup(Arc::new(|| {}));
    assert!(
        !default_state.runtime.is_worker_running(),
        "AppState::default must not spawn a live worker"
    );
}

#[test]
fn loopback_http_transport_worker_round_trip() {
    let server = TestServer::start(vec![CannedResponse::json(
        200,
        r#"{"ok":true,"version":"0.1.0-test"}"#,
    )]);
    let base_url = server.base_url();
    let client = Client::new(&base_url).expect("loopback client");
    let transport = Arc::new(HttpTransport::new(client));
    let clock = Arc::new(FakeClock::new(0.0));
    let mut runtime = RuntimeState::with_transport_and_clock(transport, clock);
    assert_eq!(runtime.connect(&base_url).unwrap(), 1);
    assert_eq!(runtime.server_url(), Some(base_url.as_str()));

    let signal = Arc::new(WakeSignal::default());
    runtime.setup(signal.waker());
    assert!(runtime.is_worker_running());
    runtime.request_health().expect("queue health request");
    let mut state = AppState::with_runtime(runtime);

    assert!(
        signal.wait_until(1, Duration::from_secs(5)),
        "loopback worker reply must wake the UI"
    );
    assert!(poll(&mut state, 0.0, &mut Tx::default()));
    assert_eq!(
        state.health,
        Some(Health {
            ok: true,
            version: "0.1.0-test".to_owned(),
        })
    );
    assert_eq!(state.runtime.active_request_count(), 0);
    assert_eq!(state.runtime.applied_messages(), 1);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].target, "/api/health");
    assert_eq!(requests[0].header("Accept"), Some("application/json"));
    drop(state);
}
