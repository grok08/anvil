#![forbid(unsafe_code)]

pub mod error;
pub mod http;
pub mod protocol;
pub mod sse;

pub use error::{ClientError, EndpointError, HttpError, SchemaError, TransportError};
pub use http::{AcceptedTurnStream, Client, Health};
pub use sse::{SseError, read_events};

/// Returns the crate version of `anvil-client`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
