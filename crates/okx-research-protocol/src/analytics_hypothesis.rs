//! Hypothesis recipes, fixed outcomes and bounded family validation.
use super::{JointPinnedPort, MAX_MULTIVARIATE_BARS, MultivariateStudySpec};
use crate::strategy_contract::{
    CompositionRequest, FutureOutcome, HYPOTHESIS_OUTCOME_VERSION, HypothesisOutcomeSpec,
    ThresholdDirection,
};
use serde::{Deserialize, Serialize};

pub const HYPOTHESIS_STUDY_VERSION: &str = "okx.research.hypothesis/v1";
pub const NUMERIC_HYPOTHESIS_VERSION: &str = "okx.research.numeric-hypothesis/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HypothesisConditionSpec {
    Native {
        dataset: JointPinnedPort,
        graph: CompositionRequest,
    },
    Multivariate {
        study: MultivariateStudySpec,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisStudySpec {
    pub version: String,
    pub condition: HypothesisConditionSpec,
    pub outcome_dataset: JointPinnedPort,
    pub outcome: HypothesisOutcomeSpec,
}

impl HypothesisStudySpec {
    pub fn is_numeric(&self) -> bool {
        self.version == NUMERIC_HYPOTHESIS_VERSION
    }

    pub fn validate(&self) -> Result<(), String> {
        if !matches!(
            self.version.as_str(),
            HYPOTHESIS_STUDY_VERSION | NUMERIC_HYPOTHESIS_VERSION
        ) || self.outcome.version != HYPOTHESIS_OUTCOME_VERSION
        {
            return Err("research.hypothesis_study.study.version:UNSUPPORTED".into());
        }
        let dataset = &self.outcome_dataset;
        let (_, count) = dataset.validate_analytical("hypothesis_study", "outcome_dataset")?;
        if count > MAX_MULTIVARIATE_BARS || i64::try_from(dataset.end_ms).is_err() {
            return Err("research.hypothesis_study.outcome_dataset:RESOURCE_LIMIT".into());
        }
        let grid = (dataset.start_ms, dataset.end_ms, dataset.timeframe_ms);
        let valid_graph = |graph: &CompositionRequest| {
            graph.version == "okx.market.composition/v1"
                && (1..=32).contains(&graph.steps.len())
                && graph.result_steps.len() == 1
                && graph
                    .steps
                    .iter()
                    .all(|step| step.op != crate::strategy_contract::SeriesOp::ForwardReturnLabel)
        };
        match &self.condition {
            HypothesisConditionSpec::Native { dataset, graph } => {
                dataset.validate_analytical("hypothesis_study", "condition.dataset")?;
                if (dataset.start_ms, dataset.end_ms, dataset.timeframe_ms) != grid
                    || !valid_graph(graph)
                {
                    return Err("research.hypothesis_study.condition:INVALID_GRID_OR_GRAPH".into());
                }
            }
            HypothesisConditionSpec::Multivariate { study } => {
                study.validate()?;
                if (
                    study.decision_start_ms,
                    study.decision_end_ms,
                    study.decision_timeframe_ms,
                ) != grid
                    || !valid_graph(&study.graph)
                {
                    return Err("research.hypothesis_study.condition:INVALID_GRID_OR_GRAPH".into());
                }
            }
        }
        let split = self.outcome.train_end_closed_ms;
        let horizon = u64::from(self.outcome.horizon_bars);
        if !(1..=1000).contains(&horizon)
            || split <= dataset.start_ms
            || split >= dataset.end_ms
            || !split.is_multiple_of(dataset.timeframe_ms)
            || (split - dataset.start_ms) / dataset.timeframe_ms <= horizon
            || (dataset.end_ms - split) / dataset.timeframe_ms <= horizon
        {
            return Err("research.hypothesis_study.outcome:INVALID_SPLIT_OR_HORIZON".into());
        }
        self.outcome
            .holdout_windows(dataset.start_ms, dataset.end_ms, dataset.timeframe_ms)?;
        self.outcome.validate_minimum_effect()?;
        if self.is_numeric() && self.outcome.minimum_effect_bps.is_some() {
            return Err("hypothesis.numeric:CONTRAST_EFFECT_NOT_APPLICABLE".into());
        }
        if let FutureOutcome::FirstLevelCrossing {
            direction,
            threshold_bps,
        } = self.outcome.outcome
            && (threshold_bps == 0
                || (direction == ThresholdDirection::Down && threshold_bps >= 10_000))
        {
            return Err("research.hypothesis_study.outcome:INVALID_THRESHOLD".into());
        }
        Ok(())
    }
}

pub const HYPOTHESIS_FAMILY_VERSION: &str = "okx.research.hypothesis-family/v1";
/// The same bounded comparison width as existing Research result comparison.
/// The complete ordered roster is frozen, not selected from completed jobs.
pub const MAX_HYPOTHESIS_FAMILY_MEMBERS: usize = 8;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisFamilyMemberSpec {
    pub id: String,
    pub condition: HypothesisConditionSpec,
    /// Override only the common forward horizon, not the split or estimand.
    #[serde(
        default,
        deserialize_with = "crate::strategy_contract::deserialize_hypothesis_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub horizon_bars: Option<u16>,
}

/// One common future outcome, immutable outcome dataset and chronological
/// split. A family is not a list of existing result IDs; each member must
/// be specified before evaluation. No inference is claimed by this contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HypothesisFamilySpec {
    pub version: String,
    pub members: Vec<HypothesisFamilyMemberSpec>,
    pub outcome_dataset: JointPinnedPort,
    pub outcome: HypothesisOutcomeSpec,
}

impl HypothesisFamilySpec {
    /// Materialize the existing checked single-hypothesis recipe; no second
    /// condition language, source type, outcome evaluator or split policy.
    pub fn member_study(&self, index: usize) -> Option<HypothesisStudySpec> {
        self.members.get(index).map(|member| {
            let mut outcome = self.outcome.clone();
            outcome.horizon_bars = member.horizon_bars.unwrap_or(outcome.horizon_bars);
            HypothesisStudySpec {
                version: HYPOTHESIS_STUDY_VERSION.into(),
                condition: member.condition.clone(),
                outcome_dataset: self.outcome_dataset.clone(),
                outcome,
            }
        })
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.version != HYPOTHESIS_FAMILY_VERSION {
            return Err("hypothesis_family.version:UNSUPPORTED".into());
        }
        if !(2..=MAX_HYPOTHESIS_FAMILY_MEMBERS).contains(&self.members.len()) {
            return Err("hypothesis_family.members:INVALID_COUNT".into());
        }
        if !(1..=1000).contains(&self.outcome.horizon_bars) {
            return Err("hypothesis_family.outcome.horizon_bars:INVALID".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for (index, member) in self.members.iter().enumerate() {
            if !(1..=32).contains(&member.id.len())
                || !member
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            {
                return Err(format!("hypothesis_family.members[{index}].id:INVALID"));
            }
            if !ids.insert(member.id.as_str()) {
                return Err(format!("hypothesis_family.members[{index}].id:DUPLICATE"));
            }
            // Exact repeated recipes cannot count as separate hypotheses.
            // This does not claim semantic equivalence detection for different
            // algebraic graphs or differently named intermediate nodes.
            if self.members[..index].iter().any(|previous| {
                previous.condition == member.condition
                    && previous.horizon_bars.unwrap_or(self.outcome.horizon_bars)
                        == member.horizon_bars.unwrap_or(self.outcome.horizon_bars)
            }) {
                return Err(format!(
                    "hypothesis_family.members[{index}].condition:DUPLICATE_RECIPE"
                ));
            }
            self.member_study(index)
                .ok_or("hypothesis_family.members:INVALID_INDEX")?
                .validate()?;
        }
        Ok(())
    }
}
