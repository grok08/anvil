#![forbid(unsafe_code)]

pub mod attachments;
pub mod charts;
pub mod citations;
pub mod dag;
pub mod error;
pub mod http;
pub mod protocol;
pub mod sse;

pub use attachments::{
    AttachmentDownload, AttachmentUpload, MAX_ATTACHMENT_BYTES, read_attachment_bytes,
};
pub use charts::{
    CHART_PALETTE, ChartParseError, ChartParseResult, NormalizedChartColumn, NormalizedChartSeries,
    NormalizedChartSpec, SortDirection, chart_spec_to_csv, chart_value_as_number,
    normalize_chart_spec, parse_chart_artifact, sort_chart_rows,
};
pub use citations::{
    CITATION_DESTINATION_PREFIX, linkify_valid_citations, parse_canonical_source_id,
    parse_citation_destination, resolve_citation_destination,
};
pub use dag::{BranchInfo, active_turns, branch_info, latest_leaf_in_subtree};
pub use error::{ClientError, EndpointError, HttpError, SchemaError, TransportError};
pub use http::{AcceptedTurnStream, Client, Health};
pub use sse::{SseError, read_events};

/// Returns the crate version of `anvil-client`.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
