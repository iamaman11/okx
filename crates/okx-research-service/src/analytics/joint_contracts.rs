//! Bidirectional evidence contracts for descriptive joint studies.
use super::pair_sources::PinnedPortEvidence;
use okx_analysis::query_plan::{SeriesOp, boolean_gate};
use okx_research::ArtifactId;
use okx_research_protocol::{
    analytics::{JointBooleanGate, JointJoinPolicy, ResearchDataMode},
    strategy_contract::GraphSignalSpec,
};
use okx_strategy_core::{
    joint_series::ClosedJoinGap, query_plan::CompositionRevisions, time_series::ClosedRange,
};
use serde::{Deserialize, Deserializer, Serialize};

pub(super) const SAMPLE_LIMIT: usize = 50;
pub(super) const SERIES_QUALITY: &str =
    "counterfactual_closed_bar_only_publication_time_unverified";
pub(super) const GRAPH_QUALITY: &str =
    "counterfactual_native_closed_graphs_publication_time_unverified";
pub(super) const SERIES_SEMANTICS: &str = "descriptive_two_port_join_no_positions_or_trades";
pub(super) const GRAPH_SEMANTICS: &str =
    "descriptive_two_native_graphs_boolean_gate_no_positions_or_trades";
pub(super) const SOURCE_PROOF: &str = "immutable_sha256_verified_not_publication_time";
pub(super) const SAMPLE_SCOPE: &str = "first_50_decisions_only";

fn required_option<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(deserializer)
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum JointGap {
    #[serde(rename = "JOINT_NO_COMPLETED_SOURCE_BAR")]
    NoCompletedSourceBar,
    #[serde(rename = "JOINT_NO_EXACT_CLOSE")]
    NoExactClose,
    #[serde(rename = "JOINT_SOURCE_VALUE_MISSING")]
    MissingSourceValue,
    #[serde(rename = "JOINT_SOURCE_BAR_STALE")]
    StaleSourceBar,
}

impl From<ClosedJoinGap> for JointGap {
    fn from(gap: ClosedJoinGap) -> Self {
        match gap {
            ClosedJoinGap::NoCompletedSourceBar => Self::NoCompletedSourceBar,
            ClosedJoinGap::NoExactClose => Self::NoExactClose,
            ClosedJoinGap::MissingSourceValue => Self::MissingSourceValue,
            ClosedJoinGap::StaleSourceBar => Self::StaleSourceBar,
        }
    }
}

#[derive(Serialize, Deserialize)]
pub(super) enum CorrelationReason {
    #[serde(rename = "JOINT_CORRELATION_REQUIRES_SAME_TF_EXACT")]
    RequiresSameTimeframeExact,
    #[serde(rename = "JOINT_INSUFFICIENT_PAIRED_RETURNS")]
    InsufficientPairedReturns,
    #[serde(rename = "JOINT_ZERO_RETURN_VARIANCE")]
    ZeroReturnVariance,
}

impl TryFrom<&str> for CorrelationReason {
    type Error = &'static str;

    fn try_from(reason: &str) -> Result<Self, Self::Error> {
        match reason {
            "JOINT_CORRELATION_REQUIRES_SAME_TF_EXACT" => Ok(Self::RequiresSameTimeframeExact),
            "JOINT_INSUFFICIENT_PAIRED_RETURNS" => Ok(Self::InsufficientPairedReturns),
            "JOINT_ZERO_RETURN_VARIANCE" => Ok(Self::ZeroReturnVariance),
            _ => Err("JOINT_CORRELATION_REASON_INVALID"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JointSeriesRow {
    pub(super) decision_closed_ms: u64,
    pub(super) primary_close: f64,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_close: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_unavailable_reason: Option<JointGap>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JointGraphRow {
    pub(super) decision_closed_ms: u64,
    #[serde(deserialize_with = "required_option")]
    pub(super) primary_signal: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_signal: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) combined_signal: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) secondary_unavailable_reason: Option<JointGap>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JointSeriesSummary {
    pub(super) semantics: String,
    pub(super) quality: String,
    pub(super) availability_proven: bool,
    pub(super) paired_observations: usize,
    pub(super) total_decisions: usize,
    pub(super) missing_no_completed: usize,
    pub(super) missing_no_exact: usize,
    pub(super) missing_value: usize,
    pub(super) stale: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_ms: Option<u64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) correlation: Option<f64>,
    #[serde(deserialize_with = "required_option")]
    pub(super) paired_returns: Option<usize>,
    #[serde(deserialize_with = "required_option")]
    pub(super) correlation_reason_code: Option<CorrelationReason>,
    pub(super) strategy_signal: (),
    pub(super) position_model: (),
    pub(super) trade_count: (),
    pub(super) portfolio_pnl: (),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JointGraphSummary {
    pub(super) semantics: String,
    pub(super) quality: String,
    pub(super) availability_proven: bool,
    pub(super) paired_observations: usize,
    pub(super) total_decisions: usize,
    pub(super) missing_no_completed: usize,
    pub(super) missing_no_exact: usize,
    pub(super) missing_value: usize,
    pub(super) stale: usize,
    #[serde(deserialize_with = "required_option")]
    pub(super) first_unavailable_ms: Option<u64>,
    pub(super) combined_true: usize,
    pub(super) combined_false: usize,
    pub(super) combined_unknown: usize,
    pub(super) secondary_graph_native_timeframe_ms: u64,
    pub(super) primary_graph_native_timeframe_ms: u64,
    pub(super) primary_graph_native_warmup_bars: usize,
    pub(super) secondary_graph_native_warmup_bars: usize,
    pub(super) missing_policy: String,
    pub(super) strategy_signal: (),
    pub(super) position_model: (),
    pub(super) trade_count: (),
    pub(super) portfolio_pnl: (),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JointSeriesManifest {
    pub(super) kind: String,
    pub(super) schema: String,
    pub(super) code_version: String,
    pub(super) quality: String,
    pub(super) data_mode: ResearchDataMode,
    pub(super) join: JointJoinPolicy,
    pub(super) summary: JointSeriesSummary,
    pub(super) source_proof: String,
    pub(super) publication_time_verified: bool,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) row_pages: [ArtifactId; 1],
    pub(super) total_rows: usize,
    pub(super) sample_rows: usize,
    pub(super) sample_scope: String,
    pub(super) side_effects: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JointGraphManifest {
    pub(super) kind: String,
    pub(super) schema: String,
    pub(super) code_version: String,
    pub(super) quality: String,
    pub(super) data_mode: ResearchDataMode,
    pub(super) join: JointJoinPolicy,
    pub(super) gate: JointBooleanGate,
    pub(super) summary: JointGraphSummary,
    pub(super) source_proof: String,
    pub(super) publication_time_verified: bool,
    pub(super) primary_graph: GraphSignalSpec,
    pub(super) secondary_graph: GraphSignalSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) operation_revisions: Option<CompositionRevisions>,
    pub(super) primary: PinnedPortEvidence,
    pub(super) secondary: PinnedPortEvidence,
    pub(super) row_pages: [ArtifactId; 1],
    pub(super) total_rows: usize,
    pub(super) sample_rows: usize,
    pub(super) sample_scope: String,
    pub(super) side_effects: String,
}

fn sample_count_valid(
    port: &PinnedPortEvidence,
    decisions: usize,
    total_rows: usize,
    sample_rows: usize,
) -> bool {
    ClosedRange::strict(port.start_ms, port.end_ms, port.timeframe_ms).is_ok_and(|range| {
        range.expected_bars == decisions as u64
            && decisions > 0
            && total_rows == sample_rows
            && sample_rows == decisions.min(SAMPLE_LIMIT)
    })
}

fn coverage_valid(decisions: usize, counts: [usize; 5], first_missing: Option<u64>) -> bool {
    counts.into_iter().try_fold(0usize, usize::checked_add) == Some(decisions)
        && first_missing.is_none() == (counts[0] == decisions)
}

fn close_matches(port: &PinnedPortEvidence, index: usize, closed_ms: u64) -> bool {
    (index as u64 + 1)
        .checked_mul(port.timeframe_ms)
        .and_then(|offset| port.start_ms.checked_add(offset))
        == Some(closed_ms)
        && closed_ms <= port.end_ms
}

fn valid_price(value: f64) -> bool {
    value.is_finite() && value > 0.0
}

impl JointSeriesRow {
    pub(super) fn valid(&self, port: &PinnedPortEvidence, index: usize) -> bool {
        close_matches(port, index, self.decision_closed_ms)
            && valid_price(self.primary_close)
            && self.secondary_close.is_none_or(valid_price)
            && self.secondary_close.is_none() == self.secondary_unavailable_reason.is_some()
    }
}

impl JointGraphRow {
    pub(super) fn signals_valid(&self, gate: JointBooleanGate) -> bool {
        let boolean = |value: f64| value == 0.0 || value == 1.0;
        if !self.primary_signal.is_none_or(boolean)
            || !self.secondary_signal.is_none_or(boolean)
            || !self.combined_signal.is_none_or(boolean)
            || self.secondary_signal.is_none() != self.secondary_unavailable_reason.is_some()
        {
            return false;
        }
        let op = match gate {
            JointBooleanGate::And => SeriesOp::And,
            JointBooleanGate::Or => SeriesOp::Or,
        };
        boolean_gate(op, self.primary_signal, self.secondary_signal)
            .is_ok_and(|expected| self.combined_signal == expected)
    }

    pub(super) fn valid(
        &self,
        port: &PinnedPortEvidence,
        index: usize,
        gate: JointBooleanGate,
    ) -> bool {
        close_matches(port, index, self.decision_closed_ms) && self.signals_valid(gate)
    }
}

impl JointSeriesManifest {
    pub(super) fn validate(&self) -> Result<(), String> {
        let summary = &self.summary;
        if self.kind != "joint_series"
            || self.schema != super::joint_series::JOINT_RESULT_SCHEMA
            || self.code_version != "joint-series/1.counterfactual-closed"
            || self.quality != SERIES_QUALITY
            || self.data_mode != ResearchDataMode::Counterfactual
            || self.source_proof != SOURCE_PROOF
            || self.publication_time_verified
            || self.sample_scope != SAMPLE_SCOPE
            || self.side_effects != "none"
            || summary.semantics != SERIES_SEMANTICS
            || summary.quality != SERIES_QUALITY
            || summary.availability_proven
            || !sample_count_valid(
                &self.primary,
                summary.total_decisions,
                self.total_rows,
                self.sample_rows,
            )
            || !coverage_valid(
                summary.total_decisions,
                [
                    summary.paired_observations,
                    summary.missing_no_completed,
                    summary.missing_no_exact,
                    summary.missing_value,
                    summary.stale,
                ],
                summary.first_unavailable_ms,
            )
            || summary
                .correlation
                .is_some_and(|value| !(-1.0..=1.0).contains(&value))
            || summary.correlation.is_some() == summary.correlation_reason_code.is_some()
            || summary
                .paired_returns
                .is_some_and(|count| count >= summary.total_decisions)
        {
            return Err("JOINT_RESULT_MANIFEST_INVALID".into());
        }
        Ok(())
    }
}

pub(super) fn joint_graph_revisions(
    primary: &GraphSignalSpec,
    secondary: &GraphSignalSpec,
    gate: JointBooleanGate,
) -> CompositionRevisions {
    let op = match gate {
        JointBooleanGate::And => SeriesOp::And,
        JointBooleanGate::Or => SeriesOp::Or,
    };
    CompositionRevisions::capture_with_operators([&primary.graph, &secondary.graph], [op])
}

impl JointGraphManifest {
    pub(super) fn require_revisions(&self) -> Result<(), String> {
        CompositionRevisions::require_exact(
            self.operation_revisions.as_ref(),
            &joint_graph_revisions(&self.primary_graph, &self.secondary_graph, self.gate),
        )
        .map_err(str::to_owned)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        let summary = &self.summary;
        if self.kind != "joint_graph"
            || self.schema != super::joint_graph::JOINT_GRAPH_RESULT_SCHEMA
            || self.code_version != "joint-graph/1.two-native-streams-strict-null"
            || self.quality != GRAPH_QUALITY
            || self.data_mode != ResearchDataMode::Counterfactual
            || self.source_proof != SOURCE_PROOF
            || self.publication_time_verified
            || self.sample_scope != SAMPLE_SCOPE
            || self.side_effects != "none"
            || summary.semantics != GRAPH_SEMANTICS
            || summary.quality != GRAPH_QUALITY
            || summary.availability_proven
            || !sample_count_valid(
                &self.primary,
                summary.total_decisions,
                self.total_rows,
                self.sample_rows,
            )
            || !coverage_valid(
                summary.total_decisions,
                [
                    summary.paired_observations,
                    summary.missing_no_completed,
                    summary.missing_no_exact,
                    summary.missing_value,
                    summary.stale,
                ],
                summary.first_unavailable_ms,
            )
            || summary.missing_policy != "hold_unknown_not_false"
            || summary.primary_graph_native_timeframe_ms != self.primary.timeframe_ms
            || summary.secondary_graph_native_timeframe_ms != self.secondary.timeframe_ms
            || summary
                .combined_true
                .checked_add(summary.combined_false)
                .and_then(|count| count.checked_add(summary.combined_unknown))
                != Some(summary.total_decisions)
        {
            return Err("JOINT_GRAPH_RESULT_MANIFEST_INVALID".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn rejects_missing_or_unknown_nullable_sample_fields() {
        let valid = json!({
            "decision_closed_ms": 1000,
            "primary_close": 10.0,
            "secondary_close": null,
            "secondary_unavailable_reason": "JOINT_NO_EXACT_CLOSE",
        });
        assert!(serde_json::from_value::<JointSeriesRow>(valid.clone()).is_ok());
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove("secondary_close");
        assert!(serde_json::from_value::<JointSeriesRow>(missing).is_err());
        let mut wrong = valid.clone();
        wrong["secondary_close"] = json!("10.0");
        assert!(serde_json::from_value::<JointSeriesRow>(wrong).is_err());
        let mut extra = valid;
        extra["trade_count"] = json!(1);
        assert!(serde_json::from_value::<JointSeriesRow>(extra).is_err());
    }

    #[test]
    fn graph_sample_preserves_unknown_and_gate_semantics() {
        let mut row = JointGraphRow {
            decision_closed_ms: 1000,
            primary_signal: Some(1.0),
            secondary_signal: None,
            combined_signal: None,
            secondary_unavailable_reason: Some(JointGap::NoExactClose),
        };
        assert!(row.signals_valid(JointBooleanGate::Or));
        row.combined_signal = Some(1.0);
        assert!(!row.signals_valid(JointBooleanGate::Or));
        row.secondary_signal = Some(0.0);
        row.secondary_unavailable_reason = None;
        assert!(row.signals_valid(JointBooleanGate::Or));
        assert!(!row.signals_valid(JointBooleanGate::And));
        row.combined_signal = Some(0.0);
        assert!(row.signals_valid(JointBooleanGate::And));
        row.secondary_signal = Some(0.5);
        assert!(!row.signals_valid(JointBooleanGate::And));
    }
}
