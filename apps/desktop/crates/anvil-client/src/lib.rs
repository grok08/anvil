#![forbid(unsafe_code)]

/// Returns the crate version of `anvil-client`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
