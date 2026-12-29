use crate::{CognitivePhase, HarnessKind, SessionSummary, TrajectoryEvent};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Anomaly {
    pub kind: String,
    pub event_index: u32,
    pub description: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimilarSession {
    pub session_id: String,
    pub score: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TrajectoryInsights {
    pub phases: BTreeMap<u32, CognitivePhase>,
    pub anomalies: Vec<Anomaly>,
    pub similar_sessions: Vec<SimilarSession>,
    pub reasoning_ratio: Option<f64>,
    pub digest: String,
    pub speech: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrajectoryCluster {
    pub label: String,
    pub session_ids: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CohortAnalytics {
    pub session_count: usize,
    pub model_counts: BTreeMap<String, u64>,
    pub token_counts: Vec<u64>,
    pub reasoning_ratios: Vec<f64>,
    pub phase_counts: BTreeMap<String, u64>,
    pub tool_errors: BTreeMap<String, u64>,
    pub anomaly_counts: BTreeMap<String, u64>,
    pub rewards: Vec<f64>,
    pub pass_rate: Option<f64>,
    pub clusters: Vec<TrajectoryCluster>,
}

/// Stored separately from event-indexed insights so cohort queries only need
/// counts, the similarity signature, and a few hints for cluster labels.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionProfile {
    pub id: String,
    pub started_at_ms: i64,
    pub model: Option<String>,
    pub reward: Option<f64>,
    pub resolved: Option<bool>,
    pub token_count: u64,
    pub reasoning_ratio: Option<f64>,
    pub phase_counts: BTreeMap<String, u64>,
    pub tool_errors: BTreeMap<String, u64>,
    pub anomaly_counts: BTreeMap<String, u64>,
    pub signature: SimilaritySignature,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SimilaritySignature {
    // Two halves keep the fixed 64-permutation length with serde's array support.
    pub minhash: [[u64; 32]; 2],
    /// Stable feature hashes and log-scaled term weights in hash order.
    pub terms: Vec<(u64, f32)>,
    pub topic_candidates: BTreeMap<String, f32>,
    pub cmd_heads: BTreeMap<String, usize>,
    pub files: BTreeMap<String, usize>,
    pub has_edit: bool,
    pub has_verify: bool,
    pub has_explore: bool,
    pub has_subagent: bool,
    pub title: String,
    pub harness: HarnessKind,
}

/// Inputs contain bounded events only, without raw tool payloads or lineage copies.
#[derive(Clone, Debug)]
pub struct Trajectory {
    pub summary: SessionSummary,
    pub events: Vec<TrajectoryEvent>,
}

/// Upper bound on the quadratic similarity matrix and full-event cohort sample.
pub const COHORT_SAMPLE_LIMIT: usize = 1_000;

pub trait Analytics: Send + Sync {
    /// Opt in only when the built-in engine's stored results are appropriate.
    fn supports_profiles(&self) -> bool {
        false
    }

    fn analyze(&self, trajectory: &Trajectory) -> TrajectoryInsights;
    fn analyze_in_cohort(
        &self,
        target: &Trajectory,
        _candidates: &[Trajectory],
    ) -> TrajectoryInsights {
        self.analyze(target)
    }
    fn cohort(&self, trajectories: &[Trajectory]) -> CohortAnalytics;
}
