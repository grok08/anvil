//! Buffered server-sent event framing for Anvil turn streams.
//!
//! The reader consumes raw response bytes, decodes complete lines with LF or
//! CRLF endings, joins `data:` lines with a newline, ignores comments and other
//! SSE fields, flushes a final record at EOF without a trailing blank line, and
//! emits ordered [`TurnEvent`] values. A successful return requires seeing a
//! `turn/completed` event; `item/completed` alone is not completion.

use std::fmt;
use std::io::{self, BufRead, BufReader, Read};

use crate::protocol::events::TurnEvent;

/// A framing, decoding, read, or completion failure from [`read_events`].
pub enum SseError {
    /// Reading from the underlying stream failed. Complete records already
    /// decoded from earlier bytes remain emitted.
    Io(io::Error),
    /// A complete record was not valid UTF-8. `record` is a lossy diagnostic
    /// rendering of the record bytes known at the point of failure.
    InvalidUtf8 {
        record: String,
        source: std::str::Utf8Error,
    },
    /// A record's joined `data:` payload failed JSON or turn-event decoding.
    /// `record` is the original SSE record text and `data` is the payload
    /// string passed to the decoder.
    Parse {
        record: String,
        data: String,
        source: serde_json::Error,
    },
    /// The stream reached EOF without a `turn/completed` event. `events` is
    /// the number of events emitted before EOF.
    Truncated { events: usize },
}

// Retain the offending record for callers without echoing private message
// text or tool arguments in ordinary diagnostics.
impl fmt::Debug for SseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl fmt::Display for SseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "failed to read event stream: {error}"),
            Self::InvalidUtf8 { source, .. } => {
                write!(formatter, "invalid UTF-8 in SSE record: {source}")
            }
            Self::Parse { source, .. } => {
                write!(
                    formatter,
                    "invalid turn event in SSE record ({:?})",
                    source.classify()
                )
            }
            Self::Truncated { events } => {
                write!(
                    formatter,
                    "event stream ended before `turn/completed` after {events} event(s)"
                )
            }
        }
    }
}

impl std::error::Error for SseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::InvalidUtf8 { source, .. } => Some(source),
            Self::Parse { source, .. } => Some(source),
            Self::Truncated { .. } => None,
        }
    }
}

impl From<io::Error> for SseError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Reads a turn SSE stream, emitting each [`TurnEvent`] in order.
///
/// `reader` may return arbitrary chunk boundaries, including inside a CRLF
/// pair, a UTF-8 scalar, or between multiple records. Comments and non-data
/// SSE fields are ignored. A final record without a terminating blank line is
/// flushed at EOF. The returned count is the number of emitted events.
///
/// # Errors
///
/// Returns [`SseError`] when reading fails, a record is not valid UTF-8, a
/// record's joined data is invalid JSON or an invalid known turn event, or the
/// stream ends without `turn/completed`.
pub fn read_events<R, F>(reader: R, emit: F) -> Result<usize, SseError>
where
    R: Read,
    F: FnMut(TurnEvent),
{
    let mut framer = Framer::new(emit);
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        let bytes = line.strip_suffix(b"\n").unwrap_or(&line);
        consume_line(bytes.strip_suffix(b"\r").unwrap_or(bytes), &mut framer)?;
        line.clear();
    }
    framer.flush_record()?;

    if !framer.completed {
        return Err(SseError::Truncated {
            events: framer.events,
        });
    }
    Ok(framer.events)
}

struct Framer<F> {
    emit: F,
    data_lines: Vec<String>,
    raw_record: String,
    events: usize,
    completed: bool,
}

impl<F: FnMut(TurnEvent)> Framer<F> {
    fn new(emit: F) -> Self {
        Self {
            emit,
            data_lines: Vec::new(),
            raw_record: String::new(),
            events: 0,
            completed: false,
        }
    }

    fn push_line(&mut self, line: &str) -> Result<(), SseError> {
        if line.is_empty() {
            return self.flush_record();
        }

        if self.raw_record.is_empty() {
            self.raw_record.push_str(line);
        } else {
            self.raw_record.push('\n');
            self.raw_record.push_str(line);
        }

        if line.starts_with(':') {
            return Ok(());
        }

        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        if field == "data" {
            self.data_lines.push(value.to_owned());
        }
        Ok(())
    }

    fn flush_record(&mut self) -> Result<(), SseError> {
        let record = std::mem::take(&mut self.raw_record);
        let data_lines = std::mem::take(&mut self.data_lines);
        if data_lines.is_empty() {
            return Ok(());
        }

        let data = data_lines.join("\n");
        let event: TurnEvent = match serde_json::from_str(&data) {
            Ok(event) => event,
            Err(source) => {
                return Err(SseError::Parse {
                    record,
                    data,
                    source,
                });
            }
        };
        let completed = matches!(&event, TurnEvent::TurnCompleted(_));
        (self.emit)(event);
        self.events += 1;
        self.completed |= completed;
        Ok(())
    }
}

fn consume_line<F: FnMut(TurnEvent)>(bytes: &[u8], framer: &mut Framer<F>) -> Result<(), SseError> {
    match std::str::from_utf8(bytes) {
        Ok(line) => framer.push_line(line),
        Err(source) => {
            let mut record = framer.raw_record.clone();
            if !record.is_empty() {
                record.push('\n');
            }
            record.push_str(&String::from_utf8_lossy(bytes));
            Err(SseError::InvalidUtf8 { record, source })
        }
    }
}
