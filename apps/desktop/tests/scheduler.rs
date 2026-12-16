use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anvil_desktop::worker::{Clock, FakeClock};
use anvil_desktop::{
    DEFAULT_FRAME_DURATION_SECS, DEFAULT_TOOL_BATCH_SECS, StreamScheduler,
    StreamSchedulerCallbacks, StreamSchedulerOptions,
};

#[derive(Default)]
struct Log {
    prose: Vec<(String, String)>,
    reasoning: Vec<(String, u32, String)>,
    tool: Vec<(String, String)>,
}

#[derive(Clone, Default)]
struct SharedLog(Arc<Mutex<Log>>);

impl SharedLog {
    fn prose(&self) -> Vec<(String, String)> {
        self.0.lock().expect("log lock").prose.clone()
    }

    fn prose_text(&self) -> String {
        self.prose().into_iter().map(|(_, delta)| delta).collect()
    }

    fn reasoning(&self) -> Vec<(String, u32, String)> {
        self.0.lock().expect("log lock").reasoning.clone()
    }

    fn tool(&self) -> Vec<(String, String)> {
        self.0.lock().expect("log lock").tool.clone()
    }
}

impl StreamSchedulerCallbacks for SharedLog {
    fn on_prose_delta(&mut self, item_id: &str, delta: &str) {
        self.0
            .lock()
            .expect("log lock")
            .prose
            .push((item_id.to_owned(), delta.to_owned()));
    }

    fn on_reasoning_delta(&mut self, item_id: &str, summary_index: u32, delta: &str) {
        self.0.lock().expect("log lock").reasoning.push((
            item_id.to_owned(),
            summary_index,
            delta.to_owned(),
        ));
    }

    fn on_tool_output_delta(&mut self, item_id: &str, delta: &str) {
        self.0
            .lock()
            .expect("log lock")
            .tool
            .push((item_id.to_owned(), delta.to_owned()));
    }
}

struct Harness {
    fake: Arc<FakeClock>,
    scheduler: StreamScheduler,
    log: SharedLog,
}

impl Harness {
    fn new() -> Self {
        Self::with_options(StreamSchedulerOptions::default())
    }

    fn with_options(options: StreamSchedulerOptions) -> Self {
        let fake = Arc::new(FakeClock::new(0.0));
        let log = SharedLog::default();
        let clock: Arc<dyn Clock> = fake.clone();
        let scheduler = StreamScheduler::with_options(clock, log.clone(), options);
        Self {
            fake,
            scheduler,
            log,
        }
    }

    fn advance_to_next_deadline(&mut self) -> bool {
        let deadline = self.scheduler.next_deadline().expect("pending deadline");
        self.fake.set(deadline);
        self.scheduler.step()
    }
}

fn assert_deadline(actual: Option<f64>, expected: f64) {
    let actual = actual.expect("expected a pending deadline");
    assert!(
        (actual - expected).abs() < 1e-9,
        "expected deadline {expected}, got {actual}"
    );
}

#[test]
fn reasoning_is_immediate_and_prose_paces_at_22_chars_per_frame() {
    let mut h = Harness::new();

    assert!(h.scheduler.push_reasoning("r1", 0, "Evaluating SQLite WAL"));
    assert_eq!(
        h.log.reasoning(),
        vec![("r1".to_owned(), 0, "Evaluating SQLite WAL".to_owned())]
    );
    assert!(!h.scheduler.push_reasoning("r1", 1, ""));
    assert_eq!(h.scheduler.next_deadline(), None);

    let text = "a".repeat(66);
    assert!(!h.scheduler.push_prose("m1", &text));
    assert!(h.log.prose().is_empty(), "prose waits for a frame");
    assert_deadline(h.scheduler.next_deadline(), DEFAULT_FRAME_DURATION_SECS);

    h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(h.scheduler.step());
    assert_eq!(h.log.prose(), vec![("m1".to_owned(), "a".repeat(22))]);

    h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(h.scheduler.step());
    assert_eq!(
        h.log.prose(),
        vec![
            ("m1".to_owned(), "a".repeat(22)),
            ("m1".to_owned(), "a".repeat(22)),
        ]
    );

    h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(h.scheduler.step());
    assert_eq!(h.log.prose_text(), text);
    assert_eq!(h.scheduler.buffered_prose_chars(), 0);
    assert_eq!(h.scheduler.next_deadline(), None);
}

#[test]
fn elapsed_frame_scaling_tracks_elapsed_time_and_caps_at_six_frames() {
    let mut h = Harness::new();
    h.scheduler.push_prose("m1", &"x".repeat(400));
    assert!(!h.scheduler.push_prose("m1", ""));

    h.fake.advance(DEFAULT_FRAME_DURATION_SECS * 3.0);
    assert!(h.scheduler.step());
    let prose = h.log.prose();
    assert_eq!(prose.len(), 1);
    assert_eq!(
        prose[0].1.len(),
        66,
        "three elapsed frames release 66 chars"
    );
    assert_eq!(h.scheduler.buffered_prose_chars(), 400 - 66);

    h.fake.advance(DEFAULT_FRAME_DURATION_SECS * 10.0);
    assert!(h.scheduler.step());
    let prose = h.log.prose();
    assert_eq!(prose.len(), 2);
    assert_eq!(
        prose[1].1.len(),
        132,
        "elapsed time is capped at six frames"
    );
    assert_eq!(h.scheduler.buffered_prose_chars(), 400 - 66 - 132);
    assert!(h.scheduler.next_deadline().is_some());
}

#[test]
fn prose_buffer_is_bounded_to_20000_chars_and_releases_excess_immediately() {
    let mut h = Harness::new();
    let payload = "x".repeat(21_500);

    assert!(h.scheduler.push_prose("m1", &payload));
    assert_eq!(h.log.prose_text().len(), 1_500);
    assert_eq!(h.scheduler.buffered_prose_chars(), 20_000);
    assert!(h.scheduler.next_deadline().is_some());

    assert!(h.scheduler.flush_all());
    assert_eq!(h.log.prose_text(), payload);
    assert_eq!(h.scheduler.buffered_prose_chars(), 0);
    assert_eq!(h.scheduler.next_deadline(), None);
}

#[test]
fn tool_only_batches_flush_at_the_50ms_deadline() {
    let mut h = Harness::new();

    assert!(!h.scheduler.push_tool_output("t1", "line 1\n"));
    assert!(!h.scheduler.push_tool_output("t1", "line 2\n"));
    assert!(!h.scheduler.push_tool_output("t2", "😀 done"));
    assert!(!h.scheduler.push_tool_output("t1", ""));
    assert!(h.log.tool().is_empty());
    assert_deadline(h.scheduler.next_deadline(), DEFAULT_TOOL_BATCH_SECS);

    h.fake.advance(0.049);
    assert!(!h.scheduler.step());
    assert!(h.log.tool().is_empty());
    assert_deadline(h.scheduler.next_deadline(), DEFAULT_TOOL_BATCH_SECS);

    h.fake.advance(0.001);
    assert!(h.scheduler.step());
    assert_eq!(
        h.log.tool(),
        vec![
            ("t1".to_owned(), "line 1\nline 2\n".to_owned()),
            ("t2".to_owned(), "😀 done".to_owned()),
        ]
    );
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(!h.scheduler.step());
}

#[test]
fn tool_output_flushes_independently_of_pending_prose() {
    let mut h = Harness::new();
    h.scheduler.push_prose("m1", &"p".repeat(100));
    h.scheduler.push_tool_output("t1", "ready\n");

    h.fake.set(DEFAULT_FRAME_DURATION_SECS);
    assert!(h.scheduler.step());
    assert_eq!(h.log.prose_text().len(), 22);
    assert!(h.log.tool().is_empty());

    h.fake.set(DEFAULT_FRAME_DURATION_SECS * 2.0);
    assert!(h.scheduler.step());
    assert_eq!(h.log.prose_text().len(), 44);
    assert!(h.log.tool().is_empty());

    assert_deadline(h.scheduler.next_deadline(), DEFAULT_TOOL_BATCH_SECS);
    h.fake.set(DEFAULT_TOOL_BATCH_SECS);
    assert!(h.scheduler.step());
    assert_eq!(h.log.tool(), vec![("t1".to_owned(), "ready\n".to_owned())]);
    assert_eq!(
        h.log.prose_text().len(),
        44,
        "tool flush must not change pending prose"
    );
    assert_eq!(h.scheduler.buffered_prose_chars(), 56);
    assert!(h.scheduler.next_deadline().is_some());
    let deadline = h.scheduler.next_deadline().expect("pending prose frame");
    assert!(
        deadline > DEFAULT_TOOL_BATCH_SECS,
        "only the prose frame deadline remains"
    );
}

#[test]
fn unicode_boundaries_and_utf16_budget_keep_emoji_intact() {
    let mut h = Harness::with_options(StreamSchedulerOptions {
        chars_per_frame: 1,
        ..StreamSchedulerOptions::default()
    });
    let text = "a😀bc🚀d";
    assert_eq!(text.encode_utf16().count(), 8);
    h.scheduler.push_prose("m1", text);
    assert_eq!(h.scheduler.buffered_prose_chars(), 8);

    let expected = ["a", "😀", "b", "c", "🚀", "d"];
    let mut expected_buffered = 8usize;
    for chunk in expected {
        h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
        assert!(h.scheduler.step());
        let prose = h.log.prose();
        assert_eq!(prose.last().expect("prose chunk").1, chunk);
        expected_buffered -= chunk.encode_utf16().count();
        assert_eq!(h.scheduler.buffered_prose_chars(), expected_buffered);
    }
    assert_eq!(h.log.prose_text(), text);
    assert_eq!(h.scheduler.next_deadline(), None);

    let mut bounded = Harness::with_options(StreamSchedulerOptions {
        max_prose_buffer_chars: 1,
        ..StreamSchedulerOptions::default()
    });
    assert!(bounded.scheduler.push_prose("m1", "😀"));
    assert_eq!(
        bounded.log.prose(),
        vec![("m1".to_owned(), "😀".to_owned())]
    );
    assert_eq!(bounded.scheduler.buffered_prose_chars(), 0);
    assert_eq!(bounded.scheduler.next_deadline(), None);

    let mut straddling = Harness::with_options(StreamSchedulerOptions {
        max_prose_buffer_chars: 5,
        ..StreamSchedulerOptions::default()
    });
    assert!(!straddling.scheduler.push_prose("m1", "a😀bc"));
    assert_eq!(straddling.scheduler.buffered_prose_chars(), 5);
    assert!(straddling.scheduler.push_prose("m1", "d"));
    assert_eq!(straddling.log.prose_text(), "a");
    assert_eq!(straddling.scheduler.buffered_prose_chars(), 5);
    straddling.scheduler.flush_all();
    assert_eq!(straddling.log.prose_text(), "a😀bcd");
    assert!(!straddling.log.prose_text().contains('\u{fffd}'));
}

#[test]
fn replacement_discard_drops_only_the_replaced_items_pending_prose() {
    let mut h = Harness::new();
    let draft = "provisional answer that will be replaced";
    let other = "other item text";
    h.scheduler.push_prose("draft", draft);
    h.scheduler.push_prose("other", other);
    assert_eq!(
        h.scheduler.buffered_prose_chars(),
        draft.len() + other.len()
    );

    assert!(h.scheduler.discard_prose("draft"));
    assert_eq!(h.scheduler.buffered_prose_chars(), other.len());
    assert!(!h.scheduler.discard_prose("missing"));
    assert!(h.scheduler.flush_all());
    assert_eq!(h.log.prose(), vec![("other".to_owned(), other.to_owned())]);

    assert!(!h.scheduler.push_prose("draft", "corrected answer"));
    h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(h.scheduler.step());
    assert_eq!(
        h.log.prose(),
        vec![
            ("other".to_owned(), other.to_owned()),
            ("draft".to_owned(), "corrected answer".to_owned()),
        ]
    );

    let mut empty = Harness::new();
    empty.scheduler.push_prose("draft", "provisional text");
    assert!(empty.scheduler.next_deadline().is_some());
    assert!(empty.scheduler.discard_prose("draft"));
    assert_eq!(empty.scheduler.buffered_prose_chars(), 0);
    assert_eq!(empty.scheduler.next_deadline(), None);
    assert!(!empty.scheduler.step());
    assert!(empty.log.prose().is_empty());
}

#[test]
fn hidden_flush_releases_pending_output_and_resolves_the_completion_barrier() {
    let mut h = Harness::new();
    h.scheduler.push_prose("m1", "pending prose");
    h.scheduler.push_tool_output("t1", "pending tool\n");
    let completed = Arc::new(AtomicBool::new(false));
    let completed_flag = Arc::clone(&completed);
    h.scheduler.drain_before(move || {
        completed_flag.store(true, Ordering::SeqCst);
    });

    assert_eq!(
        h.log.tool(),
        vec![("t1".to_owned(), "pending tool\n".to_owned())],
        "drain barrier flushes pending tools without waiting for prose"
    );
    assert!(h.log.prose().is_empty());
    assert!(!completed.load(Ordering::SeqCst));

    assert!(h.scheduler.set_hidden(true));
    assert_eq!(h.log.prose_text(), "pending prose");
    assert_eq!(h.scheduler.buffered_prose_chars(), 0);
    assert!(completed.load(Ordering::SeqCst));
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(h.scheduler.is_hidden());

    assert!(h.scheduler.push_prose("m2", " new prose"));
    assert!(h.scheduler.push_tool_output("t2", "new tool"));
    assert!(h.scheduler.push_reasoning("r1", 0, "new reasoning"));
    assert_eq!(h.log.prose_text(), "pending prose new prose");
    assert_eq!(
        h.log.tool(),
        vec![
            ("t1".to_owned(), "pending tool\n".to_owned()),
            ("t2".to_owned(), "new tool".to_owned()),
        ]
    );
    assert_eq!(
        h.log.reasoning(),
        vec![("r1".to_owned(), 0, "new reasoning".to_owned())]
    );
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(!h.scheduler.step());
    assert!(!h.scheduler.set_hidden(false));
}

#[test]
fn completion_barrier_flushes_within_eight_frames() {
    let mut h = Harness::new();
    let payload = "z".repeat(4_000);
    h.scheduler.push_prose("m1", &payload);
    let completed = Arc::new(AtomicUsize::new(0));
    let completed_flag = Arc::clone(&completed);
    h.scheduler.drain_before(move || {
        completed_flag.fetch_add(1, Ordering::SeqCst);
    });
    assert_eq!(completed.load(Ordering::SeqCst), 0);

    for frame in 1..=7 {
        h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
        assert!(h.scheduler.step());
        assert_eq!(
            completed.load(Ordering::SeqCst),
            0,
            "completion must wait through frame {frame}"
        );
    }
    assert!(h.log.prose_text().len() < payload.len());

    h.fake.advance(DEFAULT_FRAME_DURATION_SECS);
    assert!(h.scheduler.step());
    assert_eq!(completed.load(Ordering::SeqCst), 1);
    assert_eq!(h.log.prose_text(), payload);
    assert_eq!(h.scheduler.buffered_prose_chars(), 0);
    assert_eq!(h.scheduler.next_deadline(), None);

    let mut empty = Harness::new();
    let immediate = Arc::new(AtomicBool::new(false));
    let immediate_flag = Arc::clone(&immediate);
    assert!(empty.scheduler.drain_before(move || {
        immediate_flag.store(true, Ordering::SeqCst);
    }));
    assert!(immediate.load(Ordering::SeqCst));
    assert_eq!(empty.scheduler.next_deadline(), None);
}

#[test]
fn empty_and_drained_queues_have_no_idle_deadline() {
    let mut h = Harness::new();
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(!h.scheduler.step());
    assert!(h.log.prose().is_empty());

    h.scheduler.push_reasoning("r1", 0, "thinking");
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(!h.scheduler.step());

    h.scheduler.push_prose("m1", "short");
    assert!(h.scheduler.next_deadline().is_some());
    assert!(h.advance_to_next_deadline());
    assert_eq!(h.scheduler.buffered_prose_chars(), 0);
    assert_eq!(h.scheduler.next_deadline(), None);
    let prose_count = h.log.prose().len();
    h.fake.advance(DEFAULT_FRAME_DURATION_SECS * 10.0);
    assert!(!h.scheduler.step());
    assert_eq!(h.log.prose().len(), prose_count);

    h.scheduler.push_tool_output("t1", "out");
    assert_deadline(
        h.scheduler.next_deadline(),
        h.fake.now() + DEFAULT_TOOL_BATCH_SECS,
    );
    assert!(h.advance_to_next_deadline());
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(!h.scheduler.step());

    h.scheduler.push_prose("m2", "pending");
    assert!(h.scheduler.next_deadline().is_some());
    h.scheduler.flush_all();
    assert_eq!(h.scheduler.next_deadline(), None);
    assert!(!h.scheduler.step());
}
