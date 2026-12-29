//! Trajectory intelligence and cohort analytics engine for Stratum.
//!
//! Pure Rust (`std` + `stratum-types`) implementation providing:
//! - Multi-signal cognitive phase & reasoning rhythm classification (`phases`)
//! - Behavioral loop, stall, retry, unverified edit, and error burst detection (`anomalies`)
//! - TF-IDF + character/token n-gram + MinHash cosine similarity & medoid clustering (`clustering`)
//! - Concise human narrative digests & TTS readout formatting (`digest`)

mod anomalies;
mod clustering;
mod digest;
mod phases;
mod util;

use std::collections::BTreeMap;
use stratum_types::{
    Analytics, CohortAnalytics, EventKind, SessionProfile, SessionSummary, SimilarSession,
    Trajectory, TrajectoryEvent, TrajectoryInsights,
};

use crate::anomalies::detect_anomalies;
use crate::clustering::{cluster_cohort, compute_similar_sessions, extract_signature};
use crate::digest::build_digest_and_speech;
use crate::phases::classify_phases;
use crate::util::{
    estimate_event_output_tokens, estimate_total_trajectory_tokens, is_result_error,
    ordered_events, phase_key,
};

#[derive(Clone, Copy, Debug, Default)]
pub struct Engine;

impl Engine {
    /// Index a session from borrowed, bounded events without copying its payloads.
    /// Neighbors and inverse document frequencies depend on the current selection.
    pub fn precompute(
        &self,
        summary: &SessionSummary,
        events: &[TrajectoryEvent],
    ) -> (TrajectoryInsights, SessionProfile) {
        let ordered = ordered_events(events);
        let insights = analyze(summary, events, &ordered);
        let mut phase_counts = BTreeMap::new();
        for &phase in insights.phases.values() {
            *phase_counts.entry(phase_key(phase).to_owned()).or_default() += 1;
        }
        let mut anomaly_counts = BTreeMap::new();
        for anomaly in &insights.anomalies {
            *anomaly_counts.entry(anomaly.kind.clone()).or_default() += 1;
        }
        let mut tool_errors = BTreeMap::new();
        for event in events {
            if let EventKind::ToolResult {
                tool_name,
                is_error,
                exit_code,
                ..
            } = &event.kind
            {
                if is_result_error(*is_error, *exit_code) {
                    let name = tool_name.trim();
                    let key = if name.is_empty() { "unknown" } else { name };
                    *tool_errors.entry(key.to_owned()).or_default() += 1;
                }
            }
        }
        let profile = SessionProfile {
            id: summary.id.clone(),
            started_at_ms: summary.started_at_ms,
            model: summary.model.clone(),
            reward: summary.reward.filter(|r| r.is_finite()),
            resolved: summary.resolved,
            token_count: compute_total_tokens(summary, events),
            reasoning_ratio: insights.reasoning_ratio,
            phase_counts,
            tool_errors,
            anomaly_counts,
            signature: extract_signature(summary, &ordered, &insights),
        };
        (insights, profile)
    }

    pub fn similar_profiles(
        &self,
        target: &SessionProfile,
        candidates: &[SessionProfile],
        limit: usize,
    ) -> Vec<SimilarSession> {
        compute_similar_sessions(target, candidates, limit)
    }

    pub fn cohort_profiles(&self, profiles: &[SessionProfile]) -> CohortAnalytics {
        let mut result = CohortAnalytics {
            session_count: profiles.len(),
            ..Default::default()
        };
        let (mut judged, mut passed) = (0_u64, 0_u64);
        for profile in profiles {
            if let Some(model) = profile
                .model
                .as_deref()
                .map(str::trim)
                .filter(|m| !m.is_empty())
            {
                *result.model_counts.entry(model.to_owned()).or_default() += 1;
            }
            result.token_counts.push(profile.token_count);
            result.reasoning_ratios.extend(profile.reasoning_ratio);
            result.rewards.extend(profile.reward);
            if let Some(resolved) = profile.resolved {
                judged += 1;
                passed += u64::from(resolved);
            }
            for (counts, totals) in [
                (&profile.phase_counts, &mut result.phase_counts),
                (&profile.tool_errors, &mut result.tool_errors),
                (&profile.anomaly_counts, &mut result.anomaly_counts),
            ] {
                for (key, count) in counts {
                    *totals.entry(key.clone()).or_default() += count;
                }
            }
        }
        result.pass_rate = if judged > 0 {
            Some(passed as f64 / judged as f64)
        } else {
            None
        };
        result.clusters = cluster_cohort(profiles.iter().collect());
        result
    }

    pub fn similar_sessions(
        &self,
        target: &Trajectory,
        candidates: &[Trajectory],
        limit: usize,
    ) -> Vec<SimilarSession> {
        if limit == 0 || candidates.is_empty() {
            return Vec::new();
        }
        let profile = self.precompute(&target.summary, &target.events).1;
        self.similar_profiles(&profile, &self.profiles(candidates), limit)
    }

    fn profiles(&self, trajectories: &[Trajectory]) -> Vec<SessionProfile> {
        trajectories
            .iter()
            .map(|t| self.precompute(&t.summary, &t.events).1)
            .collect()
    }

    pub fn analyze_in_cohort(
        &self,
        target: &Trajectory,
        candidates: &[Trajectory],
    ) -> TrajectoryInsights {
        let (mut insights, profile) = self.precompute(&target.summary, &target.events);
        insights.similar_sessions = self.similar_profiles(&profile, &self.profiles(candidates), 5);
        insights
    }
}

impl Analytics for Engine {
    fn supports_profiles(&self) -> bool {
        true
    }

    fn analyze(&self, trajectory: &Trajectory) -> TrajectoryInsights {
        analyze(
            &trajectory.summary,
            &trajectory.events,
            &ordered_events(&trajectory.events),
        )
    }

    fn analyze_in_cohort(
        &self,
        target: &Trajectory,
        candidates: &[Trajectory],
    ) -> TrajectoryInsights {
        Engine::analyze_in_cohort(self, target, candidates)
    }

    fn cohort(&self, trajectories: &[Trajectory]) -> CohortAnalytics {
        self.cohort_profiles(&self.profiles(trajectories))
    }
}

fn analyze(
    summary: &SessionSummary,
    events: &[TrajectoryEvent],
    ordered: &[&TrajectoryEvent],
) -> TrajectoryInsights {
    let phases = classify_phases(ordered);
    let anomalies = detect_anomalies(summary.status, ordered);
    let reasoning_ratio = compute_reasoning_ratio(summary, events);
    let (digest, speech) = build_digest_and_speech(summary, ordered, &phases, &anomalies);
    TrajectoryInsights {
        phases,
        anomalies,
        reasoning_ratio,
        digest,
        speech,
        similar_sessions: Vec::new(),
    }
}

/// Computes `reasoning_ratio` in `0.0..=1.0` representing reasoning's share of output tokens.
fn compute_reasoning_ratio(summary: &SessionSummary, events: &[TrajectoryEvent]) -> Option<f64> {
    let usage = &summary.token_usage;
    let out = usage.output_tokens;
    let reas = usage.reasoning_tokens;

    if reas > 0 {
        // When `output_tokens` already includes `reasoning_tokens` (OpenAI/Codex/OpenCode),
        // `reas / out` is exact. If an adapter recorded text-only `output_tokens` separately
        // from `reasoning_tokens` (`reas > out`), sum them so the share stays strictly in 0..=1.
        let denom = if out >= reas {
            out
        } else {
            out.saturating_add(reas)
        };
        if denom > 0 {
            let ratio = ((reas as f64) / (denom as f64)).clamp(0.0, 1.0);
            return ratio.is_finite().then_some(ratio);
        }
    }

    let (est_reas, est_total_out) = estimate_event_output_tokens(events);

    if out > 0 {
        // Harnesses like Claude Code report `output_tokens` without a separate `reasoning_tokens`
        // field even when `thinking` blocks exist. Estimate reasoning share if thinking blocks exist.
        if est_reas == 0 {
            return Some(0.0);
        }
        // Check if events explicitly carried `Reasoning.token_count`
        let explicit_event_reas: u64 = events
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::Reasoning {
                    token_count: Some(tc),
                    ..
                } => Some(u64::from(*tc)),
                _ => None,
            })
            .sum();
        if explicit_event_reas > 0 {
            let denom = out.max(explicit_event_reas);
            return Some(((explicit_event_reas as f64) / (denom as f64)).clamp(0.0, 1.0));
        }
        if est_total_out > 0 {
            return Some(((est_reas as f64) / (est_total_out as f64)).clamp(0.0, 1.0));
        }
        return Some(0.0);
    }

    // Fallback when token usage metadata is completely absent (e.g. imported HF / SWE traces).
    if est_total_out > 0 {
        let ratio = ((est_reas as f64) / (est_total_out as f64)).clamp(0.0, 1.0);
        return ratio.is_finite().then_some(ratio);
    }

    None
}

fn compute_total_tokens(summary: &SessionSummary, events: &[TrajectoryEvent]) -> u64 {
    let u = &summary.token_usage;
    let out_with_reas = if u.output_tokens >= u.reasoning_tokens {
        u.output_tokens
    } else {
        u.output_tokens.saturating_add(u.reasoning_tokens)
    };
    let explicit = u.input_tokens.saturating_add(out_with_reas);
    if explicit > 0 {
        explicit
    } else {
        estimate_total_trajectory_tokens(events)
    }
}
