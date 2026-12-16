//! Memory and project types from `packages/protocol/src/memory.ts`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    nonempty, nonempty_string_items, nonempty_string_list, nullable_nonempty, optional_non_null,
    required_nullable, unit_interval,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MemoryBucket {
    SavedMemory,
    GeneralMemory,
    PastConversation,
    CustomInstructions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FactBucket {
    #[default]
    SavedMemory,
    GeneralMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMemoryMode {
    Full,
    ReadOnly,
    Incognito,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryCitation {
    #[serde(deserialize_with = "nonempty")]
    pub memory_id: String,
    pub bucket: MemoryBucket,
    #[serde(deserialize_with = "nonempty")]
    pub summary: String,
    #[serde(deserialize_with = "unit_interval")]
    pub confidence: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExpertiseLevel {
    Beginner,
    Intermediate,
    Expert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Conciseness {
    Terse,
    #[default]
    Balanced,
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UnitSystem {
    Metric,
    Imperial,
    #[default]
    Auto,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StylePreferences {
    pub conciseness: Conciseness,
    pub code_first: bool,
    pub tone: String,
    pub units: UnitSystem,
}

impl Default for StylePreferences {
    fn default() -> Self {
        Self {
            conciseness: Conciseness::Balanced,
            code_first: false,
            tone: "neutral".to_owned(),
            units: UnitSystem::Auto,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialStylePreferences {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub conciseness: Option<Conciseness>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub code_first: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub tone: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub units: Option<UnitSystem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserProfile {
    #[serde(deserialize_with = "nonempty")]
    pub user_id: String,
    pub custom_instructions: String,
    pub expertise_map: BTreeMap<String, ExpertiseLevel>,
    pub style_preferences: StylePreferences,
    #[serde(deserialize_with = "nonempty")]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub user_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub name: String,
    pub description: String,
    pub custom_instructions: String,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
    #[serde(deserialize_with = "nonempty")]
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TemporalFact {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub user_id: String,
    #[serde(default, deserialize_with = "nullable_nonempty")]
    pub project_id: Option<String>,
    pub bucket: FactBucket,
    #[serde(deserialize_with = "nonempty")]
    pub entity: String,
    #[serde(deserialize_with = "nonempty")]
    pub statement: String,
    #[serde(deserialize_with = "unit_interval")]
    pub confidence: f64,
    #[serde(deserialize_with = "nonempty")]
    pub valid_from: String,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub valid_to: Option<String>,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub superseded_by_id: Option<String>,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub source_turn_id: Option<String>,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodicSummaryMeta {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub user_id: String,
    #[serde(default, deserialize_with = "nullable_nonempty")]
    pub project_id: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub thread_id: String,
    #[serde(deserialize_with = "nonempty_string_items")]
    pub topic_tags: Vec<String>,
    #[serde(deserialize_with = "nonempty")]
    pub summary: String,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MemoryFeedbackVerdict {
    Helpful,
    Unhelpful,
    Wrong,
    Creepy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFeedback {
    #[serde(deserialize_with = "nonempty")]
    pub id: String,
    #[serde(deserialize_with = "nonempty")]
    pub user_id: String,
    #[serde(deserialize_with = "nonempty")]
    pub memory_id: String,
    #[serde(deserialize_with = "nullable_nonempty")]
    pub turn_id: Option<String>,
    pub verdict: MemoryFeedbackVerdict,
    #[serde(deserialize_with = "required_nullable")]
    pub note: Option<String>,
    #[serde(deserialize_with = "nonempty")]
    pub created_at: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum MemoryProposal {
    UpsertFact {
        bucket: FactBucket,
        #[serde(deserialize_with = "nonempty")]
        entity: String,
        #[serde(deserialize_with = "nonempty")]
        statement: String,
        #[serde(deserialize_with = "unit_interval")]
        confidence: f64,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional_non_null"
        )]
        pinned: Option<bool>,
    },
    UpdateProfile {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional_non_null"
        )]
        custom_instructions: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional_non_null"
        )]
        expertise_map: Option<BTreeMap<String, ExpertiseLevel>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional_non_null"
        )]
        style_preferences: Option<PartialStylePreferences>,
    },
    CreateEpisode {
        #[serde(deserialize_with = "nonempty_string_list")]
        topic_tags: Vec<String>,
        #[serde(deserialize_with = "nonempty")]
        summary: String,
    },
}
