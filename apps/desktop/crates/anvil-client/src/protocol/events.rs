//! Turn event types from `packages/protocol/src/events.ts`.
//!
//! Every event carries its exact slash tag in `type`. Known tags are decoded
//! into typed payloads; unknown tags become [`TurnEvent::Unknown`] with the
//! original JSON preserved. A known tag with an invalid payload is a decode
//! error rather than an unknown event.

use std::fmt;

use serde::de::{self, DeserializeOwned};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::memory::MemoryCitation;
use super::route::RouteDecision;
use super::{
    nonempty, nonempty_string_items, optional_non_null, optional_nonempty, validate_route,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemDisplayRole {
    Bubble,
    Work,
    Keep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStage {
    Routing,
    CuratingMemory,
    Searching,
    ReadingSources,
    RunningCode,
    Drafting,
    Verifying,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnItemKind {
    UserMessage,
    AgentMessage,
    ReasoningSummary,
    WebSearch,
    ToolCall,
    CodeExecution,
    Artifact,
    Plan,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    Web,
    Doc,
    Tool,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttemptSubsystem {
    Search,
    Fetch,
    Sandbox,
    Skill,
    Model,
    Memory,
    Mcp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolApprovalDecision {
    Approve,
    Deny,
    AlwaysAllowSession,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttemptOutcome {
    Succeeded,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnCompletionStatus {
    Completed,
    Interrupted,
    Failed,
}

/// The `threadId` and `turnId` fields shared by every turn event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnEnvelope {
    #[serde(deserialize_with = "nonempty")]
    pub thread_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub turn_id: String,
}

/// The turn fields plus `itemId` shared by item and tool events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemEnvelope {
    #[serde(deserialize_with = "nonempty")]
    pub thread_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub turn_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub item_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRecord {
    #[serde(deserialize_with = "positive_id")]
    pub id: u32,
    #[serde(deserialize_with = "nonempty")]
    pub url: String,
    #[serde(deserialize_with = "nonempty")]
    pub title: String,
    #[serde(deserialize_with = "nonempty")]
    pub domain: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub published_at: Option<String>,
    pub snippet: String,
    pub extracted_chars: u32,
    pub kind: SourceKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptRecord {
    pub subsystem: AttemptSubsystem,
    #[serde(deserialize_with = "nonempty")]
    pub target: String,
    pub outcome: AttemptOutcome,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub reason: Option<String>,
    #[serde(deserialize_with = "nonnegative")]
    pub duration_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub reasoning_tokens: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub cached_input_tokens: Option<u32>,
    pub total_tokens: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_cost"
    )]
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnError {
    #[serde(deserialize_with = "nonempty")]
    pub code: String,
    #[serde(deserialize_with = "nonempty")]
    pub message: String,
    pub retryable: bool,
}

fn positive_id<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    std::num::NonZeroU32::deserialize(d).map(Into::into)
}

fn nonnegative<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let n = f64::deserialize(d)?;
    if n < 0.0 {
        return Err(de::Error::custom("expected a nonnegative number"));
    }
    Ok(n)
}

fn optional_cost<'de, D: Deserializer<'de>>(d: D) -> Result<Option<f64>, D::Error> {
    nonnegative(d).map(Some)
}

fn checked_route<'de, D: Deserializer<'de>>(d: D) -> Result<RouteDecision, D::Error> {
    validate_route(RouteDecision::deserialize(d)?).map_err(de::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStartedEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    #[serde(deserialize_with = "nonempty")]
    pub client_message_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub resolved_model_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub escalated_from_model_id: Option<String>,
    #[serde(deserialize_with = "checked_route")]
    pub route: RouteDecision,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStageEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    pub stage: TurnStage,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemStartedEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    pub role: ItemDisplayRole,
    pub item_kind: TurnItemKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessageDeltaEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    pub delta: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentMessageReplaceEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasoningSummaryDeltaEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    pub summary_index: u32,
    pub delta: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutputDeltaEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    pub delta: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactDeltaEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    #[serde(deserialize_with = "nonempty")]
    pub artifact_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub mime_type: String,
    #[serde(deserialize_with = "nonempty")]
    pub title: String,
    pub delta: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemCompletedEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceRegisteredEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    pub source: SourceRecord,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryAppliedEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    pub citations: Vec<MemoryCitation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttemptRecordedEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    pub attempt: AttemptRecord,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnFollowupsEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    #[serde(deserialize_with = "nonempty_string_items")]
    pub suggestions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalRequiredEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    #[serde(deserialize_with = "nonempty")]
    pub approval_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub server: String,
    #[serde(deserialize_with = "nonempty")]
    pub tool_name: String,
    pub args_preview: String,
    #[serde(deserialize_with = "nonempty")]
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolApprovalResolvedEvent {
    #[serde(flatten)]
    pub envelope: ItemEnvelope,
    #[serde(deserialize_with = "nonempty")]
    pub approval_id: String,
    pub decision: ToolApprovalDecision,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnCompletedEvent {
    #[serde(flatten)]
    pub envelope: TurnEnvelope,
    pub status: TurnCompletionStatus,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub usage: Option<TokenUsage>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub error: Option<TurnError>,
}

/// An unrecognized event tag kept intact for forward compatibility.
///
/// `raw` is the complete original JSON value, including its `type` field, so
/// unknown events can be forwarded or logged without losing fields.
#[derive(Debug, Clone, PartialEq)]
pub struct UnknownTurnEvent {
    pub event_type: String,
    pub raw: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TurnEvent {
    TurnStarted(TurnStartedEvent),
    TurnStage(TurnStageEvent),
    ItemStarted(ItemStartedEvent),
    AgentMessageDelta(AgentMessageDeltaEvent),
    AgentMessageReplace(AgentMessageReplaceEvent),
    ReasoningSummaryDelta(ReasoningSummaryDeltaEvent),
    ToolOutputDelta(ToolOutputDeltaEvent),
    ArtifactDelta(ArtifactDeltaEvent),
    ItemCompleted(ItemCompletedEvent),
    SourceRegistered(SourceRegisteredEvent),
    MemoryApplied(MemoryAppliedEvent),
    AttemptRecorded(AttemptRecordedEvent),
    TurnFollowups(TurnFollowupsEvent),
    ToolApprovalRequired(ToolApprovalRequiredEvent),
    ToolApprovalResolved(ToolApprovalResolvedEvent),
    TurnCompleted(TurnCompletedEvent),
    Unknown(UnknownTurnEvent),
}

impl TurnEvent {
    /// Returns the event's exact wire `type` tag.
    pub fn event_type(&self) -> &str {
        match self {
            Self::TurnStarted(_) => "turn/started",
            Self::TurnStage(_) => "turn/stage",
            Self::ItemStarted(_) => "item/started",
            Self::AgentMessageDelta(_) => "item/agentMessage/delta",
            Self::AgentMessageReplace(_) => "item/agentMessage/replace",
            Self::ReasoningSummaryDelta(_) => "item/reasoningSummary/delta",
            Self::ToolOutputDelta(_) => "item/toolOutput/delta",
            Self::ArtifactDelta(_) => "item/artifact/delta",
            Self::ItemCompleted(_) => "item/completed",
            Self::SourceRegistered(_) => "source/registered",
            Self::MemoryApplied(_) => "memory/applied",
            Self::AttemptRecorded(_) => "attempt/recorded",
            Self::TurnFollowups(_) => "turn/followups",
            Self::ToolApprovalRequired(_) => "tool/approvalRequired",
            Self::ToolApprovalResolved(_) => "tool/approvalResolved",
            Self::TurnCompleted(_) => "turn/completed",
            Self::Unknown(unknown) => &unknown.event_type,
        }
    }

    /// Returns the `threadId` for known events, if any.
    pub fn thread_id(&self) -> Option<&str> {
        match self {
            Self::TurnStarted(event) => Some(&event.envelope.thread_id),
            Self::TurnStage(event) => Some(&event.envelope.thread_id),
            Self::ItemStarted(event) => Some(&event.envelope.thread_id),
            Self::AgentMessageDelta(event) => Some(&event.envelope.thread_id),
            Self::AgentMessageReplace(event) => Some(&event.envelope.thread_id),
            Self::ReasoningSummaryDelta(event) => Some(&event.envelope.thread_id),
            Self::ToolOutputDelta(event) => Some(&event.envelope.thread_id),
            Self::ArtifactDelta(event) => Some(&event.envelope.thread_id),
            Self::ItemCompleted(event) => Some(&event.envelope.thread_id),
            Self::SourceRegistered(event) => Some(&event.envelope.thread_id),
            Self::MemoryApplied(event) => Some(&event.envelope.thread_id),
            Self::AttemptRecorded(event) => Some(&event.envelope.thread_id),
            Self::TurnFollowups(event) => Some(&event.envelope.thread_id),
            Self::ToolApprovalRequired(event) => Some(&event.envelope.thread_id),
            Self::ToolApprovalResolved(event) => Some(&event.envelope.thread_id),
            Self::TurnCompleted(event) => Some(&event.envelope.thread_id),
            Self::Unknown(_) => None,
        }
    }

    /// Returns the `turnId` for known events, if any.
    pub fn turn_id(&self) -> Option<&str> {
        match self {
            Self::TurnStarted(event) => Some(&event.envelope.turn_id),
            Self::TurnStage(event) => Some(&event.envelope.turn_id),
            Self::ItemStarted(event) => Some(&event.envelope.turn_id),
            Self::AgentMessageDelta(event) => Some(&event.envelope.turn_id),
            Self::AgentMessageReplace(event) => Some(&event.envelope.turn_id),
            Self::ReasoningSummaryDelta(event) => Some(&event.envelope.turn_id),
            Self::ToolOutputDelta(event) => Some(&event.envelope.turn_id),
            Self::ArtifactDelta(event) => Some(&event.envelope.turn_id),
            Self::ItemCompleted(event) => Some(&event.envelope.turn_id),
            Self::SourceRegistered(event) => Some(&event.envelope.turn_id),
            Self::MemoryApplied(event) => Some(&event.envelope.turn_id),
            Self::AttemptRecorded(event) => Some(&event.envelope.turn_id),
            Self::TurnFollowups(event) => Some(&event.envelope.turn_id),
            Self::ToolApprovalRequired(event) => Some(&event.envelope.turn_id),
            Self::ToolApprovalResolved(event) => Some(&event.envelope.turn_id),
            Self::TurnCompleted(event) => Some(&event.envelope.turn_id),
            Self::Unknown(_) => None,
        }
    }
}

impl fmt::Display for UnknownTurnEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.event_type)
    }
}

fn decode_known<T: DeserializeOwned>(value: Value, tag: &str) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("invalid `{tag}` event: {error}"))
}

impl Serialize for TurnEvent {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::TurnStarted(event) => serialize_tagged("turn/started", event, serializer),
            Self::TurnStage(event) => serialize_tagged("turn/stage", event, serializer),
            Self::ItemStarted(event) => serialize_tagged("item/started", event, serializer),
            Self::AgentMessageDelta(event) => {
                serialize_tagged("item/agentMessage/delta", event, serializer)
            }
            Self::AgentMessageReplace(event) => {
                serialize_tagged("item/agentMessage/replace", event, serializer)
            }
            Self::ReasoningSummaryDelta(event) => {
                serialize_tagged("item/reasoningSummary/delta", event, serializer)
            }
            Self::ToolOutputDelta(event) => {
                serialize_tagged("item/toolOutput/delta", event, serializer)
            }
            Self::ArtifactDelta(event) => {
                serialize_tagged("item/artifact/delta", event, serializer)
            }
            Self::ItemCompleted(event) => serialize_tagged("item/completed", event, serializer),
            Self::SourceRegistered(event) => {
                serialize_tagged("source/registered", event, serializer)
            }
            Self::MemoryApplied(event) => serialize_tagged("memory/applied", event, serializer),
            Self::AttemptRecorded(event) => serialize_tagged("attempt/recorded", event, serializer),
            Self::TurnFollowups(event) => serialize_tagged("turn/followups", event, serializer),
            Self::ToolApprovalRequired(event) => {
                serialize_tagged("tool/approvalRequired", event, serializer)
            }
            Self::ToolApprovalResolved(event) => {
                serialize_tagged("tool/approvalResolved", event, serializer)
            }
            Self::TurnCompleted(event) => serialize_tagged("turn/completed", event, serializer),
            Self::Unknown(unknown) => unknown.raw.serialize(serializer),
        }
    }
}

fn serialize_tagged<S, T>(tag: &str, payload: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
    T: Serialize,
{
    #[derive(Serialize)]
    struct Tagged<'a, T> {
        #[serde(rename = "type")]
        tag: &'a str,
        #[serde(flatten)]
        payload: &'a T,
    }

    Tagged { tag, payload }.serialize(serializer)
}

impl<'de> Deserialize<'de> for TurnEvent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        let tag = {
            let object = value
                .as_object()
                .ok_or_else(|| de::Error::custom("turn event must be a JSON object"))?;
            object
                .get("type")
                .ok_or_else(|| de::Error::custom("turn event is missing `type`"))?
                .as_str()
                .ok_or_else(|| de::Error::custom("turn event `type` must be a string"))?
                .to_owned()
        };

        macro_rules! known {
            ($variant:ident) => {{ Self::$variant(decode_known(value, &tag).map_err(de::Error::custom)?) }};
        }

        let event = match tag.as_str() {
            "turn/started" => known!(TurnStarted),
            "turn/stage" => known!(TurnStage),
            "item/started" => known!(ItemStarted),
            "item/agentMessage/delta" => known!(AgentMessageDelta),
            "item/agentMessage/replace" => known!(AgentMessageReplace),
            "item/reasoningSummary/delta" => known!(ReasoningSummaryDelta),
            "item/toolOutput/delta" => known!(ToolOutputDelta),
            "item/artifact/delta" => known!(ArtifactDelta),
            "item/completed" => known!(ItemCompleted),
            "source/registered" => known!(SourceRegistered),
            "memory/applied" => known!(MemoryApplied),
            "attempt/recorded" => known!(AttemptRecorded),
            "turn/followups" => known!(TurnFollowups),
            "tool/approvalRequired" => known!(ToolApprovalRequired),
            "tool/approvalResolved" => known!(ToolApprovalResolved),
            "turn/completed" => known!(TurnCompleted),
            _ => Self::Unknown(UnknownTurnEvent {
                event_type: tag,
                raw: value,
            }),
        };
        Ok(event)
    }
}
