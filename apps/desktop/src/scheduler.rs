//! Stream output pacing scheduler ported from the web client.
//!
//! The scheduler is independent of Rune and performs no I/O. It uses an
//! injected clock in seconds, exposes the earliest pending deadline for the UI
//! loop to wake on, and emits buffered deltas through callbacks.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

use crate::worker::Clock;

pub const DEFAULT_MAX_PROSE_BUFFER_CHARS: usize = 20_000;
pub const DEFAULT_CHARS_PER_FRAME: usize = 22;
pub const DEFAULT_FRAME_DURATION_SECS: f64 = 0.01667;
pub const DEFAULT_TOOL_BATCH_SECS: f64 = 0.050;
pub const DEFAULT_MAX_DRAIN_FRAMES: usize = 8;

const MIN_ELAPSED_FRAMES: f64 = 0.5;
const MAX_ELAPSED_FRAMES: f64 = 6.0;
const TIME_EPSILON: f64 = 1e-9;

/// Callbacks invoked as paced output is released.
pub trait StreamSchedulerCallbacks {
    fn on_prose_delta(&mut self, item_id: &str, delta: &str);
    fn on_reasoning_delta(&mut self, item_id: &str, summary_index: u32, delta: &str);
    fn on_tool_output_delta(&mut self, item_id: &str, delta: &str);
}

/// Tunable limits and timings. All durations are in clock seconds.
#[derive(Clone, Debug, PartialEq)]
pub struct StreamSchedulerOptions {
    pub max_prose_buffer_chars: usize,
    pub chars_per_frame: usize,
    pub frame_duration_secs: f64,
    pub tool_batch_secs: f64,
    pub max_drain_frames: usize,
}

impl Default for StreamSchedulerOptions {
    fn default() -> Self {
        Self {
            max_prose_buffer_chars: DEFAULT_MAX_PROSE_BUFFER_CHARS,
            chars_per_frame: DEFAULT_CHARS_PER_FRAME,
            frame_duration_secs: DEFAULT_FRAME_DURATION_SECS,
            tool_batch_secs: DEFAULT_TOOL_BATCH_SECS,
            max_drain_frames: DEFAULT_MAX_DRAIN_FRAMES,
        }
    }
}

struct ProseEntry {
    item_id: String,
    text: String,
}

struct ToolEntry {
    item_id: String,
    text: String,
}

/// Per-stream pacing queue with bounded prose, timed tool batches and a drain barrier.
pub struct StreamScheduler {
    callbacks: Box<dyn StreamSchedulerCallbacks>,
    clock: Arc<dyn Clock>,
    options: StreamSchedulerOptions,

    hidden: bool,

    prose_queue: VecDeque<ProseEntry>,
    prose_buffered_chars: usize,
    last_frame_at: Option<f64>,
    frame_deadline: Option<f64>,

    tool_buffers: Vec<ToolEntry>,
    tool_deadline: Option<f64>,

    draining: bool,
    drain_frames_remaining: usize,
    drain_waiters: Vec<Box<dyn FnOnce()>>,
}

impl fmt::Debug for StreamScheduler {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamScheduler")
            .field("hidden", &self.hidden)
            .field("buffered_prose_chars", &self.prose_buffered_chars)
            .field("prose_items", &self.prose_queue.len())
            .field("tool_items", &self.tool_buffers.len())
            .field("frame_deadline", &self.frame_deadline)
            .field("tool_deadline", &self.tool_deadline)
            .field("draining", &self.draining)
            .field("drain_frames_remaining", &self.drain_frames_remaining)
            .field("drain_waiters", &self.drain_waiters.len())
            .finish_non_exhaustive()
    }
}

impl StreamScheduler {
    /// Creates a scheduler with the default pacing options.
    pub fn new<C>(clock: Arc<dyn Clock>, callbacks: C) -> Self
    where
        C: StreamSchedulerCallbacks + 'static,
    {
        Self::with_options(clock, callbacks, StreamSchedulerOptions::default())
    }

    /// Creates a scheduler with explicit pacing options.
    pub fn with_options<C>(
        clock: Arc<dyn Clock>,
        callbacks: C,
        options: StreamSchedulerOptions,
    ) -> Self
    where
        C: StreamSchedulerCallbacks + 'static,
    {
        Self {
            callbacks: Box::new(callbacks),
            clock,
            options,
            hidden: false,
            prose_queue: VecDeque::new(),
            prose_buffered_chars: 0,
            last_frame_at: None,
            frame_deadline: None,
            tool_buffers: Vec::new(),
            tool_deadline: None,
            draining: false,
            drain_frames_remaining: 0,
            drain_waiters: Vec::new(),
        }
    }

    /// Queued prose length in UTF-16 code units, matching the web client's bound.
    pub fn buffered_prose_chars(&self) -> usize {
        self.prose_buffered_chars
    }

    pub fn is_hidden(&self) -> bool {
        self.hidden
    }

    /// Reasoning summaries release immediately with zero pacing lag.
    pub fn push_reasoning(&mut self, item_id: &str, summary_index: u32, delta: &str) -> bool {
        if delta.is_empty() {
            return false;
        }
        self.callbacks
            .on_reasoning_delta(item_id, summary_index, delta);
        true
    }

    /// Buffers tool output until the batch deadline, or releases it immediately while hidden.
    pub fn push_tool_output(&mut self, item_id: &str, delta: &str) -> bool {
        if delta.is_empty() {
            return false;
        }
        if self.hidden {
            self.callbacks.on_tool_output_delta(item_id, delta);
            return true;
        }
        if let Some(entry) = self
            .tool_buffers
            .iter_mut()
            .find(|entry| entry.item_id == item_id)
        {
            entry.text.push_str(delta);
        } else {
            self.tool_buffers.push(ToolEntry {
                item_id: item_id.to_owned(),
                text: delta.to_owned(),
            });
        }
        if self.tool_deadline.is_none() {
            self.tool_deadline = Some(self.clock.now() + self.options.tool_batch_secs);
        }
        false
    }

    /// Queues prose for frame-paced release, releasing excess over the buffer bound immediately.
    pub fn push_prose(&mut self, item_id: &str, delta: &str) -> bool {
        if delta.is_empty() {
            return false;
        }
        if self.hidden {
            self.flush_all();
            self.callbacks.on_prose_delta(item_id, delta);
            return true;
        }

        if let Some(last) = self.prose_queue.back_mut()
            && last.item_id == item_id
        {
            last.text.push_str(delta);
        } else {
            self.prose_queue.push_back(ProseEntry {
                item_id: item_id.to_owned(),
                text: delta.to_owned(),
            });
        }
        self.prose_buffered_chars += utf16_units(delta);

        let mut emitted = false;
        if self.prose_buffered_chars > self.options.max_prose_buffer_chars {
            let excess = self.prose_buffered_chars - self.options.max_prose_buffer_chars;
            emitted = self.release_prose_chars(excess);
        }

        if self.prose_buffered_chars > 0 {
            self.schedule_frame();
        }
        emitted
    }

    /// Updates hidden state. Becoming hidden flushes pending output and resolves drain waiters.
    pub fn set_hidden(&mut self, hidden: bool) -> bool {
        self.hidden = hidden;
        if hidden {
            self.flush_all_and_resolve()
        } else {
            false
        }
    }

    /// Defers completion until queued prose drains, capped at `max_drain_frames` frames.
    /// Pending tool output flushes immediately and independently of prose.
    pub fn drain_before(&mut self, on_drained: impl FnOnce() + 'static) -> bool {
        let changed = self.flush_tool_outputs();
        if self.prose_buffered_chars == 0 || self.hidden {
            self.flush_all();
            on_drained();
            return true;
        }
        self.drain_waiters.push(Box::new(on_drained));
        if !self.draining {
            self.draining = true;
            self.drain_frames_remaining = self.options.max_drain_frames;
        }
        self.schedule_frame();
        changed
    }

    /// Releases all buffered prose and tool output, cancelling pending deadlines.
    pub fn flush_all(&mut self) -> bool {
        self.cancel_pending_frame();
        let mut emitted = self.flush_tool_outputs();
        while let Some(entry) = self.prose_queue.pop_front() {
            self.prose_buffered_chars = self
                .prose_buffered_chars
                .saturating_sub(utf16_units(&entry.text));
            if !entry.text.is_empty() {
                self.callbacks.on_prose_delta(&entry.item_id, &entry.text);
                emitted = true;
            }
        }
        self.prose_buffered_chars = 0;
        emitted
    }

    /// Drops unrendered prose for one item when a replacement arrives.
    pub fn discard_prose(&mut self, item_id: &str) -> bool {
        if self.prose_queue.is_empty() {
            return false;
        }
        let before = self.prose_queue.len();
        let mut removed_units = 0;
        self.prose_queue.retain(|entry| {
            if entry.item_id == item_id {
                removed_units += utf16_units(&entry.text);
                false
            } else {
                true
            }
        });
        if self.prose_queue.len() == before {
            return false;
        }
        self.prose_buffered_chars = self.prose_buffered_chars.saturating_sub(removed_units);
        if self.prose_buffered_chars == 0 {
            self.prose_buffered_chars = 0;
            if !self.draining {
                self.cancel_pending_frame();
            }
        }
        true
    }

    /// Clears all state without emitting callbacks.
    pub fn dispose(&mut self) {
        self.cancel_pending_frame();
        self.tool_deadline = None;
        self.prose_queue.clear();
        self.prose_buffered_chars = 0;
        self.tool_buffers.clear();
        self.draining = false;
        self.drain_frames_remaining = 0;
        self.drain_waiters.clear();
    }

    /// Earliest pending prose frame or tool batch flush deadline, if any.
    pub fn next_deadline(&self) -> Option<f64> {
        if self.hidden {
            return None;
        }
        let frame = self.frame_deadline.filter(|deadline| deadline.is_finite());
        let tool = if self.tool_buffers.is_empty() {
            None
        } else {
            self.tool_deadline.filter(|deadline| deadline.is_finite())
        };
        match (frame, tool) {
            (Some(frame), Some(tool)) => Some(if frame <= tool { frame } else { tool }),
            (Some(frame), None) => Some(frame),
            (None, Some(tool)) => Some(tool),
            (None, None) => None,
        }
    }

    /// Advances due tool flushes and the due prose frame at the injected clock time.
    pub fn step(&mut self) -> bool {
        let now = self.clock.now();
        self.step_at(now)
    }

    fn step_at(&mut self, now: f64) -> bool {
        if self.hidden {
            return self.flush_all_and_resolve();
        }
        let mut changed = false;

        if self
            .tool_deadline
            .is_some_and(|deadline| now + TIME_EPSILON >= deadline)
        {
            changed |= self.flush_tool_outputs();
        }

        if self
            .frame_deadline
            .is_some_and(|deadline| now + TIME_EPSILON >= deadline)
        {
            changed |= self.step_frame(now);
        }

        changed
    }

    fn step_frame(&mut self, now: f64) -> bool {
        self.frame_deadline = None;
        let frame_duration = self.options.frame_duration_secs;
        let previous = self.last_frame_at.unwrap_or(now - frame_duration);
        let elapsed = (now - previous).clamp(
            frame_duration * MIN_ELAPSED_FRAMES,
            frame_duration * MAX_ELAPSED_FRAMES,
        );
        let scaled_chars = ((self.options.chars_per_frame as f64 * (elapsed / frame_duration))
            .round() as usize)
            .max(1);
        self.last_frame_at = Some(now);

        let mut changed = false;
        if self.draining {
            self.drain_frames_remaining = self.drain_frames_remaining.saturating_sub(1);
            if self.drain_frames_remaining == 0 {
                changed |= self.flush_all();
                if self.resolve_drain_waiters() {
                    changed = true;
                }
                return changed;
            }
            let buffered = self.prose_buffered_chars;
            let per_drain_frame =
                scaled_chars.max(buffered.div_ceil(self.drain_frames_remaining + 1));
            changed |= self.release_prose_chars(per_drain_frame);
        } else {
            changed |= self.release_prose_chars(scaled_chars);
        }

        if self.prose_buffered_chars > 0 {
            self.schedule_frame();
        } else if self.draining && self.resolve_drain_waiters() {
            changed = true;
        }
        changed
    }

    fn schedule_frame(&mut self) {
        if self.frame_deadline.is_some() {
            return;
        }
        let now = self.clock.now();
        self.last_frame_at = Some(now);
        self.frame_deadline = Some(now + self.options.frame_duration_secs);
    }

    fn cancel_pending_frame(&mut self) {
        self.frame_deadline = None;
        self.last_frame_at = None;
    }

    fn flush_all_and_resolve(&mut self) -> bool {
        let mut changed = self.flush_all();
        if self.resolve_drain_waiters() {
            changed = true;
        }
        changed
    }

    fn flush_tool_outputs(&mut self) -> bool {
        self.tool_deadline = None;
        if self.tool_buffers.is_empty() {
            return false;
        }
        let entries = std::mem::take(&mut self.tool_buffers);
        let mut emitted = false;
        for entry in entries {
            if !entry.text.is_empty() {
                self.callbacks
                    .on_tool_output_delta(&entry.item_id, &entry.text);
                emitted = true;
            }
        }
        emitted
    }

    fn release_prose_chars(&mut self, count: usize) -> bool {
        let mut remaining = count;
        let mut emitted = false;
        while remaining > 0 {
            let Some(head) = self.prose_queue.front_mut() else {
                break;
            };
            let head_units = utf16_units(&head.text);
            if head_units <= remaining {
                let entry = self.prose_queue.pop_front().expect("front entry exists");
                self.prose_buffered_chars = self.prose_buffered_chars.saturating_sub(head_units);
                remaining -= head_units;
                if !entry.text.is_empty() {
                    self.callbacks.on_prose_delta(&entry.item_id, &entry.text);
                    emitted = true;
                }
            } else {
                let (byte_len, units) = utf16_prefix(&head.text, remaining);
                let rest = head.text.split_off(byte_len);
                let chunk = std::mem::replace(&mut head.text, rest);
                self.prose_buffered_chars = self.prose_buffered_chars.saturating_sub(units);
                remaining = remaining.saturating_sub(units);
                self.callbacks.on_prose_delta(&head.item_id, &chunk);
                emitted = true;
            }
        }
        emitted
    }

    fn resolve_drain_waiters(&mut self) -> bool {
        let had_waiters = !self.drain_waiters.is_empty();
        let was_draining = self.draining;
        self.draining = false;
        self.drain_frames_remaining = 0;
        let waiters = std::mem::take(&mut self.drain_waiters);
        for waiter in waiters {
            waiter();
        }
        had_waiters || was_draining
    }
}

fn utf16_units(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Returns the byte length and UTF-16 unit count of the longest prefix that fits in `max_units`.
/// If the first scalar exceeds `max_units`, that whole scalar is returned rather than splitting it.
fn utf16_prefix(text: &str, max_units: usize) -> (usize, usize) {
    if max_units == 0 {
        return (0, 0);
    }
    let mut units = 0;
    for (index, character) in text.char_indices() {
        let width = character.len_utf16();
        if units > 0 && units + width > max_units {
            return (index, units);
        }
        if units == 0 && width > max_units {
            return (index + character.len_utf8(), width);
        }
        units += width;
        if units >= max_units {
            return (index + character.len_utf8(), units);
        }
    }
    (text.len(), units)
}
