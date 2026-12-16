//! Route decision types from `packages/protocol/src/route.ts`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    QuickFact,
    CurrentEvents,
    DeepResearch,
    Coding,
    Debugging,
    Comparison,
    Writing,
    MathData,
    Decision,
    General,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EffortTier {
    Instant,
    Grounded,
    Deep,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnswerShape {
    ConciseDirect,
    StructuredGuide,
    ComparisonTable,
    CodeFirst,
    Artifact,
    Prose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryDepth {
    None,
    ProfileOnly,
    FullCurated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RouteDecision {
    pub task_type: TaskType,
    pub effort: EffortTier,
    pub answer_shape: AnswerShape,
    pub needs_web_search: bool,
    pub search_queries: Vec<String>,
    pub needs_code_sandbox: bool,
    pub memory_depth: MemoryDepth,
    pub candidate_skill_names: Vec<String>,
    pub should_clarify: bool,
}

impl RouteDecision {
    /// Mirrors `isFastPathRoute` in `route.ts`.
    pub fn is_fast_path(&self) -> bool {
        self.effort == EffortTier::Instant && !self.needs_web_search && !self.needs_code_sandbox
    }
}
