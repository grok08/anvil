//! Memory and project types from `packages/protocol/src/memory.ts`.

use serde::{Deserialize, Serialize};

use super::{nonempty, unit_interval};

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
