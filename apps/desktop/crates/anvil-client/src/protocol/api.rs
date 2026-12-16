//! Request and response DTOs from `packages/protocol/src/api.ts`.

use std::collections::BTreeMap;

use serde::de;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::events::{
    ItemDisplayRole, SourceRecord, TokenUsage, ToolApprovalDecision, TurnError, TurnItemKind,
};
use super::flags::PartialExperimentFlags;
use super::memory::{
    EpisodicSummaryMeta, ExpertiseLevel, FactBucket, MemoryCitation, MemoryFeedback,
    MemoryFeedbackVerdict, PartialStylePreferences, TemporalFact, ThreadMemoryMode, UserProfile,
};
use super::models::{ModelProfile, ModelSelection};
use super::route::RouteDecision;
use super::{
    checked_route_nullable, nonempty, nonempty_string_items, nullable_nonempty, optional_non_null,
    optional_nonempty, optional_unit_interval, required_nullable, trimmed_length, unit_interval,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummary {
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ProviderUsageMeterStatus {
    Ok,
    RateLimited,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsageMeter {
    pub status: ProviderUsageMeterStatus,
    pub percent: f64,
    pub resets_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderQuotaSummary {
    pub provider: String,
    pub rolling: ProviderUsageMeter,
    pub weekly: ProviderUsageMeter,
    pub monthly: ProviderUsageMeter,
}

/// Response body from `GET /api/models`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCatalog {
    pub default_model_id: String,
    pub models: Vec<ModelProfile>,
    pub skills: Vec<SkillSummary>,
    pub quota: Option<ProviderQuotaSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuthStatus {
    pub provider: String,
    pub connected: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub account_label: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub expires_at: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotDeviceFlowStart {
    #[serde(deserialize_with = "nonempty")]
    pub device_code: String,
    #[serde(deserialize_with = "nonempty")]
    pub user_code: String,
    #[serde(deserialize_with = "https_url")]
    pub verification_uri: String,
    #[serde(deserialize_with = "positive_u32")]
    pub expires_in: u32,
    #[serde(deserialize_with = "positive_u32")]
    pub interval: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CopilotDeviceFlowStatus {
    Pending,
    SlowDown,
    Authorized,
    Expired,
    Denied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotDeviceFlowPoll {
    pub status: CopilotDeviceFlowStatus,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub account_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopilotDeviceFlowPollRequest {
    #[serde(deserialize_with = "nonempty")]
    pub device_code: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AttachmentKind {
    Image,
    Text,
    Csv,
    Pdf,
    Binary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentRecord {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(default, deserialize_with = "nullable_nonempty")]
    pub thread_id: Option<String>,
    #[serde(default, deserialize_with = "nullable_nonempty")]
    pub turn_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub filename: String,
    #[serde(deserialize_with = "nonempty")]
    pub mime_type: String,
    pub size_bytes: u64,
    pub kind: AttachmentKind,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TurnStatus {
    Running,
    Completed,
    Interrupted,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub user_id: String,
    #[serde(default, deserialize_with = "nullable_nonempty")]
    pub project_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub title: String,
    pub memory_mode: ThreadMemoryMode,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub active_leaf_turn_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
    #[serde(deserialize_with = "nonempty")]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnItemContent {
    pub text: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub summary_index: Option<u32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub artifact_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub mime_type: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnItemRecord {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub turn_id: String,
    pub seq: u32,
    pub role: ItemDisplayRole,
    pub kind: TurnItemKind,
    pub content: TurnItemContent,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnRecord {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub thread_id: String,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub parent_turn_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub client_message_id: String,
    pub user_text: String,
    pub status: TurnStatus,
    #[serde(deserialize_with = "checked_route_nullable")]
    pub route: Option<RouteDecision>,
    #[serde(deserialize_with = "nonempty")]
    pub model_id: String,
    #[serde(deserialize_with = "required_nullable")]
    pub usage: Option<TokenUsage>,
    #[serde(deserialize_with = "required_nullable")]
    pub error: Option<TurnError>,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub completed_at: Option<String>,
    pub items: Vec<TurnItemRecord>,
    pub sources: Vec<SourceRecord>,
    #[serde(default)]
    pub memory_citations: Vec<MemoryCitation>,
    #[serde(default)]
    pub attachments: Vec<AttachmentRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSnapshot {
    pub thread: ThreadSummary,
    pub turns: Vec<TurnRecord>,
    #[serde(deserialize_with = "nonempty_string_items")]
    pub active_path_turn_ids: Vec<String>,
}

/// Request-side parent choice for a new turn.
///
/// The wire contract has three distinct forms for `parentTurnId`:
/// omitted follows the thread's current leaf, JSON `null` creates a root turn,
/// and a string selects an explicit parent turn.
/// [`ParentTurnId::Omitted`] serializes by omitting the field from the request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ParentTurnId {
    #[default]
    Omitted,
    Root,
    Turn(String),
}

impl ParentTurnId {
    pub fn turn(id: impl Into<String>) -> Self {
        Self::Turn(id.into())
    }

    pub fn is_omitted(&self) -> bool {
        matches!(self, Self::Omitted)
    }
}

impl Serialize for ParentTurnId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Omitted => Err(serde::ser::Error::custom(
                "omitted parentTurnId has no standalone JSON value",
            )),
            Self::Root => serializer.serialize_none(),
            Self::Turn(id) => serializer.serialize_some(id),
        }
    }
}

impl<'de> Deserialize<'de> for ParentTurnId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Option::<String>::deserialize(deserializer)? {
            None => Ok(Self::Root),
            Some(id) if id.is_empty() => {
                Err(serde::de::Error::custom("parentTurnId must not be empty"))
            }
            Some(id) => Ok(Self::Turn(id)),
        }
    }
}

/// A request field that distinguishes omitted, JSON `null` and an explicit value.
///
/// [`NullableField::Omitted`] serializes by omitting the field from the request.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum NullableField<T> {
    #[default]
    Omitted,
    Null,
    Value(T),
}

impl<T> NullableField<T> {
    pub fn is_omitted(&self) -> bool {
        matches!(self, Self::Omitted)
    }
}

impl<T: Serialize> Serialize for NullableField<T> {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Omitted => Err(serde::ser::Error::custom(
                "omitted field has no standalone JSON value",
            )),
            Self::Null => serializer.serialize_none(),
            Self::Value(value) => serializer.serialize_some(value),
        }
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for NullableField<T> {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        match Option::<T>::deserialize(deserializer)? {
            None => Ok(Self::Null),
            Some(value) => Ok(Self::Value(value)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartTurnRequest {
    #[serde(deserialize_with = "turn_input")]
    pub input: String,
    #[serde(default, skip_serializing_if = "ParentTurnId::is_omitted")]
    pub parent_turn_id: ParentTurnId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub client_message_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub model_id: Option<ModelSelection>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub read_only_memory: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub flags: Option<PartialExperimentFlags>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "attachment_ids"
    )]
    pub attachment_ids: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SteerTurnRequest {
    #[serde(deserialize_with = "nonempty")]
    pub expected_turn_id: String,
    #[serde(deserialize_with = "turn_input")]
    pub input: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub client_message_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub model_id: Option<ModelSelection>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub flags: Option<PartialExperimentFlags>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "attachment_ids"
    )]
    pub attachment_ids: Option<Vec<String>>,
}

fn turn_input<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let input = String::deserialize(d)?;
    if input.trim().is_empty() {
        return Err(de::Error::custom("turn input must not be blank"));
    }
    Ok(input.trim().to_owned())
}

fn attachment_ids<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    let ids = nonempty_string_items(d)?;
    if ids.len() > 10 {
        return Err(de::Error::custom("expected at most ten attachment IDs"));
    }
    Ok(Some(ids))
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterruptTurnRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_nonempty"
    )]
    pub turn_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateThreadRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_title"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub memory_mode: Option<ThreadMemoryMode>,
    #[serde(
        default,
        skip_serializing_if = "NullableField::is_omitted",
        deserialize_with = "nullable_field_nonempty"
    )]
    pub project_id: NullableField<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateThreadRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_title"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub memory_mode: Option<ThreadMemoryMode>,
    #[serde(
        default,
        skip_serializing_if = "NullableField::is_omitted",
        deserialize_with = "nullable_field_nonempty"
    )]
    pub project_id: NullableField<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateThreadMemoryModeRequest {
    pub memory_mode: ThreadMemoryMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateProjectRequest {
    #[serde(deserialize_with = "project_name")]
    pub name: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_project_description"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_project_instructions"
    )]
    pub custom_instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateProjectRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_project_name"
    )]
    pub name: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_project_description"
    )]
    pub description: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_project_instructions"
    )]
    pub custom_instructions: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForkThreadRequest {
    #[serde(deserialize_with = "nullable_nonempty")]
    pub from_turn_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_title"
    )]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevertThreadRequest {
    #[serde(deserialize_with = "nullable_nonempty")]
    pub to_turn_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateUserProfileRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_max_4000"
    )]
    pub custom_instructions: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub expertise_map: Option<BTreeMap<String, ExpertiseLevel>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub style_preferences: Option<PartialStylePreferences>,
}

fn default_fact_confidence() -> f64 {
    0.95
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateTemporalFactRequest {
    #[serde(default)]
    pub bucket: FactBucket,
    #[serde(
        default,
        skip_serializing_if = "NullableField::is_omitted",
        deserialize_with = "nullable_field_nonempty"
    )]
    pub project_id: NullableField<String>,
    #[serde(deserialize_with = "fact_entity")]
    pub entity: String,
    #[serde(deserialize_with = "fact_statement")]
    pub statement: String,
    #[serde(
        default = "default_fact_confidence",
        deserialize_with = "unit_interval"
    )]
    pub confidence: f64,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateTemporalFactRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub bucket: Option<FactBucket>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_fact_entity"
    )]
    pub entity: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_fact_statement"
    )]
    pub statement: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_unit_interval"
    )]
    pub confidence: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub pinned: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateMemoryFeedbackRequest {
    #[serde(deserialize_with = "nonempty")]
    pub memory_id: String,
    #[serde(
        default,
        skip_serializing_if = "NullableField::is_omitted",
        deserialize_with = "nullable_field_nonempty"
    )]
    pub turn_id: NullableField<String>,
    pub verdict: MemoryFeedbackVerdict,
    #[serde(
        default,
        skip_serializing_if = "NullableField::is_omitted",
        deserialize_with = "nullable_field_string"
    )]
    pub note: NullableField<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryInspectorSnapshot {
    #[serde(default, deserialize_with = "nullable_nonempty")]
    pub project_id: Option<String>,
    pub profile: UserProfile,
    pub facts: Vec<TemporalFact>,
    pub episodes: Vec<EpisodicSummaryMeta>,
    pub feedback: Vec<MemoryFeedback>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolveToolApprovalRequest {
    pub decision: ToolApprovalDecision,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTransport {
    Stdio,
    Http,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpTrust {
    Ask,
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerStatus {
    #[serde(deserialize_with = "nonempty")]
    pub name: String,
    pub transport: McpTransport,
    pub enabled: bool,
    pub connected: bool,
    pub trust: McpTrust,
    pub tool_count: u32,
    pub tools: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateMcpServerRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub enabled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub trust: Option<McpTrust>,
}

fn positive_u32<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    let value = u32::deserialize(d)?;
    if value == 0 {
        return Err(de::Error::custom("expected a positive integer"));
    }
    Ok(value)
}

fn https_url<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = nonempty(d)?;
    if !value.starts_with("https://")
        || value.len() <= "https://".len()
        || value.chars().any(char::is_whitespace)
    {
        return Err(de::Error::custom("expected an https URL"));
    }
    Ok(value)
}

fn validate_trimmed(name: &str, value: &str, min: usize, max: usize) -> Result<(), String> {
    trimmed_length(value, name, min, max)
}

fn project_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    validate_trimmed("name", &value, 1, 120).map_err(de::Error::custom)?;
    Ok(value)
}

fn optional_project_name<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    project_name(d).map(Some)
}

fn optional_project_description<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    validate_trimmed("description", &value, 0, 1_000).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn optional_project_instructions<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    validate_trimmed("customInstructions", &value, 0, 4_000).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn optional_max_4000<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    if value.chars().count() > 4_000 {
        return Err(de::Error::custom(
            "customInstructions exceeds 4000 characters",
        ));
    }
    Ok(Some(value))
}

fn optional_title<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    validate_trimmed("title", &value, 1, 160).map_err(de::Error::custom)?;
    Ok(Some(value))
}

fn fact_entity<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    validate_trimmed("entity", &value, 1, 120).map_err(de::Error::custom)?;
    Ok(value)
}

fn optional_fact_entity<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    fact_entity(d).map(Some)
}

fn fact_statement<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let value = String::deserialize(d)?;
    validate_trimmed("statement", &value, 1, 1_000).map_err(de::Error::custom)?;
    Ok(value)
}

fn optional_fact_statement<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    fact_statement(d).map(Some)
}

fn nullable_field_nonempty<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<NullableField<String>, D::Error> {
    match Option::<String>::deserialize(d)? {
        None => Ok(NullableField::Null),
        Some(value) if value.is_empty() => Err(de::Error::custom("expected a nonempty string")),
        Some(value) => Ok(NullableField::Value(value)),
    }
}

fn nullable_field_string<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<NullableField<String>, D::Error> {
    match Option::<String>::deserialize(d)? {
        None => Ok(NullableField::Null),
        Some(value) => {
            validate_trimmed("note", &value, 0, 500).map_err(de::Error::custom)?;
            Ok(NullableField::Value(value))
        }
    }
}
