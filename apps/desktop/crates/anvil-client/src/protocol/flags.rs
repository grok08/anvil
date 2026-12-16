//! Experiment flag types from `packages/protocol/src/flags.ts`.

use super::optional_non_null;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestPriority {
    Critical,
    Interactive,
    Background,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExperimentFlags {
    pub intent_router: bool,
    pub full_page_search: bool,
    pub memory_curation: bool,
    pub progressive_skills: bool,
    pub code_sandbox: bool,
    pub selective_verify: bool,
    #[serde(default = "default_true")]
    pub auto_model_escalation: bool,
    #[serde(default = "default_true")]
    pub agentic_tools: bool,
    pub citation_validation: bool,
}

impl Default for ExperimentFlags {
    fn default() -> Self {
        Self {
            intent_router: true,
            full_page_search: true,
            memory_curation: true,
            progressive_skills: true,
            code_sandbox: true,
            selective_verify: false,
            auto_model_escalation: true,
            agentic_tools: true,
            citation_validation: true,
        }
    }
}

/// Partial flags accepted by start and steer requests.
///
/// Unset fields are omitted from JSON so the server applies its own defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialExperimentFlags {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub intent_router: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub full_page_search: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub memory_curation: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub progressive_skills: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub code_sandbox: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub selective_verify: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub auto_model_escalation: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub agentic_tools: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub citation_validation: Option<bool>,
}

impl PartialExperimentFlags {
    /// Builds the `flags.selectiveVerify=true` payload used when verification is enabled.
    pub fn selective_verify_only() -> Self {
        Self {
            selective_verify: Some(true),
            ..Self::default()
        }
    }
}
