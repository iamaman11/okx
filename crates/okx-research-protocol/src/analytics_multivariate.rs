//! Typed multi-source studies and their original grid/causality checks.
use super::{JointJoinPolicy, JointPinnedPort};
use crate::strategy_contract::CompositionRequest;
use serde::{Deserialize, Serialize};

pub const MULTIVARIATE_STUDY_VERSION: &str = "okx.research.multivariate/v1";
/// Use the same native source and memory envelope as existing graph jobs.
pub const MAX_MULTIVARIATE_PORTS: usize = 8;
pub const MAX_MULTIVARIATE_BARS: u64 = 10_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultivariateSourcePort {
    pub name: String,
    pub dataset: JointPinnedPort,
    pub graph: CompositionRequest,
    pub join: JointJoinPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aggregation: Option<ClosedAggregationSpec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClosedAggregationSpec {
    pub version: ClosedAggregationVersion,
    pub timeframe_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClosedAggregationVersion {
    #[serde(rename = "okx.research.closed-ohlcv/v1")]
    V1,
}

impl MultivariateSourcePort {
    pub fn evaluation_timeframe_ms(&self) -> u64 {
        self.aggregation
            .map_or(self.dataset.timeframe_ms, |spec| spec.timeframe_ms)
    }

    pub fn aggregation_output_bars(&self) -> u64 {
        self.aggregation.map_or(0, |spec| {
            (self.dataset.end_ms - self.dataset.start_ms) / spec.timeframe_ms
        })
    }

    fn validate_aggregation(&self) -> Result<(), String> {
        let Some(spec) = self.aggregation else {
            return Ok(());
        };
        let target = spec.timeframe_ms;
        if !matches!(
            target,
            60_000 | 180_000 | 300_000 | 900_000 | 1_800_000 | 3_600_000 | 14_400_000 | 86_400_000
        ) || target <= self.dataset.timeframe_ms
            || !target.is_multiple_of(self.dataset.timeframe_ms)
            || !self.dataset.start_ms.is_multiple_of(target)
            || !self.dataset.end_ms.is_multiple_of(target)
        {
            return Err("AGGREGATION_INVALID_GRID".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultivariateStudySpec {
    pub version: String,
    pub decision_timeframe_ms: u64,
    pub decision_start_ms: u64,
    pub decision_end_ms: u64,
    pub ports: Vec<MultivariateSourcePort>,
    pub graph: CompositionRequest,
}

impl MultivariateStudySpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != MULTIVARIATE_STUDY_VERSION {
            return Err("research.multivariate_study.study.version:UNSUPPORTED".into());
        }
        let timeframe = self.decision_timeframe_ms;
        if !matches!(
            timeframe,
            60_000 | 180_000 | 300_000 | 900_000 | 1_800_000 | 3_600_000 | 14_400_000 | 86_400_000
        ) || self.decision_end_ms <= self.decision_start_ms
            || !self.decision_start_ms.is_multiple_of(timeframe)
            || !self.decision_end_ms.is_multiple_of(timeframe)
            || i64::try_from(self.decision_end_ms).is_err()
            || (self.decision_end_ms - self.decision_start_ms) / timeframe > MAX_MULTIVARIATE_BARS
        {
            return Err("research.multivariate_study.study.decision_range:INVALID".into());
        }
        if !(1..=MAX_MULTIVARIATE_PORTS).contains(&self.ports.len()) {
            return Err("research.multivariate_study.study.ports:COUNT_LIMIT".into());
        }
        let valid_graph = |graph: &CompositionRequest, projections: usize| {
            graph.version == "okx.market.composition/v1"
                && (1..=32).contains(&graph.steps.len())
                && (1..=projections).contains(&graph.result_steps.len())
                && graph
                    .steps
                    .iter()
                    .all(|step| step.op != crate::strategy_contract::SeriesOp::ForwardReturnLabel)
        };
        if !valid_graph(&self.graph, 14) {
            return Err("research.multivariate_study.study.graph:INVALID_SHAPE".into());
        }
        let mut names = std::collections::BTreeSet::new();
        for port in &self.ports {
            if !crate::named_graph::valid_identifier(&port.name) || !names.insert(&port.name) {
                return Err(
                    "research.multivariate_study.study.ports:INVALID_OR_DUPLICATE_NAME".into(),
                );
            }
            let (_, count) = port
                .dataset
                .validate_analytical("multivariate_study", &port.name)?;
            if count > MAX_MULTIVARIATE_BARS || i64::try_from(port.dataset.end_ms).is_err() {
                return Err("research.multivariate_study.study.ports:RESOURCE_LIMIT".into());
            }
            port.validate_aggregation()?;
            if !valid_graph(&port.graph, 1) {
                return Err("research.multivariate_study.study.ports.graph:INVALID_SHAPE".into());
            }
            if let JointJoinPolicy::LastCompleted { max_age_ms } = port.join
                && !(1..=7 * 86_400_000).contains(&max_age_ms)
            {
                return Err("research.multivariate_study.study.ports.join:INVALID_MAX_AGE".into());
            }
        }
        Ok(())
    }
}
