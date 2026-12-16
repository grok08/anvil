#![forbid(unsafe_code)]

pub mod protocol;
pub mod sse;

pub use sse::{SseError, read_events};

/// Returns the crate version of `anvil-client`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
