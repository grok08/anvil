//! Model catalog types from `packages/protocol/src/models.ts`.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Wire spelling for an automatic model selection.
pub const AUTO_MODEL_ID: &str = "auto";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VerbosityBias {
    Terse,
    Balanced,
    Verbose,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub native_reasoning: bool,
    pub strict_json_schema: bool,
    pub parallel_tool_calls: bool,
    pub vision: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModelTier {
    Fast,
    Balanced,
    Frontier,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCalibration {
    pub verbosity_bias: VerbosityBias,
    pub needs_explicit_outline_on_deep: bool,
    pub needs_critic_on_deep: bool,
    pub recommended_temperature: f64,
    pub max_tool_schema_depth: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub helper_max_output_tokens: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelProfile {
    pub id: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<ModelTier>,
    pub context_window: u32,
    pub effective_context_budget: u32,
    pub capabilities: ModelCapabilities,
    pub calibration: ModelCalibration,
}

/// A model chosen for a turn request.
///
/// The wire contract accepts either `"auto"` for automatic selection or the
/// provider's exact model ID string. `Option<ModelSelection>` is used on
/// requests so an omitted `modelId` keeps the server default.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ModelSelection {
    Auto,
    Provider(String),
}

impl ModelSelection {
    pub fn provider(id: impl Into<String>) -> Self {
        Self::Provider(id.into())
    }
}

impl fmt::Display for ModelSelection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => formatter.write_str(AUTO_MODEL_ID),
            Self::Provider(id) => formatter.write_str(id),
        }
    }
}

impl Serialize for ModelSelection {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Auto => serializer.serialize_str(AUTO_MODEL_ID),
            Self::Provider(id) => serializer.serialize_str(id),
        }
    }
}

impl<'de> Deserialize<'de> for ModelSelection {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        if raw.is_empty() {
            return Err(serde::de::Error::custom("modelId must not be empty"));
        }
        if raw == AUTO_MODEL_ID {
            Ok(Self::Auto)
        } else {
            Ok(Self::Provider(raw))
        }
    }
}
