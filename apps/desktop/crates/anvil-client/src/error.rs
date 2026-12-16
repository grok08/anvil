//! Typed failures for the blocking loopback REST client.
//!
//! Diagnostics never echo the configured endpoint, request bodies, headers or
//! credentials. HTTP error bodies are untrusted server output and are captured
//! only up to a bounded preview size.

use std::fmt;

/// The endpoint supplied to [`crate::Client::new`] is not a loopback HTTP origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointError {
    pub reason: &'static str,
}

impl fmt::Display for EndpointError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid server endpoint: {}", self.reason)
    }
}

impl std::error::Error for EndpointError {}

/// A request could not be sent or its response could not be received.
pub struct TransportError {
    pub method: &'static str,
    pub path: String,
    pub source: ureq::Error,
}

impl TransportError {
    /// A short, URL-free category for diagnostics.
    pub fn kind(&self) -> &'static str {
        match &self.source {
            ureq::Error::Io(error) => match error.kind() {
                std::io::ErrorKind::ConnectionRefused => "connection refused",
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted => {
                    "connection closed"
                }
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "timed out",
                _ => "I/O error",
            },
            ureq::Error::Timeout(_) => "timed out",
            ureq::Error::HostNotFound => "host not found",
            ureq::Error::Protocol(_) => "HTTP protocol error",
            ureq::Error::ConnectionFailed => "connection failed",
            ureq::Error::BodyExceedsLimit(_) => "response body exceeded limit",
            _ => "transport error",
        }
    }
}

impl fmt::Display for TransportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {} failed: {}",
            self.method,
            self.path,
            self.kind()
        )
    }
}

impl fmt::Debug for TransportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Do not render `source` verbatim: ureq can include request URIs in
        // its own error strings. `Error::source` still exposes the cause.
        formatter
            .debug_struct("TransportError")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("kind", &self.kind())
            .finish()
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// A non-2xx HTTP response, including a bounded preview of its body.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpError {
    pub method: &'static str,
    pub path: String,
    pub status: u16,
    /// Structured `error` field when the body is a server error envelope.
    pub error: Option<String>,
    /// Structured `message` field when the body is a server error envelope.
    pub message: Option<String>,
    /// Bounded response body preview (lossy UTF-8 for non-JSON failures).
    ///
    /// May be shorter than the complete body when the preview limit is reached
    /// or the connection ends before the body is fully read.
    pub body: String,
    /// True when the response exceeded the error preview limit or the preview
    /// could not be read through to the end of the body.
    pub body_truncated: bool,
}

impl fmt::Display for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {} returned HTTP {}",
            self.method, self.path, self.status
        )
    }
}

impl fmt::Debug for HttpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl std::error::Error for HttpError {}

/// A response body could not be decoded into the expected DTO, or a request
/// DTO could not be serialized.
pub struct SchemaError {
    pub method: &'static str,
    pub path: String,
    pub context: &'static str,
    pub source: serde_json::Error,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{} {}: failed to {} ({:?} at line {}, column {})",
            self.method,
            self.path,
            self.context,
            self.source.classify(),
            self.source.line(),
            self.source.column()
        )
    }
}

impl fmt::Debug for SchemaError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl std::error::Error for SchemaError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// Failure from a client operation.
pub enum ClientError {
    /// The base URL is not a supported loopback HTTP origin.
    InvalidEndpoint(EndpointError),
    /// A request argument such as a thread ID was rejected before sending.
    InvalidRequest {
        parameter: &'static str,
        reason: &'static str,
    },
    /// Connection, protocol or I/O failure before a usable response arrived.
    Transport(TransportError),
    /// A non-2xx response, including non-JSON failures and redirects.
    Http(HttpError),
    /// The server returned HTTP 200 without an SSE media type.
    ExpectedEventStream,
    /// The success body or request body failed JSON/schema decoding/encoding.
    Schema(SchemaError),
    /// A successful response exceeded the bounded response body size.
    ResponseTooLarge {
        method: &'static str,
        path: String,
        limit: u64,
    },
}

impl fmt::Display for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEndpoint(error) => error.fmt(formatter),
            Self::InvalidRequest { parameter, reason } => {
                write!(formatter, "invalid request parameter {parameter}: {reason}")
            }
            Self::Transport(error) => error.fmt(formatter),
            Self::Http(error) => error.fmt(formatter),
            Self::ExpectedEventStream => {
                formatter.write_str("expected a text/event-stream response")
            }
            Self::Schema(error) => error.fmt(formatter),
            Self::ResponseTooLarge {
                method,
                path,
                limit,
            } => write!(
                formatter,
                "{method} {path} returned a response larger than {limit} bytes"
            ),
        }
    }
}

impl fmt::Debug for ClientError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, formatter)
    }
}

impl std::error::Error for ClientError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidEndpoint(error) => Some(error),
            Self::Transport(error) => Some(error),
            Self::Http(error) => Some(error),
            Self::Schema(error) => Some(error),
            Self::InvalidRequest { .. }
            | Self::ResponseTooLarge { .. }
            | Self::ExpectedEventStream => None,
        }
    }
}

impl From<EndpointError> for ClientError {
    fn from(error: EndpointError) -> Self {
        Self::InvalidEndpoint(error)
    }
}
